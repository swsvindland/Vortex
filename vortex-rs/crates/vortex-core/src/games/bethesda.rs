//! The Bethesda games upstream bundles besides Skyrim SE (`skyrimse.rs`) and
//! Starfield (`starfield.rs`), one table each: `game-skyrim`, `game-skyrimvr`,
//! `game-enderal`, `game-nehrim`, `game-fallout3`, `game-falloutnv`,
//! `game-fallout4`, `game-fallout4vr`, `game-oblivion`, `game-morrowind`,
//! and Enderal Special Edition (the community extension
//! `Pickysaurus/vortex-game-enderal-se`, which upstream's shared tables
//! already know as `enderalspecialedition`). Each table also carries the
//! game's rows from the shared extensions: plugin management and LOOT,
//! `local-gamesettings`, `gamebryo-savegame-management`,
//! `gamebryo-archive-invalidation`, `script-extender-installer` and the
//! stop patterns of `installer_fomod_shared`.
//!
//! Store lookups come first, then the Bethesda registry entry (upstream
//! tries the registry first for Skyrim, Enderal and Fallout 4 VR; the folder
//! is the same, and a store hit also knows its store).
//!
//! Not ported: the language notice for Epic and Xbox copies, the Xbox
//! language folders of Morrowind and Oblivion,
//! `fallout3ng.exe` as Fallout 3's executable, the ESL-support notice of the
//! VR games, Morrowind's collection load order, upstream's misconfigured-
//! script-extender tests.

use std::sync::Arc;

use anyhow::Result;

use super::gamebryo::game::{BethesdaGame, SettingsDef, Source};
use super::gamebryo::{self, LootGame, NewPlugins};
use crate::game_settings::{Invalidation, extname};
use crate::games::{GameSupport, ToolDef};
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};

/// Every game here, Skyrim LE first (after Skyrim SE in `games::all`, so
/// a `skyrimspecialedition` or `fallout4` download finds the flat game first).
pub fn all() -> Vec<Arc<dyn GameSupport>> {
    vec![
        Arc::new(SKYRIM),
        Arc::new(SKYRIM_VR),
        Arc::new(ENDERAL),
        Arc::new(ENDERAL_SE),
        Arc::new(FALLOUT4),
        Arc::new(FALLOUT4_VR),
        Arc::new(FALLOUT3),
        Arc::new(FALLOUT_NV),
        Arc::new(OBLIVION),
        Arc::new(NEHRIM),
        Arc::new(MORROWIND),
        Arc::new(super::starfield::STARFIELD),
    ]
}

const fn registry(key: &'static str) -> Source {
    Source::bethesda(key)
}

// ---------------------------------------------------------------------------
// Installers only some of these games have.

/// `skyvr-esl-enabler` / `fallout4vr-esl-enabler`: the mod that lets the VR
/// games load light plugins. Upstream swaps each file's first folder for
/// `Data` and deploys it into the game folder.
pub struct EslEnablerInstaller {
    pub id: &'static str,
    pub library: &'static str,
}

