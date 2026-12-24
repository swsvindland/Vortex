//! Collection install driver (port of `collections/util/InstallDriver.ts` and
//! the dependency engine in `mod_management/InstallManager.ts`).
//!
//! Flow: resolve revision → download + extract the collection archive → match
//! members against installed mods and existing archives (ours, then upstream
//! Vortex's download folder) → download the rest in parallel → install members
//! phase by phase (installs of a phase run in parallel; each phase is deployed
//! before the next one installs, like upstream) → apply collection rules →
//! final deploy + load order.
//!
//! Unlike upstream, downloads for every phase start immediately and installs
//! start as soon as an archive is ready, instead of waiting for whole batches.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinSet;

use super::types::{CollectionJson, CollectionMod, ModReference, SourceType, UpdatePolicy};
use crate::engine::{CollectionInstall, DeploySummary, Engine, InstallStage, Level, MemberStatus, MemberView, NoteAction, NoteCommand};
use crate::fsops::{DiskFull, discard_tree, remove_tree};
use crate::games::GameSupport;
use crate::install::Cancelled;
use crate::install::pipeline::{ArchiveBroken, DeleteArchive, InstallRequest, install};
use crate::notifications::Note;
use crate::nexus::ModFiles;
use crate::nexus::nxm::parse_collection_reference;
use crate::profiles::ProfileTarget;
use crate::state::{
    CollectionEntry, DownloadEntry, DownloadIndex, DownloadOrigin, FailedMember, ModEntry, ModRule, NexusRef, RuleKind,
};

/// How often something that waits looks whether the install was cancelled.
const POLL: Duration = Duration::from_millis(250);

const REVISION_QUERY: &str = r#"
query collectionRevision($slug: String!, $viewAdultContent: Boolean, $revision: Int) {
  collectionRevision(slug: $slug, viewAdultContent: $viewAdultContent, revision: $revision) {
    id
    revisionNumber
    downloadLink
    collection { id slug name summary tileImage { url } user { name } }
  }
}"#;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RevisionGql {
    revision_number: u32,
    download_link: String,
    collection: CollectionGql,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CollectionGql {
    #[serde(default)]
    name: String,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    tile_image: Option<TileImage>,
    #[serde(default)]
    user: Option<UserGql>,
}

#[derive(Debug, Deserialize)]
struct TileImage {
    url: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UserGql {
    name: Option<String>,
}

/// What the website tells us about a collection revision.
#[derive(Debug, Clone)]
pub(crate) struct CollectionMeta {
    pub slug: String,
    pub revision: u32,
    pub name: String,
    pub author: String,
    pub summary: Option<String>,
    pub tile_image: Option<String>,
}

/// Where a member's files come from once ready.
#[derive(Debug, Clone)]
enum Payload {
    Archive(PathBuf),
    BundledDir(PathBuf),
}

#[derive(Debug, Clone)]
struct Plan {
    spec: CollectionMod,
    status: MemberStatus,
    payload: Option<Payload>,
    archive_md5: Option<String>,
    archive_size: Option<u64>,
    resolved_file_id: Option<u64>,
    /// Of the downloaded file: a newer one than the curator had, if they allow it.
    resolved_version: Option<String>,
    install_started: bool,
    /// [`CollectionInstall::resumes`] when its last download or install began.
    resumes: u32,
    mod_id: Option<String>,
}

struct Downloaded {
    path: PathBuf,
    md5: Option<String>,
    size: u64,
    file_id: u64,
    version: Option<String>,
}

enum Event {
    Downloaded(usize, Result<Downloaded>),
    Installed(usize, Result<String>),
}

struct Ctx {
    engine: Arc<Engine>,
    game: Arc<dyn GameSupport>,
    game_dir: PathBuf,
    domain: String,
    slug: String,
    collection_folder: PathBuf,
    cancel: Arc<AtomicBool>,
    plans: parking_lot::Mutex<Vec<Plan>>,
    premium: bool,
    /// Profile the members are enabled in (maybe not the active one).
    profile: String,
    /// The profile is the active one: phases are deployed as they finish.
    deploys: bool,
    /// Members were installed since the last deploy.
    undeployed: AtomicBool,
    /// Held while [`Ctx::deploy_before_dialog`] deploys, so another dialog
    /// waits for it (only install threads take it, never async tasks).
    dialog_deploy: parking_lot::Mutex<()>,
}

impl Ctx {
    /// Upstream `awaitNextPhaseDeployment`, before a FOMOD dialog shows:
    /// deploy the mods installed so far, so the installer's conditions see
    /// their files. Runs on the install's own thread, which waits.
    fn deploy_before_dialog(&self) {
        let _turn = self.dialog_deploy.lock();
        if !self.deploys || !self.undeployed.swap(false, Ordering::AcqRel) {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let (done, wait) = std::sync::mpsc::channel();
        let engine = self.engine.clone();
        self.view(|v| v.stage = InstallStage::Deploying);
        tracing::info!(collection = self.slug, "deploying before an installer dialog");
        rt.spawn(async move {
            let _ = done.send(engine.deploy_with(false).await);
        });
        match wait.recv() {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::warn!("deploy before the installer dialog failed: {e:#}"),
            Err(_) => {}
        }
        self.view(|v| v.stage = InstallStage::Installing);
    }

    fn view<R>(&self, f: impl FnOnce(&mut CollectionInstall) -> R) -> Option<R> {
        self.engine.mutate(|s| s.installs.iter_mut().find(|i| i.slug == self.slug).map(f))
    }

    fn set_status(&self, i: usize, status: MemberStatus, message: Option<String>) {
        self.plans.lock()[i].status = status;
        self.view(|v| {
            v.members[i].status = status;
            v.members[i].message = message;
        });
    }

    fn cancelled(&self) -> Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            bail!(Cancelled);
        }
        Ok(())
    }

    /// Waiting for free space on a drive.
    fn paused(&self) -> bool {
        self.engine.snapshot().installs.iter().any(|i| i.slug == self.slug && i.paused.is_some())
    }

    fn resumes(&self) -> u32 {
        self.engine.snapshot().installs.iter().find(|i| i.slug == self.slug).map_or(0, |i| i.resumes)
    }

    /// A slot of `sem` for member `i` to work in; none is given out while the
    /// install is paused.
    async fn slot(&self, i: usize, sem: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit> {
        loop {
            self.cancelled()?;
            if self.paused() {
                tokio::time::sleep(POLL).await;
                continue;
            }
            tokio::select! {
                slot = sem.clone().acquire_owned() => {
                    let slot = slot?;
                    self.cancelled()?;
                    let resumes = self.resumes();
                    if !self.paused() {
                        self.plans.lock()[i].resumes = resumes;
                        return Ok(slot);
                    }
                }
                _ = tokio::time::sleep(POLL) => {}
            }
        }
    }

    /// The drive of `folder` is full. Every other mod would fail the same way,
    /// so the install pauses until the user made room. Without a window there
    /// is no one to do that: the error ends the install. `resumes`: as it was
    /// when the work that failed began.
    fn out_of_space(&self, e: &anyhow::Error, folder: &Path, resumes: u32) -> Result<()> {
        let full = e.downcast_ref::<DiskFull>().cloned().unwrap_or_else(|| DiskFull::at(folder));
        if !self.engine.is_interactive() {
            return Err(full.into());
        }
        // From before the user made room: it has another go, no new pause.
        if self.paused() || resumes < self.resumes() {
            return Ok(());
        }
        tracing::warn!(collection = self.slug, "pausing: {e:#}");
        let name = self.view(|v| {
            v.paused = Some(full.volume.clone());
            v.name.clone()
        });
        self.engine.send_note(
            Note::new(
                Level::Warning,
                format!("{} is paused: {full}\nFree up some space, then click Resume.", name.unwrap_or_default()),
            )
            .id(paused_key(&self.slug))
            .actions(vec![NoteAction { label: "Resume".into(), command: NoteCommand::ResumeInstall(self.slug.clone()) }]),
        );
        Ok(())
    }

    /// Deploy, waiting for free space when there is none.
    async fn deploy(&self, run_tools: bool) -> Result<DeploySummary> {
        loop {
            let resumes = self.resumes();
            match self.engine.deploy_with(run_tools).await {
                Err(e) if DiskFull::caused(&e) => {
                    self.out_of_space(&e, &self.game_dir, resumes)?;
                    while self.paused() {
                        self.cancelled()?;
                        tokio::time::sleep(POLL).await;
                    }
                }
                done => return done,
            }
        }
    }

    /// Take in what a member's download or install came to; `true` when it is
    /// installed now.
    fn member_finished(&self, event: Event) -> bool {
        match event {
            Event::Downloaded(i, Ok(file)) => {
                {
                    let mut plans = self.plans.lock();
                    plans[i].payload = Some(Payload::Archive(file.path));
                    plans[i].archive_md5 = file.md5;
                    plans[i].archive_size = Some(file.size);
                    plans[i].resolved_file_id = Some(file.file_id);
                    plans[i].resolved_version = file.version;
                }
                self.set_status(i, MemberStatus::Downloaded, None);
            }
            Event::Installed(i, Ok(mod_id)) => {
                self.plans.lock()[i].mod_id = Some(mod_id.clone());
                let partly = self.engine.snapshot().game_state.mods.get(&mod_id).and_then(|m| m.partly_usable().map(String::from));
                self.view(|v| v.members[i].mod_id = Some(mod_id));
                self.set_status(i, MemberStatus::Installed, partly);
                return true;
            }
            // Stopped with the install: nothing is wrong with the mod.
            Event::Downloaded(i, Err(_)) | Event::Installed(i, Err(_)) if self.cancelled().is_err() => {
                self.set_status(i, MemberStatus::Pending, None);
            }
            Event::Downloaded(i, Err(e)) | Event::Installed(i, Err(e)) => {
                let name = self.plans.lock()[i].spec.name.clone();
                if let Some(why) = crate::install::NotForThisGame::reason(&e) {
                    tracing::info!(collection = self.slug, member = name, "not installed: {why}");
                    self.set_status(i, MemberStatus::Unusable, Some(why.to_string()));
                    return false;
                }
                tracing::warn!(collection = self.slug, member = name, "could not be installed: {e:#}");
                self.set_status(i, MemberStatus::Failed, Some(format!("{e:#}")));
            }
        }
        false
    }

    /// The members that could not be installed, and why.
    fn failures(&self) -> Vec<FailedMember> {
        self.view(|v| v.members.iter().filter_map(FailedMember::of).collect()).unwrap_or_default()
    }

    /// The members this copy of the game can't use, and why.
    fn unusable(&self) -> Vec<FailedMember> {
        self.view(|v| v.members.iter().filter_map(FailedMember::unusable).collect()).unwrap_or_default()
    }
}

/// The id of the notification about a paused install.
fn paused_key(slug: &str) -> String {
    format!("collection-paused-{slug}")
}

impl Engine {
    /// Add a collection from a website URL or nxm:// link: download it, then
    /// wait in [`InstallStage::Added`] until the user picks a profile and
    /// starts it with [`Engine::begin_collection_install`], like upstream's
    /// "collection added" dialog (InstallDriver step `query`).
    pub fn add_collection(self: &Arc<Self>, input: String) {
        let this = self.clone();
        self.spawn(async move { this.add_collection_async(input).await.map(|_| ()) });
    }

    /// Start installing an added collection into `profile`. With `switch`
    /// that profile is made active first; without, its mods are installed and
    /// enabled in that profile while the active one stays as it is (upstream's
    /// "No" to "Do you want to switch to this profile?").
    /// "Skip plugin rules" in the install dialog (Bethesda games).
    pub fn set_skip_plugin_rules(&self, slug: &str, skip: bool) {
        self.mutate(|s| {
            if let Some(i) = s.installs.iter_mut().find(|i| i.slug == slug) {
                i.skip_plugin_rules = skip;
            }
        });
    }

    pub fn begin_collection_install(self: &Arc<Self>, slug: String, profile: String, switch: bool, include_optional: bool) {
        let this = self.clone();
        self.spawn(async move { this.begin_collection_install_async(&slug, &profile, switch, include_optional).await });
    }

    /// Stop a collection install: what it asks goes away, downloads and
    /// unpacking end, and a deployment that runs is finished.
    pub fn cancel_collection_install(&self, slug: &str) {
        // Changes what is shown (`CollectionInstall::cancelling`).
        self.mutate(|s| {
            if let Some(i) = s.installs.iter().find(|i| i.slug == slug) {
                i.cancel.store(true, Ordering::SeqCst);
            }
        });
        self.cancel_collection_downloads(slug);
    }

    fn cancel_collection_downloads(&self, slug: &str) {
        for d in self.snapshot().active_downloads.iter().filter(|d| d.collection.as_deref() == Some(slug)) {
            d.progress.cancel();
        }
    }

    /// There is room again: go on with an install that paused on a full disk.
    pub fn continue_collection_install(&self, slug: &str) {
        self.mutate(|s| {
            if let Some(i) = s.installs.iter_mut().find(|i| i.slug == slug) {
                i.resumes += u32::from(i.paused.take().is_some());
            }
        });
        self.dismiss_note(&paused_key(slug));
    }

    /// Add and install in one go, without asking (the CLI): `target` picks
    /// the profile, which is made active.
    pub async fn install_collection_async(
        self: &Arc<Self>,
        input: String,
        include_optional: bool,
        target: ProfileTarget,
    ) -> Result<()> {
        let slug = self.add_collection_async(input).await?;
        let (name, recommends_new) = {
            let s = self.snapshot();
            let i = s.installs.iter().find(|i| i.slug == slug).ok_or_else(|| anyhow!("collection {slug} vanished"))?;
            (i.name.clone(), i.recommend_new_profile)
        };
        self.profile_for_collection(&slug, &name, target, recommends_new).await?;
        let profile = self.snapshot().game_state.active_profile.clone();
        self.begin_collection_install_async(&slug, &profile, false, include_optional).await
    }

