//! XCOM 2 and XCOM 2: War of the Chosen (port of `game-xcom2`, v1.1.5):
//! two games in one folder, an installer that puts each `.XComMod` into its
//! own folder, and for each game a load order of the mods in its `Mods`
//! folder (and the Steam Workshop), switched on in `DefaultModOptions.ini`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use serde_json::json;

use super::{GameSupport, ModType, ToolDef};
use crate::gamestore::StoreIds;
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};
use crate::load_order::{InvalidEntry, LoadOrderContext, LoadOrderEntry, LoadOrderProvider, Validation};

pub const XCOM2_ID: &str = "xcom2";
pub const WOTC_ID: &str = "xcom2-wotc";
const MOD_EXT: &str = "xcommod";
const MOD_OPTIONS: &str = "DefaultModOptions.ini";
const STEAMAPP_ID: &str = "268500";
const PARAMETERS: &[&str] = &["-fromLauncher", "-review", "-noRedScreens", "-noStartupMovies", "-CrashDumpWatcher"];

/// Which of the two games.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    Xcom2,
    WarOfTheChosen,
}

impl Edition {
    fn mods_path(self) -> &'static str {
        match self {
            Edition::Xcom2 => "XComGame/Mods",
            Edition::WarOfTheChosen => "XCom2-WarOfTheChosen/XComGame/Mods",
        }
    }
    fn config_path(self) -> &'static str {
        match self {
            Edition::Xcom2 => "XComGame/Config",
            Edition::WarOfTheChosen => "XCom2-WarOfTheChosen/XComGame/Config",
        }
    }
}

pub struct Xcom2(pub Edition);

const XCOM2_TOOLS: &[ToolDef] = &[
    ToolDef { relative: true, ..ToolDef::new("xcom2-launcher", "Launcher", &["Launcher/launcher.exe"]) },
    ToolDef::new("xcom2-devtools", "ModBuddy", &["Binaries/Win32/ModBuddy/XCOM ModBuddy.exe"]),
];
const WOTC_TOOLS: &[ToolDef] = &[
    ToolDef { relative: true, ..ToolDef::new("xcom2-wotc-launcher", "Launcher", &["Launcher/launcher.exe"]) },
    ToolDef::new("xcom2-wotc-devtools", "ModBuddy", &["Binaries/Win32/ModBuddy/XCOM ModBuddy.exe"]),
];

impl GameSupport for Xcom2 {
    fn id(&self) -> &'static str {
        match self.0 {
            Edition::Xcom2 => XCOM2_ID,
            Edition::WarOfTheChosen => WOTC_ID,
        }
    }
    fn name(&self) -> &'static str {
        match self.0 {
            Edition::Xcom2 => "XCOM 2",
            Edition::WarOfTheChosen => "XCOM 2: War of the Chosen",
        }
    }
    /// Both are `xcom2` on Nexus Mods (`nexusPageId`).
    fn nexus_domain(&self) -> &'static str {
        XCOM2_ID
    }
    fn store_ids(&self) -> StoreIds {
        StoreIds {
            steam_app_id: Some(STEAMAPP_ID),
            gog_id: Some("1482002159"),
            epic_app_name: Some("3be3c4d681bc46b3b8b26c5df3ae0a18"),
        }
    }
    fn required_files(&self) -> &'static [&'static str] {
        match self.0 {
            Edition::Xcom2 => &[
                "XComGame",
                "XComGame/CookedPCConsole/3DUIBP.upk",
                "XComGame/CharacterPool/Importable/Demos&Replays.bin",
            ],
            Edition::WarOfTheChosen => &["XCom2-WarOfTheChosen", "XCom2-WarOfTheChosen/XComGame/CookedPCConsole/3DUIBP.upk"],
        }
    }
    fn executable(&self) -> &'static str {
        match self.0 {
            Edition::Xcom2 => "Binaries/Win64/XCom2.exe",
            Edition::WarOfTheChosen => "XCom2-WarOfTheChosen/Binaries/Win64/XCom2.exe",
        }
    }
    fn mod_path(&self) -> &'static str {
        self.0.mods_path()
    }
    fn parameters(&self) -> &'static [&'static str] {
        PARAMETERS
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        &[("SteamAPPId", STEAMAPP_ID)]
    }
    fn tools(&self) -> &'static [ToolDef] {
        match self.0 {
            Edition::Xcom2 => XCOM2_TOOLS,
            Edition::WarOfTheChosen => WOTC_TOOLS,
        }
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        vec![Arc::new(XComModInstaller)]
    }
    fn mod_types(&self) -> Vec<ModType> {
        Vec::new()
    }
    fn load_orders(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        vec![Arc::new(XComModOrder(self.0))]
    }
}

