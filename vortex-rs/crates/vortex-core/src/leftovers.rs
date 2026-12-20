//! What an install that was cut off leaves behind: folders it unpacked into,
//! collections that were looked at but never installed, partial downloads
//! and half-written state files. (Upstream removes the folders of mods it was
//! installing when it was closed, `cleanupIncompleteInstalls`.)
//!
//! Only what Vortex RS names itself is deleted. A folder in the staging
//! folder that isn't in the mod list and has files in it stays: it may be a
//! mod whose entry was lost.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::engine::Engine;
use crate::fsops::{LEFTOVER, is_stale_temp};
use crate::state::{DownloadIndex, GameState};

/// How the partial file of a download starts (`download.rs`, `download_queue.rs`).
const PARTIAL_DOWNLOAD: &str = "__vortex_tmp_";

#[derive(Debug, Default, PartialEq, Eq)]
struct Leftovers {
    folders: Vec<PathBuf>,
    files: Vec<PathBuf>,
}

/// Ours, and from an unfinished install: `collection-<slug>-rev<n>`,
/// `<folder>.extract`, `<folder>.installing` and what was set aside.
fn is_temporary(name: &str) -> bool {
    let collection = || {
        let (slug, revision) = name.strip_prefix("collection-")?.rsplit_once("-rev")?;
        Some(!slug.is_empty() && !revision.is_empty() && revision.bytes().all(|b| b.is_ascii_digit()))
    };
    [".extract", ".installing", LEFTOVER].iter().any(|end| name.ends_with(end)) || collection().unwrap_or(false)
}

fn entries(dir: &Path) -> Vec<(String, PathBuf, bool)> {
    let Ok(rd) = fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            // (Not followed: a link to a folder is nothing of ours.)
            let kind = e.file_type().ok()?;
            (kind.is_dir() || kind.is_file()).then(|| (e.file_name().to_string_lossy().to_string(), e.path(), kind.is_dir()))
        })
        .collect()
}

/// What can go while no install or download of the game runs.
/// `downloads` is `None` when the list of downloads can't be read.
fn find(staging: &Path, download_dir: &Path, state_dirs: &[PathBuf], state: &GameState, downloads: Option<&DownloadIndex>) -> Leftovers {
    let collections: BTreeSet<&str> = state.collections.values().map(|c| c.folder.as_str()).collect();
    let mut found = Leftovers::default();
    for (name, path, is_dir) in entries(staging) {
        if !is_dir || state.mods.contains_key(&name) || collections.contains(name.as_str()) {
            continue;
        }
        // Empty: reserved for a mod that was then not installed.
        if is_temporary(&name) || fs::read_dir(&path).is_ok_and(|mut d| d.next().is_none()) {
            found.folders.push(path);
        } else {
            tracing::info!("{} is in the mod staging folder, but not in the mod list", path.display());
        }
    }
    if let Some(downloads) = downloads {
        let waiting: BTreeSet<&Path> = downloads.queue.values().map(|q| q.part.as_path()).collect();
        for (name, path, is_dir) in entries(download_dir) {
            if !is_dir && name.starts_with(PARTIAL_DOWNLOAD) && !waiting.contains(Path::new(&name)) {
                found.files.push(path);
            }
        }
    }
    for dir in state_dirs {
        found.files.extend(entries(dir).into_iter().filter(|(name, _, is_dir)| !is_dir && is_stale_temp(name)).map(|(_, path, _)| path));
    }
    found.folders.sort();
    found.files.sort();
    found
}

