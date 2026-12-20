//! Halo: The Master Chief Collection (upstream `game-masterchiefcollection`).
//!
//! Three kinds of mods:
//! * plug-and-play mods (a `ModInfo.json`): not deployed. MCC loads them
//!   from the folders listed in `AppData\LocalLow\MCC\Config\ModManifest.txt`,
//!   so a deploy adds Vortex RS's staging folder for the game there and a
//!   purge takes it out again (upstream `applyToManifest`);
//! * mod packs with a `modpack_config.cfg`, whose entries say where each file goes;
//! * mods with a folder per Halo game (`halo1`, `haloreach`, ...), which
//!   deploy into the game folder from that folder on.
//!
//! Not ported: the Xbox store copy, and the "Game(s)" column of the mods
//! table (the `haloGames` attribute it shows is still recorded).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use serde_json::{Value, json};

use super::{Notice, UserDirs, copy, installer, join_rel, name_lower, node_extname, parse_relaxed_json, read_text};
use crate::engine::Level;
use crate::games::{DeployContext, DeployedMod, ModType, PostDeploy, PurgeContext};
use crate::install::{InstallContext, Installer, Instruction, paths};

pub const GAME_ID: &str = "halothemasterchiefcollection";
pub const MODTYPE_PLUG_AND_PLAY: &str = "halo-mcc-plug-and-play-modtype";
const MOD_INFO_JSON_FILE: &str = "modinfo.json";
const MOD_CONFIG_FILE: &str = "modpack_config.cfg";
const MOD_CONFIG_DEST_ELEMENT: &str = "$MCC_home\\";
const ASSEMBLY_EXT: &str = ".asmp";
const MAP_EXT: &str = ".map";
/// `%LOCALAPPDATA%Low\MCC\Config\ModManifest.txt`, relative to `LocalLow`.
const MOD_MANIFEST_REL: &str = "MCC/Config/ModManifest.txt";
const HALO1_MAPS_RELPATH: &str = "halo1/maps";
/// Fewer entries than this in `halo1/maps`: CE multiplayer isn't installed.
const MAP_NUMBER_CONSTRAINT: usize = 28;

/// One of the collection's games (upstream `HALO_GAMES`).
#[derive(Debug, PartialEq, Eq)]
pub struct HaloGame {
    /// Key in upstream's table, matched against a `ModInfo.json`'s `Engine`.
    pub key: &'static str,
    /// Recorded in a mod's `haloGames` attribute.
    pub internal_id: &'static str,
    pub name: &'static str,
    /// The game's folder in MCC's folder.
    pub mods_path: &'static str,
}

pub const HALO_GAMES: &[HaloGame] = &[
    HaloGame { key: "halo1", internal_id: "1", name: "Halo: CE", mods_path: "halo1" },
    HaloGame { key: "halo2", internal_id: "2", name: "Halo 2", mods_path: "halo2" },
    HaloGame { key: "halo3", internal_id: "3", name: "Halo 3", mods_path: "halo3" },
    HaloGame { key: "odst", internal_id: "4", name: "ODST", mods_path: "halo3odst" },
    HaloGame { key: "halo4", internal_id: "5", name: "Halo 4", mods_path: "halo4" },
    HaloGame { key: "haloreach", internal_id: "6", name: "Reach", mods_path: "haloreach" },
];

fn game_root(game_dir: &Path) -> PathBuf {
    game_dir.to_path_buf()
}

/// The plug-and-play type: mods with a `ModInfo.json`. Upstream gives it no
/// path, so its mods are never deployed (the table lists it in `undeployed`).
pub fn mod_types() -> Vec<ModType> {
    let test = Some(test_plug_and_play_mod_type as fn(&[Instruction]) -> bool);
    vec![ModType { id: MODTYPE_PLUG_AND_PLAY, priority: 15, target: game_root, test }]
}

pub fn installers() -> Vec<Arc<dyn Installer>> {
    vec![
        installer("mcc-plug-and-play-installer", 15, test_plug_and_play_installer, install_plug_and_play),
        installer("masterchiefmodconfiginstaller", 20, test_mod_config_installer, install_mod_config),
        installer("masterchiefinstaller", 25, test_installer, install),
    ]
}

