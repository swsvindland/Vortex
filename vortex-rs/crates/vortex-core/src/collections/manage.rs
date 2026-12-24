//! Looking after installed collections: removing one (upstream
//! `collections/index.ts` `removeCollection`), updating one to a new
//! revision (`collections/eventHandlers.ts` `collectionUpdate`,
//! `util/collectionUpdate.ts` `findObsoleteMembers`, the changelog of
//! `views/InstallDialog/InstallChangelogDialog.tsx`), and the instructions a
//! curator gives for single mods (`instructions_overlay`, shown while the
//! mod installs and from the collection's page).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use serde::Deserialize;
use serde_json::json;

use super::install::find_installed;
use super::types::CollectionJson;
use crate::engine::{Engine, Level};
use crate::fsops::discard_tree;
use crate::progress::{RemovalProgress, RemovalStep, WorkProgress};
use crate::state::{CollectionEntry, DownloadOrigin, ModEntry, RuleKind};

/// How long removing a collection waits for its install to stop. A deployment
/// with a LOOT sort is finished first, which takes a minute with large lists.
const STOP_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// A mod of the collection being removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalMember {
    pub id: String,
    pub name: String,
    /// Other installed collections that have it: it is kept for them.
    pub kept_for: Vec<String>,
}

/// The "remove collection" question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionRemoval {
    pub slug: String,
    pub name: String,
    /// Its install isn't finished (upstream then asks to cancel the installation).
    pub incomplete: bool,
    pub members: Vec<RemovalMember>,
}

/// The newest revision of an installed collection, when newer than it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionUpdate {
    pub revision: u32,
    /// The curator's changelog for it (Markdown), if any.
    pub changelog: Option<String>,
    /// When the changelog was written (ISO 8601).
    pub changelog_at: Option<String>,
}

/// The mods a new revision dropped, waiting for "keep or remove".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionCleanup {
    pub slug: String,
    pub name: String,
    /// The revision being installed.
    pub revision: u32,
    /// (mod id, name).
    pub mods: Vec<(String, String)>,
}

/// A curator's instructions for one mod, shown beside whatever is on screen
/// (upstream's instructions overlay).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlay {
    pub id: String,
    pub title: String,
    /// Markdown.
    pub text: String,
    /// The collection the mod belongs to.
    pub collection: Option<String>,
}

/// The installed mods a collection has: those its members match, and those
/// it installed (it may have picked a newer file than it lists).
pub fn members_of(mods: &BTreeMap<String, ModEntry>, collection: Option<&CollectionJson>, slug: &str) -> BTreeSet<String> {
    let mut out: BTreeSet<String> =
        mods.values().filter(|m| m.mod_type != "collection" && m.collection.as_deref() == Some(slug)).map(|m| m.id.clone()).collect();
    if let Some(c) = collection {
        out.extend(c.mods.iter().filter_map(|spec| find_installed(mods, spec, slug)).map(|m| m.id.clone()));
    }
    out
}