impl Installer for EslEnablerInstaller {
    fn id(&self) -> &str {
        self.id
    }
    fn priority(&self) -> i32 {
        10
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let lib = self.library.to_lowercase();
        Ok(if files.iter().any(|f| f.to_lowercase().ends_with(&lib)) { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let mut out: Vec<Instruction> = files
            .iter()
            .filter(|f| !paths::is_dir(f) && !extname(paths::file_name(f)).is_empty())
            .map(|f| {
                let rest = f.split_once('/').map(|(_, rest)| rest);
                let destination = match rest {
                    Some(rest) => format!("Data/{rest}"),
                    None => "Data".to_string(),
                };
                Instruction::Copy { source: f.clone(), destination }
            })
            .collect();
        // Upstream: "Remove this once the mod type conflict issue is resolved".
        out.push(Instruction::SetModType("dinput".into()));
        out.push(Instruction::Attribute { key: "eslEnabler".into(), value: true.into() });
        Ok(out)
    }
}

/// `falloutnv-4gb-patch`: the 4GB patcher's exe at the top of the archive
/// installs everything as is into the game folder.
pub struct FourGbPatchInstaller;

const PATCH_4GB_EXECUTABLES: &[&str] = &["FNVpatch.exe", "FalloutNVpatch.exe", "Patcher.exe"];

impl Installer for FourGbPatchInstaller {
    fn id(&self) -> &str {
        "falloutnv-4gb-patch"
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let fomod = files.iter().any(|f| f.to_lowercase().ends_with("fomod/moduleconfig.xml"));
        let patcher = files.iter().any(|f| PATCH_4GB_EXECUTABLES.iter().any(|e| f.eq_ignore_ascii_case(e)));
        Ok(if patcher && !fomod { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let mut out: Vec<Instruction> = files
            .iter()
            .filter(|f| !paths::is_dir(f))
            .map(|f| Instruction::Copy { source: f.clone(), destination: f.clone() })
            .collect();
        out.push(Instruction::Attribute { key: "is4GBPatcher".into(), value: true.into() });
        out.push(Instruction::SetModType("dinput".into()));
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// Tools shared by several games.

const WRYE_BASH: ToolDef = ToolDef::new("WryeBash", "Wrye Bash", &["Wrye Bash.exe"]);
const FNIS: ToolDef =
    ToolDef { short_name: Some("FNIS"), relative: true, ..ToolDef::new("FNIS", "Fores New Idles in Skyrim", &["GenerateFNISForUsers.exe"]) };

/// A script extender's loader in the game folder, Play's default target.
const fn script_extender(id: &'static str, name: &'static str, short: &'static str, exe: &'static [&'static str]) -> ToolDef {
    ToolDef { short_name: Some(short), relative: true, exclusive: true, default_primary: true, ..ToolDef::new(id, name, exe) }
}

// ---------------------------------------------------------------------------
// Skyrim (`game-skyrim`)

const SKYRIM_BODYSLIDE: &str = "Data/CalienteTools/BodySlide/BodySlide.exe";

pub const SKYRIM: BethesdaGame = BethesdaGame {
    id: "skyrim",
    name: "Skyrim",
    nexus_domain: "skyrim",
    sources: &[Source::Steam("72850"), registry("Software\\Wow6432Node\\Bethesda Softworks\\skyrim")],
    epic_language_folders: &[],
    required_files: &["TESV.exe"],
    executable: "TESV.exe",
    mod_path: "Data",
    installers: || gamebryo::installers(Some("skse_loader.exe"), &["skse", "SkyProc Patchers"]),
    mod_types: gamebryo::mod_types,
    tools: &[
        ToolDef::new("TES5Edit", "TES5Edit", &["TES5Edit.exe"]),
        WRYE_BASH,
        FNIS,
        ToolDef {
            required_files: &["skse_loader.exe", "TESV.exe"],
            ..script_extender("skse", "Skyrim Script Extender", "SKSE", &["skse_loader.exe"])
        },
        ToolDef {
            required_files: &[SKYRIM_BODYSLIDE],
            relative: true,
            ..ToolDef::new("bodyslide", "BodySlide", &["Data/CalienteTools/BodySlide/BodySlide x64.exe", SKYRIM_BODYSLIDE])
        },
    ],
    environment: &[("SteamAPPId", "72850")],
    epic_launcher: false,
    loot: Some(LootGame {
        natives: &["Skyrim.esm", "Update.esm"],
        ..LootGame::new(libloot::GameType::Skyrim, loadorder::GameId::Skyrim, "skyrim", "Skyrim.esm")
    }),
    settings: Some(SettingsDef {
        my_games: "Skyrim",
        my_games_gog: "",
        my_games_epic: "",
        files: &[("Skyrim.ini", false), ("SkyrimPrefs.ini", false)],
        saves_ini: Some("Skyrim.ini"),
        saves_prefix: "",
        invalidation: Some(Invalidation { ini: "Skyrim.ini", archives: skyrim_le_archives, date: (2008, 11, 1) }),
    }),
    version_suffix: "",
};

fn skyrim_le_archives(name: &str) -> bool {
    let l = name.to_lowercase();
    extname(&l) == ".bsa"
        && ["skyrim - ", "hearthfires", "dragonborn", "highrestexturepack"].iter().any(|p| l.starts_with(p))
}

// ---------------------------------------------------------------------------
// Skyrim VR (`game-skyrimvr`)

pub const SKYRIM_VR: BethesdaGame = BethesdaGame {
    id: "skyrimvr",
    name: "Skyrim VR",
    // Its mods are Skyrim SE's (upstream `nexusPageId`).
    nexus_domain: "skyrimspecialedition",
    sources: &[Source::Steam("611670"), registry("Software\\Wow6432Node\\Bethesda Softworks\\Skyrim VR")],
    epic_language_folders: &[],
    required_files: &["SkyrimVR.exe"],
    executable: "SkyrimVR.exe",
    mod_path: "Data",
    installers: || {
        let mut out: Vec<Arc<dyn Installer>> =
            vec![Arc::new(EslEnablerInstaller { id: "skyvr-esl-enabler", library: "skyrimvresl.dll" })];
        out.extend(gamebryo::installers(Some("sksevr_loader.exe"), &["skse"]));
        out
    },
    mod_types: gamebryo::mod_types,
    tools: &[
        ToolDef::new("TES5VREdit", "TES5VREdit", &["TES5VREdit.exe"]),
        FNIS,
        ToolDef {
            required_files: &["sksevr_loader.exe", "SkyrimVR.exe"],
            ..script_extender("sksevr", "Skyrim Script Extender VR", "SKSEVR", &["sksevr_loader.exe"])
        },
    ],
    environment: &[("SteamAPPId", "611670")],
    epic_launcher: false,
    // LOOT sorts it with Skyrim SE's masterlist (upstream `autosort.ts`).
    loot: Some(LootGame::new(libloot::GameType::SkyrimVR, loadorder::GameId::SkyrimVR, "skyrimse", "Skyrim.esm")),
    settings: Some(SettingsDef {
        my_games: "Skyrim VR",
        my_games_gog: "",
        my_games_epic: "",
        // SkyrimVR.ini is the user's own file (made on the first bake, as
        // upstream's `ini_prep` does), and gets Vortex's settings.
        files: &[("Skyrim.ini", false), ("SkyrimVR.ini", true), ("SkyrimPrefs.ini", false)],
        saves_ini: Some("SkyrimVR.ini"),
        saves_prefix: "",
        invalidation: Some(Invalidation { ini: "SkyrimVR.ini", archives: super::skyrimse::skyrim_archives, date: (2008, 11, 1) }),
    }),
    version_suffix: "-VR",
};

// ---------------------------------------------------------------------------
// Enderal (`game-enderal`), a total conversion of Skyrim

pub const ENDERAL: BethesdaGame = BethesdaGame {
    id: "enderal",
    name: "Enderal",
    nexus_domain: "enderal",
    sources: &[
        Source::Steam("933480"),
        Source::Registry { current_user: true, key: "Software\\SureAI\\Enderal", value: "Install_Path" },
    ],
    epic_language_folders: &[],
    required_files: &["Enderal Launcher.exe", "TESV.exe"],
    executable: "Enderal Launcher.exe",
    mod_path: "Data",
    // No script extender installer upstream; Skyrim's stop patterns.
    installers: || gamebryo::installers(None, &["skse", "SkyProc Patchers"]),
    mod_types: gamebryo::mod_types,
    tools: &[
        ToolDef::new("TES5Edit", "TES5Edit", &["TES5Edit.exe"]),
        WRYE_BASH,
        FNIS,
        ToolDef { default_primary: false, ..script_extender("skse", "Skyrim Script Extender", "SKSE", &["skse_loader.exe"]) },
    ],
    environment: &[("SteamAPPId", "933480")],
    epic_launcher: false,
    // libloadorder knows Enderal by its launcher (plugins.txt in `%LOCALAPPDATA%\enderal`).
    loot: Some(LootGame {
        natives: &["Skyrim.esm"],
        ..LootGame::new(libloot::GameType::Skyrim, loadorder::GameId::Skyrim, "enderal", "Skyrim.esm")
    }),
    settings: Some(SettingsDef {
        my_games: "Enderal",
        my_games_gog: "",
        my_games_epic: "",
        files: &[("Enderal.ini", false), ("EnderalPrefs.ini", false)],
        saves_ini: Some("Enderal.ini"),
        saves_prefix: "..\\Enderal\\",
        invalidation: Some(Invalidation { ini: "Enderal.ini", archives: enderal_archives, date: (2008, 11, 1) }),
    }),
    version_suffix: "",
};

/// As upstream wrote it: the name is lowercased before it is compared with
/// `E - ` and `L - `, so only `skyrim - *.bsa` ever matches.
fn enderal_archives(name: &str) -> bool {
    let l = name.to_lowercase();
    extname(&l) == ".bsa" && (l.starts_with("skyrim - ") || l.starts_with("E - ") || l.starts_with("L - "))
}

// ---------------------------------------------------------------------------
// Enderal Special Edition (community extension `game-enderalse`)

pub const ENDERAL_SE: BethesdaGame = BethesdaGame {
    id: "enderalspecialedition",
    name: "Enderal Special Edition",
    nexus_domain: "enderalspecialedition",
    sources: &[Source::Steam("976620")],
    epic_language_folders: &[],
    required_files: &["SkyrimSE.exe"],
    executable: "SkyrimSE.exe",
    mod_path: "Data",
    // Skyrim SE's stop patterns; no script extender installer upstream.
    installers: || gamebryo::installers(None, &["skse"]),
    mod_types: gamebryo::mod_types,
    tools: &[
        ToolDef {
            required_files: &["skse64_loader.exe", "SkyrimSE.exe"],
            ..script_extender("skse64-enderal", "Skyrim Script Extender 64", "SKSE64", &["skse64_loader.exe"])
        },
        ToolDef { relative: true, exclusive: true, ..ToolDef::new("enderal-se-launcher", "Launcher", &["Enderal Launcher.exe"]) },
    ],
    environment: &[],
    epic_launcher: false,
    loot: Some(LootGame::new(libloot::GameType::SkyrimSE, loadorder::GameId::SkyrimSE, "enderal", "Skyrim.esm")),
    settings: Some(SettingsDef {
        my_games: "Enderal Special Edition",
        my_games_gog: "Enderal Special Edition GOG",
        my_games_epic: "",
        files: &[("Enderal.ini", false), ("EnderalPrefs.ini", false)],
        saves_ini: Some("Enderal.ini"),
        saves_prefix: "..\\Enderal Special Edition\\",
        // Not in upstream's archive invalidation table.
        invalidation: None,
    }),
    version_suffix: "",
};

// ---------------------------------------------------------------------------
// Fallout 4 (`game-fallout4`)

const FO4_BODYSLIDE: &str = "Data/Tools/BodySlide/BodySlide.exe";

pub const FALLOUT4: BethesdaGame = BethesdaGame {
    id: "fallout4",
    name: "Fallout 4",
    nexus_domain: "fallout4",
    // GOG is preferred (`prefer: 0`), then Steam, Epic, the registry.
    sources: &[
        Source::Gog("1998527297"),
        Source::Steam("377160"),
        Source::Xbox("BethesdaSoftworks.Fallout4-PC"),
        Source::Epic("61d52ce4d09d41e48800c22784d13ae8"),
        registry("Software\\Wow6432Node\\Bethesda Softworks\\Fallout4"),
    ],
    epic_language_folders: &[],
    required_files: &["Fallout4.exe"],
    executable: "Fallout4.exe",
    mod_path: "Data",
    installers: || gamebryo::installers(Some("f4se_loader.exe"), &["f4se"]),
    mod_types: gamebryo::mod_types,
    tools: &[
        ToolDef::new("FO4Edit", "FO4Edit", &["FO4Edit.exe"]),
        WRYE_BASH,
        ToolDef {
            required_files: &["f4se_loader.exe", "Fallout4.exe"],
            ..script_extender("f4se", "Fallout 4 Script Extender", "F4SE", &["f4se_loader.exe"])
        },
        ToolDef {
            required_files: &[FO4_BODYSLIDE],
            relative: true,
            ..ToolDef::new("bodyslide", "BodySlide", &["Data/Tools/BodySlide/BodySlide x64.exe", FO4_BODYSLIDE])
        },
    ],
    environment: &[
        ("SteamAPPId", "377160"),
        ("GogAPPId", "1998527297"),
        ("XboxAPPId", "BethesdaSoftworks.Fallout4-PC"),
        ("EpicAPPId", "61d52ce4d09d41e48800c22784d13ae8"),
    ],
    epic_launcher: true,
    loot: Some(LootGame::new(libloot::GameType::Fallout4, loadorder::GameId::Fallout4, "fallout4", "Fallout4.esm")),
    settings: Some(SettingsDef {
        my_games: "Fallout4",
        my_games_gog: "",
        my_games_epic: "Fallout4 EPIC",
        files: &[("Fallout4.ini", false), ("Fallout4Prefs.ini", false), ("Fallout4Custom.ini", true)],
        saves_ini: Some("Fallout4Custom.ini"),
        saves_prefix: "",
        invalidation: Some(Invalidation { ini: "Fallout4.ini", archives: fallout4_archives, date: (2008, 11, 1) }),
    }),
    version_suffix: "",
};

fn fallout4_archives(name: &str) -> bool {
    let l = name.to_lowercase();
    extname(&l) == ".ba2"
        && ["fallout4 - ", "dlccoast - ", "dlcrobot - ", "dlcworkshop", "dlcnukaworld - "].iter().any(|p| l.starts_with(p))
}

// ---------------------------------------------------------------------------
// Fallout 4 VR (`game-fallout4vr`)

pub const FALLOUT4_VR: BethesdaGame = BethesdaGame {
    id: "fallout4vr",
    name: "Fallout 4 VR",
    // Its mods are Fallout 4's (upstream `nexusPageId`).
    nexus_domain: "fallout4",
    sources: &[Source::Steam("611660"), registry("Software\\Wow6432Node\\Bethesda Softworks\\Fallout 4 VR")],
    epic_language_folders: &[],
    required_files: &["Fallout4VR.exe"],
    executable: "Fallout4VR.exe",
    mod_path: "Data",
    installers: || {
        let mut out: Vec<Arc<dyn Installer>> =
            vec![Arc::new(EslEnablerInstaller { id: "fallout4vr-esl-enabler", library: "Daytripper4.dll" })];
        out.extend(gamebryo::installers(Some("f4sevr_loader.exe"), &["f4se"]));
        out
    },
    mod_types: gamebryo::mod_types,
    tools: &[
        ToolDef::new("FO4VREdit", "FO4VREdit", &["FO4VREdit.exe"]),
        // Not `relative` upstream: set by hand.
        ToolDef { default_primary: true, ..ToolDef::new("F4SEVR", "F4SE VR", &["f4sevr_loader.exe"]) },
    ],
    environment: &[("SteamAPPId", "611660")],
    epic_launcher: false,
    // LOOT sorts it with Fallout 4's masterlist (upstream `autosort.ts`).
    loot: Some(LootGame::new(libloot::GameType::Fallout4VR, loadorder::GameId::Fallout4VR, "fallout4", "Fallout4.esm")),
    settings: Some(SettingsDef {
        my_games: "Fallout4VR",
        my_games_gog: "",
        my_games_epic: "",
        // Fallout4Custom.ini holds Vortex's settings and is made on the
        // first bake when missing (upstream's `ini_prep`).
        files: &[("Fallout4Custom.ini", true), ("Fallout4Prefs.ini", false)],
        saves_ini: Some("Fallout4Custom.ini"),
        saves_prefix: "",
        invalidation: Some(Invalidation { ini: "Fallout4Custom.ini", archives: fallout4vr_archives, date: (2008, 11, 1) }),
    }),
    version_suffix: "-VR",
};

fn fallout4vr_archives(name: &str) -> bool {
    (name.starts_with("Fallout4 - ") || name.starts_with("Fallout4_VR - ")) && extname(name).eq_ignore_ascii_case(".ba2")
}

// ---------------------------------------------------------------------------
// Fallout 3 (`game-fallout3`)

pub const FALLOUT3: BethesdaGame = BethesdaGame {
    id: "fallout3",
    name: "Fallout 3",
    nexus_domain: "fallout3",
    sources: &[
        Source::Steam("22300"),
        Source::Steam("22370"),
        Source::Xbox("BethesdaSoftworks.Fallout3"),
        Source::Gog("1454315831"),
        Source::Epic("adeae8bbfc94427db57c7dfecce3f1d4"),
        registry("Software\\Wow6432Node\\Bethesda Softworks\\Fallout3"),
    ],
    // Upstream always takes the English folder of an Epic copy.
    epic_language_folders: &["Fallout 3 GOTY English"],
    required_files: &["Data/fallout3.esm"],
    executable: "Fallout3.exe",
    mod_path: "Data",
    installers: || gamebryo::installers(Some("fose_loader.exe"), &["fose"]),
    mod_types: gamebryo::mod_types,
    tools: &[
        ToolDef::new("FO3Edit", "FO3Edit", &["FO3Edit.exe"]),
        WRYE_BASH,
        ToolDef {
            required_files: &["fose_loader.exe", "Data/fallout3.esm"],
            ..script_extender("fose", "Fallout Script Extender", "FOSE", &["fose_loader.exe"])
        },
    ],
    environment: &[("SteamAPPId", "22300")],
    epic_launcher: true,
    loot: Some(LootGame {
        natives: &["Fallout3.esm"],
        ..LootGame::new(libloot::GameType::Fallout3, loadorder::GameId::Fallout3, "fallout3", "Fallout3.esm")
    }),
    settings: Some(SettingsDef {
        my_games: "Fallout3",
        my_games_gog: "",
        my_games_epic: "",
        files: &[("Fallout.ini", false), ("FalloutPrefs.ini", false), ("FalloutCustom.ini", true)],
        saves_ini: Some("Fallout.ini"),
        saves_prefix: "",
        invalidation: Some(Invalidation { ini: "Fallout.ini", archives: fallout3_archives, date: (2006, 2, 1) }),
    }),
    version_suffix: "",
};

fn fallout3_archives(name: &str) -> bool {
    extname(name) == ".bsa"
        && ["Fallout - ", "BrokenSteel - ", "Anchorage - ", "PointLookout - ", "Zeta - ", "ThePitt - "]
            .iter()
            .any(|p| name.starts_with(p))
}

// ---------------------------------------------------------------------------
// Fallout: New Vegas (`game-falloutnv`)

pub const FALLOUT_NV: BethesdaGame = BethesdaGame {
    id: "falloutnv",
    name: "Fallout: New Vegas",
    nexus_domain: "newvegas",
    sources: &[
        Source::Steam("22380"),
        Source::Steam("22490"),
        Source::Xbox("BethesdaSoftworks.FalloutNewVegas"),
        Source::Gog("1454587428"),
        Source::Epic("5daeb974a22a435988892319b3a4f476"),
        registry("Software\\Wow6432Node\\Bethesda Softworks\\falloutnv"),
    ],
    // English when there, else the first language there is.
    epic_language_folders: &[
        "Fallout New Vegas English",
        "Fallout New Vegas French",
        "Fallout New Vegas German",
        "Fallout New Vegas Italian",
        "Fallout New Vegas Spanish",
    ],
    required_files: &["FalloutNV.exe"],
    executable: "FalloutNV.exe",
    mod_path: "Data",
    installers: || {
        let mut out: Vec<Arc<dyn Installer>> = vec![Arc::new(FourGbPatchInstaller)];
        out.extend(gamebryo::installers(Some("nvse_loader.exe"), &["nvse"]));
        out
    },
    mod_types: gamebryo::mod_types,
    tools: &[
        ToolDef::new("FNVEdit", "FNVEdit", &["FNVEdit.exe"]),
        WRYE_BASH,
        ToolDef {
            required_files: &["nvse_loader.exe", "FalloutNV.exe"],
            ..script_extender("nvse", "New Vegas Script Extender", "NVSE", &["nvse_loader.exe"])
        },
    ],
    environment: &[("SteamAPPId", "22380")],
    epic_launcher: true,
    loot: Some(LootGame {
        natives: &["FalloutNV.esm"],
        ..LootGame::new(libloot::GameType::FalloutNV, loadorder::GameId::FalloutNV, "falloutnv", "FalloutNV.esm")
    }),
    settings: Some(SettingsDef {
        my_games: "FalloutNV",
        my_games_gog: "",
        my_games_epic: "",
        files: &[("Fallout.ini", false), ("FalloutPrefs.ini", false), ("FalloutCustom.ini", true)],
        saves_ini: Some("Fallout.ini"),
        saves_prefix: "",
        invalidation: Some(Invalidation { ini: "Fallout.ini", archives: falloutnv_archives, date: (2006, 2, 1) }),
    }),
    version_suffix: "",
};

fn falloutnv_archives(name: &str) -> bool {
    extname(name) == ".bsa"
        && [
            "Fallout - ",
            "DeadMoney -",
            "HonestHearts - ",
            "OldWorldBlues - ",
            "LonesomeRoad - ",
            "CaravanPack - ",
            "ClassicPack - ",
            "MercenaryPack - ",
            "TribalPack - ",
            "GunRunnersArsenal - ",
        ]
        .iter()
        .any(|p| name.starts_with(p))
}

// ---------------------------------------------------------------------------
// Oblivion (`game-oblivion`)

pub const OBLIVION: BethesdaGame = BethesdaGame {
    id: "oblivion",
    name: "Oblivion",
    nexus_domain: "oblivion",
    sources: &[
        Source::Steam("22330"),
        Source::Steam("900883"),
        Source::Xbox("BethesdaSoftworks.TESOblivion-PC"),
        Source::Gog("1458058109"),
        registry("Software\\Wow6432Node\\Bethesda Softworks\\oblivion"),
    ],
    epic_language_folders: &[],
    required_files: &["Oblivion.exe"],
    executable: "Oblivion.exe",
    mod_path: "Data",
    installers: || gamebryo::installers(Some("obse_loader.exe"), &["obse"]),
    mod_types: gamebryo::mod_types,
    tools: &[
        ToolDef::new("TES4Edit", "TES4Edit", &["TES4Edit.exe"]),
        WRYE_BASH,
        ToolDef { default_primary: false, ..script_extender("obse", "Oblivion Script Extender", "OBSE", &["obse_loader.exe"]) },
    ],
    environment: &[("SteamAPPId", "22330")],
    epic_launcher: false,
    loot: Some(LootGame {
        natives: &["Oblivion.esm"],
        ..LootGame::new(libloot::GameType::Oblivion, loadorder::GameId::Oblivion, "oblivion", "Oblivion.esm")
    }),
    settings: Some(SettingsDef {
        my_games: "Oblivion",
        my_games_gog: "",
        my_games_epic: "",
        files: &[("Oblivion.ini", false)],
        saves_ini: Some("Oblivion.ini"),
        saves_prefix: "",
        invalidation: Some(Invalidation { ini: "Oblivion.ini", archives: oblivion_archives, date: (2006, 2, 1) }),
    }),
    version_suffix: "",
};

fn oblivion_archives(name: &str) -> bool {
    extname(name) == ".bsa" && ["Oblivion - ", "DLC", "Knights"].iter().any(|p| name.starts_with(p))
}

// ---------------------------------------------------------------------------
// Nehrim (`game-nehrim`), a total conversion of Oblivion

pub const NEHRIM: BethesdaGame = BethesdaGame {
    id: "nehrim",
    name: "Nehrim: At Fate's Edge",
    nexus_domain: "nehrim",
    // Upstream looks for Nehrim's app and then returns Oblivion's folder,
    // which never has the launcher; Nehrim's own folder is the game.
    sources: &[Source::Steam("1014940")],
    epic_language_folders: &[],
    required_files: &["NehrimLauncher.exe", "Oblivion.exe"],
    executable: "Oblivion.exe",
    mod_path: "Data",
    // Oblivion's stop patterns; no script extender installer or plugin
    // management upstream.
    installers: || gamebryo::installers(None, &["obse"]),
    mod_types: gamebryo::mod_types,
    tools: &[ToolDef { relative: true, exclusive: true, ..ToolDef::new("nehrim-launcher", "Nehrim Launcher", &["NehrimLauncher.exe"]) }],
    environment: &[("SteamAPPId", "22330")],
    epic_launcher: false,
    loot: None,
    settings: None,
    version_suffix: "",
};

// ---------------------------------------------------------------------------
// Morrowind (`game-morrowind`, `morrowind-plugin-management`)

pub const MORROWIND: BethesdaGame = BethesdaGame {
    id: "morrowind",
    name: "Morrowind",
    nexus_domain: "morrowind",
    sources: &[
        Source::Steam("22320"),
        Source::Xbox("BethesdaSoftworks.TESMorrowind-PC"),
        Source::Gog("1435828767"),
        registry("Software\\Wow6432Node\\Bethesda Softworks\\Morrowind"),
    ],
    epic_language_folders: &[],
    required_files: &["Morrowind.exe"],
    executable: "Morrowind.exe",
    mod_path: "Data Files",
    installers: || gamebryo::installers(None, &["mwse"]),
    mod_types: gamebryo::mod_types,
    tools: &[
        ToolDef { required_files: &[], ..ToolDef::new("tes3edit", "TES3Edit", &["TES3Edit.exe"]) },
        ToolDef {
            relative: true,
            exclusive: true,
            ..ToolDef::new("mw-construction-set", "Construction Set", &["TES Construction Set.exe"])
        },
    ],
    environment: &[("SteamAPPId", "22320")],
    epic_launcher: false,
    // The plugin list is Morrowind.ini's `[Game Files]`, the order the
    // plugins' dates. Upstream shows it as a load order: new plugins start
    // off and nothing sorts on its own.
    loot: Some(LootGame {
        autosort: false,
        new_plugins: NewPlugins::Leave,
        ..LootGame::new(libloot::GameType::Morrowind, loadorder::GameId::Morrowind, "morrowind", "Morrowind.esm")
    }),
    // Its INI is in the game folder and holds the plugin list: no baking.
    settings: None,
    version_suffix: "",
};

/// A game's tables, for the per-game tests.
#[cfg(test)]
pub(crate) fn tables() -> Vec<&'static BethesdaGame> {
    vec![
        &super::skyrimse::SkyrimSE,
        &SKYRIM,
        &SKYRIM_VR,
        &ENDERAL,
        &ENDERAL_SE,
        &FALLOUT4,
        &FALLOUT4_VR,
        &FALLOUT3,
        &FALLOUT_NV,
        &OBLIVION,
        &NEHRIM,
        &MORROWIND,
        &super::starfield::STARFIELD,
    ]
}

/// Copy `files` (relative paths) into an "archive" folder: each file holds its own name.
#[cfg(test)]
pub(crate) fn write_archive(dir: &std::path::Path, files: &[&str]) {
    for f in files {
        let p = dir.join(f);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, f).unwrap();
    }
}

/// Install an archive for `game` through the real pipeline and deploy it.
/// Returns the installer and mod type used.
#[cfg(test)]
pub(crate) fn install_and_deploy(game: &dyn GameSupport, root: &std::path::Path, files: &[&str]) -> Result<(String, String)> {
    use anyhow::Context as _;
    let src = root.join("src");
    write_archive(&src, files);
    let game_dir = root.join("game");
    std::fs::create_dir_all(&game_dir)?;
    let staging = root.join("staging");
    let req = crate::install::pipeline::InstallRequest {
        archive: &src,
        game,
        game_dir: &game_dir,
        staging_root: &staging,
        folder: "m",
        mod_name: "M",
        choices: None,
        file_list: None,
        unattended: true,
        prompt: None,
        nexus_mod_id: None,
    };
    let out = crate::install::pipeline::install(&req).context("install")?;
    let mut m = crate::state::ModEntry::new_for_test("m");
    m.mod_type = out.mod_type.clone();
    let mods = std::collections::BTreeMap::from([("m".to_string(), m)]);
    crate::deploy::deploy(game, &game_dir, &staging, &mods, &root.join("deployment.json")).context("deploy")?;
    Ok((out.installer, out.mod_type))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::game_settings;
    use crate::games::gamebryo::plugins::{self, tests::plugin_for};
    use crate::games::{self, DeployContext, DeployedMod};
    use crate::gamestore::Store;

    #[test]
    fn every_game_is_registered_once() {
        let ids: Vec<&str> = tables().iter().map(|g| g.id).collect();
        for id in &ids {
            assert_eq!(games::by_id(id).map(|g| g.id()), Some(*id), "{id}");
        }
        let mut unique = ids.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), ids.len());
        // Shared Nexus domains find the flat game.
        assert_eq!(games::by_nexus_domain("skyrimspecialedition").unwrap().id(), "skyrimse");
        assert_eq!(games::by_nexus_domain("fallout4").unwrap().id(), "fallout4");
        assert_eq!(games::by_nexus_domain("newvegas").unwrap().id(), "falloutnv");
        assert_eq!(games::by_nexus_domain("enderalspecialedition").unwrap().id(), "enderalspecialedition");
        for g in tables() {
            // Every game has tools and something to recognise its folder by.
            assert!(!g.tools.is_empty(), "{}", g.id);
            assert!(g.required_files.iter().all(|f| !f.is_empty()));
        }
    }

    /// The tables against upstream's: stores, files, settings and LOOT.
    #[test]
    fn tables_match_upstream() {
        let ids = |g: &BethesdaGame| {
            let s = g.store_ids();
            (s.steam_app_id, s.gog_id, s.epic_app_name)
        };
        assert_eq!(ids(&SKYRIM), (Some("72850"), None, None));
        assert_eq!(ids(&FALLOUT3), (Some("22300"), Some("1454315831"), Some("adeae8bbfc94427db57c7dfecce3f1d4")));
        assert_eq!(ids(&FALLOUT_NV), (Some("22380"), Some("1454587428"), Some("5daeb974a22a435988892319b3a4f476")));
        assert_eq!(ids(&FALLOUT4), (Some("377160"), Some("1998527297"), Some("61d52ce4d09d41e48800c22784d13ae8")));
        assert_eq!(ids(&OBLIVION), (Some("22330"), Some("1458058109"), None));
        assert_eq!(ids(&MORROWIND), (Some("22320"), Some("1435828767"), None));
        assert_eq!(ids(&ENDERAL_SE), (Some("976620"), None, None));

        // Launchers: Epic copies of Skyrim SE and the Fallouts.
        for (g, epic) in [(&FALLOUT3, true), (&FALLOUT_NV, true), (&FALLOUT4, true), (&OBLIVION, false), (&SKYRIM, false)] {
            assert_eq!(g.requires_launcher(&Store::Epic), epic, "{}", g.id);
            assert!(!g.requires_launcher(&Store::Steam));
        }

        // Where mods go.
        let dir = Path::new("G");
        assert_eq!(games::mod_root(&MORROWIND, dir), dir.join("Data Files"));
        for g in [&SKYRIM, &FALLOUT3, &OBLIVION, &NEHRIM, &FALLOUT4_VR] {
            assert_eq!(games::mod_root(g, dir), dir.join("Data"), "{}", g.id);
            assert_eq!(games::mod_type_target(g, "dinput", dir), dir);
        }

        // INIs, saves and archive invalidation (upstream's tables).
        let s = |g: &BethesdaGame, store: Option<Store>| g.game_settings(store.as_ref()).unwrap();
        let inv = |g: &BethesdaGame| s(g, None).invalidation.map(|i| (i.ini, i.date));
        assert_eq!(s(&FALLOUT4, Some(Store::Epic)).my_games, "Fallout4 EPIC");
        assert_eq!(s(&FALLOUT4, Some(Store::Gog)).my_games, "Fallout4");
        assert_eq!(s(&FALLOUT4, None).saves_ini, Some("Fallout4Custom.ini"));
        assert_eq!(inv(&FALLOUT4), Some(("Fallout4.ini", (2008, 11, 1))));
        assert_eq!(s(&FALLOUT4_VR, None).saves_ini, Some("Fallout4Custom.ini"));
        assert_eq!(inv(&FALLOUT4_VR), Some(("Fallout4Custom.ini", (2008, 11, 1))));
        assert_eq!(s(&SKYRIM_VR, None).saves_ini, Some("SkyrimVR.ini"));
        assert_eq!(inv(&SKYRIM_VR), Some(("SkyrimVR.ini", (2008, 11, 1))));
        assert_eq!(inv(&FALLOUT3), Some(("Fallout.ini", (2006, 2, 1))));
        assert_eq!(inv(&FALLOUT_NV), Some(("Fallout.ini", (2006, 2, 1))));
        assert_eq!(inv(&OBLIVION), Some(("Oblivion.ini", (2006, 2, 1))));
        assert_eq!(s(&OBLIVION, None).my_games, "Oblivion");
        assert_eq!(s(&FALLOUT_NV, None).my_games, "FalloutNV");
        assert_eq!(s(&ENDERAL_SE, Some(Store::Gog)).my_games, "Enderal Special Edition GOG");
        assert!(s(&ENDERAL_SE, None).invalidation.is_none());
        assert_eq!(
            game_settings::applied_settings(&s(&ENDERAL, None), "p", true)[0],
            ("Enderal.ini", "General", "SLocalSavePath", "..\\Enderal\\Saves\\p\\".to_string())
        );
        assert_eq!(
            game_settings::applied_settings(&s(&ENDERAL_SE, None), "p", false)[0].3,
            "..\\Enderal Special Edition\\Saves\\"
        );
        assert!(NEHRIM.game_settings(None).is_none() && MORROWIND.game_settings(None).is_none());

        // LOOT: game types and masterlists (VR games use the flat game's list).
        let lg = |g: &BethesdaGame| g.loot.map(|l| (l.game_type, l.masterlist_repo, l.autosort));
        assert_eq!(lg(&SKYRIM_VR), Some((libloot::GameType::SkyrimVR, "skyrimse", true)));
        assert_eq!(lg(&FALLOUT4_VR), Some((libloot::GameType::Fallout4VR, "fallout4", true)));
        assert_eq!(lg(&ENDERAL), Some((libloot::GameType::Skyrim, "enderal", true)));
        assert_eq!(lg(&ENDERAL_SE), Some((libloot::GameType::SkyrimSE, "enderal", true)));
        assert_eq!(lg(&MORROWIND), Some((libloot::GameType::Morrowind, "morrowind", false)));
        assert!(NEHRIM.loot.is_none());

        // Tools that start the game by default.
        let primary = |g: &BethesdaGame| g.tools.iter().filter(|t| t.default_primary).map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(primary(&SKYRIM), ["skse"]);
        assert_eq!(primary(&FALLOUT3), ["fose"]);
        assert_eq!(primary(&FALLOUT_NV), ["nvse"]);
        assert_eq!(primary(&FALLOUT4), ["f4se"]);
        assert_eq!(primary(&FALLOUT4_VR), ["F4SEVR"]);
        assert_eq!(primary(&SKYRIM_VR), ["sksevr"]);
        assert_eq!(primary(&ENDERAL_SE), ["skse64-enderal"]);
        assert!(primary(&OBLIVION).is_empty() && primary(&ENDERAL).is_empty());
    }

    /// Upstream's archive filters, quirks included.
    #[test]
    fn archive_filters() {
        let f = |g: &BethesdaGame| g.settings.unwrap().invalidation.unwrap().archives;
        assert!(f(&SKYRIM)("skyrim - misc.BSA") && f(&SKYRIM)("HighResTexturePack01.bsa") && !f(&SKYRIM)("MyMod.bsa"));
        assert!(f(&FALLOUT4)("Fallout4 - Meshes.ba2") && f(&FALLOUT4)("DLCworkshop01 - Main.ba2"));
        assert!(!f(&FALLOUT4)("Fallout4 - Meshes.bsa"));
        assert!(f(&FALLOUT4_VR)("Fallout4_VR - Main.BA2") && !f(&FALLOUT4_VR)("fallout4 - main.ba2"));
        assert!(f(&FALLOUT3)("ThePitt - Main.bsa") && !f(&FALLOUT3)("ThePitt - Main.BSA"));
        assert!(f(&FALLOUT_NV)("DeadMoney - Main.bsa") && !f(&FALLOUT_NV)("Fallout - Textures.ba2"));
        assert!(f(&OBLIVION)("DLCShiveringIsles - Textures.bsa") && f(&OBLIVION)("Knights.bsa"));
        // Enderal compares a lowercased name with "E - ": only Skyrim's match.
        assert!(f(&ENDERAL)("Skyrim - Misc.bsa") && !f(&ENDERAL)("E - Meshes.bsa"));
        // Fallout 3 era games go back to February 2006.
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("Fallout - Misc.bsa"), b"x").unwrap();
        let inv = FALLOUT3.settings.unwrap().invalidation.unwrap();
        assert_eq!(game_settings::backdate_archives(tmp.path(), &inv).unwrap(), 1);
        let t: chrono::DateTime<chrono::Local> = fs::metadata(tmp.path().join("Fallout - Misc.bsa")).unwrap().modified().unwrap().into();
        assert_eq!((chrono::Datelike::year(&t), chrono::Datelike::month(&t)), (2006, 2));
    }

    /// Fake My Games folders get the settings in the right files.
    #[test]
    fn bakes_each_games_inis() {
        let tmp = tempfile::tempdir().unwrap();
        let bake = |g: &BethesdaGame, existing: &[&str]| -> PathBuf {
            let s = g.game_settings(None).unwrap();
            let dir = tmp.path().join(s.my_games);
            fs::create_dir_all(&dir).unwrap();
            for f in existing {
                fs::write(dir.join(f), "[General]\n").unwrap();
            }
            game_settings::bake(&s, &dir, &game_settings::applied_settings(&s, "p1", true)).unwrap();
            dir
        };
        let read = |p: PathBuf| fs::read_to_string(p).unwrap_or_default();

        let dir = bake(&OBLIVION, &["Oblivion.ini"]);
        let ini = read(dir.join("Oblivion.ini"));
        assert!(ini.contains("SLocalSavePath=Saves\\p1\\") && ini.contains("bInvalidateOlderFiles=1"), "{ini}");

        let dir = bake(&FALLOUT4_VR, &["Fallout4Prefs.ini"]);
        let custom = read(dir.join("Fallout4Custom.ini"));
        assert!(custom.contains("SLocalSavePath=Saves\\p1\\") && custom.contains("sResourceDataDirsFinal="), "{custom}");

        let dir = bake(&SKYRIM_VR, &["Skyrim.ini", "SkyrimPrefs.ini"]);
        assert!(!read(dir.join("Skyrim.ini")).contains("SLocalSavePath"));
        assert!(read(dir.join("SkyrimVR.ini")).contains("bInvalidateOlderFiles=1"));

        let dir = bake(&ENDERAL, &["Enderal.ini", "EnderalPrefs.ini"]);
        assert!(read(dir.join("Enderal.ini")).contains("SLocalSavePath=..\\Enderal\\Saves\\p1\\"));

        // A game that hasn't run yet is left alone.
        let dir = bake(&FALLOUT3, &["Fallout.ini"]);
        assert_eq!(read(dir.join("Fallout.ini")), "[General]\n");
    }

    /// Mods land where upstream puts them, through the real install pipeline.
    #[test]
    fn installs_and_deploys_into_the_right_folders() {
        let case = |g: &BethesdaGame, files: &[&str]| {
            let tmp = tempfile::tempdir().unwrap();
            let out = install_and_deploy(g, tmp.path(), files).unwrap();
            (tmp, out)
        };
        let has = |tmp: &tempfile::TempDir, rel: &str| tmp.path().join("game").join(rel).is_file();

        // A wrapped Data folder, for each Data game.
        for g in [&SKYRIM, &SKYRIM_VR, &ENDERAL, &ENDERAL_SE, &FALLOUT3, &FALLOUT_NV, &FALLOUT4, &FALLOUT4_VR, &OBLIVION, &NEHRIM] {
            let (tmp, (installer, mod_type)) = case(g, &["My Mod/Data/My.esp", "My Mod/Data/textures/a.dds", "My Mod/readme.txt"]);
            assert_eq!((installer.as_str(), mod_type.as_str()), ("gamebryo-basic", ""), "{}", g.id);
            assert!(has(&tmp, "Data/My.esp") && has(&tmp, "Data/textures/a.dds"), "{}", g.id);
            assert!(!has(&tmp, "readme.txt") && !has(&tmp, "Data/readme.txt"), "{}", g.id);
        }

        // Morrowind's "Data Files".
        let (tmp, _) = case(&MORROWIND, &["Mod/Data Files/meshes/a.nif", "Mod/Data Files/Mod.esp"]);
        assert!(has(&tmp, "Data Files/meshes/a.nif") && has(&tmp, "Data Files/Mod.esp"));
        let (tmp, _) = case(&MORROWIND, &["MWSE/lua/mod/main.lua"]);
        assert!(has(&tmp, "Data Files/MWSE/lua/mod/main.lua"));

        // Script extenders go to the game folder, each game its own.
        for (g, loader, extra) in [
            (&SKYRIM, "skse_loader.exe", "skse_1_07_03.dll"),
            (&SKYRIM_VR, "sksevr_loader.exe", "sksevr_1_4_15.dll"),
            (&FALLOUT3, "fose_loader.exe", "fose_1_7.dll"),
            (&FALLOUT_NV, "nvse_loader.exe", "nvse_1_4.dll"),
            (&FALLOUT4, "f4se_loader.exe", "f4se_1_10_163.dll"),
            (&FALLOUT4_VR, "f4sevr_loader.exe", "f4sevr_1_2_72.dll"),
            (&OBLIVION, "obse_loader.exe", "obse_1_2_416.dll"),
        ] {
            let (tmp, (installer, mod_type)) =
                case(g, &[&format!("xse/{loader}"), &format!("xse/{extra}"), "xse/Data/Scripts/a.pex"]);
            assert_eq!((installer.as_str(), mod_type.as_str()), ("script-extender-installer", "dinput"), "{}", g.id);
            assert!(has(&tmp, loader) && has(&tmp, extra) && has(&tmp, "Data/Scripts/a.pex"), "{}", g.id);
        }
        // Enderal has no script extender installer upstream: the Data part only.
        let (tmp, (installer, _)) = case(&ENDERAL, &["Enderal SKSE/skse_loader.exe", "Enderal SKSE/Data/Scripts/a.pex"]);
        assert_eq!(installer, "gamebryo-basic");
        assert!(has(&tmp, "Data/Scripts/a.pex"));
        assert!(!has(&tmp, "skse_loader.exe") && !has(&tmp, "Data/skse_loader.exe"));

        // Fallout NV's 4GB patcher, and the VR games' ESL enablers.
        let (tmp, (installer, mod_type)) = case(&FALLOUT_NV, &["FNVpatch.exe", "readme.txt"]);
        assert_eq!((installer.as_str(), mod_type.as_str()), ("falloutnv-4gb-patch", "dinput"));
        assert!(has(&tmp, "FNVpatch.exe") && has(&tmp, "readme.txt"));
        let (tmp, (installer, mod_type)) = case(&SKYRIM_VR, &["Data/SKSE/Plugins/skyrimvresl.dll", "Data/SKSE/Plugins/skyrimvresl.ini"]);
        assert_eq!((installer.as_str(), mod_type.as_str()), ("skyvr-esl-enabler", "dinput"));
        assert!(has(&tmp, "Data/SKSE/Plugins/skyrimvresl.dll"));
        let (tmp, (installer, _)) = case(&FALLOUT4_VR, &["F4SE/Plugins/Daytripper4.dll"]);
        assert_eq!(installer, "fallout4vr-esl-enabler");
        assert!(has(&tmp, "Data/Plugins/Daytripper4.dll"), "upstream swaps the first folder for Data");

        // An ENB (dinput8.dll) goes next to the executable.
        let (tmp, (installer, mod_type)) = case(&OBLIVION, &["ENB/dinput8.dll", "ENB/enbseries.ini"]);
        assert_eq!((installer.as_str(), mod_type.as_str()), ("dinput", "dinput"));
        assert!(has(&tmp, "dinput8.dll") && has(&tmp, "enbseries.ini"));
    }

    /// A fake install of `g` for plugin tests: its exe, its master in the
    /// Data folder, a local folder for the plugin list.
    struct PluginGame {
        tmp: tempfile::TempDir,
        game: &'static BethesdaGame,
    }

    impl PluginGame {
        fn new(game: &'static BethesdaGame, masters: &[&str]) -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let pg = PluginGame { tmp, game };
            for f in game.required_files {
                let p = pg.dir().join(f);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                if !p.exists() {
                    fs::write(p, b"").unwrap();
                }
            }
            fs::create_dir_all(pg.local()).unwrap();
            // Apart in time, as a real game's are: Morrowind loads by file date.
            for (i, m) in masters.iter().enumerate() {
                pg.plugin(m, true);
                let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000 + 60 * i as u64);
                fs::File::options().write(true).open(pg.data().join(m)).unwrap().set_modified(t).unwrap();
            }
            pg
        }
        fn lg(&self) -> LootGame {
            self.game.loot.unwrap()
        }
        fn dir(&self) -> PathBuf {
            self.tmp.path().join("game")
        }
        fn data(&self) -> PathBuf {
            games::mod_type_target(self.game, self.lg().data_mod_type, &self.dir())
        }
        fn local(&self) -> PathBuf {
            self.tmp.path().join("local")
        }
        fn app_data(&self) -> PathBuf {
            self.tmp.path().join("app")
        }
        fn staging(&self, m: &str) -> PathBuf {
            self.tmp.path().join("staging").join(m)
        }
        fn plugin(&self, name: &str, master: bool) {
            plugin_for(self.lg().load_order_id, &self.data().join(name), master);
        }
        /// Mod `m` with these plugins, staged and deployed.
        fn add(&self, m: &str, names: &[&str]) {
            for n in names {
                plugin_for(self.lg().load_order_id, &self.staging(m).join(n), false);
                self.plugin(n, false);
            }
        }
        fn deploy(&self, mods: &[&str], sort: bool) -> crate::games::PostDeploy {
            let dirs: Vec<PathBuf> = mods.iter().map(|m| self.staging(m)).collect();
            let deployed: Vec<DeployedMod> = mods
                .iter()
                .zip(&dirs)
                .map(|(m, d)| DeployedMod { id: m, name: m, mod_type: self.lg().data_mod_type, staging: d })
                .collect();
            let (dir, app, local) = (self.dir(), self.app_data(), self.local());
            let ctx = DeployContext {
                sort_plugins: sort,
                plugin_list_dir: Some(&local),
                ..DeployContext::simple(&dir, &deployed, &app)
            };
            self.game.after_deploy(&ctx).unwrap()
        }
        fn rows(&self) -> Vec<plugins::PluginRow> {
            plugins::list(&self.lg(), &self.dir(), Some(&self.local()), &Default::default()).unwrap()
        }
        fn enabled(&self) -> Vec<String> {
            self.rows().into_iter().filter(|r| r.enabled).map(|r| r.name).collect()
        }
        fn sort(&self) -> loot::Sorted {
            let files = loot::LootFiles::new(&self.app_data(), &self.app_data());
            plugins::sort(&self.lg(), &self.dir(), Some(&self.local()), &files).unwrap()
        }
    }

    use crate::games::gamebryo::loot;

    /// Every plugin game: new plugins, natives, the list file and a LOOT sort.
    #[test]
    fn plugin_lists_and_loot_for_each_game() {
        let cases: &[(&'static BethesdaGame, &[&str], &str)] = &[
            (&SKYRIM, &["Skyrim.esm", "Update.esm"], "loadorder.txt"),
            (&ENDERAL, &["Skyrim.esm"], "loadorder.txt"),
            (&SKYRIM_VR, &["Skyrim.esm", "SkyrimVR.esm"], "Plugins.txt"),
            (&ENDERAL_SE, &["Skyrim.esm"], "Plugins.txt"),
            (&FALLOUT4, &["Fallout4.esm"], "Plugins.txt"),
            (&FALLOUT4_VR, &["Fallout4.esm", "Fallout4_VR.esm"], "Plugins.txt"),
            (&FALLOUT3, &["Fallout3.esm"], "Plugins.txt"),
            (&FALLOUT_NV, &["FalloutNV.esm"], "Plugins.txt"),
            (&OBLIVION, &["Oblivion.esm"], "Plugins.txt"),
        ];
        for (g, masters, list_file) in cases {
            let pg = PluginGame::new(g, masters);
            pg.add("a", &["A.esp"]);
            pg.add("multi", &["One.esp", "Two.esp"]);
            let out = pg.deploy(&["a", "multi"], false);
            assert!(out.warnings.is_empty(), "{}: {:?}", g.id, out.warnings);
            assert_eq!(out.multiple_plugins.len(), 1, "{}: {:?}", g.id, out.multiple_plugins);
            let enabled = pg.enabled();
            assert!(enabled.contains(&"A.esp".to_string()), "{}: {enabled:?}", g.id);
            assert!(!enabled.contains(&"One.esp".to_string()), "{}: {enabled:?}", g.id);
            // The game's masters are on and can't be turned off.
            for m in *masters {
                let row = pg.rows().into_iter().find(|r| r.name.eq_ignore_ascii_case(m)).unwrap_or_else(|| panic!("{}: {m} not in {:?}", g.id, pg.rows()));
                assert!(row.enabled && row.native, "{}: {m} {row:?}", g.id);
            }
            assert!(pg.local().join(list_file).is_file(), "{}: no {list_file}", g.id);
            // The profile files: plugins.txt, and loadorder.txt for Skyrim's engine.
            // (On Linux only a game in Proton has a folder for them, tested in `plugins`.)
            let names: Vec<String> = g.profile_files(&pg.dir()).into_iter().map(|(n, _)| n).collect();
            if cfg!(windows) {
                assert_eq!(names.contains(&"loadorder.txt".to_string()), *list_file == "loadorder.txt", "{}: {names:?}", g.id);
            }

            // The user turns A off: the next deploy leaves it off.
            plugins::set_enabled(&pg.lg(), &pg.dir(), Some(&pg.local()), &["A.esp".into()], false).unwrap();
            pg.deploy(&["a", "multi"], false);
            assert!(!pg.enabled().contains(&"A.esp".to_string()), "{}: A came back", g.id);

            // LOOT sorts (no masterlist: the masters first).
            let sorted = pg.sort();
            assert_eq!(sorted.order.len(), masters.len() + 3, "{}: {:?}", g.id, sorted.order);
            assert!(sorted.order[0].eq_ignore_ascii_case(masters[0]), "{}: {:?}", g.id, sorted.order);
        }
    }

    /// Morrowind: the list is Morrowind.ini's `[Game Files]`, the rest of the
    /// INI is kept, new plugins stay off, and LOOT sorts by file dates.
    #[test]
    fn morrowind_plugins_live_in_its_ini() {
        let pg = PluginGame::new(&MORROWIND, &["Morrowind.esm", "Tribunal.esm"]);
        let ini = pg.dir().join("Morrowind.ini");
        fs::write(
            &ini,
            "[General]\r\nGamma=1\r\n\r\n[Game Files]\r\nGameFile0=Morrowind.esm\r\nGameFile1=Tribunal.esm\r\n\r\n[Archives]\r\nArchive 0=Tribunal.bsa\r\n",
        )
        .unwrap();
        pg.add("a", &["A.esp"]);
        let out = pg.deploy(&["a"], true);
        assert!(out.warnings.is_empty() && out.notices.is_empty(), "{out:?}");
        assert_eq!(pg.enabled(), ["Morrowind.esm", "Tribunal.esm"], "new plugins stay off");
        assert!(MORROWIND.profile_files(&pg.dir()).is_empty());

        plugins::set_enabled(&pg.lg(), &pg.dir(), None, &["A.esp".into()], true).unwrap();
        let text = fs::read_to_string(&ini).unwrap();
        assert!(text.starts_with("[General]\r\nGamma=1\r\n"), "{text}");
        assert!(text.contains("[Game Files]\r\nGameFile0=Morrowind.esm\nGameFile1=Tribunal.esm\nGameFile2=A.esp\n"), "{text}");
        assert!(text.ends_with("[Archives]\r\nArchive 0=Tribunal.bsa\r\n"), "{text}");
        assert_eq!(pg.enabled(), ["Morrowind.esm", "Tribunal.esm", "A.esp"]);

        // A second write keeps exactly one copy of the rest.
        plugins::set_enabled(&pg.lg(), &pg.dir(), None, &["A.esp".into()], false).unwrap();
        let text = fs::read_to_string(&ini).unwrap();
        assert_eq!(text.matches("[Archives]").count(), 1, "{text}");
        assert!(!text.contains("A.esp"), "{text}");

        let sorted = pg.sort();
        assert_eq!(sorted.order.first().map(String::as_str), Some("Morrowind.esm"), "{:?}", sorted.order);
        assert_eq!(sorted.order.len(), 3);

        // An INI without the section gets one rather than plugins in [General].
        fs::write(&ini, "[General]\nGamma=1\n").unwrap();
        plugins::set_enabled(&pg.lg(), &pg.dir(), None, &["Morrowind.esm".into()], true).unwrap();
        let text = fs::read_to_string(&ini).unwrap();
        assert!(text.contains("Gamma=1\n[Game Files]\nGameFile0=Morrowind.esm"), "{text}");
    }

    /// Morrowind's plugins move up and down (upstream's drag and drop on
    /// its plugins page) and are ghosted like the other games'.
    #[test]
    fn morrowind_plugins_move_and_ghost() {
        let pg = PluginGame::new(&MORROWIND, &["Morrowind.esm"]);
        let ini = pg.dir().join("Morrowind.ini");
        fs::write(&ini, "[Game Files]\r\nGameFile0=Morrowind.esm\r\n").unwrap();
        pg.add("a", &["A.esp", "B.esp"]);
        plugins::set_enabled(&pg.lg(), &pg.dir(), None, &["A.esp".into(), "B.esp".into()], true).unwrap();
        let names = || pg.rows().into_iter().map(|r| r.name).collect::<Vec<_>>();
        let last = names()[2].clone();
        plugins::move_plugin(&pg.lg(), &pg.dir(), None, &last, -1).unwrap();
        assert_eq!(names()[1], last);
        let text = fs::read_to_string(&ini).unwrap();
        assert!(text.contains(&format!("GameFile1={last}")), "{text}");
        assert!(plugins::move_plugin(&pg.lg(), &pg.dir(), None, "Morrowind.esm", 1).is_err(), "masters stay first");

        let manifest = pg.app_data().join("deployment.json");
        assert!(plugins::set_ghosted(&pg.lg(), &pg.dir(), None, &manifest, std::slice::from_ref(&last), true).unwrap().is_empty());
        assert!(pg.data().join(format!("{last}.ghost")).is_file());
        assert!(!fs::read_to_string(&ini).unwrap().contains(&last), "a ghosted plugin is off");
        assert!(pg.rows().iter().any(|r| r.name == last && r.ghost && !r.enabled));
    }

    /// Epic copies of the older Fallouts are a folder per language.
    #[test]
    fn epic_language_folders() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("Fallout New Vegas German")).unwrap();
        assert_eq!(FALLOUT_NV.language_folder(tmp.path().to_path_buf()), tmp.path().join("Fallout New Vegas German"));
        fs::create_dir_all(tmp.path().join("Fallout New Vegas English")).unwrap();
        assert_eq!(FALLOUT_NV.language_folder(tmp.path().to_path_buf()), tmp.path().join("Fallout New Vegas English"));
        assert_eq!(FALLOUT3.language_folder(tmp.path().to_path_buf()), tmp.path(), "none there: the folder itself");
    }
}
