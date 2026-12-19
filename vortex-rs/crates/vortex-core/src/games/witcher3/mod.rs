//! The Witcher 3 (port of `game-witcher3` 1.7.5: `index.ts`, `common.ts`,
//! `edition.ts`, `modTypes.ts`).
//!
//! - Installing: the extension's six installers (`installers.rs`).
//! - Deploying: mods merge into `Mods` (each mod brings its own `mod...`
//!   folder); menu mods and top-level mods deploy to the game folder, DLC
//!   mods to `DLC`.
//! - Load order: `Documents\The Witcher 3\mods.settings`, the folder
//!   priorities the game reads (`load_order.rs`).
//!
//! Not ported: the Script Merger download and its merge inventory, menu mod
//! settings merging (`menumod.ts`, `mergers.ts`), the profile's merged
//! scripts (`local_merges`), the collection's script merges, health checks,
//! the mod limit patcher and the registry lookup of the install folder.

mod installers;
pub mod load_order;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::gamestore::StoreIds;
use crate::install::{Installer, Instruction};
use crate::load_order::LoadOrderProvider;

use super::{GameSupport, ModType, ToolDef};

pub const GAME_ID: &str = "witcher3";

/// `determineExecutable`: DirectX 12 where it exists (Next-Gen and the
/// remaster). The port has no per-install executable, so Classic (1.x)
/// installs start through the DX11 tool.
pub const DX12_EXECUTABLE: &str = "bin/x64_DX12/witcher3.exe";
pub const DX11_EXECUTABLE: &str = "bin/x64/witcher3.exe";

/// Present in every edition (the DX11 binary isn't in the remaster).
const REQUIRED_FILE: &str = "content/content0/scripts/game/r4Game.ws";

pub const SCRIPT_MERGER_ID: &str = "W3ScriptMerger";

/// `CONFIG_MATRIX_REL_PATH`, `/`-separated.
pub const CONFIG_MATRIX_REL_PATH: &str = "bin/config/r4game/user_config_matrix/pc";
/// `PART_SUFFIX`: W3MM's `{file}.part.txt` settings fragments.
pub const PART_SUFFIX: &str = ".part.txt";
/// `LOCKED_PREFIX`: merges and patches that must load first.
pub const LOCKED_PREFIX: &str = "mod0000_";
/// `UNI_PATCH`.
pub const UNI_PATCH: &str = "mod0000____CompilationTrigger";

pub const MOD_TYPE_MENU_MOD_ROOT: &str = "witcher3menumodroot";
pub const MOD_TYPE_TL: &str = "witcher3tl";
pub const MOD_TYPE_DLC: &str = "witcher3dlc";
pub const MOD_TYPE_MOD_LIMIT_PATCHER: &str = "w3modlimitpatcher";
pub const MOD_TYPE_MENU_MOD_DOCUMENTS: &str = "witcher3menumoddocuments";

const TOOLS: &[ToolDef] = &[
    ToolDef::new(SCRIPT_MERGER_ID, "W3 Script Merger", &["WitcherScriptMerger.exe"]),
    ToolDef { relative: true, ..ToolDef::new("witcher3_DX11", "The Witcher 3 (DX11 - Classic/Next-Gen only)", &[DX11_EXECUTABLE]) },
    ToolDef { relative: true, ..ToolDef::new("witcher3_DX12", "The Witcher 3 (DX12)", &[DX12_EXECUTABLE]) },
];

/// `Documents\The Witcher 3`, where the game keeps `mods.settings` and its
/// settings. With `VORTEX_RS_MY_GAMES` set (a stand-in for
/// `Documents\My Games`, for trying things on a fake game) it is
/// `<VORTEX_RS_MY_GAMES>\The Witcher 3` instead, so the real one is never
/// touched.
pub fn documents_dir() -> Option<PathBuf> {
    std::env::var_os("VORTEX_RS_MY_GAMES")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::document_dir)
        .map(|d| d.join("The Witcher 3"))
}

pub struct Witcher3;

fn game_root(game_dir: &Path) -> PathBuf {
    game_dir.to_path_buf()
}

fn dlc_dir(game_dir: &Path) -> PathBuf {
    game_dir.join("DLC")
}

fn documents_target(game_dir: &Path) -> PathBuf {
    documents_dir().unwrap_or_else(|| game_dir.to_path_buf())
}

fn lower_slashes(p: &str) -> String {
    p.replace('\\', "/").to_lowercase()
}

fn copies(instructions: &[Instruction]) -> impl Iterator<Item = (&str, &str)> {
    instructions.iter().filter_map(|i| match i {
        Instruction::Copy { source, destination } => Some((source.as_str(), destination.as_str())),
        _ => None,
    })
}

/// `testMenuModRoot` as a mod type test: a config matrix XML or a settings fragment.
fn is_menu_mod_root(instructions: &[Instruction]) -> bool {
    copies(instructions).any(|(source, _)| has_menu_mod_pattern(source))
}

