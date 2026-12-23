//! Game support (port of upstream game extensions, `registerGame` + friends).

pub mod bethesda;
pub mod baldursgate3;
pub mod bladeandsorcery;
pub mod bloodstained;
pub mod codevein;
pub mod conanexiles;
pub mod cyberpunk2077;
pub mod gamebryo;
pub mod generic;
pub mod microsoftflightsimulator;
pub mod modtypes;
pub mod pak_prefix;
pub mod sevendaystodie;
pub mod skyrimse;
pub mod stardewvalley;
pub mod starfield;
pub mod spyro;
pub mod tools;
pub mod witcher3;
pub mod xcom2;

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
    /// The profile's load orders by id, read back from the game and written
    /// by this deploy (`GameSupport::load_orders`); `None` when this deploy
    /// didn't sync them (between collection install phases).
    pub load_orders: Option<&'a crate::load_order::StoredOrders>,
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
            load_orders: None,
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
    /// Mods with several new plugins, none of them enabled: the mod's name
    /// and those plugins (upstream's "contains multiple plugins" notice).
    pub multiple_plugins: Vec<(String, Vec<String>)>,
    /// What LOOT said about the plugins, when it sorted them.
    pub loot_info: Option<std::collections::BTreeMap<String, gamebryo::loot::PluginInfo>>,
    /// The cycle that stopped LOOT's sort.
    pub loot_cycle: Option<gamebryo::loot::Cycle>,
}

/// How much of a mod a copy of the game can use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModFit {
    Full,
    /// It is installed; the text says what doesn't work.
    Partly(String),
    /// It isn't installed; the text says why.
    Unusable(String),
}

/// A copy of a game that differs from the one its mods are made for (the Mac
/// version of a Windows game).
pub trait Port: Sync {
    /// Where the staged file `rel` goes below its mod type's folder; `None`
    /// for files this copy has no use for.
    fn place(&self, rel: &Path) -> Option<PathBuf>;
    /// What this copy can use of a mod with these files (as staged).
    fn fit(&self, files: &[String]) -> ModFit;
}

