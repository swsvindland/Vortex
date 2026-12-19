//! Blade & Sorcery (port of `game-bladeandsorcery`, v0.2.18): official mods
//! (a `manifest.json` per mod folder) in `BladeAndSorcery_Data/StreamingAssets/Mods`,
//! and the load order page of the older API (`registerLoadOrderPage`)
//! that writes the folder names to `Mods/loadorder.json`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use super::{GameSupport, ModType, ToolDef};
use crate::gamestore::{Store, StoreIds};
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};
use crate::load_order::{LoadOrderContext, LoadOrderEntry, LoadOrderProvider};

pub const GAME_ID: &str = "bladeandsorcery";
const STEAMAPP_ID: &str = "629730";
const BAS_EXEC: &str = "BladeAndSorcery.exe";
const STREAMING_ASSETS: &str = "BladeAndSorcery_Data/StreamingAssets";
const MODS_PATH: &str = "BladeAndSorcery_Data/StreamingAssets/Mods";
const MOD_MANIFEST: &str = "manifest.json";
const MULLE_MOD_INFO: &str = "mod.json";
const LOAD_ORDER_FILENAME: &str = "loadorder.json";
pub const MOD_TYPE_OFFICIAL: &str = "bas-official-modtype";
pub const MOD_TYPE_LEGACY: &str = "bas-legacy-modtype";

pub struct BladeAndSorcery;

const TOOLS: &[ToolDef] = &[
    ToolDef { relative: true, parameters: &["-vrmode", "openvr"], ..ToolDef::new("SteamVR", "Blade and Sorcery (SteamVR)", &[BAS_EXEC]) },
    ToolDef { relative: true, parameters: &["-vrmode", "oculus"], ..ToolDef::new("OculusVR", "Blade and Sorcery (OculusVR)", &[BAS_EXEC]) },
];

fn official_dir(game_dir: &Path) -> PathBuf {
    game_dir.join(MODS_PATH)
}

fn legacy_dir(game_dir: &Path) -> PathBuf {
    game_dir.join(STREAMING_ASSETS)
}

fn game_root(game_dir: &Path) -> PathBuf {
    game_dir.to_path_buf()
}

impl GameSupport for BladeAndSorcery {
    fn id(&self) -> &'static str {
        GAME_ID
    }
    fn name(&self) -> &'static str {
        "Blade & Sorcery"
    }
    fn nexus_domain(&self) -> &'static str {
        GAME_ID
    }
    fn store_ids(&self) -> StoreIds {
        StoreIds { steam_app_id: Some(STEAMAPP_ID), gog_id: None, epic_app_name: None }
    }
    fn required_files(&self) -> &'static [&'static str] {
        &[BAS_EXEC]
    }
    fn executable(&self) -> &'static str {
        BAS_EXEC
    }
    fn mod_path(&self) -> &'static str {
        MODS_PATH
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        &[("SteamAPPId", STEAMAPP_ID)]
    }
    /// Steam copies start through Steam (`requiresLauncher`).
    fn requires_launcher(&self, store: &Store) -> bool {
        *store == Store::Steam
    }
    fn tools(&self) -> &'static [ToolDef] {
        TOOLS
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        vec![Arc::new(MulleInstaller), Arc::new(OfficialInstaller)]
    }
    fn mod_types(&self) -> Vec<ModType> {
        vec![
            ModType { id: MOD_TYPE_OFFICIAL, priority: 15, target: official_dir, test: None },
            ModType { id: MOD_TYPE_LEGACY, priority: 15, target: legacy_dir, test: None },
            // Upstream's built-in "dinput" type: the game folder itself.
            ModType { id: "dinput", priority: 100, target: game_root, test: None },
        ]
    }
    fn load_orders(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        vec![Arc::new(BasLoadOrder)]
    }
}

fn named(files: &[String], name: &str) -> bool {
    files.iter().any(|f| !paths::is_dir(f) && paths::file_name(f).eq_ignore_ascii_case(name))
}

/// `bas-mulledk19-mod` (25): mods for game versions before 6.0 are refused.
struct MulleInstaller;

impl Installer for MulleInstaller {
    fn id(&self) -> &str {
        "bas-mulledk19-mod"
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(if named(files, MULLE_MOD_INFO) { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, _files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        Ok(vec![Instruction::Error {
            message: "Incompatible Mod\nThe mod you're attempting to install is not compatible with \
                      Blade and Sorcery 6.0+ and cannot be installed by Vortex. Please check the mod page for an updated version."
                .into(),
            fatal: true,
        }])
    }
}

/// `util.isFilenameValid`.
fn is_file_name_valid(name: &str) -> bool {
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
        "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    !name.is_empty()
        && !name.chars().any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c < ' ')
        && !name.ends_with(['.', ' '])
        && !RESERVED.contains(&stem.as_str())
}

/// `getModName`: the folder the manifest is in, or (loose files) the
/// manifest's `Name`.
fn mod_name(extracted: &Path, manifest: &str) -> Result<String> {
    let folder = paths::file_name(paths::parent(manifest));
    let name = if folder.is_empty() {
        let text = std::fs::read_to_string(extracted.join(manifest)).context("Invalid manifest.json file")?;
        let json: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).context("Invalid manifest.json file")?;
        json.get("Name").and_then(Value::as_str).map(String::from).context("\"Name\" JSON element is missing")?
    } else {
        folder.to_string()
    };
    anyhow::ensure!(
        is_file_name_valid(&name),
        "Mod name invalid. Starting with game version 8.4, mod names have to be valid file names."
    );
    Ok(name)
}

