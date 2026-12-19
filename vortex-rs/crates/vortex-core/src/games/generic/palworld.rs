//! Palworld (upstream `game-palworld`): UE4SS itself, Lua and C++ mods in
//! UE4SS's `Mods` folder, PalSchema and its submodules, pak mods in `~mods`,
//! blueprint (logic) mods in `LogicMods`, and the `mods.txt` entries UE4SS
//! loads Lua and C++ mods by.
//!
//! Only the Steam build is supported: upstream's Xbox handling (`WinGDK`
//! binaries, `gamelaunchhelper.exe`, `xinput1_3.dll` renamed `xinput1_4.dll`,
//! launching through the Xbox app) is left out.
//!
//! Not ported:
//! * the requirements downloader (UE4SS from Okaetsu/RE-UE4SS and the Unreal
//!   Pak Tool from GitHub, their update checks, the auto-manage setting):
//!   [`setup`] tells the user to install UE4SS instead;
//! * the pak parser (`unrealPakParser.ts`), which runs `UnrealPak.exe -list`
//!   to spot blueprint paks: those are recognised by their `LogicMods`
//!   folder alone, upstream's own fallback;
//! * the settings page, the "Open Logic Mods Folder" and "Open LUA/CPP Mods
//!   Folder" buttons, and the migrations of older extension versions' mods.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use regex::Regex;
use serde_json::json;

use super::{
    Loc, Notice, StopPatternInstaller, UserDirs, copy, ext_lower, installer, join_rel, mod_folder, node_extname,
    read_text,
};
use crate::engine::Level;
use crate::games::{DeployContext, DeployedMod, ModType, PostDeploy, PurgeContext};
use crate::install::{InstallContext, Installer, Instruction, paths};

pub const GAME_ID: &str = "palworld";

pub const MOD_TYPE_PAK: &str = "palworld-pak-modtype";
pub const MOD_TYPE_LUA: &str = "palworld-lua-modtype";
pub const MOD_TYPE_LUA_V2: &str = "palworld-lua-modtype-v2";
pub const MOD_TYPE_CPP: &str = "palworld-cpp-modtype";
pub const MOD_TYPE_BP_PAK: &str = "palworld-blueprint-modtype";
pub const MOD_TYPE_UNREAL_PAK_TOOL: &str = "palworld-unreal-pak-tool-modtype";
pub const MOD_TYPE_PALSCHEMA_FRAMEWORK: &str = "palworld-palschema-framework-modtype";
pub const MOD_TYPE_PALSCHEMA_SUBMODULE: &str = "palworld-palschema-submodule-modtype";

/// `UE4SS_PATH_PREFIX` with the Steam build's architecture.
const BINARIES: &str = "Pal/Binaries/Win64";
/// `resolveUE4SSPath`.
const UE4SS_PATH: &str = "Pal/Binaries/Win64/ue4ss";
/// UE4SS's `Mods` folder, where `mods.txt` lives.
const UE4SS_MODS: &str = "Pal/Binaries/Win64/ue4ss/Mods";
/// Where UE4SS before 3.0 kept mods (`getLUAPath`).
const LEGACY_MODS_PATH: &str = "Pal/Binaries/Win64/Mods";
const PAK_MODSFOLDER_PATH: &str = "Pal/Content/Paks/~mods";
const BPPAK_MODSFOLDER_PATH: &str = "Pal/Content/Paks/LogicMods";

const LUA_EXTENSION: &str = ".lua";
const CPPMOD_EXTENSION: &str = ".dll";
const PAK_EXTENSIONS: [&str; 3] = [".pak", ".utoc", ".ucas"];

const MODS_FILE: &str = "mods.txt";
const MODS_FILE_BACKUP: &str = "mods.txt.original";
const ENABLED_FILE: &str = "enabled.txt";
const IGNORE_CONFLICTS: [&str; 4] = [ENABLED_FILE, "ue4sslogicmod.info", ".ue4sslogicmod", ".logicmod"];

const UE4SS_SETTINGS_FILE: &str = "UE4SS-settings.ini";
const UE4SS_DLL: &str = "UE4SS.dll";
const UE4SS_FOLDER: &str = "ue4ss";
/// Any of these marks an archive as UE4SS (lowercase).
const UE4SS_IDENTIFIERS: [&str; 3] = ["ue4ss-settings.ini", "ue4ss.dll", "dwmapi.dll"];
/// Proxy loaders that sit next to the game executable rather than under `ue4ss`.
const UE4SS_LOADER_FILES: [&str; 2] = ["dwmapi.dll", "xinput1_3.dll"];
const UE_PAK_TOOL_FILES: [&str; 1] = ["UnrealPak.exe"];

const TOP_LEVEL_DIRECTORIES: [&str; 3] = ["engine", "pal", "resources"];

const PALSCHEMA: &str = "PalSchema";
/// The data folders a PalSchema submodule can contain (lowercase).
const PALSCHEMA_SUBMODULE_FOLDERS: [&str; 13] = [
    "appearance", "blueprints", "buildings", "enums", "helpguide", "items", "npcs", "pals", "raw", "resources", "skins",
    "spawns", "translations",
];
/// The only file types PalSchema parses.
const PALSCHEMA_DATA_EXTENSIONS: [&str; 2] = [".json", ".jsonc"];

/// UE4SS's folder of shared Lua libraries, which is not a mod.
const SHARED_FOLDER: &str = "shared";
/// The folder id attribute upstream's `mods.txt` handling reads.
const FOLDER_ID_ATTRIBUTE: &str = "palworldFolderId";

/// Folders upstream's `setup` creates; for the table's `ensure_dirs`.
pub const ENSURE_DIRS: &[Loc] = &[
    Loc::game(UE4SS_MODS),
    Loc::game(LEGACY_MODS_PATH),
    Loc::game(PAK_MODSFOLDER_PATH),
    Loc::game(BPPAK_MODSFOLDER_PATH),
];

/// Mod types that are installed but not deployed; for the table's `undeployed`.
pub const UNDEPLOYED: &[&str] = &[MOD_TYPE_UNREAL_PAK_TOOL];

// ---------------------------------------------------------------------------
// Installers.

pub fn installers() -> Vec<Arc<dyn Installer>> {
    vec![
        installer("palworld-ue4ss", 10, test_ue4ss, install_ue4ss),
        // Both PalSchema installers run after UE4SS but before the lua and cpp ones, which
        // would claim a submodule's placeholder main.lua and the framework's dlls/main.dll.
        installer("palworld-palschema-framework", 12, test_palschema_framework, install_palschema_framework),
        installer("palworld-palschema-submodule", 14, test_palschema_submodule, install_palschema_submodule),
        installer("palworld-root-mod", 15, test_root_mod, install_root_mod),
        installer("palworld-lua-installer", 30, test_lua_mod, install_lua_mod),
        installer("palworld-cppmod-installer", 35, test_cpp_mod, install_cpp_mod),
        // `details.stopPatterns` (`getStopPatterns`).
        StopPatternInstaller::words(
            &["engine", "pal", "resources", "scripts", "dlls"],
            &[r"[^/]*\.pak$", r"[^/]*\.utoc$", r"[^/]*\.ucas$", r"[^/]*\.lua$", r"[^/]*\.dll$"],
        ),
    ]
}

fn attribute(key: &str, value: &str) -> Instruction {
    Instruction::Attribute { key: key.to_string(), value: json!(value) }
}

/// Files, not folders nor extensionless files (upstream skips `LICENSE` and the like).
fn with_extension(files: &[String]) -> impl Iterator<Item = &String> {
    files.iter().filter(|f| !paths::is_dir(f) && !node_extname(f).is_empty())
}

/// Upstream `testUE4SSInjector`: any recognisable UE4SS file, whatever the layout.
fn test_ue4ss(files: &[String], _: &InstallContext) -> bool {
    files.iter().any(|f| UE4SS_IDENTIFIERS.contains(&paths::file_name(f).to_ascii_lowercase().as_str()))
}

