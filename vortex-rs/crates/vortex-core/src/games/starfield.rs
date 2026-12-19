//! Starfield (port of `Nexus-Mods/game-starfield`). Unlike the older
//! Bethesda games its mod path is the game folder: mods whose files belong
//! in `Data` get the `starfield-data-folder` mod type (upstream
//! `testDataPath`), ASI plugins the `starfield-asi-mod` type (`Plugins`).
//! The stop patterns are its own (`stopPatterns.ts`).
//!
//! Its plugins go through the plugins page like the other Bethesda games',
//! with upstream load order page's policy: new plugins enabled, LOOT sorts
//! on "Sort now" only.
//!
//! Not ported: the Xbox store, the Game Pass ASI loader installer (it asks
//! whether a DLL is the ASI loader or another injector), the warning that
//! SFSE needs the Steam copy, the `My Games\Starfield\Data` folder junction,
//! the plugins.txt enabler for game versions before 1.12, the "reset
//! plugins file" and settings/appdata folder buttons, `Starfield.ini`
//! merging, the save game page.

use std::sync::Arc;
use std::sync::LazyLock;

use anyhow::{Context, Result};
use regex::{Regex, RegexBuilder};

use super::gamebryo::game::{BethesdaGame, SettingsDef, Source};
use super::gamebryo::{self, BasicInstaller, DinputInstaller, LootGame, NewPlugins};
use crate::game_settings::{Invalidation, extname};
use crate::games::{ModType, ToolDef};
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};

pub const GAME_ID: &str = "starfield";
pub const DATA_MOD_TYPE: &str = "starfield-data-folder";
pub const ASI_MOD_TYPE: &str = "starfield-asi-mod";
const SFSE_EXE: &str = "sfse_loader.exe";

pub const STARFIELD: BethesdaGame = BethesdaGame {
    id: GAME_ID,
    name: "Starfield",
    nexus_domain: "starfield",
    sources: &[Source::Steam("1716740")],
    epic_language_folders: &[],
    required_files: &["Starfield.exe"],
    executable: "Starfield.exe",
    // `queryModPath: () => "."`
    mod_path: "",
    installers,
    mod_types,
    tools: TOOLS,
    environment: &[("SteamAPPId", "1716740")],
    epic_launcher: false,
    loot: Some(LootGame {
        natives: NATIVE_PLUGINS,
        autosort: false,
        new_plugins: NewPlugins::EnableAll,
        data_mod_type: DATA_MOD_TYPE,
        ..LootGame::new(libloot::GameType::Starfield, loadorder::GameId::Starfield, "starfield", "Starfield.esm")
    }),
    settings: Some(SettingsDef {
        my_games: "Starfield",
        my_games_gog: "",
        my_games_epic: "",
        // StarfieldCustom.ini is Vortex's to make (upstream writes it with
        // the archive settings on setup).
        files: &[("StarfieldCustom.ini", true), ("StarfieldPrefs.ini", false)],
        // Not in upstream's save game management table.
        saves_ini: None,
        saves_prefix: "",
        invalidation: Some(Invalidation { ini: "StarfieldCustom.ini", archives: starfield_archives, date: (2008, 11, 1) }),
    }),
    version_suffix: "",
};

/// Upstream's archive filter: case-sensitive names, any-case extension.
fn starfield_archives(name: &str) -> bool {
    (name.contains("starfield - ") || name.contains("sfbgs")) && extname(name).eq_ignore_ascii_case(".ba2")
}

/// `NATIVE_PLUGINS` and `NATIVE_MID_PLUGINS`.
const NATIVE_PLUGINS: &[&str] = &[
    "starfield.esm",
    "constellation.esm",
    "oldmars.esm",
    "shatteredspace.esm",
    "blueprintships-starfield.esm",
    "blueprintships-sfbgs050.esm",
    "sfbgs003.esm",
    "sfbgs004.esm",
    "sfbgs005.esm",
    "sfbgs006.esm",
    "sfbgs007.esm",
    "sfbgs008.esm",
    "sfbgs00d.esm",
    "sfbgs047.esm",
    "sfbgs050.esm",
];