    /// See [`Engine::add_collection`]. Returns the collection's slug.
    pub async fn add_collection_async(self: &Arc<Self>, input: String) -> Result<String> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let game_dir = self
            .game_dir()
            .ok_or_else(|| anyhow!("{} installation not found; set its folder in Settings", game.name()))?;
        if !self.nexus.has_api_key() {
            bail!("Log in to Nexus Mods first (Settings → Nexus Mods)");
        }
        let (domain, slug, revision) = parse_collection_reference(&input)?;
        if !domain.eq_ignore_ascii_case(game.nexus_domain()) {
            return Err(crate::games::other_game_error("This collection", &domain, game.as_ref()));
        }
        if self.snapshot().installs.iter().any(|i| i.slug == slug && i.stage.is_running()) {
            bail!("That collection is already being installed");
        }
        self.not_being_removed(&slug)?;
        let cancel = Arc::new(AtomicBool::new(false));
        self.mutate(|s| {
            s.installs.retain(|i| i.slug != slug);
            s.installs.push(CollectionInstall::new(&slug, revision.unwrap_or(0), cancel));
        });
        let added = self.read_added_collection(game, game_dir, &slug, revision).await;
        self.mutate(|s| {
            if let Some(v) = s.installs.iter_mut().find(|i| i.slug == slug) {
                match &added {
                    Ok(()) => v.stage = InstallStage::Added,
                    Err(e) => {
                        v.stage = InstallStage::Failed;
                        v.error = Some(format!("{e:#}"));
                        v.elapsed = Some(v.started.elapsed());
                    }
                }
            }
        });
        added.map(|()| slug)
    }

    /// Download the collection and fill in what the start dialog shows.
    async fn read_added_collection(
        self: &Arc<Self>,
        game: Arc<dyn GameSupport>,
        game_dir: PathBuf,
        slug: &str,
        revision: Option<u32>,
    ) -> Result<()> {
        let (meta, folder, _) = self.fetch_collection(game.id(), slug, revision).await?;
        let bytes = fs::read(folder.join("collection.json")).context("reading collection.json")?;
        let collection: CollectionJson = serde_json::from_slice(&bytes).context("parsing collection.json")?;
        let recommend_new_profile = serde_json::from_slice::<serde_json::Value>(&bytes)
            .ok()
            .and_then(|v| v.pointer("/collectionConfig/recommendNewProfile").and_then(serde_json::Value::as_bool))
            .unwrap_or(false);
        let installed_game_version = tokio::task::spawn_blocking(move || game.installed_version(&game_dir)).await.ok().flatten();
        let views = member_views(&collection);
        self.mutate(|s| {
            if let Some(v) = s.installs.iter_mut().find(|i| i.slug == slug) {
                v.name = if meta.name.is_empty() { collection.info.name.clone() } else { meta.name.clone() };
                v.revision = meta.revision;
                if v.author.is_empty() {
                    v.author = collection.info.author.clone();
                }
                v.summary = meta.summary.clone();
                v.instructions = collection.info.install_instructions.clone().filter(|t| !t.trim().is_empty());
                v.recommend_new_profile = recommend_new_profile;
                v.game_versions = collection.info.game_versions.clone().unwrap_or_default();
                v.installed_game_version = installed_game_version;
                v.members = views;
            }
        });
        Ok(())
    }

    /// See [`Engine::begin_collection_install`].
    pub async fn begin_collection_install_async(
        self: &Arc<Self>,
        slug: &str,
        profile: &str,
        switch: bool,
        include_optional: bool,
    ) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let game_dir = self
            .game_dir()
            .ok_or_else(|| anyhow!("{} installation not found; set its folder in Settings", game.name()))?;
        if !self.nexus.has_api_key() {
            bail!("Log in to Nexus Mods first (Settings → Nexus Mods)");
        }
        self.not_being_removed(slug)?;
        let revision = {
            let s = self.snapshot();
            if s.installs.iter().any(|i| i.slug == slug && i.stage.is_running()) {
                bail!("That collection is already being installed");
            }
            if !s.game_state.profiles.contains_key(profile) {
                bail!("There is no profile with id {profile}");
            }
            s.installs
                .iter()
                .find(|i| i.slug == slug)
                .map(|i| i.revision)
                .filter(|&r| r != 0)
                .or_else(|| s.game_state.collections.get(slug).map(|c| c.revision))
        };
        if switch {
            // Refused while another collection installs; deploys the profile's mods.
            self.switch_profile_async(profile).await?;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.mutate(|s| {
            let v = match s.installs.iter().position(|i| i.slug == slug) {
                Some(ix) => &mut s.installs[ix],
                None => {
                    s.installs.push(CollectionInstall::new(slug, revision.unwrap_or(0), cancel.clone()));
                    s.installs.last_mut().expect("just pushed")
                }
            };
            v.stage = InstallStage::Resolving;
            v.cancel = cancel.clone();
            v.started = Instant::now();
            v.elapsed = None;
            v.error = None;
            v.current_phase = None;
            v.paused = None;
            v.profile = Some(profile.to_string());
        });
        let premium = match self.nexus.user() {
            Some(u) => u.is_premium,
            None => self.nexus.validate().await.map(|u| u.is_premium).unwrap_or(false),
        };
        let started = Instant::now();
        let domain = game.nexus_domain().to_string();
        let result = self
            .run_collection(game, game_dir, domain, slug, revision, profile, include_optional, cancel.clone(), premium)
            .await;
        let was_cancelled = self.install_ended(slug, started, &cancel, &result);
        self.flush();
        if was_cancelled {
            self.notify(Level::Warning, "Collection install cancelled");
            return Ok(());
        }
        result
    }