/// `bas-official-mod` (25): every manifest's folder becomes a mod folder
/// (named after the folder); mods packed under `BladeAndSorcery_Data`
/// deploy from the game folder ("dinput").
struct OfficialInstaller;

impl Installer for OfficialInstaller {
    fn id(&self) -> &str {
        "bas-official-mod"
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(if named(files, MOD_MANIFEST) { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let manifests: Vec<&String> =
            files.iter().filter(|f| !paths::is_dir(f) && paths::file_name(f).eq_ignore_ascii_case(MOD_MANIFEST)).collect();
        let first = manifests[0];
        let engine_inject = paths::parent(first).starts_with("BladeAndSorcery_Data");
        if mod_name(ctx.extracted, first).is_err() {
            return Ok(vec![Instruction::Error {
                message: "This mod is not compatible with Blade&Sorcery version 8.4 and newer.".into(),
                fatal: true,
            }]);
        }
        let mut used: Vec<String> = Vec::new();
        let mut out = Vec::new();
        for manifest in &manifests {
            let root = paths::parent(manifest);
            let mut name = mod_name(ctx.extracted, manifest)?;
            if used.contains(&name) {
                name = paths::file_name(root).to_string();
            }
            used.push(name.clone());
            let strip = if engine_inject { manifest.find("BladeAndSorcery_Data").unwrap_or(0) } else { root.len() };
            for f in files.iter().filter(|f| !paths::is_dir(f) && (engine_inject || paths::starts_with_ci(f, root))) {
                let rel = f.get(strip..).unwrap_or(f);
                let destination = if engine_inject { rel.to_string() } else { paths::join(&name, rel) };
                out.push(Instruction::Copy { source: f.to_string(), destination });
            }
            out.push(Instruction::Attribute { key: "hasMultipleMods".into(), value: json!(manifests.len() > 1) });
            out.push(Instruction::SetModType(if engine_inject { "dinput".into() } else { MOD_TYPE_OFFICIAL.into() }));
        }
        Ok(out)
    }
}

/// The mods in the `Mods` folder (each a folder with a `manifest.json`),
/// in `loadorder.json`'s order; the game reads the folder names from it.
struct BasLoadOrder;

fn lo_file(game_dir: &Path) -> PathBuf {
    official_dir(game_dir).join(LOAD_ORDER_FILENAME)
}

/// `readLOFromFile`, creating the file (`ensureLOFile`) when missing.
fn read_lo_file(game_dir: &Path) -> Result<Vec<String>> {
    let path = lo_file(game_dir);
    if !path.is_file() {
        let _ = std::fs::remove_file(&path);
        write_lo_file(game_dir, &[])?;
    }
    let text = std::fs::read_to_string(&path)?;
    let json: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).with_context(|| format!("parsing {}", path.display()))?;
    Ok(json.get("modNames").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(String::from).collect())
}

fn write_lo_file(game_dir: &Path, names: &[&str]) -> Result<()> {
    let path = lo_file(game_dir);
    std::fs::create_dir_all(official_dir(game_dir))?;
    let text = serde_json::to_string_pretty(&json!({ "modNames": names }))?;
    std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))
}

/// Folder names that are never mods (`getDeployedExternal`).
const NOT_MODS: &[&str] = &["default", "aa", "steamvr"];

