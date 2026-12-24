//! The Health Check's "File Requirements" check (`checks/fileRequirementsCheck.ts`
//! with `@nexusmods/file-dependency-resolver` and `utils/fileRequirements/`):
//! files that the enabled files' authors say they need, told apart by what
//! is missing: nothing installed, a wrong version enabled, the right one
//! downloaded or disabled, or one of several to pick.
//!
//! As upstream: files a collection installed satisfy others but aren't
//! checked themselves; a version the user turned off, with no other version
//! of it on, is their choice and isn't reported; a dependency on Vortex
//! itself is always satisfied. Hidden entries are kept by source file
//! (`persistent.healthCheck.hiddenFileRequirements`).
//!
//! Upstream gates the check behind a server-side flag; here only the setting
//! ("Missing file requirements warnings") turns it off.

use std::collections::hash_map::Entry;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Result, anyhow};
use parking_lot::Mutex;

use super::{CACHE_TTL, HealthSettings, HealthView};
use crate::engine::{Engine, Level};
use crate::nexus::file_versions::{CandidateRow, FileVersion, ModSummary, composite, decompose};
use crate::nexus::{NexusClient, WEBSITE};
use crate::state::NexusRef;

/// Nexus Mods' own page for Vortex (nexusmods.com/site/mods/1): needing it
/// means "requires Vortex" (upstream `VORTEX_MOD_UID`).
const VORTEX_MOD_UID: &str = "9856949944321";

/// Where a file is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// Only on Nexus Mods.
    Nexus,
    /// Downloaded and not installed: the download's id.
    Downloaded(String),
    /// Installed as the mod `id`.
    Installed { id: String, enabled: bool },
}

/// A file, as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRef {
    /// Nexus Mods' ids of the file and its mod, with the game's in them.
    pub uid: String,
    pub mod_uid: String,
    pub mod_name: String,
    pub summary: Option<String>,
    pub file_name: String,
    pub version: String,
    pub adult: bool,
    /// The game's name in Nexus Mods' addresses, when known.
    pub domain: Option<String>,
    pub place: Place,
}

impl FileRef {
    /// (domain, mod id, file id), when all are known.
    pub fn nexus(&self) -> Option<(&str, u64, u64)> {
        Some((self.domain.as_deref()?, decompose(&self.mod_uid)?.1, decompose(&self.uid)?.1))
    }

    /// The mod's page on Nexus Mods.
    pub fn mod_page(&self) -> Option<String> {
        self.nexus().map(|(domain, mod_id, _)| format!("{WEBSITE}/{domain}/mods/{mod_id}"))
    }

    /// The page the file is downloaded from.
    pub fn file_page(&self) -> Option<String> {
        self.nexus().map(|(domain, mod_id, file_id)| NexusClient::file_page_url(domain, mod_id, file_id))
    }
}

/// One way to satisfy a requirement: get `file` (or install or enable it,
/// going by where it is) and turn off `replaces`, the wrong version that is
/// enabled now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub file: FileRef,
    pub replaces: Option<FileRef>,
}

/// A dependency that isn't satisfied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRequirement {
    /// The dependency's id (what hiding remembers).
    pub id: String,
    /// Any one of several files will do; the user picks.
    pub any_of: bool,
    pub options: Vec<Fix>,
}

/// What a requirement asks of the user (upstream `FileRequirementCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Category {
    /// Download and install a file.
    Download,
    /// Another version of an installed file has to be downloaded.
    Replace,
    /// It is downloaded and has to be installed.
    InstallDownloaded,
    /// Another installed version has to be enabled.
    Switch,
    /// One of several files has to be picked.
    PickOne,
}

impl FileRequirement {
    pub fn category(&self) -> Category {
        let Some(fix) = self.options.first().filter(|_| !self.any_of) else { return Category::PickOne };
        match fix.file.place {
            Place::Nexus if fix.replaces.is_some() => Category::Replace,
            Place::Nexus => Category::Download,
            Place::Downloaded(_) => Category::InstallDownloaded,
            Place::Installed { .. } => Category::Switch,
        }
    }
}

/// What one enabled file still needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRequirements {
    pub source: FileRef,
    pub requirements: Vec<FileRequirement>,
}

/// One entry of the page: a file's requirements of one category (upstream
/// `IFileRequirementReport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileIssue {
    pub source: FileRef,
    pub category: Category,
    pub requirements: Vec<FileRequirement>,
    pub hidden: bool,
}

