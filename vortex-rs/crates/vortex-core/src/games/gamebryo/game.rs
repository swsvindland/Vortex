//! One table per Bethesda game: what upstream's game extensions
//! (`game-skyrim`, `game-fallout4`, …) register, plus their entries in the
//! shared tables of `gamebryo_plugin_management`, `local-gamesettings`,
//! `ini_prep`, `gamebryo-savegame-management`, `gamebryo-archive-invalidation`
//! and `script-extender-installer`. [`BethesdaGame`] turns such a table into
//! a [`GameSupport`].

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;

use super::LootGame;
use crate::game_settings::{Invalidation, SettingsFiles};
use crate::games::{DeployContext, GameSupport, ModType, PostDeploy, ToolDef};
use crate::gamestore::{GameInstall, Store, StoreIds};
use crate::install::Installer;

/// Where to look for a game (upstream `queryArgs` and `queryPath`).
#[derive(Debug, Clone, Copy)]
pub enum Source {
    Steam(&'static str),
    Gog(&'static str),
    Epic(&'static str),
    /// The Xbox package name (upstream `MS_ID`); such copies start through
    /// the Xbox app with the package's `Game` application.
    Xbox(&'static str),
    /// A registry value holding the install folder, e.g. `HKLM\Software\
    /// Wow6432Node\Bethesda Softworks\Fallout3` `Installed Path`. A game
    /// found this way has no known store (shown as set by hand).
    Registry { current_user: bool, key: &'static str, value: &'static str },
}

impl Source {
    /// The Bethesda installers' own registry entry.
    pub const fn bethesda(key: &'static str) -> Self {
        Source::Registry { current_user: false, key, value: "Installed Path" }
    }
}

/// A game's INI files and the settings Vortex manages in them, per store
/// (upstream's `mygamesPath` overlays for GOG and Epic copies).
#[derive(Debug, Clone, Copy)]
pub struct SettingsDef {
    pub my_games: &'static str,
    /// `My Games` folder of GOG copies, `""` when it's the same.
    pub my_games_gog: &'static str,
    /// `My Games` folder of Epic copies, `""` when it's the same.
    pub my_games_epic: &'static str,
    pub files: &'static [(&'static str, bool)],
    pub saves_ini: Option<&'static str>,
    pub saves_prefix: &'static str,
    pub invalidation: Option<Invalidation>,
}

impl SettingsDef {
    pub fn for_store(&self, store: Option<&Store>) -> SettingsFiles {
        let my_games = match store {
            Some(Store::Gog) if !self.my_games_gog.is_empty() => self.my_games_gog,
            Some(Store::Epic) if !self.my_games_epic.is_empty() => self.my_games_epic,
            // Upstream's overlays for Xbox copies (`open-directory`, `local-gamesettings`).
            Some(Store::Xbox) => match self.my_games {
                "Skyrim Special Edition" => "Skyrim Special Edition MS",
                "Fallout4" => "Fallout4 MS",
                other => other,
            },
            _ => self.my_games,
        };
        SettingsFiles {
            my_games,
            files: self.files,
            saves_ini: self.saves_ini,
            saves_prefix: self.saves_prefix,
            invalidation: self.invalidation,
        }
    }
}

/// A Gamebryo / Creation Engine game, as a table.
pub struct BethesdaGame {
    pub id: &'static str,
    pub name: &'static str,
    pub nexus_domain: &'static str,
    /// Where to look, first hit wins.
    pub sources: &'static [Source],
    /// Epic copies of the older Fallouts have one folder per language: the
    /// first of these that exists is the game folder (upstream defaults to
    /// English).
    pub epic_language_folders: &'static [&'static str],
    pub required_files: &'static [&'static str],
    pub executable: &'static str,
    pub mod_path: &'static str,
    pub installers: fn() -> Vec<Arc<dyn Installer>>,
    pub mod_types: fn() -> Vec<ModType>,
    pub tools: &'static [ToolDef],
    pub environment: &'static [(&'static str, &'static str)],
    /// Epic copies start through the Epic launcher (upstream `requiresLauncher`).
    pub epic_launcher: bool,
    pub loot: Option<LootGame>,
    pub settings: Option<SettingsDef>,
    /// Added to the executable's version (`-VR` for the VR games).
    pub version_suffix: &'static str,
}

impl BethesdaGame {
    fn first(&self, pick: fn(&Source) -> Option<&'static str>) -> Option<&'static str> {
        self.sources.iter().find_map(pick)
    }

    /// The first existing language folder of an Epic copy, else the folder itself.
    pub(crate) fn language_folder(&self, path: PathBuf) -> PathBuf {
        self.epic_language_folders.iter().map(|f| path.join(f)).find(|p| p.is_dir()).unwrap_or(path)
    }
}

/// A registry value naming a folder that exists.
#[cfg(windows)]
fn registry_folder(current_user: bool, key: &str, value: &str) -> Option<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let hive = RegKey::predef(if current_user { HKEY_CURRENT_USER } else { HKEY_LOCAL_MACHINE });
    let path = PathBuf::from(hive.open_subkey(key).ok()?.get_value::<String, _>(value).ok()?);
    path.is_dir().then_some(path)
}