    /// The install of `slug` came to its end: show how. True when the user
    /// cancelled it. Removing the collection waits for this.
    fn install_ended(&self, slug: &str, started: Instant, cancel: &AtomicBool, result: &Result<()>) -> bool {
        // Cancelled when it was already through: it is installed.
        let was_cancelled = result.is_err() && cancel.load(Ordering::Relaxed);
        self.dismiss_note(&paused_key(slug));
        self.mutate(|s| {
            if let Some(v) = s.installs.iter_mut().find(|i| i.slug == slug) {
                v.elapsed = Some(started.elapsed());
                v.current_phase = None;
                v.paused = None;
                match result {
                    Ok(()) => v.stage = InstallStage::Done,
                    Err(_) if was_cancelled => v.stage = InstallStage::Cancelled,
                    Err(e) => {
                        v.stage = InstallStage::Failed;
                        v.error = Some(format!("{e:#}"));
                    }
                }
            }
        });
        was_cancelled
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_collection(
        self: &Arc<Self>,
        game: Arc<dyn GameSupport>,
        game_dir: PathBuf,
        domain: String,
        slug: &str,
        revision: Option<u32>,
        profile: &str,
        include_optional: bool,
        cancel: Arc<AtomicBool>,
        premium: bool,
    ) -> Result<()> {
        // Fail before downloading gigabytes if deploying would be refused.
        // Files an import took over from Vortex are ours.
        let theirs = crate::deploy::vortex_deployed_not_adopted(
            &crate::games::deployment_roots(game.as_ref(), &game_dir),
            &self.paths.deployment_manifest(game.id()),
        );
        if theirs > 0 {
            bail!(
                "Vortex has {theirs} files deployed in {}. Purge them in Vortex first (Mods → Purge), \
                 so the two managers don't overwrite each other's files.",
                game_dir.display()
            );
        }
        // Reuses the archive and folder the add step left.
        let (meta, collection_folder, folder_name) = self.fetch_collection(game.id(), slug, revision).await?;
        if cancel.load(Ordering::Relaxed) {
            bail!(Cancelled);
        }
        self.install_from_folder(
            game,
            game_dir,
            domain,
            meta,
            collection_folder,
            folder_name,
            include_optional,
            cancel,
            premium,
            profile.to_string(),
        )
        .await
    }

    /// Resolve a collection revision and unpack its archive into staging
    /// (`collection-<slug>-rev<n>`), reusing what an earlier fetch left there.
    pub(crate) async fn fetch_collection(
        self: &Arc<Self>,
        game_id: &str,
        slug: &str,
        revision: Option<u32>,
    ) -> Result<(CollectionMeta, PathBuf, String)> {
        let slug = slug.to_string();
        // 1. Resolve the revision.
        let rev: RevisionGql = self
            .nexus
            .graphql(
                REVISION_QUERY,
                json!({ "slug": slug, "viewAdultContent": true, "revision": revision }),
                "collectionRevision",
            )
            .await
            .context("looking up the collection on Nexus Mods")?;
        let rev_no = rev.revision_number;
        let author = rev.collection.user.as_ref().and_then(|u| u.name.clone()).unwrap_or_default();
        self.mutate(|s| {
            if let Some(v) = s.installs.iter_mut().find(|i| i.slug == slug) {
                v.name = rev.collection.name.clone();
                v.revision = rev_no;
                v.author = author.clone();
                v.stage = InstallStage::DownloadingCollection;
            }
        });

        // 2. The collection archive (reuse if we already have this revision).
        let staging_root = self.paths.staging(game_id);
        let folder_name = format!("collection-{slug}-rev{rev_no}");
        let collection_folder = staging_root.join(&folder_name);
        let manifest_path = collection_folder.join("collection.json");
        if !manifest_path.is_file() {
            let tag = format!("collection:{slug}:{rev_no}");
            // `inspect` fetches collections of games that aren't managed:
            // their downloads go to that game's own index.
            let managed = self.snapshot().game.as_ref().is_some_and(|g| g.id == game_id);
            let find = |idx: &DownloadIndex| {
                idx.files.values().find(|d| d.name.as_deref() == Some(tag.as_str()) && d.path.is_file()).map(|d| d.path.clone())
            };
            let existing =
                if managed { find(&self.snapshot().downloads) } else { find(&DownloadIndex::load(&self.paths, game_id)) };
            let archive = match existing {
                Some(p) => p,
                None => {
                    let links = self.nexus.collection_download_links(&rev.download_link).await?;
                    let urls: Vec<String> = links.into_iter().map(|l| l.uri).collect();
                    let (dl_id, progress) =
                        self.register_active_download(&format!("{} (collection)", rev.collection.name), Some(&slug));
                    let dest = self.paths.downloads(game_id);
                    let res = self.downloader.download(&urls, &dest, Some(&format!("{slug}-{rev_no}.7z")), progress).await;
                    let done = match res {
                        Ok(f) => f,
                        Err(e) => {
                            self.finish_active_download(&dl_id, None);
                            return Err(e.context("downloading the collection archive"));
                        }
                    };
                    let entry = DownloadEntry {
                        id: dl_id.clone(),
                        file_name: done.path.file_name().unwrap_or_default().to_string_lossy().to_string(),
                        path: done.path.clone(),
                        size: done.size,
                        md5: None,
                        nexus: None,
                        origin: DownloadOrigin::Own,
                        finished_at: Utc::now(),
                        name: Some(tag.clone()),
                        version: Some(rev_no.to_string()),
                    };
                    if managed {
                        self.finish_active_download(&dl_id, Some(entry));
                    } else {
                        self.finish_active_download(&dl_id, None);
                        let mut idx = DownloadIndex::load(&self.paths, game_id);
                        idx.files.insert(entry.id.clone(), entry);
                        idx.save(&self.paths, game_id).context("saving the download index")?;
                    }
                    done.path
                }
            };
            // In place only once it is complete: `collection.json` is there
            // before the bundled mods are.
            let dest = collection_folder.clone();
            let unpacking = staging_root.join(format!("{folder_name}.extract"));
            tokio::task::spawn_blocking(move || {
                remove_tree(&unpacking).and_then(|()| remove_tree(&dest)).context("removing what an earlier try left")?;
                crate::archive::extract(&archive, &unpacking).inspect_err(|_| discard_tree(&unpacking))?;
                fs::rename(&unpacking, &dest).with_context(|| format!("finalizing {}", dest.display()))
            })
            .await??;
        }
        let meta = CollectionMeta {
            slug: slug.clone(),
            revision: rev_no,
            name: rev.collection.name.clone(),
            author: author.clone(),
            summary: rev.collection.summary.clone(),
            tile_image: rev.collection.tile_image.as_ref().and_then(|t| t.url.clone()),
        };
        Ok((meta, collection_folder, folder_name))
    }

    /// Install an unpacked collection (`collection.json`, `bundled/`, `patches/`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn install_from_folder(
        self: &Arc<Self>,
        game: Arc<dyn GameSupport>,
        game_dir: PathBuf,
        domain: String,
        meta: CollectionMeta,
        collection_folder: PathBuf,
        folder_name: String,
        include_optional: bool,
        cancel: Arc<AtomicBool>,
        premium: bool,
        profile: String,
    ) -> Result<()> {
        let slug = meta.slug.clone();
        let rev_no = meta.revision;
        let author = meta.author.clone();
        let manifest_path = collection_folder.join("collection.json");
        let collection: CollectionJson = serde_json::from_slice(&fs::read(&manifest_path).context("reading collection.json")?)
            .context("parsing collection.json")?;

        // 3. Members.
        let plans: Vec<Plan> = collection
            .mods
            .iter()
            .map(|m| Plan {
                spec: m.clone(),
                status: MemberStatus::Pending,
                payload: None,
                archive_md5: None,
                archive_size: None,
                resolved_file_id: None,
                resolved_version: None,
                install_started: false,
                resumes: 0,
                mod_id: None,
            })
            .collect();
        let views = member_views(&collection);
        let required = collection.mods.iter().filter(|m| !m.optional).count();
        let optional = collection.mods.len() - required;
        let skip_plugin_rules =
            self.snapshot().installs.iter().find(|i| i.slug == slug).is_some_and(|i| i.skip_plugin_rules);
        // Going on with a revision whose optional mods were wanted too.
        let include_optional = include_optional
            || self.snapshot().game_state.collections.get(&slug).is_some_and(|c| c.revision == rev_no && c.with_optional);
        // A new revision replaces the old one: its unpacked folder goes.
        let replaced = self
            .snapshot()
            .game_state
            .collections
            .get(&slug)
            .map(|c| c.folder.clone())
            .filter(|f| *f != folder_name && !f.is_empty() && !f.contains(['/', '\\']) && f != "..");
        if let Some(old) = replaced {
            let dir = self.paths.staging(game.id()).join(old);
            let _ = tokio::task::spawn_blocking(move || discard_tree(&dir)).await;
        }
        self.mutate_persisted(|s| {
            if let Some(v) = s.installs.iter_mut().find(|i| i.slug == slug) {
                v.members = views;
                v.stage = InstallStage::Preparing;
                v.instructions = collection.info.install_instructions.clone().filter(|t| !t.trim().is_empty());
                if v.name.is_empty() {
                    v.name = collection.info.name.clone();
                }
            }
            s.game_state.collections.insert(
                slug.clone(),
                CollectionEntry {
                    slug: slug.clone(),
                    name: if meta.name.is_empty() { collection.info.name.clone() } else { meta.name.clone() },
                    revision: rev_no,
                    author: Some(author.clone()).filter(|a| !a.is_empty()).or(Some(collection.info.author.clone())),
                    summary: meta.summary.clone(),
                    tile_image: meta.tile_image.clone(),
                    folder: folder_name.clone(),
                    installed_at: Utc::now(),
                    completed_at: None,
                    required,
                    optional,
                    failed: Vec::new(),
                    failures: Vec::new(),
                    unusable: Vec::new(),
                    with_optional: include_optional,
                    load_order: collection.load_orders(),
                    plugin_setup: game.loot().map(|_| collection.plugin_setup()),
                    skip_plugin_rules,
                },
            );
        });

        // The collection's INI tweaks are all on (upstream `genEnableIniTweaks`,
        // which drops their "(optional)." prefix first): they are baked into
        // the game's INIs by every deploy while its mods are enabled.
        let tweaks_folder = collection_folder.clone();
        let tweaks = tokio::task::spawn_blocking(move || crate::ini_tweaks::refresh(&tweaks_folder)).await.unwrap_or_default();
        if !tweaks.is_empty() {
            tracing::info!(collection = slug, "INI tweaks: {}", tweaks.join(", "));
        }

        let ctx = Arc::new(Ctx {
            engine: self.clone(),
            game: game.clone(),
            game_dir,
            domain: domain.clone(),
            slug: slug.clone(),
            collection_folder: collection_folder.clone(),
            cancel: cancel.clone(),
            plans: parking_lot::Mutex::new(plans),
            premium,
            profile: profile.clone(),
            // Mods go into an inactive profile without being deployed: they are
            // deployed when that profile is switched to. (Switching is refused
            // while a collection installs, so this holds for the whole install.)
            deploys: self.snapshot().game_state.active_profile == profile,
            undeployed: AtomicBool::new(false),
            dialog_deploy: parking_lot::Mutex::new(()),
        });
        let deploys = ctx.deploys;

        // 4. What do we already have?
        prepare(&ctx, include_optional).await?;
        ctx.cancelled()?;

        // 5. and 6. Download and install the members.
        let (tx, mut rx) = mpsc::unbounded_channel::<Event>();
        let mut tasks = JoinSet::new();
        if let Err(e) = self.install_members(&ctx, &tx, &mut rx, &mut tasks).await {
            // Nothing may go on behind the user's back (or a collection's that
            // is being removed): every member stops before this returns.
            let by_user = ctx.cancel.swap(true, Ordering::SeqCst);
            self.cancel_collection_downloads(&slug);
            while tasks.join_next().await.is_some() {}
            while let Ok(event) = rx.try_recv() {
                ctx.member_finished(event);
            }
            if !by_user {
                ctx.cancel.store(false, Ordering::SeqCst);
            }
            let (failures, unusable) = (ctx.failures(), ctx.unusable());
            self.mutate_persisted(|s| {
                if let Some(c) = s.game_state.collections.get_mut(&slug) {
                    c.failures = failures;
                    c.unusable = unusable;
                }
            });
            return Err(e);
        }
        ctx.cancelled()?;

        // 7. Rules, final deploy, load order.
        ctx.view(|v| v.stage = InstallStage::Finalizing);
        apply_collection_rules(&ctx, &collection);
        // Bethesda games: the collection's plugins and LOOT rules apply after
        // the profile's next full deploy, the one just below when it is the
        // active profile (upstream's parser runs right after the final deploy).
        if game.loot().is_some() {
            self.mutate_persisted(|s| {
                if let Some(p) = s.game_state.profiles.get_mut(&profile)
                    && !p.pending_plugin_setup.contains(&slug)
                {
                    p.pending_plugin_setup.push(slug.clone());
                }
            });
        }
        // Games with a load order: the collection's orders (upstream's
        // collection parser sets them) apply at the profile's next full
        // deploy, which matches them with what the game has and writes them.
        if let Some(order) = collection.load_orders()
            && !game.load_orders().is_empty()
        {
            let dir = self.paths.profile_dir(game.id(), &profile);
            if let Err(e) = crate::load_order::engine::store_collection_orders(game.as_ref(), &dir, &order) {
                tracing::warn!("storing the collection's load order: {e:#}");
            }
        }
        let deployed_files = if deploys {
            ctx.view(|v| v.stage = InstallStage::Deploying);
            ctx.cancelled()?;
            let summary = ctx.deploy(true).await?;
            // It isn't interrupted, but it doesn't make a cancelled install a finished one.
            ctx.cancelled()?;
            // The phase deploys already linked most files, so the final
            // deploy's `linked` is ~0: count what is deployed in total.
            Some(summary.report.linked + summary.report.unchanged)
        } else {
            None
        };
        // The curator's tools (after the deploy: a mod may bring them).
        self.set_up_collection_tools(&collection.tools);
        let failed: Vec<String> = ctx
            .plans
            .lock()
            .iter()
            .filter(|p| !p.spec.optional && matches!(p.status, MemberStatus::Failed | MemberStatus::Manual))
            .map(|p| p.spec.name.clone())
            .collect();
        let (failures, unusable) = (ctx.failures(), ctx.unusable());
        let left_out = match unusable.len() {
            0 => String::new(),
            1 => ". 1 mod doesn't work in the Mac version of the game".to_string(),
            n => format!(". {n} mods don't work in the Mac version of the game"),
        };
        self.mutate_persisted(|s| {
            if let Some(c) = s.game_state.collections.get_mut(&slug) {
                c.unusable = unusable;
                c.completed_at = Some(Utc::now());
                c.failed = failed.clone();
                c.failures = failures;
            }
        });
        let installed = ctx.plans.lock().iter().filter(|p| p.status == MemberStatus::Installed).count();
        let elapsed = self.snapshot().installs.iter().find(|i| i.slug == slug).map(|i| i.started.elapsed()).unwrap_or_default();
        if failed.is_empty() {
            let text = match deployed_files {
                Some(files) => format!(
                    "{}: {installed} mods installed and deployed in {} ({files} files deployed){left_out}",
                    collection.info.name,
                    fmt_duration(elapsed),
                ),
                None => {
                    let profile_name = self.snapshot().game_state.profiles.get(&profile).map(|p| p.name.clone()).unwrap_or_default();
                    format!(
                        "{}: {installed} mods installed in {} into profile \"{profile_name}\". They are deployed when you switch to it{left_out}.",
                        collection.info.name,
                        fmt_duration(elapsed),
                    )
                }
            };
            self.notify(Level::Success, text);
            Ok(())
        } else {
            self.notify(
                Level::Warning,
                format!("{}: {} required mods could not be installed", collection.info.name, failed.len()),
            );
            bail!("{} required mods failed: {}", failed.len(), failed.join(", "))
        }
    }

    /// Download the members (all phases at once, the earliest first) and
    /// install them phase by phase, each deployed before the next. The
    /// members work in `tasks`; on an error the caller stops them.
    async fn install_members(
        self: &Arc<Self>,
        ctx: &Arc<Ctx>,
        tx: &mpsc::UnboundedSender<Event>,
        rx: &mut mpsc::UnboundedReceiver<Event>,
        tasks: &mut JoinSet<()>,
    ) -> Result<()> {
        let download = |tasks: &mut JoinSet<()>, i: usize| {
            let (ctx, tx) = (ctx.clone(), tx.clone());
            tasks.spawn(async move {
                let r = download_member(&ctx, i).await;
                let _ = tx.send(Event::Downloaded(i, r));
            });
        };
        let mut to_download: Vec<(u32, usize)> = ctx
            .plans
            .lock()
            .iter()
            .enumerate()
            .filter(|(_, p)| p.status == MemberStatus::Pending)
            .map(|(i, p)| (p.spec.phase(), i))
            .collect();
        to_download.sort_unstable();
        for (_, i) in to_download {
            download(tasks, i);
        }

        ctx.view(|v| v.stage = InstallStage::Installing);
        let phases: BTreeSet<u32> = ctx
            .plans
            .lock()
            .iter()
            .filter(|p| p.status != MemberStatus::Skipped)
            .map(|p| p.spec.phase())
            .collect();
        for phase in phases {
            ctx.view(|v| v.current_phase = Some(phase));
            let mut installed_this_phase = 0usize;
            loop {
                ctx.cancelled()?;
                // Start installs that are ready.
                let ready: Vec<usize> = {
                    let mut plans = ctx.plans.lock();
                    plans
                        .iter_mut()
                        .enumerate()
                        .filter(|(_, p)| {
                            p.spec.phase() <= phase && p.status == MemberStatus::Downloaded && !p.install_started
                        })
                        .map(|(i, p)| {
                            p.install_started = true;
                            i
                        })
                        .collect()
                };
                for i in ready {
                    let (ctx, tx) = (ctx.clone(), tx.clone());
                    tasks.spawn(async move {
                        let r = install_member(&ctx, i).await;
                        let _ = tx.send(Event::Installed(i, r));
                    });
                }
                let phase_done = ctx
                    .plans
                    .lock()
                    .iter()
                    .filter(|p| p.spec.phase() <= phase)
                    .all(|p| p.status.is_terminal());
                if phase_done {
                    break;
                }
                let Ok(Some(event)) = tokio::time::timeout(POLL, rx.recv()).await else { continue };
                match event {
                    // Not the mod's fault: it has another go once there is room.
                    Event::Downloaded(i, Err(e)) if DiskFull::caused(&e) && ctx.cancelled().is_ok() => {
                        let resumes = ctx.plans.lock()[i].resumes;
                        ctx.out_of_space(&e, &self.paths.downloads(ctx.game.id()), resumes)?;
                        ctx.set_status(i, MemberStatus::Pending, Some(WAITS_FOR_SPACE.into()));
                        download(tasks, i);
                    }
                    Event::Installed(i, Err(e)) if DiskFull::caused(&e) && ctx.cancelled().is_ok() => {
                        let resumes = ctx.plans.lock()[i].resumes;
                        ctx.out_of_space(&e, &self.paths.staging(ctx.game.id()), resumes)?;
                        ctx.plans.lock()[i].install_started = false;
                        ctx.set_status(i, MemberStatus::Downloaded, Some(WAITS_FOR_SPACE.into()));
                    }
                    event => installed_this_phase += usize::from(ctx.member_finished(event)),
                }
            }
            if installed_this_phase > 0 && ctx.deploys {
                ctx.undeployed.store(false, Ordering::Release);
                ctx.view(|v| v.stage = InstallStage::Deploying);
                ctx.deploy(false).await.with_context(|| format!("deploying phase {phase}"))?;
                ctx.view(|v| v.stage = InstallStage::Installing);
            }
        }
        Ok(())
    }
}

const WAITS_FOR_SPACE: &str = "Waits for free disk space";

/// One row per collection member, all pending.
fn member_views(collection: &CollectionJson) -> Vec<MemberView> {
    collection
        .mods
        .iter()
        .map(|m| MemberView {
            name: m.name.clone(),
            version: m.version.clone().unwrap_or_default(),
            phase: m.phase(),
            optional: m.optional,
            source: match m.source.kind {
                SourceType::Nexus => "Nexus Mods",
                SourceType::Bundle => "Bundled",
                SourceType::Direct => "Direct",
                SourceType::Browse => "Browse",
                SourceType::Manual => "Manual",
                SourceType::Unknown => "Unknown",
            },
            status: MemberStatus::Pending,
            message: None,
            size: m.source.file_size,
            progress: None,
            mod_id: None,
            reused: None,
            instructions: m.instructions.clone().filter(|t| !t.trim().is_empty()),
        })
        .collect()
}

fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    } else {
        format!("{}m {:02}s", s / 60, s % 60)
    }
}