impl FileIssue {
    /// What can be done without the user picking anything (upstream
    /// `collectInstallAll` takes the ones that install something).
    pub fn fixes(&self) -> Vec<Fix> {
        if self.category == Category::PickOne {
            return Vec::new();
        }
        self.requirements.iter().filter_map(|r| r.options.first().cloned()).collect()
    }
}

impl HealthView {
    /// The file requirements as entries: split by category, and into
    /// hidden and not (upstream `selectEntries`).
    pub fn file_issues(&self, settings: &HealthSettings) -> Vec<FileIssue> {
        let mut out: Vec<FileIssue> = Vec::new();
        for s in &self.files {
            let hidden_ids = settings.hidden_file_requirements.get(&s.source.uid).map(Vec::as_slice).unwrap_or_default();
            for hidden in [false, true] {
                let first = out.len();
                for r in s.requirements.iter().filter(|r| hidden_ids.contains(&r.id) == hidden) {
                    let category = r.category();
                    match out[first..].iter_mut().find(|i| i.category == category) {
                        Some(issue) => issue.requirements.push(r.clone()),
                        None => out.push(FileIssue { source: s.source.clone(), category, requirements: vec![r.clone()], hidden }),
                    }
                }
            }
        }
        out
    }

    /// How many entries of both checks aren't hidden.
    pub fn active_issues(&self, settings: &HealthSettings) -> usize {
        let files = self.files.iter().map(|s| {
            let hidden = settings.hidden_file_requirements.get(&s.source.uid);
            let shown = s.requirements.iter().filter(|r| !hidden.is_some_and(|ids| ids.contains(&r.id)));
            shown.map(FileRequirement::category).collect::<HashSet<_>>().len()
        });
        self.active().count() + files.sum::<usize>()
    }
}

// ----- resolving ------------------------------------------------------------------------

/// An installed file.
#[derive(Debug, Clone)]
struct Installed {
    file: FileRef,
    enabled: bool,
    /// Its own requirements are checked (not a collection's file).
    emits: bool,
}

#[derive(Debug, Default)]
struct Owned {
    installed: Vec<Installed>,
    /// Downloaded and not installed.
    downloaded: Vec<FileRef>,
}

/// What Nexus Mods said about files and mods, by id.
#[derive(Debug, Default)]
struct Details {
    versions: HashMap<String, FileVersion>,
    mods: HashMap<String, ModSummary>,
    /// Nexus Mods' domains by the game's number.
    domains: HashMap<u64, String>,
}

/// One alternative of a dependency: the versions of one file, and which of
/// them the user has.
struct Branch<'a> {
    /// An acceptable version is enabled.
    satisfied: bool,
    /// An acceptable version is installed and off.
    disabled: Option<&'a Installed>,
    downloaded: Option<&'a FileRef>,
    /// Another version is on.
    wrong: Option<&'a Installed>,
    /// The version to download when none is there.
    recommended: Option<&'a CandidateRow>,
}

/// The newest file that can be downloaded, an active one if there is any.
fn recommended<'a>(rows: &[&'a CandidateRow]) -> Option<&'a CandidateRow> {
    let active = |r: &&&CandidateRow| matches!(r.category.as_str(), "main" | "update" | "optional" | "miscellaneous");
    let position = |r: &CandidateRow| r.position.trim().parse::<f64>().unwrap_or(f64::NAN);
    let available: Vec<&&CandidateRow> = rows
        .iter()
        .filter(|r| active(r) || matches!(r.category.as_str(), "old_version" | "archived"))
        .filter(|r| matches!(r.mod_status.as_str(), "published" | "hidden"))
        .collect();
    let newest = |rows: &mut dyn Iterator<Item = &'a CandidateRow>| rows.reduce(|best, r| if position(r) > position(best) { r } else { best });
    newest(&mut available.iter().filter(|r| active(r)).map(|r| **r)).or_else(|| newest(&mut available.iter().map(|r| **r)))
}

/// The items in groups by `key`, in the order the keys first appear.
fn group_by<'a>(rows: impl IntoIterator<Item = &'a CandidateRow>, key: impl Fn(&CandidateRow) -> &str) -> Vec<Vec<&'a CandidateRow>> {
    let mut out: Vec<Vec<&CandidateRow>> = Vec::new();
    for r in rows {
        match out.iter_mut().find(|g| key(g[0]) == key(r)) {
            Some(group) => group.push(r),
            None => out.push(vec![r]),
        }
    }
    out
}

