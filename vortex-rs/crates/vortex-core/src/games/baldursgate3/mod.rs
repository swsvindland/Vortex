//! Baldur's Gate 3 (port of `extensions/games/game-baldursgate3`).
//!
//! - Pak mods deploy to the game's Mods folder under `%LOCALAPPDATA%`
//!   (`VORTEX_RS_GAME_LOCAL` stands in for it); loose and replacer mods to
//!   `Data`, Script Extender to `bin`, its config to `Script Extender`.
//! - The load order (`load_order.rs`) orders the paks and writes the game's
//!   `modsettings.lsx`. Paks are read natively (`lspk.rs`, `lsx.rs`), so the
//!   LSLib/Divine download upstream needs for that isn't.

pub mod load_order;
pub mod lspk;
pub mod lsx;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use regex::{Regex, RegexBuilder};

use crate::games::generic::UserDirs;
use crate::games::{GameSupport, ModType, ToolDef};
use crate::gamestore::StoreIds;
use crate::install::{InstallContext, Installer, Instruction, Supported, paths};
use crate::load_order::LoadOrderProvider;

pub const GAME_ID: &str = "baldursgate3";
const EXECUTABLE: &str = "bin/bg3_dx11.exe";

pub const MOD_TYPE_BG3SE: &str = "bg3-bg3se";
pub const MOD_TYPE_LOOSE: &str = "bg3-loose";
pub const MOD_TYPE_REPLACER: &str = "bg3-replacer";
pub const MOD_TYPE_SECONFIG: &str = "bg3-se-config";

/// The game's own paks (`ORIGINAL_FILES`): a mod shipping one is a replacer.
const ORIGINAL_FILES: &[&str] = &[
    "assets.pak",
    "effects.pak",
    "engine.pak",
    "engineshaders.pak",
    "game.pak",
    "gameplatform.pak",
    "gustav.pak",
    "gustav_textures.pak",
    "icons.pak",
    "lowtex.pak",
    "materials.pak",
    "minimaps.pak",
    "models.pak",
    "shared.pak",
    "sharedsoundbanks.pak",
    "sharedsounds.pak",
    "textures.pak",
    "virtualtextures.pak",
];

/// `SE_CONFIG_FILES`: top folders of Script Extender configuration archives.
const SE_CONFIG_FOLDERS: &[&str] = &["script extender", "se_config"];

/// The game's folder under `%LOCALAPPDATA%` (upstream `documentsPath`), or
/// `VORTEX_RS_GAME_LOCAL`.
pub fn local_dir(game_dir: &Path) -> PathBuf {
    if let Some(dir) = super::gamebryo::local_override() {
        return dir;
    }
    UserDirs::of(game_dir).local_app_data.join("Larian Studios").join("Baldur's Gate 3")
}

pub struct BaldursGate3;

const TOOLS: &[ToolDef] =
    &[ToolDef { relative: true, ..ToolDef::new("exevulkan", "Baldur's Gate 3 (Vulkan)", &["bin/bg3.exe"]) }];

fn mods_dir(game_dir: &Path) -> PathBuf {
    local_dir(game_dir).join("Mods")
}

fn bin_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("bin")
}

fn data_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("Data")
}

fn se_config_dir(game_dir: &Path) -> PathBuf {
    local_dir(game_dir).join("Script Extender")
}

fn game_root(game_dir: &Path) -> PathBuf {
    game_dir.to_path_buf()
}

fn copies(instructions: &[Instruction]) -> impl Iterator<Item = (&str, &str)> {
    instructions.iter().filter_map(|i| match i {
        Instruction::Copy { source, destination } => Some((source.as_str(), destination.as_str())),
        _ => None,
    })
}

/// `isBG3SE`.
fn is_bg3se(instructions: &[Instruction]) -> bool {
    copies(instructions).any(|(_, d)| paths::file_name(d).eq_ignore_ascii_case("dwrite.dll"))
}

/// `isLoose`: a `Data`, `Generated` or `Public` folder in the archive.
fn is_loose(instructions: &[Instruction]) -> bool {
    copies(instructions).any(|(s, _)| ["Data/", "Generated/", "Public/"].iter().any(|f| s.contains(f)))
}

/// `isReplacer`. Upstream asks first ("Mod looks like a replacer"); its
/// default answer, "Install as Replacer", is taken here.
fn is_replacer(instructions: &[Instruction]) -> bool {
    copies(instructions).any(|(_, d)| ORIGINAL_FILES.contains(&d.to_lowercase().as_str()))
}

