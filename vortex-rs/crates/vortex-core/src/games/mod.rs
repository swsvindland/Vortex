//! Game support (port of upstream game extensions, `registerGame` + friends).

pub mod cyberpunk2077;
pub mod gamebryo;
pub mod skyrimse;
pub mod tools;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;

use crate::gamestore::StoreIds;
use crate::install::{Installer, Instruction};
pub use tools::ToolDef;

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
    /// Vortex RS's own folder for this game (`<data>/<game>`) and for the app.
    pub game_data: &'a Path,
    pub app_data: &'a Path,
    /// Plugin setups of collections installed into this profile that this
    /// deploy applies (Bethesda games).
    pub plugin_setups: &'a [PendingPluginSetup],
    /// Sort plugins with LOOT after this deploy (Bethesda games).
    pub sort_plugins: bool,
    /// Where the game's plugin list lives, instead of the folder under
    /// `%LOCALAPPDATA%` (tests).
    pub plugin_list_dir: Option<&'a Path>,
}

impl<'a> DeployContext<'a> {
    /// A plain deploy: no tools skipped, no collection data, no sorting.
    pub fn simple(game_dir: &'a Path, mods: &'a [DeployedMod<'a>], data: &'a Path) -> Self {
        DeployContext {
            game_dir,
            mods,
            collection_load_order: None,
            run_tools: true,
            game_data: data,
            app_data: data,
            plugin_setups: &[],
            sort_plugins: false,
            plugin_list_dir: None,
        }
    }
}

/// A collection's plugin setup, with the staging folders of the collection's
/// mods (its plugins are the plugin files at their top).
#[derive(Debug, Clone)]
pub struct PendingPluginSetup {
    pub slug: String,
    pub setup: crate::collections::types::PluginSetup,
    pub skip_rules: bool,
    pub members: Vec<PathBuf>,
}

/// What `after_deploy` has to say.
#[derive(Debug, Default)]
pub struct PostDeploy {
    /// Problems, logged and counted with the deploy's warnings.
    pub warnings: Vec<String>,
    /// Things to tell the user (upstream notifications).
    pub notices: Vec<(crate::engine::Level, String)>,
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
    /// Where mods of the default type deploy, relative to the game folder
    /// (upstream `queryModPath`; `Data` for Bethesda games).
    fn mod_path(&self) -> &'static str {
        ""
    }
    /// Game-specific installers, tried in ascending priority before the generic ones.
    fn installers(&self) -> Vec<Arc<dyn Installer>>;
    /// Mod types this game registers (the default type, id "", deploys to the game folder).
    fn mod_types(&self) -> Vec<ModType>;
    /// Hook run after files were deployed (load order files, REDmod deploy, ...).
    fn after_deploy(&self, _ctx: &DeployContext) -> Result<PostDeploy> {
        Ok(PostDeploy::default())
    }
    /// Files that hold a profile's own state, such as load orders and the
    /// plugin list, as (name of the profile's copy, live file). Each profile
    /// keeps its own copy: they are saved when a profile is left and put back
    /// when it is activated (upstream `registerProfileFile`).
    fn profile_files(&self, _game_dir: &Path) -> Vec<(String, PathBuf)> {
        Vec::new()
    }
    /// Arguments the game starts with (upstream `parameters`).
    fn parameters(&self) -> &'static [&'static str] {
        &[]
    }
    /// Environment the game starts with (upstream `environment`: the store
    /// ids, so a game run directly finds its store).
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }
    /// The game must be started through this store's launcher rather than
    /// its exe (upstream `requiresLauncher`; Epic for Skyrim).
    fn requires_launcher(&self, _store: &crate::gamestore::Store) -> bool {
        false
    }
    /// Bethesda games: the INI files a profile can have its own copy of, and
    /// where save games go (upstream `local-gamesettings`, savegame management).
    fn game_settings(&self, _store: Option<&crate::gamestore::Store>) -> Option<crate::game_settings::SettingsFiles> {
        None
    }
    /// Bethesda games: how LOOT knows the game.
    fn loot(&self) -> Option<gamebryo::LootGame> {
        None
    }
    /// Tools the game supports (upstream `supportedTools`), in display order.
    fn tools(&self) -> &'static [ToolDef] {
        &[]
    }
    /// The installed game's version, compared against the versions a
    /// collection was made with (upstream `getInstalledVersion`: the game
    /// extension's `getGameVersion`, else the executable's version). For
    /// Cyberpunk both read the executable's product version.
    fn installed_version(&self, game_dir: &Path) -> Option<String> {
        exe_product_version(&game_dir.join(self.executable()))
    }
}

