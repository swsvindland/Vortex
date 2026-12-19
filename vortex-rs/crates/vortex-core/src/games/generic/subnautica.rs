//! Subnautica and Subnautica: Below Zero (upstream `subnautica-support` and
//! `subnautica-below-zero-support` by Tobey Blaber). The two extensions are the
//! same code with small differences, so both games share this module: the
//! installers branch on the game id, the mod types come in one list per game
//! ([`mod_types`], [`mod_types_bz`]), and so do the hooks.
//!
//! Mods load through BepInEx (`BepInEx/plugins`, `BepInEx/patchers`) or
//! through QModManager (`QMods`), which Subnautica only runs on its Steam
//! `legacy` branch. Subnautica's mod folder follows that branch, read from the
//! game's Steam app manifest as upstream does.
//!
//! Not ported: upstream's dialogs (the Subnautica 2.0 notice, the changelog,
//! Below Zero's "QModManager or BepInEx?" question, which takes its
//! recommended answer here), notifications that need the extension's stored
//! state (branch changed, "reinstall BepInEx/QModManager"), and
//! `BepInEx.AssemblyInspection.Console.exe` (a .NET tool), for which a scan of
//! the assembly's metadata names stands in.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};

use super::{Notice, UserDirs, copy, installer, join_rel, node_extname, parse_relaxed_json, read_text};
use crate::engine::Level;
use crate::games::{DeployContext, ModType, PostDeploy};
use crate::gamestore::{Kv, parse_vdf};
use crate::install::{InstallContext, Installer, Instruction, paths};

pub const SUBNAUTICA: &str = "subnautica";
pub const BELOW_ZERO: &str = "subnauticabelowzero";

/// Subnautica's Steam app id: its app manifest names the beta branch.
const STEAM_APP_ID: &str = "264710";

const BEPINEX_URL: &str = "https://www.nexusmods.com/subnautica/mods/1108";
const BEPINEX_URL_BZ: &str = "https://www.nexusmods.com/subnauticabelowzero/mods/344";
const QMM_URL: &str = "https://www.nexusmods.com/subnautica/mods/201/";
const QMM_URL_BZ: &str = "https://www.nexusmods.com/subnauticabelowzero/mods/1";

const BEPINEX_DIR: &str = "BepInEx";
const CORE_DIR: &str = "core";
const CONFIG_DIR: &str = "config";
const PLUGINS_DIR: &str = "plugins";
const PATCHERS_DIR: &str = "patchers";
const QMM_MOD_DIR: &str = "QMods";
const QMM_MOD_MANIFEST: &str = "mod.json";
/// `plugins/QModManager/QModInstaller.dll`, lowercased.
const QMM_CORE_SUFFIX: &str = "plugins/qmodmanager/qmodinstaller.dll";
/// `BepInEx/plugins/QModManager/QModInstaller.dll`, lowercased.
const QMM_CORE_PATH: &str = "bepinex/plugins/qmodmanager/qmodinstaller.dll";
const BEPINEX_5_CORE_DLL: &str = "BepInEx.dll";
const BEPINEX_6_CORE_DLL: &str = "BepInEx.Core.dll";
/// BepInEx's core files (upstream `BEPINEX_INJECTOR_CORE_FILES`).
const BEPINEX_INJECTOR_CORE_FILES: [&str; 4] =
    ["0Harmony.dll", "Mono.Cecil.dll", "MonoMod.RuntimeDetour.dll", "MonoMod.Utils.dll"];
/// The folders a mod with a mix of BepInEx content has.
const MIXED_TARGETS: [&str; 3] = [CONFIG_DIR, PLUGINS_DIR, PATCHERS_DIR];
const CUSTOMCRAFT2_FOLDER: &str = "CustomCraft2SML";
const CUSTOMCRAFT2_PLUGIN_FOLDERS: [&str; 2] = ["WorkingFiles", "Assets"];
/// A CustomPosters or CustomHullPlates add-on (MrPurple6411's format).
const ADDON_MANIFEST: &str = "info.json";
const ADDON_FILES: [&str; 3] = [ADDON_MANIFEST, "icon.png", "texture.png"];
const CUSTOMPOSTERS_FOLDER: &str = "CustomPosters";
const CUSTOMHULLPLATES_FOLDER: &str = "CustomHullPlates";

const BEPINEX_5_MOD_TYPE: &str = "bepinex-5";
const BEPINEX_6_MOD_TYPE: &str = "bepinex-6";
const QMM_4_MOD_TYPE: &str = "qmodmanager-4";
const BEPINEX_PLUGIN_MOD_TYPE: &str = "bepinex-plugin";
const BEPINEX_PATCHER_MOD_TYPE: &str = "bepinex-patcher";
const BEPINEX_MIXED_MOD_TYPE: &str = "bepinex-mixed";
const QMM_MOD_MOD_TYPE: &str = "qmodmanager-mod";
const CUSTOMHULLPLATES_PACK_MOD_TYPE: &str = "customhullplates-pack";
const CUSTOMPOSTERS_PACK_MOD_TYPE: &str = "customposters-pack";
const CUSTOMCRAFT2_PLUGIN_MOD_TYPE: &str = "customcraft2-plugin";

// ---------------------------------------------------------------------------
// Node's `path` and array functions over `/`-separated archive paths, as
// upstream uses them (its quirks decide where files go).

/// `path.dirname`: `.` for a name without a folder.
fn dirname(p: &str) -> &str {
    match p.rfind('/') {
        Some(i) => &p[..i],
        None => ".",
    }
}

/// `path.basename`.
fn basename(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// `p.split(sep)`.
fn split(p: &str) -> Vec<&str> {
    p.split('/').collect()
}

/// `Array.indexOf`: -1 when missing.
fn index_of(segments: &[&str], item: &str) -> isize {
    segments.iter().position(|s| *s == item).map_or(-1, |i| i as isize)
}

/// `Array.slice(start)`: a negative start counts from the end.
fn slice<'a, 'b>(segments: &'b [&'a str], start: isize) -> &'b [&'a str] {
    let len = segments.len() as isize;
    let start = if start < 0 { (len + start).max(0) } else { start.min(len) };
    &segments[start as usize..]
}

/// `path.join`: empty and `.` segments drop out.
fn join(parts: &[&str]) -> String {
    let segments: Vec<&str> = parts.iter().flat_map(|p| p.split('/')).filter(|s| !s.is_empty() && *s != ".").collect();
    segments.join("/")
}

/// `join(dirname(source).split(sep).slice(start).join(sep), basename(source))`,
/// how the installers here build a destination.
fn keep_from(source: &str, start: isize) -> String {
    let dirs = split(dirname(source));
    join(&[&slice(&dirs, start).join("/"), basename(source)])
}

/// The files of an archive listing, without its folders.
fn sans_dirs(files: &[String]) -> Vec<&str> {
    files.iter().filter(|f| !paths::is_dir(f)).map(String::as_str).collect()
}

fn lowercased(files: &[&str]) -> Vec<String> {
    files.iter().map(|f| f.to_lowercase()).collect()
}

fn is_dll(f: &str) -> bool {
    node_extname(f).eq_ignore_ascii_case(".dll")
}

/// All `dirs` have `name` at the place the first has it (or none has it).
fn same_place(dirs: &[Vec<&str>], name: &str) -> bool {
    let index = dirs.first().map(|d| index_of(d, name));
    dirs.iter().all(|d| Some(index_of(d, name)) == index)
}

fn is_game(ctx: &InstallContext) -> bool {
    ctx.game_id == SUBNAUTICA || ctx.game_id == BELOW_ZERO
}

// ---------------------------------------------------------------------------
// The game folder.

/// A Steam beta branch of Subnautica (upstream `SteamBetaBranch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Branch {
    Stable,
    /// The last version before the 2.0 update: the only one QModManager runs on.
    Legacy,
    Experimental,
}

fn beta_key<'a>(app_state: Option<&'a Kv>, section: &str) -> Option<&'a str> {
    app_state?.get(section)?.get("BetaKey")?.as_str()
}

/// Upstream `getBranch`: the branch Subnautica's Steam app manifest (in the
/// `steamapps` folder two levels above the game) names; `Stable` without one,
/// as for the other stores.
pub fn branch(game_dir: &Path) -> Branch {
    let Some(steamapps) = game_dir.parent().and_then(Path::parent) else { return Branch::Stable };
    let Some(text) = read_text(&steamapps.join(format!("appmanifest_{STEAM_APP_ID}.acf"))) else {
        return Branch::Stable;
    };
    let acf = parse_vdf(&text);
    let state = acf.get("AppState");
    match beta_key(state, "MountedConfig").or_else(|| beta_key(state, "UserConfig")) {
        Some("legacy") => Branch::Legacy,
        Some("experimental") => Branch::Experimental,
        _ => Branch::Stable,
    }
}

