//! The app shell's own settings: theme, language, the dashboard's layout,
//! the dashboard's to-do and onboarding steps, start-up and the folders the
//! game scan searches. Ports the state of `extensions/theme-switcher`
//! (`settings.interface.currentTheme`), `util/i18n` (`settings.interface.language`),
//! `extensions/dashboard` (`settings.interface.dashboardLayout`,
//! `dashletSettings`), `firststeps_dashlet` (`settings.firststeps`),
//! `onboarding_dashlet` (`settings.onboardingsteps`), `settings.automation`
//! (`start`, `minimized`) and `settings.gameMode.searchPaths`, and the
//! dashboard's layout rules (`views/Dashboard.tsx`, `PackeryItem.tsx`).

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InterfaceSettings {
    /// The theme's name (upstream `currentTheme`, `default` by default).
    pub theme: String,
    /// The language's code (upstream `language`, `en`).
    pub language: String,
    /// Dashlet titles in the order the user arranged them (`dashboardLayout`).
    pub dashboard_layout: Vec<String>,
    /// Per dashlet: shown or not, and its size (`dashletSettings`).
    pub dashlets: BTreeMap<String, DashletSettings>,
    /// Dismissed "Let's get you set up" items (`settings.firststeps.steps`).
    pub dismissed_steps: BTreeSet<String>,
    /// Onboarding videos marked as watched (`settings.onboardingsteps.steps`).
    pub onboarding_done: BTreeSet<String>,
    /// "Run Vortex when my computer starts" (`settings.automation.start`).
    pub run_on_startup: bool,
    /// "Start Vortex in the background (Minimized)" (`settings.automation.minimized`).
    pub start_minimized: bool,
    /// Folders the game scan searches (`settings.gameMode.searchPaths`);
    /// empty: every fixed drive.
    pub search_paths: Vec<String>,
}

impl Default for InterfaceSettings {
    fn default() -> Self {
        InterfaceSettings {
            theme: "default".into(),
            language: "en".into(),
            dashboard_layout: Vec::new(),
            dashlets: BTreeMap::new(),
            dismissed_steps: BTreeSet::new(),
            onboarding_done: BTreeSet::new(),
            run_on_startup: false,
            start_minimized: false,
            search_paths: Vec::new(),
        }
    }
}

/// What the user changed about one dashlet.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DashletSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Columns, 1 to 3.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u8>,
    /// Rows of 120 px, 1 to 6.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u8>,
}

/// The dashboard grid's columns (upstream `totalWidth={3}`).
pub const COLUMNS: u8 = 3;
/// The tallest a dashlet can be made, in rows.
pub const MAX_ROWS: u8 = 6;
/// One row's height in pixels (upstream `$dashlet-height`).
pub const ROW_HEIGHT: f32 = 120.0;

/// A dashlet as registered (upstream `registerDashlet`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DashletDef {
    /// Also its id, as upstream.
    pub title: &'static str,
    pub width: u8,
    pub height: u8,
    pub position: u32,
    /// The user can hide it.
    pub closable: bool,
}

/// A dashlet where the dashboard draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub title: &'static str,
    /// Column and row of its top left corner.
    pub x: u8,
    pub y: u32,
    pub width: u8,
    pub height: u8,
}

impl InterfaceSettings {
    /// The dashlet is shown (closable ones can be turned off).
    pub fn dashlet_enabled(&self, def: &DashletDef) -> bool {
        !def.closable || self.dashlets.get(def.title).and_then(|d| d.enabled) != Some(false)
    }

    /// Its size: the user's, else the registered one.
    pub fn dashlet_size(&self, def: &DashletDef) -> (u8, u8) {
        let s = self.dashlets.get(def.title);
        let w = s.and_then(|s| s.width).unwrap_or(def.width).clamp(1, COLUMNS);
        let h = s.and_then(|s| s.height).unwrap_or(def.height).clamp(1, MAX_ROWS);
        (w, h)
    }

    /// Turn a dashlet on or off. Turning it off also takes it out of the
    /// layout, so turned on again it comes last (upstream `setWidgetEnabled`).
    pub fn set_dashlet_enabled(&mut self, title: &str, enabled: bool) {
        self.dashlets.entry(title.to_string()).or_default().enabled = Some(enabled);
        if !enabled {
            self.dashboard_layout.retain(|t| t != title);
        }
    }

    pub fn set_dashlet_size(&mut self, title: &str, width: u8, height: u8) {
        let s = self.dashlets.entry(title.to_string()).or_default();
        s.width = Some(width.clamp(1, COLUMNS));
        s.height = Some(height.clamp(1, MAX_ROWS));
    }

    /// Move a dashlet one place earlier or later among `shown` (titles in
    /// display order), saving the new order as the layout.
    pub fn move_dashlet(&mut self, shown: &[&str], title: &str, earlier: bool) {
        let mut order: Vec<String> = shown.iter().map(|t| t.to_string()).collect();
        let Some(i) = order.iter().position(|t| t == title) else { return };
        let j = if earlier { i.checked_sub(1) } else { (i + 1 < order.len()).then_some(i + 1) };
        if let Some(j) = j {
            order.swap(i, j);
            self.dashboard_layout = order;
        }
    }
}

