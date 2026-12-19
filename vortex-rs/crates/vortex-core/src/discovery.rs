//! "Scan for missing games": the search discovery that walks folders for
//! the games no store reported and for the tools installed outside a game
//! folder (port of `gamemode_management/util/discovery.ts`
//! `searchDiscovery`, `GameModeManager.startSearchDiscovery`,
//! `util/getDriveList.ts` and the `game-search-paths` dialog's flow).
//!
//! A file whose name ends with one of a game's or tool's required files is
//! a candidate; the folder before that relative path is the game's or
//! tool's folder when every required file is there.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use crate::engine::{Engine, Level};
use crate::games::GameSupport;
use crate::notifications::Note;
use crate::tools::{GameTools, ToolEntry};

/// The scan in progress (upstream `session.discovery`).
#[derive(Debug, Clone)]
pub struct DiscoveryProgress {
    /// Folders searched so far.
    pub searched: Arc<AtomicUsize>,
    /// The search path being walked.
    pub current: String,
    pub cancel: Arc<AtomicBool>,
}

/// What a candidate file may belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Game(String),
    /// A game's tool: (game id, tool id).
    Tool(String, String),
}

/// One required file to look for: its relative path, lowercased with `/`.
#[derive(Debug, Clone)]
struct Wanted {
    file: String,
    target: Target,
}

/// What a scan found.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Found {
    pub games: BTreeMap<String, PathBuf>,
    /// (game id, tool id) → executable.
    pub tools: BTreeMap<(String, String), PathBuf>,
    pub searched: usize,
}

fn norm(rel: &str) -> String {
    rel.replace('\\', "/").to_lowercase()
}

/// The files to look for: every required file of the games not found yet,
/// and of the tools installed outside a game folder that aren't set yet
/// (upstream `toolFilesForGame`).
fn wanted(games: &[Arc<dyn GameSupport>], located: &dyn Fn(&str) -> bool, tools: &BTreeMap<String, GameTools>) -> Vec<Wanted> {
    let mut out = Vec::new();
    for g in games {
        if !located(g.id()) {
            out.extend(g.required_files().iter().map(|f| Wanted { file: norm(f), target: Target::Game(g.id().to_string()) }));
        }
        let entries = tools.get(g.id());
        for t in g.tools().iter().filter(|t| !t.relative) {
            if entries.and_then(|e| e.get(t.id)).is_some_and(|e| e.path.is_some() || e.manual) {
                continue;
            }
            out.extend(t.required_files.iter().map(|f| Wanted { file: norm(f), target: Target::Tool(g.id().to_string(), t.id.to_string()) }));
        }
    }
    out
}

/// A search path as a folder to walk: `C:` becomes `C:\` (upstream: Windows
/// keeps a working folder per drive).
pub fn search_root(path: &str) -> PathBuf {
    if path.ends_with(':') { PathBuf::from(format!("{path}\\")) } else { PathBuf::from(path) }
}

/// The default search paths: the fixed drives (upstream `getDriveList`,
/// falling back to `C:`).
pub fn default_search_paths() -> Vec<String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
        const DRIVE_FIXED: u32 = 3;
        // SAFETY: no arguments; a bit mask of drive letters.
        let mask = unsafe { GetLogicalDrives() };
        let drives: Vec<String> = (0..26u8)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| format!("{}:", (b'A' + i) as char))
            .filter(|d| {
                let wide: Vec<u16> = format!("{d}\\").encode_utf16().chain(std::iter::once(0)).collect();
                // SAFETY: a NUL-terminated root path.
                unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_FIXED }
            })
            .collect();
        if drives.is_empty() { vec!["C:".to_string()] } else { drives }
    }
    #[cfg(not(windows))]
    {
        vec!["/".to_string()]
    }
}

/// Hidden folders are skipped, as upstream's walk does (`skipHidden`).
fn hidden(entry: &walkdir::DirEntry) -> bool {
    if entry.depth() == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN: u32 = 0x2;
        const SYSTEM: u32 = 0x4;
        if entry.metadata().is_ok_and(|m| m.file_attributes() & (HIDDEN | SYSTEM) != 0) {
            return true;
        }
    }
    let name = entry.file_name().to_string_lossy();
    // The Windows folder never holds games, and walking it is slow.
    name.starts_with('.') || (entry.depth() == 1 && name.eq_ignore_ascii_case("Windows"))
}