fn game_root(game_dir: &Path) -> PathBuf {
    game_dir.to_path_buf()
}

fn bepinex_root(game_dir: &Path) -> PathBuf {
    game_dir.join(BEPINEX_DIR)
}

fn bepinex_plugins(game_dir: &Path) -> PathBuf {
    game_dir.join(BEPINEX_DIR).join(PLUGINS_DIR)
}

fn qmods(game_dir: &Path) -> PathBuf {
    game_dir.join(QMM_MOD_DIR)
}

/// Subnautica's `getModPath`: `QMods` on the `legacy` branch, else BepInEx's
/// plugins folder.
fn sn_mod_path(game_dir: &Path) -> PathBuf {
    match branch(game_dir) {
        Branch::Legacy => qmods(game_dir),
        _ => bepinex_plugins(game_dir),
    }
}

/// Subnautica's mod path (upstream `queryModPath`), for the table's `mod_dir`.
pub fn mod_dir(game_dir: &Path, _dirs: &UserDirs) -> PathBuf {
    sn_mod_path(game_dir)
}

/// Upstream `isBepInExCoreFileInstalled`.
fn bepinex_core_installed(game_dir: &Path) -> bool {
    let core = game_dir.join(BEPINEX_DIR).join(CORE_DIR);
    core.join(BEPINEX_5_CORE_DLL).is_file() || core.join(BEPINEX_6_CORE_DLL).is_file()
}

/// Below Zero's `isQModManagerEnabled && areAnyQModsEnabled`, from what the
/// last deploy put in the game folder (installers don't see which mods are
/// enabled): QModManager and a QMod with its `mod.json`.
fn qmods_in_use(game_dir: &Path) -> bool {
    join_rel(game_dir, "BepInEx/plugins/QModManager/QModInstaller.dll").is_file()
        && std::fs::read_dir(qmods(game_dir))
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().join(QMM_MOD_MANIFEST).is_file())
}

/// Upstream `getGameVersion`: the version Unity's build writes next to the
/// game's data, else the executable's or Unity player's product version.
fn game_version(game_dir: &Path, data_dir: &str, exe: &str) -> Option<String> {
    let status = join_rel(game_dir, &format!("{data_dir}/StreamingAssets/SNUnmanagedData/plastic_status.ignore"));
    if let Some(text) = read_text(&status) {
        return Some(text.trim().to_string());
    }
    crate::games::exe_product_version(&game_dir.join(exe))
        .or_else(|| crate::games::exe_product_version(&game_dir.join("UnityPlayer.dll")))
}

/// Subnautica's version, for the table's `version`.
pub fn version(game_dir: &Path) -> Option<String> {
    game_version(game_dir, "Subnautica_Data", "Subnautica.exe")
}

/// Below Zero's version, for the table's `version`.
pub fn version_bz(game_dir: &Path) -> Option<String> {
    game_version(game_dir, "SubnauticaZero_Data", "SubnauticaZero.exe")
}

// ---------------------------------------------------------------------------
// Installers (upstream `installers/*.ts`), shared by both games.

/// Both games' installers; each tells the games apart by `ctx.game_id`.
pub fn installers() -> Vec<Arc<dyn Installer>> {
    vec![
        installer("bepinex-patcher", 25, test_bepinex_patcher, install_bepinex_patcher),
        installer("bepinex-plugin", 35, test_bepinex_plugin, install_bepinex_plugin),
        installer("mrpurple6411-addon-pack", 41, test_addon_pack, install_addon_pack),
        installer("customcraft2-plugin", 42, test_customcraft2, install_customcraft2),
        installer("bepinex", 50, test_bepinex, install_bepinex),
        installer("bepinex-mixed", 60, test_bepinex_mixed, install_bepinex_mixed),
    ]
}

/// `BepInEx/core/<file>`, lowercased.
fn core_path(file: &str) -> String {
    format!("bepinex/core/{}", file.to_lowercase())
}

/// All of BepInEx's core files are in `BepInEx/core` (`lower`: lowercased paths).
fn has_injector_core(lower: &[String]) -> bool {
    BEPINEX_INJECTOR_CORE_FILES.iter().all(|f| lower.contains(&core_path(f)))
}

/// `installers/bepinex.ts`: BepInEx itself (5 or 6), with its `BepInEx`
/// folder at the top of the archive, and not QModManager's bundled copy.
fn test_bepinex(files: &[String], ctx: &InstallContext) -> bool {
    let lower = lowercased(&sans_dirs(files));
    is_game(ctx)
        && lower.iter().any(|f| f.split('/').next() == Some("bepinex"))
        && !lower.iter().any(|f| f == QMM_CORE_PATH)
        && (lower.contains(&core_path(BEPINEX_5_CORE_DLL)) || lower.contains(&core_path(BEPINEX_6_CORE_DLL)))
        && has_injector_core(&lower)
}

/// The archive as it is. Packs for QModManager setups (Subnautica's `legacy`
/// branch; Below Zero with QModManager and QMods in use) ship a
/// `BepInEx.legacy.cfg`, which then becomes `BepInEx.cfg`; the stable one is
/// kept as `BepInEx.stable.cfg`.
fn install_bepinex(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let sans = sans_dirs(files);
    let config = |name: &str| {
        let in_config = |f: &str| basename(dirname(f)).to_lowercase() == CONFIG_DIR;
        sans.iter().copied().find(|f| basename(f).to_lowercase() == name && in_config(f))
    };
    let legacy_config = config("bepinex.legacy.cfg");
    let stable_config = config("bepinex.cfg");
    let legacy = match ctx.game_id {
        BELOW_ZERO => qmods_in_use(ctx.game_dir),
        _ => branch(ctx.game_dir) == Branch::Legacy,
    };
    let mut out = Vec::new();
    for source in sans.iter().copied() {
        let mut destination = source.to_string();
        if let (true, Some(legacy_cfg), Some(stable_cfg)) = (legacy, legacy_config, stable_config) {
            if source == legacy_cfg {
                let name: Vec<&str> = basename(source).split('.').filter(|x| *x != "legacy").collect();
                destination = join(&[dirname(source), &name.join(".")]);
            } else if source == stable_cfg {
                let mut name: Vec<&str> = basename(source).split('.').collect();
                name.insert(name.len() - 1, "stable");
                destination = join(&[dirname(source), &name.join(".")]);
            }
        }
        // Upstream's filter: only the legacy config may become the stable one's path.
        if legacy && legacy_config.is_some_and(|l| l != source) && Some(destination.as_str()) == stable_config {
            continue;
        }
        out.push(copy(source, &destination));
    }
    Ok(out)
}

/// `installers/bepinex-plugin.ts`: assemblies, all at the same depth below a
/// `plugins` folder (or none in one), and not BepInEx itself.
fn test_bepinex_plugin(files: &[String], ctx: &InstallContext) -> bool {
    let lower = lowercased(&sans_dirs(files));
    let dirs: Vec<Vec<&str>> = lower.iter().filter(|f| is_dll(f)).map(|f| split(dirname(f))).collect();
    is_game(ctx) && !dirs.is_empty() && same_place(&dirs, PLUGINS_DIR) && !has_injector_core(&lower)
}

/// The files beside the first assembly's folder, from below `plugins` (or
/// `QMods` for a QModManager mod). A mod that is also a QModManager mod loses
/// its `mod.json` when it installs as a plugin.
fn install_bepinex_plugin(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let sans = sans_dirs(files);
    let assembly = *sans.iter().find(|f| is_dll(f)).context("the mod has no assembly")?;
    let assembly_segments = split(assembly);
    let assembly_dir = basename(dirname(assembly));
    let assembly_dir_index = index_of(&assembly_segments, assembly_dir);
    let filtered: Vec<&str> =
        sans.iter().copied().filter(|f| index_of(&split(f), assembly_dir) == assembly_dir_index).collect();
    let mod_type = plugin_mod_type(&filtered, ctx);
    let index = index_of(&assembly_segments, if mod_type == QMM_MOD_MOD_TYPE { QMM_MOD_DIR } else { PLUGINS_DIR });
    let drop_manifest = mod_type != QMM_MOD_MOD_TYPE && has_qmm_manifest(&filtered);
    Ok(filtered
        .iter()
        .map(|source| (source, keep_from(source, index + 1)))
        .filter(|(_, destination)| !(drop_manifest && basename(destination).to_lowercase() == QMM_MOD_MANIFEST))
        .map(|(source, destination)| copy(source, &destination))
        .collect())
}