#[cfg(not(windows))]
fn registry_folder(_current_user: bool, _key: &str, _value: &str) -> Option<PathBuf> {
    None
}

/// Look in one place.
fn find(source: &Source) -> Option<(PathBuf, Store)> {
    match *source {
        Source::Steam(app) => crate::gamestore::steam::find_app(app).map(|p| (p, Store::Steam)),
        #[cfg(windows)]
        Source::Gog(id) => crate::gamestore::gog::find_game(id).map(|p| (p, Store::Gog)),
        #[cfg(windows)]
        Source::Epic(app) => crate::gamestore::epic::find_game(app).map(|p| (p, Store::Epic)),
        #[cfg(not(windows))]
        Source::Gog(_) | Source::Epic(_) => None,
        Source::Xbox(app) => crate::gamestore::xbox::find(app).map(|e| (e.game_path, Store::Xbox)),
        Source::Registry { current_user, key, value } => registry_folder(current_user, key, value).map(|p| (p, Store::Manual)),
    }
}

impl GameSupport for BethesdaGame {
    fn id(&self) -> &'static str {
        self.id
    }
    fn name(&self) -> &'static str {
        self.name
    }
    fn nexus_domain(&self) -> &'static str {
        self.nexus_domain
    }
    fn store_ids(&self) -> StoreIds {
        StoreIds {
            steam_app_id: self.first(|s| if let Source::Steam(id) = s { Some(*id) } else { None }),
            gog_id: self.first(|s| if let Source::Gog(id) = s { Some(*id) } else { None }),
            epic_app_name: self.first(|s| if let Source::Epic(id) = s { Some(*id) } else { None }),
        }
    }
    /// Every source in the game's order; the first folder with the game's
    /// files wins (a leftover folder of an uninstalled copy doesn't hide
    /// another store's copy).
    fn discover(&self) -> Option<GameInstall> {
        let found: Vec<GameInstall> = self
            .sources
            .iter()
            .filter_map(find)
            .map(|(path, store)| {
                // Xbox copies of the older games have the same language folders.
                let path = if matches!(store, Store::Epic | Store::Xbox) { self.language_folder(path) } else { path };
                GameInstall { path, store }
            })
            .collect();
        let complete = found.iter().position(|g| crate::gamestore::has_required_files(&g.path, self.required_files));
        found.into_iter().nth(complete.unwrap_or(0))
    }
    fn required_files(&self) -> &'static [&'static str] {
        self.required_files
    }
    fn executable(&self) -> &'static str {
        self.executable
    }
    fn mod_path(&self) -> &'static str {
        self.mod_path
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        (self.installers)()
    }
    fn mod_types(&self) -> Vec<ModType> {
        (self.mod_types)()
    }
    fn after_deploy(&self, ctx: &DeployContext) -> Result<PostDeploy> {
        match &self.loot {
            Some(lg) => super::plugins::after_deploy(lg, ctx),
            None => Ok(PostDeploy::default()),
        }
    }
    fn loot(&self) -> Option<LootGame> {
        self.loot
    }
    fn tools(&self) -> &'static [ToolDef] {
        self.tools
    }
    fn environment(&self) -> &'static [(&'static str, &'static str)] {
        self.environment
    }
    fn game_settings(&self, store: Option<&Store>) -> Option<SettingsFiles> {
        self.settings.map(|s| s.for_store(store))
    }
    /// Upstream's `requiresLauncher`: Epic copies of some games, and the
    /// Xbox copies of the games with an Xbox package.
    fn requires_launcher(&self, store: &Store) -> bool {
        (self.epic_launcher && *store == Store::Epic) || (*store == Store::Xbox && self.xbox().is_some())
    }
    fn xbox(&self) -> Option<crate::gamestore::XboxId> {
        self.first(|s| if let Source::Xbox(id) = s { Some(*id) } else { None })
            .map(|app_id| crate::gamestore::XboxId { app_id, exec_name: "Game" })
    }
    /// plugins.txt, and loadorder.txt where the game has one (upstream
    /// registers both as profile files).
    fn profile_files(&self, game_dir: &Path) -> Vec<(String, PathBuf)> {
        self.loot.map(|lg| super::plugins::profile_files(&lg, game_dir)).unwrap_or_default()
    }
    fn installed_version(&self, game_dir: &Path) -> Option<String> {
        crate::games::exe_product_version(&game_dir.join(self.executable)).map(|v| format!("{v}{}", self.version_suffix))
    }
}