impl GameSupport for BaldursGate3 {
    fn id(&self) -> &'static str {
        GAME_ID
    }
    fn name(&self) -> &'static str {
        "Baldur's Gate 3"
    }
    fn nexus_domain(&self) -> &'static str {
        GAME_ID
    }
    fn store_ids(&self) -> StoreIds {
        StoreIds { steam_app_id: Some("1086940"), gog_id: Some("1456460669"), epic_app_name: None }
    }
    fn required_files(&self) -> &'static [&'static str] {
        &[EXECUTABLE]
    }
    fn executable(&self) -> &'static str {
        EXECUTABLE
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        &[("SteamAPPId", "1086940")]
    }
    fn tools(&self) -> &'static [ToolDef] {
        TOOLS
    }
    /// `getGameVersion`: the Vulkan executable's product version.
    fn installed_version(&self, game_dir: &Path) -> Option<String> {
        crate::games::exe_product_version(&game_dir.join("bin").join("bg3.exe"))
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        vec![
            Arc::new(Bg3SeInstaller),
            Arc::new(SeConfigInstaller),
            Arc::new(EngineInjectorInstaller),
            Arc::new(ReplacerInstaller),
            Arc::new(ModFixerInstaller),
            Arc::new(PakInstaller::new()),
        ]
    }
    /// The default type (id "") deploys paks to the Mods folder (`queryModPath`).
    fn mod_types(&self) -> Vec<ModType> {
        vec![
            ModType { id: "", priority: 100, target: mods_dir, test: None },
            ModType { id: MOD_TYPE_BG3SE, priority: 15, target: bin_dir, test: Some(is_bg3se) },
            ModType { id: MOD_TYPE_LOOSE, priority: 20, target: data_dir, test: Some(is_loose) },
            ModType { id: MOD_TYPE_REPLACER, priority: 25, target: data_dir, test: Some(is_replacer) },
            ModType { id: MOD_TYPE_SECONFIG, priority: 15, target: se_config_dir, test: None },
            // Upstream's built-in "dinput" type: the game folder itself.
            ModType { id: "dinput", priority: 100, target: game_root, test: None },
        ]
    }
    fn load_orders(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        vec![Arc::new(load_order::Bg3LoadOrder { local: None })]
    }
}

fn files_only(files: &[String]) -> impl Iterator<Item = &String> {
    files.iter().filter(|f| !paths::is_dir(f))
}

/// `bg3-bg3se`: Script Extender's DLLs into `bin`.
struct Bg3SeInstaller;