fn has_qmm_manifest(files: &[&str]) -> bool {
    files.iter().any(|f| basename(f).to_lowercase() == QMM_MOD_MANIFEST)
}

/// Upstream `getModType`: a mod with a QModManager manifest is a QModManager
/// mod, unless its assemblies are also BepInEx plugins and QModManager can't
/// run (Subnautica off the `legacy` branch). Below Zero asks the user then;
/// BepInEx is the answer it recommends.
fn plugin_mod_type(files: &[&str], ctx: &InstallContext) -> &'static str {
    if !has_qmm_manifest(files) {
        return BEPINEX_PLUGIN_MOD_TYPE;
    }
    let plugins = || has_bepinex_plugins(files, ctx.extracted);
    let plugin = match ctx.game_id {
        BELOW_ZERO => plugins(),
        _ => branch(ctx.game_dir) != Branch::Legacy && plugins(),
    };
    if plugin { BEPINEX_PLUGIN_MOD_TYPE } else { QMM_MOD_MOD_TYPE }
}

/// Upstream asks `BepInEx.AssemblyInspection.Console.exe` (a .NET tool)
/// whether an assembly has BepInEx plugins. Without .NET: a plugin class
/// derives from `BaseUnityPlugin` and carries `[BepInPlugin]`, so both names
/// are in its assembly's metadata strings.
fn has_bepinex_plugins(files: &[&str], extracted: &Path) -> bool {
    files
        .iter()
        .filter(|f| is_dll(f))
        .any(|f| std::fs::read(join_rel(extracted, f)).is_ok_and(|bytes| names_bepinex_plugin(&bytes)))
}

fn names_bepinex_plugin(assembly: &[u8]) -> bool {
    let has = |needle: &[u8]| assembly.windows(needle.len()).any(|w| w == needle);
    has(b"BaseUnityPlugin\0") && has(b"BepInPlugin\0")
}

/// `installers/bepinex-patcher.ts`: assemblies, the first in a `patchers`
/// folder and all at the same depth below it.
fn test_bepinex_patcher(files: &[String], ctx: &InstallContext) -> bool {
    let lower = lowercased(&sans_dirs(files));
    let dirs: Vec<Vec<&str>> = lower.iter().filter(|f| is_dll(f)).map(|f| split(dirname(f))).collect();
    is_game(ctx) && dirs.first().is_some_and(|d| d.contains(&PATCHERS_DIR)) && same_place(&dirs, PATCHERS_DIR)
}

/// The files beside the first assembly's folder, from `patchers` on (the
/// mod type deploys to `BepInEx`).
fn install_bepinex_patcher(files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let sans = sans_dirs(files);
    let assembly = *sans.iter().find(|f| is_dll(f)).context("the mod has no assembly")?;
    let segments = split(assembly);
    let assembly_dir = basename(dirname(assembly));
    let assembly_dir_index = index_of(&segments, assembly_dir);
    // Upstream matches `patchers` in the archive's own case; a miss keeps the last folder (`slice(-1)`).
    let index = index_of(&segments, PATCHERS_DIR);
    Ok(sans
        .iter()
        .filter(|f| index_of(&split(f), assembly_dir) == assembly_dir_index)
        .map(|source| copy(source, &keep_from(source, index)))
        .collect())
}

/// `installers/bepinex-mixed.ts`: anything with a `config`, `plugins` or
/// `patchers` folder.
fn test_bepinex_mixed(files: &[String], ctx: &InstallContext) -> bool {
    let lower = lowercased(&sans_dirs(files));
    is_game(ctx)
        && lower.iter().any(|f| {
            let dirs = split(dirname(f));
            MIXED_TARGETS.iter().any(|t| dirs.contains(t))
        })
}

/// The files from below `BepInEx` (if there is one), without BepInEx's core.
/// QModManager 4 (which ships BepInEx) keeps its old Harmony versions and
/// leaves out BepInEx's config.
fn install_bepinex_mixed(files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let sans = sans_dirs(files);
    let is_qmm = sans.iter().any(|f| f.to_lowercase() == QMM_CORE_PATH);
    let has_bepinex = sans.iter().any(|f| dirname(f).to_lowercase().split('/').next() == Some("bepinex"));
    let index: usize = if has_bepinex { 1 } else { 0 };
    let keep = |f: &str| {
        let segments = split(f);
        let name = basename(f).to_lowercase();
        segments.len() > index
            && (segments[index].to_lowercase() != CORE_DIR
                || (is_qmm && ["0harmony109.dll", "0harmony12.dll"].contains(&name.as_str())))
            && (!is_qmm || name != "bepinex.cfg")
    };
    Ok(sans
        .iter()
        .copied()
        .filter(|f| keep(f))
        .map(|source| copy(source, &keep_from(source, index as isize)))
        .collect())
}

/// `installers/mrpurple6411-addon-pack.ts`: CustomPosters and CustomHullPlates
/// add-ons (`info.json`, `icon.png`, `texture.png`); on Below Zero, only
/// without assemblies.
fn test_addon_pack(files: &[String], ctx: &InstallContext) -> bool {
    let sans = sans_dirs(files);
    let names: Vec<String> = sans.iter().map(|f| basename(f).to_lowercase()).collect();
    is_game(ctx)
        && ADDON_FILES.iter().all(|f| names.iter().any(|n| n == f))
        && (ctx.game_id != BELOW_ZERO || !sans.iter().any(|f| is_dll(f)))
}

/// Each add-on's folder goes to `CustomPosters/Posters/<add-on>` (a manifest
/// with an `Orientation`) or `CustomHullPlates/HullPlates/<add-on>`.
///
/// Upstream bug fixed: an add-on with its manifest at the top of the archive
/// (named by its `InternalName`) installed nothing.
fn install_addon_pack(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let sans = sans_dirs(files);
    let manifests: Vec<&str> = sans.iter().copied().filter(|f| basename(f).to_lowercase() == ADDON_MANIFEST).collect();
    let first = manifests.first().copied().unwrap_or("");
    // Only manifests at the first one's depth below its grandparent. Upstream
    // looks for the folder's own name among lowercased ones, as here.
    let root_dir = basename(dirname(dirname(first)));
    let first_dir = dirname(first).to_lowercase();
    let index = index_of(&split(&first_dir), root_dir);
    let at_top = |m: &str| dirname(m) == ".";
    let filtered = manifests.iter().copied().filter(|m| {
        if at_top(first) { at_top(m) } else { index_of(&split(&m.to_lowercase()), root_dir) == index }
    });
    let mut posters = Vec::new();
    let mut hull_plates = Vec::new();
    for manifest in filtered {
        let data = read_manifest(ctx.extracted, manifest)?;
        if data.as_object().is_some_and(|o| o.contains_key("Orientation")) {
            posters.push(manifest);
        } else {
            hull_plates.push(manifest);
        }
    }
    let mut out = Vec::new();
    for (manifests, folder, kind) in
        [(posters, CUSTOMPOSTERS_FOLDER, "Posters"), (hull_plates, CUSTOMHULLPLATES_FOLDER, "HullPlates")]
    {
        for manifest in manifests {
            let name = addon_name(manifest, ctx.extracted)?;
            let index = index_of(&split(manifest), basename(dirname(manifest)));
            for source in sans.iter().copied().filter(|f| dirname(f) == dirname(manifest)) {
                let dirs = split(dirname(source));
                let rest = slice(&dirs, index + 1).join("/");
                out.push(copy(source, &join(&[folder, kind, &name, &rest, basename(source)])));
            }
        }
    }
    Ok(out)
}

fn read_manifest(extracted: &Path, manifest: &str) -> Result<serde_json::Value> {
    read_text(&join_rel(extracted, manifest))
        .and_then(|text| parse_relaxed_json(&text))
        .with_context(|| format!("Failed to parse {ADDON_MANIFEST} ({manifest})"))
}

/// Upstream `getAddonName`: the manifest's folder, or its `InternalName` for
/// one at the top of the archive.
fn addon_name(manifest: &str, extracted: &Path) -> Result<String> {
    let folder = basename(dirname(manifest));
    if folder != "." {
        return Ok(folder.to_string());
    }
    match read_manifest(extracted, manifest)?.get("InternalName") {
        Some(serde_json::Value::String(name)) => Ok(name.clone()),
        Some(_) => bail!("Failed to parse {ADDON_MANIFEST}: 'InternalName' is not a string"),
        None => bail!("Failed to parse {ADDON_MANIFEST}: missing property 'InternalName'"),
    }
}

