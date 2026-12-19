//! Game store discovery (port of upstream `gamestore-steam`, `gamestore-gog`,
//! `gamestore-epic`). Finds where a game is installed from its store ids.
//!
//! Steam discovery works on Windows, Linux (incl. Steam Deck / Flatpak Steam)
//! and macOS. GOG and Epic are Windows-only here, like upstream.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Store {
    Steam,
    Gog,
    Epic,
    Manual,
    /// The Xbox app / Microsoft Store (upstream `gamestore-xbox`, `util/xbox`).
    Xbox,
}

/// A game's Xbox package (upstream `MS_ID` and the `appExecName` its
/// `requiresLauncher` starts it with).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XboxId {
    /// The package name before the version, e.g. `BethesdaSoftworks.SkyrimSE-PC`.
    pub app_id: &'static str,
    /// The application in the package to start (`Game`, `App`).
    pub exec_name: &'static str,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GameInstall {
    pub path: PathBuf,
    pub store: Store,
}

/// Store identifiers for one game.
#[derive(Debug, Clone, Default)]
pub struct StoreIds {
    pub steam_app_id: Option<&'static str>,
    pub gog_id: Option<&'static str>,
    pub epic_app_name: Option<&'static str>,
}

/// Look in every known store, in Steam → GOG → Epic order.
pub fn discover(ids: &StoreIds) -> Option<GameInstall> {
    if let Some(app) = ids.steam_app_id {
        if let Some(path) = steam::find_app(app) {
            return Some(GameInstall { path, store: Store::Steam });
        }
    }
    #[cfg(windows)]
    if let Some(id) = ids.gog_id {
        if let Some(path) = gog::find_game(id) {
            return Some(GameInstall { path, store: Store::Gog });
        }
    }
    #[cfg(windows)]
    if let Some(app) = ids.epic_app_name {
        if let Some(path) = epic::find_game(app) {
            return Some(GameInstall { path, store: Store::Epic });
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Minimal Valve KeyValues (VDF/ACF) parser.

#[derive(Debug, Clone)]
pub enum Kv {
    Str(String),
    Obj(BTreeMap<String, Kv>),
}

impl Kv {
    pub fn get(&self, key: &str) -> Option<&Kv> {
        match self {
            Kv::Obj(map) => map
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .map(|(_, v)| v),
            Kv::Str(_) => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Kv::Str(s) => Some(s),
            Kv::Obj(_) => None,
        }
    }
    pub fn entries(&self) -> impl Iterator<Item = (&String, &Kv)> {
        match self {
            Kv::Obj(map) => Some(map.iter()),
            Kv::Str(_) => None,
        }
        .into_iter()
        .flatten()
    }
}

pub fn parse_vdf(text: &str) -> Kv {
    let tokens = vdf_tokens(text);
    let mut pos = 0;
    Kv::Obj(parse_obj(&tokens, &mut pos))
}

#[derive(Debug, PartialEq)]
enum Tok {
    Str(String),
    Open,
    Close,
}

fn vdf_tokens(text: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                let mut s = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => match chars.next() {
                            Some('n') => s.push('\n'),
                            Some('t') => s.push('\t'),
                            Some(other) => s.push(other),
                            None => break,
                        },
                        '"' => break,
                        other => s.push(other),
                    }
                }
                out.push(Tok::Str(s));
            }
            '{' => out.push(Tok::Open),
            '}' => out.push(Tok::Close),
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            c if c.is_whitespace() => {}
            c => {
                // unquoted token
                let mut s = String::from(c);
                while let Some(&n) = chars.peek() {
                    if n.is_whitespace() || n == '{' || n == '}' || n == '"' {
                        break;
                    }
                    s.push(n);
                    chars.next();
                }
                out.push(Tok::Str(s));
            }
        }
    }
    out
}

fn parse_obj(tokens: &[Tok], pos: &mut usize) -> BTreeMap<String, Kv> {
    let mut map = BTreeMap::new();
    while *pos < tokens.len() {
        match &tokens[*pos] {
            Tok::Close => {
                *pos += 1;
                break;
            }
            Tok::Str(key) => {
                *pos += 1;
                match tokens.get(*pos) {
                    Some(Tok::Open) => {
                        *pos += 1;
                        map.insert(key.clone(), Kv::Obj(parse_obj(tokens, pos)));
                    }
                    Some(Tok::Str(v)) => {
                        *pos += 1;
                        map.insert(key.clone(), Kv::Str(v.clone()));
                    }
                    _ => break,
                }
            }
            Tok::Open => {
                *pos += 1;
            }
        }
    }
    map
}