fn is_xcommod(f: &str) -> bool {
    !paths::is_dir(f) && paths::extension_lower(f) == MOD_EXT
}

/// The file name without the `.XComMod` extension.
fn mod_name_of(f: &str) -> &str {
    let name = paths::file_name(f);
    &name[..name.len() - MOD_EXT.len() - 1]
}

/// `xcom2-installer` (25): every `.XComMod` and the files beside it go into a
/// folder named after it; the names are kept in the `xComMods` attribute.
struct XComModInstaller;

impl Installer for XComModInstaller {
    fn id(&self) -> &str {
        "xcom2-installer"
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(if files.iter().any(|f| is_xcommod(f)) { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let mods: Vec<&String> = files.iter().filter(|f| is_xcommod(f)).collect();
        let mut out = Vec::new();
        for m in &mods {
            let name = mod_name_of(m);
            let folder = paths::parent(m);
            for f in files.iter().filter(|f| !paths::is_dir(f) && paths::starts_with_ci(f, folder)) {
                out.push(Instruction::Copy { source: f.clone(), destination: paths::join(name, &f[folder.len()..]) });
            }
        }
        out.push(Instruction::Attribute { key: "xComMods".into(), value: json!(mods.iter().map(|m| mod_name_of(m)).collect::<Vec<_>>()) });
        Ok(out)
    }
}

/// One game's mods: those in its `Mods` folder and the Workshop, switched
/// on in `DefaultModOptions.ini`.
struct XComModOrder(Edition);

fn options_ini(game_dir: &Path, edition: Edition) -> PathBuf {
    game_dir.join(edition.config_path()).join(MOD_OPTIONS)
}

/// Folders `<name>` holding `<name>.XComMod`.
fn mod_folders(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| dir.join(name).join(format!("{name}.XComMod")).is_file())
        .collect();
    out.sort();
    out
}

/// Steam copies: the mods in `steamapps/workshop/content/268500/*`.
fn workshop_mods(game_dir: &Path) -> Vec<String> {
    let text = game_dir.to_string_lossy().to_string();
    let lower = text.to_lowercase();
    if !lower.contains("steamapps") {
        return Vec::new();
    }
    let Some(common) = lower.find("common") else { return Vec::new() };
    let workshop = Path::new(&text[..common]).join("workshop").join("content").join(STEAMAPP_ID);
    let Ok(entries) = std::fs::read_dir(&workshop) else { return Vec::new() };
    let mut out = Vec::new();
    let mut dirs: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_none()).collect();
    dirs.sort();
    for dir in dirs {
        let Ok(files) = std::fs::read_dir(&dir) else { continue };
        let found = files
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .find(|n| paths::extension_lower(n) == MOD_EXT);
        if let Some(file) = found {
            out.push(mod_name_of(&file).to_string());
        }
    }
    out
}

/// The `ActiveMods=` lines, quotes removed.
fn active_mods(ini: &str) -> Vec<String> {
    ini.split('\n')
        .filter_map(|l| l.strip_prefix("ActiveMods="))
        .map(|m| m.trim_end_matches('\r').replace('"', ""))
        .collect()
}

/// `xComModOptionsIni`.
fn options_ini_text(mods: &[&str]) -> String {
    format!(
        ";Generated by Vortex {} (https://www.nexusmods.com/about/vortex/)\n[Engine.XComModOptions]\n{}\n\n\
         ;Use the below pattern to activate mods (no \"+\"/\"-\" etc. operators as this is the base INI file)\n\
         ;ActiveMods=\"TerrorFromTheDerp\"\n;ActiveMods=\"Squadsize_EU\"",
        env!("CARGO_PKG_VERSION"),
        mods.iter().map(|m| format!("ActiveMods=\"{m}\"")).collect::<Vec<_>>().join("\n")
    )
}