/// Upstream `testPlugAndPlayModType`: a copied `ModInfo.json`.
fn test_plug_and_play_mod_type(instructions: &[Instruction]) -> bool {
    instructions
        .iter()
        .any(|i| matches!(i, Instruction::Copy { source, .. } if name_lower(source) == MOD_INFO_JSON_FILE))
}

/// The Halo game a `ModInfo.json` `Engine` names. Upstream only knew the
/// keys of its table (so `Halo3ODST` failed the install); the game's folder
/// name counts too.
fn engine_game(engine: &str) -> Option<&'static HaloGame> {
    let e = engine.to_lowercase();
    HALO_GAMES.iter().find(|g| g.key == e).or_else(|| HALO_GAMES.iter().find(|g| g.mods_path == e))
}

/// Upstream `identifyHaloGames`: the games whose folder appears in the
/// archive's file paths, each once (upstream listed a game once per file).
pub fn identify_halo_games(files: &[String]) -> Vec<&'static HaloGame> {
    let filtered: Vec<&String> = files.iter().filter(|f| !paths::is_dir(f) && !node_extname(f).is_empty()).collect();
    HALO_GAMES.iter().filter(|g| filtered.iter().any(|f| f.split('/').any(|s| s == g.mods_path))).collect()
}

// ---------------------------------------------------------------------------
// Installers.

fn is_mod_info(f: &str) -> bool {
    !paths::is_dir(f) && name_lower(f) == MOD_INFO_JSON_FILE
}

/// Upstream `testPlugAndPlayInstaller`: the archive has a `ModInfo.json`.
fn test_plug_and_play_installer(files: &[String], ctx: &InstallContext) -> bool {
    ctx.game_id == GAME_ID && files.iter().any(|f| is_mod_info(f))
}

/// A JSON value as `${v || 0}` prints it.
fn or_zero(v: Option<&Value>) -> String {
    match v {
        Some(Value::Number(n)) if n.as_f64() != Some(0.0) => n.to_string(),
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Bool(true)) => "true".to_string(),
        _ => "0".to_string(),
    }
}

/// Upstream `installPlugAndPlay`: the files keep their path from the
/// `ModInfo.json`'s folder on; the game, version and title come from it.
fn install_plug_and_play(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let mod_info = files.iter().find(|f| is_mod_info(f)).context("the archive has no ModInfo.json")?;
    let text = read_text(&join_rel(ctx.extracted, mod_info)).with_context(|| format!("reading {mod_info}"))?;
    let parsed = parse_relaxed_json(&text).ok_or_else(|| anyhow!("{mod_info} is not valid JSON"))?;

    let mut attributes = Vec::new();
    // An Engine upstream didn't know failed the install there; the mod
    // just has no game here.
    if let Some(game) = parsed.get("Engine").and_then(Value::as_str).and_then(engine_game) {
        attributes.push(Instruction::Attribute { key: "haloGames".into(), value: json!([game.internal_id]) });
    }
    if let Some(v) = parsed.get("ModVersion").filter(|v| !v.is_null()) {
        let version = format!("{}.{}.{}", or_zero(v.get("Major")), or_zero(v.get("Minor")), or_zero(v.get("Patch")));
        attributes.push(Instruction::Attribute { key: "version".into(), value: json!(version) });
    }
    if let Some(title) = parsed.get("Title").and_then(|t| t.get("Neutral")).filter(|t| !t.is_null()) {
        attributes.push(Instruction::Attribute { key: "customFileName".into(), value: title.clone() });
    }

    let mod_folder_index = mod_info.split('/').count().saturating_sub(1);
    let mut out: Vec<Instruction> = files
        .iter()
        .filter(|f| !paths::is_dir(f) && !node_extname(f).is_empty())
        .filter_map(|f| {
            let segs: Vec<&str> = f.split('/').collect();
            // Files above the ModInfo.json's folder have nowhere to go.
            (segs.len() > mod_folder_index).then(|| copy(f, &segs[mod_folder_index..].join("/")))
        })
        .collect();
    out.extend(attributes);
    Ok(out)
}

/// Upstream `testModConfigInstaller`: a `modpack_config.cfg`, unless the mod
/// can only be installed with the Assembly tool: `.asmp` files without any
/// `.map` file.
fn test_mod_config_installer(files: &[String], ctx: &InstallContext) -> bool {
    if ctx.game_id != GAME_ID {
        return false;
    }
    let assembly_only =
        files.iter().any(|f| node_extname(f) == ASSEMBLY_EXT) && !files.iter().any(|f| node_extname(f) == MAP_EXT);
    files.iter().any(|f| !paths::is_dir(f) && paths::file_name(f) == MOD_CONFIG_FILE) && !assembly_only
}