const TOOLS: &[ToolDef] = &[
    ToolDef {
        short_name: Some("SFSE"),
        relative: true,
        exclusive: true,
        default_primary: true,
        ..ToolDef::new("sfse", "Starfield Script Extender", &[SFSE_EXE])
    },
    ToolDef::new("bethini-starfield", "Bethini Pie", &["Bethini.exe"]),
    ToolDef { required_files: &[], ..ToolDef::new("xedit-sf", "SF1Edit", &["SF1Edit64.exe"]) },
    ToolDef::new("creation-kit-sf", "Creation Kit", &["CreationKit.exe"]),
];

// ---------------------------------------------------------------------------
// Stop patterns (`common.ts`, `stopPatterns.ts`)

const DATA_SUBFOLDERS: &[&str] = &[
    "Meshes",
    "Textures",
    "FaceGen",
    "Music",
    "Sound",
    "Sounds",
    "MaxHeights",
    "VIS",
    "Grass",
    "Strings",
    "Materials",
    "LODSettings",
    "Misc",
    "ShadersFX",
    "PlanetData",
    "Space",
    "Terrian",
    "GeoExporter",
    "Noise",
    "Particles",
    "Geometries",
    "Scripts",
    "SFSE",
    "LOD",
    "Video",
    "Interface",
];
const DATA_EXTENSIONS: &[&str] = &[".ba2", ".esm", ".esp", ".esl"];
const TOP_LEVEL_COMPATIBILITY_FOLDERS: &[&str] = &["root", "Starfield", "Starfield root"];
const ROOT_FILE_EXTENSIONS: &[&str] = &[".asi", ".ini", ".exe", ".txt"];

/// The ASI loader's possible names.
const ASI_LOADER_ASSEMBLIES: &[&str] = &[
    "d3d8.dll",
    "d3d9.dll",
    "d3d10.dll",
    "d3d11.dll",
    "d3d12.dll",
    "ddraw.dll",
    "dinput.dll",
    "dinput8.dll",
    "dsound.dll",
    "msacm32.dll",
    "msvfw32.dll",
    "version.dll",
    "wininet.dll",
    "winmm.dll",
    "winhttp.dll",
    "xlive.dll",
    "binkw32.dll",
    "bink2w64.dll",
    "vorbisfile.dll",
    "binkw32hooked.dll",
    "bink2w64hooked.dll",
    "vorbishooked.dll",
];

/// `dirToWordExp`
fn dir_word(input: &str) -> String {
    format!("(^|/){input}(/|$)")
}

/// `extToWordExp`
fn ext_word(ext: &str) -> String {
    format!(r"[^/]*\{ext}$")
}

/// `getStopPatterns`: fomod, the Data files, the Data subfolders, `sfse`.
pub fn stop_patterns() -> Vec<String> {
    let mut out = vec![dir_word("fomod")];
    out.extend(DATA_EXTENSIONS.iter().map(|e| ext_word(e)));
    out.push("fomod/ModuleConfig.xml$".into());
    out.extend(DATA_SUBFOLDERS.iter().map(|d| dir_word(&d.to_lowercase())));
    out.push(dir_word("sfse"));
    out
}

/// `getTopLevelPatterns`: the explicit root folders, the root assemblies and
/// the script extender, root file extensions.
pub fn top_level_patterns() -> Vec<String> {
    let mut out: Vec<String> = TOP_LEVEL_COMPATIBILITY_FOLDERS.iter().map(|d| dir_word(&d.to_lowercase())).collect();
    out.extend(ASI_LOADER_ASSEMBLIES.iter().chain(&["vcruntime140_1.dll", SFSE_EXE]).map(|f| format!("{f}$")));
    out.extend(ROOT_FILE_EXTENSIONS.iter().map(|e| ext_word(e)));
    out
}