impl Installer for Bg3SeInstaller {
    fn id(&self) -> &str {
        "bg3-bg3se"
    }
    fn priority(&self) -> i32 {
        15
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let found = files.iter().any(|f| paths::file_name(f).eq_ignore_ascii_case("dwrite.dll"));
        Ok(if found { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        Ok(files_only(files)
            .filter(|f| paths::extension_lower(f) == "dll")
            .map(|f| Instruction::Copy { source: f.clone(), destination: paths::file_name(f).to_string() })
            .collect())
    }
}

/// The top folder of a Script Extender config archive (`findSEConfigRoot`).
fn se_config_root(files: &[String]) -> Option<&str> {
    files.iter().find_map(|f| {
        let mut segments = f.split('/').filter(|s| !s.is_empty());
        let first = segments.next()?;
        (segments.next().is_some() && SE_CONFIG_FOLDERS.contains(&first.to_lowercase().as_str())).then_some(first)
    })
}

/// `bg3-se-config`: the folder's content into the Script Extender folder.
struct SeConfigInstaller;

impl Installer for SeConfigInstaller {
    fn id(&self) -> &str {
        "bg3-se-config"
    }
    fn priority(&self) -> i32 {
        15
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(if se_config_root(files).is_some() { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let root = se_config_root(files)
            .ok_or_else(|| anyhow::anyhow!("The archive does not contain an SE_CONFIG or Script Extender folder"))?
            .to_lowercase();
        let mut out: Vec<Instruction> = files_only(files)
            .map(|f| {
                let destination = match f.split_once('/') {
                    Some((first, rest)) if first.to_lowercase() == root => rest.to_string(),
                    _ => f.clone(),
                };
                Instruction::Copy { source: f.clone(), destination }
            })
            .collect();
        out.push(Instruction::SetModType(MOD_TYPE_SECONFIG.into()));
        Ok(out)
    }
}

/// Where a `bin` folder starts in `f` (upstream looks for `bin` + separator).
fn bin_index(f: &str) -> Option<usize> {
    let lower = f.to_lowercase();
    if lower.starts_with("bin/") {
        return Some(0);
    }
    lower.find("/bin/").map(|i| i + 1)
}

/// `bg3-engine-injector`: anything with a `bin` folder, from there, into the game folder.
struct EngineInjectorInstaller;

impl Installer for EngineInjectorInstaller {
    fn id(&self) -> &str {
        "bg3-engine-injector"
    }
    fn priority(&self) -> i32 {
        20
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(if files.iter().any(|f| bin_index(f).is_some()) { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let mut out = vec![Instruction::SetModType("dinput".into())];
        out.extend(files_only(files).filter_map(|f| {
            bin_index(f).map(|i| Instruction::Copy { source: f.clone(), destination: f[i..].to_string() })
        }));
        Ok(out)
    }
}

/// `bg3-replacer`: archives with `Generated` or `Public` folders, or no paks
/// at all, relative to their data folder.
struct ReplacerInstaller;

impl Installer for ReplacerInstaller {
    fn id(&self) -> &str {
        "bg3-replacer"
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let paks = files.iter().any(|f| paths::extension_lower(f) == "pak");
        let gen_or_public = files.iter().any(|f| {
            let lower = f.to_lowercase();
            lower.contains("generated/") || lower.contains("public/")
        });
        Ok(if gen_or_public || !paks { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        // The folders files are in, upper-cased as upstream compares them.
        let dirs: Vec<String> = files_only(files).map(|f| paths::parent(f).trim_end_matches('/').to_uppercase()).collect();
        let last = |d: &str| d.rsplit('/').next().unwrap_or(d).to_string();
        let data = dirs
            .iter()
            .find(|d| ["PUBLIC", "GENERATED"].contains(&last(d).as_str()))
            .map(|d| d.rsplit_once('/').map(|(p, _)| p.to_string()).unwrap_or_default())
            .or_else(|| dirs.iter().find(|d| last(d) == "DATA").cloned());
        Ok(files_only(files)
            .filter_map(|f| {
                let destination = match &data {
                    None => f.clone(),
                    Some(d) if d.is_empty() => f.clone(),
                    Some(d) => {
                        let prefix = format!("{d}/");
                        if !f.to_uppercase().starts_with(&prefix) {
                            return None;
                        }
                        f[prefix.len()..].to_string()
                    }
                };
                Some(Instruction::Copy { source: f.clone(), destination })
            })
            .collect())
    }
}

/// `bg3-modfixer`: the ModFixer paks into the Mods folder.
struct ModFixerInstaller;

impl Installer for ModFixerInstaller {
    fn id(&self) -> &str {
        "bg3-modfixer"
    }
    fn priority(&self) -> i32 {
        25
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let found = files.iter().any(|f| paths::file_name(f).eq_ignore_ascii_case("modfixer.pak"));
        Ok(if found { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let mut out = vec![Instruction::Attribute { key: "modFixer".into(), value: serde_json::Value::Bool(true) }];
        out.extend(
            files_only(files)
                .filter(|f| paths::extension_lower(f) == "pak")
                .map(|f| Instruction::Copy { source: f.clone(), destination: paths::file_name(f).to_string() }),
        );
        Ok(out)
    }
}

/// Upstream's default install with the game's stop pattern (`[^/]*\.pak`):
/// everything below the folder holding the shallowest pak. `info.json`
/// files are left out (`ignoreDeploy`).
struct PakInstaller {
    patterns: Vec<Regex>,
}

impl PakInstaller {
    fn new() -> Self {
        let re = RegexBuilder::new(r"(^|/)[^/]*\.pak(/|$)").case_insensitive(true).build().expect("valid stop pattern");
        PakInstaller { patterns: vec![re] }
    }
}

impl Installer for PakInstaller {
    fn id(&self) -> &str {
        "bg3-paks"
    }
    fn priority(&self) -> i32 {
        99
    }
    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let paks = files.iter().any(|f| paths::extension_lower(f) == "pak");
        Ok(if paks { Supported::yes() } else { Supported::no() })
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let prefix = super::gamebryo::find_path_prefix(files, &self.patterns);
        Ok(files_only(files)
            .filter(|f| paths::starts_with_ci(f, &prefix))
            .filter(|f| !paths::file_name(f).eq_ignore_ascii_case("info.json"))
            .map(|f| Instruction::Copy { source: f.clone(), destination: f[prefix.len()..].to_string() })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_dir() -> PathBuf {
        PathBuf::from("C:/nowhere")
    }

    fn install(installer: &dyn Installer, files: &[&str]) -> (bool, Vec<Instruction>) {
        let files: Vec<String> = files.iter().map(|s| s.to_string()).collect();
        let dir = ctx_dir();
        let ctx = InstallContext {
            game_id: GAME_ID,
            game_dir: &dir,
            extracted: &dir,
            archive_name: "x.zip",
            mod_name: "x",
            choices: None,
            unattended: true,
            prompt: None,
        };
        let supported = installer.test(&files, &ctx).unwrap().supported;
        let out = if supported { installer.install(&files, &ctx).unwrap() } else { Vec::new() };
        (supported, out)
    }

    fn dests(instructions: &[Instruction]) -> Vec<&str> {
        copies(instructions).map(|(_, d)| d).collect()
    }

    #[test]
    fn pak_mods_land_in_the_mods_folder_root() {
        let (ok, out) = install(&PakInstaller::new(), &["My Mod/", "My Mod/MyMod.pak", "My Mod/info.json", "readme.txt"]);
        assert!(ok);
        assert_eq!(dests(&out), ["MyMod.pak"]);
        assert_eq!(crate::games::detect_mod_type(&BaldursGate3, &out), "");
    }

    #[test]
    fn script_extender_goes_to_bin() {
        let (ok, out) = install(&Bg3SeInstaller, &["bin/DWrite.dll", "bin/readme.txt", "ScriptExtenderUpdaterConfig.json"]);
        assert!(ok);
        assert_eq!(dests(&out), ["DWrite.dll"]);
        assert_eq!(crate::games::detect_mod_type(&BaldursGate3, &out), MOD_TYPE_BG3SE);
    }

    #[test]
    fn se_config_strips_its_top_folder() {
        let (ok, out) = install(&SeConfigInstaller, &["Script Extender/", "Script Extender/Mod/config.json"]);
        assert!(ok);
        assert_eq!(dests(&out), ["Mod/config.json"]);
        assert_eq!(crate::games::detect_mod_type(&BaldursGate3, &out), MOD_TYPE_SECONFIG);
        assert!(!install(&SeConfigInstaller, &["config.json"]).0);
    }

    #[test]
    fn engine_injectors_copy_from_bin() {
        let (ok, out) = install(&EngineInjectorInstaller, &["Injector/bin/NativeMods/x.dll", "Injector/readme.md"]);
        assert!(ok);
        assert_eq!(dests(&out), ["bin/NativeMods/x.dll"]);
        assert_eq!(crate::games::detect_mod_type(&BaldursGate3, &out), "dinput");
        assert!(!install(&EngineInjectorInstaller, &["robin/x.pak"]).0);
    }

    #[test]
    fn loose_files_install_relative_to_their_data_folder() {
        let (ok, out) = install(
            &ReplacerInstaller,
            &["Mod/Data/Public/Gustav/Stats/a.txt", "Mod/Data/Generated/b.dds", "Mod/readme.txt"],
        );
        assert!(ok);
        assert_eq!(dests(&out), ["Public/Gustav/Stats/a.txt", "Generated/b.dds"]);
        assert_eq!(crate::games::detect_mod_type(&BaldursGate3, &out), MOD_TYPE_LOOSE);
        // Paks without loose folders are left to the pak installer.
        assert!(!install(&ReplacerInstaller, &["x/a.pak"]).0);
    }

    #[test]
    fn a_game_pak_is_a_replacer() {
        let (ok, out) = install(&ReplacerInstaller, &["Generated/x.txt", "Gustav.pak"]);
        assert!(ok);
        assert!(dests(&out).contains(&"Gustav.pak"));
        // Loose comes first by priority, as upstream's mod type tests.
        let only_pak = vec![Instruction::Copy { source: "Gustav.pak".into(), destination: "Gustav.pak".into() }];
        assert_eq!(crate::games::detect_mod_type(&BaldursGate3, &only_pak), MOD_TYPE_REPLACER);
    }

    #[test]
    fn mod_fixer_marks_the_mod() {
        let (ok, out) = install(&ModFixerInstaller, &["ModFixer/ModFixer.pak"]);
        assert!(ok);
        assert_eq!(dests(&out), ["ModFixer.pak"]);
        assert!(out.iter().any(|i| matches!(i, Instruction::Attribute { key, .. } if key == "modFixer")));
    }

    #[test]
    fn local_folder_follows_the_override() {
        // Read only: the override is how tests and fake setups avoid the real folder.
        let real = dirs::data_local_dir().unwrap_or_default().join("Larian Studios").join("Baldur's Gate 3");
        if super::super::gamebryo::local_override().is_none() {
            assert_eq!(local_dir(Path::new("C:/Games/BG3")), real);
        }
        assert_eq!(BaldursGate3.load_orders().len(), 1);
        assert_eq!(BaldursGate3.load_orders()[0].id(), crate::load_order::DEFAULT_LOAD_ORDER_ID);
    }
}
