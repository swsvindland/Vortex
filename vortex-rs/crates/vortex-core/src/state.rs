//! Persistent state: settings, per-game mods/collections, downloads.
//!
//! Upstream keeps everything in one Redux store persisted to LevelDB, and the
//! renderer re-derives views from it on every change — a large part of why it
//! stalls with thousands of mods. Here state is plain structs saved as JSON
//! files (atomically, off the UI thread), one file per concern.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::fsops::{make_private, read_json, write_json_atomic, write_json_private};
use crate::install::FomodChoices;

/// Where the app keeps its data.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
}

impl AppPaths {
    /// `VORTEX_RS_DATA` overrides; default `<data dir>/vortex-rs`
    /// (Windows `%APPDATA%\vortex-rs`, Linux `~/.local/share/vortex-rs`).
    pub fn default_location() -> Self {
        let root = std::env::var_os("VORTEX_RS_DATA").map(PathBuf::from).unwrap_or_else(|| {
            let per_user = dirs::data_dir().map(|d| d.join("vortex-rs")).unwrap_or_else(|| PathBuf::from("vortex-rs-data"));
            // "Multi-User Mode" may point to the shared folder instead.
            crate::multi_user::resolve(&per_user, crate::multi_user::shared_root().as_deref(), crate::multi_user::grant_users)
        });
        Self { root }
    }
    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    pub fn credentials(&self) -> PathBuf {
        self.root.join("credentials.json")
    }
    pub fn game_root(&self, game: &str) -> PathBuf {
        self.root.join(game)
    }
    /// The game's mod staging folder: the one set in Settings → Mods
    /// (`storage::apply_settings`), else `<data>/<game>/mods`.
    pub fn staging(&self, game: &str) -> PathBuf {
        crate::storage::custom_staging(&self.root, game).unwrap_or_else(|| self.default_staging(game))
    }
    /// `{USERDATA}\{GAME}\mods`, upstream's default staging folder.
    pub fn default_staging(&self, game: &str) -> PathBuf {
        self.game_root(game).join("mods")
    }
    pub fn game_state(&self, game: &str) -> PathBuf {
        self.game_root(game).join("state.json")
    }
    pub fn deployment_manifest(&self, game: &str) -> PathBuf {
        self.game_root(game).join("deployment.json")
    }
    /// Per-profile copies of the game's load order files.
    pub fn profile_dir(&self, game: &str, profile: &str) -> PathBuf {
        self.game_root(game).join("profiles").join(profile)
    }
    pub fn downloads(&self, game: &str) -> PathBuf {
        self.downloads_base().join(game)
    }
    /// The download folder (one subfolder per game): the one set in
    /// Settings → Downloads, else `<data>/downloads`.
    pub fn downloads_base(&self) -> PathBuf {
        crate::storage::custom_downloads(&self.root).unwrap_or_else(|| self.root.join("downloads"))
    }
    pub fn downloads_index(&self, game: &str) -> PathBuf {
        self.downloads(game).join("downloads.json")
    }
    pub fn log_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    /// Downloaded Vortex RS installers (the updater).
    pub fn updates(&self) -> PathBuf {
        self.root.join("updates")
    }
    /// Support bundles ("Create support bundle").
    pub fn support(&self) -> PathBuf {
        self.root.join("support")
    }