fn branch<'a>(rows: &[&'a CandidateRow], owned: &'a Owned, details: &Details) -> Branch<'a> {
    let acceptable = |uid: &str| rows.iter().any(|r| r.version_id == uid);
    let chain = |uid: &str| details.versions.get(uid).map(|v| v.mod_file_id.as_str());
    let mut b = Branch { satisfied: false, disabled: None, downloaded: None, wrong: None, recommended: None };
    for f in &owned.installed {
        if acceptable(&f.file.uid) {
            b.satisfied |= f.enabled;
            b.disabled = b.disabled.or(Some(f).filter(|f| !f.enabled));
        } else if f.enabled && chain(&f.file.uid) == Some(rows[0].mod_file_id.as_str()) {
            b.wrong = b.wrong.or(Some(f));
        }
    }
    b.downloaded = owned.downloaded.iter().find(|f| acceptable(&f.uid));
    if !b.satisfied && b.disabled.is_none() && b.downloaded.is_none() {
        b.recommended = recommended(rows);
    }
    b
}

/// The file `row` stands for, with what is known about it.
fn candidate(row: &CandidateRow, details: &Details) -> FileRef {
    let version = details.versions.get(&row.version_id);
    let about = details.mods.get(&row.mod_id);
    FileRef {
        uid: row.version_id.clone(),
        mod_uid: row.mod_id.clone(),
        mod_name: about.map(|m| m.name.clone()).unwrap_or_default(),
        summary: about.map(|m| m.summary.clone()).filter(|s| !s.is_empty()),
        file_name: version.map(|v| v.name.clone()).unwrap_or_default(),
        version: version.map(|v| v.version.clone()).unwrap_or_default(),
        adult: about.is_some_and(|m| m.adult_content),
        domain: decompose(&row.mod_id).and_then(|(game, _)| details.domains.get(&game).cloned()),
        place: Place::Nexus,
    }
}

/// What the dependency with these rows still needs; `None` when it is
/// satisfied or nothing can be done about it (upstream `classifyDependency`).
fn requirement(rows: &[&CandidateRow], owned: &Owned, details: &Details) -> Option<FileRequirement> {
    let branches: Vec<Branch> = group_by(rows.iter().copied(), |r| &r.mod_file_id).iter().map(|rows| branch(rows, owned, details)).collect();
    let done = |b: &Branch| {
        // Off with nothing else on in its place: the user's choice.
        let turned_off = b.disabled.is_some() && b.wrong.is_none();
        b.satisfied || turned_off || b.recommended.is_some_and(|r| r.mod_id == VORTEX_MOD_UID)
    };
    if branches.iter().any(done) {
        return None;
    }
    let options: Vec<Fix> = branches
        .iter()
        .filter_map(|b| {
            let file = b.disabled.map(|f| &f.file).or(b.downloaded).cloned().or_else(|| b.recommended.map(|r| candidate(r, details)))?;
            Some(Fix { file, replaces: b.wrong.map(|f| f.file.clone()) })
        })
        .collect();
    (!options.is_empty()).then(|| FileRequirement { id: rows[0].definition_id.clone(), any_of: branches.len() > 1, options })
}

/// What each enabled file still needs, given the candidates for its
/// dependencies (by source file) and details.
fn resolve(owned: &Owned, candidates: &HashMap<String, Vec<CandidateRow>>, details: &Details) -> Vec<SourceRequirements> {
    let mut seen = HashSet::new();
    owned
        .installed
        .iter()
        .filter(|f| f.enabled && f.emits && seen.insert(f.file.uid.as_str()))
        .filter_map(|f| {
            let rows = candidates.get(&f.file.uid)?;
            let requirements: Vec<FileRequirement> =
                group_by(rows, |r| &r.definition_id).iter().filter_map(|rows| requirement(rows, owned, details)).collect();
            (!requirements.is_empty()).then(|| SourceRequirements { source: f.file.clone(), requirements })
        })
        .collect()
}

/// Every file in `found` but the sources.
fn surfaced(found: &mut [SourceRequirements]) -> impl Iterator<Item = &mut FileRef> {
    found.iter_mut().flat_map(|s| &mut s.requirements).flat_map(|r| &mut r.options).flat_map(|o| std::iter::once(&mut o.file).chain(&mut o.replaces))
}

// ----- running --------------------------------------------------------------------------