/// The version in a UE4SS build's name (`UE4SS_VERSION_PATTERN`), e.g.
/// `UE4SS_v3.0.1-1011-gb50986bd` gives `3.0.1-1011-gb50986bd`. Upstream reads
/// the install folder's name, which comes from the archive's.
fn ue4ss_version(ctx: &InstallContext) -> Option<String> {
    let re = Regex::new(r"(?i)v?(\d+\.\d+\.\d+(?:-[0-9A-Za-z][0-9A-Za-z.-]*)?)").expect("valid regex");
    let archive = ctx.archive_name;
    let stem = match archive.rsplit_once('.') {
        Some((stem, _)) if crate::archive::is_archive_name(archive) => stem,
        _ => archive,
    };
    [stem, ctx.mod_name].iter().find_map(|name| re.captures(name).map(|c| c[1].to_string()))
}

/// Upstream `installUE4SSInjector`: the payload under `Pal/Binaries/Win64/ue4ss`
/// (whether the archive has it at its top or in a `ue4ss` folder), the proxy
/// loader next to the game executable. `mods.txt` is not deployed, so it
/// doesn't overwrite the user's list: it's kept as `mods.txt.original`, which
/// [`after_deploy`] seeds the live one from. The settings turn off Unreal's
/// object array cache, which crashes the game.
fn install_ue4ss(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let mut out = Vec::new();
    // Upstream falls back to `semverCoerce`, which reads the 4 of "UE4SS" as version 4.0.0.
    if let Some(version) = ue4ss_version(ctx) {
        out.push(attribute("version", &version));
    }
    for f in with_extension(files) {
        let name = paths::file_name(f);
        let destination = if UE4SS_LOADER_FILES.contains(&name.to_ascii_lowercase().as_str()) {
            format!("{BINARIES}/{name}")
        } else {
            let mut segs: Vec<&str> = f.split('/').collect();
            if segs[0].eq_ignore_ascii_case(UE4SS_FOLDER) {
                segs.remove(0);
            }
            format!("{UE4SS_PATH}/{}", segs.join("/"))
        };
        if name == MODS_FILE {
            let data = fs::read(join_rel(ctx.extracted, f)).with_context(|| format!("reading {f}"))?;
            out.push(Instruction::GenerateFile { destination: MODS_FILE_BACKUP.to_string(), data });
            continue;
        }
        if name.eq_ignore_ascii_case(UE4SS_SETTINGS_FILE) {
            let data = fs::read(join_rel(ctx.extracted, f)).with_context(|| format!("reading {f}"))?;
            let text = String::from_utf8_lossy(&data)
                .replace("bUseUObjectArrayCache = true", "bUseUObjectArrayCache = false");
            out.push(Instruction::GenerateFile { destination, data: text.into_bytes() });
            continue;
        }
        out.push(copy(f, &destination));
    }
    out.push(Instruction::SetModType(String::new()));
    Ok(out)
}

/// Upstream `testPalschemaFramework`: `dlls/main.dll` in a folder named
/// PalSchema (plain C++ mods ship the same `dlls/main.dll`), and no Lua
/// script unless there is an `enabled.txt`.
fn test_palschema_framework(files: &[String], _: &InstallContext) -> bool {
    let normal: Vec<String> = files.iter().map(|f| f.to_ascii_lowercase()).collect();
    let dlls_main = normal.iter().any(|f| f.ends_with("dlls/main.dll"));
    let scripts_main = normal.iter().any(|f| f.ends_with("scripts/main.lua"));
    let enabled_txt = files.iter().any(|f| paths::file_name(f).eq_ignore_ascii_case(ENABLED_FILE));
    let palschema_folder = normal.iter().any(|f| f.split('/').any(|s| s == "palschema"));
    dlls_main && palschema_folder && (enabled_txt || !scripts_main)
}

/// Upstream `installPalschemaFramework`: everything below the PalSchema
/// folder into `Mods/PalSchema`, whatever game path the archive baked in,
/// with an `enabled.txt` so UE4SS loads it.
fn install_palschema_framework(files: &[String], _: &InstallContext) -> Result<Vec<Instruction>> {
    let mut out = vec![
        Instruction::SetModType(MOD_TYPE_PALSCHEMA_FRAMEWORK.to_string()),
        attribute(FOLDER_ID_ATTRIBUTE, PALSCHEMA),
    ];
    let mut has_enabled_txt = false;
    for f in with_extension(files) {
        if paths::file_name(f).eq_ignore_ascii_case(ENABLED_FILE) {
            has_enabled_txt = true;
        }
        let segs: Vec<&str> = f.split('/').collect();
        let rel = match segs.iter().position(|s| s.eq_ignore_ascii_case(PALSCHEMA)) {
            Some(i) => segs[i + 1..].join("/"),
            None => f.to_string(),
        };
        let rel = if rel.is_empty() { paths::file_name(f).to_string() } else { rel };
        out.push(copy(f, &format!("Mods/{PALSCHEMA}/{rel}")));
    }
    if !has_enabled_txt {
        let destination = format!("Mods/{PALSCHEMA}/{ENABLED_FILE}");
        out.push(Instruction::GenerateFile { destination, data: Vec::new() });
    }
    Ok(out)
}

fn is_submodule_folder(segment: &str) -> bool {
    PALSCHEMA_SUBMODULE_FOLDERS.contains(&segment.to_ascii_lowercase().as_str())
}

/// A file (or folder) inside one of PalSchema's data folders.
fn in_submodule_folder(f: &str) -> bool {
    let segs: Vec<&str> = f.split('/').collect();
    segs[..segs.len() - 1].iter().any(|s| is_submodule_folder(s))
}

/// Upstream `testPalschemaSubmodule`: PalSchema data folders, no real Lua
/// script or C++ mod; with a pak alongside, actual PalSchema data (`.json`)
/// in them, as a pak mod may just have an `items` folder of textures.
fn test_palschema_submodule(files: &[String], _: &InstallContext) -> bool {
    let normal: Vec<String> = files.iter().map(|f| f.to_ascii_lowercase()).collect();
    if normal.iter().any(|f| f.ends_with("scripts/main.lua") || f.contains("/dlls/")) {
        return false;
    }
    if !files.iter().any(|f| in_submodule_folder(f)) {
        return false;
    }
    if normal.iter().any(|f| PAK_EXTENSIONS.iter().any(|ext| f.ends_with(ext))) {
        return files
            .iter()
            .any(|f| PALSCHEMA_DATA_EXTENSIONS.contains(&ext_lower(f).as_str()) && in_submodule_folder(f));
    }
    true
}

/// Index just after `palschema/mods/` in a path's segments.
fn find_marker(segs: &[&str]) -> Option<usize> {
    (0..segs.len().saturating_sub(1))
        .find(|&i| segs[i].eq_ignore_ascii_case(PALSCHEMA) && segs[i + 1].eq_ignore_ascii_case("mods"))
        .map(|i| i + 2)
}