    /// Keep what holds secrets from the other users of the computer: the API
    /// key, the settings (a tool's environment variables may hold tokens) with
    /// their backups, and copies of Vortex's database (its login). They are
    /// made that way; older versions left them open to everyone.
    pub fn protect_secrets(&self) {
        // How their names start: `settings.json.corrupt` and temp files too.
        const NAMES: [&str; 6] = ["credentials.json", "settings.json", "startup.json", "hourly.json", "manual.json", "vortex-state-"];
        let backups = crate::backups::backup_dir(self);
        for dir in [&self.root, &backups, &backups.join("before_restore"), &self.root.join("tmp")] {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if NAMES.iter().any(|f| e.file_name().to_string_lossy().starts_with(f)) {
                    make_private(&e.path());
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub active_game: Option<String>,
    /// Game folders set by hand (overrides store discovery), by game id.
    pub game_paths: BTreeMap<String, PathBuf>,
    /// Parallel downloads (upstream default is 1).
    pub max_parallel_downloads: usize,
    /// Parallel installs (upstream: 5).
    pub max_parallel_installs: usize,
    /// Also look for archives in upstream Vortex's download folder before downloading.
    pub reuse_vortex_downloads: bool,
    /// Upstream Vortex download folder (default `%APPDATA%\Vortex\downloads`).
    pub vortex_downloads_path: Option<PathBuf>,
    pub sidebar_collapsed: bool,
    /// Bethesda games: sort plugins with LOOT after every deploy (upstream
    /// `settings.plugins.autoSort`, on by default). A collection install
    /// sorts once at its end either way.
    pub plugins_auto_sort: bool,
    /// Bethesda games: plugins added to the game outside Vortex RS are enabled
    /// (upstream `settings.plugins.autoEnable`, off by default).
    pub plugins_auto_enable: bool,
    /// Each game's tools as found or set up by the user (upstream
    /// `settings.gameMode.discovered[game].tools`).
    pub tools: BTreeMap<String, crate::tools::GameTools>,
    /// The tool Play starts, by game (upstream `settings.interface.primaryTool`):
    /// no entry lets a supported tool become it when found (SKSE), `null` is
    /// the game itself by the user's choice.
    pub primary_tool: BTreeMap<String, Option<String>>,
    /// Tools pinned to the menu, in order (upstream `settings.interface.tools.pinned`).
    pub pinned_tools: BTreeMap<String, Vec<String>>,
    /// Which releases the updater offers (upstream `settings.update.channel`).
    pub update_channel: crate::updater::UpdateChannel,
    /// The version that ran last, for "Vortex RS was updated to …".
    pub last_version: Option<String>,
    /// Mod staging folder by game, as typed: may hold `{GAME}` and
    /// `{USERDATA}` (upstream `settings.mods.installPath`). No entry is
    /// `{USERDATA}\{GAME}\mods`.
    pub staging_folders: BTreeMap<String, String>,
    /// The download folder, as typed (upstream `settings.downloads.path`).
    /// `None` is `{USERDATA}\downloads`.
    pub download_folder: Option<String>,
    /// Deployment method id by game (upstream `settings.mods.activator`):
    /// `hardlink_activator`, `symlink_activator` or `move_activator`. No
    /// entry: the first one that works is picked on the first deploy.
    pub deploy_methods: BTreeMap<String, String>,
    /// "Automatically use suggested path for staging folder" (upstream
    /// `installPathMode: "suggested"`): a game managed for the first time
    /// gets its staging folder on the game's drive.
    pub suggest_staging_path: bool,
    /// "Enable Mods when installed (in current profile)" (upstream
    /// `settings.automation.enable`, on by default).
    pub auto_enable: bool,
    /// "Deploy Mods when Enabled" (upstream `settings.automation.deploy`):
    /// here it covers installs; the mod list keeps its Apply button.
    pub auto_deploy: bool,
    /// Notices the user chose not to see again (upstream
    /// `settings.notifications.suppress`).
    pub suppressed: BTreeSet<String>,
    /// Settings installers keep between installs, by upstream's key (e.g.
    /// Cyberpunk's `v2077_feature_redmod_fallback_install_anyways`: "Don't prompt
    /// when reaching the fallback installer").
    pub installer_flags: BTreeMap<String, bool>,
    /// Theme, language, dashboard, start-up and game search settings
    /// (upstream `settings.interface`, `settings.automation`, `settings.gameMode.searchPaths`).
    pub interface: crate::interface::InterfaceSettings,
    /// The Mods table's columns, sorting, grouping and filter (upstream
    /// `settings.tables.mods`).
    pub mods_table: crate::mod_meta::TableSettings,
    /// "Hide Top-Level Category" (upstream `settings.interface.hideTopLevelCategory`).
    pub hide_top_level_category: bool,
    /// The Health Check's settings and hidden entries.
    pub health_check: crate::health_check::HealthSettings,
    /// The game version seen last, by game (upstream `persistent.gameMode.versions`).
    pub game_versions: BTreeMap<String, String>,
    /// FNIS integration (upstream `settings.fnis`).
    pub fnis: crate::fnis::FnisSettings,
}

impl Default for Settings {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        Self {
            active_game: None,
            game_paths: BTreeMap::new(),
            max_parallel_downloads: 6,
            max_parallel_installs: cpus.clamp(2, 8),
            reuse_vortex_downloads: true,
            vortex_downloads_path: None,
            sidebar_collapsed: false,
            plugins_auto_sort: true,
            plugins_auto_enable: false,
            tools: BTreeMap::new(),
            primary_tool: BTreeMap::new(),
            pinned_tools: BTreeMap::new(),
            update_channel: Default::default(),
            last_version: None,
            staging_folders: BTreeMap::new(),
            download_folder: None,
            deploy_methods: BTreeMap::new(),
            suggest_staging_path: false,
            auto_enable: true,
            auto_deploy: true,
            suppressed: BTreeSet::new(),
            installer_flags: BTreeMap::new(),
            interface: Default::default(),
            mods_table: Default::default(),
            hide_top_level_category: false,
            health_check: Default::default(),
            game_versions: BTreeMap::new(),
            fnis: Default::default(),
        }
    }
}

impl Settings {
    pub fn load(paths: &AppPaths) -> Self {
        Self::try_load(paths).unwrap_or_default()
    }

    /// The settings, or why they could not be read. On an error a copy of the
    /// file is kept as `settings.json.corrupt` (defaults may be saved over it).
    pub fn try_load(paths: &AppPaths) -> Result<Self> {
        match read_json(&paths.settings()) {
            Ok(s) => Ok(s.unwrap_or_default()),
            Err(e) => {
                tracing::error!(error = %format!("{e:#}"), "settings unreadable; using defaults (copy kept as settings.json.corrupt)");
                let p = paths.settings();
                let _ = std::fs::copy(&p, p.with_extension("json.corrupt"));
                Err(e)
            }
        }
    }
    pub fn save(&self, paths: &AppPaths) -> Result<()> {
        write_json_private(&paths.settings(), self)
    }
    pub fn vortex_downloads_root(&self) -> Option<PathBuf> {
        self.vortex_downloads_path
            .clone()
            .or_else(|| dirs::config_dir().map(|d| d.join("Vortex").join("downloads")))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Credentials {
    pub nexus_api_key: Option<String>,
}

impl Credentials {
    pub fn load(paths: &AppPaths) -> Self {
        read_json(&paths.credentials()).ok().flatten().unwrap_or_default()
    }
    pub fn save(&self, paths: &AppPaths) -> Result<()> {
        write_json_private(&paths.credentials(), self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct NexusRef {
    pub domain: String,
    pub mod_id: u64,
    pub file_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleKind {
    Before,
    After,
    Requires,
    Conflicts,
    Recommends,
    Provides,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModRule {
    pub kind: RuleKind,
    /// Id of the other mod.
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModEntry {
    /// Staging folder name, unique per game.
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub mod_type: String,
    pub enabled: bool,
    pub installed_at: DateTime<Utc>,
    #[serde(default)]
    pub archive_name: Option<String>,
    #[serde(default)]
    pub archive_md5: Option<String>,
    #[serde(default)]
    pub archive_size: Option<u64>,
    #[serde(default)]
    pub nexus: Option<NexusRef>,
    /// Slug of the collection that installed this mod.
    #[serde(default)]
    pub collection: Option<String>,
    /// Reference tag from the collection rule (identifies the member).
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub installer: String,
    #[serde(default)]
    pub installer_choices: Option<FomodChoices>,
    #[serde(default)]
    pub patches: Option<BTreeMap<String, String>>,
    /// Hash of the collection file list used for a replicate install.
    #[serde(default)]
    pub file_list_hash: Option<String>,
    /// Files (relative to the mod's staging folder) this mod doesn't deploy,
    /// leaving them to the other mods that have them (upstream `fileOverrides`).
    #[serde(default)]
    pub file_overrides: Vec<String>,
    #[serde(default)]
    pub rules: Vec<ModRule>,
    #[serde(default)]
    pub attributes: Map<String, Value>,
}

/// A mod of a collection that could not be installed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailedMember {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub optional: bool,
    /// It has to be downloaded by hand; nothing went wrong.
    #[serde(default)]
    pub manual: bool,
    pub reason: String,
}

impl FailedMember {
    /// `None` when the mod isn't a failed one.
    pub(crate) fn of(m: &crate::engine::MemberView) -> Option<Self> {
        use crate::engine::MemberStatus;
        matches!(m.status, MemberStatus::Failed | MemberStatus::Manual).then(|| Self::with_reason(m))
    }

    /// `None` when this copy of the game can use the mod.
    pub(crate) fn unusable(m: &crate::engine::MemberView) -> Option<Self> {
        (m.status == crate::engine::MemberStatus::Unusable).then(|| Self::with_reason(m))
    }

    fn with_reason(m: &crate::engine::MemberView) -> Self {
        Self {
            name: m.name.clone(),
            version: m.version.clone(),
            optional: m.optional,
            manual: m.status == crate::engine::MemberStatus::Manual,
            reason: m.message.clone().unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionEntry {
    pub slug: String,
    pub name: String,
    pub revision: u32,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub tile_image: Option<String>,
    /// Staging folder holding the extracted collection archive (never deployed).
    pub folder: String,
    pub installed_at: DateTime<Utc>,
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    pub required: usize,
    pub optional: usize,
    #[serde(default)]
    pub failed: Vec<String>,
    /// The mods that could not be installed, optional ones too, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<FailedMember>,
    /// The mods this copy of the game can't use, and why. The collection is
    /// complete without them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unusable: Vec<FailedMember>,
    /// Its optional mods were to be installed too: going on with a stopped
    /// install, or retrying the failed mods, includes them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub with_optional: bool,
    /// Raw `loadOrder` from collection.json, applied after deploy.
    #[serde(default)]
    pub load_order: Option<Value>,
    /// Bethesda games: the collection's plugin states and LOOT rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_setup: Option<crate::collections::types::PluginSetup>,
    /// "Skip plugin rules" in the install dialog: the plugin states still
    /// apply, the curator's LOOT rules don't.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_plugin_rules: bool,
}

/// A named set of enabled mods (upstream `IProfile`). Mods themselves are
/// shared by every profile of a game; only which ones are enabled differs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub last_activated: Option<DateTime<Utc>>,
    /// Ids of the mods enabled in this profile. Only current while the
    /// profile is inactive: for the active profile `ModEntry::enabled` is the
    /// truth, and it is copied back here when another profile is activated.
    #[serde(default)]
    pub enabled: BTreeSet<String>,
    /// Slug of the collection this profile was made for; its load order applies.
    #[serde(default)]
    pub collection: Option<String>,
    /// Slugs of collections installed into this profile whose plugin setup
    /// (Bethesda games) is applied by the profile's next deploy, once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_plugin_setup: Vec<String>,
    /// "Game Settings": the profile has its own INI files (upstream feature
    /// `local_game_settings`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_game_settings: bool,
    /// "Save Games": the profile has its own save games (`local_saves`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_saves: bool,
    /// "LOOT Rules": the profile has its own plugin rules and groups
    /// (`local_loot_rules`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub local_loot_rules: bool,
}

impl ModEntry {
    /// What doesn't work of it, when this copy of the game can only use a
    /// part (`games::ModFit::Partly`).
    pub fn partly_usable(&self) -> Option<&str> {
        self.attributes.get(crate::install::PARTLY_USABLE)?.as_str()
    }
}

#[cfg(test)]
impl ModEntry {
    /// An enabled mod of the default type, staged in folder `id`.
    pub fn new_for_test(id: &str) -> Self {
        Self {
            id: id.into(),
            name: id.into(),
            version: None,
            mod_type: String::new(),
            enabled: true,
            installed_at: Utc::now(),
            archive_name: None,
            archive_md5: None,
            archive_size: None,
            nexus: None,
            collection: None,
            tag: None,
            author: None,
            category: None,
            installer: String::new(),
            installer_choices: None,
            patches: None,
            file_list_hash: None,
            file_overrides: vec![],
            rules: vec![],
            attributes: Default::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GameState {
    pub mods: BTreeMap<String, ModEntry>,
    pub collections: BTreeMap<String, CollectionEntry>,
    pub profiles: BTreeMap<String, Profile>,
    /// Id of the active profile.
    pub active_profile: String,
}

/// Id of the profile every game starts with (state from before profiles moves into it).
pub const DEFAULT_PROFILE_ID: &str = "default";

impl GameState {
    /// The game's state, empty when it can't be read. The engine uses
    /// [`GameState::try_load`], so that a broken file blocks deployment
    /// instead of looking like "no mods".
    pub fn load(paths: &AppPaths, game: &str) -> Self {
        Self::try_load(paths, game).unwrap_or_else(|_| {
            let mut s = Self::default();
            s.ensure_profiles();
            s
        })
    }

    /// The game's state, or why it could not be read. A missing file is an
    /// empty state. On an error a copy is kept as `state.json.corrupt`.
    pub fn try_load(paths: &AppPaths, game: &str) -> Result<Self> {
        let mut state: Self = match read_json(&paths.game_state(game)) {
            Ok(Some(s)) => s,
            Ok(None) => Self::default(),
            Err(e) => {
                tracing::error!(error = %format!("{e:#}"), game, "game state unreadable (copy kept as state.json.corrupt)");
                let p = paths.game_state(game);
                let _ = std::fs::copy(&p, p.with_extension("json.corrupt"));
                return Err(e);
            }
        };
        state.ensure_profiles();
        Ok(state)
    }
    pub fn save(&self, paths: &AppPaths, game: &str) -> Result<()> {
        write_json_atomic(&paths.game_state(game), self)
    }

    /// There is always an active profile: a "Default" one holding whatever
    /// is enabled now is made the first time (also for state from before profiles).
    pub fn ensure_profiles(&mut self) {
        if self.profiles.is_empty() {
            let enabled = self.mods.values().filter(|m| m.enabled).map(|m| m.id.clone()).collect();
            self.profiles.insert(
                DEFAULT_PROFILE_ID.to_string(),
                Profile {
                    id: DEFAULT_PROFILE_ID.to_string(),
                    name: "Default".to_string(),
                    created_at: Utc::now(),
                    last_activated: Some(Utc::now()),
                    enabled,
                    collection: None,
                    pending_plugin_setup: Vec::new(),
                    local_game_settings: false,
                    local_saves: false,
                    local_loot_rules: false,
                },
            );
        }
        if !self.profiles.contains_key(&self.active_profile) {
            // Most recently used, as there is no way to know what was enabled.
            let id = self.profiles.values().max_by_key(|p| p.last_activated).map(|p| p.id.clone()).unwrap_or_default();
            self.active_profile = id;
            let enabled = self.profiles[&self.active_profile].enabled.clone();
            for m in self.mods.values_mut() {
                m.enabled = enabled.contains(&m.id);
            }
        }
    }

    pub fn active_profile(&self) -> Option<&Profile> {
        self.profiles.get(&self.active_profile)
    }

    /// Mods enabled in a profile, whether or not it is the active one.
    pub fn enabled_in(&self, profile_id: &str) -> BTreeSet<String> {
        if profile_id == self.active_profile {
            return self.mods.values().filter(|m| m.enabled).map(|m| m.id.clone()).collect();
        }
        self.profiles
            .get(profile_id)
            .map(|p| p.enabled.iter().filter(|id| self.mods.contains_key(*id)).cloned().collect())
            .unwrap_or_default()
    }

    /// Enable or disable an installed mod in a profile, active or not.
    pub fn set_enabled_in(&mut self, profile_id: &str, mod_id: &str, enabled: bool) {
        if profile_id == self.active_profile {
            if let Some(m) = self.mods.get_mut(mod_id) {
                m.enabled = enabled;
            }
        } else if let Some(p) = self.profiles.get_mut(profile_id) {
            if enabled {
                p.enabled.insert(mod_id.to_string());
            } else {
                p.enabled.remove(mod_id);
            }
        }
    }

    /// Profiles sorted for display: the active one first, then by name.
    pub fn profiles_sorted(&self) -> Vec<&Profile> {
        let mut v: Vec<&Profile> = self.profiles.values().collect();
        v.sort_by(|a, b| {
            (b.id == self.active_profile)
                .cmp(&(a.id == self.active_profile))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        v
    }

    /// Make `id` the active profile: remember what the current one has
    /// enabled, then enable exactly the new one's mods. `Ok(false)` when it
    /// already was active.
    pub fn switch_profile(&mut self, id: &str) -> Result<bool> {
        if id == self.active_profile {
            return Ok(false);
        }
        let Some(target) = self.profiles.get(id) else { anyhow::bail!("There is no profile with id {id}") };
        let enabled = target.enabled.clone();
        let current = self.enabled_in(&self.active_profile.clone());
        if let Some(p) = self.profiles.get_mut(&self.active_profile) {
            p.enabled = current;
        }
        for m in self.mods.values_mut() {
            m.enabled = enabled.contains(&m.id);
        }
        self.active_profile = id.to_string();
        if let Some(p) = self.profiles.get_mut(id) {
            p.last_activated = Some(Utc::now());
            // Stale ids (removed mods) are dropped; `enabled_in` is the truth from now on.
            p.enabled.clear();
        }
        Ok(true)
    }

    /// `wanted`, or `wanted (2)`, `wanted (3)`… if a profile already has the name.
    pub fn unique_profile_name(&self, wanted: &str, except: Option<&str>) -> String {
        let base = wanted.trim();
        let base = if base.is_empty() { "Profile" } else { base };
        let taken =
            |n: &str| self.profiles.values().any(|p| Some(p.id.as_str()) != except && p.name.eq_ignore_ascii_case(n));
        let mut name = base.to_string();
        let mut i = 1;
        while taken(&name) {
            i += 1;
            name = format!("{base} ({i})");
        }
        name
    }

    /// Add a profile (not activated). It starts with the mods enabled in
    /// `copy_from`, or none. Returns its id.
    pub fn create_profile(&mut self, name: &str, copy_from: Option<&str>, collection: Option<String>) -> String {
        let mut id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        while self.profiles.contains_key(&id) {
            id = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
        }
        let enabled = copy_from.map(|from| self.enabled_in(from)).unwrap_or_default();
        let name = self.unique_profile_name(name, None);
        self.profiles.insert(
            id.clone(),
            Profile {
                id: id.clone(),
                name,
                created_at: Utc::now(),
                last_activated: None,
                enabled,
                collection,
                pending_plugin_setup: Vec::new(),
                local_game_settings: false,
                local_saves: false,
                local_loot_rules: false,
            },
        );
        id
    }

    pub fn rename_profile(&mut self, id: &str, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            anyhow::bail!("A profile needs a name");
        }
        if self.unique_profile_name(name, Some(id)) != name {
            anyhow::bail!("There already is a profile called \"{name}\"");
        }
        let Some(p) = self.profiles.get_mut(id) else { anyhow::bail!("There is no profile with id {id}") };
        p.name = name.to_string();
        Ok(())
    }

    pub fn remove_profile(&mut self, id: &str) -> Result<Profile> {
        if id == self.active_profile {
            anyhow::bail!("Switch to another profile before deleting this one");
        }
        self.profiles.remove(id).ok_or_else(|| anyhow::anyhow!("There is no profile with id {id}"))
    }

    /// A mod was removed: no profile enables it any more.
    pub fn forget_mod(&mut self, mod_id: &str) {
        for p in self.profiles.values_mut() {
            p.enabled.remove(mod_id);
        }
    }

    /// The collection load order to apply: the one of the collection the
    /// active profile was made for, else of the most recently installed
    /// collection that has mods enabled in it.
    pub fn collection_load_order(&self) -> Option<Value> {
        if let Some(c) = self.active_profile().and_then(|p| p.collection.as_ref()).and_then(|slug| self.collections.get(slug)) {
            return c.load_order.clone();
        }
        self.collections
            .values()
            .filter(|c| self.mods.values().any(|m| m.enabled && m.collection.as_deref() == Some(c.slug.as_str())))
            .max_by_key(|c| c.installed_at)
            .and_then(|c| c.load_order.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadOrigin {
    /// Downloaded by this app.
    Own,
    /// Found in upstream Vortex's download folder (never modified).
    Vortex,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadEntry {
    pub id: String,
    pub file_name: String,
    pub path: PathBuf,
    pub size: u64,
    #[serde(default)]
    pub md5: Option<String>,
    #[serde(default)]
    pub nexus: Option<NexusRef>,
    pub origin: DownloadOrigin,
    pub finished_at: DateTime<Utc>,
    /// Display name (Nexus file name) when known.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadIndex {
    pub files: BTreeMap<String, DownloadEntry>,
    /// Downloads not finished yet: running, waiting, paused or failed.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub queue: BTreeMap<String, QueuedDownload>,
    /// Where finished downloads came from, by id, for "Redownload" (Nexus
    /// files also carry it in `DownloadEntry::nexus`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sources: BTreeMap<String, DownloadSource>,
    /// Finished downloads found damaged when installing, with the reason
    /// (upstream marks them `failed`).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub broken: BTreeMap<String, String>,
}

impl DownloadSource {
    pub fn nexus(&self) -> Option<NexusRef> {
        match self {
            DownloadSource::Nexus { domain, mod_id, file_id } => {
                Some(NexusRef { domain: domain.clone(), mod_id: *mod_id, file_id: *file_id })
            }
            DownloadSource::Direct { .. } => None,
        }
    }
}

/// Where a download comes from, so its links can be asked for again when it
/// resumes or is downloaded again (upstream keeps the nxm or direct url in
/// `IDownload.urls`; Nexus links expire, so they are never stored).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum DownloadSource {
    Nexus { domain: String, mod_id: u64, file_id: u64 },
    Direct { urls: Vec<String> },
}

/// Upstream's download states, without `finished` (those are in `files`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueState {
    /// Waiting for a download slot or its links (`init`).
    Pending,
    /// `started`.
    Downloading,
    Paused,
    Failed,
}

/// What happens to a download once it finished.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum AfterDownload {
    /// Nothing (collections install their downloads themselves).
    #[default]
    Keep,
    /// Install it as a mod ("install after download").
    Install,
    /// Install it as the newer version of this mod.
    Update { mod_id: String },
}

/// A download that is not finished (upstream `IDownload` in the states
/// `init`, `started`, `paused` and `failed`). Its bytes are in `part` and
/// `checkpoint` says which, so it continues where it stopped.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueuedDownload {
    pub id: String,
    /// Display name.
    pub name: String,
    pub source: DownloadSource,
    pub state: QueueState,
    pub started_at: DateTime<Utc>,
    /// The partial file, in the download folder.
    pub part: PathBuf,
    #[serde(default)]
    pub checkpoint: Option<crate::download::Checkpoint>,
    #[serde(default)]
    pub received: u64,
    #[serde(default)]
    pub size: Option<u64>,
    /// Why it failed (upstream `failCause`).
    #[serde(default)]
    pub fail_cause: Option<String>,
    /// File name to use when the server gives none.
    #[serde(default)]
    pub file_name_hint: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    /// The collection this download is for.
    #[serde(default)]
    pub collection: Option<String>,
    #[serde(default)]
    pub then: AfterDownload,
    /// What it is waiting for, while it waits (not saved).
    #[serde(skip)]
    pub note: Option<String>,
}

impl DownloadIndex {
    pub fn load(paths: &AppPaths, game: &str) -> Self {
        read_json(&paths.downloads_index(game)).ok().flatten().unwrap_or_default()
    }
    pub fn save(&self, paths: &AppPaths, game: &str) -> Result<()> {
        write_json_atomic(&paths.downloads_index(game), self)
    }
    pub fn by_md5(&self, md5: &str) -> Option<&DownloadEntry> {
        self.files.values().find(|d| d.md5.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(md5)) && d.path.is_file())
    }
    pub fn by_nexus(&self, mod_id: u64, file_id: u64) -> Option<&DownloadEntry> {
        self.files
            .values()
            .find(|d| d.nexus.as_ref().is_some_and(|n| n.mod_id == mod_id && n.file_id == file_id) && d.path.is_file())
    }

    /// The archive a mod was installed from (upstream `mod.archiveId`): same
    /// MD5, else same file name, else the same Nexus file.
    pub fn archive_of(&self, m: &ModEntry) -> Option<&DownloadEntry> {
        let here = |d: &&DownloadEntry| d.path.is_file();
        m.archive_md5
            .as_deref()
            .and_then(|md5| self.by_md5(md5))
            .or_else(|| {
                let name = m.archive_name.as_deref()?;
                self.files.values().filter(here).find(|d| d.file_name.eq_ignore_ascii_case(name))
            })
            .or_else(|| m.nexus.as_ref().and_then(|n| self.by_nexus(n.mod_id, n.file_id)))
    }
}

impl DownloadEntry {
    /// Whether `m` was installed from this archive (upstream `IDownload.installed`).
    pub fn installed_as(&self, m: &ModEntry) -> bool {
        if m.mod_type == "collection" {
            return false;
        }
        match (&self.md5, &m.archive_md5) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => m.archive_name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&self.file_name)),
        }
    }
}

/// Make a unique, filesystem-safe staging folder name.
pub fn unique_folder(existing: &BTreeMap<String, ModEntry>, staging: &Path, wanted: &str) -> String {
    let base = crate::fsops::sanitize_file_name(&crate::fsops::shorten_name(wanted, 2 * crate::fsops::MAX_FOLDER_NAME));
    let mut name = base.clone();
    let mut n = 1;
    while existing.contains_key(&name) || staging.join(&name).exists() {
        n += 1;
        name = format!("{base} ({n})");
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mod_entry(id: &str, enabled: bool, collection: Option<&str>) -> ModEntry {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "enabled": enabled, "installed_at": Utc::now(), "collection": collection
        }))
        .unwrap()
    }

    fn collection(slug: &str, installed_at: DateTime<Utc>, order: &str) -> CollectionEntry {
        serde_json::from_value(serde_json::json!({
            "slug": slug, "name": slug, "revision": 1, "folder": slug, "installed_at": installed_at,
            "required": 1, "optional": 0, "load_order": [ { "id": order } ]
        }))
        .unwrap()
    }

    /// State saved before profiles existed.
    fn legacy() -> GameState {
        let json = serde_json::json!({ "mods": {
            "a": mod_entry("a", true, None), "b": mod_entry("b", false, None), "c": mod_entry("c", true, None)
        } });
        let mut s: GameState = serde_json::from_value(json).unwrap();
        s.ensure_profiles();
        s
    }

    fn enabled(s: &GameState) -> Vec<&str> {
        s.mods.values().filter(|m| m.enabled).map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn state_from_before_profiles_becomes_the_default_profile() {
        let s = legacy();
        assert_eq!(s.active_profile, DEFAULT_PROFILE_ID);
        assert_eq!(s.profiles[DEFAULT_PROFILE_ID].name, "Default");
        assert_eq!(enabled(&s), ["a", "c"], "nothing changes for the user");
        assert_eq!(s.enabled_in(DEFAULT_PROFILE_ID), BTreeSet::from(["a".to_string(), "c".to_string()]));
    }

    #[test]
    fn switching_swaps_enabled_mods_both_ways() {
        let mut s = legacy();
        let empty = s.create_profile("Empty", None, None);
        let copy = s.create_profile("Copy", Some(DEFAULT_PROFILE_ID), None);
        assert_eq!(s.enabled_in(&copy).len(), 2);

        assert!(s.switch_profile(&empty).unwrap());
        assert_eq!(enabled(&s), Vec::<&str>::new());
        s.mods.get_mut("b").unwrap().enabled = true; // enable a mod in "Empty"
        assert!(!s.switch_profile(&empty).unwrap(), "already active");

        s.switch_profile(DEFAULT_PROFILE_ID).unwrap();
        assert_eq!(enabled(&s), ["a", "c"]);
        assert_eq!(s.enabled_in(&empty), BTreeSet::from(["b".to_string()]));

        s.switch_profile(&empty).unwrap();
        assert_eq!(enabled(&s), ["b"]);
        assert!(s.switch_profile("nope").is_err());
    }

    #[test]
    fn names_ids_and_removal() {
        let mut s = legacy();
        let a = s.create_profile("Night City", None, None);
        let b = s.create_profile("night city", None, None);
        assert_eq!(s.profiles[&b].name, "night city (2)");
        assert!(s.rename_profile(&b, "NIGHT CITY").is_err(), "names are unique, case ignored");
        assert!(s.rename_profile(&b, "  ").is_err());
        s.rename_profile(&b, "Afterlife").unwrap();
        assert_eq!(s.profiles_sorted()[0].id, DEFAULT_PROFILE_ID, "active first");

        assert!(s.remove_profile(DEFAULT_PROFILE_ID).is_err(), "not the active one");
        s.switch_profile(&a).unwrap();
        s.remove_profile(DEFAULT_PROFILE_ID).unwrap();
        assert_eq!(s.profiles.len(), 2);
    }

    #[test]
    fn removed_mods_leave_every_profile() {
        let mut s = legacy();
        let other = s.create_profile("Other", Some(DEFAULT_PROFILE_ID), None);
        s.mods.remove("a");
        s.forget_mod("a");
        assert!(!s.profiles[&other].enabled.contains("a"));
        assert_eq!(s.enabled_in(&other), BTreeSet::from(["c".to_string()]));
    }

    #[test]
    fn load_order_follows_the_active_profile() {
        let mut s = legacy();
        let old = Utc::now() - chrono::Duration::days(1);
        s.collections.insert("x".into(), collection("x", old, "x.archive"));
        s.collections.insert("y".into(), collection("y", Utc::now(), "y.archive"));
        s.mods.insert("mx".into(), mod_entry("mx", true, Some("x")));
        s.mods.insert("my".into(), mod_entry("my", false, Some("y")));
        let order = |s: &GameState| s.collection_load_order().map(|v| v[0]["id"].as_str().unwrap().to_string());

        // Default has only x's mod enabled: x's order, though y is newer.
        assert_eq!(order(&s).as_deref(), Some("x.archive"));
        // A profile made for y uses y's order whatever is enabled.
        let py = s.create_profile("Y", None, Some("y".into()));
        s.switch_profile(&py).unwrap();
        assert_eq!(order(&s).as_deref(), Some("y.archive"));
        // A profile without a collection and nothing enabled has none.
        let none = s.create_profile("None", None, None);
        s.switch_profile(&none).unwrap();
        assert_eq!(order(&s), None);
    }

    #[cfg(unix)]
    #[test]
    fn saved_secrets_are_the_users_only() {
        use crate::fsops::{mode_of, set_mode};
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths { root: dir.path().to_path_buf() };
        let creds = Credentials { nexus_api_key: Some("key".into()) };
        creds.save(&paths).unwrap();
        assert_eq!(mode_of(&paths.credentials()), 0o600, "a new file");
        set_mode(&paths.credentials(), 0o644);
        creds.save(&paths).unwrap();
        assert_eq!(mode_of(&paths.credentials()), 0o600, "over a file others could read");
        assert_eq!(Credentials::load(&paths).nexus_api_key.as_deref(), Some("key"));
        // A tool's environment variables may hold tokens.
        Settings::default().save(&paths).unwrap();
        assert_eq!(mode_of(&paths.settings()), 0o600);
    }

    /// What older versions left open to others is closed when the app or the
    /// CLI opens the data folder; the rest stays as it is.
    #[cfg(unix)]
    #[test]
    fn opening_the_data_folder_closes_its_secrets() {
        use crate::fsops::{mode_of, set_mode};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("data");
        let write = |name: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "{}").unwrap();
            set_mode(&path, 0o644);
            path
        };
        let secret = [
            "credentials.json",
            "credentials.json.0-1.tmp",
            "settings.json.corrupt",
            "state_backups_full/hourly.json",
            "state_backups_full/before_restore/settings.json",
        ]
        .map(write);
        let other = ["g/state.json", "g/mods/m/credentials.json", "downloads/g/downloads.json", "state_backups_full/before_restore/g.state.json"].map(write);
        let paths = AppPaths { root: root.clone() };
        Settings { reuse_vortex_downloads: false, ..Default::default() }.save(&paths).unwrap();
        set_mode(&paths.settings(), 0o644);
        let import = root.join("tmp/vortex-state-1");
        std::fs::create_dir_all(&import).unwrap();
        set_mode(&import, 0o755);

        let _engine = crate::engine::Engine::with_paths(paths.clone()).unwrap();
        for p in secret.iter().chain([&paths.settings()]) {
            assert_eq!(mode_of(p), 0o600, "{}", p.display());
        }
        assert_eq!(mode_of(&import), 0o700, "a copy of Vortex's database a cut-off import left");
        for p in &other {
            assert_eq!(mode_of(p), 0o644, "{}", p.display());
        }
    }

    /// (A link to itself: nobody can change its permissions.)
    #[cfg(unix)]
    #[test]
    fn secrets_that_cant_be_closed_dont_stop_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths { root: dir.path().to_path_buf() };
        Settings { reuse_vortex_downloads: false, ..Default::default() }.save(&paths).unwrap();
        std::os::unix::fs::symlink(paths.credentials(), paths.credentials()).unwrap();
        crate::engine::Engine::with_paths(paths).unwrap();
    }
}