/// `/`-separated and lowercased, to compare a config entry's `src` with an
/// archive path (upstream compared them as they were, with Windows separators).
fn comparable(p: &str) -> String {
    paths::normalize(p).to_lowercase()
}

/// Upstream `installModConfig`: each file goes where its entry in
/// `modpack_config.cfg` says (`$MCC_home\` being the game folder).
fn install_mod_config(files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let config = files
        .iter()
        .find(|f| !paths::is_dir(f) && paths::file_name(f) == MOD_CONFIG_FILE)
        .context("the archive has no modpack_config.cfg")?;
    let text = read_text(&join_rel(ctx.extracted, config)).with_context(|| format!("reading {config}"))?;
    let data = parse_relaxed_json(&text).ok_or_else(|| anyhow!("Invalid modpack_config.cfg file"))?;
    let entries = data
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("modpack_config.cfg file contains no entries"))?;

    let mut out = Vec::new();
    // No directories, assembly tool files, readmes or mod config files.
    let skipped = |f: &String| f == config || paths::is_dir(f) || ["", ".txt", ASSEMBLY_EXT].contains(&node_extname(f));
    for f in files.iter().filter(|&f| !skipped(f)) {
        let wanted = comparable(f);
        let src_is = |e: &&Value| e.get("src").and_then(Value::as_str).is_some_and(|s| comparable(s) == wanted);
        let entry = entries.iter().find(src_is);
        match entry.and_then(|e| e.get("dest")).and_then(Value::as_str) {
            Some(dest) => {
                let rest: String = dest.chars().skip(MOD_CONFIG_DEST_ELEMENT.chars().count()).collect();
                out.push(copy(f, &paths::normalize(&rest)));
            }
            // This may just be a pointless addition by the mod author.
            None => tracing::warn!("Failed to find matching manifest entry for file in archive: {f}"),
        }
    }
    Ok(out)
}

/// Upstream `testInstaller`: files in one of the Halo games' folders.
fn test_installer(files: &[String], ctx: &InstallContext) -> bool {
    ctx.game_id == GAME_ID && !identify_halo_games(files).is_empty()
}