/// Upstream `installPalschemaSubmodule`: the data into
/// `ue4ss/Mods/PalSchema/mods/<name>` (whatever game path the archive baked
/// in), a pak shipped alongside into `~mods`; both relative to the game
/// folder, the submodule type's target. An `enabled.txt` and a placeholder
/// `main.lua` are added when missing.
fn install_palschema_submodule(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let is_pak_file =
        |f: &str| PAK_EXTENSIONS.contains(&ext_lower(f).as_str()) || f.to_ascii_lowercase().contains("content/paks/");
    let (pak_files, schema_files): (Vec<&String>, Vec<&String>) = with_extension(files).partition(|f| is_pak_file(f));

    // The name: the folder after `palschema/mods/`, else the one folder all the data is in,
    // else the first (top-most) data file's name, else the mod's.
    let mut mod_name: Option<String> = None;
    let mut has_marker = false;
    let mut top_folder: Option<String> = None;
    let marked = schema_files.iter().map(|f| f.split('/').collect::<Vec<_>>()).find(|s| find_marker(s).is_some());
    if let Some(segs) = &marked
        && let Some(first) = find_marker(segs).and_then(|i| segs.get(i))
        && !first.is_empty()
        && !is_submodule_folder(first)
    {
        mod_name = Some(first.to_string());
        has_marker = true;
    }
    if mod_name.is_none() {
        let firsts: Vec<&str> = schema_files.iter().map(|f| f.split('/').next().unwrap_or_default()).collect();
        if let Some(candidate) = firsts.first()
            && firsts.iter().all(|s| s.eq_ignore_ascii_case(candidate))
            && !candidate.is_empty()
            && !is_submodule_folder(candidate)
        {
            mod_name = Some(candidate.to_string());
            top_folder = Some(candidate.to_string());
        }
    }
    if mod_name.is_none() {
        let data: Vec<&&String> =
            schema_files.iter().filter(|f| PALSCHEMA_DATA_EXTENSIONS.contains(&ext_lower(f).as_str())).collect();
        if let Some(target) = data.iter().find(|f| !f.contains('/')).or(data.first()) {
            let name = paths::file_name(target);
            let stem = &name[..name.len() - node_extname(target).len()];
            if !stem.is_empty() {
                mod_name = Some(stem.to_string());
            }
        }
    }
    let mod_name = mod_name.unwrap_or_else(|| mod_folder(ctx));

    let root = format!("{UE4SS_MODS}/{PALSCHEMA}/mods/{mod_name}");
    let mut out = vec![
        Instruction::SetModType(MOD_TYPE_PALSCHEMA_SUBMODULE.to_string()),
        attribute(FOLDER_ID_ATTRIBUTE, &mod_name),
    ];
    let (mut has_enabled_txt, mut has_main_lua) = (false, false);
    for f in &schema_files {
        let base = paths::file_name(f);
        has_enabled_txt |= base.eq_ignore_ascii_case(ENABLED_FILE);
        has_main_lua |= base.eq_ignore_ascii_case("main.lua");
        let mut segs: Vec<&str> = f.split('/').collect();
        if has_marker {
            segs = match find_marker(&segs) {
                Some(i) if segs.get(i).is_some_and(|s| s.eq_ignore_ascii_case(&mod_name)) => segs[i + 1..].to_vec(),
                Some(i) => segs[i..].to_vec(),
                None => vec![base],
            };
        } else if let Some(top) = &top_folder {
            segs = if segs[0].eq_ignore_ascii_case(top) && segs.len() > 1 { segs[1..].to_vec() } else { vec![base] };
        }
        if segs.iter().all(|s| s.is_empty()) {
            segs = vec![base];
        }
        out.push(copy(f, &format!("{root}/{}", segs.join("/"))));
    }
    // The pak half goes to ~mods by its name, whatever folder the archive had it in.
    for f in &pak_files {
        out.push(copy(f, &format!("{PAK_MODSFOLDER_PATH}/{}", paths::file_name(f))));
    }
    if !has_enabled_txt {
        out.push(Instruction::GenerateFile { destination: format!("{root}/{ENABLED_FILE}"), data: Vec::new() });
    }
    if !has_main_lua {
        out.push(Instruction::GenerateFile {
            destination: format!("{root}/main.lua"),
            data: b"-- PalSchema Submodule Placeholder\r\n".to_vec(),
        });
    }
    Ok(out)
}

/// Upstream `testRootMod`: a folder the game has at its top (`Engine`, `Pal`,
/// `Resources`) anywhere in the archive.
fn test_root_mod(files: &[String], _: &InstallContext) -> bool {
    files.iter().any(|f| f.split('/').any(|s| TOP_LEVEL_DIRECTORIES.iter().any(|d| s.eq_ignore_ascii_case(d))))
}

/// Upstream `installRootMod`: every file as it is, into the game folder.
fn install_root_mod(files: &[String], _: &InstallContext) -> Result<Vec<Instruction>> {
    let mut out = vec![Instruction::SetModType(String::new())];
    out.extend(with_extension(files).map(|f| copy(f, f)));
    Ok(out)
}

/// Upstream `installModInModsFolder`, for Lua and C++ mods: the mod's folder
/// in UE4SS's `Mods`. The folder is named by the archive's path after a
/// `Mods` folder, else its top folder, else the mod. Only the shortest path
/// with the extension decides, as upstream.
fn install_in_mods_folder(files: &[String], ctx: &InstallContext, extension: &str) -> Result<Vec<Instruction>> {
    let mut mod_files: Vec<&String> = files.iter().filter(|f| node_extname(f) == extension).collect();
    mod_files.sort_by_key(|f| f.len());
    let shortest = mod_files.first().with_context(|| format!("no {extension} file in the archive"))?;
    let segs: Vec<&str> = shortest.split('/').collect();
    let mods_idx = segs.iter().position(|s| s.eq_ignore_ascii_case("mods"));
    let folder_id = match mods_idx {
        Some(i) => segs.get(i + 1).copied().unwrap_or_default().to_string(),
        None if segs.len() > 1 => segs[0].to_string(),
        None => mod_folder(ctx),
    };
    let mut out = vec![attribute(FOLDER_ID_ATTRIBUTE, &folder_id)];
    for f in with_extension(files) {
        let fsegs: Vec<&str> = f.split('/').collect();
        let destination = match mods_idx {
            Some(i) => fsegs.get(i..).map(|s| s.join("/")).unwrap_or_default(),
            None if fsegs.len() > 1 => format!("Mods/{folder_id}/{}", fsegs[1..].join("/")),
            None => format!("Mods/{folder_id}/{f}"),
        };
        // Upstream would copy a file shallower than the `Mods` folder onto the mod's folder itself.
        if !destination.is_empty() {
            out.push(copy(f, &destination));
        }
    }
    Ok(out)
}

/// Upstream `testLuaMod`.
fn test_lua_mod(files: &[String], _: &InstallContext) -> bool {
    files.iter().any(|f| node_extname(f) == LUA_EXTENSION)
}

fn install_lua_mod(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    install_in_mods_folder(files, ctx, LUA_EXTENSION)
}

/// Upstream `testCppMod`. The Unreal Pak Tool ships `UnrealPak-*.dll`s but
/// keeps its own layout.
fn test_cpp_mod(files: &[String], _: &InstallContext) -> bool {
    files.iter().any(|f| node_extname(f) == CPPMOD_EXTENSION)
        && !files.iter().any(|f| UE_PAK_TOOL_FILES.contains(&paths::file_name(f)))
}

fn install_cpp_mod(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    install_in_mods_folder(files, ctx, CPPMOD_EXTENSION)
}

// ---------------------------------------------------------------------------
// Mod types.

pub fn mod_types() -> Vec<ModType> {
    // Upstream's registration order, which breaks ties between equal priorities.
    vec![
        // `() => undefined`: not deployed (see `UNDEPLOYED`).
        ModType { id: MOD_TYPE_UNREAL_PAK_TOOL, priority: 4, target: game_root, test: Some(is_unreal_pak_tool) },
        // Before plain paks, so LogicMods paks don't go to ~mods.
        ModType { id: MOD_TYPE_BP_PAK, priority: 5, target: bp_pak_dir, test: Some(is_bp_pak) },
        ModType { id: MOD_TYPE_PALSCHEMA_FRAMEWORK, priority: 6, target: ue4ss_dir, test: Some(is_palschema_framework) },
        ModType { id: MOD_TYPE_PALSCHEMA_SUBMODULE, priority: 7, target: game_root, test: Some(is_palschema_submodule) },
        ModType { id: MOD_TYPE_PAK, priority: 10, target: pak_dir, test: Some(is_pak) },
        ModType { id: MOD_TYPE_LUA_V2, priority: 9, target: ue4ss_dir, test: Some(is_lua) },
        ModType { id: MOD_TYPE_LUA, priority: 10, target: legacy_mods_dir, test: Some(is_lua) },
        ModType { id: MOD_TYPE_CPP, priority: 10, target: ue4ss_dir, test: Some(is_cpp) },
    ]
}

fn game_root(game_dir: &Path) -> PathBuf {
    game_dir.to_path_buf()
}

fn ue4ss_dir(game_dir: &Path) -> PathBuf {
    join_rel(game_dir, UE4SS_PATH)
}

fn legacy_mods_dir(game_dir: &Path) -> PathBuf {
    join_rel(game_dir, LEGACY_MODS_PATH)
}

fn pak_dir(game_dir: &Path) -> PathBuf {
    join_rel(game_dir, PAK_MODSFOLDER_PATH)
}

fn bp_pak_dir(game_dir: &Path) -> PathBuf {
    join_rel(game_dir, BPPAK_MODSFOLDER_PATH)
}