/// Mark members installed / skipped / already downloaded.
async fn prepare(ctx: &Arc<Ctx>, include_optional: bool) -> Result<()> {
    let engine = &ctx.engine;
    let mods = engine.snapshot().game_state.mods.clone();
    let vortex_files = {
        let engine = engine.clone();
        let game = ctx.game.id().to_string();
        tokio::task::spawn_blocking(move || engine.vortex_download_files(&game)).await?
    };
    let count = ctx.plans.lock().len();
    let mut hash_jobs: Vec<(usize, Vec<PathBuf>, String)> = Vec::new();

    for i in 0..count {
        let spec = ctx.plans.lock()[i].spec.clone();
        if spec.optional && !include_optional {
            ctx.set_status(i, MemberStatus::Skipped, Some("optional".into()));
            continue;
        }
        // Already installed (same file and same install options)?
        if let Some(existing) = find_installed(&mods, &spec, &ctx.slug) {
            let id = existing.id.clone();
            engine.mutate_persisted(|s| {
                if let Some(m) = s.game_state.mods.get_mut(&id)
                    && m.collection.is_none()
                {
                    m.collection = Some(ctx.slug.clone());
                }
                s.game_state.set_enabled_in(&ctx.profile, &id, true);
            });
            ctx.plans.lock()[i].mod_id = Some(id.clone());
            ctx.view(|v| {
                v.members[i].mod_id = Some(id);
                v.members[i].reused = Some("already installed");
            });
            ctx.set_status(i, MemberStatus::Installed, None);
            continue;
        }
        match spec.source.kind {
            SourceType::Bundle => {
                let expr = spec.source.file_expression.clone().unwrap_or_default();
                let dir = ctx.collection_folder.join("bundled").join(&expr);
                if dir.exists() {
                    ctx.plans.lock()[i].payload = Some(Payload::BundledDir(dir));
                    ctx.view(|v| v.members[i].reused = Some("bundled"));
                    ctx.set_status(i, MemberStatus::Downloaded, None);
                } else {
                    ctx.set_status(i, MemberStatus::Failed, Some(format!("bundled folder \"{expr}\" missing from collection")));
                }
            }
            SourceType::Browse | SourceType::Manual => {
                let msg = match (&spec.source.url, &spec.source.instructions) {
                    (Some(u), Some(t)) => format!("Download manually from {u}: {t}"),
                    (Some(u), None) => format!("Download manually from {u}"),
                    (None, Some(t)) => t.clone(),
                    (None, None) => "Needs a manual download".into(),
                };
                ctx.set_status(i, MemberStatus::Manual, Some(msg));
            }
            SourceType::Nexus | SourceType::Direct | SourceType::Unknown => {
                // Our own downloads first.
                let found = {
                    let s = engine.snapshot();
                    spec.source
                        .md5
                        .as_deref()
                        .and_then(|m| s.downloads.by_md5(m))
                        .or_else(|| spec.nexus_ids().and_then(|(m, f)| s.downloads.by_nexus(m, f)))
                        .map(|d| (d.clone(), s.downloads.broken.contains_key(&d.id)))
                };
                // A damaged one would only fail again: download it anew. The
                // same file on the website always has the same checksum.
                let found = match found {
                    Some((d, broken)) if d.origin == DownloadOrigin::Own && (broken || differs(d.md5.as_deref(), spec.source.md5.as_deref())) => {
                        tracing::info!(archive = %d.path.display(), "downloading a damaged archive again");
                        engine.delete_downloads(std::slice::from_ref(&d.id))?;
                        None
                    }
                    found => found.map(|(d, _)| (d.path, d.md5, d.size)),
                };
                if let Some((path, md5, size)) = found {
                    let mut plans = ctx.plans.lock();
                    plans[i].payload = Some(Payload::Archive(path));
                    plans[i].archive_md5 = md5;
                    plans[i].archive_size = Some(size);
                    drop(plans);
                    ctx.view(|v| v.members[i].reused = Some("downloaded before"));
                    ctx.set_status(i, MemberStatus::Downloaded, None);
                    continue;
                }
                // Upstream Vortex's downloads: same size (or the mod id in the name), then md5.
                if let Some(md5) = spec.source.md5.clone() {
                    let mut candidates: Vec<PathBuf> = match spec.source.file_size {
                        Some(size) => vortex_files.iter().filter(|(_, s)| *s == size).map(|(p, _)| p.clone()).collect(),
                        None => Vec::new(),
                    };
                    if candidates.is_empty() {
                        if let Some((mod_id, _)) = spec.nexus_ids() {
                            let needle = format!("-{mod_id}-");
                            candidates = vortex_files
                                .iter()
                                .filter(|(p, _)| p.file_name().is_some_and(|n| n.to_string_lossy().contains(&needle)))
                                .map(|(p, _)| p.clone())
                                .collect();
                        }
                    }
                    if !candidates.is_empty() {
                        hash_jobs.push((i, candidates, md5));
                    }
                }
            }
        }
    }

    // Hash Vortex candidates in parallel.
    if !hash_jobs.is_empty() {
        let engine2 = engine.clone();
        let matches: Vec<(usize, PathBuf, String, u64)> = tokio::task::spawn_blocking(move || {
            use rayon::prelude::*;
            hash_jobs
                .par_iter()
                .filter_map(|(i, candidates, md5)| {
                    candidates.iter().find_map(|p| {
                        let h = engine2.cached_md5(p).ok()?;
                        h.eq_ignore_ascii_case(md5).then(|| (*i, p.clone(), h, p.metadata().map(|m| m.len()).unwrap_or(0)))
                    })
                })
                .collect()
        })
        .await?;
        for (i, path, md5, size) in matches {
            {
                let mut plans = ctx.plans.lock();
                plans[i].payload = Some(Payload::Archive(path.clone()));
                plans[i].archive_md5 = Some(md5.clone());
                plans[i].archive_size = Some(size);
            }
            // Remember it so later installs find it instantly.
            let nexus = ctx.plans.lock()[i]
                .spec
                .nexus_ids()
                .map(|(m, f)| NexusRef { domain: ctx.domain.clone(), mod_id: m, file_id: f });
            let entry = DownloadEntry {
                id: format!("vortex:{}", path.display()),
                file_name: path.file_name().unwrap_or_default().to_string_lossy().to_string(),
                path,
                size,
                md5: Some(md5),
                nexus,
                origin: DownloadOrigin::Vortex,
                finished_at: Utc::now(),
                name: None,
                version: None,
            };
            engine.mutate_persisted(|s| {
                s.downloads.files.insert(entry.id.clone(), entry);
            });
            ctx.view(|v| v.members[i].reused = Some("Vortex download"));
            ctx.set_status(i, MemberStatus::Downloaded, None);
        }
    }
    Ok(())
}

/// Both checksums are known and not the same.
fn differs(a: Option<&str>, b: Option<&str>) -> bool {
    a.zip(b).is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !a.eq_ignore_ascii_case(b))
}

pub(crate) fn find_installed<'a>(mods: &'a BTreeMap<String, ModEntry>, spec: &CollectionMod, slug: &str) -> Option<&'a ModEntry> {
    let spec_hash = spec.spec_hash();
    mods.values().find(|m| {
        if m.mod_type == "collection" {
            return false;
        }
        if let (Some(tag), Some(mtag)) = (&spec.source.tag, &m.tag) {
            if tag == mtag && m.collection.as_deref() == Some(slug) {
                return true;
            }
        }
        let same_file = match (spec.nexus_ids(), &m.nexus) {
            (Some((mid, fid)), Some(n)) => n.mod_id == mid && n.file_id == fid,
            _ => spec.source.md5.as_deref().is_some_and(|md5| m.archive_md5.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(md5))),
        };
        same_file && m.file_list_hash == spec_hash
    })
}

/// The newest version of a mod's file, and its version number.
async fn resolve_newest(ctx: &Ctx, mod_id: u64, file_id: u64) -> Result<(u64, Option<String>)> {
    Ok(newest_file(&ctx.engine.nexus.mod_files(&ctx.domain, mod_id).await?, file_id))
}

fn newest_file(files: &ModFiles, file_id: u64) -> (u64, Option<String>) {
    let mut current = file_id;
    // Follow the update chain old → new.
    for _ in 0..64 {
        let next = files
            .file_updates
            .iter()
            .filter(|u| u.old_file_id == current)
            .max_by_key(|u| u.uploaded_timestamp.unwrap_or(0))
            .map(|u| u.new_file_id);
        match next {
            Some(n) if n != current => current = n,
            _ => break,
        }
    }
    let version = files.files.iter().find(|f| f.file_id == current).and_then(|f| f.version.clone());
    (current, version.filter(|v| !v.is_empty()))
}

async fn download_member(ctx: &Arc<Ctx>, i: usize) -> Result<Downloaded> {
    let engine = ctx.engine.clone();
    ctx.cancelled()?;
    let spec = ctx.plans.lock()[i].spec.clone();
    let name = spec.source.logical_filename.clone().unwrap_or_else(|| spec.name.clone());
    if spec.source.kind == SourceType::Direct {
        let url = spec.source.url.clone().ok_or_else(|| anyhow!("direct download without a URL"))?;
        let _permit = ctx.slot(i, &engine.dl_sem).await?;
        return finish_download(ctx, i, &spec, vec![url], None, spec.version.clone(), &name).await;
    }
    let (mod_id, file_id) = spec.nexus_ids().ok_or_else(|| anyhow!("no Nexus mod/file id"))?;
    let policy = spec.source.update_policy;
    let curators = (file_id, spec.version.clone());
    let (mut fid, mut version) = match policy {
        UpdatePolicy::Latest => resolve_newest(ctx, mod_id, file_id).await.unwrap_or(curators),
        _ => curators,
    };

    if !ctx.premium {
        // Free accounts: the website hands out a download key once the user
        // clicks "Slow download"; it comes back to us as an nxm:// link.
        let _manual = ctx.slot(i, &engine.manual_sem).await?;
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        engine.nxm_waiters.lock().insert((mod_id, fid), tx);
        ctx.set_status(i, MemberStatus::Downloading, Some("Click \"Slow download\" on the page that just opened".into()));
        let page = crate::nexus::NexusClient::file_page_url(&ctx.domain, mod_id, fid);
        let _ = crate::ipc::open_url(&page);
        let started = Instant::now();
        let auth = loop {
            tokio::select! {
                r = &mut rx => break r.map_err(|_| anyhow!("download cancelled")),
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    if let Err(e) = ctx.cancelled() {
                        break Err(e);
                    }
                    if started.elapsed() > Duration::from_secs(20 * 60) {
                        break Err(anyhow!("timed out waiting for the website download; open {page}"));
                    }
                }
            }
        };
        engine.nxm_waiters.lock().remove(&(mod_id, fid));
        let (key, expires) = auth?;
        drop(_manual);
        let links = engine.nexus.download_links(&ctx.domain, mod_id, fid, Some((&key, expires))).await?;
        let _permit = ctx.slot(i, &engine.dl_sem).await?;
        let nexus = NexusRef { domain: ctx.domain.clone(), mod_id, file_id: fid };
        return finish_download(ctx, i, &spec, links.into_iter().map(|l| l.uri).collect(), Some(nexus), version, &name).await;
    }

    let _permit = ctx.slot(i, &engine.dl_sem).await?;
    let links = match engine.nexus.download_links(&ctx.domain, mod_id, fid, None).await {
        Ok(l) => l,
        Err(e) if policy == UpdatePolicy::Prefer => {
            let newer = resolve_newest(ctx, mod_id, file_id).await?;
            if newer.0 == fid {
                return Err(e);
            }
            (fid, version) = newer;
            engine.nexus.download_links(&ctx.domain, mod_id, fid, None).await?
        }
        Err(e) => return Err(e),
    };
    let nexus = NexusRef { domain: ctx.domain.clone(), mod_id, file_id: fid };
    finish_download(ctx, i, &spec, links.into_iter().map(|l| l.uri).collect(), Some(nexus), version, &name).await
}

async fn finish_download(
    ctx: &Arc<Ctx>,
    i: usize,
    spec: &CollectionMod,
    urls: Vec<String>,
    nexus: Option<NexusRef>,
    version: Option<String>,
    name: &str,
) -> Result<Downloaded> {
    let engine = ctx.engine.clone();
    let file_id = nexus.as_ref().map_or(0, |n| n.file_id);
    let version = version.or_else(|| spec.version.clone());
    ctx.set_status(i, MemberStatus::Downloading, None);
    // Through the download queue: an interrupted download continues where
    // it stopped the next time the collection installs.
    let source = match &nexus {
        Some(n) => crate::state::DownloadSource::Nexus { domain: n.domain.clone(), mod_id: n.mod_id, file_id: n.file_id },
        None => crate::state::DownloadSource::Direct { urls: urls.clone() },
    };
    let id = engine.enqueue_download(crate::download_queue::DownloadRequest {
        name: name.to_string(),
        source,
        file_name_hint: Some(name.to_string()),
        version: version.clone(),
        collection: Some(ctx.slug.clone()),
        then: crate::state::AfterDownload::Keep,
    })?;
    let progress = engine.begin_fetch(&id).ok_or_else(|| anyhow!("{name} is already being downloaded"))?;
    // Cancelled just before it was in the list `cancel_collection_install` goes through.
    if ctx.cancel.load(Ordering::SeqCst) {
        progress.cancel();
    }
    ctx.view(|v| v.members[i].progress = Some(progress.clone()));
    let result = engine.fetch(ctx.game.id(), &id, &urls, &progress).await;
    ctx.view(|v| v.members[i].progress = None);
    let entry = result?;
    let md5 = entry.md5.clone().unwrap_or_default();
    if let Some(expected) = &spec.source.md5 {
        if !expected.eq_ignore_ascii_case(&md5) && spec.source.update_policy == UpdatePolicy::Exact {
            tracing::warn!(member = spec.name, "downloaded archive md5 differs from the collection's");
        }
    }
    Ok(Downloaded { path: entry.path, md5: Some(md5), size: entry.size, file_id, version })
}