fn compile(patterns: Vec<String>) -> Vec<Regex> {
    patterns
        .iter()
        .map(|p| RegexBuilder::new(p).case_insensitive(true).build().expect("valid Starfield pattern"))
        .collect()
}

static DATA_LEVEL: LazyLock<Vec<Regex>> = LazyLock::new(|| compile(stop_patterns()));
static TOP_LEVEL: LazyLock<Vec<Regex>> = LazyLock::new(|| compile(top_level_patterns()));

// ---------------------------------------------------------------------------
// Mod types

fn data_folder(game_dir: &std::path::Path) -> std::path::PathBuf {
    game_dir.join("Data")
}

fn plugins_folder(game_dir: &std::path::Path) -> std::path::PathBuf {
    game_dir.join("Plugins")
}

/// `testDataPath`: data-level files make it a Data folder mod, root-level
/// files a game folder one; anything else goes into Data.
fn is_data_mod(instructions: &[Instruction]) -> bool {
    let destinations: Vec<String> = instructions
        .iter()
        .filter_map(|i| match i {
            Instruction::Copy { destination, .. } => Some(destination.replace('\\', "/")),
            _ => None,
        })
        .collect();
    let any = |patterns: &[Regex]| patterns.iter().any(|re| destinations.iter().any(|d| re.is_match(d)));
    any(&DATA_LEVEL) || !any(&TOP_LEVEL)
}

/// The Gamebryo mod types, plus Starfield's Data folder and ASI plugins.
fn mod_types() -> Vec<ModType> {
    let mut out = vec![
        ModType { id: DATA_MOD_TYPE, priority: 10, target: data_folder, test: Some(is_data_mod) },
        // Only ever set by its installer (upstream's test always fails).
        ModType { id: ASI_MOD_TYPE, priority: 10, target: plugins_folder, test: None },
    ];
    out.extend(gamebryo::mod_types());
    out
}

// ---------------------------------------------------------------------------
// Installers

fn installers() -> Vec<Arc<dyn Installer>> {
    vec![
        Arc::new(SfseInstaller),
        Arc::new(AsiModInstaller),
        Arc::new(DinputInstaller { exe_dir: "" }),
        Arc::new(BasicInstaller::with_patterns(&stop_patterns().iter().map(String::as_str).collect::<Vec<_>>())),
    ]
}

/// `starfield-sfse-installer`: everything at the loader's level and below
/// goes into the game folder.
pub struct SfseInstaller;

impl SfseInstaller {
    fn find(files: &[String]) -> Option<&String> {
        files.iter().find(|f| paths::file_name(f).eq_ignore_ascii_case(SFSE_EXE))
    }
}