pub(crate) fn has_menu_mod_pattern(path: &str) -> bool {
    let lower = lower_slashes(path);
    lower.contains(CONFIG_MATRIX_REL_PATH) || lower.contains(PART_SUFFIX)
}

fn first_segment_is(destination: &str, dir: &str) -> bool {
    lower_slashes(destination).split('/').next() == Some(dir)
}

/// `testTL`: a `Mods` or `bin` folder at the top, and no menu mod files.
fn is_tl(instructions: &[Instruction]) -> bool {
    let menu = copies(instructions).any(|(source, _)| {
        let lower = lower_slashes(source);
        lower.contains(CONFIG_MATRIX_REL_PATH) || lower.ends_with(PART_SUFFIX)
    });
    !menu && copies(instructions).any(|(_, d)| first_segment_is(d, "mods") || first_segment_is(d, "bin"))
}

/// `testDLC`: files under a top-level `dlc` folder.
fn is_dlc(instructions: &[Instruction]) -> bool {
    copies(instructions).any(|(_, d)| lower_slashes(d).starts_with("dlc/"))
}

impl GameSupport for Witcher3 {
    fn id(&self) -> &'static str {
        GAME_ID
    }
    fn name(&self) -> &'static str {
        "The Witcher 3"
    }
    fn nexus_domain(&self) -> &'static str {
        GAME_ID
    }
    /// One id per store: Steam's base app (the GOTY package installs it
    /// too), GOG's base game, Epic. Upstream also tries the GOG GOTY and
    /// Wild Hunt ids and the registry's install folder.
    fn store_ids(&self) -> StoreIds {
        StoreIds {
            steam_app_id: Some("292030"),
            gog_id: Some("1207664663"),
            epic_app_name: Some("725a22e15ed74735bb0d6a19f3cc82d0"),
        }
    }
    fn required_files(&self) -> &'static [&'static str] {
        &[REQUIRED_FILE]
    }
    fn executable(&self) -> &'static str {
        DX12_EXECUTABLE
    }
    fn mod_path(&self) -> &'static str {
        "Mods"
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        &[("SteamAPPId", "292030")]
    }
    fn tools(&self) -> &'static [ToolDef] {
        TOOLS
    }
    fn installed_version(&self, game_dir: &Path) -> Option<String> {
        crate::games::exe_product_version(&game_dir.join(DX12_EXECUTABLE))
            .or_else(|| crate::games::exe_product_version(&game_dir.join(DX11_EXECUTABLE)))
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        installers::all()
    }
    fn mod_types(&self) -> Vec<ModType> {
        vec![
            ModType { id: MOD_TYPE_MENU_MOD_ROOT, priority: 20, target: game_root, test: Some(is_menu_mod_root) },
            ModType { id: MOD_TYPE_TL, priority: 25, target: game_root, test: Some(is_tl) },
            ModType { id: MOD_TYPE_DLC, priority: 25, target: dlc_dir, test: Some(is_dlc) },
            ModType { id: MOD_TYPE_MOD_LIMIT_PATCHER, priority: 25, target: game_root, test: None },
            ModType { id: MOD_TYPE_MENU_MOD_DOCUMENTS, priority: 60, target: documents_target, test: None },
        ]
    }
    fn load_orders(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        vec![Arc::new(load_order::W3LoadOrder { docs: None })]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(source: &str, destination: &str) -> Instruction {
        Instruction::Copy { source: source.into(), destination: destination.into() }
    }

    #[test]
    fn mod_types_are_detected_like_upstream() {
        let game = Witcher3;
        let detect = |i: &[Instruction]| crate::games::detect_mod_type(&game, i);
        assert_eq!(detect(&[copy("modA/content/x.ws", "modA/content/x.ws")]), "");
        assert_eq!(detect(&[copy("Mods/modA/content/x.ws", "Mods/modA/content/x.ws")]), MOD_TYPE_TL);
        assert_eq!(detect(&[copy("bin/x64/d.dll", "bin/x64/d.dll")]), MOD_TYPE_TL);
        assert_eq!(detect(&[copy("dlc/dlcA/content/x", "dlc/dlcA/content/x")]), MOD_TYPE_DLC);
        assert_eq!(
            detect(&[copy("bin/config/r4game/user_config_matrix/pc/input.xml", "bin/config/r4game/user_config_matrix/pc/input.xml")]),
            MOD_TYPE_MENU_MOD_ROOT
        );
        assert_eq!(detect(&[copy("Mods/modA/user.settings.part.txt", "Mods/modA/user.settings.part.txt")]), MOD_TYPE_MENU_MOD_ROOT);
        let dir = Path::new("G");
        assert_eq!(crate::games::mod_type_target(&game, "", dir), dir.join("Mods"));
        assert_eq!(crate::games::mod_type_target(&game, MOD_TYPE_DLC, dir), dir.join("DLC"));
        assert_eq!(crate::games::mod_type_target(&game, MOD_TYPE_TL, dir), dir);
    }
}