/// `installers/customcraft2-plugin.ts` (Subnautica only: Below Zero's
/// extension has it but doesn't register it): files directly in a
/// `WorkingFiles` or `Assets` folder.
fn test_customcraft2(files: &[String], ctx: &InstallContext) -> bool {
    let lower = lowercased(&sans_dirs(files));
    ctx.game_id == SUBNAUTICA
        && CUSTOMCRAFT2_PLUGIN_FOLDERS.iter().any(|folder| {
            let folder = folder.to_lowercase();
            lower.iter().any(|f| basename(dirname(f)) == folder)
        })
}

/// The files with `CustomCraft2SML` in their path, from below that folder,
/// into `CustomCraft2SML`.
fn install_customcraft2(files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let folder = CUSTOMCRAFT2_FOLDER.to_lowercase();
    let filtered: Vec<&str> = sans_dirs(files).into_iter().filter(|f| f.to_lowercase().contains(&folder)).collect();
    let index = filtered.first().map_or(-1, |f| index_of(&split(&dirname(f).to_lowercase()), &folder));
    Ok(filtered
        .iter()
        .map(|source| {
            let dirs = split(dirname(source));
            let rest = slice(&dirs, index + 1).join("/");
            copy(source, &join(&[CUSTOMCRAFT2_FOLDER, &rest, basename(source)]))
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Mod types (upstream `mod-types/*.ts`), in upstream's registration order
// (it breaks ties between equal priorities).

/// The mod types both games have.
fn shared_mod_types() -> Vec<ModType> {
    vec![
        ModType { id: BEPINEX_5_MOD_TYPE, priority: 50, target: game_root, test: Some(is_bepinex_5) },
        ModType { id: BEPINEX_6_MOD_TYPE, priority: 50, target: game_root, test: Some(is_bepinex_6) },
        ModType { id: QMM_4_MOD_TYPE, priority: 50, target: bepinex_root, test: Some(is_qmm_4) },
        ModType { id: BEPINEX_PLUGIN_MOD_TYPE, priority: 90, target: bepinex_plugins, test: Some(is_bepinex_plugin) },
        ModType { id: BEPINEX_PATCHER_MOD_TYPE, priority: 80, target: bepinex_root, test: Some(is_bepinex_patcher) },
        ModType { id: BEPINEX_MIXED_MOD_TYPE, priority: 100, target: bepinex_root, test: Some(is_bepinex_mixed) },
        ModType { id: QMM_MOD_MOD_TYPE, priority: 80, target: qmods, test: Some(is_qmm_mod) },
    ]
}

/// Subnautica's mod types: the add-on types deploy to the mod path, which
/// follows the Steam branch.
pub fn mod_types() -> Vec<ModType> {
    let mut types = shared_mod_types();
    types.extend([
        ModType { id: CUSTOMHULLPLATES_PACK_MOD_TYPE, priority: 90, target: sn_mod_path, test: Some(is_hull_plates) },
        ModType { id: CUSTOMPOSTERS_PACK_MOD_TYPE, priority: 90, target: sn_mod_path, test: Some(is_posters) },
        ModType {
            id: CUSTOMCRAFT2_PLUGIN_MOD_TYPE,
            priority: 90,
            target: sn_mod_path,
            test: Some(is_customcraft2_plugin),
        },
    ]);
    types
}

/// Below Zero's mod types: the add-on types deploy to `QMods`, and there is
/// no CustomCraft2 type.
pub fn mod_types_bz() -> Vec<ModType> {
    let mut types = shared_mod_types();
    types.extend([
        ModType { id: CUSTOMHULLPLATES_PACK_MOD_TYPE, priority: 90, target: qmods, test: Some(is_hull_plates_bz) },
        ModType { id: CUSTOMPOSTERS_PACK_MOD_TYPE, priority: 90, target: qmods, test: Some(is_posters_bz) },
    ]);
    types
}

/// Copy destinations, lowercased (upstream `copyDestinationsLowerCase`).
fn destinations(instructions: &[Instruction]) -> Vec<String> {
    instructions
        .iter()
        .filter_map(|i| match i {
            Instruction::Copy { destination, .. } if !destination.is_empty() => Some(destination.to_lowercase()),
            _ => None,
        })
        .collect()
}

fn destination_dirs(destinations: &[String]) -> Vec<Vec<&str>> {
    destinations.iter().map(|d| split(dirname(d))).collect()
}

/// BepInEx at the mod's top, with its core and `core_dll`, and not
/// QModManager's bundled copy.
fn is_bepinex_pack(instructions: &[Instruction], core_dll: &str) -> bool {
    let d = destinations(instructions);
    d.iter().any(|x| x.split('/').next() == Some("bepinex"))
        && !d.iter().any(|x| x == QMM_CORE_PATH)
        && has_injector_core(&d)
        && d.contains(&core_path(core_dll))
}

fn is_bepinex_5(instructions: &[Instruction]) -> bool {
    is_bepinex_pack(instructions, BEPINEX_5_CORE_DLL)
}

fn is_bepinex_6(instructions: &[Instruction]) -> bool {
    is_bepinex_pack(instructions, BEPINEX_6_CORE_DLL)
}

/// QModManager 4 itself.
fn is_qmm_4(instructions: &[Instruction]) -> bool {
    destinations(instructions).iter().any(|d| d.ends_with(QMM_CORE_SUFFIX))
}

/// Assemblies, all at the same depth below `plugins` (or none in it).
fn is_bepinex_plugin(instructions: &[Instruction]) -> bool {
    let d = destinations(instructions);
    d.iter().any(|x| is_dll(x)) && same_place(&destination_dirs(&d), PLUGINS_DIR)
}

/// Assemblies, everything in `patchers`.
fn is_bepinex_patcher(instructions: &[Instruction]) -> bool {
    let d = destinations(instructions);
    d.iter().any(|x| is_dll(x)) && destination_dirs(&d).iter().all(|dirs| index_of(dirs, PATCHERS_DIR) == 0)
}

/// A `config`, `plugins` or `patchers` folder somewhere.
fn is_bepinex_mixed(instructions: &[Instruction]) -> bool {
    let d = destinations(instructions);
    destination_dirs(&d).iter().any(|dirs| MIXED_TARGETS.iter().any(|t| dirs.contains(t)))
}

/// One `mod.json`, an assembly, and every file at the same depth below the
/// manifest's folder.
fn is_qmm_mod(instructions: &[Instruction]) -> bool {
    let d = destinations(instructions);
    let manifests: Vec<&String> = d.iter().filter(|x| basename(x) == QMM_MOD_MANIFEST).collect();
    let manifest_dir = basename(dirname(manifests.first().map_or("", |m| m.as_str())));
    manifests.len() == 1 && d.iter().any(|x| is_dll(x)) && same_place(&destination_dirs(&d), manifest_dir)
}

/// An add-on pack whose first manifest has `folder` `levels` folders up.
/// Subnautica looks two levels up, Below Zero three: the add-on installer
/// writes `CustomPosters/Posters/<add-on>/info.json`, so only Below Zero's
/// test matches what it installs; on Subnautica those mods keep the default
/// type, which deploys to the same folder.
fn is_addon_pack(instructions: &[Instruction], levels: usize, folder: &str) -> bool {
    let d = destinations(instructions);
    let mut root = d.iter().find(|x| basename(x) == ADDON_MANIFEST).map_or("", |m| m.as_str());
    for _ in 0..levels {
        root = dirname(root);
    }
    let root_dir = basename(root);
    root_dir == folder.to_lowercase()
        && same_place(&destination_dirs(&d), root_dir)
        && ADDON_FILES.iter().all(|f| d.iter().any(|x| basename(x) == *f))
}

fn is_hull_plates(instructions: &[Instruction]) -> bool {
    is_addon_pack(instructions, 2, CUSTOMHULLPLATES_FOLDER)
}

fn is_posters(instructions: &[Instruction]) -> bool {
    is_addon_pack(instructions, 2, CUSTOMPOSTERS_FOLDER)
}

fn is_hull_plates_bz(instructions: &[Instruction]) -> bool {
    is_addon_pack(instructions, 3, CUSTOMHULLPLATES_FOLDER)
}

fn is_posters_bz(instructions: &[Instruction]) -> bool {
    is_addon_pack(instructions, 3, CUSTOMPOSTERS_FOLDER)
}

/// Files directly in `WorkingFiles` or `Assets`, all from the same depth
/// below a `CustomCraft2SML` folder in the archive.
fn is_customcraft2_plugin(instructions: &[Instruction]) -> bool {
    let d = destinations(instructions);
    let sources: Vec<String> = instructions
        .iter()
        .filter_map(|i| match i {
            Instruction::Copy { source, .. } if !source.is_empty() => Some(dirname(source).to_lowercase()),
            _ => None,
        })
        .collect();
    let source_dirs: Vec<Vec<&str>> = sources.iter().map(|s| split(s)).collect();
    CUSTOMCRAFT2_PLUGIN_FOLDERS.iter().any(|folder| {
        let folder = folder.to_lowercase();
        d.iter().any(|x| basename(dirname(x)) == folder)
    }) && same_place(&source_dirs, &CUSTOMCRAFT2_FOLDER.to_lowercase())
}

// ---------------------------------------------------------------------------
// Setup and deploy hooks (upstream `validateBepInEx`, `validateQModManager`).

/// BepInEx is neither an enabled mod (`mod_types`) nor in the game folder.
fn bepinex_missing(game_dir: &Path, mod_types: &[&str], game: &str, url: &str) -> Option<Notice> {
    let enabled = mod_types.iter().any(|t| *t == BEPINEX_5_MOD_TYPE || *t == BEPINEX_6_MOD_TYPE);
    (!enabled && !bepinex_core_installed(game_dir)).then(|| {
        (Level::Warning, format!("BepInEx is not installed. BepInEx is required to mod {game}. Get it from {url}"))
    })
}

fn qmm_missing(url: &str) -> Notice {
    (Level::Warning, format!("QModManager is not installed. QModManager is required to use QMods. Get it from {url}"))
}

/// Subnautica's `validateQModManager`: QModManager runs on the `legacy`
/// branch only, and QMods need it there.
fn validate_qmm(game_dir: &Path, mod_types: &[&str]) -> Option<Notice> {
    let qmm = mod_types.contains(&QMM_4_MOD_TYPE);
    let qmods = mod_types.contains(&QMM_MOD_MOD_TYPE);
    match branch(game_dir) {
        Branch::Legacy => (!qmm && qmods).then(|| qmm_missing(QMM_URL)),
        _ => qmm.then(|| {
            (Level::Error, "Disable QMM or switch to legacy branch. Using QModManager may cause issues.".to_string())
        }),
    }
}

fn enabled_types<'a>(ctx: &'a DeployContext) -> Vec<&'a str> {
    ctx.mods.iter().map(|m| m.mod_type).collect()
}

/// Subnautica's `setup`, after the table's `ensure_dirs` made `QMods` and
/// `BepInEx/plugins`: BepInEx is required.
pub fn setup(game_dir: &Path, _dirs: &UserDirs) -> Result<Vec<Notice>> {
    Ok(bepinex_missing(game_dir, &[], "Subnautica", BEPINEX_URL).into_iter().collect())
}

/// Below Zero's `setup`.
pub fn setup_bz(game_dir: &Path, _dirs: &UserDirs) -> Result<Vec<Notice>> {
    Ok(bepinex_missing(game_dir, &[], "Subnautica: Below Zero", BEPINEX_URL_BZ).into_iter().collect())
}

/// Subnautica's `did-deploy`: BepInEx is there, QModManager matches the branch.
pub fn after_deploy(ctx: &DeployContext) -> Result<PostDeploy> {
    let types = enabled_types(ctx);
    let notices =
        [bepinex_missing(ctx.game_dir, &types, "Subnautica", BEPINEX_URL), validate_qmm(ctx.game_dir, &types)];
    Ok(PostDeploy { notices: notices.into_iter().flatten().collect(), ..Default::default() })
}

/// Below Zero's `did-deploy`: BepInEx is there, and QModManager when QMods are.
pub fn after_deploy_bz(ctx: &DeployContext) -> Result<PostDeploy> {
    let types = enabled_types(ctx);
    let qmm = (!types.contains(&QMM_4_MOD_TYPE) && types.contains(&QMM_MOD_MOD_TYPE)).then(|| qmm_missing(QMM_URL_BZ));
    let notices = [bepinex_missing(ctx.game_dir, &types, "Subnautica: Below Zero", BEPINEX_URL_BZ), qmm];
    Ok(PostDeploy { notices: notices.into_iter().flatten().collect(), ..Default::default() })
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;

    use super::*;
    use crate::games::generic::{GameDef, GenericGame, Loc};
    use crate::games::{DeployedMod, GameSupport, detect_mod_type, mod_type_target};

    /// The table entries as the report asks for them.
    static SN: GameDef = GameDef {
        id: SUBNAUTICA,
        name: "Subnautica",
        domain: SUBNAUTICA,
        required_files: &["Subnautica.exe"],
        executables: &["Subnautica.exe"],
        mod_path: Loc::game("BepInEx/plugins"),
        mod_dir: Some(mod_dir),
        ensure_dirs: &[Loc::game("QMods"), Loc::game("BepInEx/plugins")],
        installers,
        mod_types,
        setup: Some(setup),
        after_deploy: Some(after_deploy),
        version: Some(version),
        ..GameDef::DEFAULT
    };

    static BZ: GameDef = GameDef {
        id: BELOW_ZERO,
        name: "Subnautica: Below Zero",
        domain: BELOW_ZERO,
        required_files: &["SubnauticaZero.exe"],
        executables: &["SubnauticaZero.exe"],
        mod_path: Loc::game("BepInEx/plugins"),
        ensure_dirs: &[Loc::game("QMods"), Loc::game("BepInEx/plugins")],
        installers,
        mod_types: mod_types_bz,
        setup: Some(setup_bz),
        after_deploy: Some(after_deploy_bz),
        version: Some(version_bz),
        ..GameDef::DEFAULT
    };

    /// A plugin assembly's metadata strings, as far as the scan looks.
    const PLUGIN_DLL: &[u8] = b"MZ\x90\0#Strings\0BepInEx\0BaseUnityPlugin\0BepInPlugin\0Awake\0";

    /// Every file and its folders, sorted, as the pipeline lists an archive.
    fn listing(files: &[&str]) -> Vec<String> {
        let mut out = BTreeSet::new();
        for f in files {
            out.insert(f.to_string());
            let mut p = *f;
            while let Some(i) = p.rfind('/') {
                p = &p[..i];
                out.insert(format!("{p}/"));
            }
        }
        out.into_iter().collect()
    }

    fn ctx<'a>(game_id: &'a str, game_dir: &'a Path, extracted: &'a Path) -> InstallContext<'a> {
        InstallContext {
            game_id,
            game_dir,
            extracted,
            archive_name: "a.zip",
            mod_name: "A Mod",
            choices: None,
            unattended: true,
            prompt: None,
        }
    }

    fn copies(instructions: &[Instruction]) -> Vec<(String, String)> {
        instructions
            .iter()
            .filter_map(|i| match i {
                Instruction::Copy { source, destination } => Some((source.clone(), destination.clone())),
                _ => None,
            })
            .collect()
    }

    fn dests(instructions: &[Instruction]) -> Vec<String> {
        let mut d: Vec<String> = copies(instructions).into_iter().map(|(_, d)| d).collect();
        d.sort();
        d
    }

    fn write_tree(root: &Path, files: &[(&str, &[u8])]) {
        for (rel, data) in files {
            let path = join_rel(root, rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }
    }

    /// A game folder that need not exist: Subnautica looks for its Steam app
    /// manifest two levels up, which must stay inside the temporary folder.
    fn game_in(root: &Path) -> PathBuf {
        root.join("steamapps").join("common").join("Subnautica")
    }

    /// A game folder at `steamapps/common/Subnautica`, with Subnautica's app
    /// manifest naming `beta` if given.
    fn steam_game(root: &Path, beta: Option<&str>) -> PathBuf {
        let game_dir = root.join("steamapps").join("common").join("Subnautica");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("Subnautica.exe"), "exe").unwrap();
        if let Some(beta) = beta {
            let acf = format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\t\"264710\"\n\t\"installdir\"\t\t\"Subnautica\"\n\
                 \t\"UserConfig\"\n\t{{\n\t\t\"language\"\t\t\"english\"\n\t\t\"BetaKey\"\t\t\"{beta}\"\n\t}}\n}}\n"
            );
            fs::write(root.join("steamapps").join("appmanifest_264710.acf"), acf).unwrap();
        }
        game_dir
    }

    const PACK: &[&str] = &[
        "BepInEx/config/BepInEx.cfg",
        "BepInEx/config/BepInEx.legacy.cfg",
        "BepInEx/core/0Harmony.dll",
        "BepInEx/core/BepInEx.dll",
        "BepInEx/core/BepInEx.Preloader.dll",
        "BepInEx/core/Mono.Cecil.dll",
        "BepInEx/core/MonoMod.RuntimeDetour.dll",
        "BepInEx/core/MonoMod.Utils.dll",
        "BepInEx/plugins/Tobey/Tobey.BepInEx.ConfigHandler.dll",
        "changelog.txt",
        "doorstop_config.ini",
        "winhttp.dll",
    ];

    #[test]
    fn bepinex_installs_as_it_is_and_deploys_into_the_game_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let g = game_in(tmp.path());
        let files = listing(PACK);
        let c = ctx(SUBNAUTICA, &g, tmp.path());
        assert!(test_bepinex(&files, &c));
        assert!(test_bepinex(&files, &ctx(BELOW_ZERO, &g, tmp.path())));
        assert!(!test_bepinex(&files, &ctx("valheim", &g, tmp.path())));
        // Not the plugin or patcher installers, which run first.
        assert!(!test_bepinex_plugin(&files, &c) && !test_bepinex_patcher(&files, &c));
        let out = install_bepinex(&files, &c).unwrap();
        assert!(copies(&out).iter().all(|(s, d)| s == d));
        assert_eq!(copies(&out).len(), PACK.len());
        let game = GenericGame(&SN);
        assert_eq!(detect_mod_type(&game, &out), BEPINEX_5_MOD_TYPE);
        assert_eq!(mod_type_target(&game, BEPINEX_5_MOD_TYPE, &g), g);

        // BepInEx 6, and QModManager's copy (not this installer's).
        let six: Vec<String> = PACK.iter().map(|f| f.replace("BepInEx.dll", "BepInEx.Core.dll")).collect();
        let six: Vec<&str> = six.iter().map(String::as_str).collect();
        let out = install_bepinex(&listing(&six), &c).unwrap();
        assert_eq!(detect_mod_type(&game, &out), BEPINEX_6_MOD_TYPE);
        let mut qmm = PACK.to_vec();
        qmm.push("BepInEx/plugins/QModManager/QModInstaller.dll");
        assert!(!test_bepinex(&listing(&qmm), &c));
    }

    #[test]
    fn the_steam_branch_comes_from_the_app_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = steam_game(tmp.path(), None);
        assert_eq!(branch(&game_dir), Branch::Stable);
        assert_eq!(mod_dir(&game_dir, &UserDirs::under(tmp.path())), game_dir.join("BepInEx").join("plugins"));
        let game_dir = steam_game(tmp.path(), Some("legacy"));
        assert_eq!(branch(&game_dir), Branch::Legacy);
        assert_eq!(mod_dir(&game_dir, &UserDirs::under(tmp.path())), game_dir.join("QMods"));
        let game = GenericGame(&SN);
        assert_eq!(game.mod_dir(&game_dir), game_dir.join("QMods"));
        assert_eq!(mod_type_target(&game, CUSTOMCRAFT2_PLUGIN_MOD_TYPE, &game_dir), game_dir.join("QMods"));
        steam_game(tmp.path(), Some("public_beta"));
        assert_eq!(branch(&game_dir), Branch::Stable);
        // The mounted branch wins over the chosen one.
        let acf = "\"AppState\" { \"MountedConfig\" { \"BetaKey\" \"experimental\" } \
                   \"UserConfig\" { \"BetaKey\" \"legacy\" } }";
        fs::write(tmp.path().join("steamapps/appmanifest_264710.acf"), acf).unwrap();
        assert_eq!(branch(&game_dir), Branch::Experimental);
    }

    #[test]
    fn the_legacy_setup_gets_the_legacy_bepinex_config() {
        let tmp = tempfile::tempdir().unwrap();
        let files = listing(PACK);
        let game_dir = steam_game(tmp.path(), Some("legacy"));
        let out = install_bepinex(&files, &ctx(SUBNAUTICA, &game_dir, tmp.path())).unwrap();
        let c = copies(&out);
        assert!(c.contains(&("BepInEx/config/BepInEx.legacy.cfg".into(), "BepInEx/config/BepInEx.cfg".into())));
        assert!(c.contains(&("BepInEx/config/BepInEx.cfg".into(), "BepInEx/config/BepInEx.stable.cfg".into())));
        assert_eq!(c.len(), PACK.len());

        // Below Zero: when QModManager and a QMod are deployed.
        let bz = tmp.path().join("bz");
        let plain = install_bepinex(&files, &ctx(BELOW_ZERO, &bz, tmp.path())).unwrap();
        assert!(copies(&plain).iter().all(|(s, d)| s == d));
        write_tree(&bz, &[("BepInEx/plugins/QModManager/QModInstaller.dll", b"x"), ("QMods/Old/mod.json", b"{}")]);
        let out = install_bepinex(&files, &ctx(BELOW_ZERO, &bz, tmp.path())).unwrap();
        let legacy_cfg = ("BepInEx/config/BepInEx.legacy.cfg".to_string(), "BepInEx/config/BepInEx.cfg".to_string());
        assert!(copies(&out).contains(&legacy_cfg));
    }

    #[test]
    fn plugins_install_from_below_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let g = game_in(tmp.path());
        let c = ctx(SUBNAUTICA, &g, tmp.path());
        let game = GenericGame(&SN);
        let files = listing(&["MyMod/MyMod.dll", "MyMod/Assets/icon.png", "README.md"]);
        assert!(test_bepinex_plugin(&files, &c));
        let out = install_bepinex_plugin(&files, &c).unwrap();
        assert_eq!(dests(&out), ["MyMod/Assets/icon.png", "MyMod/MyMod.dll"]);
        assert_eq!(detect_mod_type(&game, &out), BEPINEX_PLUGIN_MOD_TYPE);
        assert_eq!(mod_type_target(&game, BEPINEX_PLUGIN_MOD_TYPE, &g), g.join("BepInEx").join("plugins"));

        // A whole BepInEx tree: only the plugin's folder.
        let files =
            listing(&["BepInEx/config/MyMod.cfg", "BepInEx/plugins/MyMod/MyMod.dll", "BepInEx/plugins/MyMod/a.json"]);
        let out = install_bepinex_plugin(&files, &c).unwrap();
        assert_eq!(dests(&out), ["MyMod/MyMod.dll", "MyMod/a.json"]);

        // Assemblies at different depths, BepInEx itself, other games.
        assert!(!test_bepinex_plugin(&listing(&["plugins/A.dll", "B.dll"]), &c));
        assert!(!test_bepinex_plugin(&listing(PACK), &c));
        assert!(!test_bepinex_plugin(&files, &ctx("valheim", &g, tmp.path())));
        assert!(!test_bepinex_plugin(&listing(&["readme.txt"]), &c));
    }

    #[test]
    fn qmods_install_into_qmods_unless_they_are_also_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let x = tmp.path().join("x");
        write_tree(&x, &[("QMods/OldMod/mod.json", b"{}"), ("QMods/OldMod/OldMod.dll", b"MZ not a plugin")]);
        let files = crate::install::pipeline::list_files(&x);
        let game = GenericGame(&SN);
        let stable = steam_game(tmp.path(), None);
        let c = ctx(SUBNAUTICA, &stable, &x);
        assert!(test_bepinex_plugin(&files, &c));
        let out = install_bepinex_plugin(&files, &c).unwrap();
        assert_eq!(dests(&out), ["OldMod/OldMod.dll", "OldMod/mod.json"]);
        assert_eq!(detect_mod_type(&game, &out), QMM_MOD_MOD_TYPE);
        assert_eq!(mod_type_target(&game, QMM_MOD_MOD_TYPE, &stable), stable.join("QMods"));

        // Also a BepInEx plugin: a plugin off the legacy branch, without its
        // manifest (and, as upstream has it, with the folders above it, as
        // there is no `plugins` folder to start from).
        write_tree(&x, &[("QMods/OldMod/OldMod.dll", PLUGIN_DLL)]);
        let out = install_bepinex_plugin(&files, &c).unwrap();
        assert_eq!(dests(&out), ["QMods/OldMod/OldMod.dll"]);
        assert_eq!(detect_mod_type(&game, &out), BEPINEX_PLUGIN_MOD_TYPE);
        // On the legacy branch it stays a QMod.
        let legacy = steam_game(tmp.path(), Some("legacy"));
        let out = install_bepinex_plugin(&files, &ctx(SUBNAUTICA, &legacy, &x)).unwrap();
        assert_eq!(dests(&out), ["OldMod/OldMod.dll", "OldMod/mod.json"]);
        // Below Zero takes the recommended answer: a plugin.
        let out = install_bepinex_plugin(&files, &ctx(BELOW_ZERO, &legacy, &x)).unwrap();
        assert_eq!(dests(&out), ["QMods/OldMod/OldMod.dll"]);
        assert!(names_bepinex_plugin(PLUGIN_DLL) && !names_bepinex_plugin(b"BaseUnityPlugin\0only"));
    }

    #[test]
    fn patchers_keep_their_patchers_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let c = ctx(BELOW_ZERO, tmp.path(), tmp.path());
        let game = GenericGame(&BZ);
        let files = listing(&["BepInEx/patchers/MyPatcher/MyPatcher.dll", "BepInEx/patchers/MyPatcher/notes.txt"]);
        assert!(test_bepinex_patcher(&files, &c));
        let out = install_bepinex_patcher(&files, &c).unwrap();
        assert_eq!(dests(&out), ["patchers/MyPatcher/MyPatcher.dll", "patchers/MyPatcher/notes.txt"]);
        assert_eq!(detect_mod_type(&game, &out), BEPINEX_PATCHER_MOD_TYPE);
        assert_eq!(mod_type_target(&game, BEPINEX_PATCHER_MOD_TYPE, tmp.path()), tmp.path().join("BepInEx"));
        // Another case: upstream's `slice(-1)` keeps the last folder.
        let out = install_bepinex_patcher(&listing(&["Mod/BepInEx/Patchers/P.dll"]), &c).unwrap();
        assert_eq!(dests(&out), ["Patchers/P.dll"]);
        assert!(!test_bepinex_patcher(&listing(&["MyMod/MyMod.dll"]), &c));
    }

    #[test]
    fn mixed_mods_install_from_below_bepinex() {
        let tmp = tempfile::tempdir().unwrap();
        let g = game_in(tmp.path());
        let c = ctx(SUBNAUTICA, &g, tmp.path());
        let game = GenericGame(&SN);
        let files = listing(&[
            "BepInEx/config/Cool.cfg",
            "BepInEx/patchers/CoolPatcher/CoolPatcher.dll",
            "BepInEx/plugins/Cool/Cool.dll",
            "readme.txt",
        ]);
        assert!(!test_bepinex_patcher(&files, &c) && !test_bepinex_plugin(&files, &c) && !test_bepinex(&files, &c));
        assert!(test_bepinex_mixed(&files, &c));
        let out = install_bepinex_mixed(&files, &c).unwrap();
        assert_eq!(dests(&out), ["config/Cool.cfg", "patchers/CoolPatcher/CoolPatcher.dll", "plugins/Cool/Cool.dll"]);
        assert_eq!(detect_mod_type(&game, &out), BEPINEX_MIXED_MOD_TYPE);
        assert!(!test_bepinex_mixed(&listing(&["Cool/Cool.txt"]), &c));
    }

    #[test]
    fn qmodmanager_installs_without_bepinex_core() {
        let tmp = tempfile::tempdir().unwrap();
        let g = game_in(tmp.path());
        let c = ctx(SUBNAUTICA, &g, tmp.path());
        let game = GenericGame(&SN);
        let mut qmm: Vec<&str> = PACK.to_vec();
        qmm.extend([
            "BepInEx/core/0Harmony109.dll",
            "BepInEx/core/0Harmony12.dll",
            "BepInEx/patchers/QModManager/QModManager.OculusNewtonsoftRedirect.dll",
            "BepInEx/plugins/QModManager/QModInstaller.dll",
        ]);
        let files = listing(&qmm);
        assert!(!test_bepinex_patcher(&files, &c) && !test_bepinex_plugin(&files, &c) && !test_bepinex(&files, &c));
        assert!(test_bepinex_mixed(&files, &c));
        let out = install_bepinex_mixed(&files, &c).unwrap();
        assert_eq!(
            dests(&out),
            [
                "config/BepInEx.legacy.cfg",
                "core/0Harmony109.dll",
                "core/0Harmony12.dll",
                "patchers/QModManager/QModManager.OculusNewtonsoftRedirect.dll",
                "plugins/QModManager/QModInstaller.dll",
                "plugins/Tobey/Tobey.BepInEx.ConfigHandler.dll",
            ]
        );
        assert_eq!(detect_mod_type(&game, &out), QMM_4_MOD_TYPE);
        assert_eq!(mod_type_target(&game, QMM_4_MOD_TYPE, &g), g.join("BepInEx"));
    }

    #[test]
    fn addon_packs_go_to_custom_posters_and_hull_plates() {
        let tmp = tempfile::tempdir().unwrap();
        write_tree(
            tmp.path(),
            &[
                ("Pack/CustomPosters/Posters/Cat/info.json", b"{\"Orientation\": \"Portrait\"}"),
                ("Pack/CustomPosters/Posters/Cat/icon.png", b"png"),
                ("Pack/CustomPosters/Posters/Cat/texture.png", b"png"),
                ("Pack/CustomHullPlates/HullPlates/Dog/info.json", b"\xef\xbb\xbf{\"InternalName\": \"Dog\",}"),
                ("Pack/CustomHullPlates/HullPlates/Dog/icon.png", b"png"),
                ("Pack/CustomHullPlates/HullPlates/Dog/texture.png", b"png"),
            ],
        );
        let files = crate::install::pipeline::list_files(tmp.path());
        let c = ctx(SUBNAUTICA, tmp.path(), tmp.path());
        assert!(test_addon_pack(&files, &c) && !test_bepinex_plugin(&files, &c));
        let out = install_addon_pack(&files, &c).unwrap();
        assert_eq!(
            copies(&out)[0],
            ("Pack/CustomPosters/Posters/Cat/icon.png".into(), "CustomPosters/Posters/Cat/icon.png".into())
        );
        assert_eq!(
            dests(&out),
            [
                "CustomHullPlates/HullPlates/Dog/icon.png",
                "CustomHullPlates/HullPlates/Dog/info.json",
                "CustomHullPlates/HullPlates/Dog/texture.png",
                "CustomPosters/Posters/Cat/icon.png",
                "CustomPosters/Posters/Cat/info.json",
                "CustomPosters/Posters/Cat/texture.png",
            ]
        );
        // Below Zero: not with an assembly.
        let mut with_dll = files.clone();
        with_dll.push("Pack/Plugin.dll".into());
        assert!(test_addon_pack(&with_dll, &c));
        assert!(!test_addon_pack(&with_dll, &ctx(BELOW_ZERO, tmp.path(), tmp.path())));
    }

    #[test]
    fn addon_pack_types_differ_between_the_games() {
        let tmp = tempfile::tempdir().unwrap();
        let g = game_in(tmp.path());
        let poster = [
            copy("Cat/info.json", "CustomPosters/Posters/Cat/info.json"),
            copy("Cat/icon.png", "CustomPosters/Posters/Cat/icon.png"),
            copy("Cat/texture.png", "CustomPosters/Posters/Cat/texture.png"),
        ];
        let plate: Vec<Instruction> = copies(&poster)
            .iter()
            .map(|(s, d)| copy(s, &d.replace("CustomPosters/Posters", "CustomHullPlates/HullPlates")))
            .collect();
        let (sn, bz) = (GenericGame(&SN), GenericGame(&BZ));
        assert_eq!(detect_mod_type(&bz, &poster), CUSTOMPOSTERS_PACK_MOD_TYPE);
        assert_eq!(detect_mod_type(&bz, &plate), CUSTOMHULLPLATES_PACK_MOD_TYPE);
        assert_eq!(mod_type_target(&bz, CUSTOMPOSTERS_PACK_MOD_TYPE, &g), g.join("QMods"));
        // Subnautica's test looks a level too low: the default type, deployed to the same folder.
        assert_eq!(detect_mod_type(&sn, &poster), "");
        assert_eq!(sn.mod_dir(&g), mod_type_target(&sn, CUSTOMPOSTERS_PACK_MOD_TYPE, &g));
        let old_layout = [
            copy("a", "CustomPosters/Cat/info.json"),
            copy("b", "CustomPosters/Cat/icon.png"),
            copy("c", "CustomPosters/Cat/texture.png"),
        ];
        assert_eq!(detect_mod_type(&sn, &old_layout), CUSTOMPOSTERS_PACK_MOD_TYPE);
    }

    #[test]
    fn an_addon_at_the_top_is_named_by_its_internal_name() {
        let tmp = tempfile::tempdir().unwrap();
        write_tree(
            tmp.path(),
            &[("info.json", b"{\"InternalName\": \"Plate\"}"), ("icon.png", b"png"), ("texture.png", b"png")],
        );
        let files = crate::install::pipeline::list_files(tmp.path());
        let c = ctx(SUBNAUTICA, tmp.path(), tmp.path());
        let out = install_addon_pack(&files, &c).unwrap();
        assert_eq!(
            dests(&out),
            [
                "CustomHullPlates/HullPlates/Plate/icon.png",
                "CustomHullPlates/HullPlates/Plate/info.json",
                "CustomHullPlates/HullPlates/Plate/texture.png",
            ]
        );
        fs::write(tmp.path().join("info.json"), "{\"Name\": \"Plate\"}").unwrap();
        let err = install_addon_pack(&files, &c).unwrap_err().to_string();
        assert!(err.contains("missing property 'InternalName'"), "{err}");
        fs::write(tmp.path().join("info.json"), "not json").unwrap();
        let err = install_addon_pack(&files, &c).unwrap_err().to_string();
        assert!(err.contains("Failed to parse info.json"), "{err}");
    }

    #[test]
    fn customcraft2_plugins_are_subnautica_only() {
        let tmp = tempfile::tempdir().unwrap();
        let g = game_in(tmp.path());
        let c = ctx(SUBNAUTICA, &g, tmp.path());
        let files = listing(&[
            "Recipes/CustomCraft2SML/WorkingFiles/Recipes.txt",
            "Recipes/CustomCraft2SML/Assets/Thing.png",
            "Recipes/readme.txt",
        ]);
        assert!(test_customcraft2(&files, &c));
        assert!(!test_customcraft2(&files, &ctx(BELOW_ZERO, &g, tmp.path())));
        let out = install_customcraft2(&files, &c).unwrap();
        assert_eq!(dests(&out), ["CustomCraft2SML/Assets/Thing.png", "CustomCraft2SML/WorkingFiles/Recipes.txt"]);
        let game = GenericGame(&SN);
        assert_eq!(detect_mod_type(&game, &out), CUSTOMCRAFT2_PLUGIN_MOD_TYPE);
        assert_eq!(mod_type_target(&game, CUSTOMCRAFT2_PLUGIN_MOD_TYPE, &g), g.join("BepInEx").join("plugins"));
        assert!(GenericGame(&BZ).mod_types().iter().all(|t| t.id != CUSTOMCRAFT2_PLUGIN_MOD_TYPE));
    }

    fn install_dir(game: &dyn GameSupport, game_dir: &Path, src: &Path, staging: &Path, folder: &str) -> String {
        let outcome = crate::install::pipeline::install(&crate::install::pipeline::InstallRequest {
            archive: src,
            game,
            game_dir,
            staging_root: staging,
            folder,
            mod_name: folder,
            choices: None,
            file_list: None,
            unattended: true,
            prompt: None,
            nexus_mod_id: None,
        })
        .unwrap();
        format!("{}:{}", outcome.installer, outcome.mod_type)
    }

    #[test]
    fn mods_install_and_deploy_through_the_pipeline() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = steam_game(tmp.path(), None);
        let game = GenericGame(&SN);
        let notes = game.setup_in(&game_dir, &UserDirs::under(&tmp.path().join("home"))).unwrap();
        assert!(game_dir.join("QMods").is_dir() && game_dir.join("BepInEx/plugins").is_dir());
        assert!(notes.len() == 1 && notes[0].1.contains("BepInEx is required to mod Subnautica"), "{notes:?}");

        let staging = tmp.path().join("staging");
        let pack = tmp.path().join("pack");
        write_tree(&pack, &PACK.iter().map(|f| (*f, &b"x"[..])).collect::<Vec<_>>());
        let plugin = tmp.path().join("plugin");
        write_tree(&plugin, &[("MyMod/MyMod.dll", PLUGIN_DLL), ("MyMod/mod.json", b"{}")]);
        let qmod = tmp.path().join("qmod");
        write_tree(&qmod, &[("OldMod/OldMod.dll", b"MZ"), ("OldMod/mod.json", b"{}")]);
        let installed = [
            ("bepinex", install_dir(&game, &game_dir, &pack, &staging, "bepinex")),
            ("mymod", install_dir(&game, &game_dir, &plugin, &staging, "mymod")),
            ("oldmod", install_dir(&game, &game_dir, &qmod, &staging, "oldmod")),
        ];
        assert_eq!(installed[0].1, "bepinex:bepinex-5");
        assert_eq!(installed[1].1, "bepinex-plugin:bepinex-plugin");
        assert_eq!(installed[2].1, "bepinex-plugin:qmodmanager-mod");

        let mut mods = BTreeMap::new();
        for (id, result) in &installed {
            let mut entry = crate::state::ModEntry::new_for_test(id);
            entry.mod_type = result.split(':').nth(1).unwrap().to_string();
            mods.insert(id.to_string(), entry);
        }
        crate::deploy::deploy(&game, &game_dir, &staging, &mods, &tmp.path().join("deployment.json")).unwrap();
        assert!(game_dir.join("BepInEx/core/BepInEx.dll").is_file());
        assert!(game_dir.join("winhttp.dll").is_file());
        assert!(game_dir.join("BepInEx/plugins/MyMod/MyMod.dll").is_file());
        assert!(!game_dir.join("BepInEx/plugins/MyMod/mod.json").exists());
        assert!(game_dir.join("QMods/OldMod/mod.json").is_file());
        assert!(game.setup_in(&game_dir, &UserDirs::under(&tmp.path().join("home"))).unwrap().is_empty());
    }

    #[test]
    fn deploys_check_bepinex_and_qmodmanager() {
        let tmp = tempfile::tempdir().unwrap();
        let staging = tmp.path().join("s");
        let deployed = |types: &[&'static str]| -> Vec<DeployedMod<'static>> {
            let staging = Path::new("s");
            types.iter().copied().map(|t| DeployedMod { id: t, name: t, mod_type: t, staging }).collect()
        };
        let notices = |game: &'static GameDef, game_dir: &Path, types: &[&'static str]| {
            let mods = deployed(types);
            let post = GenericGame(game).after_deploy(&DeployContext::simple(game_dir, &mods, &staging)).unwrap();
            post.notices.into_iter().map(|(l, t)| format!("{l:?}: {t}")).collect::<Vec<_>>()
        };
        let stable = steam_game(tmp.path(), None);
        let n = notices(&SN, &stable, &[]);
        assert!(n.len() == 1 && n[0].starts_with("Warning: BepInEx is not installed"), "{n:?}");
        assert!(notices(&SN, &stable, &[BEPINEX_5_MOD_TYPE]).is_empty());
        let n = notices(&SN, &stable, &[BEPINEX_5_MOD_TYPE, QMM_4_MOD_TYPE]);
        assert!(n.len() == 1 && n[0].starts_with("Error: Disable QMM or switch to legacy branch"), "{n:?}");
        let legacy = steam_game(tmp.path(), Some("legacy"));
        assert!(notices(&SN, &legacy, &[BEPINEX_5_MOD_TYPE, QMM_4_MOD_TYPE, QMM_MOD_MOD_TYPE]).is_empty());
        let n = notices(&SN, &legacy, &[BEPINEX_6_MOD_TYPE, QMM_MOD_MOD_TYPE]);
        assert!(n.len() == 1 && n[0].contains("QModManager is required to use QMods"), "{n:?}");

        let bz = tmp.path().join("bz");
        write_tree(&bz, &[("BepInEx/core/BepInEx.dll", b"x")]);
        assert!(notices(&BZ, &bz, &[QMM_4_MOD_TYPE]).is_empty());
        let n = notices(&BZ, &bz, &[QMM_MOD_MOD_TYPE]);
        assert!(n.len() == 1 && n[0].contains("nexusmods.com/subnauticabelowzero/mods/1"), "{n:?}");
        let n = GenericGame(&BZ).setup_in(tmp.path(), &UserDirs::under(tmp.path())).unwrap();
        assert!(n.len() == 1 && n[0].1.contains("required to mod Subnautica: Below Zero"), "{n:?}");
    }

    #[test]
    fn the_version_comes_from_the_build_status_file() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(version(tmp.path()), None);
        let status = "Subnautica_Data/StreamingAssets/SNUnmanagedData/plastic_status.ignore";
        write_tree(tmp.path(), &[(status, b"71288\r\n")]);
        assert_eq!(GenericGame(&SN).installed_version(tmp.path()).as_deref(), Some("71288"));
        assert_eq!(version_bz(tmp.path()), None);
    }
}