/// Upstream `mergeMods: (mod) => mod.id` of the old Lua type: each mod in a
/// folder of its id. For the table's `subdir`.
pub fn subdir(mod_type: &str, mod_id: &str) -> Option<String> {
    (mod_type == MOD_TYPE_LUA).then(|| mod_id.to_string())
}

fn has_mod_type_instruction(ins: &[Instruction]) -> bool {
    ins.iter().any(|i| matches!(i, Instruction::SetModType(_)))
}

fn copy_sources(ins: &[Instruction]) -> impl Iterator<Item = &str> {
    ins.iter().filter_map(|i| match i {
        Instruction::Copy { source, .. } => Some(source.as_str()),
        _ => None,
    })
}

fn copy_destinations(ins: &[Instruction]) -> impl Iterator<Item = String> + '_ {
    ins.iter().filter_map(|i| match i {
        Instruction::Copy { destination, .. } => Some(destination.replace('\\', "/").to_ascii_lowercase()),
        _ => None,
    })
}

/// Upstream `testPakPath`: paks, and none of UE4SS's logic mod markers.
fn is_pak(ins: &[Instruction]) -> bool {
    !has_mod_type_instruction(ins)
        && copy_sources(ins).any(|s| PAK_EXTENSIONS.contains(&node_extname(s)))
        && !copy_sources(ins).any(|s| IGNORE_CONFLICTS.contains(&paths::file_name(s)))
}

/// Upstream `testBPPakPath` without the pak parser: paks in a `LogicMods` folder.
fn is_bp_pak(ins: &[Instruction]) -> bool {
    let in_logic_mods = |s: &str| s.to_ascii_lowercase().split('/').any(|seg| seg == "logicmods");
    !has_mod_type_instruction(ins)
        && copy_sources(ins).any(|s| PAK_EXTENSIONS.contains(&node_extname(s)) && in_logic_mods(s))
        && !copy_sources(ins).any(|s| IGNORE_CONFLICTS.contains(&paths::file_name(s).to_ascii_lowercase().as_str()))
}

/// Upstream `testLUAPath` and `testLUAPathV2`.
fn is_lua(ins: &[Instruction]) -> bool {
    !has_mod_type_instruction(ins) && copy_sources(ins).any(|s| node_extname(s) == LUA_EXTENSION)
}

/// Upstream `testCppModPath`.
fn is_cpp(ins: &[Instruction]) -> bool {
    !has_mod_type_instruction(ins) && copy_sources(ins).any(|s| node_extname(s) == CPPMOD_EXTENSION)
}

/// Upstream `testUnrealPakTool`.
fn is_unreal_pak_tool(ins: &[Instruction]) -> bool {
    let found = copy_sources(ins).filter(|s| UE_PAK_TOOL_FILES.contains(&paths::file_name(s))).count();
    !has_mod_type_instruction(ins) && found == UE_PAK_TOOL_FILES.len()
}

/// Upstream `testPalschemaFrameworkPath`: the framework's own folder, not a submodule in it.
fn is_palschema_framework(ins: &[Instruction]) -> bool {
    !has_mod_type_instruction(ins)
        && copy_destinations(ins).any(|d| d.starts_with("mods/palschema") && !d.starts_with("mods/palschema/mods/"))
}

/// Upstream `testPalschemaSubmodulePath`.
fn is_palschema_submodule(ins: &[Instruction]) -> bool {
    !has_mod_type_instruction(ins) && copy_destinations(ins).any(|d| d.contains("ue4ss/mods/palschema/mods/"))
}

// ---------------------------------------------------------------------------
// Setup.

/// Upstream `isUE4SSDeployedUnmanaged`: UE4SS's payload or a proxy loader in the game.
fn ue4ss_installed(game_dir: &Path) -> bool {
    let binaries = join_rel(game_dir, BINARIES);
    binaries.join(UE4SS_FOLDER).join(UE4SS_DLL).is_file()
        || UE4SS_LOADER_FILES.iter().any(|l| binaries.join(l).is_file())
}

/// The rest of upstream's `setup` after the folders ([`ENSURE_DIRS`]): it
/// downloads and installs UE4SS when it's missing, which Vortex RS doesn't
/// do, so it says what to install instead.
pub fn setup(game_dir: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    if ue4ss_installed(game_dir) {
        return Ok(Vec::new());
    }
    Ok(vec![(
        Level::Info,
        "Palworld's Lua, C++ and PalSchema mods need UE4SS (Okaetsu RE-UE4SS): download UE4SS-Palworld.zip from \
         https://github.com/Okaetsu/RE-UE4SS/releases and install it like a mod."
            .to_string(),
    )])
}

// ---------------------------------------------------------------------------
// mods.txt: UE4SS loads the mods listed there as `<folder> : 1`.

/// Mod types UE4SS loads through `mods.txt` (upstream `isLuaMod` and `isCppMod`).
const MODS_TXT_TYPES: [&str; 4] = [MOD_TYPE_LUA, MOD_TYPE_LUA_V2, MOD_TYPE_PALSCHEMA_FRAMEWORK, MOD_TYPE_CPP];

/// In the game's Vortex RS folder: the folders whose entries Vortex RS keeps
/// in `mods.txt`, so a mod disabled or removed since loses its entry.
const RECORD_FILE: &str = "palworld-mods-txt.txt";

/// The live `mods.txt`.
pub fn mods_file(game_dir: &Path) -> PathBuf {
    join_rel(game_dir, UE4SS_MODS).join(MODS_FILE)
}

/// The folders a mod has in UE4SS's `Mods` folder: upstream reads the
/// `palworldFolderId` attribute its installers set, which deploy hooks can't
/// see here, so this reads the staged `Mods` folder those installers made.
/// Every folder counts (upstream only names the one with the shortest
/// script), except `shared`, UE4SS's library folder. Upstream falls back to
/// the mod's id.
fn folder_ids(staging: &Path, mod_id: &str) -> Vec<String> {
    let mods_dir = fs::read_dir(staging)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("Mods") && e.path().is_dir());
    let Some(mods_dir) = mods_dir else {
        return vec![mod_id.to_string()];
    };
    let mut ids: Vec<String> = fs::read_dir(mods_dir.path())
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| !n.eq_ignore_ascii_case(SHARED_FOLDER))
        .collect();
    ids.sort();
    ids
}

/// Upstream `ensureModsFile`: the live `mods.txt` (a UE4SS the user set up
/// has its own), else a copy of the one UE4SS shipped with, kept in its
/// staging folder. `None` without UE4SS.
fn ensure_mods_file(game_dir: &Path, mods: &[DeployedMod]) -> Result<Option<PathBuf>> {
    let live = mods_file(game_dir);
    if live.is_file() {
        return Ok(Some(live));
    }
    let backup =
        mods.iter().filter(|m| m.mod_type.is_empty()).map(|m| m.staging.join(MODS_FILE_BACKUP)).find(|p| p.is_file());
    let Some(backup) = backup else {
        return Ok(None);
    };
    if let Some(parent) = live.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(&backup, &live).with_context(|| format!("copying {} to {}", backup.display(), live.display()))?;
    Ok(Some(live))
}

/// A `name : value` line of `mods.txt` (comments start with `;`).
fn mods_entry(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.starts_with(';') {
        return None;
    }
    let (name, value) = line.split_once(':')?;
    Some((name.trim(), value.trim()))
}

fn is_enabled_entry(line: &str, folder_id: &str) -> bool {
    mods_entry(line).is_some_and(|(name, value)| name == folder_id && value == "1")
}

/// Upstream `esureModsFileEntryAdded` on `mods.txt`'s text: `<folder> : 1`
/// before the last two lines (UE4SS's built-in `Keybinds` entry and the
/// comment above it, which must stay last), unless it's there. Blank lines
/// go and lines end in CRLF, as upstream writes them. `None`: no change.
/// Upstream matches any line containing `<folder> : 1`, so `Mod` would pass
/// for `MyMod : 1`; this matches the whole name.
pub fn add_mods_entry(text: &str, folder_id: &str) -> Option<String> {
    let mut lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).filter(|l| !l.is_empty()).collect();
    if lines.iter().any(|l| is_enabled_entry(l, folder_id)) {
        return None;
    }
    let entry = format!("{folder_id} : 1");
    lines.insert(lines.len().saturating_sub(2), &entry);
    Some(lines.join("\r\n"))
}