/// The shown dashlets in display order: those in the saved layout by their
/// place there, the rest after them by their registered position
/// (upstream `layout.length + position`).
pub fn order<'d>(defs: &[&'d DashletDef], layout: &[String]) -> Vec<&'d DashletDef> {
    let key = |d: &DashletDef| match layout.iter().position(|t| t == d.title) {
        Some(i) => i as u64,
        None => layout.len() as u64 + d.position as u64,
    };
    let mut out: Vec<&DashletDef> = defs.to_vec();
    out.sort_by_key(|d| key(d));
    out
}

/// Place dashlets of `(title, width, height)` on the grid in order: each goes
/// where it ends up highest, leftmost on a tie (Packery's first fit).
pub fn place(items: &[(&'static str, u8, u8)]) -> Vec<Placed> {
    let mut heights = [0u32; COLUMNS as usize];
    let mut out = Vec::new();
    for &(title, width, height) in items {
        let width = width.clamp(1, COLUMNS);
        let (x, y) = (0..=(COLUMNS - width))
            .map(|x| (x, heights[x as usize..(x + width) as usize].iter().copied().max().unwrap_or(0)))
            .min_by_key(|&(x, y)| (y, x))
            .unwrap_or((0, 0));
        for h in &mut heights[x as usize..(x + width) as usize] {
            *h = y + height as u32;
        }
        out.push(Placed { title, x, y, width, height });
    }
    out
}

/// Rows the placed dashlets take.
pub fn rows(placed: &[Placed]) -> u32 {
    placed.iter().map(|p| p.y + p.height as u32).max().unwrap_or(0)
}

/// "Recently Managed": the games other than `active` that have state here,
/// newest profile activation first, at most ten (upstream
/// `RecentlyManagedDashlet`, by `lastActivated` of each game's last profile).
pub fn recently_managed(paths: &crate::state::AppPaths, active: Option<&str>) -> Vec<(String, chrono::DateTime<chrono::Utc>)> {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Profiles {
        profiles: BTreeMap<String, ProfileTime>,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct ProfileTime {
        last_activated: Option<chrono::DateTime<chrono::Utc>>,
    }
    let mut out: Vec<(String, chrono::DateTime<chrono::Utc>)> = crate::games::all()
        .iter()
        .map(|g| g.id())
        .filter(|id| Some(*id) != active)
        .filter_map(|id| {
            let text = std::fs::read(paths.game_state(id)).ok()?;
            let state: Profiles = serde_json::from_slice(&text).ok()?;
            let last = state.profiles.values().filter_map(|p| p.last_activated).max()?;
            Some((id.to_string(), last))
        })
        .collect();
    out.sort_by_key(|a| std::cmp::Reverse(a.1));
    out.truncate(10);
    out
}

/// The drive a folder is on, as upstream's `getVolumePath` names it (`C:\`).
pub fn volume_of(path: &std::path::Path) -> Option<String> {
    use std::path::Component;
    match path.components().next()? {
        Component::Prefix(p) => Some(format!("{}\\", p.as_os_str().to_string_lossy().trim_end_matches('\\'))),
        Component::RootDir => Some("/".into()),
        _ => None,
    }
}

/// Free space on the drive of `path` (its nearest existing folder).
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    let existing = path.ancestors().find(|p| p.exists())?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = existing.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut free = 0u64;
        // SAFETY: a NUL-terminated path and a valid out pointer.
        let ok = unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
        (ok != 0).then_some(free)
    }
    #[cfg(not(windows))]
    {
        let _ = existing;
        None
    }
}

/// Upstream's ToDo warns about drives with less free space than this.
pub const MIN_DISK_SPACE: u64 = 200 * 1024 * 1024 * 1024;

/// The folders upstream's "Open" menu offers for the managed game
/// (`extensions/open-directory`): label, folder, and the folder to open
/// instead when it doesn't exist.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenFolder {
    pub label: &'static str,
    pub path: std::path::PathBuf,
    pub fallback: Option<std::path::PathBuf>,
}