/// Walk `roots` for the wanted files. `verify(target, dir)` says whether the
/// folder really is that game or tool and gives the path to record.
fn search(
    roots: &[PathBuf],
    wanted: &[Wanted],
    verify: &dyn Fn(&Target, &Path) -> Option<PathBuf>,
    searched: &AtomicUsize,
    cancel: &AtomicBool,
    on_root: &dyn Fn(&Path),
) -> Found {
    let mut found = Found::default();
    // Looked up by file name first, the last part of each required path.
    let mut by_name: BTreeMap<String, Vec<&Wanted>> = BTreeMap::new();
    for w in wanted {
        by_name.entry(w.file.rsplit('/').next().unwrap_or(&w.file).to_string()).or_default().push(w);
    }
    for root in roots {
        on_root(root);
        let walk = walkdir::WalkDir::new(root).follow_links(false).into_iter().filter_entry(|e| !hidden(e));
        for entry in walk.filter_map(Result::ok) {
            if cancel.load(Ordering::Relaxed) {
                return found;
            }
            if entry.file_type().is_dir() {
                searched.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let Some(candidates) = by_name.get(&name) else { continue };
            let full = norm(&entry.path().to_string_lossy());
            for w in candidates {
                let done = match &w.target {
                    Target::Game(g) => found.games.contains_key(g),
                    Target::Tool(g, t) => found.tools.contains_key(&(g.clone(), t.clone())),
                };
                if done || !full.ends_with(&w.file) {
                    continue;
                }
                let before = &full[..full.len() - w.file.len()];
                if !(before.is_empty() || before.ends_with('/')) {
                    continue;
                }
                // The folder the required path starts from, as it is on disk.
                let Some(dir) = entry.path().ancestors().nth(w.file.split('/').count()) else { continue };
                if let Some(path) = verify(&w.target, dir) {
                    match &w.target {
                        Target::Game(g) => found.games.insert(g.clone(), path),
                        Target::Tool(g, t) => found.tools.insert((g.clone(), t.clone()), path),
                    };
                }
            }
        }
    }
    found.searched = searched.load(Ordering::Relaxed);
    found
}

/// Whether `dir` is the game or tool, and the path to record for it.
fn verify_in(games: &[Arc<dyn GameSupport>], target: &Target, dir: &Path) -> Option<PathBuf> {
    let under = |rel: &str| rel.split('/').fold(dir.to_path_buf(), |p, part| p.join(part));
    match target {
        Target::Game(id) => {
            let g = games.iter().find(|g| g.id() == id)?;
            crate::gamestore::has_required_files(dir, g.required_files()).then(|| dir.to_path_buf())
        }
        Target::Tool(game, tool) => {
            let def = games.iter().find(|g| g.id() == game)?.tools().iter().find(|t| t.id == tool)?;
            if !def.required_files.iter().all(|f| under(f).exists()) {
                return None;
            }
            def.executables.iter().map(|e| under(e)).find(|p| p.is_file())
        }
    }
}

impl Engine {
    /// "Scan": remember the search paths and walk them for missing games and
    /// tools, off the UI thread (upstream `startSearchDiscovery`).
    pub fn start_game_search(self: &Arc<Self>, paths: Vec<String>) {
        if self.snapshot().discovery.is_some() {
            return;
        }
        let paths: Vec<String> = paths.into_iter().map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        let _ = self.update_settings(|s| s.interface.search_paths = paths.clone());
        let progress = DiscoveryProgress { searched: Arc::default(), current: String::new(), cancel: Arc::default() };
        self.mutate(|s| s.discovery = Some(progress.clone()));
        let this = self.clone();
        self.spawn(async move {
            let games = crate::games::all();
            // Stores first, so a game a store knows is not searched for.
            crate::gamestore::xbox::reload();
            let located: Vec<String> = games.iter().filter(|g| this.locate_game(g.id()).dir.is_some()).map(|g| g.id().to_string()).collect();
            let tools = this.snapshot().settings.tools.clone();
            let wanted = wanted(&games, &|id| located.iter().any(|l| l == id), &tools);
            let mut roots = Vec::new();
            for p in &paths {
                let root = search_root(p);
                if root.is_dir() {
                    roots.push(root);
                } else {
                    this.send_note(Note::new(Level::Error, p.clone()).title("A search path doesn't exist or is not connected"));
                }
            }
            let (searched, cancel) = (progress.searched.clone(), progress.cancel.clone());
            let engine = this.clone();
            let found = tokio::task::spawn_blocking(move || {
                let on_root = |root: &Path| {
                    let current = root.display().to_string();
                    engine.mutate(|s| {
                        if let Some(d) = s.discovery.as_mut() {
                            d.current = current;
                        }
                    });
                };
                search(&roots, &wanted, &|t, d| verify_in(&games, t, d), &searched, &cancel, &on_root)
            })
            .await;
            this.mutate(|s| s.discovery = None);
            let found = found?;
            if progress.cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            this.apply_search_results(&found, located.len());
            Ok(())
        });
    }

    /// Stop the scan (upstream "Cancel scan").
    pub fn cancel_game_search(&self) {
        if let Some(d) = self.snapshot().discovery.as_ref() {
            d.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn apply_search_results(self: &Arc<Self>, found: &Found, known_before: usize) {
        let mut new = 0;
        for (id, dir) in &found.games {
            match self.set_game_dir_for(id, dir.clone()) {
                Ok(()) => new += 1,
                Err(e) => tracing::warn!("found {id} at {}: {e:#}", dir.display()),
            }
        }
        if !found.tools.is_empty() {
            let _ = self.update_settings(|s| {
                for ((game, tool), exe) in &found.tools {
                    let entry = s.tools.entry(game.clone()).or_default().entry(tool.clone()).or_insert_with(ToolEntry::default);
                    if entry.path.is_none() && !entry.manual {
                        entry.path = Some(exe.clone());
                    }
                }
            });
            self.refresh_tools();
            self.refresh_tool_icons();
        }
        let total = known_before + new;
        self.send_note(
            Note::new(Level::Success, format!("{} directories were searched, {total} games found ({new} new)", found.searched))
                .title("Search finished")
                .display(Duration::from_secs(10)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::skyrimse::SkyrimSE;

    fn touch(root: &Path, rel: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn finds_games_and_tools_outside_stores() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        touch(root, "Games/Skyrim Special Edition/SkyrimSE.exe");
        touch(root, "Modding/SSEEdit 4.1/SSEEdit.exe");
        touch(root, "Modding/Wrye Bash/Wrye Bash.exe");
        touch(root, "Other/SkyrimSE.exe.bak");
        let games: Vec<Arc<dyn GameSupport>> = vec![Arc::new(SkyrimSE)];
        let w = wanted(&games, &|_| false, &BTreeMap::new());
        assert!(w.iter().any(|w| w.target == Target::Game("skyrimse".into())));
        assert!(!w.iter().any(|w| matches!(&w.target, Target::Tool(_, t) if t == "skse64")), "relative tools are found in the game folder");
        let (searched, cancel) = (AtomicUsize::new(0), AtomicBool::new(false));
        let found = search(&[root.to_path_buf()], &w, &|t, d| verify_in(&games, t, d), &searched, &cancel, &|_| {});
        assert_eq!(found.games.get("skyrimse"), Some(&root.join("Games").join("Skyrim Special Edition")));
        let tool = |t: &str| found.tools.get(&("skyrimse".to_string(), t.to_string())).cloned();
        assert_eq!(tool("SSEEdit"), Some(root.join("Modding").join("SSEEdit 4.1").join("SSEEdit.exe")));
        assert!(found.searched >= 6, "{}", found.searched);

        // A located game and a tool set by hand are not looked for again.
        let mut tools = BTreeMap::new();
        let mut entries = GameTools::new();
        entries.insert("SSEEdit".to_string(), ToolEntry { manual: true, ..Default::default() });
        tools.insert("skyrimse".to_string(), entries);
        let w = wanted(&games, &|_| true, &tools);
        assert!(w.iter().all(|w| !matches!(&w.target, Target::Game(_))));
        assert!(w.iter().all(|w| !matches!(&w.target, Target::Tool(_, t) if t == "SSEEdit")));
    }

    #[test]
    fn cancel_stops_the_walk_and_drives_get_a_separator() {
        let tmp = tempfile::tempdir().unwrap();
        touch(tmp.path(), "a/SkyrimSE.exe");
        let games: Vec<Arc<dyn GameSupport>> = vec![Arc::new(SkyrimSE)];
        let w = wanted(&games, &|_| false, &BTreeMap::new());
        let (searched, cancel) = (AtomicUsize::new(0), AtomicBool::new(true));
        let found = search(&[tmp.path().to_path_buf()], &w, &|t, d| verify_in(&games, t, d), &searched, &cancel, &|_| {});
        assert!(found.games.is_empty());
        assert_eq!(search_root("D:"), PathBuf::from("D:\\"));
        assert_eq!(search_root("D:\\Games"), PathBuf::from("D:\\Games"));
        assert!(!default_search_paths().is_empty());
    }
}
