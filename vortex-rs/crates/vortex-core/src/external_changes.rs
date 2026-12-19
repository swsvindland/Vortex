//! Files changed outside Vortex RS since the last deployment, and what the
//! user decides about them (upstream `mod_management/util/externalChanges.ts`
//! and `views/ExternalChangeDialog.tsx`).
//!
//! Before a deployment the files recorded in the last one are checked: a
//! deployed file that was replaced or edited, a deployed file that was
//! deleted, and a staged file that was deleted. The user keeps or reverts
//! each change ("Save" / "Revert"), and the deployment goes on from there;
//! Cancel cancels the deployment. Without someone to ask (the command line,
//! or while a collection installs) nothing is asked and the deployment
//! handles the changes as before: changed files are left where they are.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use anyhow::{Result, anyhow};
use chrono::{DateTime, Utc};
use rayon::prelude::*;

use crate::deploy::{DeployMethod, Manifest, ManifestFile, OnDisk, on_disk_quick};
use crate::engine::{Engine, Level};
use crate::fsops::read_json;
use crate::state::ModEntry;

/// What happened to a deployed file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ChangeKind {
    /// The file in the game folder was replaced or edited (upstream `refchange`).
    Modified,
    /// The file in the game folder was deleted (`deleted`).
    Deleted,
    /// The mod's staged file was deleted (`srcdeleted`).
    SourceDeleted,
}

/// What to do about a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeAction {
    /// Undo the change: put the staged file back in the game folder
    /// (`drop`, `restore`), or the deployed one back into staging (`import`
    /// for a deleted staged file).
    Revert,
    /// Keep the change: the game folder's version becomes the mod's file
    /// (`import`), the mod loses the deleted file (`delete`, `drop`).
    Keep,
    /// Modified files only: whichever of the two is newer (`newest`).
    Newer,
}

impl ChangeKind {
    /// The choices the dialog offers, default first (upstream's per-type
    /// action lists and defaults).
    pub fn actions(self) -> &'static [ChangeAction] {
        match self {
            ChangeKind::Modified => &[ChangeAction::Newer, ChangeAction::Revert, ChangeAction::Keep],
            ChangeKind::Deleted | ChangeKind::SourceDeleted => &[ChangeAction::Revert, ChangeAction::Keep],
        }
    }

    pub fn default_action(self) -> ChangeAction {
        self.actions()[0]
    }

    /// Upstream's labels for an action on this kind of change.
    pub fn label(self, action: ChangeAction) -> &'static str {
        match (self, action) {
            (ChangeKind::Modified, ChangeAction::Revert) => "Revert change (use staging file)",
            (ChangeKind::Modified, ChangeAction::Keep) => "Save change (use deployed file)",
            (ChangeKind::Modified, ChangeAction::Newer) => "Use newer file",
            (ChangeKind::Deleted, ChangeAction::Keep) => "Save change (delete file)",
            (ChangeKind::SourceDeleted, ChangeAction::Keep) => "Save change (delete file)",
            (_, _) => "Revert change (restore file)",
        }
    }

    /// The label of the section's "all" link for an action.
    pub fn label_all(self, action: ChangeAction) -> &'static str {
        match (self, action) {
            (ChangeKind::Modified, ChangeAction::Newer) => "Use newer file for all changes",
            (_, ChangeAction::Keep) => "Save all changes",
            (_, _) => "Revert all changes",
        }
    }

    /// The dialog's section heading.
    pub fn heading(self) -> &'static str {
        match self {
            ChangeKind::Modified => {
                "File content modified (\"Save\" will apply the changed file from the game folder permanently, \"Revert\" will restore the original file from the staging folder)"
            }
            ChangeKind::SourceDeleted => {
                "Source files were deleted (\"Save\" will remove the corresponding files permanently, \"Revert\" will restore them)"
            }
            ChangeKind::Deleted => {
                "Links were deleted (\"Save\" will remove the corresponding source files permanently, \"Revert\" will recreate the links)"
            }
        }
    }
}

