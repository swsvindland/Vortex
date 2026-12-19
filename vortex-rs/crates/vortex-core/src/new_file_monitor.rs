//! Files that appear in deployed mod folders (upstream `new-file-monitor`):
//! after each deployment and purge, the files in the folders mods were
//! deployed to that aren't the mods' own are noted (a "snapshot"); before
//! the next deployment, purge or mod removal, files that appeared since are
//! looked at. A file in a folder only one mod deploys to belongs to that
//! mod: for the games that ask for it (BattleTech, Stardew Valley, upstream's
//! `added-files` handlers) it is moved into the mod's staging folder, so it
//! is deployed with the mod (a mod's settings written by the game) and goes
//! when the mod is removed.
//!
//! The snapshot is `<data>/<game>/snapshots/snapshot.json`, as upstream.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::deploy::Manifest;
use crate::engine::{Engine, Level};
use crate::games::GameSupport;
use crate::state::ModEntry;

/// The games with a handler for added files.
const GAMES: &[&str] = &["battletech", "stardewvalley"];

/// One folder's files that aren't deployed ones, relative to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Root {
    pub base_path: PathBuf,
    pub entries: Vec<String>,
}

/// The folders mods deploy to and what was deployed there (upstream `ITree`).
#[derive(Debug, Default)]
pub struct Tree {
    /// The folder's name as written.
    name: String,
    /// The mods with files in or below this folder.
    owners: BTreeSet<String>,
    /// By lowercase name.
    dirs: BTreeMap<String, Tree>,
    /// Lowercase names of the deployed files directly in it.
    files: BTreeSet<String>,
}

fn key(part: &std::ffi::OsStr) -> String {
    part.to_string_lossy().to_lowercase()
}

impl Tree {
    /// The folder at `path`, made if missing.
    fn add_dir(&mut self, path: &Path) -> &mut Tree {
        path.components().fold(self, |node, c| {
            let name = c.as_os_str();
            node.dirs.entry(key(name)).or_insert_with(|| Tree { name: name.to_string_lossy().into_owned(), ..Default::default() })
        })
    }

    /// A deployed file of `owner` at `rel` below this folder.
    fn add_file(&mut self, rel: &Path, owner: &str) {
        self.owners.insert(owner.to_string());
        let mut node = self;
        let parts: Vec<_> = rel.components().collect();
        for (i, c) in parts.iter().enumerate() {
            let name = c.as_os_str();
            if i + 1 == parts.len() {
                node.files.insert(key(name));
            } else {
                node = node.dirs.entry(key(name)).or_insert_with(|| Tree { name: name.to_string_lossy().into_owned(), ..Default::default() });
                node.owners.insert(owner.to_string());
            }
        }
    }

    /// The folder at `path`; `None` when missing.
    fn get(&self, path: &Path) -> Option<&Tree> {
        path.components().try_fold(self, |node, c| node.dirs.get(&key(c.as_os_str())))
    }

    /// The deepest folder there is on the way to `path` (upstream `getTree`, not required).
    fn deepest(&self, path: &Path) -> &Tree {
        let mut node = self;
        for c in path.components() {
            match node.dirs.get(&key(c.as_os_str())) {
                Some(next) => node = next,
                None => break,
            }
        }
        node
    }

    /// The deployed files below this folder, as lowercase paths relative to it.
    fn files_below(&self, prefix: &Path, out: &mut BTreeSet<PathBuf>) {
        out.extend(self.files.iter().map(|f| prefix.join(f)));
        for (k, d) in &self.dirs {
            d.files_below(&prefix.join(k), out);
        }
    }
}

/// The tree of the folders mods deploy to (`roots`) and the deployed files
/// (upstream `consolidate`): each file is put under the deepest root it is in.
pub fn build_tree(roots: &[PathBuf], manifest: Option<&Manifest>) -> Tree {
    let mut tree = Tree::default();
    for r in roots {
        tree.add_dir(r);
    }
    if let Some(m) = manifest {
        for (target, file) in &m.files {
            let Some(root) = roots.iter().filter(|r| target.starts_with(r)).max_by_key(|r| r.components().count()) else { continue };
            let Ok(rel) = target.strip_prefix(root) else { continue };
            tree.add_dir(root).add_file(rel, &file.mod_id);
        }
    }
    tree
}

/// The folders to look at (upstream `figureOutBasePaths`): those that have
/// deployed files or no subfolders.
pub fn base_paths(tree: &Tree) -> Vec<PathBuf> {
    fn walk(node: &Tree, path: PathBuf, out: &mut Vec<PathBuf>) {
        if !node.files.is_empty() || node.dirs.is_empty() {
            out.push(path);
            return;
        }
        for d in node.dirs.values() {
            walk(d, path.join(&d.name), out);
        }
    }
    let mut out = Vec::new();
    for d in tree.dirs.values() {
        walk(d, PathBuf::from(&d.name), &mut out);
    }
    out
}