// ---------------------------------------------------------------------------

pub mod steam {
    use super::*;

    /// Candidate Steam root folders for this platform.
    pub fn steam_roots() -> Vec<PathBuf> {
        let mut roots = Vec::new();
        #[cfg(windows)]
        {
            use winreg::RegKey;
            use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
            // HKLM first: it keeps the real casing; HKCU SteamPath is lowercased with '/'.
            for sub in ["SOFTWARE\\WOW6432Node\\Valve\\Steam", "SOFTWARE\\Valve\\Steam"] {
                if let Ok(k) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(sub) {
                    if let Ok(p) = k.get_value::<String, _>("InstallPath") {
                        roots.push(PathBuf::from(p));
                    }
                }
            }
            if let Ok(k) = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam") {
                if let Ok(p) = k.get_value::<String, _>("SteamPath") {
                    roots.push(PathBuf::from(p.replace('/', "\\")));
                }
            }
            roots.push(PathBuf::from("C:\\Program Files (x86)\\Steam"));
        }
        #[cfg(target_os = "linux")]
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join(".local/share/Steam"));
            roots.push(home.join(".steam/steam"));
            roots.push(home.join(".steam/root"));
            roots.push(home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
        }
        #[cfg(target_os = "macos")]
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join("Library/Application Support/Steam"));
        }
        let mut seen = Vec::<PathBuf>::new();
        roots
            .into_iter()
            .filter(|p| p.join("steamapps").is_dir())
            .filter_map(|p| {
                let canon = fs::canonicalize(&p).unwrap_or(p.clone());
                if seen.contains(&canon) {
                    None
                } else {
                    seen.push(canon);
                    Some(p)
                }
            })
            .collect()
    }

    /// All Steam library folders (each contains a `steamapps` dir).
    pub fn libraries() -> Vec<PathBuf> {
        let mut libs: Vec<PathBuf> = Vec::new();
        for root in steam_roots() {
            if !libs.contains(&root) {
                libs.push(root.clone());
            }
            let vdf = root.join("steamapps").join("libraryfolders.vdf");
            if let Ok(text) = fs::read_to_string(&vdf) {
                let kv = parse_vdf(&text);
                if let Some(folders) = kv.get("libraryfolders") {
                    for (_, entry) in folders.entries() {
                        // new format: { "path" "..." }, old format: "1" "D:\\Games"
                        let path = entry
                            .get("path")
                            .and_then(Kv::as_str)
                            .or_else(|| entry.as_str());
                        if let Some(p) = path {
                            let p = PathBuf::from(p);
                            if p.join("steamapps").is_dir() && !libs.contains(&p) {
                                libs.push(p);
                            }
                        }
                    }
                }
            }
        }
        libs
    }

    /// Install folder of a Steam app, if installed.
    pub fn find_app(app_id: &str) -> Option<PathBuf> {
        for lib in libraries() {
            let acf = lib.join("steamapps").join(format!("appmanifest_{app_id}.acf"));
            let Ok(text) = fs::read_to_string(&acf) else { continue };
            let kv = parse_vdf(&text);
            let Some(dir) = kv
                .get("AppState")
                .and_then(|s| s.get("installdir"))
                .and_then(Kv::as_str)
            else {
                continue;
            };
            let path = lib.join("steamapps").join("common").join(dir);
            if path.is_dir() {
                return Some(path);
            }
        }
        None
    }

    /// Proton prefix (`compatdata/<app>/pfx`) for a Windows game run on Linux.
    pub fn proton_prefix(app_id: &str) -> Option<PathBuf> {
        libraries()
            .into_iter()
            .map(|lib| lib.join("steamapps/compatdata").join(app_id).join("pfx"))
            .find(|p| p.is_dir())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parses_libraryfolders() {
            let text = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"apps" { "1091500" "70000000000" }
	}
	"1" { "path" "D:\\SteamLibrary" }
}"#;
            let kv = parse_vdf(text);
            let folders = kv.get("libraryfolders").unwrap();
            let paths: Vec<_> = folders
                .entries()
                .filter_map(|(_, e)| e.get("path").and_then(Kv::as_str))
                .collect();
            assert_eq!(paths, vec!["C:\\Program Files (x86)\\Steam", "D:\\SteamLibrary"]);
        }
    }
}