impl crate::engine::Engine {
    /// "Open Mod Staging Folder", "Open Game Folder", "Open Game Mods
    /// Folder", "Open Game Settings Folder" (`Documents\My Games\…`), "Open
    /// Save Games" and "Open Game Application Data Folder" (`%LOCALAPPDATA%\…`,
    /// where the plugin list is), the last three for games that have them.
    pub fn open_folders(&self) -> Vec<OpenFolder> {
        let Some(game) = self.game() else { return Vec::new() };
        let mut out = vec![OpenFolder { label: "Open Mod Staging Folder", path: self.paths.staging(game.id()), fallback: None }];
        let store = self.snapshot().game.as_ref().and_then(|g| g.store.clone());
        if let Some(dir) = self.game_dir() {
            out.push(OpenFolder { label: "Open Game Folder", path: dir.clone(), fallback: None });
            let mods = game.mod_path().split(['/', '\\']).filter(|s| !s.is_empty()).fold(dir.clone(), |p, part| p.join(part));
            out.push(OpenFolder { label: "Open Game Mods Folder", path: mods, fallback: Some(dir.clone()) });
            if let Some(settings) = game.game_settings(store.as_ref())
                && let Some(root) = crate::game_settings::my_games_root()
            {
                out.push(OpenFolder { label: "Open Game Settings Folder", path: root.join(settings.my_games), fallback: None });
            }
            // Upstream's savegames "Open Save Games" (the active profile's;
            // the game's settings folder until the game made it).
            if let Some(saves) = self.saves_dir_of(&crate::saves::SaveSource::Active) {
                let fallback = game.game_settings(store.as_ref()).zip(crate::game_settings::my_games_root()).map(|(s, root)| root.join(s.my_games));
                out.push(OpenFolder { label: "Open Save Games", path: saves, fallback });
            }
            if let Some(lg) = game.loot()
                && let Some(list) = crate::games::gamebryo::plugins::plugin_list_file(lg.load_order_id, &dir)
                && let Some(folder) = list.parent()
            {
                out.push(OpenFolder { label: "Open Game Application Data Folder", path: folder.to_path_buf(), fallback: None });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: DashletDef = DashletDef { title: "A", width: 3, height: 2, position: 0, closable: true };
    const B: DashletDef = DashletDef { title: "B", width: 2, height: 2, position: 100, closable: false };
    const C: DashletDef = DashletDef { title: "C", width: 1, height: 3, position: 200, closable: true };
    const D: DashletDef = DashletDef { title: "D", width: 1, height: 3, position: 250, closable: true };

    #[test]
    fn order_follows_the_layout_then_positions() {
        let titles = |v: Vec<&DashletDef>| v.iter().map(|d| d.title).collect::<Vec<_>>();
        assert_eq!(titles(order(&[&D, &B, &A, &C], &[])), ["A", "B", "C", "D"]);
        let layout = vec!["C".to_string(), "A".to_string()];
        assert_eq!(titles(order(&[&D, &B, &A, &C], &layout)), ["C", "A", "B", "D"]);
    }

    #[test]
    fn dashlets_pack_into_three_columns() {
        let placed = place(&[("A", 3, 2), ("B", 2, 2), ("C", 1, 3), ("D", 1, 3)]);
        let at: Vec<(&str, u8, u32)> = placed.iter().map(|p| (p.title, p.x, p.y)).collect();
        assert_eq!(at, [("A", 0, 0), ("B", 0, 2), ("C", 2, 2), ("D", 0, 4)]);
        assert_eq!(rows(&placed), 7);
    }

    #[test]
    fn disabling_drops_from_the_layout_and_sizes_clamp() {
        let mut s = InterfaceSettings { dashboard_layout: vec!["A".into(), "C".into()], ..Default::default() };
        assert!(s.dashlet_enabled(&A));
        s.set_dashlet_enabled("A", false);
        assert!(!s.dashlet_enabled(&A));
        assert_eq!(s.dashboard_layout, ["C"]);
        s.set_dashlet_enabled("B", false);
        assert!(s.dashlet_enabled(&B), "not closable");
        s.set_dashlet_size("C", 9, 0);
        assert_eq!(s.dashlet_size(&C), (3, 1));
        assert_eq!(s.dashlet_size(&D), (1, 3));
        s.move_dashlet(&["C", "B", "D"], "D", true);
        assert_eq!(s.dashboard_layout, ["C", "D", "B"]);
        s.move_dashlet(&["C", "D", "B"], "C", true);
        assert_eq!(s.dashboard_layout, ["C", "D", "B"], "already first");
    }

    #[test]
    fn recently_managed_games_and_drives() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = crate::state::AppPaths { root: tmp.path().to_path_buf() };
        let write = |game: &str, at: &str| {
            let file = paths.game_state(game);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, format!(r#"{{"mods":{{}},"profiles":{{"default":{{"id":"default","name":"Default","last_activated":"{at}"}}}}}}"#)).unwrap();
        };
        write("skyrimse", "2026-01-02T00:00:00Z");
        write("fallout4", "2026-03-01T00:00:00Z");
        write("cyberpunk2077", "2026-02-01T00:00:00Z");
        let recent: Vec<String> = recently_managed(&paths, Some("cyberpunk2077")).into_iter().map(|(g, _)| g).collect();
        assert_eq!(recent, ["fallout4", "skyrimse"]);
        #[cfg(windows)]
        {
            assert_eq!(volume_of(std::path::Path::new(r"D:\Games\Mods")).as_deref(), Some("D:\\"));
            assert!(free_space(&tmp.path().join("not yet")).is_some_and(|f| f > 0));
        }
    }

    #[test]
    fn old_settings_files_get_defaults() {
        let s: crate::state::Settings = serde_json::from_str(r#"{"active_game":"skyrimse"}"#).unwrap();
        assert_eq!(s.interface.theme, "default");
        assert_eq!(s.interface.language, "en");
    }
}