async fn install_member(ctx: &Arc<Ctx>, i: usize) -> Result<String> {
    let engine = ctx.engine.clone();
    let _permit = ctx.slot(i, &engine.install_sem).await?;
    ctx.set_status(i, MemberStatus::Installing, None);
    let plan = ctx.plans.lock()[i].clone();
    let spec = plan.spec.clone();
    let payload = plan.payload.clone().ok_or_else(|| anyhow!("no archive"))?;
    // The curator's instructions for this mod show while it installs and
    // stay until closed (upstream `withInstructions`: the overlay).
    if let Some(text) = spec.instructions.as_deref().filter(|t| !t.trim().is_empty()) {
        engine.show_overlay(super::manage::Overlay {
            id: format!("install-instructions-{}", spec.source.tag.as_deref().unwrap_or(&spec.name)),
            title: spec.name.clone(),
            text: text.to_string(),
            collection: Some(ctx.slug.clone()),
        });
    }
    let staging_root = engine.paths.staging(ctx.game.id());
    let short_name = crate::fsops::shorten_name(&spec.name, crate::fsops::MAX_FOLDER_NAME);
    let version = plan.resolved_version.clone().or_else(|| spec.version.clone());
    let wanted = match spec.nexus_ids() {
        Some((m, _)) => format!(
            "{short_name}-{m}-{}",
            crate::fsops::shorten_name(version.as_deref().unwrap_or_default(), 40)
        ),
        None => short_name,
    };
    // Reserve a folder name atomically so parallel installs can't collide.
    fs::create_dir_all(&staging_root)?;
    let folder = {
        let taken: BTreeSet<String> = engine.snapshot().game_state.mods.keys().cloned().collect();
        let base = crate::fsops::sanitize_file_name(wanted.trim_end_matches('-'));
        let mut n = 1;
        loop {
            let name = if n == 1 { base.clone() } else { format!("{base} ({n})") };
            if !taken.contains(&name) {
                match fs::create_dir(staging_root.join(&name)) {
                    Ok(()) => break name,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    // Anything else fails the same way for every suffix.
                    Err(e) => {
                        return Err(anyhow::Error::new(e)
                            .context(format!("creating the staging folder {}", staging_root.join(&name).display())));
                    }
                }
            }
            n += 1;
        }
    };
    let reserved = staging_root.join(&folder);

    let game = ctx.game.clone();
    let game_dir = ctx.game_dir.clone();
    let collection_folder = ctx.collection_folder.clone();
    let spec2 = spec.clone();
    let folder2 = folder.clone();
    // A member without recorded choices asks, as upstream's does, after
    // deploying what the collection installed so far.
    let ctx2 = ctx.clone();
    let prompt = engine.install_prompt_with(ctx.cancel.clone(), move || ctx2.deploy_before_dialog());
    let archive_path = match &payload {
        Payload::Archive(p) => Some(p.clone()),
        Payload::BundledDir(_) => None,
    };
    let outcome = tokio::task::spawn_blocking(move || -> Result<crate::install::pipeline::InstallOutcome> {
        let source = match &payload {
            Payload::Archive(p) | Payload::BundledDir(p) => p.clone(),
        };
        let req = InstallRequest {
            archive: &source,
            game: game.as_ref(),
            game_dir: &game_dir,
            staging_root: &staging_root,
            folder: &folder2,
            mod_name: &spec2.name,
            choices: spec2.choices.as_ref(),
            file_list: spec2.hashes.as_deref(),
            unattended: true,
            prompt: prompt.as_deref(),
            nexus_mod_id: spec2.nexus_ids().map(|(m, _)| m),
        };
        let mut outcome = install(&req)?;
        if let Some(patches) = spec2.patches.as_ref().filter(|p| !p.is_empty()) {
            let patch_dir = collection_folder.join("patches").join(&spec2.name);
            outcome.warnings.extend(apply_patches(&staging_root.join(&folder2), &patch_dir, patches)?);
        }
        Ok(outcome)
    })
    .await?;
    let outcome = match outcome {
        Ok(o) => o,
        Err(e) => {
            let _ = tokio::task::spawn_blocking(move || discard_tree(&reserved)).await;
            let download =
                archive_path.and_then(|path| engine.snapshot().downloads.files.values().find(|d| d.path == path).cloned());
            // "Delete" in the "Archive damaged" dialog (upstream `queryContinue`).
            if e.downcast_ref::<DeleteArchive>().is_some() {
                return Err(engine.archive_install_failed(e, download.as_ref()));
            }
            // The next try downloads it again (`prepare`).
            if e.downcast_ref::<ArchiveBroken>().is_some()
                && let Some(d) = download
            {
                engine.mutate_persisted(|s| s.downloads.broken.insert(d.id, format!("{e:#}")));
            }
            return Err(e);
        }
    };
    for w in outcome.warnings.iter().take(3) {
        tracing::warn!(member = spec.name, "{w}");
    }
    let mod_root = staging_root_for(&engine, ctx.game.id()).join(&folder);
    let file_overrides = spec
        .file_overrides
        .as_ref()
        .map(|o| relativize_overrides(o, &mod_root))
        .unwrap_or_default();
    let entry = ModEntry {
        id: folder.clone(),
        name: spec.name.clone(),
        version,
        mod_type: spec
            .details
            .as_ref()
            .and_then(|d| d.kind.clone())
            .filter(|t| !t.is_empty() && outcome.mod_type.is_empty())
            .unwrap_or(outcome.mod_type.clone()),
        // Enabled below, in the profile the collection installs into.
        enabled: false,
        installed_at: Utc::now(),
        archive_name: match &plan.payload {
            Some(Payload::Archive(p)) => p.file_name().map(|n| n.to_string_lossy().to_string()),
            _ => None,
        },
        archive_md5: plan.archive_md5.clone().or(spec.source.md5.clone()),
        archive_size: plan.archive_size,
        nexus: spec.nexus_ids().map(|(m, f)| NexusRef {
            domain: ctx.domain.clone(),
            mod_id: m,
            file_id: plan.resolved_file_id.filter(|&x| x != 0).unwrap_or(f),
        }),
        collection: Some(ctx.slug.clone()),
        tag: spec.source.tag.clone(),
        author: spec.author.clone(),
        category: spec.details.as_ref().and_then(|d| d.category.clone()),
        installer: outcome.installer.clone(),
        installer_choices: spec.choices.clone(),
        patches: spec.patches.clone(),
        file_list_hash: spec.spec_hash(),
        file_overrides,
        rules: Vec::new(),
        attributes: {
            let mut a = outcome.attributes.clone();
            if !outcome.warnings.is_empty() {
                a.insert("installWarnings".into(), json!(outcome.warnings));
            }
            a
        },
    };
    engine.mutate_persisted(|s| {
        s.game_state.mods.insert(folder.clone(), entry);
        s.game_state.set_enabled_in(&ctx.profile, &folder, true);
    });
    ctx.undeployed.store(true, Ordering::Release);
    Ok(folder)
}

fn staging_root_for(engine: &Engine, game: &str) -> PathBuf {
    engine.paths.staging(game)
}

/// Collection fileOverrides are the author's absolute paths; keep the part
/// starting at a top-level folder this mod actually contains.
fn relativize_overrides(overrides: &[String], mod_root: &Path) -> Vec<String> {
    let tops: Vec<String> = fs::read_dir(mod_root)
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_lowercase()).collect())
        .unwrap_or_default();
    overrides
        .iter()
        .filter_map(|o| {
            let parts: Vec<&str> = o.split(['\\', '/']).filter(|p| !p.is_empty()).collect();
            let start = parts.iter().position(|p| tops.contains(&p.to_lowercase()))?;
            Some(parts[start..].join("/"))
        })
        .collect()
}

/// Apply BSDIFF40 patches recorded by the collection. Returns warnings; only
/// a full disk is an error.
pub(super) fn apply_patches(mod_dir: &Path, patch_dir: &Path, patches: &BTreeMap<String, String>) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    for (rel, expected_crc) in patches {
        // Patch paths come from the collection: never patch outside the mod.
        let Some(rel_native) = crate::fsops::confined_rel(rel).filter(|r| !r.as_os_str().is_empty()) else {
            warnings.push(format!("{rel}: patch skipped, the path points outside the mod"));
            continue;
        };
        let src = mod_dir.join(&rel_native);
        let diff = patch_dir.join(format!("{}.diff", rel_native.display()));
        let result = (|| -> Result<bool> {
            let old = fs::read(&src).with_context(|| format!("reading {}", src.display()))?;
            let crc = format!("{:08X}", crc32fast::hash(&old));
            if !crc.eq_ignore_ascii_case(expected_crc) {
                return Ok(false);
            }
            let patch = fs::read(&diff).with_context(|| format!("reading patch {}", diff.display()))?;
            let patcher = qbsdiff::Bspatch::new(&patch)?;
            let mut out = Vec::with_capacity(patcher.hint_target_size() as usize);
            patcher.apply(&old, std::io::Cursor::new(&mut out))?;
            let tmp = src.with_extension("patched");
            fs::write(&tmp, &out).and_then(|()| fs::rename(&tmp, &src)).inspect_err(|_| {
                let _ = fs::remove_file(&tmp);
            })?;
            Ok(true)
        })();
        match result {
            Ok(true) => {}
            Ok(false) => warnings.push(format!("{rel}: checksum differs from the collection's, patch skipped")),
            Err(e) if DiskFull::caused(&e) => return Err(e.context(DiskFull::at(mod_dir))),
            Err(e) => warnings.push(format!("{rel}: patch failed: {e:#}")),
        }
    }
    Ok(warnings)
}

fn resolve_ref(r: &ModReference, plans: &[Plan], mods: &BTreeMap<String, ModEntry>) -> Option<String> {
    if let Some(tag) = &r.tag {
        if let Some(p) = plans.iter().find(|p| p.spec.source.tag.as_deref() == Some(tag)) {
            if let Some(id) = &p.mod_id {
                return Some(id.clone());
            }
        }
    }
    if let Some(repo) = &r.repo {
        if let Some(mid) = repo.mod_id {
            let fuzzy = r.is_fuzzy();
            let hit = plans.iter().find(|p| {
                p.spec.nexus_ids().is_some_and(|(m, f)| m == mid && (fuzzy || repo.file_id.is_none_or(|rf| rf == f)))
            });
            if let Some(id) = hit.and_then(|p| p.mod_id.clone()) {
                return Some(id);
            }
            if let Some(m) = mods.values().find(|m| {
                m.nexus.as_ref().is_some_and(|n| n.mod_id == mid && (fuzzy || repo.file_id.is_none_or(|rf| rf == n.file_id)))
            }) {
                return Some(m.id.clone());
            }
        }
    }
    if let Some(md5) = &r.file_md5 {
        if let Some(id) = plans
            .iter()
            .find(|p| p.spec.source.md5.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(md5)))
            .and_then(|p| p.mod_id.clone())
        {
            return Some(id);
        }
        if let Some(m) = mods.values().find(|m| m.archive_md5.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(md5))) {
            return Some(m.id.clone());
        }
    }
    if let Some(name) = &r.logical_file_name {
        if let Some(id) = plans
            .iter()
            .find(|p| p.spec.source.logical_filename.as_deref() == Some(name.as_str()))
            .and_then(|p| p.mod_id.clone())
        {
            return Some(id);
        }
    }
    None
}

