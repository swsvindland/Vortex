//! Upper and lower case on Linux. Windows games, their mods and the paths in
//! installers were made for a file system that ignores case, so `textures/A.dds`
//! and `Textures/a.dds` are one file to them. On a file system that doesn't,
//! names are looked up without regard to case, and new files take the spelling
//! that is there already.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// `rel` (with `/` or `\`) below `root`, spelled as it is on disk. Parts that
/// don't exist stay as given.
pub fn on_disk(root: &Path, rel: &str) -> PathBuf {
    let mut at = root.to_path_buf();
    for part in rel.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".") {
        let exact = at.join(part);
        if cfg!(any(windows, target_os = "macos")) || part == ".." || exact.symlink_metadata().is_ok() {
            at = exact;
            continue;
        }
        let listing = list(&at);
        at = match listing.get(&part.to_lowercase()) {
            Some(name) => at.join(name),
            None => exact,
        };
    }
    at
}

/// The names in `dir` by their lower case. Of two that only differ in case,
/// the first in byte order counts, whatever order the folder lists them in.
fn list(dir: &Path) -> HashMap<String, OsString> {
    let mut names: HashMap<String, OsString> = HashMap::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let lower = name.to_string_lossy().to_lowercase();
        if names.get(&lower).is_none_or(|known| name < *known) {
            names.insert(lower, name);
        }
    }
    names
}

/// One spelling for every path: the one on disk, else the first one asked for.
#[derive(Default)]
pub struct Spelling {
    /// Folders as asked for → as spelled.
    dirs: HashMap<PathBuf, PathBuf>,
    /// The names in a folder, with those asked for since.
    names: HashMap<PathBuf, HashMap<String, OsString>>,
}

impl Spelling {
    pub fn of(&mut self, path: &Path) -> PathBuf {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return path.to_path_buf() };
        let parent = self.dir(parent);
        let name = self.name_in(&parent, name);
        parent.join(name)
    }

    fn dir(&mut self, dir: &Path) -> PathBuf {
        if let Some(known) = self.dirs.get(dir) {
            return known.clone();
        }
        let spelled = self.of(dir);
        self.dirs.insert(dir.to_path_buf(), spelled.clone());
        spelled
    }

    fn name_in(&mut self, dir: &Path, name: &OsStr) -> OsString {
        let names = match self.names.get_mut(dir) {
            Some(names) => names,
            None => self.names.entry(dir.to_path_buf()).or_insert_with(|| list(dir)),
        };
        names.entry(name.to_string_lossy().to_lowercase()).or_insert_with(|| name.to_os_string()).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn names_on_disk_win_then_the_first_one_asked_for() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("Data/Textures")).unwrap();
        fs::write(root.join("Data/Skyrim.esm"), "").unwrap();
        let mut s = Spelling::default();
        assert_eq!(s.of(&root.join("data").join("SKYRIM.ESM")), root.join("Data").join("Skyrim.esm"));
        assert_eq!(s.of(&root.join("DATA").join("textures").join("a.dds")), root.join("Data").join("Textures").join("a.dds"));
        // A new folder and file: the first spelling stays.
        let new = root.join("Data").join("Meshes").join("B.nif");
        assert_eq!(s.of(&new), new);
        assert_eq!(s.of(&root.join("data").join("meshes").join("b.NIF")), new);
        // Letters outside ASCII fold too.
        assert_eq!(s.of(&root.join("Data").join("Öl.txt")), s.of(&root.join("Data").join("öl.txt")));
    }

    #[test]
    fn lookups_find_files_in_any_case() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("Bin/x64")).unwrap();
        fs::write(tmp.path().join("Bin/x64/Game.exe"), "exe").unwrap();
        let found = on_disk(tmp.path(), "bin\\X64/game.EXE");
        assert_eq!(fs::read_to_string(&found).unwrap(), "exe");
        // What isn't there keeps the name it was asked by.
        assert_eq!(on_disk(tmp.path(), "mods/New.txt"), tmp.path().join("mods").join("New.txt"));
        assert_eq!(on_disk(tmp.path(), ""), tmp.path());
    }
}