pub trait GameSupport: Send + Sync {
    /// Vortex game id, e.g. `cyberpunk2077`.
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    /// Nexus Mods domain, e.g. `cyberpunk2077`.
    fn nexus_domain(&self) -> &'static str;
    fn store_ids(&self) -> StoreIds;
    /// Where the stores say the game is installed (upstream `queryArgs` /
    /// `queryPath`). Games with several ids per store or a registry entry
    /// (the Bethesda games) look in their own order.
    fn discover(&self) -> Option<crate::gamestore::GameInstall> {
        crate::gamestore::discover(&self.store_ids()).or_else(|| crate::gamestore::xbox::discover(self.xbox()))
    }
    /// The game's Xbox package, for games upstream finds and starts through
    /// the Xbox app (`MS_ID`, `launcher: "xbox"`).
    fn xbox(&self) -> Option<crate::gamestore::XboxId> {
        None
    }
    /// Files (relative to the game folder) that must exist for a folder to be this game.
    fn required_files(&self) -> &'static [&'static str];
    /// `dir` holds this game: its required files are there (on Linux also
    /// those of its Linux build, if Vortex supports it).
    fn is_installed_in(&self, dir: &Path) -> bool {
        crate::gamestore::has_required_files(dir, self.required_files())
    }
    /// Files a search of the disks finds the game by.
    fn files_to_search(&self) -> Vec<&'static str> {
        self.required_files().to_vec()
    }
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
    /// The arguments for the copy in `game_dir`.
    fn parameters_in(&self, _game_dir: &Path) -> &'static [&'static str] {
        self.parameters()
    }
    /// How mods fit the copy in `game_dir`, when it isn't the one they are made for.
    fn port(&self, _game_dir: &Path) -> Option<&'static dyn Port> {
        None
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
        exe_product_version(&self.executable_in(game_dir))
    }
    /// The executable in an installed copy (upstream `executable(discoveryPath)`:
    /// some games pick it by what is installed, such as a store's own build).
    fn executable_in(&self, game_dir: &Path) -> PathBuf {
        crate::spelling::on_disk(game_dir, self.executable())
    }
    /// Where mods of the default type deploy (upstream `queryModPath`). Some
    /// games keep mods outside the game folder, under Documents or AppData.
    fn mod_dir(&self, game_dir: &Path) -> PathBuf {
        match self.mod_path() {
            "" => game_dir.to_path_buf(),
            p => crate::spelling::on_disk(game_dir, p),
        }
    }
    /// Prepare the game for modding when it becomes the managed game
    /// (upstream `setup`: mod folders, config files). Returns what to tell
    /// the user.
    fn setup(&self, _game_dir: &Path) -> Result<Vec<(crate::engine::Level, String)>> {
        Ok(Vec::new())
    }
    /// Hook run after a purge removed the deployed files.
    fn after_purge(&self, _ctx: &PurgeContext) -> Result<PostDeploy> {
        Ok(PostDeploy::default())
    }
    /// False for mod types whose mods are not deployed (upstream: a mod type
    /// without a path, such as Unity Mod Manager, which runs from staging).
    fn deploys(&self, _mod_type: &str) -> bool {
        true
    }
    /// The folder each mod of this type gets inside the type's target, for
    /// games that don't merge mods (upstream `mergeMods: false`, or a
    /// function of the mod). `None` merges mods into the target.
    fn mod_subdir(&self, _mod_type: &str, _mod_id: &str) -> Option<String> {
        None
    }
    /// Symlink deployment can be used (upstream `details.supportsSymlinks`,
    /// `compatible.symlinks`). Bethesda games are excluded in `deploy.rs`
    /// as upstream's symlink activator does.
    fn supports_symlinks(&self) -> bool {
        true
    }
    /// Move deployment can be used (upstream `details.supportsMoveActivator`).
    fn supports_move_deployment(&self) -> bool {
        true
    }
    /// The game's load orders (upstream `registerLoadOrder`, and the older
    /// `registerLoadOrderPage`): a Load Order page shows them.
    fn load_orders(&self) -> Vec<Arc<dyn crate::load_order::LoadOrderProvider>> {
        Vec::new()
    }
    /// The folder a mod deploys into below its type's root, for games that
    /// give every mod its own folder (upstream `mergeMods` as a function:
    /// load order prefixes). `orders` are the profile's load orders.
    fn mod_folder(&self, _mod: &crate::state::ModEntry, _orders: &crate::load_order::StoredOrders) -> Option<String> {
        None
    }
}

/// Where a mod's files deploy: its type's target, plus the mod's own folder
/// for games that keep mods apart.
pub fn mod_deploy_root(game: &dyn GameSupport, mod_type: &str, mod_id: &str, game_dir: &Path) -> PathBuf {
    let root = mod_type_target(game, mod_type, game_dir);
    match game.mod_subdir(mod_type, mod_id) {
        Some(sub) if !sub.is_empty() => root.join(sub),
        _ => root,
    }
}

/// Context passed to `GameSupport::after_purge`.
pub struct PurgeContext<'a> {
    pub game_dir: &'a Path,
    /// Vortex RS's own folder for this game (`<data>/<game>`); its mods are in `mods`.
    pub game_data: &'a Path,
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
    let mut games: Vec<Arc<dyn GameSupport>> = vec![
        Arc::new(cyberpunk2077::Cyberpunk2077),
        Arc::new(skyrimse::SkyrimSE),
        Arc::new(baldursgate3::BaldursGate3),
        Arc::new(codevein::game()),
        Arc::new(bloodstained::game()),
        Arc::new(spyro::game()),
        Arc::new(witcher3::Witcher3),
        Arc::new(xcom2::Xcom2(xcom2::Edition::Xcom2)),
        Arc::new(xcom2::Xcom2(xcom2::Edition::WarOfTheChosen)),
        Arc::new(conanexiles::ConanExiles),
        Arc::new(bladeandsorcery::BladeAndSorcery),
        Arc::new(microsoftflightsimulator::FlightSimulator),
        Arc::new(sevendaystodie::SevenDaysToDie),
    ];
    // After Skyrim SE and Fallout 4: Skyrim VR and Fallout 4 VR share their Nexus domains.
    games.extend(bethesda::all());
    games.extend(generic::all());
    games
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
    game.mod_dir(game_dir)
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