/// The product version in a Windows executable's version resource, as
/// `major.minor.build.patch` (what `exe-version`'s `getProductVersion` gives
/// upstream). Reads the file itself, so it works on any platform.
pub fn exe_product_version(path: &Path) -> Option<String> {
    let map = pelite::FileMap::open(path).ok()?;
    let bytes = map.as_ref();
    let info = match pelite::pe64::PeFile::from_bytes(bytes) {
        Ok(file) => {
            use pelite::pe64::Pe;
            file.resources().ok()?.version_info().ok()?
        }
        Err(_) => {
            use pelite::pe32::Pe;
            pelite::pe32::PeFile::from_bytes(bytes).ok()?.resources().ok()?.version_info().ok()?
        }
    };
    let v = info.fixed()?.dwProductVersion;
    Some(format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Patch))
}

/// All supported games.
pub fn all() -> Vec<Arc<dyn GameSupport>> {
    vec![Arc::new(cyberpunk2077::Cyberpunk2077), Arc::new(skyrimse::SkyrimSE)]
}

pub fn by_id(id: &str) -> Option<Arc<dyn GameSupport>> {
    all().into_iter().find(|g| g.id() == id)
}

pub fn by_nexus_domain(domain: &str) -> Option<Arc<dyn GameSupport>> {
    all().into_iter().find(|g| g.nexus_domain().eq_ignore_ascii_case(domain))
}

/// The error for a Nexus file or collection of another game than the managed one.
pub fn other_game_error(what: &str, domain: &str, managed: &dyn GameSupport) -> anyhow::Error {
    match by_nexus_domain(domain) {
        Some(g) => anyhow::anyhow!(
            "{what} is for {}, but {} is the managed game. Switch to {} on the Games page first.",
            g.name(),
            managed.name(),
            g.name()
        ),
        None => anyhow::anyhow!("{what} is for \"{domain}\", a game Vortex RS doesn't support yet"),
    }
}

/// Profile files given relative to the game folder.
pub fn in_game_dir(game_dir: &Path, relative: &[&str]) -> Vec<(String, PathBuf)> {
    relative.iter().map(|r| (crate::profiles::saved_name(r), game_dir.join(r))).collect()
}

/// Where mods of the default type deploy.
pub fn mod_root(game: &dyn GameSupport, game_dir: &Path) -> PathBuf {
    match game.mod_path() {
        "" => game_dir.to_path_buf(),
        p => game_dir.join(p),
    }
}

/// Deployment root for `mod_type` (falls back to the default type's root).
pub fn mod_type_target(game: &dyn GameSupport, mod_type: &str, game_dir: &Path) -> PathBuf {
    game.mod_types()
        .into_iter()
        .find(|t| t.id == mod_type)
        .map(|t| (t.target)(game_dir))
        .unwrap_or_else(|| mod_root(game, game_dir))
}

/// Every folder mods of this game deploy into (upstream writes a
/// `vortex.deployment*.json` into each).
pub fn deployment_roots(game: &dyn GameSupport, game_dir: &Path) -> Vec<PathBuf> {
    let mut roots = vec![game_dir.to_path_buf(), mod_root(game, game_dir)];
    roots.extend(game.mod_types().iter().map(|t| (t.target)(game_dir)));
    roots.sort();
    roots.dedup();
    roots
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