/// Rows fetched lately, by id.
pub(super) struct Kept<T>(Mutex<HashMap<String, (Instant, T)>>);

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<T: Clone> Kept<T> {
    /// The rows of `ids`, asking `fetch` for those not here (upstream
    /// `resolveCached`). Ids it leaves out are asked for again next time.
    async fn get(&self, ids: &[String], fetch: impl AsyncFnOnce(&[String]) -> Result<HashMap<String, T>>) -> Result<HashMap<String, T>> {
        let mut out = HashMap::new();
        let mut missing = Vec::new();
        {
            let kept = self.0.lock();
            let mut seen = HashSet::new();
            for id in ids.iter().filter(|id| seen.insert(id.as_str())) {
                match kept.get(id).filter(|(at, _)| at.elapsed() < CACHE_TTL) {
                    Some((_, row)) => _ = out.insert(id.clone(), row.clone()),
                    None => missing.push(id.clone()),
                }
            }
        }
        if !missing.is_empty() {
            let fetched = fetch(&missing).await?;
            let now = Instant::now();
            self.0.lock().extend(fetched.iter().map(|(id, row)| (id.clone(), (now, row.clone()))));
            out.extend(fetched);
        }
        Ok(out)
    }
}

/// What this check keeps between runs.
#[derive(Default)]
pub(super) struct Caches {
    candidates: Kept<Vec<CandidateRow>>,
    versions: Kept<FileVersion>,
    mods: Kept<ModSummary>,
    /// Numbers of other games mods here came from, by domain.
    games: Mutex<HashMap<String, u64>>,
}

/// What a run found.
pub(super) struct Found {
    pub files: Vec<SourceRequirements>,
    pub message: String,
}

impl Found {
    /// No requirements, and why.
    pub fn nothing(message: &str) -> Self {
        Self { files: Vec::new(), message: message.to_string() }
    }
}

impl Engine {
    /// Run the check on the active game's mods (upstream `runFileLevelRequirements`).
    pub(super) async fn check_file_requirements(self: &Arc<Self>) -> Result<Found> {
        let (owned, domains) = self.owned_files().await?;
        let satisfied = |n: usize| Found::nothing(&format!("All file requirements satisfied (checked {n} files)"));
        let checked = owned.installed.len();
        let sources: Vec<String> = owned.installed.iter().filter(|f| f.enabled && f.emits).map(|f| f.file.uid.clone()).collect();
        if sources.is_empty() {
            return Ok(satisfied(checked));
        }
        let caches = &self.health.files;
        let installed: Vec<String> = owned.installed.iter().map(|f| f.file.uid.clone()).collect();
        let mut details = Details { versions: self.versions_of(&installed).await?, mods: HashMap::new(), domains };
        let candidates = caches
            .candidates
            .get(&sources, async |missing: &[String]| {
                // Files that need nothing are remembered too.
                let mut out: HashMap<String, Vec<CandidateRow>> = missing.iter().map(|id| (id.clone(), Vec::new())).collect();
                for row in self.nexus.dependency_candidates(missing).await? {
                    if let Some(rows) = out.get_mut(&row.source_version_id) {
                        rows.push(row);
                    }
                }
                Ok(out)
            })
            .await?;

        // The first pass shows which files need their details.
        let mut first = resolve(&owned, &candidates, &details);
        if first.is_empty() {
            return Ok(satisfied(checked));
        }
        let (mut files, mut mods) = (BTreeSet::new(), BTreeSet::new());
        for f in surfaced(&mut first) {
            if f.place == Place::Nexus {
                files.insert(f.uid.clone());
            }
            mods.insert(f.mod_uid.clone());
        }
        details.versions.extend(self.versions_of(&Vec::from_iter(files)).await?);
        // Only shown, so the check goes on without them.
        details.mods = caches
            .mods
            .get(&Vec::from_iter(mods), async |missing: &[String]| {
                Ok(self.nexus.mod_summaries(missing).await?.into_iter().map(|m| (m.id.clone(), m)).collect())
            })
            .await
            .unwrap_or_else(|e| {
                tracing::warn!(error = %format!("{e:#}"), "failed to fetch mod details for file requirements");
                HashMap::new()
            });
        let mut files = resolve(&owned, &candidates, &details);
        for f in surfaced(&mut files).filter(|f| f.place != Place::Nexus) {
            let Some(m) = details.mods.get(&f.mod_uid) else { continue };
            // A mod can be flagged after it was downloaded.
            f.adult = m.adult_content;
            if matches!(f.place, Place::Downloaded(_)) {
                // A download only knows its file's name.
                f.mod_name.clone_from(&m.name);
                f.summary = Some(m.summary.clone()).filter(|s| !s.is_empty());
            }
        }
        let total: usize = files.iter().map(|s| s.requirements.len()).sum();
        let message = format!("Found {total} file requirements across {} files", files.len());
        Ok(Found { files, message })
    }