impl LoadOrderProvider for BasLoadOrder {
    fn toggleable_entries(&self) -> bool {
        false
    }
    fn usage_instructions(&self) -> &'static str {
        "You can adjust the load order for Blade and Sorcery by dragging and dropping mods up or down on this page.\n\n\
         Please note:\n\n\
         The mods displayed in this page are valid mods, confirmed to be deployed inside the game's mods folder. \
         If a mod is missing, try deploying your mods - if it's still missing - it's not a valid mod!\n\n\
         If you cannot see your manually added mod in this load order - click refresh and Vortex should be able \
         to pick it up as long as it has a valid manifest.json file.\n\n\
         The load order file will only be picked up by the game in version 8.4 Beta 5 and above"
    }
    /// `preSort` on a refresh: deployed mods of Vortex and mods added by
    /// hand, sorted by their place in `loadorder.json` (ones it doesn't
    /// list first).
    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>> {
        let dir = official_dir(ctx.game_dir);
        let file = read_lo_file(ctx.game_dir).context("Failed to read load order")?;
        let mut folders: Vec<String> = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .filter(|e| e.path().is_dir())
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| !NOT_MODS.contains(&n.to_lowercase().as_str()) && dir.join(n).join(MOD_MANIFEST).is_file())
                    .collect()
            })
            .unwrap_or_default();
        folders.sort();
        let mut entries: Vec<LoadOrderEntry> = Vec::new();
        for name in folders {
            let mod_id = ctx.deployed_by(&dir.join(&name).join(MOD_MANIFEST)).map(String::from);
            let mut entry = LoadOrderEntry::new(mod_id.clone().unwrap_or_else(|| name.clone()), name.clone());
            entry.mod_id = mod_id;
            entry.data = Some(json!({ "name": name }));
            entries.push(entry);
        }
        let index = |e: &LoadOrderEntry| file.iter().position(|n| *n == e.name).map_or(-1, |i| i as i64);
        entries.sort_by_key(index);
        Ok(entries)
    }
    /// `writeLOToFile`.
    fn serialize(&self, ctx: &LoadOrderContext, order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> Result<()> {
        let names: Vec<&str> =
            order.iter().filter_map(|e| e.data.as_ref().and_then(|d| d.get("name")).and_then(Value::as_str)).collect();
        write_lo_file(ctx.game_dir, &names).context("failed to write to load order file")
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::fs;

    use super::*;
    use crate::games::xcom2::tests::{copies, ctx, install};
    use crate::load_order::deployed_key;
    use crate::state::ModEntry;

    #[test]
    fn official_mods_install_into_their_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let out = install(&OfficialInstaller, GAME_ID, tmp.path(), &["Sword/", "Sword/manifest.json", "Sword/sword.bundle"]).unwrap();
        assert_eq!(copies(&out), ["Sword/manifest.json", "Sword/sword.bundle"]);
        assert!(out.contains(&Instruction::SetModType(MOD_TYPE_OFFICIAL.into())));
        assert!(out.contains(&Instruction::Attribute { key: "hasMultipleMods".into(), value: json!(false) }));

        // Loose files: the manifest's Name.
        fs::write(tmp.path().join("manifest.json"), r#"{"Name": "Axe"}"#).unwrap();
        let out = install(&OfficialInstaller, GAME_ID, tmp.path(), &["manifest.json", "axe.bundle"]).unwrap();
        assert_eq!(copies(&out), ["Axe/manifest.json", "Axe/axe.bundle"]);

        // Engine injection from the game folder.
        let files = ["BladeAndSorcery_Data/StreamingAssets/Mods/Inj/manifest.json", "BladeAndSorcery_Data/Managed/x.dll"];
        let out = install(&OfficialInstaller, GAME_ID, tmp.path(), &files).unwrap();
        assert_eq!(copies(&out), files);
        assert!(out.contains(&Instruction::SetModType("dinput".into())));

        let out = install(&MulleInstaller, GAME_ID, tmp.path(), &["Old/mod.json"]).unwrap();
        assert!(matches!(out[0], Instruction::Error { fatal: true, .. }));
    }

    #[test]
    fn the_order_round_trips_through_loadorder_json() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();
        let dir = official_dir(game);
        for name in ["Axe", "Sword", "Bundle", "Default"] {
            fs::create_dir_all(dir.join(name)).unwrap();
            fs::write(dir.join(name).join(MOD_MANIFEST), "{}").unwrap();
        }
        let mut mods = BTreeMap::new();
        mods.insert("sword-mod".to_string(), ModEntry::new_for_test("sword-mod"));
        let mut deployed = HashMap::new();
        deployed.insert(deployed_key(&dir.join("Sword").join(MOD_MANIFEST)), "sword-mod".to_string());

        let c = ctx(game, &mods, None, &deployed);
        // No loadorder.json yet: one is made.
        let order = BasLoadOrder.deserialize(&c).unwrap();
        assert_eq!(order.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["Axe", "Bundle", "sword-mod"]);
        assert!(order[0].is_external() && !order[2].is_external());
        assert_eq!(fs::read_to_string(lo_file(game)).unwrap(), "{\n  \"modNames\": []\n}");

        let reversed: Vec<LoadOrderEntry> = order.iter().rev().cloned().collect();
        BasLoadOrder.serialize(&c, &reversed, &order).unwrap();
        assert_eq!(fs::read_to_string(lo_file(game)).unwrap(), "{\n  \"modNames\": [\n    \"Sword\",\n    \"Bundle\",\n    \"Axe\"\n  ]\n}");
        let again = BasLoadOrder.deserialize(&c).unwrap();
        assert_eq!(again.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Sword", "Bundle", "Axe"]);
    }
}