/// The collection.json of an installed collection, from its staging folder.
pub fn read_collection_json(staging: &Path, entry: &CollectionEntry) -> Option<CollectionJson> {
    let bytes = fs::read(staging.join(&entry.folder).join("collection.json")).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The mods of the old revision of `slug` that the new one doesn't have and
/// no other installed collection has either (upstream `findObsoleteMembers`).
pub fn obsolete_members(
    mods: &BTreeMap<String, ModEntry>,
    old: Option<&CollectionJson>,
    new: &CollectionJson,
    slug: &str,
    others: &[(String, Option<CollectionJson>)],
) -> Vec<String> {
    let old_members = members_of(mods, old, slug);
    let wanted: BTreeSet<String> = new.mods.iter().filter_map(|spec| find_installed(mods, spec, slug)).map(|m| m.id.clone()).collect();
    let elsewhere: BTreeSet<String> =
        others.iter().filter(|(other, _)| other != slug).flat_map(|(other, json)| members_of(mods, json.as_ref(), other)).collect();
    old_members.into_iter().filter(|id| !wanted.contains(id) && !elsewhere.contains(id)).collect()
}

/// For each mod that a collection other than `slug` has, that collection.
pub fn shared_owners(mods: &BTreeMap<String, ModEntry>, collections: &[(String, Option<CollectionJson>)], slug: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (other, json) in collections.iter().filter(|(other, _)| other != slug) {
        for id in members_of(mods, json.as_ref(), other) {
            out.entry(id).or_insert_with(|| other.clone());
        }
    }
    out
}

const LATEST_QUERY: &str = r#"
query collectionRevision($slug: String!, $viewAdultContent: Boolean) {
  collectionRevision(slug: $slug, viewAdultContent: $viewAdultContent) {
    revisionNumber
    collectionChangelog { description createdAt }
  }
}"#;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LatestGql {
    revision_number: u32,
    #[serde(default)]
    collection_changelog: Option<ChangelogGql>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChangelogGql {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
}

impl Engine {
    /// The installed collections with their collection.json, read off disk.
    pub(super) fn installed_collections(&self) -> Vec<(String, Option<CollectionJson>)> {
        let Some(game) = self.game() else { return Vec::new() };
        let staging = self.paths.staging(game.id());
        let entries: Vec<CollectionEntry> = self.snapshot().game_state.collections.values().cloned().collect();
        entries.iter().map(|e| (e.slug.clone(), read_collection_json(&staging, e))).collect()
    }

    /// Ask about removing a collection: works out its mods and which other
    /// collections share them, then shows the question.
    pub fn prepare_collection_removal(self: &Arc<Self>, slug: &str) {
        let this = self.clone();
        let slug = slug.to_string();
        self.spawn(async move {
            let engine = this.clone();
            let slug2 = slug.clone();
            let removal = tokio::task::spawn_blocking(move || engine.collection_removal(&slug2)).await??;
            this.mutate(|s| s.collection_removal = Some(removal));
            Ok(())
        });
    }

    fn collection_removal(&self, slug: &str) -> Result<CollectionRemoval> {
        let collections = self.installed_collections();
        let (mods, entry, install) = {
            let s = self.snapshot();
            (
                s.game_state.mods.clone(),
                s.game_state.collections.get(slug).cloned(),
                s.installs.iter().find(|i| i.slug == slug).map(|i| (i.name.clone(), i.stage)),
            )
        };
        let name = entry
            .as_ref()
            .map(|e| e.name.clone())
            .or_else(|| install.as_ref().map(|(n, _)| n.clone()))
            .ok_or_else(|| anyhow!("collection {slug} is not installed"))?;
        let json = collections.iter().find(|(s, _)| s == slug).and_then(|(_, j)| j.as_ref());
        let names: BTreeMap<String, String> =
            self.snapshot().game_state.collections.values().map(|e| (e.slug.clone(), e.name.clone())).collect();
        let others: Vec<(&str, BTreeSet<String>)> = collections
            .iter()
            .filter(|(other, _)| other != slug)
            .map(|(other, json)| (other.as_str(), members_of(&mods, json.as_ref(), other)))
            .collect();
        let mut members: Vec<RemovalMember> = members_of(&mods, json, slug)
            .into_iter()
            .filter_map(|id| mods.get(&id))
            .map(|m| RemovalMember {
                id: m.id.clone(),
                name: m.name.clone(),
                kept_for: others
                    .iter()
                    .filter(|(_, members)| members.contains(&m.id))
                    .map(|(other, _)| names.get(*other).cloned().unwrap_or_else(|| other.to_string()))
                    .collect(),
            })
            .collect();
        members.sort_by_key(|m| m.name.to_lowercase());
        let incomplete =
            entry.as_ref().is_none_or(|e| e.completed_at.is_none()) || install.is_some_and(|(_, stage)| stage.is_running());
        Ok(CollectionRemoval { slug: slug.to_string(), name, incomplete, members })
    }

    pub fn cancel_collection_removal(&self) {
        self.mutate(|s| s.collection_removal = None);
    }

    /// Remove a collection (upstream `removeCollection`): its install stops,
    /// the mods in `remove` are uninstalled (with their archives, when
    /// `delete_archives`), the rest stop belonging to it, and the collection
    /// itself goes, with its archive.
    pub fn remove_collection(self: &Arc<Self>, slug: &str, remove: Vec<String>, delete_archives: bool) {
        self.mutate(|s| s.collection_removal = None);
        let this = self.clone();
        let slug = slug.to_string();
        self.spawn(async move { this.remove_collection_async(&slug, &remove, delete_archives).await });
    }

    pub async fn remove_collection_async(self: &Arc<Self>, slug: &str, remove: &[String], delete_archives: bool) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        if let Some(r) = &self.snapshot().removal {
            bail!("Wait until {} is removed", r.name);
        }
        let name = {
            let s = self.snapshot();
            s.game_state
                .collections
                .get(slug)
                .map(|c| c.name.clone())
                .or_else(|| s.installs.iter().find(|i| i.slug == slug).map(|i| i.name.clone()))
                .unwrap_or_else(|| slug.to_string())
        };
        self.mutate(|s| s.removal = Some(RemovalProgress::new(slug, &name)));
        let result = async {
            // Stop its install first, so it adds nothing behind our back.
            self.cancel_collection_install(slug);
            let started = Instant::now();
            while self.snapshot().installs.iter().any(|i| i.slug == slug && i.stage.is_running()) {
                if started.elapsed() > STOP_TIMEOUT {
                    bail!("its installation did not stop; try again once it did");
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if !remove.is_empty() {
                self.remove_mods_now(remove, delete_archives).await?;
            }
            // Mods another installed collection has too now belong to it.
            let new_owner = {
                let collections = self.installed_collections();
                let mods = self.snapshot().game_state.mods.clone();
                shared_owners(&mods, &collections, slug)
            };
            let folders: Vec<String> = self.mutate_persisted(|s| {
                let gs = &mut s.game_state;
                for m in gs.mods.values_mut() {
                    if m.collection.as_deref() == Some(slug) {
                        m.collection = new_owner.get(&m.id).cloned();
                    }
                }
                let folder = gs.collections.remove(slug).map(|c| c.folder);
                for p in gs.profiles.values_mut() {
                    p.pending_plugin_setup.retain(|c| c != slug);
                }
                s.installs.retain(|i| i.slug != slug);
                s.collection_updates.remove(slug);
                s.overlays.retain(|o| o.collection.as_deref() != Some(slug));
                folder.into_iter().collect()
            });
            // Its unpacked folders (every revision) and its own archives.
            let staging = self.paths.staging(game.id());
            let prefix = format!("collection-{slug}-rev");
            let tag = format!("collection:{slug}:");
            let archives: Vec<(String, std::path::PathBuf)> = self
                .snapshot()
                .downloads
                .files
                .values()
                .filter(|d| d.origin == DownloadOrigin::Own && d.name.as_deref().is_some_and(|n| n.starts_with(&tag)))
                .map(|d| (d.id.clone(), d.path.clone()))
                .collect();
            let staging2 = staging.clone();
            let work = self.removal_step(RemovalStep::DeletingCollection);
            tokio::task::spawn_blocking(move || {
                use rayon::prelude::*;
                // (An empty name would be the whole staging folder.)
                let mut dirs: BTreeSet<std::path::PathBuf> =
                    folders.iter().filter(|f| !f.is_empty()).map(|f| staging2.join(f)).collect();
                if let Ok(rd) = fs::read_dir(&staging2) {
                    dirs.extend(
                        rd.flatten()
                            .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix) && e.path().is_dir())
                            .map(|e| e.path()),
                    );
                }
                // Bundled mods can be thousands of files: side by side, and
                // counted one by one.
                let bundled: Vec<std::path::PathBuf> = dirs
                    .iter()
                    .filter_map(|d| fs::read_dir(d.join("bundled")).ok())
                    .flat_map(|rd| rd.flatten())
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| e.path())
                    .collect();
                work.plan(bundled.len() + dirs.len() + archives.len());
                bundled.par_iter().for_each(|d| {
                    discard_tree(d);
                    work.step();
                });
                for d in dirs {
                    discard_tree(&d);
                    work.step();
                }
                // One that can't be deleted stays in the list, so it can be
                // deleted on the Downloads page.
                archives
                    .into_iter()
                    .filter(|(_, path)| {
                        let gone = fs::remove_file(path).is_ok() || !path.exists();
                        work.step();
                        gone
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .map(|archives| {
                self.mutate_persisted(|s| {
                    for (id, _) in &archives {
                        s.downloads.files.remove(id);
                    }
                })
            })?;
            anyhow::Ok(())
        }
        .await;
        self.mutate(|s| s.removal = None);
        self.flush();
        match &result {
            Ok(()) => self.notify(Level::Success, format!("Removed {name}")),
            Err(e) => self.notify(Level::Error, format!("Failed to remove {name}: {e:#}")),
        }
        Ok(())
    }

    /// Its files are being deleted: it can't be installed meanwhile.
    pub(crate) fn not_being_removed(&self, slug: &str) -> Result<()> {
        match &self.snapshot().removal {
            Some(r) if r.slug == slug => bail!("Wait until {} is removed", r.name),
            _ => Ok(()),
        }
    }

    /// The removal in progress is at `step` now; the counter for it. (Nobody
    /// looks at it when mods are removed without their collection.)
    fn removal_step(&self, step: RemovalStep) -> Arc<WorkProgress> {
        let work: Arc<WorkProgress> = Default::default();
        self.mutate(|s| {
            if let Some(r) = &mut s.removal {
                r.step = step;
                r.work = work.clone();
            }
        });
        work
    }

    /// Uninstall mods: they leave every profile, other mods' load order
    /// rules on them go (upstream `did-remove-mod`), their files are taken
    /// out of the game folder, and their staging folders are deleted. With
    /// `delete_archives`, the archives this app downloaded for them go too,
    /// unless a mod that stays was installed from the same archive.
    pub async fn remove_mods_now(self: &Arc<Self>, ids: &[String], delete_archives: bool) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let ids: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        let archives: Vec<(String, std::path::PathBuf)> = if delete_archives {
            let s = self.snapshot();
            let mods = &s.game_state.mods;
            let leaving: Vec<&ModEntry> = mods.values().filter(|m| ids.contains(m.id.as_str())).collect();
            let staying: Vec<&ModEntry> = mods.values().filter(|m| !ids.contains(m.id.as_str())).collect();
            let from = |d: &crate::state::DownloadEntry, m: &ModEntry| {
                d.md5.as_deref().zip(m.archive_md5.as_deref()).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
                    || d.nexus.as_ref().zip(m.nexus.as_ref()).is_some_and(|(a, b)| a.mod_id == b.mod_id && a.file_id == b.file_id)
                    || m.archive_name.as_deref() == Some(d.file_name.as_str())
            };
            s.downloads
                .files
                .values()
                // Never anything in upstream Vortex's download folder.
                .filter(|d| d.origin == DownloadOrigin::Own)
                .filter(|d| leaving.iter().any(|m| from(d, m)) && !staying.iter().any(|m| from(d, m)))
                .map(|d| (d.id.clone(), d.path.clone()))
                .collect()
        } else {
            Vec::new()
        };
        self.mutate_persisted(|s| {
            let gs = &mut s.game_state;
            for id in &ids {
                gs.mods.remove(*id);
                gs.forget_mod(id);
            }
            for m in gs.mods.values_mut() {
                m.rules.retain(|r| {
                    !(ids.contains(r.target.as_str()) && matches!(r.kind, RuleKind::Before | RuleKind::After | RuleKind::Conflicts))
                });
            }
            s.needs_deploy = true;
        });
        // Take their files out of the game before their staged files go.
        self.removal_step(RemovalStep::Undeploying);
        self.deploy_now().await?;
        let staging = self.paths.staging(game.id());
        let dirs: Vec<std::path::PathBuf> = ids.iter().map(|id| staging.join(id)).collect();
        let work = self.removal_step(RemovalStep::DeletingMods);
        work.plan(dirs.len());
        tokio::task::spawn_blocking(move || {
            use rayon::prelude::*;
            dirs.par_iter().for_each(|d| {
                discard_tree(d);
                work.step();
            });
        })
        .await?;
        let work = self.removal_step(RemovalStep::DeletingArchives);
        work.plan(archives.len());
        let removed_archives = tokio::task::spawn_blocking(move || {
            let gone = |p: &std::path::Path| {
                let gone = fs::remove_file(p).is_ok() || !p.exists();
                work.step();
                gone
            };
            archives.into_iter().filter(|(_, p)| gone(p)).map(|(id, _)| id).collect::<Vec<_>>()
        })
        .await?;
        if !removed_archives.is_empty() {
            self.mutate_persisted(|s| {
                for id in &removed_archives {
                    s.downloads.files.remove(id);
                }
            });
        }
        Ok(())
    }

    /// Look up the newest revision of every installed collection (upstream
    /// refreshes collection info when the collections are shown). Newer ones
    /// end up in [`Snapshot::collection_updates`](crate::engine::Snapshot::collection_updates).
    pub fn check_collection_updates(self: &Arc<Self>) {
        if !self.nexus.has_api_key() {
            return;
        }
        let installed: Vec<(String, u32)> =
            self.snapshot().game_state.collections.values().map(|c| (c.slug.clone(), c.revision)).collect();
        let this = self.clone();
        self.spawn(async move {
            for (slug, revision) in installed {
                let latest: Result<LatestGql> = this
                    .nexus
                    .graphql(LATEST_QUERY, json!({ "slug": slug, "viewAdultContent": true }), "collectionRevision")
                    .await;
                match latest {
                    Ok(l) if l.revision_number > revision => {
                        let update = RevisionUpdate {
                            revision: l.revision_number,
                            changelog: l.collection_changelog.as_ref().and_then(|c| c.description.clone()).filter(|d| !d.trim().is_empty()),
                            changelog_at: l.collection_changelog.and_then(|c| c.created_at),
                        };
                        this.mutate(|s| s.collection_updates.insert(slug.clone(), update));
                    }
                    Ok(_) => {
                        this.mutate(|s| s.collection_updates.remove(&slug));
                    }
                    Err(e) => tracing::warn!("checking {slug} for a new revision: {e:#}"),
                }
            }
            Ok(())
        });
    }

    /// "Update": fetch the newest revision, ask what happens to the mods it
    /// dropped, then show its install dialog like for an added collection.
    pub fn update_collection(self: &Arc<Self>, slug: &str) {
        let Some(revision) = self.snapshot().collection_updates.get(slug).map(|u| u.revision) else { return };
        let this = self.clone();
        let slug = slug.to_string();
        self.spawn(async move { this.update_collection_async(&slug, revision).await });
    }

    pub async fn update_collection_async(self: &Arc<Self>, slug: &str, revision: u32) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        if self.snapshot().installs.iter().any(|i| i.slug == slug && i.stage.is_running()) {
            bail!("That collection is already being installed");
        }
        // The new revision, unpacked next to the old one.
        self.set_activity(Some("Downloading the collection update…".into()));
        let fetched = self.fetch_collection(game.id(), slug, Some(revision)).await;
        self.set_activity(None);
        let (meta, folder, _) = fetched?;
        let new_json: CollectionJson = serde_json::from_slice(&fs::read(folder.join("collection.json"))?)?;
        let collections = self.installed_collections();
        let (mods, name) = {
            let s = self.snapshot();
            (s.game_state.mods.clone(), s.game_state.collections.get(slug).map(|c| c.name.clone()).unwrap_or(meta.name.clone()))
        };
        let old_json = collections.iter().find(|(s, _)| s == slug).and_then(|(_, j)| j.as_ref());
        let obsolete = obsolete_members(&mods, old_json, &new_json, slug, &collections);
        if !obsolete.is_empty() {
            let (tx, rx) = tokio::sync::oneshot::channel();
            *self.cleanup_reply.lock() = Some(tx);
            let listed: Vec<(String, String)> =
                obsolete.iter().filter_map(|id| mods.get(id)).map(|m| (m.id.clone(), m.name.clone())).collect();
            self.mutate(|s| {
                s.collection_cleanup = Some(CollectionCleanup { slug: slug.to_string(), name: name.clone(), revision: meta.revision, mods: listed })
            });
            let remove: Vec<String> = rx.await.unwrap_or_default();
            self.mutate(|s| s.collection_cleanup = None);
            // Kept mods are on their own from now on, as if installed individually.
            self.mutate_persisted(|s| {
                for id in &obsolete {
                    if !remove.contains(id)
                        && let Some(m) = s.game_state.mods.get_mut(id)
                        && m.collection.as_deref() == Some(slug)
                    {
                        m.collection = None;
                    }
                }
            });
            if !remove.is_empty() {
                self.remove_mods_now(&remove, false).await?;
            }
        }
        // Dropped mods another collection has (never obsolete) now belong to it.
        let owners = shared_owners(&mods, &collections, slug);
        let wanted: BTreeSet<String> = new_json.mods.iter().filter_map(|spec| find_installed(&mods, spec, slug)).map(|m| m.id.clone()).collect();
        let moved: Vec<(String, String)> = members_of(&mods, old_json, slug)
            .into_iter()
            .filter(|id| !wanted.contains(id))
            .filter_map(|id| owners.get(&id).map(|o| (id, o.clone())))
            .collect();
        if !moved.is_empty() {
            self.mutate_persisted(|s| {
                for (id, owner) in &moved {
                    if let Some(m) = s.game_state.mods.get_mut(id)
                        && m.collection.as_deref() == Some(slug)
                    {
                        m.collection = Some(owner.clone());
                    }
                }
            });
        }
        // The install dialog for the new revision.
        let input = crate::nexus::nxm::NxmUrl::collection(game.nexus_domain(), slug, Some(meta.revision));
        self.add_collection_async(input).await?;
        self.mutate(|s| s.collection_updates.remove(slug));
        Ok(())
    }

    /// The answer to "Remove mods from old revision?": the mods to remove
    /// (the rest are kept).
    pub fn resolve_collection_cleanup(&self, remove: Vec<String>) {
        if let Some(tx) = self.cleanup_reply.lock().take() {
            let _ = tx.send(remove);
        }
        self.mutate(|s| s.collection_cleanup = None);
    }

    /// Debug builds only: made-up collection updates and questions, so their
    /// dialogs can be looked at without Nexus Mods (`--demo update|cleanup`).
    #[cfg(debug_assertions)]
    pub fn show_demo_collection_state(&self, update: Option<(String, RevisionUpdate)>, cleanup: Option<CollectionCleanup>) {
        self.mutate(|s| {
            if let Some((slug, u)) = update {
                s.collection_updates.insert(slug, u);
            }
            if cleanup.is_some() {
                s.collection_cleanup = cleanup;
            }
        });
    }

    /// Debug builds only: a collection's removal in progress (`--demo removing`).
    #[cfg(debug_assertions)]
    pub fn show_demo_removal(&self, slug: &str, name: &str, done: usize, total: usize) {
        self.mutate(|s| s.removal = Some(RemovalProgress::new(slug, name)));
        let work = self.removal_step(RemovalStep::DeletingMods);
        work.plan(total);
        (0..done).for_each(|_| work.step());
    }

    /// Show a curator's instructions for a mod (replacing an earlier copy).
    pub fn show_overlay(&self, overlay: Overlay) {
        self.mutate(|s| {
            s.overlays.retain(|o| o.id != overlay.id);
            s.overlays.push(overlay);
        });
    }

    /// An installed collection's per-mod instructions, from its manifest:
    /// mod name and text.
    pub fn collection_mod_instructions(&self, slug: &str) -> Vec<(String, String)> {
        let Some(game) = self.game() else { return Vec::new() };
        let Some(entry) = self.snapshot().game_state.collections.get(slug).cloned() else { return Vec::new() };
        let Some(json) = read_collection_json(&self.paths.staging(game.id()), &entry) else { return Vec::new() };
        json.mods
            .iter()
            .filter_map(|m| {
                let text = m.instructions.as_deref().filter(|t| !t.trim().is_empty())?;
                Some((m.name.clone(), text.to_string()))
            })
            .collect()
    }

    /// Close an instructions overlay.
    pub fn dismiss_overlay(&self, id: &str) {
        self.mutate(|s| s.overlays.retain(|o| o.id != id));
    }

    /// Remember that the user doesn't want to see a notice again (upstream
    /// `suppressNotification`).
    pub fn suppress_notice(&self, id: &str) {
        self.mutate(|s| {
            s.settings.suppressed.insert(id.to_string());
        });
        if let Err(e) = self.snapshot().settings.save(&self.paths) {
            tracing::error!("saving settings: {e:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, mod_id: u64, file_id: u64, tag: &str) -> serde_json::Value {
        json!({
            "name": name, "version": "1", "domainName": "skyrimspecialedition",
            "source": { "type": "nexus", "modId": mod_id, "fileId": file_id, "tag": tag }
        })
    }

    fn collection(mods: Vec<serde_json::Value>) -> CollectionJson {
        serde_json::from_value(json!({ "info": { "name": "c" }, "mods": mods })).unwrap()
    }

    fn installed(id: &str, mod_id: u64, file_id: u64, tag: &str, collection: Option<&str>) -> ModEntry {
        let mut m = ModEntry::new_for_test(id);
        m.nexus = Some(crate::state::NexusRef { domain: "skyrimspecialedition".into(), mod_id, file_id });
        m.tag = Some(tag.into());
        m.collection = collection.map(str::to_string);
        m
    }

    #[test]
    fn finds_the_mods_a_new_revision_dropped() {
        let mut mods = BTreeMap::new();
        for m in [
            installed("kept", 1, 10, "t1", Some("a")),
            installed("dropped", 2, 20, "t2", Some("a")),
            installed("updated-old", 3, 30, "t3", Some("a")),
            installed("shared", 4, 40, "t4", Some("a")),
            // The user's own mod, matched by nothing: not the collection's to drop.
            installed("users", 5, 50, "t5", None),
        ] {
            mods.insert(m.id.clone(), m);
        }
        let old = collection(vec![spec("Kept", 1, 10, "t1"), spec("Dropped", 2, 20, "t2"), spec("Updated", 3, 30, "t3"), spec("Shared", 4, 40, "t4")]);
        // Rev 2 keeps one, drops one, has a newer file of another (new tag).
        let new = collection(vec![spec("Kept", 1, 10, "t1"), spec("Updated", 3, 31, "t3b")]);
        // Another collection has "shared" (same file, its own tag).
        let other = collection(vec![spec("Shared", 4, 40, "x4")]);
        let others = vec![("a".to_string(), Some(old.clone())), ("b".to_string(), Some(other))];
        let obsolete = obsolete_members(&mods, Some(&old), &new, "a", &others);
        assert_eq!(obsolete, vec!["dropped", "updated-old"]);
    }

    #[test]
    fn members_include_what_the_collection_installed() {
        let mut mods = BTreeMap::new();
        // Installed by "a" from a newer file than it lists (update policy "latest").
        mods.insert("newer".into(), installed("newer", 1, 11, "t1", Some("a")));
        // Matches a's spec, but was the user's (or another collection's) first.
        mods.insert("adopted".into(), installed("adopted", 2, 20, "other-tag", None));
        mods.insert("unrelated".into(), installed("unrelated", 3, 30, "t3", None));
        let c = collection(vec![spec("One", 1, 10, "t1"), spec("Two", 2, 20, "t2")]);
        let members = members_of(&mods, Some(&c), "a");
        assert_eq!(members.into_iter().collect::<Vec<_>>(), vec!["adopted", "newer"]);
    }

    #[test]
    fn a_removed_collections_shared_mods_go_to_the_other_collection() {
        let mut mods = BTreeMap::new();
        mods.insert("shared".into(), installed("shared", 1, 10, "t1", Some("a")));
        mods.insert("own".into(), installed("own", 2, 20, "t2", Some("a")));
        let a = collection(vec![spec("Shared", 1, 10, "t1"), spec("Own", 2, 20, "t2")]);
        let b = collection(vec![spec("Shared", 1, 10, "b1")]);
        let collections = vec![("a".to_string(), Some(a)), ("b".to_string(), Some(b))];
        let owners = shared_owners(&mods, &collections, "a");
        assert_eq!(owners.into_iter().collect::<Vec<_>>(), vec![("shared".to_string(), "b".to_string())]);
    }
}