/// Upstream `esureModsFileEntryRemoved` on `mods.txt`'s text. `None`: no change.
pub fn remove_mods_entry(text: &str, folder_id: &str) -> Option<String> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let kept: Vec<&str> = lines.iter().copied().filter(|l| !is_enabled_entry(l, folder_id)).collect();
    (kept.len() != lines.len()).then(|| kept.join("\r\n"))
}

fn read_record(record: &Path) -> Vec<String> {
    read_text(record).unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect()
}

fn read_lossy(path: &Path) -> Result<String> {
    let data = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(String::from_utf8_lossy(&data).into_owned())
}

/// Upstream's `did-deploy` handler (`onDidDeployLuaEvent`,
/// `onDidDeployCppModEvent`): enabled Lua, C++ and PalSchema mods get their
/// `mods.txt` entry, mods disabled or removed since lose theirs.
pub fn after_deploy(ctx: &DeployContext) -> Result<PostDeploy> {
    let mut enabled: Vec<String> = Vec::new();
    for m in ctx.mods.iter().filter(|m| MODS_TXT_TYPES.contains(&m.mod_type)) {
        for id in folder_ids(m.staging, m.id) {
            if !enabled.contains(&id) {
                enabled.push(id);
            }
        }
    }
    let Some(file) = ensure_mods_file(ctx.game_dir, ctx.mods).context("Failed to add mod to mods file")? else {
        // No UE4SS, nothing to load the mods.
        return Ok(PostDeploy::default());
    };
    let record = ctx.game_data.join(RECORD_FILE);
    let before = read_record(&record);
    let original = read_lossy(&file)?;
    let mut text = original.clone();
    for id in &enabled {
        if let Some(changed) = add_mods_entry(&text, id) {
            text = changed;
        }
    }
    for id in before.iter().filter(|id| !enabled.contains(id)) {
        if let Some(changed) = remove_mods_entry(&text, id) {
            text = changed;
        }
    }
    if text != original {
        fs::write(&file, &text).with_context(|| format!("Failed to add mod to mods file: {}", file.display()))?;
    }
    fs::create_dir_all(ctx.game_data)?;
    fs::write(&record, enabled.join("\n")).with_context(|| format!("writing {}", record.display()))?;
    Ok(PostDeploy::default())
}