impl LoadOrderProvider for XComModOrder {
    fn toggleable_entries(&self) -> bool {
        true
    }
    fn usage_instructions(&self) -> &'static str {
        match self.0 {
            Edition::Xcom2 => {
                "This page shows a list of all XCOM 2 mods you have installed with Vortex, Steam Workshop or manually.\n\n\
                 Use the checkboxes on this page to enable or disable the mods. Enabled mods will be added to \
                 DefaultModOptions.ini in the XComGame\\Config folder and will be loaded by the game."
            }
            Edition::WarOfTheChosen => {
                "This page shows a list of all XCOM 2 mods you have installed with Vortex, Steam Workshop or manually.\n\n\
                 Use the checkboxes on this page to enable or disable the mods. Enabled mods will be added to \
                 DefaultModOptions.ini in the XCom2-WarOfTheChosen\\XComGame\\Config folder and will be loaded by the game."
            }
        }
    }
    fn deserialize(&self, ctx: &LoadOrderContext) -> Result<Vec<LoadOrderEntry>> {
        let mods_dir = ctx.game_dir.join(self.0.mods_path());
        let folders = mod_folders(&mods_dir);
        let workshop = workshop_mods(ctx.game_dir);
        let ini_path = options_ini(ctx.game_dir, self.0);
        let enabled: Vec<String> = match std::fs::read_to_string(&ini_path) {
            Ok(text) => active_mods(&text).into_iter().filter(|n| folders.contains(n) || workshop.contains(n)).collect(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => {
                tracing::warn!("reading {}: {e}", ini_path.display());
                Vec::new()
            }
        };
        let mut names: Vec<&String> = Vec::new();
        for n in enabled.iter().chain(&folders).chain(&workshop) {
            if !names.contains(&n) {
                names.push(n);
            }
        }
        Ok(names
            .into_iter()
            .map(|name| {
                let steam = workshop.contains(name);
                // Upstream's Workshop ids are `steam-<name>.toLowerCase()`
                // (a template slip); the port lowercases the name.
                let id = if steam { format!("steam-{}", name.to_lowercase()) } else { name.to_lowercase() };
                let mut entry = LoadOrderEntry::new(id, name.clone());
                entry.enabled = enabled.contains(name);
                entry.mod_id = ctx.deployed_by(&mods_dir.join(name).join(format!("{name}.XComMod"))).map(String::from);
                entry
            })
            .collect())
    }
    fn serialize(&self, ctx: &LoadOrderContext, order: &[LoadOrderEntry], _prev: &[LoadOrderEntry]) -> Result<()> {
        let path = options_ini(ctx.game_dir, self.0);
        let mods: Vec<&str> = order.iter().filter(|e| e.enabled).map(|e| e.name.as_str()).collect();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_file_atomic(&path, options_ini_text(&mods).as_bytes()).context("Error saving load order")
    }
    fn validate(&self, _prev: &[LoadOrderEntry], current: &[LoadOrderEntry]) -> Option<Validation> {
        let invalid: Vec<InvalidEntry> = current
            .iter()
            .filter(|e| e.name.contains('"'))
            .map(|e| InvalidEntry { id: e.id.clone(), reason: "contains invalid characters.".into() })
            .collect();
        (!invalid.is_empty()).then_some(Validation { invalid })
    }
}