#[cfg(windows)]
pub mod gog {
    use super::*;
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    pub fn find_game(gog_id: &str) -> Option<PathBuf> {
        for base in ["SOFTWARE\\WOW6432Node\\GOG.com\\Games", "SOFTWARE\\GOG.com\\Games"] {
            let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(format!("{base}\\{gog_id}"));
            if let Ok(k) = key {
                if let Ok(p) = k.get_value::<String, _>("path") {
                    let p = PathBuf::from(p);
                    if p.is_dir() {
                        return Some(p);
                    }
                }
            }
        }
        None
    }
}

#[cfg(windows)]
pub mod epic {
    use super::*;

    pub fn find_game(app_name: &str) -> Option<PathBuf> {
        let program_data = std::env::var_os("ProgramData").map(PathBuf::from)?;
        let manifests = program_data.join("Epic/EpicGamesLauncher/Data/Manifests");
        for entry in fs::read_dir(&manifests).ok()?.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("item") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else { continue };
            let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
            let matches = ["AppName", "CatalogItemId", "MainGameAppName"]
                .iter()
                .any(|k| json.get(*k).and_then(|v| v.as_str()) == Some(app_name));
            if matches {
                if let Some(loc) = json.get("InstallLocation").and_then(|v| v.as_str()) {
                    let p = PathBuf::from(loc);
                    if p.is_dir() {
                        return Some(p);
                    }
                }
            }
        }
        None
    }
}

/// Validate that `path` looks like the game (all required files exist).
pub fn has_required_files(path: &Path, required: &[&str]) -> bool {
    required.iter().all(|f| path.join(f).exists())
}

// ---------------------------------------------------------------------------
// Xbox (port of `util/xbox/XboxLauncher.ts`, `util/xbox/util.ts`, `common.ts`)

pub mod xbox {
    use super::*;
    use std::sync::OnceLock;

    use parking_lot::Mutex;

    /// The file in a package's folder that names it.
    pub const APP_MANIFEST: &str = "appxmanifest.xml";

    /// Package name prefixes that are never games (upstream `IGNORABLE`).
    pub const IGNORABLE: &[&str] = &[
        "microsoft.accounts",
        "microsoft.aad",
        "microsoft.advertising",
        "microsoft.bing",
        "microsoft.desktop",
        "microsoft.directx",
        "microsoft.gethelp",
        "microsoft.getstarted",
        "microsoft.hefi",
        "microsoft.lockapp",
        "microsoft.microsoft",
        "microsoft.net",
        "microsoft.office",
        "microsoft.oneconnect",
        "microsoft.services",
        "microsoft.ui",
        "microsoft.vclibs",
        "microsoft.windows",
        "microsoft.xbox",
        "microsoft.zune",
        "nvidiacorp",
        "realtek",
        "samsung",
        "synapticsincorporated",
        "windows",
        "dellinc",
        "microsoft.people",
        "ad2f1837",
    ];

    /// The Xbox app's own packages: without one there is no Xbox store.
    pub const XBOXAPP_NAMES: &[&str] = &["microsoft.xboxapp", "microsoft.gamingapp"];