/// Upstream's `did-purge` handler: the entries of all Lua, C++ and PalSchema
/// mods go. (Upstream would first create `mods.txt` from UE4SS's copy if the
/// game had none, only to take entries out of it.)
pub fn after_purge(ctx: &PurgeContext) -> Result<PostDeploy> {
    let record = ctx.game_data.join(RECORD_FILE);
    let before = read_record(&record);
    let file = mods_file(ctx.game_dir);
    if !before.is_empty() && file.is_file() {
        let original = read_lossy(&file)?;
        let mut text = original.clone();
        for id in &before {
            if let Some(changed) = remove_mods_entry(&text, id) {
                text = changed;
            }
        }
        if text != original {
            fs::write(&file, &text)
                .with_context(|| format!("Failed to remove mod from mods file: {}", file.display()))?;
        }
    }
    if record.exists() {
        fs::remove_file(&record).with_context(|| format!("removing {}", record.display()))?;
    }
    Ok(PostDeploy::default())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::games::generic::{GameDef, GenericGame};
    use crate::games::{GameSupport, detect_mod_type, mod_deploy_root};
    use crate::install::pipeline::{InstallRequest, install, list_files};
    use crate::state::ModEntry;

    /// The table entry this port needs.
    static DEF: GameDef = GameDef {
        id: GAME_ID,
        name: "Palworld",
        domain: "palworld",
        steam: &["1623730"],
        required_files: &["Palworld.exe"],
        executables: &["Palworld.exe"],
        ensure_dirs: ENSURE_DIRS,
        installers,
        mod_types,
        setup: Some(setup),
        after_deploy: Some(after_deploy),
        after_purge: Some(after_purge),
        undeployed: UNDEPLOYED,
        subdir: Some(subdir),
        ..GameDef::DEFAULT
    };

    const DEFAULT_MODS_TXT: &str = "CheatManagerEnablerMod : 1\r\nConsoleCommandsMod : 1\r\nBPModLoaderMod : 1\r\n\r\n\
        ; Built-in keybinds, do not move up!\r\nKeybinds : 1\r\n";

    fn game() -> GenericGame {
        GenericGame(&DEF)
    }

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn ctx<'a>(dir: &'a Path, archive_name: &'a str) -> InstallContext<'a> {
        InstallContext {
            game_id: GAME_ID,
            game_dir: dir,
            extracted: dir,
            archive_name,
            mod_name: "Some Mod",
            choices: None,
            unattended: true,
            prompt: None,
        }
    }

    fn copies(ins: &[Instruction]) -> Vec<(String, String)> {
        ins.iter()
            .filter_map(|i| match i {
                Instruction::Copy { source, destination } => Some((source.clone(), destination.clone())),
                _ => None,
            })
            .collect()
    }

    fn destinations(ins: &[Instruction]) -> Vec<String> {
        let mut out: Vec<String> = copies(ins).into_iter().map(|(_, d)| d).collect();
        out.sort();
        out
    }

    fn generated(ins: &[Instruction]) -> Vec<(String, String)> {
        ins.iter()
            .filter_map(|i| match i {
                Instruction::GenerateFile { destination, data } => {
                    Some((destination.clone(), String::from_utf8_lossy(data).into_owned()))
                }
                _ => None,
            })
            .collect()
    }

    fn attr(ins: &[Instruction], key: &str) -> Option<serde_json::Value> {
        ins.iter().find_map(|i| match i {
            Instruction::Attribute { key: k, value } if k == key => Some(value.clone()),
            _ => None,
        })
    }

    fn mod_type_of(ins: &[Instruction]) -> Option<&str> {
        ins.iter().find_map(|i| match i {
            Instruction::SetModType(t) => Some(t.as_str()),
            _ => None,
        })
    }

    fn write_tree(root: &Path, files: &[(&str, &str)]) {
        for (rel, content) in files {
            let p = join_rel(root, rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, content).unwrap();
        }
    }

    /// An Okaetsu RE-UE4SS build: the payload in a `ue4ss` folder, the loader beside it.
    fn ue4ss_nested() -> Vec<(&'static str, &'static str)> {
        vec![
            ("dwmapi.dll", "loader"),
            ("ue4ss/UE4SS.dll", "ue4ss"),
            ("ue4ss/UE4SS-settings.ini", "[General]\r\nbUseUObjectArrayCache = true\r\n"),
            ("ue4ss/Mods/mods.txt", DEFAULT_MODS_TXT),
            ("ue4ss/Mods/BPModLoaderMod/Scripts/main.lua", "-- bp"),
            ("ue4ss/Mods/BPModLoaderMod/enabled.txt", ""),
            ("README.md", "readme"),
            ("LICENSE", "license"),
        ]
    }

    #[test]
    fn ue4ss_goes_under_ue4ss_with_the_loader_beside_the_exe() {
        let tmp = tempfile::tempdir().unwrap();
        write_tree(tmp.path(), &ue4ss_nested());
        let files = list_files(tmp.path());
        let c = ctx(tmp.path(), "UE4SS_v3.0.1-1011-gb50986bd.zip");
        assert!(test_ue4ss(&files, &c));
        let out = install_ue4ss(&files, &c).unwrap();
        assert_eq!(
            destinations(&out),
            [
                "Pal/Binaries/Win64/dwmapi.dll",
                "Pal/Binaries/Win64/ue4ss/Mods/BPModLoaderMod/Scripts/main.lua",
                "Pal/Binaries/Win64/ue4ss/Mods/BPModLoaderMod/enabled.txt",
                "Pal/Binaries/Win64/ue4ss/README.md",
                "Pal/Binaries/Win64/ue4ss/UE4SS.dll",
            ]
        );
        assert_eq!(
            generated(&out),
            [
                ("mods.txt.original".to_string(), DEFAULT_MODS_TXT.to_string()),
                (
                    "Pal/Binaries/Win64/ue4ss/UE4SS-settings.ini".to_string(),
                    "[General]\r\nbUseUObjectArrayCache = false\r\n".to_string()
                ),
            ]
        );
        assert_eq!(attr(&out, "version").unwrap(), json!("3.0.1-1011-gb50986bd"));
        assert_eq!(out.last(), Some(&Instruction::SetModType(String::new())));
        assert_eq!(detect_mod_type(&game(), &out), "");
    }

    #[test]
    fn ue4ss_at_the_top_of_the_archive_installs_the_same() {
        let tmp = tempfile::tempdir().unwrap();
        let files = list(&["UE4SS.dll", "xinput1_3.dll", "Mods/Keybinds/Scripts/main.lua", "docs/"]);
        let out = install_ue4ss(&files, &ctx(tmp.path(), "UE4SS-Palworld.zip")).unwrap();
        assert_eq!(
            destinations(&out),
            [
                "Pal/Binaries/Win64/ue4ss/Mods/Keybinds/Scripts/main.lua",
                "Pal/Binaries/Win64/ue4ss/UE4SS.dll",
                "Pal/Binaries/Win64/xinput1_3.dll",
            ]
        );
        // No version in "UE4SS-Palworld" (upstream's semverCoerce would make it 4.0.0).
        assert_eq!(attr(&out, "version"), None);
        assert!(!test_ue4ss(&list(&["MyMod/Scripts/main.lua"]), &ctx(tmp.path(), "a.zip")));
    }

    #[test]
    fn lua_mods_get_a_folder_in_ue4ss_mods() {
        let tmp = tempfile::tempdir().unwrap();
        let c = ctx(tmp.path(), "a.zip");
        let files = list(&[
            "BetterLua/",
            "BetterLua/Scripts/",
            "BetterLua/Scripts/main.lua",
            "BetterLua/enabled.txt",
            "BetterLua/LICENSE",
        ]);
        assert!(test_lua_mod(&files, &c));
        let out = install_lua_mod(&files, &c).unwrap();
        assert_eq!(
            copies(&out),
            [
                ("BetterLua/Scripts/main.lua".to_string(), "Mods/BetterLua/Scripts/main.lua".to_string()),
                ("BetterLua/enabled.txt".to_string(), "Mods/BetterLua/enabled.txt".to_string()),
            ]
        );
        assert_eq!(attr(&out, FOLDER_ID_ATTRIBUTE).unwrap(), json!("BetterLua"));
        assert_eq!(detect_mod_type(&game(), &out), MOD_TYPE_LUA_V2);

        // A game path baked in: from the Mods folder on.
        let files = list(&[
            "ue4ss/Mods/Other/Scripts/main.lua",
            "ue4ss/Mods/Other/Scripts/lib/util.lua",
            "ue4ss/Mods/Other/enabled.txt",
        ]);
        let out = install_lua_mod(&files, &c).unwrap();
        assert_eq!(
            destinations(&out),
            ["Mods/Other/Scripts/lib/util.lua", "Mods/Other/Scripts/main.lua", "Mods/Other/enabled.txt"]
        );
        assert_eq!(attr(&out, FOLDER_ID_ATTRIBUTE).unwrap(), json!("Other"));

        // A lone script: in a folder named after the mod.
        let out = install_lua_mod(&list(&["main.lua"]), &c).unwrap();
        assert_eq!(destinations(&out), ["Mods/Some Mod/main.lua"]);
        assert!(!test_lua_mod(&list(&["a/a_P.pak"]), &c));
    }

    #[test]
    fn cpp_mods_get_a_folder_in_ue4ss_mods() {
        let tmp = tempfile::tempdir().unwrap();
        let c = ctx(tmp.path(), "a.zip");
        let files = list(&["CppThing/dlls/main.dll", "CppThing/enabled.txt"]);
        assert!(test_cpp_mod(&files, &c));
        assert!(!test_palschema_framework(&files, &c) && !test_palschema_submodule(&files, &c));
        let out = install_cpp_mod(&files, &c).unwrap();
        assert_eq!(destinations(&out), ["Mods/CppThing/dlls/main.dll", "Mods/CppThing/enabled.txt"]);
        assert_eq!(detect_mod_type(&game(), &out), MOD_TYPE_CPP);
        // The Unreal Pak Tool's dlls are not a C++ mod.
        assert!(!test_cpp_mod(&list(&["UnrealPakTool/UnrealPak.exe", "UnrealPakTool/UnrealPak-Core.dll"]), &c));
    }

    #[test]
    fn archives_with_game_folders_install_as_they_are() {
        let tmp = tempfile::tempdir().unwrap();
        let c = ctx(tmp.path(), "a.zip");
        let files = list(&[
            "Pal/",
            "Pal/Content/Paks/~mods/Thing_P.pak",
            "Pal/Binaries/Win64/ue4ss/Mods/X/Scripts/main.lua",
            "README",
            "readme.txt",
        ]);
        assert!(test_root_mod(&files, &c));
        let out = install_root_mod(&files, &c).unwrap();
        assert_eq!(mod_type_of(&out), Some(""));
        assert_eq!(
            destinations(&out),
            ["Pal/Binaries/Win64/ue4ss/Mods/X/Scripts/main.lua", "Pal/Content/Paks/~mods/Thing_P.pak", "readme.txt"]
        );
        assert!(copies(&out).iter().all(|(s, d)| s == d));
        assert!(test_root_mod(&list(&["Engine/Config/x.ini"]), &c));
        assert!(!test_root_mod(&list(&["MyMod/MyMod_P.pak", "Palette/x.json"]), &c));
    }

    #[test]
    fn palschema_lands_in_its_own_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let c = ctx(tmp.path(), "a.zip");
        let files = list(&[
            "PalSchema/",
            "PalSchema/dlls/main.dll",
            "PalSchema/config/config.json",
            "PalSchema/enabled.txt",
        ]);
        assert!(test_palschema_framework(&files, &c));
        let out = install_palschema_framework(&files, &c).unwrap();
        assert_eq!(mod_type_of(&out), Some(MOD_TYPE_PALSCHEMA_FRAMEWORK));
        assert_eq!(
            destinations(&out),
            ["Mods/PalSchema/config/config.json", "Mods/PalSchema/dlls/main.dll", "Mods/PalSchema/enabled.txt"]
        );
        assert!(generated(&out).is_empty());
        assert_eq!(attr(&out, FOLDER_ID_ATTRIBUTE).unwrap(), json!("PalSchema"));

        // A baked-in game path is dropped, and an enabled.txt added.
        let files = list(&["Pal/Binaries/Win64/ue4ss/Mods/PalSchema/dlls/main.dll"]);
        assert!(test_palschema_framework(&files, &c));
        let out = install_palschema_framework(&files, &c).unwrap();
        assert_eq!(destinations(&out), ["Mods/PalSchema/dlls/main.dll"]);
        assert_eq!(generated(&out), [("Mods/PalSchema/enabled.txt".to_string(), String::new())]);

        // Plain C++ mods ship dlls/main.dll too; a script without enabled.txt isn't the framework.
        assert!(!test_palschema_framework(&list(&["ModIntegratedStorageCpp/dlls/main.dll"]), &c));
        assert!(!test_palschema_framework(&list(&["PalSchema/dlls/main.dll", "PalSchema/Scripts/main.lua"]), &c));
    }

    #[test]
    fn palschema_submodules_land_under_palschema_mods() {
        let tmp = tempfile::tempdir().unwrap();
        let c = ctx(tmp.path(), "a.zip");
        let root = "Pal/Binaries/Win64/ue4ss/Mods/PalSchema/mods";

        let files = list(&["MySub/", "MySub/items/", "MySub/items/sword.json", "MySub/readme.txt"]);
        assert!(test_palschema_submodule(&files, &c));
        assert!(!test_palschema_framework(&files, &c) && !test_root_mod(&files, &c));
        let out = install_palschema_submodule(&files, &c).unwrap();
        assert_eq!(mod_type_of(&out), Some(MOD_TYPE_PALSCHEMA_SUBMODULE));
        assert_eq!(attr(&out, FOLDER_ID_ATTRIBUTE).unwrap(), json!("MySub"));
        assert_eq!(destinations(&out), [format!("{root}/MySub/items/sword.json"), format!("{root}/MySub/readme.txt")]);
        assert_eq!(
            generated(&out),
            [
                (format!("{root}/MySub/enabled.txt"), String::new()),
                (format!("{root}/MySub/main.lua"), "-- PalSchema Submodule Placeholder\r\n".to_string()),
            ]
        );

        // A game path baked in, and the pak it needs at the top.
        let files = list(&[
            "Mods/PalSchema/mods/Shields/items/shield.json",
            "Mods/PalSchema/mods/Shields/enabled.txt",
            "Shields_P.pak",
            "Shields_P.utoc",
        ]);
        assert!(test_palschema_submodule(&files, &c));
        let out = install_palschema_submodule(&files, &c).unwrap();
        assert_eq!(attr(&out, FOLDER_ID_ATTRIBUTE).unwrap(), json!("Shields"));
        assert_eq!(
            destinations(&out),
            [
                format!("{root}/Shields/enabled.txt"),
                format!("{root}/Shields/items/shield.json"),
                "Pal/Content/Paks/~mods/Shields_P.pak".to_string(),
                "Pal/Content/Paks/~mods/Shields_P.utoc".to_string(),
            ]
        );
        assert_eq!(generated(&out).len(), 1, "only main.lua is added");

        // Data folders at the top: named after the data file.
        let out = install_palschema_submodule(&list(&["spawns/", "spawns/pals.jsonc"]), &c).unwrap();
        assert_eq!(destinations(&out), [format!("{root}/pals/spawns/pals.jsonc")]);

        // Scripts, C++ mods, and paks with textures in an `items` folder are something else.
        assert!(!test_palschema_submodule(&list(&["MyMod/Scripts/main.lua", "MyMod/items/x.json"]), &c));
        assert!(!test_palschema_submodule(&list(&["MyMod/dlls/main.dll", "MyMod/items/x.json"]), &c));
        assert!(!test_palschema_submodule(&list(&["Tex/items/sword.png", "Tex/Tex_P.pak"]), &c));
        assert!(test_palschema_submodule(&list(&["Tex/items/sword.json", "Tex/Tex_P.pak"]), &c));
        assert!(!test_palschema_submodule(&list(&["MyPak/MyPak_P.pak"]), &c));
    }

    #[test]
    fn mod_types_are_detected_from_the_instructions() {
        let g = game();
        let detect =
            |pairs: &[(&str, &str)]| detect_mod_type(&g, &pairs.iter().map(|(s, d)| copy(s, d)).collect::<Vec<_>>());
        assert_eq!(detect(&[("x/UnrealPak.exe", "UnrealPak.exe"), ("x/a.dll", "a.dll")]), MOD_TYPE_UNREAL_PAK_TOOL);
        assert_eq!(detect(&[("LogicMods/a.pak", "a.pak")]), MOD_TYPE_BP_PAK);
        assert_eq!(detect(&[("a/a_P.pak", "a_P.pak"), ("a/a_P.utoc", "a_P.utoc")]), MOD_TYPE_PAK);
        // UE4SS logic mod markers keep paks out of ~mods and LogicMods.
        assert_eq!(detect(&[("a.pak", "a.pak"), ("enabled.txt", "enabled.txt")]), "");
        assert_eq!(detect(&[("LogicMods/a.pak", "a.pak"), ("x/.logicmod", ".logicmod")]), "");
        assert_eq!(detect(&[("x/main.dll", "Mods/PalSchema/dlls/main.dll")]), MOD_TYPE_PALSCHEMA_FRAMEWORK);
        assert_eq!(
            detect(&[("x/a.json", "Pal/Binaries/Win64/ue4ss/Mods/PalSchema/mods/X/a.json")]),
            MOD_TYPE_PALSCHEMA_SUBMODULE
        );
        assert_eq!(detect(&[("M/Scripts/main.lua", "Mods/M/Scripts/main.lua")]), MOD_TYPE_LUA_V2);
        assert_eq!(detect(&[("M/dlls/main.dll", "Mods/M/dlls/main.dll")]), MOD_TYPE_CPP);
        assert_eq!(detect(&[("readme.txt", "readme.txt")]), "");
        let explicit = [copy("a.pak", "a.pak"), Instruction::SetModType(String::new())];
        assert_eq!(detect_mod_type(&g, &explicit), "");
    }

    #[test]
    fn mod_types_deploy_where_palworld_loads_them() {
        let g = game();
        let dir = Path::new("game");
        let root = |t: &str| mod_deploy_root(&g, t, "mod-1", dir);
        assert_eq!(root(""), dir);
        assert_eq!(root(MOD_TYPE_PAK), join_rel(dir, "Pal/Content/Paks/~mods"));
        assert_eq!(root(MOD_TYPE_BP_PAK), join_rel(dir, "Pal/Content/Paks/LogicMods"));
        assert_eq!(root(MOD_TYPE_LUA_V2), join_rel(dir, "Pal/Binaries/Win64/ue4ss"));
        assert_eq!(root(MOD_TYPE_CPP), join_rel(dir, "Pal/Binaries/Win64/ue4ss"));
        assert_eq!(root(MOD_TYPE_PALSCHEMA_FRAMEWORK), join_rel(dir, "Pal/Binaries/Win64/ue4ss"));
        assert_eq!(root(MOD_TYPE_PALSCHEMA_SUBMODULE), dir);
        // The old Lua type keeps each mod in a folder of its own.
        assert_eq!(root(MOD_TYPE_LUA), join_rel(dir, "Pal/Binaries/Win64/Mods/mod-1"));
        assert!(!g.deploys(MOD_TYPE_UNREAL_PAK_TOOL) && g.deploys(MOD_TYPE_PAK));
    }

    #[test]
    fn setup_makes_the_mod_folders_and_asks_for_ue4ss() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        let dirs = UserDirs::under(&tmp.path().join("home"));
        let notes = game().setup_in(&game_dir, &dirs).unwrap();
        for d in ["Pal/Binaries/Win64/ue4ss/Mods", "Pal/Binaries/Win64/Mods", "Pal/Content/Paks/~mods"] {
            assert!(join_rel(&game_dir, d).is_dir(), "{d}");
        }
        assert!(join_rel(&game_dir, "Pal/Content/Paks/LogicMods").is_dir());
        assert_eq!(notes.len(), 1);
        assert!(notes[0].1.contains("UE4SS-Palworld.zip"), "{}", notes[0].1);
        fs::write(join_rel(&game_dir, "Pal/Binaries/Win64/dwmapi.dll"), "loader").unwrap();
        assert!(game().setup_in(&game_dir, &dirs).unwrap().is_empty());
    }

    #[test]
    fn mods_txt_entries_go_before_the_keybinds() {
        let added = add_mods_entry(DEFAULT_MODS_TXT, "BetterLua").unwrap();
        assert_eq!(
            added,
            "CheatManagerEnablerMod : 1\r\nConsoleCommandsMod : 1\r\nBPModLoaderMod : 1\r\nBetterLua : 1\r\n\
             ; Built-in keybinds, do not move up!\r\nKeybinds : 1"
        );
        assert_eq!(add_mods_entry(&added, "BetterLua"), None);
        // Whole names: "Lua" is not "BetterLua".
        let both = add_mods_entry(&added, "Lua").unwrap();
        assert!(both.contains("\r\nBetterLua : 1\r\nLua : 1\r\n;"), "{both}");
        assert_eq!(remove_mods_entry(&both, "Lua").unwrap(), added);
        assert_eq!(remove_mods_entry(&added, "Missing"), None);
        // A disabled entry is not the mod's: it gets an enabled one.
        assert!(add_mods_entry("Off : 0\r\nKeybinds : 1", "Off").unwrap().contains("Off : 1"));
        // LF files and tiny ones.
        let lf = add_mods_entry("A : 1\n\n; keys\nKeybinds : 1\n", "B").unwrap();
        assert_eq!(lf, "A : 1\r\nB : 1\r\n; keys\r\nKeybinds : 1");
        assert_eq!(add_mods_entry("", "B").unwrap(), "B : 1");
    }

    /// `after_deploy` as the engine runs it: the enabled mods in order.
    fn run_after_deploy(game_dir: &Path, staging: &Path, data: &Path, mods: &BTreeMap<String, ModEntry>) {
        let enabled: Vec<&ModEntry> = mods.values().filter(|m| m.enabled).collect();
        let dirs: Vec<PathBuf> = enabled.iter().map(|m| staging.join(&m.id)).collect();
        let deployed: Vec<DeployedMod> = enabled
            .iter()
            .zip(&dirs)
            .map(|(m, d)| DeployedMod { id: &m.id, name: &m.name, mod_type: &m.mod_type, staging: d })
            .collect();
        game().after_deploy(&DeployContext::simple(game_dir, &deployed, data)).unwrap();
    }

    #[test]
    fn a_users_own_mods_txt_gets_every_mod_folder_but_shared() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        let data = tmp.path().join("data");
        let staging = data.join("mods");
        write_tree(&game_dir, &[("Pal/Binaries/Win64/ue4ss/Mods/mods.txt", DEFAULT_MODS_TXT)]);
        write_tree(
            &staging.join("pack"),
            &[("Mods/A/Scripts/main.lua", "a"), ("Mods/B/Scripts/main.lua", "b"), ("Mods/shared/lib.lua", "s")],
        );
        let mut mods = BTreeMap::new();
        let mut entry = ModEntry::new_for_test("pack");
        entry.mod_type = MOD_TYPE_LUA_V2.to_string();
        mods.insert("pack".to_string(), entry);
        run_after_deploy(&game_dir, &staging, &data, &mods);
        let text = fs::read_to_string(mods_file(&game_dir)).unwrap();
        assert!(text.contains("\r\nA : 1\r\nB : 1\r\n; Built-in"), "{text}");
        assert!(!text.contains("shared"));

        // Without UE4SS there is no mods.txt to keep.
        let bare = tmp.path().join("bare");
        run_after_deploy(&bare, &staging, &data, &mods);
        assert!(!mods_file(&bare).exists());
    }

    #[test]
    fn mods_install_deploy_and_are_listed_in_mods_txt() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        write_tree(&game_dir, &[("Palworld.exe", "exe")]);
        let data = tmp.path().join("data");
        let staging = data.join("mods");
        let src = tmp.path().join("src");
        write_tree(&src.join("UE4SS_v3.0.1"), &ue4ss_nested());
        write_tree(&src.join("lua"), &[("BetterLua/Scripts/main.lua", "print()"), ("BetterLua/enabled.txt", "")]);
        write_tree(&src.join("cpp"), &[("CppThing/dlls/main.dll", "dll")]);
        write_tree(
            &src.join("pak"),
            &[("BigPak/BigPak_P.pak", "p"), ("BigPak/BigPak_P.utoc", "u"), ("BigPak/BigPak_P.ucas", "c")],
        );
        write_tree(&src.join("bp"), &[("LogicMods/CoolBP.pak", "p")]);
        let tool = [("UnrealPakTool/UnrealPak.exe", "e"), ("UnrealPakTool/UnrealPak-Core.dll", "d")];
        write_tree(&src.join("tool"), &tool);
        write_tree(&src.join("sub"), &[("MySub/items/sword.json", "{}")]);

        let game = game();
        let cases = [
            ("ue4ss", "UE4SS_v3.0.1", "palworld-ue4ss", ""),
            ("betterlua", "lua", "palworld-lua-installer", MOD_TYPE_LUA_V2),
            ("cppthing", "cpp", "palworld-cppmod-installer", MOD_TYPE_CPP),
            ("bigpak", "pak", "basic", MOD_TYPE_PAK),
            ("coolbp", "bp", "basic", MOD_TYPE_BP_PAK),
            ("paktool", "tool", "basic", MOD_TYPE_UNREAL_PAK_TOOL),
            ("mysub", "sub", "palworld-palschema-submodule", MOD_TYPE_PALSCHEMA_SUBMODULE),
        ];
        let mut mods = BTreeMap::new();
        for (id, dir, installer_id, mod_type) in cases {
            let outcome = install(&InstallRequest {
                archive: &src.join(dir),
                game: &game,
                game_dir: &game_dir,
                staging_root: &staging,
                folder: id,
                mod_name: id,
                choices: None,
                file_list: None,
                unattended: true,
                prompt: None,
                nexus_mod_id: None,
            })
            .unwrap();
            assert_eq!((outcome.installer.as_str(), outcome.mod_type.as_str()), (installer_id, mod_type), "{id}");
            if id == "ue4ss" {
                assert_eq!(outcome.attributes["version"], json!("3.0.1"));
            }
            let mut entry = ModEntry::new_for_test(id);
            entry.mod_type = outcome.mod_type;
            mods.insert(id.to_string(), entry);
        }

        let manifest = data.join("deployment.json");
        crate::deploy::deploy(&game, &game_dir, &staging, &mods, &manifest).unwrap();
        run_after_deploy(&game_dir, &staging, &data, &mods);
        for f in [
            "Pal/Binaries/Win64/dwmapi.dll",
            "Pal/Binaries/Win64/ue4ss/UE4SS.dll",
            "Pal/Binaries/Win64/ue4ss/Mods/BPModLoaderMod/Scripts/main.lua",
            "Pal/Binaries/Win64/ue4ss/Mods/BetterLua/Scripts/main.lua",
            "Pal/Binaries/Win64/ue4ss/Mods/CppThing/dlls/main.dll",
            "Pal/Binaries/Win64/ue4ss/Mods/PalSchema/mods/MySub/items/sword.json",
            "Pal/Binaries/Win64/ue4ss/Mods/PalSchema/mods/MySub/main.lua",
            "Pal/Content/Paks/~mods/BigPak_P.pak",
            "Pal/Content/Paks/~mods/BigPak_P.ucas",
            "Pal/Content/Paks/LogicMods/CoolBP.pak",
        ] {
            assert!(join_rel(&game_dir, f).is_file(), "{f}");
        }
        let settings = fs::read_to_string(join_rel(&game_dir, "Pal/Binaries/Win64/ue4ss/UE4SS-settings.ini")).unwrap();
        assert!(settings.contains("bUseUObjectArrayCache = false"));
        // The Unreal Pak Tool stays in staging.
        assert!(walkdir::WalkDir::new(&game_dir).into_iter().flatten().all(|e| e.file_name() != "UnrealPak.exe"));
        // mods.txt comes from UE4SS's own, with the Lua and C++ mods enabled.
        let modstxt = mods_file(&game_dir);
        assert_eq!(
            fs::read_to_string(&modstxt).unwrap(),
            "CheatManagerEnablerMod : 1\r\nConsoleCommandsMod : 1\r\nBPModLoaderMod : 1\r\nBetterLua : 1\r\n\
             CppThing : 1\r\n; Built-in keybinds, do not move up!\r\nKeybinds : 1"
        );
        assert_eq!(fs::read_to_string(staging.join("ue4ss/mods.txt.original")).unwrap(), DEFAULT_MODS_TXT);

        // Disabling a mod takes its entry out.
        mods.get_mut("betterlua").unwrap().enabled = false;
        crate::deploy::deploy(&game, &game_dir, &staging, &mods, &manifest).unwrap();
        run_after_deploy(&game_dir, &staging, &data, &mods);
        assert!(!join_rel(&game_dir, "Pal/Binaries/Win64/ue4ss/Mods/BetterLua/Scripts/main.lua").exists());
        let text = fs::read_to_string(&modstxt).unwrap();
        assert!(!text.contains("BetterLua") && text.contains("\r\nCppThing : 1\r\n"), "{text}");

        // A purge takes the rest out and leaves the user's list.
        crate::deploy::purge(&manifest).unwrap();
        game.after_purge(&PurgeContext { game_dir: &game_dir, game_data: &data }).unwrap();
        let text = fs::read_to_string(&modstxt).unwrap();
        assert!(!text.contains("CppThing") && text.contains("BPModLoaderMod : 1"), "{text}");
        assert!(!data.join(RECORD_FILE).exists());
        assert!(!join_rel(&game_dir, "Pal/Binaries/Win64/ue4ss/UE4SS.dll").exists());
    }
}