/// One file changed outside Vortex RS.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalChange {
    pub kind: ChangeKind,
    /// The deployed file.
    pub target: PathBuf,
    /// Its path relative to the game folder, for display.
    pub path: String,
    /// The staged file it was deployed from.
    pub source: PathBuf,
    pub mod_id: String,
    pub mod_name: String,
    /// Modification times of the staged and the deployed file, when they exist.
    pub source_time: Option<DateTime<Utc>>,
    pub target_time: Option<DateTime<Utc>>,
}

impl ExternalChange {
    /// Whether "Use newer file" keeps the game folder's version.
    fn deployed_is_newer(&self) -> bool {
        match (self.target_time, self.source_time) {
            (Some(t), Some(s)) => t > s,
            (Some(_), None) => true,
            _ => false,
        }
    }
}

fn time(path: &Path) -> Option<DateTime<Utc>> {
    fs::metadata(path).and_then(|m| m.modified()).ok().map(DateTime::<Utc>::from)
}

/// Compare what the last deployment recorded with the disk. Only files of
/// mods that are still installed and enabled count: a disabled or removed
/// mod's files are not "changes" the user made.
pub fn detect(manifest_path: &Path, game_dir: &Path, mods: &BTreeMap<String, ModEntry>) -> Result<Vec<ExternalChange>> {
    let Some(manifest): Option<Manifest> = read_json(manifest_path)? else { return Ok(Vec::new()) };
    // Under move deployment the staged files are the ones in the game folder
    // (a .vortex_lnk stays behind): there is no second copy to compare with.
    // Deploying still leaves files it no longer recognizes in place.
    if manifest.method == DeployMethod::Move {
        return Ok(Vec::new());
    }
    let entries: Vec<(&PathBuf, &ManifestFile, &ModEntry)> = manifest
        .files
        .iter()
        .filter_map(|(t, f)| mods.get(&f.mod_id).filter(|m| m.enabled && m.mod_type != "collection").map(|m| (t, f, m)))
        .collect();
    let mut changes: Vec<ExternalChange> = entries
        .par_iter()
        .filter_map(|(target, f, m)| {
            let source_there = f.source.is_file();
            let kind = match on_disk_quick(manifest.method, target, f) {
                OnDisk::Missing if source_there => ChangeKind::Deleted,
                OnDisk::Missing => return None,
                OnDisk::Changed if source_there => ChangeKind::Modified,
                // Staged file gone: unless the whole mod folder went (a
                // removal Vortex RS is in the middle of), it was deleted.
                _ if !source_there => {
                    if !staging_folder_exists(&f.source, &m.id) {
                        return None;
                    }
                    ChangeKind::SourceDeleted
                }
                _ => return None,
            };
            let path = target.strip_prefix(game_dir).unwrap_or(target).to_string_lossy().replace('\\', "/");
            Some(ExternalChange {
                kind,
                target: (*target).clone(),
                path,
                source: f.source.clone(),
                mod_id: m.id.clone(),
                mod_name: m.name.clone(),
                source_time: time(&f.source),
                target_time: time(target),
            })
        })
        .collect();
    changes.sort_by(|a, b| (a.kind, &a.mod_name, &a.path).cmp(&(b.kind, &b.mod_name, &b.path)));
    Ok(changes)
}

/// Is the mod's staging folder (the ancestor of `source` named `mod_id`) there?
fn staging_folder_exists(source: &Path, mod_id: &str) -> bool {
    source.ancestors().find(|a| a.file_name().is_some_and(|n| n == mod_id)).is_some_and(Path::is_dir)
}

/// What applying the decisions did.
#[derive(Debug, Default)]
pub struct Applied {
    /// Mods whose staged files changed.
    pub staged_changed: BTreeSet<String>,
    pub warnings: Vec<String>,
}

