//! Game support (port of upstream game extensions, `registerGame` + friends).

pub mod cyberpunk2077;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;

use crate::gamestore::StoreIds;
use crate::install::{Installer, Instruction};

/// A mod type decides where a mod's files are deployed (upstream `registerModType`).
pub struct ModType {
    pub id: &'static str,
    /// Lower runs first when auto-detecting a type from instructions.
    pub priority: i32,
    /// Absolute deployment root for this type, given the game folder.
    pub target: fn(game_dir: &Path) -> PathBuf,
    /// Auto-detect: if the installer did not set a mod type explicitly, the
    /// lowest-priority type whose test passes is used (upstream `isSupported`).
    pub test: Option<fn(instructions: &[Instruction]) -> bool>,
}

/// A mod as seen by game-specific deployment hooks.
pub struct DeployedMod<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub mod_type: &'a str,
    /// Staging folder of this mod.
    pub staging: &'a Path,
}

/// Context passed to `GameSupport::after_deploy`.
pub struct DeployContext<'a> {
    pub game_dir: &'a Path,
    /// Enabled mods in deployment order (later wins conflicts).
    pub mods: &'a [DeployedMod<'a>],
    /// Load order supplied by a collection, if any (raw collection.json `loadOrder`).
    pub collection_load_order: Option<&'a serde_json::Value>,
    /// False for intermediate deploys (between collection install phases):
    /// skip slow external tools such as `redMod.exe`; the final deploy runs them.
    pub run_tools: bool,
}

pub trait GameSupport: Send + Sync {
    /// Vortex game id, e.g. `cyberpunk2077`.
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// Nexus Mods domain, e.g. `cyberpunk2077`.
    fn nexus_domain(&self) -> &'static str;
    fn store_ids(&self) -> StoreIds;
    /// Files (relative to the game folder) that must exist for a folder to be this game.
    fn required_files(&self) -> &'static [&'static str];
    /// Main executable, relative to the game folder.
    fn executable(&self) -> &'static str;
    /// Game-specific installers, tried in ascending priority before the generic ones.
    fn installers(&self) -> Vec<Arc<dyn Installer>>;
    /// Mod types this game registers (the default type, id "", deploys to the game folder).
    fn mod_types(&self) -> Vec<ModType>;
    /// Hook run after files were deployed (load order files, REDmod deploy, ...).
    fn after_deploy(&self, _ctx: &DeployContext) -> Result<()> {
        Ok(())
    }
    /// Files in the game folder (relative paths) that hold a profile's own
    /// state, such as load orders. Each profile keeps its own copy: they are
    /// saved when a profile is left and put back when it is activated.
    fn profile_files(&self) -> &'static [&'static str] {
        &[]
    }
}

/// All supported games.
pub fn all() -> Vec<Arc<dyn GameSupport>> {
    vec![Arc::new(cyberpunk2077::Cyberpunk2077)]
}

pub fn by_id(id: &str) -> Option<Arc<dyn GameSupport>> {
    all().into_iter().find(|g| g.id() == id)
}

/// Deployment root for `mod_type` (falls back to the game folder).
pub fn mod_type_target(game: &dyn GameSupport, mod_type: &str, game_dir: &Path) -> PathBuf {
    game.mod_types()
        .into_iter()
        .find(|t| t.id == mod_type)
        .map(|t| (t.target)(game_dir))
        .unwrap_or_else(|| game_dir.to_path_buf())
}

/// Pick a mod type from instructions when the installer didn't set one.
pub fn detect_mod_type(game: &dyn GameSupport, instructions: &[Instruction]) -> String {
    if let Some(t) = instructions.iter().find_map(|i| match i {
        Instruction::SetModType(t) => Some(t.clone()),
        _ => None,
    }) {
        return t;
    }
    let mut types = game.mod_types();
    types.sort_by_key(|t| t.priority);
    types
        .into_iter()
        .find(|t| t.test.is_some_and(|test| test(instructions)))
        .map(|t| t.id.to_string())
        .unwrap_or_default()
}
