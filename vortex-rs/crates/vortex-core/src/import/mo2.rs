//! Import from Mod Organizer (upstream `extensions/mo-import`): the mods of
//! an MO2 instance, or of an MO1 or portable MO2 install, with their
//! archives.
//!
//! Mods come over disabled, as upstream: their folders are copied into the
//! staging folder (`meta.ini` left out) and their archives, when "Import
//! archives" is on, into the download folder.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use regex::Regex;

use super::{Ini, read_ini_file};

/// Games upstream imports from MO (`index.ts` `isSupported`).
pub const SUPPORTED: &[&str] = &[
    "skyrim",
    "skyrimse",
    "skyrimvr",
    "morrowind",
    "oblivion",
    "fallout3",
    "falloutnv",
    "fallout4",
    "fallout4vr",
    "enderal",
    "enderalspecialedition",
];

/// `%LOCALAPPDATA%\ModOrganizer`, where MO2 keeps its global instances
/// (`VORTEX_RS_MO_INSTANCES` overrides it, for tests).
pub fn instances_root() -> Option<PathBuf> {
    std::env::var_os("VORTEX_RS_MO_INSTANCES").map(PathBuf::from).or_else(|| dirs::data_local_dir().map(|d| d.join("ModOrganizer")))
}

/// What an MO install is set up for (upstream `parseMOIni`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoConfig {
    /// Vortex game id.
    pub game: Option<String>,
    /// The `gameName` MO knows the game by.
    pub game_name: Option<String>,
    pub base: PathBuf,
    pub mods: PathBuf,
    pub downloads: PathBuf,
}

/// MO's game names (its game plugins' `gameName`) to Vortex's ids.
/// Upstream lowercases the name and compares with a few renames; MO's names
/// for the VR and Enderal SE games never matched that way.
pub fn game_id(game_name: &str) -> Option<&'static str> {
    Some(match game_name.trim().to_lowercase().as_str() {
        "skyrim" => "skyrim",
        "skyrim special edition" | "skyrimse" => "skyrimse",
        "skyrim vr" | "skyrimvr" => "skyrimvr",
        "morrowind" => "morrowind",
        "oblivion" => "oblivion",
        "fallout 3" | "fallout3" => "fallout3",
        "new vegas" | "fallout new vegas" | "falloutnv" => "falloutnv",
        "fallout 4" | "fallout4" => "fallout4",
        "fallout 4 vr" | "fallout4vr" => "fallout4vr",
        "enderal" => "enderal",
        "enderal special edition" | "enderalse" => "enderalspecialedition",
        _ => return None,
    })
}

/// MO writes `%BASE_DIR%` into its folder settings and forward slashes.
fn mo_path(value: &str, base: &Path) -> PathBuf {
    let replaced = value.replace("%BASE_DIR%", &base.to_string_lossy());
    let p = PathBuf::from(replaced.replace('/', std::path::MAIN_SEPARATOR_STR));
    if p.is_absolute() { p } else { base.join(p) }
}

/// Read `ModOrganizer.ini` in `dir` (upstream `parseMOIni`). `game_paths`
/// tells the game by its folder when MO's file has no `gameName`.
pub fn read_config(dir: &Path, game_paths: &BTreeMap<String, PathBuf>) -> Result<MoConfig> {
    let ini = read_ini_file(&dir.join("ModOrganizer.ini"))?;
    if ini.is_empty() {
        bail!("This doesn't look like a portable MO install, please pick one of the instances.");
    }
    let base = ini.get("Settings", "base_directory").filter(|s| !s.is_empty()).map(|b| mo_path(&b, dir)).unwrap_or_else(|| dir.to_path_buf());
    let folder = |key: &str, default: &str| {
        ini.get("Settings", key).filter(|s| !s.is_empty()).map(|v| mo_path(&v, &base)).unwrap_or_else(|| base.join(default))
    };
    let game_name = ini.get("General", "gameName").filter(|s| !s.is_empty());
    let game = match &game_name {
        Some(name) => game_id(name).map(String::from),
        None => ini.get("General", "gamePath").and_then(|p| {
            let p = PathBuf::from(p);
            game_paths.iter().find(|(_, dir)| super::same_path(dir, &p)).map(|(id, _)| id.clone())
        }),
    };
    let (mods, downloads) = (folder("mod_directory", "mods"), folder("download_directory", "downloads"));
    Ok(MoConfig { game, game_name, base, mods, downloads })
}

/// One MO install to import from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub name: String,
    pub path: PathBuf,
    pub config: MoConfig,
}