/// Carry out the decisions, one action per change (upstream
/// `applyFileActions`). The deployment that follows does the rest: it links
/// staged files to where the game folder's copy was removed, and forgets
/// files whose staged copy is gone.
pub fn apply(changes: &[ExternalChange], actions: &[ChangeAction]) -> Applied {
    let mut out = Applied::default();
    for (c, &action) in changes.iter().zip(actions) {
        let action = match action {
            ChangeAction::Newer if c.deployed_is_newer() => ChangeAction::Keep,
            ChangeAction::Newer => ChangeAction::Revert,
            a => a,
        };
        let result: io::Result<bool> = match (c.kind, action) {
            // The staged file goes back into the game folder: the changed one goes.
            (ChangeKind::Modified, ChangeAction::Revert) => remove(&c.target).map(|_| false),
            // The game folder's version becomes the mod's file.
            (ChangeKind::Modified, ChangeAction::Keep) => move_file(&c.target, &c.source).map(|_| true),
            // The deployment links it again.
            (ChangeKind::Deleted, ChangeAction::Revert) => Ok(false),
            (ChangeKind::Deleted, ChangeAction::Keep) => remove(&c.source).map(|_| true),
            // Put the deployed file back into staging (a link: both stay).
            (ChangeKind::SourceDeleted, ChangeAction::Revert) => restore_source(&c.target, &c.source).map(|_| true),
            (ChangeKind::SourceDeleted, ChangeAction::Keep) => remove(&c.target).map(|_| false),
            (_, ChangeAction::Newer) => unreachable!("resolved above"),
        };
        match result {
            Ok(true) => {
                out.staged_changed.insert(c.mod_id.clone());
            }
            Ok(false) => {}
            Err(e) => out.warnings.push(format!("{}: {e}", c.target.display())),
        }
    }
    out
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Move `from` over `to` (another volume: copy, then remove).
fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    fs::copy(from, to)?;
    fs::remove_file(from)
}

fn restore_source(target: &Path, source: &Path) -> io::Result<()> {
    if let Some(dir) = source.parent() {
        fs::create_dir_all(dir)?;
    }
    match fs::hard_link(target, source) {
        Ok(()) => Ok(()),
        Err(_) => fs::copy(target, source).map(|_| ()),
    }
}

impl Engine {
    /// Before a deployment: find files changed outside Vortex RS and wait
    /// for the user's decisions, then carry them out. `Err` when the user
    /// cancelled the deployment.
    pub(crate) async fn settle_external_changes(self: &Arc<Self>, game_dir: &Path) -> Result<()> {
        if !self.interactive.load(Ordering::Acquire) {
            return Ok(());
        }
        let Some(game) = self.game() else { return Ok(()) };
        let (mods, installing) = {
            let s = self.snapshot();
            (s.game_state.mods.clone(), s.installs.iter().any(|i| i.stage.is_running()))
        };
        // Upstream resolves changes to the mods a collection install touches
        // by itself; here the deployment leaves them alone, as before.
        if installing {
            return Ok(());
        }
        let manifest = self.paths.deployment_manifest(game.id());
        let dir = game_dir.to_path_buf();
        let scan_started = std::time::Instant::now();
        let changes = tokio::task::spawn_blocking(move || detect(&manifest, &dir, &mods)).await??;
        tracing::debug!(changes = changes.len(), elapsed = ?scan_started.elapsed(), "external changes: scanned");
        if changes.is_empty() {
            return Ok(());
        }
        tracing::info!(count = changes.len(), "files changed outside Vortex RS");
        let (tx, rx) = tokio::sync::oneshot::channel();
        *self.external_reply.lock() = Some(tx);
        let shown = Arc::new(changes);
        self.mutate(|s| s.external_changes = Some(shown.clone()));
        let answer = rx.await.ok().flatten();
        self.mutate(|s| s.external_changes = None);
        let Some(actions) = answer else {
            self.notify(Level::Info, "Deployment cancelled");
            return Err(anyhow!(crate::install::Cancelled).context("deployment cancelled"));
        };
        let changes = shown.clone();
        let applied = tokio::task::spawn_blocking(move || apply(&changes, &actions)).await?;
        for w in &applied.warnings {
            tracing::warn!("external change: {w}");
        }
        if !applied.warnings.is_empty() {
            self.notify(
                Level::Warning,
                format!("{} external changes could not be applied (see the log)", applied.warnings.len()),
            );
        }
        if !applied.staged_changed.is_empty() {
            self.forget_staged_lists(&applied.staged_changed);
        }
        Ok(())
    }