/// Write through a temporary file next to `path`, then rename over it.
pub(crate) fn write_file_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!(
        "{}.vortex-tmp",
        path.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default()
    ));
    std::fs::write(&tmp, data).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::{BTreeMap, HashMap};
    use std::fs;

    use super::*;
    use crate::load_order::deployed_key;
    use crate::state::ModEntry;

    pub(crate) fn install(installer: &dyn Installer, game: &str, extracted: &Path, files: &[&str]) -> Option<Vec<Instruction>> {
        let files: Vec<String> = files.iter().map(|s| s.to_string()).collect();
        let ctx = InstallContext {
            game_id: game,
            game_dir: extracted,
            extracted,
            archive_name: "x.zip",
            mod_name: "x",
            choices: None,
            unattended: true,
            prompt: None,
        };
        if !installer.test(&files, &ctx).unwrap().supported {
            return None;
        }
        Some(installer.install(&files, &ctx).unwrap())
    }

    pub(crate) fn copies(instructions: &[Instruction]) -> Vec<&str> {
        instructions
            .iter()
            .filter_map(|i| match i {
                Instruction::Copy { destination, .. } => Some(destination.as_str()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn ctx<'a>(
        game_dir: &'a Path,
        mods: &'a BTreeMap<String, ModEntry>,
        stored: Option<&'a [LoadOrderEntry]>,
        deployed: &'a HashMap<String, String>,
    ) -> LoadOrderContext<'a> {
        LoadOrderContext {
            game_dir,
            profile_id: "p",
            profile_dir: game_dir,
            game_data: game_dir,
            staging: game_dir,
            mods,
            stored,
            deployed,
        }
    }

    #[test]
    fn each_xcommod_gets_its_own_folder() {
        let dir = Path::new("nowhere");
        let out = install(&XComModInstaller, XCOM2_ID, dir, &["Pack/", "Pack/A/Alpha.XComMod", "Pack/A/Script/x.u", "Pack/B/Beta.XComMod", "readme.txt"]).unwrap();
        assert_eq!(copies(&out), ["Alpha/Alpha.XComMod", "Alpha/Script/x.u", "Beta/Beta.XComMod"]);
        assert!(out.contains(&Instruction::Attribute { key: "xComMods".into(), value: json!(["Alpha", "Beta"]) }));
        assert!(install(&XComModInstaller, XCOM2_ID, dir, &["readme.txt"]).is_none());
    }

    #[test]
    fn the_order_round_trips_through_default_mod_options() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path().join("steamapps").join("common").join("XCOM 2");
        let mods_dir = game.join("XCom2-WarOfTheChosen/XComGame/Mods");
        for name in ["Alpha", "Beta"] {
            fs::create_dir_all(mods_dir.join(name)).unwrap();
            fs::write(mods_dir.join(name).join(format!("{name}.XComMod")), "").unwrap();
        }
        fs::create_dir_all(mods_dir.join("NoModFile")).unwrap();
        let ws = tmp.path().join("steamapps/workshop/content/268500/12345");
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join("Shop.XComMod"), "").unwrap();
        let config = game.join("XCom2-WarOfTheChosen/XComGame/Config");
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join(MOD_OPTIONS), "[Engine.XComModOptions]\r\nActiveMods=\"Beta\"\r\nActiveMods=\"Gone\"\r\n").unwrap();

        let mods = BTreeMap::new();
        let mut deployed = HashMap::new();
        deployed.insert(deployed_key(&mods_dir.join("Alpha").join("Alpha.XComMod")), "alpha-mod".to_string());
        let p = XComModOrder(Edition::WarOfTheChosen);
        let order = p.deserialize(&ctx(&game, &mods, None, &deployed)).unwrap();
        assert_eq!(order.iter().map(|e| (e.id.as_str(), e.enabled)).collect::<Vec<_>>(), [("beta", true), ("alpha", false), ("steam-shop", false)]);
        assert_eq!(order[1].mod_id.as_deref(), Some("alpha-mod"));

        let mut next = order.clone();
        next[1].enabled = true;
        next.swap(0, 1);
        p.serialize(&ctx(&game, &mods, None, &deployed), &next, &order).unwrap();
        let ini = fs::read_to_string(config.join(MOD_OPTIONS)).unwrap();
        assert!(ini.contains("[Engine.XComModOptions]\nActiveMods=\"Alpha\"\nActiveMods=\"Beta\"\n\n;Use"), "{ini}");
        let again = p.deserialize(&ctx(&game, &mods, None, &deployed)).unwrap();
        assert_eq!(again.iter().map(|e| (e.id.as_str(), e.enabled)).collect::<Vec<_>>(), [("alpha", true), ("beta", true), ("steam-shop", false)]);

        let mut bad = again.clone();
        bad[0].name = "Al\"pha".into();
        assert_eq!(p.validate(&again, &bad).unwrap().invalid[0].reason, "contains invalid characters.");
    }
}