impl Installer for SfseInstaller {
    fn id(&self) -> &str {
        "starfield-sfse-installer"
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(if Self::find(files).is_some() { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let loader = Self::find(files).context("sfse_loader.exe not found in the archive")?;
        let parent = &loader[..loader.len() - paths::file_name(loader).len()];
        let mut out: Vec<Instruction> = files
            .iter()
            .filter(|f| !paths::is_dir(f) && paths::starts_with_ci(f, parent))
            .map(|f| Instruction::Copy { source: f.clone(), destination: f[parent.len()..].to_string() })
            .collect();
        // The game folder, always: upstream leaves it to mod type detection,
        // which picks the Data folder when the archive has an `sfse` folder
        // (its sources) and the loader then never starts.
        out.push(Instruction::SetModType(String::new()));
        Ok(out)
    }
}

/// `starfield-asi-mod-installer`: an `.asi` at the top of the archive
/// installs as is into `Plugins`, without any ASI loader DLLs.
pub struct AsiModInstaller;

impl Installer for AsiModInstaller {
    fn id(&self) -> &str {
        "starfield-asi-mod-installer"
    }
    fn priority(&self) -> i32 {
        20
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        // The first `.asi`, which must not be in a folder (a nested one may
        // come with other important files).
        let asi = files.iter().find(|f| extname(f) == ".asi");
        Ok(match asi {
            Some(f) if !f.contains('/') => Supported::yes(),
            _ => Supported::no(),
        })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let mut out: Vec<Instruction> = files
            .iter()
            .filter(|f| !paths::is_dir(f) && !ASI_LOADER_ASSEMBLIES.contains(&paths::file_name(f)))
            .map(|f| Instruction::Copy { source: f.clone(), destination: f.clone() })
            .collect();
        out.push(Instruction::SetModType(ASI_MOD_TYPE.into()));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::games::bethesda::install_and_deploy;
    use crate::games::gamebryo::plugins::{self, tests::plugin};
    use crate::games::{self, DeployContext, DeployedMod, GameSupport};

    #[test]
    fn game_definition() {
        let g = &STARFIELD;
        assert_eq!(games::by_id("starfield").unwrap().name(), "Starfield");
        assert_eq!(games::by_nexus_domain("starfield").unwrap().id(), "starfield");
        assert_eq!(g.store_ids().steam_app_id, Some("1716740"));
        let dir = std::path::Path::new("G");
        assert_eq!(games::mod_root(g, dir), dir);
        assert_eq!(games::mod_type_target(g, DATA_MOD_TYPE, dir), dir.join("Data"));
        assert_eq!(games::mod_type_target(g, ASI_MOD_TYPE, dir), dir.join("Plugins"));
        assert_eq!(games::deployment_roots(g, dir), [dir.to_path_buf(), dir.join("Data"), dir.join("Plugins")]);
        let s = g.game_settings(None).unwrap();
        assert_eq!((s.my_games, s.saves_ini), ("Starfield", None));
        // Upstream matches the names case-sensitively, so the game's own
        // capitalised archives don't match: ported as written.
        assert!(starfield_archives("starfield - textures01.BA2") && starfield_archives("SFBGS003 - sfbgs003 - Main.ba2"));
        assert!(!starfield_archives("Starfield - Textures01.ba2"));
        assert!(!starfield_archives("starfield - textures.bsa") && !starfield_archives("MyMod - Main.ba2"));
        let lg = g.loot.unwrap();
        assert!(!lg.autosort && lg.new_plugins == NewPlugins::EnableAll);
        assert_eq!(g.tools.iter().filter(|t| t.default_primary).map(|t| t.id).collect::<Vec<_>>(), ["sfse"]);
    }

    #[test]
    fn upstream_patterns() {
        let data = stop_patterns();
        assert_eq!(data[0], "(^|/)fomod(/|$)");
        assert_eq!(data[1], r"[^/]*\.ba2$");
        assert!(data.contains(&"(^|/)planetdata(/|$)".to_string()));
        assert_eq!(data.last().unwrap(), "(^|/)sfse(/|$)");
        let top = top_level_patterns();
        assert_eq!(top[2], "(^|/)starfield root(/|$)");
        assert!(top.contains(&"sfse_loader.exe$".to_string()) && top.contains(&r"[^/]*\.asi$".to_string()));
        let copies = |d: &[&str]| -> Vec<Instruction> {
            d.iter().map(|d| Instruction::Copy { source: d.to_string(), destination: d.to_string() }).collect()
        };
        assert!(is_data_mod(&copies(&["textures/a.dds"])));
        assert!(is_data_mod(&copies(&["My.esm", "readme.txt"])), "data level wins");
        assert!(!is_data_mod(&copies(&["readme.txt", "Starfield.ini"])));
        assert!(!is_data_mod(&copies(&["bink2w64.dll"])));
        assert!(is_data_mod(&copies(&["something/else.bin"])), "unknown goes into Data");
    }

    /// Mods land where upstream puts them.
    #[test]
    fn installs_and_deploys() {
        let case = |files: &[&str]| {
            let tmp = tempfile::tempdir().unwrap();
            let out = install_and_deploy(&STARFIELD, tmp.path(), files).unwrap();
            (tmp, out)
        };
        let has = |tmp: &tempfile::TempDir, rel: &str| tmp.path().join("game").join(rel).is_file();

        // A plugin and its archive, wrapped in a folder: into Data.
        let (tmp, (installer, mod_type)) = case(&["Cool Mod/Cool.esm", "Cool Mod/Cool - Main.ba2"]);
        assert_eq!((installer.as_str(), mod_type.as_str()), ("gamebryo-basic", DATA_MOD_TYPE));
        assert!(has(&tmp, "Data/Cool.esm") && has(&tmp, "Data/Cool - Main.ba2"));
        // Packed relative to the game folder: the Data folder isn't doubled.
        let (tmp, (_, mod_type)) = case(&["Data/textures/a.dds", "Data/meshes/b.nif"]);
        assert_eq!(mod_type, DATA_MOD_TYPE);
        assert!(has(&tmp, "Data/textures/a.dds") && has(&tmp, "Data/meshes/b.nif"));
        // SFSE: next to the game's executable.
        let (tmp, (installer, mod_type)) = case(&[
            "sfse_0_2_16/sfse_loader.exe",
            "sfse_0_2_16/sfse_1_14_70.dll",
            "sfse_0_2_16/src/sfse/sfse.cpp",
        ]);
        assert_eq!((installer.as_str(), mod_type.as_str()), ("starfield-sfse-installer", ""));
        assert!(has(&tmp, "sfse_loader.exe") && has(&tmp, "sfse_1_14_70.dll") && !has(&tmp, "Data/sfse_loader.exe"));
        // An SFSE plugin: Data/SFSE/Plugins.
        let (tmp, (_, mod_type)) = case(&["My Plugin/SFSE/Plugins/my.dll"]);
        assert_eq!(mod_type, DATA_MOD_TYPE);
        assert!(has(&tmp, "Data/SFSE/Plugins/my.dll"));
        // An ASI mod: Plugins, without the loader.
        let (tmp, (installer, mod_type)) = case(&["cool.asi", "cool.ini", "bink2w64.dll"]);
        assert_eq!((installer.as_str(), mod_type.as_str()), ("starfield-asi-mod-installer", ASI_MOD_TYPE));
        assert!(has(&tmp, "Plugins/cool.asi") && has(&tmp, "Plugins/cool.ini") && !has(&tmp, "Plugins/bink2w64.dll"));
        // A root-only mod (an INI tweak): the game folder.
        let (tmp, (_, mod_type)) = case(&["root/StarfieldCustom.ini"]);
        assert_eq!(mod_type, "");
        assert!(has(&tmp, "root/StarfieldCustom.ini") || has(&tmp, "StarfieldCustom.ini"));
    }

    /// New plugins are enabled, even several from one mod; no auto sort.
    #[test]
    fn plugins_of_data_folder_mods() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        let local = tmp.path().join("local");
        fs::create_dir_all(&local).unwrap();
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("Starfield.exe"), b"").unwrap();
        plugin(&game_dir.join("Data/Starfield.esm"), true);
        let staging = tmp.path().join("staging/multi");
        for p in ["One.esm", "Two.esp"] {
            plugin(&staging.join(p), p.ends_with(".esm"));
            plugin(&game_dir.join("Data").join(p), p.ends_with(".esm"));
        }
        let mods = [DeployedMod { id: "multi", name: "Multi", mod_type: DATA_MOD_TYPE, staging: &staging }];
        let app = tmp.path().join("app");
        let ctx = DeployContext { sort_plugins: true, plugin_list_dir: Some(&local), ..DeployContext::simple(&game_dir, &mods, &app) };
        let out = STARFIELD.after_deploy(&ctx).unwrap();
        assert!(out.warnings.is_empty() && out.notices.is_empty(), "{out:?}");
        let lg = STARFIELD.loot.unwrap();
        let rows = plugins::list(&lg, &game_dir, Some(&local), &Default::default()).unwrap();
        let enabled: Vec<&str> = rows.iter().filter(|r| r.enabled).map(|r| r.name.as_str()).collect();
        assert_eq!(enabled, ["Starfield.esm", "One.esm", "Two.esp"]);
        assert!(rows[0].native);
        assert!(local.join("Plugins.txt").is_file());
    }
}