/// The files below `base` that weren't deployed there, relative to it, sorted (upstream `snapshot`).
pub fn snapshot(base: &Path, tree: &Tree) -> Vec<String> {
    let mut deployed = BTreeSet::new();
    if let Some(node) = tree.get(base) {
        node.files_below(Path::new(""), &mut deployed);
    }
    let mut out: Vec<String> = walkdir::WalkDir::new(base)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file() || e.file_type().is_symlink())
        .filter_map(|e| e.path().strip_prefix(base).ok().map(Path::to_path_buf))
        .filter(|rel| !deployed.contains(&PathBuf::from(rel.to_string_lossy().to_lowercase())))
        .map(|rel| rel.to_string_lossy().into_owned())
        .collect();
    out.sort_by_key(|a| a.to_lowercase());
    out
}

/// What was added and removed between two sorted lists (upstream
/// `compareEntries`, without its slip that lost the files added at the end).
pub fn compare(before: &[String], after: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    let (mut b, mut a) = (0, 0);
    while b < before.len() && a < after.len() {
        match before[b].to_lowercase().cmp(&after[a].to_lowercase()) {
            std::cmp::Ordering::Equal => {
                b += 1;
                a += 1;
            }
            std::cmp::Ordering::Less => {
                removed.push(before[b].clone());
                b += 1;
            }
            std::cmp::Ordering::Greater => {
                added.push(after[a].clone());
                a += 1;
            }
        }
    }
    removed.extend(before[b..].iter().cloned());
    added.extend(after[a..].iter().cloned());
    (added, removed)
}

/// The snapshot of the folders in `tree`.
pub fn take_snapshot(tree: &Tree) -> Vec<Root> {
    base_paths(tree).into_iter().map(|base| Root { entries: snapshot(&base, tree), base_path: base }).collect()
}

/// The files added since `old` (with the mods that could own each:
/// those deploying to the deepest folder of the tree it is in), and the new
/// snapshot (upstream `checkForFileChanges`).
pub fn added_files(tree: &Tree, old: &[Root]) -> (Vec<(PathBuf, Vec<String>)>, Vec<Root>) {
    let mut added = Vec::new();
    let mut roots = Vec::new();
    for base in base_paths(tree) {
        let entries = snapshot(&base, tree);
        if let Some(before) = old.iter().find(|r| r.base_path == base) {
            let base_tree = tree.deepest(&base);
            for file in compare(&before.entries, &entries).0 {
                let rel = Path::new(&file);
                let owners = base_tree.deepest(rel.parent().unwrap_or(Path::new(""))).owners.iter().cloned().collect();
                added.push((base.join(rel), owners));
            }
        }
        roots.push(Root { base_path: base, entries });
    }
    (added, roots)
}

/// May an added file be moved into `m`? (Stardew Valley's `isModCandidateValid`.)
fn candidate_valid(game_id: &str, m: &ModEntry, file: &Path) -> bool {
    if game_id != crate::games::stardewvalley::GAME_ID {
        return true;
    }
    if m.mod_type == "sdvrootfolder" {
        return false;
    }
    if m.mod_type != "SMAPI" {
        return true;
    }
    let parts: Vec<String> = file.components().map(|c| key(c.as_os_str())).collect();
    // SMAPI doesn't own files in the game's Content folder.
    if parts.iter().any(|p| p == "content") {
        return false;
    }
    let folder = parts.iter().position(|p| p == "mods").and_then(|i| parts.get(i + 1));
    let mut bundled: Vec<String> = m
        .attributes
        .get("smapiBundledMods")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_lowercase)).collect())
        .unwrap_or_default();
    if bundled.is_empty() {
        bundled = crate::games::stardewvalley::BUNDLED_MODS.iter().map(|m| m.to_lowercase()).collect();
    }
    folder.is_some_and(|f| bundled.contains(f))
}

/// Move the added files with one owner into its staging folder (upstream's
/// `added-files` handlers): copied there, then deleted, so the next
/// deployment links them back. Returns the files moved.
pub fn reimport(
    game: &dyn GameSupport,
    game_dir: &Path,
    staging: &Path,
    mods: &BTreeMap<String, ModEntry>,
    added: &[(PathBuf, Vec<String>)],
) -> Vec<Result<PathBuf>> {
    let mut out = Vec::new();
    for (file, owners) in added {
        let [owner] = owners.as_slice() else { continue };
        let Some(m) = mods.get(owner) else { continue };
        if !candidate_valid(game.id(), m, file) {
            continue;
        }
        let root = crate::games::mod_type_target(game, &m.mod_type, game_dir);
        let Ok(rel) = file.strip_prefix(&root) else { continue };
        let target = staging.join(&m.id).join(rel);
        let moved = (|| -> Result<PathBuf> {
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            }
            std::fs::copy(file, &target).with_context(|| format!("copying {} to {}", file.display(), target.display()))?;
            std::fs::remove_file(file).with_context(|| format!("removing {}", file.display()))?;
            Ok(target.clone())
        })();
        out.push(moved);
    }
    out
}