impl Engine {
    /// Delete what cut-off installs of the active game left. Called when a
    /// game was just activated, before anything is downloaded or installed
    /// for it.
    pub(crate) fn remove_leftovers(self: &Arc<Self>, game: &str) {
        // The list on screen isn't what the file holds then.
        if self.game_state_broken(game) {
            return;
        }
        let index = self.paths.downloads_index(game);
        let index_readable = !index.exists() || matches!(crate::fsops::read_json::<DownloadIndex>(&index), Ok(Some(_)));
        let found = {
            let s = self.snapshot();
            find(
                &self.paths.staging(game),
                &self.paths.downloads(game),
                &[self.paths.root.clone(), self.paths.game_root(game)],
                &s.game_state,
                index_readable.then_some(&s.downloads),
            )
        };
        if found == Leftovers::default() {
            return;
        }
        for f in &found.files {
            match fs::remove_file(f) {
                Ok(()) => tracing::info!("removed the leftover {}", f.display()),
                Err(e) => tracing::warn!("removing {}: {e}", f.display()),
            }
        }
        // Renamed now and deleted in the background: an install that starts
        // meanwhile may need the name.
        let folders: Vec<PathBuf> = found.folders.iter().filter_map(|d| crate::fsops::set_aside(d)).collect();
        self.spawn(async move {
            let delete = move || {
                for d in folders {
                    tracing::info!("removing the leftover {}", d.display());
                    crate::fsops::discard_tree(&d);
                }
            };
            Ok(tokio::task::spawn_blocking(delete).await?)
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::state::{AppPaths, ModEntry, Settings};

    const GAME: &str = "cyberpunk2077";

    fn write(path: PathBuf) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }

    #[test]
    fn names_of_temporary_folders() {
        for name in ["Mod-12-1-0.extract", "Mod.installing", "Mod.4f.installing", "collection-abc12-rev3", "x.leftover"] {
            assert!(is_temporary(name), "{name}");
        }
        for name in ["Mod", "collection-abc12", "collection-of-swords-rev", "collection-x-rev2b", "Mod.extracted", "my collection-a-rev1"] {
            assert!(!is_temporary(name), "{name}");
        }
    }

    #[test]
    fn starting_removes_what_a_cut_off_install_left() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths { root: tmp.path().join("data") };
        write(tmp.path().join("game/bin/x64/Cyberpunk2077.exe"));
        let mut settings = Settings { active_game: Some(GAME.into()), reuse_vortex_downloads: false, ..Default::default() };
        settings.game_paths.insert(GAME.into(), tmp.path().join("game"));
        fs::create_dir_all(&paths.root).unwrap();
        settings.save(&paths).unwrap();
        let mut state = GameState::default();
        state.ensure_profiles();
        // A mod may have any name.
        for id in ["Known", "Known.extract"] {
            state.mods.insert(id.into(), ModEntry::new_for_test(id));
        }
        state.save(&paths, GAME).unwrap();

        let staging = paths.staging(GAME);
        for keep in ["Known/a.archive", "Known.extract/a.archive", "Unknown/a.archive"] {
            write(staging.join(keep));
        }
        for gone in ["Mod.extract/sub/a.archive", "Mod.installing/a.archive", "collection-abc-rev2/collection.json"] {
            write(staging.join(gone));
        }
        fs::create_dir_all(staging.join("Reserved")).unwrap();
        let downloads = paths.downloads(GAME);
        write(downloads.join("mod.zip"));
        write(downloads.join("__vortex_tmp_1"));
        write(paths.game_root(GAME).join("state.json.0-7.tmp"));
        write(paths.root.join("settings.json.0-8.tmp"));

        let engine = Engine::with_paths(paths.clone()).unwrap();
        let names = |dir: &Path| {
            let mut names: Vec<String> = entries(dir).into_iter().map(|(n, ..)| n).filter(|n| !n.starts_with("__vortex_staging")).collect();
            names.sort();
            names
        };
        let start = Instant::now();
        while names(&staging).len() > 3 && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(names(&staging), ["Known", "Known.extract", "Unknown"]);
        assert!(downloads.join("mod.zip").is_file() && !downloads.join("__vortex_tmp_1").exists());
        assert!(!paths.game_root(GAME).join("state.json.0-7.tmp").exists());
        assert!(!paths.root.join("settings.json.0-8.tmp").exists());
        assert!(paths.game_state(GAME).is_file() && engine.snapshot().game_state.mods.len() == 2);
    }

    /// With an unreadable mod list every mod would look unknown.
    #[test]
    fn nothing_is_removed_while_the_mod_list_is_unreadable() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = AppPaths { root: tmp.path().join("data") };
        fs::create_dir_all(&paths.root).unwrap();
        Settings { active_game: Some(GAME.into()), reuse_vortex_downloads: false, ..Default::default() }.save(&paths).unwrap();
        fs::create_dir_all(paths.game_root(GAME)).unwrap();
        fs::write(paths.game_state(GAME), b"{ \"mods\": {").unwrap();
        let file = paths.staging(GAME).join("Mod.extract/a.archive");
        write(file.clone());
        let engine = Engine::with_paths(paths).unwrap();
        assert!(engine.game_state_broken(GAME));
        std::thread::sleep(Duration::from_millis(200));
        assert!(file.is_file());
    }
}