    /// The external changes dialog's Confirm: one action per change, in the
    /// order the snapshot lists them.
    pub fn resolve_external_changes(&self, actions: Vec<ChangeAction>) {
        if let Some(tx) = self.external_reply.lock().take() {
            let _ = tx.send(Some(actions));
        }
    }

    /// The external changes dialog's Cancel: the deployment is cancelled.
    pub fn cancel_external_changes(&self) {
        if let Some(tx) = self.external_reply.lock().take() {
            let _ = tx.send(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::deploy;

    struct Setup {
        _dir: tempfile::TempDir,
        staging: PathBuf,
        game_dir: PathBuf,
        manifest: PathBuf,
        mods: BTreeMap<String, ModEntry>,
    }

    fn setup(files: &[(&str, &str, &str)]) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let game_dir = dir.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();
        let mut mods = BTreeMap::new();
        for (id, rel, content) in files {
            let p = staging.join(id).join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, content).unwrap();
            mods.entry(id.to_string()).or_insert_with(|| ModEntry::new_for_test(id));
        }
        let manifest = dir.path().join("deployment.json");
        Setup { _dir: dir, staging, game_dir, manifest, mods }
    }

    impl Setup {
        fn deploy(&self) -> crate::deploy::DeployReport {
            let game = crate::games::cyberpunk2077::Cyberpunk2077;
            deploy(&game, &self.game_dir, &self.staging, &self.mods, &self.manifest).unwrap()
        }
        fn changes(&self) -> Vec<ExternalChange> {
            detect(&self.manifest, &self.game_dir, &self.mods).unwrap()
        }
        fn read(&self, rel: &str) -> Option<String> {
            fs::read_to_string(self.game_dir.join(rel)).ok()
        }
        fn staged(&self, id: &str, rel: &str) -> Option<String> {
            fs::read_to_string(self.staging.join(id).join(rel)).ok()
        }
    }

    fn replace(path: &Path, content: &str) {
        fs::remove_file(path).unwrap();
        fs::write(path, content).unwrap();
    }

    fn set_mtime(path: &Path, secs: u64) {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn nothing_changed_nothing_to_ask() {
        let s = setup(&[("m1", "a.txt", "a"), ("m2", "b/b.txt", "b")]);
        s.deploy();
        assert!(s.changes().is_empty());
        // Editing through the hard link changes the staged file too: no change.
        fs::write(s.game_dir.join("a.txt"), "edited in place").unwrap();
        assert!(s.changes().is_empty());
    }

    #[test]
    fn detects_the_three_kinds() {
        let mut s = setup(&[("m1", "a.txt", "a"), ("m1", "b.txt", "b"), ("m1", "c.txt", "c"), ("m2", "d.txt", "d")]);
        s.deploy();
        replace(&s.game_dir.join("a.txt"), "the user's a");
        fs::remove_file(s.game_dir.join("b.txt")).unwrap();
        fs::remove_file(s.staging.join("m1/c.txt")).unwrap();
        // A disabled mod's files are not the user's changes.
        replace(&s.game_dir.join("d.txt"), "changed");
        s.mods.get_mut("m2").unwrap().enabled = false;
        let changes = s.changes();
        let kinds: Vec<(ChangeKind, &str)> = changes.iter().map(|c| (c.kind, c.path.as_str())).collect();
        assert_eq!(
            kinds,
            vec![(ChangeKind::Modified, "a.txt"), (ChangeKind::Deleted, "b.txt"), (ChangeKind::SourceDeleted, "c.txt")]
        );
        assert!(changes.iter().all(|c| c.mod_id == "m1"));
    }

    #[test]
    fn reverting_restores_the_mods_files() {
        let s = setup(&[("m1", "a.txt", "a"), ("m1", "b.txt", "b"), ("m1", "c.txt", "c")]);
        s.deploy();
        replace(&s.game_dir.join("a.txt"), "the user's a");
        fs::remove_file(s.game_dir.join("b.txt")).unwrap();
        fs::remove_file(s.staging.join("m1/c.txt")).unwrap();
        let changes = s.changes();
        let applied = apply(&changes, &vec![ChangeAction::Revert; changes.len()]);
        assert!(applied.warnings.is_empty(), "{:?}", applied.warnings);
        let r = s.deploy();
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert_eq!(s.read("a.txt").unwrap(), "a");
        assert_eq!(s.read("b.txt").unwrap(), "b");
        // The deployed copy went back into staging.
        assert_eq!(s.staged("m1", "c.txt").unwrap(), "c");
        assert_eq!(s.read("c.txt").unwrap(), "c");
        assert!(s.changes().is_empty());
    }

    #[test]
    fn keeping_applies_the_changes() {
        let s = setup(&[("m1", "a.txt", "a"), ("m1", "b.txt", "b"), ("m1", "c.txt", "c")]);
        s.deploy();
        replace(&s.game_dir.join("a.txt"), "the user's a");
        fs::remove_file(s.game_dir.join("b.txt")).unwrap();
        fs::remove_file(s.staging.join("m1/c.txt")).unwrap();
        let changes = s.changes();
        let applied = apply(&changes, &vec![ChangeAction::Keep; changes.len()]);
        assert!(applied.warnings.is_empty(), "{:?}", applied.warnings);
        assert_eq!(applied.staged_changed.iter().collect::<Vec<_>>(), vec!["m1"]);
        let r = s.deploy();
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        // The user's version is the mod's file now, and deployed as such.
        assert_eq!(s.staged("m1", "a.txt").unwrap(), "the user's a");
        assert_eq!(s.read("a.txt").unwrap(), "the user's a");
        // The deleted file is gone from the mod.
        assert!(s.staged("m1", "b.txt").is_none());
        assert!(s.read("b.txt").is_none());
        // And so is the one whose staged copy was deleted.
        assert!(s.read("c.txt").is_none());
        assert!(s.changes().is_empty());
        // Nothing to report next time either.
        assert_eq!(s.deploy().linked, 0);
    }

    #[test]
    fn newer_picks_the_newer_file() {
        let s = setup(&[("m1", "old.txt", "staged"), ("m1", "new.txt", "staged")]);
        s.deploy();
        replace(&s.game_dir.join("old.txt"), "deployed, older");
        set_mtime(&s.game_dir.join("old.txt"), 1_000_000_000);
        set_mtime(&s.staging.join("m1/old.txt"), 1_500_000_000);
        replace(&s.game_dir.join("new.txt"), "deployed, newer");
        set_mtime(&s.game_dir.join("new.txt"), 1_900_000_000);
        set_mtime(&s.staging.join("m1/new.txt"), 1_500_000_000);
        let changes = s.changes();
        assert!(changes.iter().all(|c| c.kind == ChangeKind::Modified && c.kind.default_action() == ChangeAction::Newer));
        apply(&changes, &vec![ChangeAction::Newer; changes.len()]);
        s.deploy();
        assert_eq!(s.read("old.txt").unwrap(), "staged");
        assert_eq!(s.read("new.txt").unwrap(), "deployed, newer");
        assert_eq!(s.staged("m1", "new.txt").unwrap(), "deployed, newer");
    }

    #[test]
    fn a_removed_mod_is_not_a_change() {
        let mut s = setup(&[("m1", "a.txt", "a")]);
        s.deploy();
        fs::remove_dir_all(s.staging.join("m1")).unwrap();
        assert!(s.changes().is_empty(), "mod folder deleted while the mod is still listed");
        s.mods.clear();
        assert!(s.changes().is_empty());
    }
}