/// Upstream `install`: each game's files keep their path from the game's
/// folder on; the games go into the `haloGames` attribute.
fn install(files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
    let games = identify_halo_games(files);
    let ids: Vec<&str> = games.iter().map(|g| g.internal_id).collect();
    let mut out = vec![Instruction::Attribute { key: "haloGames".into(), value: json!(ids) }];
    for game in games {
        for f in files.iter().filter(|f| !paths::is_dir(f)) {
            let segs: Vec<&str> = f.split('/').filter(|s| !s.is_empty()).collect();
            let has_ext = segs.last().is_some_and(|l| !node_extname(l).is_empty());
            if let Some(root) = segs.iter().position(|s| *s == game.mods_path).filter(|_| has_ext) {
                out.push(copy(f, &segs[root..].join("/")));
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// ModManifest.txt

/// `AppData\LocalLow\MCC\Config\ModManifest.txt` of the user `dirs` describes.
pub fn manifest_path(dirs: &UserDirs) -> PathBuf {
    join_rel(&dirs.local_low, MOD_MANIFEST_REL)
}

/// Upstream `applyToManifest`: list (`apply`) or unlist the staging folder
/// in MCC's mod manifest, keeping the other lines. Lines are CRLF-separated.
/// Upstream removed the line at `indexOf` (the last line when only a longer
/// line contained the folder) and only split at CRLF; here every line with
/// the folder goes, and LF files are read too. The file is only written when
/// it changes.
pub fn apply_to_manifest(manifest: &Path, staging: &Path, apply: bool) -> Result<()> {
    let data = match fs::read(manifest) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(anyhow!("Failed to read mod manifest file: {e}")),
    };
    let staging = staging.to_string_lossy();
    let mut lines: Vec<&str> = data.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let has_entry = lines.iter().any(|l| l.contains(staging.as_ref()));
    if apply && !has_entry {
        lines.push(staging.as_ref());
    } else if !apply && has_entry {
        lines.retain(|l| !l.contains(staging.as_ref()));
    }
    let new = lines.iter().filter(|l| !l.is_empty()).copied().collect::<Vec<_>>().join("\r\n");
    if new == data {
        return Ok(());
    }
    let write = || -> std::io::Result<()> {
        if let Some(dir) = manifest.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(manifest, &new)
    };
    write().map_err(|e| anyhow!("Failed to write mod manifest file: {e}"))
}

/// Vortex RS's staging folder for the game (upstream `installPathForGame`).
fn staging_folder(game_data: &Path) -> PathBuf {
    game_data.join("mods")
}

/// Upstream's `did-deploy` handler, with the real `LocalLow`.
pub fn after_deploy(ctx: &DeployContext) -> Result<PostDeploy> {
    after_deploy_with(ctx, &manifest_path(&UserDirs::of(ctx.game_dir)))
}

/// Upstream's `did-purge` handler, with the real `LocalLow`.
pub fn after_purge(ctx: &PurgeContext) -> Result<PostDeploy> {
    after_purge_with(ctx, &manifest_path(&UserDirs::of(ctx.game_dir)))
}

/// The deploy hook with the manifest given: the staging folder is listed in
/// it, and the CE multiplayer check runs over the enabled mods.
pub fn after_deploy_with(ctx: &DeployContext, manifest: &Path) -> Result<PostDeploy> {
    let mut post = PostDeploy::default();
    if let Err(e) = apply_to_manifest(manifest, &staging_folder(ctx.game_data), true) {
        post.notices.push((Level::Error, format!("{e:#}")));
    }
    post.notices.extend(ce_multiplayer_check(ctx.game_dir, ctx.mods));
    Ok(post)
}

/// The purge hook with the manifest given: the staging folder is unlisted.
pub fn after_purge_with(ctx: &PurgeContext, manifest: &Path) -> Result<PostDeploy> {
    let mut post = PostDeploy::default();
    if let Err(e) = apply_to_manifest(manifest, &staging_folder(ctx.game_data), false) {
        post.notices.push((Level::Error, format!("{e:#}")));
    }
    Ok(post)
}

// ---------------------------------------------------------------------------
// Game version and the CE multiplayer check.

/// Upstream `resolveGameVersion`: the first line of `build_tag.txt`.
pub fn game_version(game_dir: &Path) -> Option<String> {
    let text = read_text(&game_dir.join("build_tag.txt"))?;
    let first = text.lines().next().unwrap_or_default().trim();
    (!first.is_empty()).then(|| first.to_string())
}

/// A mod for Halo: CE: a `halo1` folder, or a `ModInfo.json` whose engine is
/// Halo: CE (what gives a mod `haloGames` "1" upstream).
fn is_ce_mod(m: &DeployedMod) -> bool {
    if m.staging.join(HALO_GAMES[0].mods_path).is_dir() {
        return true;
    }
    let Ok(entries) = fs::read_dir(m.staging) else { return false };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(MOD_INFO_JSON_FILE))
        .any(|e| {
            read_text(&e.path())
                .and_then(|t| parse_relaxed_json(&t))
                .and_then(|v| v.get("Engine").and_then(Value::as_str).and_then(engine_game))
                .is_some_and(|g| g.internal_id == HALO_GAMES[0].internal_id)
        })
}

/// Upstream `testCEMP` (`tests.ts`, a check run when the game is managed):
/// with mods for Halo: CE, the game's `halo1/maps` must hold the multiplayer
/// maps, or some mods don't work because of a bug in the game engine.
/// Upstream looked at every installed mod; here at the enabled ones.
pub fn ce_multiplayer_check(game_dir: &Path, mods: &[DeployedMod]) -> Option<Notice> {
    if !mods.iter().any(is_ce_mod) {
        return None;
    }
    let maps = join_rel(game_dir, HALO1_MAPS_RELPATH);
    if fs::read_dir(&maps).map(|entries| entries.count()).unwrap_or(0) >= MAP_NUMBER_CONSTRAINT {
        return None;
    }
    Some((
        Level::Warning,
        format!(
            "Halo: CE Multiplayer maps are missing. Your \"{}\" folder is either missing/inaccessible, or appears \
             to not contain all the required maps. This is usually an indication that you do not have Halo: CE \
             Multiplayer installed. Some mods may not work properly due to a bug in the game engine. Please ensure \
             you have installed CE MP through your game store.",
            maps.display()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::games::generic::GenericGame;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    fn ctx<'a>(game_dir: &'a Path, extracted: &'a Path) -> InstallContext<'a> {
        InstallContext {
            game_id: GAME_ID,
            game_dir,
            extracted,
            archive_name: "a.zip",
            mod_name: "Some Mod",
            choices: None,
            unattended: true,
            prompt: None,
        }
    }

    fn copies(instructions: &[Instruction]) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = instructions
            .iter()
            .filter_map(|i| match i {
                Instruction::Copy { source, destination } => Some((source.clone(), destination.clone())),
                _ => None,
            })
            .collect();
        out.sort();
        out
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = items.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        out.sort();
        out
    }

    fn attrs(instructions: &[Instruction]) -> BTreeMap<String, Value> {
        instructions
            .iter()
            .filter_map(|i| match i {
                Instruction::Attribute { key, value } => Some((key.clone(), value.clone())),
                _ => None,
            })
            .collect()
    }

    fn write_tree(root: &Path, files: &[(&str, &str)]) {
        for (rel, content) in files {
            let p = join_rel(root, rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, content).unwrap();
        }
    }

    fn game() -> GenericGame {
        GenericGame(crate::games::generic::table::find(GAME_ID).unwrap())
    }

    const REACH_MOD_INFO: &str = "\u{feff}{\n  // made with the MCC mod tools\n  \
        \"ModIdentifier\": { \"ModGuid\": \"x\" },\n  \
        \"ModVersion\": { \"Major\": 1, \"Minor\": 2 },\n  \"Engine\": \"HaloReach\",\n  \
        \"Title\": { \"Neutral\": \"Reach Remix\" },\n}";

    #[test]
    fn installers_and_mod_types_have_upstreams_ids() {
        let ids: Vec<String> = installers().iter().map(|i| format!("{}:{}", i.id(), i.priority())).collect();
        assert_eq!(
            ids,
            ["mcc-plug-and-play-installer:15", "masterchiefmodconfiginstaller:20", "masterchiefinstaller:25"]
        );
        let types = mod_types();
        assert_eq!((types[0].id, types[0].priority), (MODTYPE_PLUG_AND_PLAY, 15));
    }

    #[test]
    fn plug_and_play_mods_keep_the_mod_info_folder() {
        let tmp = tempfile::tempdir().unwrap();
        write_tree(
            tmp.path(),
            &[
                ("Reach Remix/ModInfo.json", REACH_MOD_INFO),
                ("Reach Remix/maps/remix.map", "m"),
                ("Reach Remix/README", "no extension"),
                ("Reach Remix/images/thumb.png", "p"),
                ("credits.txt", "above the mod's folder"),
            ],
        );
        let files = crate::install::pipeline::list_files(tmp.path());
        let c = ctx(tmp.path(), tmp.path());
        assert!(test_plug_and_play_installer(&files, &c));
        let out = install_plug_and_play(&files, &c).unwrap();
        assert_eq!(
            copies(&out),
            pairs(&[
                ("Reach Remix/ModInfo.json", "ModInfo.json"),
                ("Reach Remix/images/thumb.png", "images/thumb.png"),
                ("Reach Remix/maps/remix.map", "maps/remix.map"),
            ])
        );
        let a = attrs(&out);
        assert_eq!(a["haloGames"], json!(["6"]));
        assert_eq!(a["version"], json!("1.2.0"));
        assert_eq!(a["customFileName"], json!("Reach Remix"));
        assert!(test_plug_and_play_mod_type(&out));
        assert_eq!(crate::games::detect_mod_type(&game(), &out), MODTYPE_PLUG_AND_PLAY);
        // For other games it isn't used.
        assert!(!test_plug_and_play_installer(&files, &InstallContext { game_id: "skyrimse", ..c }));
    }

    #[test]
    fn plug_and_play_engines_name_the_game() {
        let tmp = tempfile::tempdir().unwrap();
        let files = list(&["ModInfo.json", "a.map"]);
        let run = |info: &str| {
            fs::write(tmp.path().join("ModInfo.json"), info).unwrap();
            install_plug_and_play(&files, &ctx(tmp.path(), tmp.path()))
        };
        assert_eq!(attrs(&run(r#"{"Engine":"Halo3ODST"}"#).unwrap())["haloGames"], json!(["4"]));
        assert_eq!(attrs(&run(r#"{"Engine":"halo1","ModVersion":{}}"#).unwrap())["haloGames"], json!(["1"]));
        assert_eq!(attrs(&run(r#"{"Engine":"Halo1","ModVersion":{}}"#).unwrap())["version"], json!("0.0.0"));
        // An engine upstream doesn't know: installed without a game.
        let out = run(r#"{"Engine":"Halo2AMP"}"#).unwrap();
        assert!(!attrs(&out).contains_key("haloGames"));
        assert_eq!(copies(&out), pairs(&[("ModInfo.json", "ModInfo.json"), ("a.map", "a.map")]));
        assert!(run("{ not json").unwrap_err().to_string().contains("is not valid JSON"));
    }

    #[test]
    fn mod_packs_go_where_their_config_says() {
        let tmp = tempfile::tempdir().unwrap();
        write_tree(
            tmp.path(),
            &[
                (
                    "modpack_config.cfg",
                    concat!(
                        "\u{feff}{\"entries\": [\n",
                        r#" {"src": "maps\\BloodGulch.map", "dest": "$MCC_home\\halo1\\maps\\bloodgulch.map"},"#,
                        "\n",
                        r#" {"src": "bitmaps.map", "dest": "$MCC_home\\halo1\\maps\\bitmaps.map"},"#,
                        "\n]}",
                    ),
                ),
                ("maps/bloodgulch.map", "m"),
                ("bitmaps.map", "b"),
                ("readme.txt", "r"),
                ("extra.bin", "not in the config"),
                ("patch.asmp", "assembly"),
            ],
        );
        let files = crate::install::pipeline::list_files(tmp.path());
        let c = ctx(tmp.path(), tmp.path());
        assert!(!test_plug_and_play_installer(&files, &c));
        assert!(test_mod_config_installer(&files, &c));
        let out = install_mod_config(&files, &c).unwrap();
        assert_eq!(
            copies(&out),
            pairs(&[("bitmaps.map", "halo1/maps/bitmaps.map"), ("maps/bloodgulch.map", "halo1/maps/bloodgulch.map")])
        );
        assert!(!test_plug_and_play_mod_type(&out));
    }

    #[test]
    fn assembly_only_mod_packs_are_not_supported() {
        let tmp = tempfile::tempdir().unwrap();
        let c = ctx(tmp.path(), tmp.path());
        assert!(!test_mod_config_installer(&list(&["modpack_config.cfg", "patch.asmp"]), &c));
        assert!(test_mod_config_installer(&list(&["modpack_config.cfg", "patch.asmp", "a.map"]), &c));
        assert!(!test_mod_config_installer(&list(&["a.map"]), &c));
        assert!(!test_mod_config_installer(&list(&["modpack_config.cfg"]), &InstallContext { game_id: "x", ..c }));
    }

    #[test]
    fn broken_mod_pack_configs_fail_the_install() {
        let tmp = tempfile::tempdir().unwrap();
        let files = list(&["modpack_config.cfg", "a.map"]);
        let run = |cfg: &str| {
            fs::write(tmp.path().join("modpack_config.cfg"), cfg).unwrap();
            install_mod_config(&files, &ctx(tmp.path(), tmp.path())).map_err(|e| e.to_string())
        };
        assert_eq!(run("{ nope").unwrap_err(), "Invalid modpack_config.cfg file");
        assert_eq!(run(r#"{"version": 1}"#).unwrap_err(), "modpack_config.cfg file contains no entries");
        assert!(run(r#"{"entries": []}"#).unwrap().is_empty());
    }

    #[test]
    fn halo_game_folders_start_the_mod() {
        let tmp = tempfile::tempdir().unwrap();
        let files = list(&[
            "Pack/",
            "Pack/halo1/",
            "Pack/halo1/maps/",
            "Pack/halo1/maps/a.map",
            "Pack/halo1/maps/b.map",
            "Pack/haloreach/maps/c.map",
            "Pack/readme.txt",
        ]);
        let c = ctx(tmp.path(), tmp.path());
        assert!(test_installer(&files, &c));
        assert_eq!(identify_halo_games(&files).iter().map(|g| g.name).collect::<Vec<_>>(), ["Halo: CE", "Reach"]);
        let out = install(&files, &c).unwrap();
        // One copy per file, though upstream listed a game once per file.
        assert_eq!(
            copies(&out),
            pairs(&[
                ("Pack/halo1/maps/a.map", "halo1/maps/a.map"),
                ("Pack/halo1/maps/b.map", "halo1/maps/b.map"),
                ("Pack/haloreach/maps/c.map", "haloreach/maps/c.map"),
            ])
        );
        assert_eq!(attrs(&out)["haloGames"], json!(["1", "6"]));
        assert_eq!(crate::games::detect_mod_type(&game(), &out), "");
        assert!(!test_installer(&list(&["Pack/readme.txt", "Pack/halo1/"]), &c));
        assert!(!test_installer(&files, &InstallContext { game_id: "x", ..c }));
    }

    #[test]
    fn the_manifest_lists_the_staging_folder_while_deployed() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = manifest_path(&UserDirs::under(tmp.path()));
        assert!(manifest.ends_with(Path::new("AppData/LocalLow/MCC/Config/ModManifest.txt")));
        let staging = tmp.path().join("data").join("mods");

        // Purging without a manifest leaves none behind.
        apply_to_manifest(&manifest, &staging, false).unwrap();
        assert!(!manifest.exists());

        apply_to_manifest(&manifest, &staging, true).unwrap();
        assert_eq!(fs::read_to_string(&manifest).unwrap(), staging.to_string_lossy());

        // Other folders stay; the staging folder is listed once.
        fs::write(&manifest, format!("C:\\MyMods\r\n\r\n{}\r\nD:\\More", staging.display())).unwrap();
        apply_to_manifest(&manifest, &staging, true).unwrap();
        assert_eq!(fs::read_to_string(&manifest).unwrap(), format!("C:\\MyMods\r\n{}\r\nD:\\More", staging.display()));

        apply_to_manifest(&manifest, &staging, false).unwrap();
        assert_eq!(fs::read_to_string(&manifest).unwrap(), "C:\\MyMods\r\nD:\\More");

        // LF files work too.
        fs::write(&manifest, "C:\\MyMods\n").unwrap();
        apply_to_manifest(&manifest, &staging, true).unwrap();
        assert_eq!(fs::read_to_string(&manifest).unwrap(), format!("C:\\MyMods\r\n{}", staging.display()));
    }

    #[test]
    fn deploy_and_purge_hooks_update_the_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = tmp.path().join("LocalLow/MCC/Config/ModManifest.txt");
        let game_dir = tmp.path().join("game");
        let data = tmp.path().join("data");
        let post = after_deploy_with(&DeployContext::simple(&game_dir, &[], &data), &manifest).unwrap();
        assert!(post.notices.is_empty() && post.warnings.is_empty());
        assert_eq!(fs::read_to_string(&manifest).unwrap(), data.join("mods").to_string_lossy());
        let post = after_purge_with(&PurgeContext { game_dir: &game_dir, game_data: &data }, &manifest).unwrap();
        assert!(post.notices.is_empty());
        assert_eq!(fs::read_to_string(&manifest).unwrap(), "");

        // A manifest that can't be read: an error to show, not a failed deploy.
        let blocked = tmp.path().join("blocked");
        fs::create_dir_all(&blocked).unwrap();
        let post = after_deploy_with(&DeployContext::simple(&game_dir, &[], &data), &blocked).unwrap();
        assert_eq!(post.notices.len(), 1);
        assert_eq!(post.notices[0].0, Level::Error);
        assert!(post.notices[0].1.starts_with("Failed to read mod manifest file"), "{}", post.notices[0].1);
    }

    #[test]
    fn ce_mods_need_the_multiplayer_maps() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        let reach = tmp.path().join("staging/reach");
        let ce_folder = tmp.path().join("staging/ce");
        let ce_plug = tmp.path().join("staging/ceplug");
        write_tree(&reach, &[("haloreach/maps/a.map", "m"), ("ModInfo.json", r#"{"Engine":"HaloReach"}"#)]);
        write_tree(&ce_folder, &[("halo1/maps/a.map", "m")]);
        write_tree(&ce_plug, &[("modinfo.json", r#"{"Engine":"Halo1"}"#)]);
        fn dm<'a>(id: &'a str, staging: &'a Path) -> DeployedMod<'a> {
            DeployedMod { id, name: id, mod_type: "", staging }
        }
        let (reach, ce_folder, ce_plug) = (reach.as_path(), ce_folder.as_path(), ce_plug.as_path());

        // No mod for Halo: CE: nothing to check.
        assert_eq!(ce_multiplayer_check(&game_dir, &[dm("reach", reach)]), None);
        // The maps folder is missing.
        for mods in [[dm("reach", reach), dm("ce", ce_folder)], [dm("reach", reach), dm("ceplug", ce_plug)]] {
            let (level, text) = ce_multiplayer_check(&game_dir, &mods).unwrap();
            assert_eq!(level, Level::Warning);
            assert!(text.starts_with("Halo: CE Multiplayer maps are missing."), "{text}");
            assert!(text.contains(&join_rel(&game_dir, HALO1_MAPS_RELPATH).display().to_string()));
        }
        let maps = join_rel(&game_dir, HALO1_MAPS_RELPATH);
        fs::create_dir_all(&maps).unwrap();
        for i in 0..27 {
            fs::write(maps.join(format!("{i}.map")), "m").unwrap();
        }
        assert!(ce_multiplayer_check(&game_dir, &[dm("ce", ce_folder)]).is_some());
        fs::write(maps.join("bloodgulch.map"), "m").unwrap();
        assert_eq!(ce_multiplayer_check(&game_dir, &[dm("ce", ce_folder)]), None);

        // After a deploy it is one of the notices.
        let data = tmp.path().join("data");
        fs::remove_file(maps.join("bloodgulch.map")).unwrap();
        let mods = [dm("ce", ce_folder)];
        let manifest = tmp.path().join("m.txt");
        let post = after_deploy_with(&DeployContext::simple(&game_dir, &mods, &data), &manifest).unwrap();
        assert_eq!(post.notices.len(), 1);
        assert_eq!(post.notices[0].0, Level::Warning);
    }

    #[test]
    fn the_version_is_the_build_tag() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(game_version(tmp.path()), None);
        fs::write(tmp.path().join("build_tag.txt"), " 1.3385.0.0 \r\nrelease\r\n").unwrap();
        assert_eq!(game_version(tmp.path()).as_deref(), Some("1.3385.0.0"));
    }

    #[test]
    fn mods_install_through_the_pipeline_and_only_game_folder_mods_deploy() {
        let tmp = tempfile::tempdir().unwrap();
        let game_dir = tmp.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("mcclauncher.exe"), "exe").unwrap();
        let staging = tmp.path().join("data/mods");
        let game = game();
        let mut mods = BTreeMap::new();
        for (folder, files) in [
            ("remix", &[("Reach Remix/ModInfo.json", REACH_MOD_INFO), ("Reach Remix/maps/remix.map", "m")][..]),
            ("ce", &[("CE Pack/halo1/maps/a.map", "m"), ("CE Pack/readme.txt", "r")][..]),
        ] {
            let src = tmp.path().join("src").join(folder);
            write_tree(&src, files);
            let outcome = crate::install::pipeline::install(&crate::install::pipeline::InstallRequest {
                archive: &src,
                game: &game,
                game_dir: &game_dir,
                staging_root: &staging,
                folder,
                mod_name: folder,
                choices: None,
                file_list: None,
                unattended: true,
                prompt: None,
                nexus_mod_id: None,
            })
            .unwrap();
            let mut entry = crate::state::ModEntry::new_for_test(folder);
            entry.mod_type = outcome.mod_type.clone();
            mods.insert(folder.to_string(), entry);
            match folder {
                "remix" => {
                    assert_eq!(outcome.installer, "mcc-plug-and-play-installer");
                    assert_eq!(outcome.mod_type, MODTYPE_PLUG_AND_PLAY);
                    assert_eq!(outcome.attributes["haloGames"], json!(["6"]));
                    assert!(staging.join("remix/ModInfo.json").is_file());
                }
                _ => {
                    assert_eq!(outcome.installer, "masterchiefinstaller");
                    assert_eq!(outcome.mod_type, "");
                    assert_eq!(outcome.attributes["haloGames"], json!(["1"]));
                }
            }
        }
        crate::deploy::deploy(&game, &game_dir, &staging, &mods, &tmp.path().join("deployment.json")).unwrap();
        assert!(game_dir.join("halo1/maps/a.map").is_file());
        assert!(!game_dir.join("ModInfo.json").exists());
        assert!(!game_dir.join("maps/remix.map").exists());
    }
}
