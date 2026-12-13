//! Persistent state: settings, per-game mods/collections, downloads.
//!
//! Upstream keeps everything in one Redux store persisted to LevelDB, and the
//! renderer re-derives views from it on every change — a large part of why it
//! stalls with thousands of mods. Here state is plain structs saved as JSON
//! files (atomically, off the UI thread), one file per concern.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::fsops::{read_json, write_json_atomic};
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
        let root = std::env::var_os("VORTEX_RS_DATA")
            .map(PathBuf::from)
            .or_else(|| dirs::data_dir().map(|d| d.join("vortex-rs")))
            .unwrap_or_else(|| PathBuf::from("vortex-rs-data"));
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
    pub fn staging(&self, game: &str) -> PathBuf {
        self.game_root(game).join("mods")
    }
    pub fn game_state(&self, game: &str) -> PathBuf {
        self.game_root(game).join("state.json")
    }
    pub fn deployment_manifest(&self, game: &str) -> PathBuf {
        self.game_root(game).join("deployment.json")
    }
    pub fn downloads(&self, game: &str) -> PathBuf {
        self.root.join("downloads").join(game)
    }
    pub fn downloads_index(&self, game: &str) -> PathBuf {
        self.downloads(game).join("downloads.json")
    }
    pub fn log_dir(&self) -> PathBuf {
        self.root.join("logs")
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
        }
    }
}

impl Settings {
    pub fn load(paths: &AppPaths) -> Self {
        match read_json(&paths.settings()) {
            Ok(s) => s.unwrap_or_default(),
            Err(e) => {
                // Defaults get saved over it later: keep the user's file.
                tracing::error!(error = %e, "settings unreadable; using defaults (copy kept as settings.json.corrupt)");
                let p = paths.settings();
                let _ = std::fs::copy(&p, p.with_extension("json.corrupt"));
                Self::default()
            }
        }
    }
    pub fn save(&self, paths: &AppPaths) -> Result<()> {
        write_json_atomic(&paths.settings(), self)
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
        write_json_atomic(&paths.credentials(), self)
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
    /// Files (relative to the deployment target) this mod always wins.
    #[serde(default)]
    pub file_overrides: Vec<String>,
    #[serde(default)]
    pub rules: Vec<ModRule>,
    #[serde(default)]
    pub attributes: Map<String, Value>,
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
    /// Raw `loadOrder` from collection.json, applied after deploy.
    #[serde(default)]
    pub load_order: Option<Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct GameState {
    pub mods: BTreeMap<String, ModEntry>,
    pub collections: BTreeMap<String, CollectionEntry>,
}

impl GameState {
    pub fn load(paths: &AppPaths, game: &str) -> Self {
        match read_json(&paths.game_state(game)) {
            Ok(Some(s)) => s,
            Ok(None) => Self::default(),
            Err(e) => {
                tracing::error!(error = %e, "game state unreadable; starting empty (file kept)");
                let p = paths.game_state(game);
                let _ = std::fs::copy(&p, p.with_extension("json.corrupt"));
                Self::default()
            }
        }
    }
    pub fn save(&self, paths: &AppPaths, game: &str) -> Result<()> {
        write_json_atomic(&paths.game_state(game), self)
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
}

/// Make a unique, filesystem-safe staging folder name.
pub fn unique_folder(existing: &BTreeMap<String, ModEntry>, staging: &Path, wanted: &str) -> String {
    let base = crate::fsops::sanitize_file_name(wanted);
    let mut name = base.clone();
    let mut n = 1;
    while existing.contains_key(&name) || staging.join(&name).exists() {
        n += 1;
        name = format!("{base} ({n})");
    }
    name
}
