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