/// MO2's global instances for `game` (upstream `findInstances`).
pub fn find_instances(root: &Path, game: &str, game_paths: &BTreeMap<String, PathBuf>) -> Vec<Instance> {
    let Ok(rd) = fs::read_dir(root) else { return Vec::new() };
    let mut out: Vec<Instance> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let config = read_config(&e.path(), game_paths).ok()?;
            (config.game.as_deref() == Some(game))
                .then(|| Instance { name: e.file_name().to_string_lossy().to_string(), path: e.path(), config })
        })
        .collect();
    out.sort_by_cached_key(|a| a.name.to_lowercase());
    out
}

/// One mod in MO's mods folder (upstream `IModEntry`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoMod {
    /// Its folder in MO's mods folder (also its name).
    pub folder: String,
    /// The id it gets: the archive's name without extension, else the folder.
    pub id: String,
    pub nexus_id: Option<u64>,
    pub file_id: Option<u64>,
    pub version: Option<String>,
    /// `installationFile`: the archive, absolute or in MO's download folder.
    pub archive: Option<String>,
    /// MO's (Nexus) category id.
    pub category: Option<u64>,
}

/// Upstream `guessMOVersion`: the version from a Nexus archive name
/// (`Name-<modId>-<version>-<timestamp>`), more reliable than `meta.ini`,
/// which pads it with zeroes.
pub fn guess_version(file_name: &str, mod_id: u64) -> Option<String> {
    let re = Regex::new(&format!(r"(?i){mod_id}-(.*)-\d{{10}}")).ok()?;
    re.captures(file_name).map(|c| c[1].replace('-', "."))
}

/// Upstream `convertMOVersion`: MO prefixes versions with `d` or `f`.
pub fn convert_version(version: &str) -> String {
    version.strip_prefix(['d', 'f']).unwrap_or(version).to_string()
}

fn parse_meta(dir: &Path, folder: &str) -> Result<MoMod> {
    let ini: Ini = read_ini_file(&dir.join("meta.ini"))?;
    let number = |v: Option<String>| v.and_then(|s| s.trim().parse::<i64>().ok()).filter(|n| *n > 0).map(|n| n as u64);
    let nexus_id = number(ini.get("General", "modid")).or_else(|| number(ini.get("General", "modId")));
    let file_id = number(ini.get("installedFiles", "1\\fileid")).or_else(|| number(ini.get("installedFiles", "1\\fileId")));
    let archive = ini.get("General", "installationFile").filter(|s| !s.is_empty());
    let category = ini.get("General", "category").and_then(|c| {
        c.trim_matches('"').split(',').filter_map(|id| id.trim().parse::<i64>().ok()).find(|id| *id != -1 && *id >= 0).map(|n| n as u64)
    });
    let archive_name = archive.as_deref().map(|a| a.rsplit(['/', '\\']).next().unwrap_or(a).to_string());
    let version = nexus_id
        .and_then(|id| archive_name.as_deref().and_then(|a| guess_version(a, id)))
        .or_else(|| ini.get("General", "version").filter(|v| !v.is_empty()).map(|v| convert_version(&v)));
    let id = archive_name
        .as_deref()
        .map(|a| Path::new(a).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| folder.to_string());
    Ok(MoMod { folder: folder.to_string(), id, nexus_id, file_id, version, archive, category })
}

/// The mods in MO's mods folder (upstream `readModEntries`). Separators
/// (`*_separator`) aren't mods; a folder whose `meta.ini` can't be read is
/// skipped.
pub fn read_mods(mods_dir: &Path) -> Vec<MoMod> {
    let Ok(rd) = fs::read_dir(mods_dir) else { return Vec::new() };
    let mut out: Vec<MoMod> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let folder = e.file_name().to_string_lossy().to_string();
            if folder.ends_with("_separator") {
                return None;
            }
            match parse_meta(&e.path(), &folder) {
                Ok(m) => Some(m),
                Err(err) => {
                    tracing::warn!("failed to read MO mod: {err:#}");
                    None
                }
            }
        })
        .collect();
    out.sort_by_cached_key(|a| a.folder.to_lowercase());
    out
}

/// Where a mod's archive is: `installationFile` as it is, or in MO's
/// download folder.
pub fn archive_path(config: &MoConfig, m: &MoMod) -> Option<PathBuf> {
    let a = m.archive.as_deref()?;
    let p = PathBuf::from(a.replace('/', std::path::MAIN_SEPARATOR_STR));
    let p = if p.is_absolute() { p } else { config.downloads.join(p) };
    p.is_file().then_some(p)
}