    /// An installed package that may be a game (upstream `IXboxEntry`).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct XboxEntry {
        /// The package name, e.g. `BethesdaSoftworks.SkyrimSE-PC`.
        pub app_id: String,
        pub publisher_id: String,
        /// The full package name (the registry key).
        pub package_id: String,
        /// The package's application (`App` unless the registry says otherwise).
        pub execution_name: String,
        pub name: String,
        /// Where the game's files are: the mutable (moddable) copy when there is one.
        pub game_path: PathBuf,
    }

    /// `(app id, publisher id)` of a full package name such as
    /// `BethesdaSoftworks.SkyrimSE-PC_1.6.1170.0_x64__3275kfvn8vcwc`.
    pub fn split_package(key: &str) -> (String, String) {
        let app = key.split('_').next().unwrap_or(key).to_string();
        let publisher = key.rsplit('_').next().unwrap_or("").to_string();
        (app, publisher)
    }

    /// Packages that are never games are skipped.
    pub fn is_ignorable(key: &str) -> bool {
        let key = key.to_lowercase();
        IGNORABLE.iter().any(|i| key.starts_with(i))
    }

    /// The Xbox games folder a drive's `.GamingRoot` names: 8 header bytes
    /// (`RGBX`, 1), then a NUL-terminated UTF-16LE path relative to the drive.
    pub fn parse_gaming_root(drive: &Path, content: &[u8]) -> Option<PathBuf> {
        if !content.len().is_multiple_of(2) {
            return None;
        }
        let units: Vec<u16> = content.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        const OFFSET: usize = 4;
        if units.len() < OFFSET + 1 {
            return None;
        }
        let end = units[OFFSET..].iter().position(|&u| u == 0).map_or(units.len(), |p| p + OFFSET);
        let relative = String::from_utf16(&units[OFFSET..end]).ok()?;
        // Upstream's sanity check: one drive letter only (`C:\D:\x` is not valid).
        let full = format!("{}{}", drive.display(), relative);
        if full.matches(":\\").count() > 1 || relative.is_empty() {
            return None;
        }
        Some(PathBuf::from(full))
    }

    /// The package name in an `appxmanifest.xml` (`Package/Identity@Name`).
    pub fn manifest_identity(xml: &str) -> Option<String> {
        let doc = roxmltree::Document::parse(xml).ok()?;
        doc.descendants().find(|n| n.has_tag_name("Identity")).and_then(|n| n.attribute("Name")).map(str::to_string)
    }

    /// Package name → folder for the games under the `.GamingRoot` folders
    /// of the fixed drives (upstream `findInstalledGames`).
    pub fn games_under_gaming_roots(drives: &[PathBuf]) -> BTreeMap<String, PathBuf> {
        let mut map = BTreeMap::new();
        for drive in drives {
            let Ok(content) = fs::read(drive.join(".GamingRoot")) else { continue };
            let Some(root) = parse_gaming_root(drive, &content).filter(|r| r.is_dir()) else { continue };
            for entry in walkdir::WalkDir::new(&root).max_depth(4).follow_links(false).into_iter().filter_map(Result::ok) {
                if !entry.file_name().to_string_lossy().eq_ignore_ascii_case(APP_MANIFEST) {
                    continue;
                }
                let Some(dir) = entry.path().parent() else { continue };
                if let Some(name) = fs::read_to_string(entry.path()).ok().as_deref().and_then(manifest_identity) {
                    map.insert(name, dir.to_path_buf());
                }
            }
        }
        map
    }

    static ENTRIES: OnceLock<Mutex<Option<Vec<XboxEntry>>>> = OnceLock::new();

    /// The installed packages, read once per run (upstream `reloadGames` at
    /// startup); [`reload`] reads them again.
    pub fn entries() -> Vec<XboxEntry> {
        let cell = ENTRIES.get_or_init(|| Mutex::new(None));
        let mut guard = cell.lock();
        if guard.is_none() {
            *guard = Some(read_entries());
        }
        guard.clone().unwrap_or_default()
    }

    /// Read the installed packages again (a scan for games).
    pub fn reload() {
        let fresh = read_entries();
        *ENTRIES.get_or_init(|| Mutex::new(None)).lock() = Some(fresh);
    }

    /// The first installed package with one of these ids (upstream `findByAppId`).
    pub fn find(app_id: &str) -> Option<XboxEntry> {
        entries().into_iter().find(|e| e.app_id.eq_ignore_ascii_case(app_id))
    }

    /// Where an Xbox game is (upstream discovery through `findByAppId(MS_ID, "xbox")`).
    pub fn discover(id: Option<XboxId>) -> Option<GameInstall> {
        let entry = find(id?.app_id)?;
        entry.game_path.is_dir().then_some(GameInstall { path: entry.game_path, store: Store::Xbox })
    }

    /// The `shell:appsFolder` target that starts a package's application
    /// (upstream `launchGame`: `explorer.exe shell:appsFolder\<app>_<publisher>!<exec>`).
    pub fn launch_target(entry: &XboxEntry, exec_name: Option<&str>) -> String {
        format!("shell:appsFolder\\{}_{}!{}", entry.app_id, entry.publisher_id, exec_name.unwrap_or(&entry.execution_name))
    }

    /// Start an Xbox game through the shell, as upstream does.
    pub fn launch(id: XboxId) -> anyhow::Result<()> {
        let entry = find(id.app_id).ok_or_else(|| anyhow::anyhow!("{} is not installed through the Xbox app", id.app_id))?;
        std::process::Command::new("explorer.exe").arg(launch_target(&entry, Some(id.exec_name))).spawn()?;
        Ok(())
    }

    #[cfg(windows)]
    mod registry {
        use super::*;
        use winreg::RegKey;
        use winreg::enums::{HKEY_CLASSES_ROOT, HKEY_LOCAL_MACHINE};

        pub const REPOSITORY_PATH: &str = "Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\Repository\\Packages";
        pub const REPOSITORY_PATH2: &str = "Local Settings\\Software\\Microsoft\\Windows\\CurrentVersion\\AppModel\\PackageRepository\\Packages";
        pub const MUTABLE_LOCATION_PATH: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AppModel\\StateRepository\\Cache\\Package\\Data";

        pub fn package_keys() -> Vec<String> {
            RegKey::predef(HKEY_CLASSES_ROOT)
                .open_subkey(REPOSITORY_PATH)
                .map(|k| k.enum_keys().filter_map(Result::ok).collect())
                .unwrap_or_default()
        }

        /// `MutableLink` → `MutableLocation` of the packages that have a moddable copy.
        pub fn mutable_locations() -> BTreeMap<String, PathBuf> {
            let mut map = BTreeMap::new();
            let Ok(root) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(MUTABLE_LOCATION_PATH) else { return map };
            for key in root.enum_keys().filter_map(Result::ok) {
                let Ok(k) = root.open_subkey(&key) else { continue };
                if let (Ok(link), Ok(location)) = (k.get_value::<String, _>("MutableLink"), k.get_value::<String, _>("MutableLocation")) {
                    map.insert(link.to_lowercase(), PathBuf::from(location));
                }
            }
            map
        }

        pub fn execution_name(key: &str) -> String {
            RegKey::predef(HKEY_CLASSES_ROOT)
                .open_subkey(format!("{REPOSITORY_PATH2}\\{key}"))
                .ok()
                .and_then(|k| k.enum_keys().filter_map(Result::ok).next())
                .and_then(|first| first.rsplit_once('!').map(|(_, exec)| exec.to_string()))
                .unwrap_or_else(|| "App".to_string())
        }

        pub fn value(key: &str, name: &str) -> Option<String> {
            RegKey::predef(HKEY_CLASSES_ROOT).open_subkey(format!("{REPOSITORY_PATH}\\{key}")).ok()?.get_value::<String, _>(name).ok()
        }

        pub fn fixed_drives() -> Vec<PathBuf> {
            use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
            const DRIVE_FIXED: u32 = 3;
            // SAFETY: no arguments; returns a bit mask of drive letters.
            let mask = unsafe { GetLogicalDrives() };
            (0..26u8)
                .filter(|i| mask & (1 << i) != 0)
                .map(|i| format!("{}:\\", (b'A' + i) as char))
                .filter(|root| {
                    let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
                    // SAFETY: a NUL-terminated root path.
                    unsafe { GetDriveTypeW(wide.as_ptr()) == DRIVE_FIXED }
                })
                .map(PathBuf::from)
                .collect()
        }
    }

    #[cfg(windows)]
    fn read_entries() -> Vec<XboxEntry> {
        let keys = registry::package_keys();
        let installed = keys.iter().any(|k| {
            let k = k.to_lowercase();
            XBOXAPP_NAMES.iter().any(|n| k.starts_with(n))
        });
        if !installed {
            tracing::info!("xbox launcher not installed: microsoft.xboxapp missing");
            return Vec::new();
        }
        let mutable = registry::mutable_locations();
        let game_map = games_under_gaming_roots(&registry::fixed_drives());
        let mut out = Vec::new();
        for key in keys.iter().filter(|k| !is_ignorable(k)) {
            let (app_id, publisher_id) = split_package(key);
            let Some(name) = registry::value(key, "DisplayName") else { continue };
            let root = match registry::value(key, "PackageRootFolder") {
                Some(p) => PathBuf::from(p),
                None => match game_map.get(&app_id) {
                    Some(p) => p.clone(),
                    None => continue,
                },
            };
            let game_path = game_map
                .get(&app_id)
                .cloned()
                .or_else(|| mutable.get(&root.display().to_string().to_lowercase()).cloned())
                .unwrap_or(root);
            out.push(XboxEntry { execution_name: registry::execution_name(key), app_id, publisher_id, package_id: key.clone(), name, game_path });
        }
        tracing::info!(count = out.len(), "xbox store entries");
        out
    }

    #[cfg(not(windows))]
    fn read_entries() -> Vec<XboxEntry> {
        Vec::new()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn package_names_split_into_app_and_publisher() {
            let (app, publisher) = split_package("BethesdaSoftworks.SkyrimSE-PC_1.6.1170.0_x64__3275kfvn8vcwc");
            assert_eq!((app.as_str(), publisher.as_str()), ("BethesdaSoftworks.SkyrimSE-PC", "3275kfvn8vcwc"));
            assert!(is_ignorable("Microsoft.VCLibs.140.00_14.0.33519.0_x64__8wekyb3d8bbwe"));
            assert!(!is_ignorable("BethesdaSoftworks.Fallout4-PC_1.10.984.0_x64__3275kfvn8vcwc"));
            let entry = XboxEntry {
                app_id: app,
                publisher_id: publisher,
                package_id: String::new(),
                execution_name: "App".into(),
                name: "Skyrim".into(),
                game_path: PathBuf::new(),
            };
            assert_eq!(launch_target(&entry, Some("Game")), "shell:appsFolder\\BethesdaSoftworks.SkyrimSE-PC_3275kfvn8vcwc!Game");
            assert_eq!(launch_target(&entry, None), "shell:appsFolder\\BethesdaSoftworks.SkyrimSE-PC_3275kfvn8vcwc!App");
        }

        fn gaming_root(path: &str) -> Vec<u8> {
            let mut bytes = vec![0x52, 0x47, 0x42, 0x58, 0x01, 0x00, 0x00, 0x00];
            for u in path.encode_utf16().chain(std::iter::once(0)) {
                bytes.extend_from_slice(&u.to_le_bytes());
            }
            bytes
        }

        #[test]
        fn reads_gaming_root_files() {
            let drive = Path::new("D:\\");
            assert_eq!(parse_gaming_root(drive, &gaming_root("XboxGames")), Some(PathBuf::from("D:\\XboxGames")));
            assert_eq!(parse_gaming_root(drive, &gaming_root("C:\\XboxGames")), None, "a second drive letter");
            assert_eq!(parse_gaming_root(drive, &[1, 2, 3]), None, "odd length");
            assert_eq!(parse_gaming_root(drive, &[0; 8]), None, "too short");
        }

        #[test]
        fn finds_games_under_a_gaming_root() {
            let tmp = tempfile::tempdir().unwrap();
            let drive = PathBuf::from(format!("{}{}", tmp.path().display(), std::path::MAIN_SEPARATOR));
            std::fs::write(tmp.path().join(".GamingRoot"), gaming_root("XboxGames")).unwrap();
            let content = tmp.path().join("XboxGames").join("Skyrim Special Edition (PC)").join("Content");
            std::fs::create_dir_all(&content).unwrap();
            std::fs::write(
                content.join(APP_MANIFEST),
                r#"<?xml version="1.0" encoding="utf-8"?><Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"><Identity Name="BethesdaSoftworks.SkyrimSE-PC" Publisher="CN=x" Version="1.0.0.0"/></Package>"#,
            )
            .unwrap();
            let map = games_under_gaming_roots(&[drive]);
            assert_eq!(map.get("BethesdaSoftworks.SkyrimSE-PC"), Some(&content));
        }
    }
}