fn read_snapshot(path: &Path) -> Option<Vec<Root>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| tracing::warn!("Failed to check for added files: {e}")).ok(),
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!("Failed to check for added files: {e}");
            }
            None
        }
    }
}

fn save_snapshot(path: &Path, roots: &[Root]) -> Result<()> {
    crate::fsops::write_json_atomic(path, &roots)
}

impl Engine {
    fn snapshot_path(&self, game_id: &str) -> PathBuf {
        self.paths.game_root(game_id).join("snapshots").join("snapshot.json")
    }

    /// The folders mods of the game deploy to, and the game's folder.
    fn monitored(&self) -> Option<(Arc<dyn GameSupport>, PathBuf)> {
        let game = self.game().filter(|g| GAMES.contains(&g.id()))?;
        let dir = self.game_dir()?;
        Some((game, dir))
    }

    /// Before a deployment, purge or removal: move files added to a mod's
    /// folder into the mod (upstream `will-deploy`, `will-purge`, `will-remove-mods`).
    pub(crate) async fn check_added_files(self: &Arc<Self>) {
        let Some((game, game_dir)) = self.monitored() else { return };
        let (path, manifest_path, staging) =
            (self.snapshot_path(game.id()), self.paths.deployment_manifest(game.id()), self.paths.staging(game.id()));
        let (mods, handled) = {
            let s = self.snapshot();
            // Stardew Valley's handler needs SMAPI.
            let handled = game.id() != crate::games::stardewvalley::GAME_ID || s.tools.iter().any(|t| t.id == "smapi" && t.found());
            (s.game_state.mods.clone(), handled)
        };
        let result = tokio::task::spawn_blocking(move || -> Result<Vec<Result<PathBuf>>> {
            let Some(old) = read_snapshot(&path) else { return Ok(Vec::new()) };
            let manifest = crate::deploy::read_manifest(&manifest_path)?;
            let roots = crate::games::deployment_roots(game.as_ref(), &game_dir);
            let tree = build_tree(&roots, manifest.as_ref());
            let (added, new) = added_files(&tree, &old);
            let moved = if added.is_empty() || !handled { Vec::new() } else { reimport(game.as_ref(), &game_dir, &staging, &mods, &added) };
            save_snapshot(&path, &new)?;
            Ok(moved)
        })
        .await;
        match result {
            Ok(Ok(moved)) => {
                for m in moved {
                    match m {
                        Ok(target) => tracing::info!("re-imported added file into {}", target.display()),
                        Err(e) => self.notify(Level::Error, format!("Failed to re-import mod file: {e:#}")),
                    }
                }
            }
            Ok(Err(e)) => tracing::warn!("Failed to check for added files: {e:#}"),
            Err(e) => tracing::warn!("Failed to check for added files: {e}"),
        }
    }

    /// After a deployment or purge: note the files there are now (upstream
    /// `did-deploy`, `did-purge`; after a purge the snapshot is empty).
    pub(crate) async fn save_file_snapshot(self: &Arc<Self>, purged: bool) {
        let Some((game, game_dir)) = self.monitored() else { return };
        let (path, manifest_path) = (self.snapshot_path(game.id()), self.paths.deployment_manifest(game.id()));
        let to = path.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<()> {
            let roots = if purged {
                Vec::new()
            } else {
                let manifest = crate::deploy::read_manifest(&manifest_path)?;
                take_snapshot(&build_tree(&crate::games::deployment_roots(game.as_ref(), &game_dir), manifest.as_ref()))
            };
            save_snapshot(&to, &roots)
        })
        .await;
        if !matches!(result, Ok(Ok(()))) {
            tracing::warn!("failed to create/update snapshot");
            // Not an outdated one: it would report the mods' files.
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::ManifestFile;

    fn file(mod_id: &str) -> ManifestFile {
        ManifestFile { mod_id: mod_id.into(), source: PathBuf::new(), size: 0, mtime: None, file_id: None }
    }

    fn write(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "x").unwrap();
    }