/// MO's category names by id (`categories.dat`: `id|name|nexus ids|parent`).
pub fn read_categories(base: &Path) -> BTreeMap<u64, String> {
    let Ok(text) = fs::read_to_string(base.join("categories.dat")) else { return BTreeMap::new() };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('|');
            let id = parts.next()?.trim().parse().ok()?;
            let name = parts.next()?.trim();
            (!name.is_empty()).then(|| (id, name.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    #[test]
    fn versions_from_archive_names() {
        assert_eq!(guess_version("SkyUI_5_2_SE-12604-5-2SE-1573062284.7z", 12604).as_deref(), Some("5.2SE"));
        assert_eq!(guess_version("whatever.7z", 1), None);
        assert_eq!(convert_version("d1.2.0"), "1.2.0");
        assert_eq!(convert_version("f2"), "2");
        assert_eq!(convert_version("1.0"), "1.0");
    }

    #[test]
    fn game_names() {
        assert_eq!(game_id("Skyrim Special Edition"), Some("skyrimse"));
        assert_eq!(game_id("New Vegas"), Some("falloutnv"));
        assert_eq!(game_id("Fallout 4"), Some("fallout4"));
        assert_eq!(game_id("Cyberpunk 2077"), None);
    }

    #[test]
    fn instances_and_mods() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ModOrganizer");
        let sse = root.join("Skyrim Special Edition");
        write(
            &sse.join("ModOrganizer.ini"),
            "[General]\ngameName=Skyrim Special Edition\ngamePath=@ByteArray(C:\\\\Games\\\\Skyrim)\n\n[Settings]\nmod_directory=%BASE_DIR%/my mods\n",
        );
        write(&root.join("Fallout 4").join("ModOrganizer.ini"), "[General]\ngameName=Fallout 4\n");
        write(&root.join("broken").join("other.txt"), "");
        let mods = sse.join("my mods");
        write(
            &mods.join("SkyUI").join("meta.ini"),
            "[General]\nmodid=12604\nversion=d5.2.0.0\ninstallationFile=SkyUI_5_2_SE-12604-5-2SE-1573062284.7z\ncategory=\"42,\"\n\n[installedFiles]\n1\\modid=12604\n1\\fileid=35407\n",
        );
        write(&mods.join("SkyUI").join("interface").join("skyui.swf"), "x");
        write(&mods.join("Manual").join("meta.ini"), "[General]\nmodId=0\nversion=f1.0\ncategory=\"-1,\"\n");
        write(&mods.join("Other_separator").join("meta.ini"), "[General]\n");
        write(&mods.join("No meta").join("x.esp"), "");
        write(&sse.join("downloads").join("SkyUI_5_2_SE-12604-5-2SE-1573062284.7z"), "archive");
        write(&sse.join("categories.dat"), "42|User Interface|42|0\n1|Animations|2,4|0\n");

        let found = find_instances(&root, "skyrimse", &BTreeMap::new());
        assert_eq!(found.len(), 1);
        let config = &found[0].config;
        assert_eq!(config.mods, sse.join("my mods"));
        assert_eq!(config.downloads, sse.join("downloads"));
        assert_eq!(find_instances(&root, "fallout4", &BTreeMap::new()).len(), 1);
        assert!(find_instances(&tmp.path().join("missing"), "skyrimse", &BTreeMap::new()).is_empty());

        let read = read_mods(&config.mods);
        assert_eq!(read.iter().map(|m| m.folder.as_str()).collect::<Vec<_>>(), ["Manual", "SkyUI"]);
        let sky = &read[1];
        assert_eq!(sky.id, "SkyUI_5_2_SE-12604-5-2SE-1573062284");
        assert_eq!((sky.nexus_id, sky.file_id, sky.category), (Some(12604), Some(35407), Some(42)));
        assert_eq!(sky.version.as_deref(), Some("5.2SE"));
        assert!(archive_path(config, sky).is_some());
        let manual = &read[0];
        assert_eq!((manual.id.as_str(), manual.nexus_id, manual.category), ("Manual", None, None));
        assert_eq!(manual.version.as_deref(), Some("1.0"));
        assert_eq!(read_categories(&config.base).get(&42).map(String::as_str), Some("User Interface"));
    }

    #[test]
    fn a_folder_without_settings_is_not_an_install() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(read_config(tmp.path(), &BTreeMap::new()).is_err());
        write(&tmp.path().join("ModOrganizer.ini"), "");
        assert!(read_config(tmp.path(), &BTreeMap::new()).is_err());
        write(&tmp.path().join("ModOrganizer.ini"), "[General]\ngamePath=@ByteArray(C:\\\\Games\\\\Skyrim)\n");
        let paths = BTreeMap::from([("skyrimse".to_string(), PathBuf::from("C:\\Games\\Skyrim"))]);
        assert_eq!(read_config(tmp.path(), &paths).unwrap().game.as_deref(), Some("skyrimse"), "known by the game's folder");
    }
}