    async fn versions_of(&self, uids: &[String]) -> Result<HashMap<String, FileVersion>> {
        self.health
            .files
            .versions
            .get(uids, async |missing: &[String]| Ok(self.nexus.file_versions(missing).await?.into_iter().map(|v| (v.id.clone(), v)).collect()))
            .await
    }

    /// The Nexus Mods files the active game has, installed or only
    /// downloaded, and the domains of the games they are from.
    async fn owned_files(self: &Arc<Self>) -> Result<(Owned, HashMap<u64, String>)> {
        struct Mine {
            nexus: NexusRef,
            file: FileRef,
            /// Installed: whether its own requirements count.
            emits: Option<bool>,
        }
        let unnamed = |place| FileRef {
            uid: String::new(),
            mod_uid: String::new(),
            mod_name: String::new(),
            summary: None,
            file_name: String::new(),
            version: String::new(),
            adult: false,
            domain: None,
            place,
        };
        let mine: Vec<Mine> = {
            let s = self.snapshot();
            let mods = s.game_state.mods.values().filter(|m| m.mod_type != "collection" && crate::mod_meta::source_id(m) == Some("nexus"));
            let installed = mods.filter_map(|m| {
                let text = |k: &str| m.attributes.get(k).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from);
                let file = FileRef {
                    mod_name: crate::mod_meta::display_name(m).to_string(),
                    file_name: text("logicalFileName").or_else(|| m.archive_name.clone()).unwrap_or_else(|| m.name.clone()),
                    version: m.version.clone().unwrap_or_default(),
                    adult: m.attributes.get("adultContent").and_then(|v| v.as_bool()).unwrap_or(false),
                    ..unnamed(Place::Installed { id: m.id.clone(), enabled: m.enabled })
                };
                Some(Mine { nexus: m.nexus.clone()?, file, emits: Some(m.collection.is_none()) })
            });
            let downloaded = s.downloads.files.values().filter(|d| !s.downloads.broken.contains_key(&d.id)).filter_map(|d| {
                let nexus = d.nexus.clone()?;
                if s.game_state.mods.values().any(|m| d.installed_as(m)) {
                    return None;
                }
                let name = d.name.clone().unwrap_or_else(|| d.file_name.clone());
                let file = FileRef {
                    mod_name: name.clone(),
                    file_name: name,
                    version: d.version.clone().unwrap_or_default(),
                    ..unnamed(Place::Downloaded(d.id.clone()))
                };
                Some(Mine { nexus, file, emits: None })
            });
            installed.chain(downloaded).filter(|m| m.nexus.file_id > 0).collect()
        };
        let mut owned = Owned::default();
        if !mine.iter().any(|m| m.emits.is_some()) {
            return Ok((owned, HashMap::new()));
        }
        let mut games: HashMap<String, Option<u64>> = HashMap::new();
        for m in &mine {
            let domain = m.nexus.domain.to_lowercase();
            if let Entry::Vacant(game) = games.entry(domain) {
                let number = self.game_number(game.key()).await?;
                game.insert(number);
            }
        }
        for Mine { nexus, file, emits } in mine {
            let domain = nexus.domain.to_lowercase();
            let Some(game) = games.get(&domain).copied().flatten() else { continue };
            let file = FileRef { uid: composite(game, nexus.file_id), mod_uid: composite(game, nexus.mod_id), domain: Some(domain), ..file };
            match (emits, &file.place) {
                (Some(emits), Place::Installed { enabled, .. }) => owned.installed.push(Installed { enabled: *enabled, emits, file }),
                _ => owned.downloaded.push(file),
            }
        }
        Ok((owned, games.into_iter().filter_map(|(domain, number)| Some((number?, domain))).collect()))
    }

    /// A game's number on Nexus Mods; `None` for another game than the
    /// active one when it can't be found out.
    async fn game_number(self: &Arc<Self>, domain: &str) -> Result<Option<u64>> {
        if self.game().is_some_and(|g| g.nexus_domain().eq_ignore_ascii_case(domain)) {
            return self.nexus_game_id().await.map(Some);
        }
        if let Some(id) = self.health.files.games.lock().get(domain) {
            return Ok(Some(*id));
        }
        match self.nexus.game_info(domain).await {
            Ok(info) => {
                self.health.files.games.lock().insert(domain.to_string(), info.id);
                Ok(Some(info.id))
            }
            Err(e) => {
                tracing::warn!(domain, error = %format!("{e:#}"), "unknown game; its files aren't checked");
                Ok(None)
            }
        }
    }

    // ----- acting on it ---------------------------------------------------------------------

    /// Hide or show entries. Kept by requirement, so a new one of the same
    /// file still shows.
    pub fn set_file_issues_hidden(&self, issues: &[FileIssue], hidden: bool) {
        let result = self.update_settings(|s| {
            let all = &mut s.health_check.hidden_file_requirements;
            for issue in issues {
                let list = all.entry(issue.source.uid.clone()).or_default();
                list.retain(|id| !issue.requirements.iter().any(|r| r.id == *id));
                if hidden {
                    list.extend(issue.requirements.iter().map(|r| r.id.clone()));
                }
            }
            all.retain(|_, l| !l.is_empty());
        });
        if let Err(e) = result {
            tracing::warn!("could not save the hidden requirements: {e:#}");
        }
    }

    /// Do what satisfies requirements: enable installed versions (together,
    /// so there is one deploy), install downloaded files, download and
    /// install the others. A free account gets their pages on the website.
    pub fn apply_fixes(self: &Arc<Self>, fixes: Vec<Fix>) {
        let premium = self.snapshot().user.as_ref().is_some_and(|u| u.is_premium);
        let mut started = HashSet::new();
        let (mut on, mut off) = (Vec::new(), Vec::new());
        for fix in fixes {
            if !started.insert(fix.file.uid.clone()) {
                continue;
            }
            let wrong = match &fix.replaces {
                Some(FileRef { place: Place::Installed { id, .. }, .. }) => Some(id.clone()),
                _ => None,
            };
            match &fix.file.place {
                Place::Installed { id, .. } => {
                    on.push(id.clone());
                    off.extend(wrong);
                }
                Place::Nexus if !premium => match fix.file.file_page() {
                    Some(page) => _ = crate::ipc::open_url(&page),
                    None => tracing::warn!(uid = fix.file.uid, "cannot open file page: unresolved mod or file id"),
                },
                Place::Nexus | Place::Downloaded(_) => {
                    let this = self.clone();
                    self.spawn(async move {
                        let result = this.install_fix(&fix.file, wrong).await;
                        if let Err(e) = &result
                            && !crate::install::Cancelled::caused(e)
                        {
                            this.notify(Level::Error, format!("Failed to install requirement: {}: {e:#}", fix.file.mod_name));
                        }
                        Ok(())
                    });
                }
            }
        }
        if !on.is_empty() {
            let this = self.clone();
            self.spawn(async move { this.switch_versions(&on, &off).await });
        }
    }

    async fn install_fix(self: &Arc<Self>, file: &FileRef, wrong: Option<String>) -> Result<()> {
        let installed = match &file.place {
            Place::Downloaded(id) => self.install_download(id).await?,
            _ => {
                let (domain, mod_id, file_id) = file.nexus().ok_or_else(|| anyhow!("the file's page on Nexus Mods isn't known"))?;
                self.download_and_install_mod(domain, mod_id, file_id, None).await?;
                let s = self.snapshot();
                let is_it = |n: &NexusRef| n.mod_id == mod_id && n.file_id == file_id;
                s.game_state.mods.values().filter(|m| m.nexus.as_ref().is_some_and(is_it)).max_by_key(|m| m.installed_at).map(|m| m.id.clone())
            }
        };
        // Not installed: the download was paused, or runs for someone else.
        let Some(id) = installed else { return Ok(()) };
        // The requirement needs it enabled, whatever new mods default to.
        self.switch_versions(&[id], wrong.as_slice()).await
    }

    /// Turn mods on and others off, then deploy if that is done by itself.
    async fn switch_versions(self: &Arc<Self>, on: &[String], off: &[String]) -> Result<()> {
        for id in off.iter().filter(|id| !on.contains(id)) {
            self.set_mod_enabled(id, false);
        }
        for id in on {
            self.set_mod_enabled(id, true);
        }
        let deploy = {
            let s = self.snapshot();
            s.settings.auto_deploy && s.needs_deploy
        };
        if deploy {
            self.deploy_now().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