    #[test]
    fn lists_compare_without_case() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let (added, removed) = compare(&s(&["a", "B", "c"]), &s(&["b", "C", "d", "e"]));
        assert_eq!(added, ["d", "e"], "files added at the end count too");
        assert_eq!(removed, ["a"]);
    }

    #[test]
    fn new_files_go_into_their_mod() {
        let dir = tempfile::tempdir().unwrap();
        let mods_root = dir.path().join("game").join("Mods");
        // Two mods deployed into their own folders, one shared folder.
        write(&mods_root.join("Alpha/manifest.json"));
        write(&mods_root.join("Alpha/assets/a.png"));
        write(&mods_root.join("Beta/manifest.json"));
        write(&mods_root.join("Shared/alpha.txt"));
        write(&mods_root.join("Shared/beta.txt"));
        write(&mods_root.join("Alpha/old-config.json"));
        let mut manifest = Manifest::default();
        for (p, m) in [
            ("Alpha/manifest.json", "alpha"),
            ("Alpha/assets/a.png", "alpha"),
            ("Beta/manifest.json", "beta"),
            ("Shared/alpha.txt", "alpha"),
            ("Shared/beta.txt", "beta"),
        ] {
            manifest.files.insert(mods_root.join(p), file(m));
        }
        let roots = vec![dir.path().join("game"), mods_root.clone()];
        let tree = build_tree(&roots, Some(&manifest));
        let mut bases = base_paths(&tree);
        bases.sort();
        assert_eq!(bases, [mods_root.join("Alpha"), mods_root.join("Beta"), mods_root.join("Shared")]);
        let old = take_snapshot(&tree);
        let alpha = old.iter().find(|r| r.base_path == mods_root.join("Alpha")).unwrap();
        assert_eq!(alpha.entries, ["old-config.json"], "the deployed files aren't in it");
        // The game writes new files.
        write(&mods_root.join("Alpha/config.json"));
        write(&mods_root.join("Beta/sub/new.txt"));
        write(&mods_root.join("Shared/unknown.txt"));
        let (added, new) = added_files(&tree, &old);
        let got: BTreeMap<PathBuf, Vec<String>> = added.iter().cloned().collect();
        assert_eq!(got[&mods_root.join("Alpha").join("config.json")], ["alpha"]);
        assert_eq!(got[&mods_root.join("Beta").join("sub").join("new.txt")], ["beta"]);
        assert_eq!(got[&mods_root.join("Shared").join("unknown.txt")], ["alpha", "beta"]);
        assert_eq!(got.len(), 3);
        assert!(added_files(&tree, &new).0.is_empty(), "reported once");
        // Stardew Valley (mods in `<game>\Mods`): a file with one owner goes into that mod.
        let game = crate::games::by_id("stardewvalley").unwrap();
        let game_dir = dir.path().join("game");
        assert_eq!(crate::games::mod_type_target(game.as_ref(), "", &game_dir), mods_root);
        let staging = dir.path().join("staging");
        let mut mods = BTreeMap::new();
        mods.insert("alpha".to_string(), ModEntry::new_for_test("alpha"));
        mods.insert("beta".to_string(), ModEntry::new_for_test("beta"));
        let moved: Vec<PathBuf> = reimport(game.as_ref(), &game_dir, &staging, &mods, &added).into_iter().map(|r| r.unwrap()).collect();
        assert_eq!(moved.len(), 2);
        assert!(staging.join("alpha/Alpha/config.json").is_file());
        assert!(staging.join("beta/Beta/sub/new.txt").is_file());
        assert!(!mods_root.join("Alpha/config.json").exists(), "moved");
        assert!(mods_root.join("Shared/unknown.txt").exists(), "two mods could own it: left alone");
    }

    #[test]
    fn smapi_only_owns_its_bundled_mods_files() {
        let mut smapi = ModEntry::new_for_test("smapi");
        smapi.mod_type = "SMAPI".into();
        let game = Path::new("C:/SDV");
        assert!(candidate_valid("stardewvalley", &smapi, &game.join("Mods").join("ConsoleCommands").join("config.json")));
        assert!(!candidate_valid("stardewvalley", &smapi, &game.join("Mods").join("Other").join("config.json")));
        assert!(!candidate_valid("stardewvalley", &smapi, &game.join("Content").join("Mods").join("ConsoleCommands").join("x")));
        smapi.attributes.insert("smapiBundledMods".into(), serde_json::json!(["fancy"]));
        assert!(candidate_valid("stardewvalley", &smapi, &game.join("Mods").join("Fancy").join("config.json")));
        assert!(!candidate_valid("stardewvalley", &smapi, &game.join("Mods").join("ConsoleCommands").join("config.json")));
        let mut root = ModEntry::new_for_test("root");
        root.mod_type = "sdvrootfolder".into();
        assert!(!candidate_valid("stardewvalley", &root, &game.join("x")));
        assert!(candidate_valid("stardewvalley", &ModEntry::new_for_test("m"), &game.join("Mods").join("M").join("x")));
    }
}