/// Apply `modRules` (before/after etc.) between installed members.
fn apply_collection_rules(ctx: &Ctx, collection: &CollectionJson) {
    let plans = ctx.plans.lock().clone();
    let mods = ctx.engine.snapshot().game_state.mods.clone();
    let mut new_rules: Vec<(String, ModRule)> = Vec::new();
    for rule in &collection.mod_rules {
        let kind = match rule.kind.as_str() {
            "before" => RuleKind::Before,
            "after" => RuleKind::After,
            "requires" => RuleKind::Requires,
            "conflicts" => RuleKind::Conflicts,
            "recommends" => RuleKind::Recommends,
            "provides" => RuleKind::Provides,
            _ => continue,
        };
        let (Some(src), Some(dst)) = (resolve_ref(&rule.source, &plans, &mods), resolve_ref(&rule.reference, &plans, &mods)) else {
            continue;
        };
        if src != dst {
            new_rules.push((src, ModRule { kind, target: dst }));
        }
    }
    let count = new_rules.len();
    ctx.engine.mutate_persisted(|s| {
        for (src, rule) in new_rules {
            let ordering = matches!(rule.kind, RuleKind::Before | RuleKind::After);
            let target_id = rule.target.clone();
            if ordering {
                // Replace any existing ordering rule between the pair.
                if let Some(t) = s.game_state.mods.get_mut(&target_id) {
                    t.rules.retain(|r| !(r.target == src && matches!(r.kind, RuleKind::Before | RuleKind::After)));
                }
            }
            if let Some(m) = s.game_state.mods.get_mut(&src) {
                if ordering {
                    m.rules.retain(|r| !(r.target == target_id && matches!(r.kind, RuleKind::Before | RuleKind::After)));
                }
                if !m.rules.contains(&rule) {
                    m.rules.push(rule);
                }
            }
        }
    });
    tracing::info!(rules = count, "applied collection rules");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{AppPaths, Settings};

    fn write(path: &Path, data: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn md5_hex(data: &[u8]) -> String {
        use md5::{Digest, Md5};
        hex::encode(Md5::digest(data))
    }

    #[test]
    fn patches_stay_inside_the_mod() {
        let tmp = tempfile::tempdir().unwrap();
        let mod_dir = tmp.path().join("staging/mod");
        let patch_dir = tmp.path().join("collection/patches/mod");
        fs::create_dir_all(&mod_dir).unwrap();
        fs::create_dir_all(&patch_dir).unwrap();
        // A file next to staging that a hostile collection aims at.
        let victim = tmp.path().join("victim.txt");
        fs::write(&victim, b"keep me").unwrap();
        let crc = format!("{:08X}", crc32fast::hash(b"keep me"));
        let patches: BTreeMap<String, String> =
            [("../../victim.txt".to_string(), crc.clone()), ("C:/victim.txt".to_string(), crc)].into();
        let warnings = apply_patches(&mod_dir, &patch_dir, &patches).unwrap();
        assert_eq!(warnings.len(), 2);
        assert!(warnings.iter().all(|w| w.contains("outside the mod")), "{warnings:?}");
        assert_eq!(fs::read(&victim).unwrap(), b"keep me");
    }

    const CP: &str = "cyberpunk2077";

    /// An engine with a fake game, and a collection of `mods` (name, files)
    /// bundled with it, unpacked and ready to install.
    struct Bench {
        tmp: tempfile::TempDir,
        engine: Arc<Engine>,
        cancel: Arc<AtomicBool>,
    }

    impl Bench {
        fn new(mods: &[(&str, &[&str])]) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let paths = AppPaths { root: tmp.path().join("data") };
            let game_dir = tmp.path().join("game");
            write(&game_dir.join("bin/x64/Cyberpunk2077.exe"), b"exe");
            let mut settings = Settings { active_game: Some(CP.into()), reuse_vortex_downloads: false, ..Default::default() };
            settings.game_paths.insert(CP.into(), game_dir.clone());
            fs::create_dir_all(&paths.root).unwrap();
            settings.save(&paths).unwrap();
            let engine = Engine::with_paths(paths).unwrap();
            assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch the real game");
            let bench = Self { tmp, engine, cancel: Arc::new(AtomicBool::new(false)) };
            for (name, files) in mods {
                for f in *files {
                    write(&bench.folder().join("bundled").join(name).join(f), name.as_bytes());
                }
            }
            let members: Vec<serde_json::Value> = mods
                .iter()
                .enumerate()
                .map(|(i, (name, _))| {
                    json!({ "name": name, "version": "1.0", "optional": name.starts_with("Optional"), "domainName": CP,
                        "source": { "type": "bundle", "fileExpression": name, "tag": format!("t{i}") }, "phase": 0 })
                })
                .collect();
            let manifest = json!({ "info": { "author": "tester", "name": "Test", "domainName": CP }, "mods": members });
            write(&bench.folder().join("collection.json"), &serde_json::to_vec(&manifest).unwrap());
            bench
        }

        fn folder(&self) -> PathBuf {
            self.staging().join("collection-test-rev1")
        }

        fn staging(&self) -> PathBuf {
            self.engine.paths.staging(CP)
        }

        /// Install it on another thread, as the app does.
        fn install(&self, include_optional: bool) -> std::thread::JoinHandle<Result<()>> {
            self.cancel.store(false, Ordering::SeqCst);
            let cancel = self.cancel.clone();
            self.engine.mutate(|s| s.installs = vec![CollectionInstall::new("test", 1, cancel.clone())]);
            let (engine, folder) = (self.engine.clone(), self.folder());
            let game_dir = self.tmp.path().join("game");
            let meta = CollectionMeta {
                slug: "test".into(),
                revision: 1,
                name: "Test".into(),
                author: "tester".into(),
                summary: None,
                tile_image: None,
            };
            std::thread::spawn(move || {
                let profile = engine.snapshot().game_state.active_profile.clone();
                let (game, folder_name) = (engine.game().unwrap(), "collection-test-rev1".to_string());
                let (this, started) = (engine.clone(), Instant::now());
                engine.block_on(async move {
                    let result = this
                        .install_from_folder(
                            game, game_dir, CP.into(), meta, folder, folder_name, include_optional, cancel.clone(), true, profile,
                        )
                        .await;
                    this.install_ended("test", started, &cancel, &result);
                    result
                })
            })
        }

        fn view(&self) -> CollectionInstall {
            self.engine.snapshot().installs[0].clone()
        }

        fn wait_for(&self, what: &str, cond: impl Fn(&Engine) -> bool) {
            let start = Instant::now();
            while !cond(&self.engine) {
                assert!(start.elapsed() < Duration::from_secs(20), "never happened: {what}; {:#?}", self.view());
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        /// What is in the staging folder besides the collection's own folder.
        fn staged(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(self.staging())
                .unwrap()
                .flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n != "collection-test-rev1")
                .collect();
            names.sort();
            names
        }
    }

    const TWO_MODS: &[(&str, &[&str])] = &[("Mod A", &["archive/pc/mod/a.archive"]), ("Mod B", &["archive/pc/mod/b.archive"])];

    /// The disk filled up during a large install: mods used to fail one after
    /// the other, and "Archive damaged" offered to install half of one.
    #[test]
    fn a_full_disk_pauses_the_install_until_there_is_room() {
        let bench = Bench::new(TWO_MODS);
        bench.engine.set_interactive(true);
        let full = bench.staging().join(crate::install::pipeline::TEST_DISK_FULL);
        write(&full, b"");
        let run = bench.install(false);
        bench.wait_for("paused", |e| e.snapshot().installs[0].paused.is_some());
        bench.wait_for("both wait", |e| {
            e.snapshot().installs[0].members.iter().all(|m| m.message.as_deref() == Some(WAITS_FOR_SPACE) || m.status == MemberStatus::Downloaded)
        });
        assert_eq!(bench.view().count(MemberStatus::Failed), 0);
        assert_eq!(bench.view().status_label(), "Paused");
        let note = bench.engine.snapshot().notifications.iter().find(|n| n.text.contains("is paused")).cloned().expect("the user is told");
        assert!(bench.engine.snapshot().install_question.is_none(), "nothing is wrong with the archives");

        // Still full: it pauses again instead of failing.
        bench.engine.continue_collection_install("test");
        bench.wait_for("paused again", |e| e.snapshot().installs[0].paused.is_some());

        fs::remove_file(&full).unwrap();
        let again = |e: &Engine| e.snapshot().notifications.iter().find(|n| n.extra.key == note.extra.key).map(|n| n.id);
        bench.wait_for("the note", |e| again(e).is_some());
        bench.engine.run_note_action(again(&bench.engine).unwrap(), 0);
        run.join().unwrap().unwrap();
        assert_eq!(bench.view().count(MemberStatus::Installed), 2, "{:#?}", bench.view());
        assert!(bench.tmp.path().join("game/archive/pc/mod/b.archive").is_file());
        assert!(!bench.engine.snapshot().notifications.iter().any(|n| n.text.contains("is paused")));
    }

    /// Two mods fail on the full drive, and the user makes room and resumes
    /// before the second failure is looked at: it says nothing about now.
    #[test]
    fn an_old_failure_does_not_pause_a_resumed_install() {
        let bench = Bench::new(TWO_MODS);
        let engine = &bench.engine;
        engine.set_interactive(true);
        engine.mutate(|s| s.installs = vec![CollectionInstall::new("test", 1, bench.cancel.clone())]);
        let ctx = Ctx {
            engine: engine.clone(),
            game: engine.game().unwrap(),
            game_dir: bench.tmp.path().join("game"),
            domain: CP.into(),
            slug: "test".into(),
            collection_folder: bench.folder(),
            cancel: bench.cancel.clone(),
            plans: Default::default(),
            premium: false,
            profile: engine.snapshot().game_state.active_profile.clone(),
            deploys: false,
            undeployed: AtomicBool::new(false),
            dialog_deploy: parking_lot::Mutex::new(()),
        };
        let full = |resumes| ctx.out_of_space(&anyhow!("full"), bench.tmp.path(), resumes).unwrap();
        let began = ctx.resumes();
        full(began);
        assert!(ctx.paused());
        engine.continue_collection_install("test");
        engine.continue_collection_install("test"); // a second click changes nothing
        full(began);
        assert!(!ctx.paused(), "there is room now");
        assert!(!engine.snapshot().notifications.iter().any(|n| n.text.contains("is paused")));
        full(ctx.resumes());
        assert!(ctx.paused(), "full again");
    }

    /// The CLI has no one to make room and click Resume.
    #[test]
    fn without_a_window_a_full_disk_ends_the_install() {
        let bench = Bench::new(TWO_MODS);
        write(&bench.staging().join(crate::install::pipeline::TEST_DISK_FULL), b"");
        let e = bench.install(false).join().unwrap().unwrap_err();
        assert!(DiskFull::caused(&e), "{e:#}");
        assert!(bench.staged().is_empty(), "{:?}", bench.staged());
    }

    /// Removing a collection whose install still waits for room: it stops
    /// first, and nothing of it stays on the full disk.
    #[test]
    fn removing_a_collection_stops_its_install_first() {
        let bench = Bench::new(TWO_MODS);
        bench.engine.set_interactive(true);
        write(&bench.staging().join(crate::install::pipeline::TEST_DISK_FULL), b"");
        let run = bench.install(false);
        bench.wait_for("paused", |e| e.snapshot().installs[0].paused.is_some());
        let engine = bench.engine.clone();
        engine.block_on(engine.remove_collection_async("test", &[], false)).unwrap();
        assert!(Cancelled::caused(&run.join().unwrap().unwrap_err()));
        let s = engine.snapshot();
        assert!(s.removal.is_none() && s.installs.is_empty() && s.game_state.collections.is_empty());
        assert!(bench.staged().is_empty() && !bench.folder().exists(), "{:?}", bench.staged());
    }

    #[test]
    fn removing_a_collection_takes_its_mods_out_of_the_game() {
        let bench = Bench::new(TWO_MODS);
        bench.install(false).join().unwrap().unwrap();
        let deployed = bench.tmp.path().join("game/archive/pc/mod/a.archive");
        assert!(deployed.is_file());
        let engine = bench.engine.clone();
        let ids: Vec<String> = engine.snapshot().game_state.mods.keys().cloned().collect();
        assert!(ids.len() >= 2, "{ids:?}");

        // Only one at a time, and it can't be installed meanwhile.
        engine.mutate(|s| s.removal = Some(crate::progress::RemovalProgress::new("test", "Test")));
        engine.block_on(engine.remove_collection_async("test", &ids, false)).unwrap_err();
        assert!(engine.not_being_removed("test").is_err() && engine.not_being_removed("other").is_ok());
        assert!(deployed.is_file());
        engine.mutate(|s| s.removal = None);

        // Every step the window is shown, and its counter.
        let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let (done, watcher) = (Arc::new(AtomicBool::new(false)), engine.clone());
        let watch = std::thread::spawn({
            let (seen, done) = (seen.clone(), done.clone());
            move || {
                while !done.load(Ordering::SeqCst) {
                    let removal = watcher.snapshot().removal.clone();
                    if let Some(r) = removal {
                        let mut seen = seen.lock();
                        match seen.last_mut() {
                            Some((step, work)) if *step == r.step => *work = r.work,
                            _ => seen.push((r.step, r.work)),
                        }
                    }
                    // Reading without a pause would never let a writer in.
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        });
        engine.block_on(engine.remove_collection_async("test", &ids, false)).unwrap();
        done.store(true, Ordering::SeqCst);
        watch.join().unwrap();
        // (Fast steps may pass unseen here; those seen went forward and ended.)
        let seen = seen.lock();
        assert!(seen.windows(2).all(|w| w[0].0.number() <= w[1].0.number()), "{seen:?}");
        assert!(seen.iter().all(|(_, w)| w.counts().0 == w.counts().1), "{seen:?}");

        assert!(!deployed.exists());
        assert!(bench.staged().is_empty() && !bench.folder().exists(), "{:?}", bench.staged());
        let s = engine.snapshot();
        assert!(s.game_state.mods.is_empty() && s.game_state.collections.is_empty() && s.deploy_progress.is_none());
    }

    /// Cancel while a mod asks something: the question held the install up
    /// until it was answered.
    #[test]
    fn cancel_takes_an_open_question_away() {
        let bench = Bench::new(&[("Mod A", &["archive/pc/mod/a.archive"]), ("Scripted", &["fomod/script.cs", "archive/pc/mod/s.archive"])]);
        bench.engine.set_interactive(true);
        let run = bench.install(false);
        bench.wait_for("a question", |e| e.snapshot().install_question.is_some());
        bench.engine.mutate(|s| s.installs[0].stage = InstallStage::Installing);
        bench.engine.cancel_collection_install("test");
        assert_eq!(bench.view().status_label(), "Cancelling");
        let clicked = Instant::now();
        let e = run.join().unwrap().unwrap_err();
        assert!(Cancelled::caused(&e), "{e:#}");
        assert!(clicked.elapsed() < Duration::from_secs(5), "{:?}", clicked.elapsed());
        assert!(bench.engine.snapshot().install_question.is_none());
        let scripted = bench.view().members.iter().find(|m| m.name == "Scripted").cloned().unwrap();
        assert_eq!(scripted.status, MemberStatus::Pending, "not failed: {scripted:?}");
        assert!(!bench.staged().iter().any(|n| n.starts_with("Scripted")), "{:?}", bench.staged());
        assert!(bench.engine.snapshot().game_state.collections["test"].completed_at.is_none(), "can be resumed");
    }

    /// A paused install can be cancelled too.
    #[test]
    fn cancel_while_paused() {
        let bench = Bench::new(TWO_MODS);
        bench.engine.set_interactive(true);
        write(&bench.staging().join(crate::install::pipeline::TEST_DISK_FULL), b"");
        let run = bench.install(false);
        bench.wait_for("paused", |e| e.snapshot().installs[0].paused.is_some());
        bench.engine.cancel_collection_install("test");
        let e = run.join().unwrap().unwrap_err();
        assert!(Cancelled::caused(&e), "{e:#}");
        assert!(bench.staged().is_empty(), "{:?}", bench.staged());
    }

    /// What failed is remembered with its reason, also after a restart, and
    /// going on retries it, the optional mods included when they were wanted.
    #[test]
    fn failed_mods_keep_their_reason_and_are_retried() {
        let bench = Bench::new(&[("Mod A", &["archive/pc/mod/a.archive"]), ("Mod B", &[]), ("Optional C", &[])]);
        let e = bench.install(true).join().unwrap().unwrap_err();
        assert!(e.to_string().contains("Mod B"), "{e:#}");
        bench.engine.flush();
        let saved = crate::state::GameState::try_load(&bench.engine.paths, CP).unwrap();
        let failures = saved.collections["test"].failures.clone();
        assert_eq!(failures.iter().map(|f| (f.name.as_str(), f.optional)).collect::<Vec<_>>(), [("Mod B", false), ("Optional C", true)]);
        assert!(failures[0].reason.contains("missing from collection"), "{:?}", failures[0]);

        for (name, file) in [("Mod B", "b"), ("Optional C", "c")] {
            write(&bench.folder().join("bundled").join(name).join(format!("archive/pc/mod/{file}.archive")), b"x");
        }
        bench.install(false).join().unwrap().unwrap();
        assert_eq!(bench.view().count(MemberStatus::Installed), 3, "{:#?}", bench.view().members);
        let s = bench.engine.snapshot();
        assert!(s.game_state.collections["test"].failures.is_empty());
    }

    /// In the Mac version of the game, mods it can't use don't make the
    /// collection incomplete; a patch and a file override that name Windows
    /// paths still find their file.
    #[test]
    fn a_collection_in_the_mac_version() {
        let bench = Bench::new(&[
            ("Textures", &["archive/pc/mod/t.archive"]),
            ("Overlay", &["bin/x64/plugins/cyber_engine_tweaks/mods/O/init.lua"]),
            ("Clothes", &["archive/pc/mod/c.archive", "archive/pc/mod/c.archive.xl"]),
            ("Optional Plugin", &["red4ext/plugins/P/P.dll"]),
        ]);
        let game = bench.tmp.path().join("game");
        fs::remove_dir_all(game.join("bin")).unwrap();
        write(&game.join("Cyberpunk2077.app/Contents/MacOS/Cyberpunk2077"), b"program");

        let (old, new) = (b"Textures".to_vec(), b"Textures, patched".to_vec());
        let mut patch = Vec::new();
        qbsdiff::Bsdiff::new(&old, &new).compare(std::io::Cursor::new(&mut patch)).unwrap();
        write(&bench.folder().join("patches/Textures/archive/pc/mod/t.archive.diff"), &patch);
        let manifest = bench.folder().join("collection.json");
        let mut collection: serde_json::Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        collection["mods"][0]["patches"] = json!({ "archive/pc/mod/t.archive": format!("{:08X}", crc32fast::hash(&old)) });
        collection["mods"][2]["fileOverrides"] = json!(["D:\\Cyberpunk 2077\\archive\\pc\\mod\\c.archive"]);
        write(&manifest, &serde_json::to_vec(&collection).unwrap());

        bench.install(true).join().unwrap().unwrap();
        let view = bench.view();
        let status = |name: &str| view.members.iter().find(|m| m.name == name).map(|m| (m.status, m.message.clone().unwrap_or_default())).unwrap();
        assert_eq!(status("Textures"), (MemberStatus::Installed, String::new()));
        assert_eq!(status("Clothes").0, MemberStatus::Installed);
        assert!(status("Clothes").1.contains("ArchiveXL"), "{:?}", status("Clothes"));
        assert_eq!(status("Overlay").0, MemberStatus::Unusable);
        assert!(status("Overlay").1.contains("Cyber Engine Tweaks"), "{:?}", status("Overlay"));
        assert_eq!(view.failed_counts(), (0, 0));

        assert_eq!(fs::read(game.join("archive/Mac/mod/t.archive")).unwrap(), new, "patched");
        assert!(game.join("archive/Mac/mod/c.archive").is_file());
        assert!(!game.join("archive/pc").exists() && !game.join("bin").exists());

        bench.engine.flush();
        let saved = crate::state::GameState::try_load(&bench.engine.paths, CP).unwrap();
        let entry = &saved.collections["test"];
        assert!(entry.completed_at.is_some() && entry.failed.is_empty() && entry.failures.is_empty());
        assert_eq!(entry.unusable.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["Overlay", "Optional Plugin"]);
        let clothes = saved.mods.values().find(|m| m.name == "Clothes").unwrap();
        assert_eq!(clothes.file_overrides, ["archive/pc/mod/c.archive"]);
        assert_eq!(saved.mods.len(), 2);
        assert!(!bench.staging().join("Overlay-1.0").exists(), "nothing is left of a mod that wasn't installed");
    }

    /// An archive that isn't the collection's file any more (cut off, or with
    /// a hole in it) is downloaded again instead of failing the same way.
    #[test]
    fn a_damaged_download_is_fetched_again() {
        let bench = Bench::new(TWO_MODS);
        let engine = &bench.engine;
        let downloads = engine.paths.downloads(CP);
        let spec = |name: &str, file_id: u64| -> CollectionMod {
            serde_json::from_value(json!({ "name": name, "version": "1", "optional": false, "domainName": CP,
                "source": { "type": "nexus", "modId": 7, "fileId": file_id, "md5": md5_hex(b"good"), "fileSize": 4 } }))
            .unwrap()
        };
        let plan = |spec: CollectionMod| Plan {
            spec,
            status: MemberStatus::Pending,
            payload: None,
            archive_md5: None,
            archive_size: None,
            resolved_file_id: None,
            resolved_version: None,
            install_started: false,
            resumes: 0,
            mod_id: None,
        };
        for (id, file_id, data) in [("bad", 1, b"hole"), ("marked", 2, b"good"), ("good", 3, b"good")] {
            write(&downloads.join(id), data);
            engine.mutate_persisted(|s| {
                s.downloads.files.insert(
                    id.into(),
                    DownloadEntry {
                        id: id.into(),
                        file_name: id.into(),
                        path: downloads.join(id),
                        size: 4,
                        md5: Some(if id == "good" { md5_hex(data) } else { md5_hex(id.as_bytes()) }),
                        nexus: Some(NexusRef { domain: CP.into(), mod_id: 7, file_id }),
                        origin: DownloadOrigin::Own,
                        finished_at: Utc::now(),
                        name: None,
                        version: None,
                    },
                );
            });
        }
        // Its checksum was never recorded, but installing it failed.
        engine.mutate_persisted(|s| {
            s.downloads.files.get_mut("marked").unwrap().md5 = None;
            s.downloads.broken.insert("marked".into(), "the archive is damaged".into());
        });
        let specs = vec![spec("Bad", 1), spec("Marked", 2)];
        let collection: CollectionJson =
            serde_json::from_value(json!({ "info": { "name": "Test", "author": "t", "domainName": CP }, "mods": [] })).unwrap();
        engine.mutate(|s| {
            let mut v = CollectionInstall::new("test", 1, bench.cancel.clone());
            v.members = member_views(&CollectionJson { mods: specs.clone(), ..collection });
            s.installs = vec![v];
        });
        let ctx = Arc::new(Ctx {
            engine: engine.clone(),
            game: engine.game().unwrap(),
            game_dir: bench.tmp.path().join("game"),
            domain: CP.into(),
            slug: "test".into(),
            collection_folder: bench.folder(),
            cancel: bench.cancel.clone(),
            plans: parking_lot::Mutex::new(specs.into_iter().map(plan).collect()),
            premium: false,
            profile: engine.snapshot().game_state.active_profile.clone(),
            deploys: false,
            undeployed: AtomicBool::new(false),
            dialog_deploy: parking_lot::Mutex::new(()),
        });
        // With the good copy there, the checksum finds it.
        engine.block_on(prepare(&ctx, false)).unwrap();
        assert!(ctx.plans.lock().iter().all(|p| p.status == MemberStatus::Downloaded));
        assert!(downloads.join("bad").is_file(), "not needed, so left alone");

        engine.mutate_persisted(|s| s.downloads.files.remove("good"));
        for p in ctx.plans.lock().iter_mut() {
            p.status = MemberStatus::Pending;
        }
        engine.block_on(prepare(&ctx, false)).unwrap();
        assert!(ctx.plans.lock().iter().all(|p| p.status == MemberStatus::Pending), "{:#?}", ctx.plans.lock());
        assert!(!downloads.join("bad").exists() && !downloads.join("marked").exists());
        assert!(engine.snapshot().downloads.files.is_empty());
    }

    /// Upstream `awaitNextPhaseDeployment`: before a FOMOD dialog, what the
    /// collection installed since the last deploy is deployed, once.
    #[test]
    fn deploys_before_an_installer_dialog() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let game_dir = tmp.path().join("game");
        write(&game_dir.join("bin/x64/Cyberpunk2077.exe"), b"exe");
        let paths = AppPaths { root: root.clone() };
        let mut settings =
            Settings { active_game: Some("cyberpunk2077".into()), reuse_vortex_downloads: false, ..Default::default() };
        settings.game_paths.insert("cyberpunk2077".into(), game_dir.clone());
        fs::create_dir_all(&root).unwrap();
        settings.save(&paths).unwrap();
        let engine = Engine::with_paths(paths.clone()).unwrap();
        assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch the real game");

        let profile = engine.snapshot().game_state.active_profile.clone();
        write(&paths.staging("cyberpunk2077").join("m/archive/pc/mod/m.archive"), b"M");
        engine.mutate_persisted(|s| {
            s.game_state.mods.insert("m".into(), ModEntry::new_for_test("m"));
            s.game_state.set_enabled_in(&profile, "m", true);
        });
        let ctx = Arc::new(Ctx {
            engine: engine.clone(),
            game: engine.game().unwrap(),
            game_dir: game_dir.clone(),
            domain: "cyberpunk2077".into(),
            slug: "test".into(),
            collection_folder: tmp.path().join("collection"),
            cancel: Arc::new(AtomicBool::new(false)),
            plans: parking_lot::Mutex::new(Vec::new()),
            premium: false,
            profile,
            deploys: true,
            undeployed: AtomicBool::new(false),
            dialog_deploy: parking_lot::Mutex::new(()),
        });
        // As the FOMOD installer calls it: on the install's blocking thread.
        let before_dialog = |ctx: Arc<Ctx>| {
            engine.block_on(async move { tokio::task::spawn_blocking(move || ctx.deploy_before_dialog()).await.unwrap() })
        };
        let deployed = game_dir.join("archive/pc/mod/m.archive");

        // Nothing installed since the last deploy: nothing to do.
        before_dialog(ctx.clone());
        assert!(!deployed.exists());

        ctx.undeployed.store(true, Ordering::Release);
        before_dialog(ctx.clone());
        assert_eq!(fs::read(&deployed).unwrap(), b"M");
        assert!(!ctx.undeployed.load(Ordering::Acquire));
    }

    /// A whole collection, offline: bundled mods across phases, a hash-list
    /// ("replicate") install, a binary patch, a rule, and the final deploy.
    #[test]
    fn installs_bundled_collection_end_to_end() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let game_dir = tmp.path().join("game");
        write(&game_dir.join("bin/x64/Cyberpunk2077.exe"), b"exe");
        let paths = AppPaths { root: root.clone() };
        let mut settings = Settings::default();
        settings.active_game = Some("cyberpunk2077".into());
        settings.game_paths.insert("cyberpunk2077".into(), game_dir.clone());
        settings.reuse_vortex_downloads = false;
        fs::create_dir_all(&root).unwrap();
        settings.save(&paths).unwrap();

        let engine = Engine::with_paths(paths.clone()).unwrap();
        assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch the real game");
        let game = engine.game().unwrap();

        // Collection folder as the archive unpacks it.
        let folder_name = "collection-test-rev1".to_string();
        let cfolder = paths.staging("cyberpunk2077").join(&folder_name);
        write(&cfolder.join("bundled/Mod A/archive/pc/mod/a.archive"), b"AAAA");
        let b_content = b"// redscript b".to_vec();
        write(&cfolder.join("bundled/Mod B/wrapper/r6/scripts/b.reds"), &b_content);
        write(&cfolder.join("bundled/Mod B/wrapper/readme.txt"), b"not wanted");
        // A plain engine INI tweak (Cyberpunk's INI installer sends anything not
        // starting with `[`/`#` to bin/x64 as a Reshade preset, like upstream).
        let old = b"[Rendering]\nValue=1\n".to_vec();
        let new = b"[Rendering]\nValue=2 ; patched\n".to_vec();
        write(&cfolder.join("bundled/Mod C/engine/config/platform/pc/c.ini"), &old);
        let mut patch = Vec::new();
        qbsdiff::Bsdiff::new(&old, &new).compare(std::io::Cursor::new(&mut patch)).unwrap();
        write(&cfolder.join("patches/Mod C/engine/config/platform/pc/c.ini.diff"), &patch);
        let crc = format!("{:08X}", crc32fast::hash(&old));
        let manifest = serde_json::json!({
            "info": { "author": "tester", "name": "Test Collection", "domainName": "cyberpunk2077", "installInstructions": "Have fun" },
            "mods": [
                { "name": "Mod A", "version": "1.0", "optional": false, "domainName": "cyberpunk2077",
                  "source": { "type": "bundle", "fileExpression": "Mod A", "tag": "ta" }, "phase": 0 },
                { "name": "Mod B", "version": "2.0", "optional": false, "domainName": "cyberpunk2077",
                  "source": { "type": "bundle", "fileExpression": "Mod B", "tag": "tb" },
                  "hashes": [ { "path": "r6/scripts/b.reds", "md5": md5_hex(&b_content) } ], "phase": 1 },
                { "name": "Mod C", "version": "3.0", "optional": false, "domainName": "cyberpunk2077",
                  "source": { "type": "bundle", "fileExpression": "Mod C", "tag": "tc" },
                  "patches": { "engine/config/platform/pc/c.ini": crc },
                  "fileOverrides": ["D:\\Games\\Cyberpunk 2077\\engine\\config\\platform\\pc\\c.ini"], "phase": 2 },
                { "name": "Optional D", "version": "1.0", "optional": true, "domainName": "cyberpunk2077",
                  "source": { "type": "bundle", "fileExpression": "Missing" } }
            ],
            "modRules": [ { "source": { "tag": "ta" }, "type": "after", "reference": { "tag": "tc" } } ]
        });
        write(&cfolder.join("collection.json"), serde_json::to_vec_pretty(&manifest).unwrap().as_slice());

        let cancel = Arc::new(AtomicBool::new(false));
        engine.mutate(|s| s.installs.push(CollectionInstall::new("test", 1, cancel.clone())));
        let profile = engine.snapshot().game_state.active_profile.clone();
        let meta = CollectionMeta {
            slug: "test".into(),
            revision: 1,
            name: "Test Collection".into(),
            author: "tester".into(),
            summary: None,
            tile_image: None,
        };
        let e2 = engine.clone();
        engine
            .block_on(async move {
                e2.install_from_folder(game, game_dir.clone(), "cyberpunk2077".into(), meta, cfolder, folder_name, false, cancel, true, profile)
                    .await
            })
            .unwrap();

        let game_dir = tmp.path().join("game");
        assert_eq!(fs::read(game_dir.join("archive/pc/mod/a.archive")).unwrap(), b"AAAA");
        assert_eq!(fs::read(game_dir.join("r6/scripts/b.reds")).unwrap(), b_content);
        assert!(!game_dir.join("readme.txt").exists() && !game_dir.join("wrapper").exists(), "hash list must pick only listed files");
        assert_eq!(fs::read(game_dir.join("engine/config/platform/pc/c.ini")).unwrap(), new, "patch applied");

        let s = engine.snapshot();
        let install = s.installs.iter().find(|i| i.slug == "test").unwrap();
        assert_eq!(install.count(MemberStatus::Installed), 3, "{:#?}", install.members);
        assert_eq!(install.count(MemberStatus::Skipped), 1);
        let mods: Vec<&ModEntry> = s.game_state.mods.values().collect();
        assert_eq!(mods.len(), 3);
        assert!(mods.iter().all(|m| m.collection.as_deref() == Some("test") && m.enabled));
        let a = mods.iter().find(|m| m.name == "Mod A").unwrap();
        let c = mods.iter().find(|m| m.name == "Mod C").unwrap();
        assert!(a.rules.iter().any(|r| r.kind == RuleKind::After && r.target == c.id), "rule applied: {:?}", a.rules);
        assert_eq!(c.file_overrides, vec!["engine/config/platform/pc/c.ini".to_string()]);
        assert!(s.game_state.collections["test"].completed_at.is_some());
    }

    /// Two collections in two profiles, offline: the second goes into a new
    /// profile, switching swaps what is enabled and what is deployed, and
    /// installing the second again reuses its profile.
    #[test]
    fn collections_in_their_own_profiles() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let game_dir = tmp.path().join("game");
        write(&game_dir.join("bin/x64/Cyberpunk2077.exe"), b"exe");
        let paths = AppPaths { root: root.clone() };
        let mut settings = Settings::default();
        settings.active_game = Some("cyberpunk2077".into());
        settings.game_paths.insert("cyberpunk2077".into(), game_dir.clone());
        settings.reuse_vortex_downloads = false;
        fs::create_dir_all(&root).unwrap();
        settings.save(&paths).unwrap();
        let engine = Engine::with_paths(paths.clone()).unwrap();
        assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch the real game");

        // One bundled archive mod per collection, into `profile` (default: the active one).
        let install = |slug: &str, mod_name: &str, archive: &str, load_order: serde_json::Value, profile: Option<&str>| {
            let profile = profile.map(str::to_string).unwrap_or_else(|| engine.snapshot().game_state.active_profile.clone());
            let folder_name = format!("collection-{slug}-rev1");
            let cfolder = paths.staging("cyberpunk2077").join(&folder_name);
            write(&cfolder.join(format!("bundled/{mod_name}/archive/pc/mod/{archive}")), slug.as_bytes());
            let manifest = json!({
                "info": { "author": "tester", "name": slug, "domainName": "cyberpunk2077" },
                "mods": [ { "name": mod_name, "version": "1", "domainName": "cyberpunk2077",
                            "source": { "type": "bundle", "fileExpression": mod_name, "tag": slug } } ],
                "loadOrder": [],
                "fbLoadOrders": [ { "id": "cyberpunk2077-archive", "entries": load_order } ]
            });
            write(&cfolder.join("collection.json"), serde_json::to_vec_pretty(&manifest).unwrap().as_slice());
            let meta = CollectionMeta {
                slug: slug.into(),
                revision: 1,
                name: slug.into(),
                author: "tester".into(),
                summary: None,
                tile_image: None,
            };
            let (e, game, dir) = (engine.clone(), engine.game().unwrap(), game_dir.clone());
            let cancel = Arc::new(AtomicBool::new(false));
            engine
                .block_on(async move {
                    e.install_from_folder(game, dir, "cyberpunk2077".into(), meta, cfolder, folder_name, false, cancel, true, profile)
                        .await
                })
                .unwrap();
        };
        let deployed = |archive: &str| game_dir.join("archive/pc/mod").join(archive).is_file();
        let enabled_names = || {
            let s = engine.snapshot();
            let mut v: Vec<String> = s.game_state.mods.values().filter(|m| m.enabled).map(|m| m.name.clone()).collect();
            v.sort();
            v
        };

        // Existing state lands in the Default profile.
        assert_eq!(engine.snapshot().game_state.active_profile, crate::state::DEFAULT_PROFILE_ID);
        install("alpha", "Mod A", "a.archive", json!([ { "id": "a.archive" } ]), None);
        assert!(deployed("a.archive"));

        // Beta into a new profile: Alpha's mod is disabled there and undeployed.
        let e = engine.clone();
        let switched = engine
            .block_on(async move { e.profile_for_collection("beta", "Beta", ProfileTarget::New, false).await })
            .unwrap();
        assert_eq!(switched.as_deref(), Some("Beta"));
        install("beta", "Mod B", "b.archive", json!([ { "id": "b.archive" } ]), None);
        assert_eq!(enabled_names(), ["Mod B"]);
        assert!(deployed("b.archive") && !deployed("a.archive"));
        {
            let s = engine.snapshot();
            let active = s.game_state.active_profile().unwrap();
            assert_eq!(active.collection.as_deref(), Some("beta"));
            let lo = s.game_state.collection_load_order().unwrap();
            assert_eq!(lo.pointer("/fbLoadOrders/0/entries/0/id"), Some(&json!("b.archive")), "beta's own load order: {lo}");
        }

        // Back to Default: Alpha again, Beta gone from the game folder.
        let e = engine.clone();
        engine.block_on(async move { e.switch_profile_async(crate::state::DEFAULT_PROFILE_ID).await }).unwrap();
        assert_eq!(enabled_names(), ["Mod A"]);
        assert!(deployed("a.archive") && !deployed("b.archive"));

        // Installing Beta again (Auto) goes back into Beta's profile, not a third one.
        let e = engine.clone();
        let switched = engine
            .block_on(async move { e.profile_for_collection("beta", "Beta", ProfileTarget::Auto, false).await })
            .unwrap();
        assert_eq!(switched.as_deref(), Some("Beta"));
        assert_eq!(engine.snapshot().game_state.profiles.len(), 2);
        assert_eq!(enabled_names(), ["Mod B"]);

        // Profiles survive a restart.
        engine.flush();
        let reloaded = crate::state::GameState::load(&paths, "cyberpunk2077");
        assert_eq!(reloaded.profiles.len(), 2);
        assert_eq!(reloaded.active_profile().unwrap().name, "Beta");
        assert_eq!(reloaded.enabled_in(crate::state::DEFAULT_PROFILE_ID).len(), 1);

        // Gamma into Default while Beta stays active (upstream's "No" to
        // switching): enabled in Default only, deployed once Default is active.
        install("gamma", "Mod G", "g.archive", json!([]), Some(crate::state::DEFAULT_PROFILE_ID));
        assert_eq!(enabled_names(), ["Mod B"], "the active profile is untouched");
        assert!(!deployed("g.archive"), "not deployed while its profile is inactive");
        let e = engine.clone();
        engine.block_on(async move { e.switch_profile_async(crate::state::DEFAULT_PROFILE_ID).await }).unwrap();
        assert_eq!(enabled_names(), ["Mod A", "Mod G"]);
        assert!(deployed("a.archive") && deployed("g.archive") && !deployed("b.archive"));
    }

    /// A collection's named load order goes through the game's load order
    /// ("Archives" for Cyberpunk): stored for the profile, written by the
    /// final deploy, and on the load order page.
    #[test]
    fn a_collection_load_order_applies_through_the_load_order() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let game_dir = tmp.path().join("game");
        write(&game_dir.join("bin/x64/Cyberpunk2077.exe"), b"exe");
        let paths = AppPaths { root: root.clone() };
        let mut settings =
            Settings { active_game: Some("cyberpunk2077".into()), reuse_vortex_downloads: false, ..Default::default() };
        settings.game_paths.insert("cyberpunk2077".into(), game_dir.clone());
        fs::create_dir_all(&root).unwrap();
        settings.save(&paths).unwrap();
        let engine = Engine::with_paths(paths.clone()).unwrap();
        assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch the real game");

        let folder_name = "collection-ordered-rev1".to_string();
        let cfolder = paths.staging("cyberpunk2077").join(&folder_name);
        for archive in ["a.archive", "b.archive"] {
            write(&cfolder.join(format!("bundled/Mod A/archive/pc/mod/{archive}")), archive.as_bytes());
        }
        let manifest = json!({
            "info": { "author": "tester", "name": "ordered", "domainName": "cyberpunk2077" },
            "mods": [ { "name": "Mod A", "version": "1", "domainName": "cyberpunk2077",
                        "source": { "type": "bundle", "fileExpression": "Mod A", "tag": "ordered" } } ],
            "loadOrder": [],
            "fbLoadOrders": [ { "id": "cyberpunk2077-archive", "entries": [ { "id": "b.archive" }, { "id": "a.archive" } ] } ]
        });
        write(&cfolder.join("collection.json"), serde_json::to_vec_pretty(&manifest).unwrap().as_slice());
        let meta = CollectionMeta {
            slug: "ordered".into(),
            revision: 1,
            name: "ordered".into(),
            author: "tester".into(),
            summary: None,
            tile_image: None,
        };
        let profile = engine.snapshot().game_state.active_profile.clone();
        let (e, game, dir) = (engine.clone(), engine.game().unwrap(), game_dir.clone());
        let cancel = Arc::new(AtomicBool::new(false));
        engine
            .block_on(async move {
                e.install_from_folder(game, dir, "cyberpunk2077".into(), meta, cfolder, folder_name, false, cancel, true, profile)
                    .await
            })
            .unwrap();

        let modlist = fs::read_to_string(game_dir.join("archive/pc/mod/modlist.txt")).unwrap();
        assert_eq!(modlist, "b.archive\r\na.archive");
        let profile_dir = paths.profile_dir("cyberpunk2077", crate::state::DEFAULT_PROFILE_ID);
        let stored = crate::load_order::read_stored(&profile_dir).unwrap();
        let archives = &stored["cyberpunk2077-archive"];
        assert_eq!(archives.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["b.archive", "a.archive"]);
        assert!(archives.iter().all(|e| e.mod_id.is_some()), "linked to the mod that deployed them");
        assert!(!crate::load_order::engine::pending_path(&profile_dir).exists(), "applied once");
        let s = engine.snapshot();
        let view = s.load_orders.as_ref().expect("the page's orders");
        assert_eq!(view.orders.iter().map(|o| o.tab.as_str()).collect::<Vec<_>>(), ["Archives", "REDmods"]);
    }

    /// "Prefer newest": the mod is what was downloaded, not what the curator had.
    #[test]
    fn the_newest_file_brings_its_version() {
        let files: ModFiles = serde_json::from_value(json!({
            "files": [
                { "file_id": 1, "name": "Mod", "version": "1.2.9", "file_name": "a" },
                { "file_id": 3, "name": "Mod", "version": "1.3.3", "file_name": "c" },
            ],
            "file_updates": [
                { "old_file_id": 1, "old_file_name": "a", "new_file_id": 2, "new_file_name": "b", "uploaded_timestamp": 1 },
                { "old_file_id": 2, "old_file_name": "b", "new_file_id": 3, "new_file_name": "c", "uploaded_timestamp": 2 },
            ],
        }))
        .unwrap();
        assert_eq!(newest_file(&files, 1), (3, Some("1.3.3".to_string())));
        assert_eq!(newest_file(&files, 3), (3, Some("1.3.3".to_string())));
        assert_eq!(newest_file(&files, 9), (9, None), "not in the list: the curator's version stands");
    }

    #[test]
    fn game_version_mismatch() {
        let mut i = CollectionInstall::new("x", 1, Arc::new(AtomicBool::new(false)));
        assert!(!i.game_version_mismatch(), "nothing known");
        i.game_versions = vec!["2.5.0.0".into()];
        assert!(!i.game_version_mismatch(), "installed version unknown");
        i.installed_game_version = Some("2.5.0.0".into());
        assert!(!i.game_version_mismatch());
        i.installed_game_version = Some("2.3.1.0".into());
        assert!(i.game_version_mismatch());
        i.game_versions.clear();
        assert!(!i.game_version_mismatch(), "the curator named none");
    }

    #[test]
    fn overrides_become_relative() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("archive/pc/mod")).unwrap();
        let out = relativize_overrides(
            &["D:\\SteamLibrary\\steamapps\\common\\Cyberpunk 2077\\archive\\pc\\mod\\x.archive".into()],
            dir.path(),
        );
        assert_eq!(out, vec!["archive/pc/mod/x.archive"]);
    }
}
