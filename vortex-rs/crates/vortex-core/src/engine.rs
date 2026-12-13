//! The engine: owns state and runs all work on a background tokio runtime.
//!
//! UIs (GPUI app, CLI) never block on it. They read [`Snapshot`] through
//! [`Engine::snapshot`] and watch [`Engine::revision`], which increments on
//! every state change. Download progress lives in atomics, so a UI can redraw
//! progress bars without taking any lock.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, Utc};
use parking_lot::{Mutex, RwLock, RwLockReadGuard};
use serde::{Deserialize, Serialize};

use crate::deploy;
use crate::download::{Downloader, Progress};
use crate::games::{self, GameSupport};
use crate::gamestore::{self, Store};
use crate::nexus::{NexusClient, UserInfo};
use crate::state::{AppPaths, Credentials, DownloadEntry, DownloadIndex, GameState, Settings};

#[derive(Debug, Clone)]
pub struct GameInfo {
    pub id: String,
    pub name: String,
    pub dir: Option<PathBuf>,
    pub store: Option<Store>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub id: u64,
    pub level: Level,
    pub text: String,
    pub at: Instant,
}

#[derive(Debug, Clone)]
pub struct ActiveDownload {
    pub id: String,
    pub name: String,
    pub progress: Arc<Progress>,
    pub started: Instant,
    /// Collection slug this download belongs to.
    pub collection: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemberStatus {
    Pending,
    Downloading,
    Downloaded,
    Installing,
    Installed,
    Failed,
    Skipped,
    /// Needs a manual download (browse/manual sources).
    Manual,
}

impl MemberStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Installed | Self::Failed | Self::Skipped | Self::Manual)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Downloading => "Downloading",
            Self::Downloaded => "Downloaded",
            Self::Installing => "Installing",
            Self::Installed => "Installed",
            Self::Failed => "Failed",
            Self::Skipped => "Skipped",
            Self::Manual => "Manual download",
        }
    }
}

#[derive(Debug, Clone)]
pub struct MemberView {
    pub name: String,
    pub version: String,
    pub phase: u32,
    pub optional: bool,
    pub source: &'static str,
    pub status: MemberStatus,
    pub message: Option<String>,
    pub size: Option<u64>,
    pub progress: Option<Arc<Progress>>,
    /// Installed mod id once known.
    pub mod_id: Option<String>,
    /// Archive reused instead of downloaded (where from).
    pub reused: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStage {
    Resolving,
    DownloadingCollection,
    Preparing,
    Installing,
    Deploying,
    Finalizing,
    Done,
    Failed,
    Cancelled,
}

impl InstallStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Resolving => "Looking up collection",
            Self::DownloadingCollection => "Downloading collection",
            Self::Preparing => "Checking what is already here",
            Self::Installing => "Installing mods",
            Self::Deploying => "Deploying",
            Self::Finalizing => "Applying rules and load order",
            Self::Done => "Installed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
    pub fn is_running(self) -> bool {
        !matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone)]
pub struct CollectionInstall {
    pub slug: String,
    pub name: String,
    pub revision: u32,
    pub author: String,
    pub stage: InstallStage,
    pub members: Vec<MemberView>,
    pub started: Instant,
    pub elapsed: Option<Duration>,
    pub error: Option<String>,
    pub current_phase: Option<u32>,
    pub cancel: Arc<AtomicBool>,
    pub instructions: Option<String>,
}

impl CollectionInstall {
    pub fn count(&self, status: MemberStatus) -> usize {
        self.members.iter().filter(|m| m.status == status).count()
    }
    pub fn done_count(&self) -> usize {
        self.members.iter().filter(|m| m.status.is_terminal()).count()
    }
}

#[derive(Debug, Clone)]
pub struct DeploySummary {
    pub at: DateTime<Utc>,
    pub report: deploy::DeployReport,
    pub took: Duration,
}

#[derive(Default)]
pub struct Snapshot {
    pub settings: Settings,
    pub game: Option<GameInfo>,
    pub game_state: GameState,
    pub downloads: DownloadIndex,
    pub active_downloads: Vec<ActiveDownload>,
    pub installs: Vec<CollectionInstall>,
    pub notifications: Vec<Notification>,
    pub user: Option<UserInfo>,
    pub has_api_key: bool,
    pub login_error: Option<String>,
    pub logging_in: bool,
    pub activity: Option<String>,
    pub last_deploy: Option<DeploySummary>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HashCache {
    /// path → (size, mtime secs, md5)
    entries: HashMap<PathBuf, (u64, i64, String)>,
}

pub struct Engine {
    rt: tokio::runtime::Runtime,
    pub paths: AppPaths,
    pub nexus: NexusClient,
    pub(crate) downloader: Downloader,
    snap: RwLock<Snapshot>,
    revision: AtomicU64,
    pub(crate) dl_sem: Arc<tokio::sync::Semaphore>,
    pub(crate) install_sem: Arc<tokio::sync::Semaphore>,
    pub(crate) deploy_lock: tokio::sync::Mutex<()>,
    dirty: AtomicBool,
    next_note: AtomicU64,
    hash_cache: Mutex<HashCache>,
    hash_cache_dirty: AtomicBool,
}

impl Engine {
    pub fn new() -> Result<Arc<Self>> {
        Self::with_paths(AppPaths::default_location())
    }

    pub fn with_paths(paths: AppPaths) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&paths.root).with_context(|| format!("creating {}", paths.root.display()))?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .max_blocking_threads(64)
            .thread_name("vortex-engine")
            .enable_all()
            .build()?;
        let settings = Settings::load(&paths);
        let creds = Credentials::load(&paths);
        let nexus = NexusClient::new()?;
        nexus.set_api_key(creds.nexus_api_key.clone());
        let hash_cache: HashCache =
            crate::fsops::read_json(&paths.root.join("hash-cache.json")).ok().flatten().unwrap_or_default();
        let engine = Arc::new(Engine {
            rt,
            dl_sem: Arc::new(tokio::sync::Semaphore::new(settings.max_parallel_downloads.max(1))),
            install_sem: Arc::new(tokio::sync::Semaphore::new(settings.max_parallel_installs.max(1))),
            paths,
            nexus,
            downloader: Downloader::new()?,
            snap: RwLock::new(Snapshot { settings, has_api_key: creds.nexus_api_key.is_some(), ..Default::default() }),
            revision: AtomicU64::new(1),
            deploy_lock: tokio::sync::Mutex::new(()),
            dirty: AtomicBool::new(false),
            next_note: AtomicU64::new(1),
            hash_cache: Mutex::new(hash_cache),
            hash_cache_dirty: AtomicBool::new(false),
        });
        engine.init();
        Ok(engine)
    }

    fn init(self: &Arc<Self>) {
        let game_id = self.snapshot().settings.active_game.clone().unwrap_or_else(|| "cyberpunk2077".to_string());
        self.select_game(&game_id);
        if self.nexus.has_api_key() {
            let this = self.clone();
            self.spawn(async move { this.validate_login().await });
        }
        // Background saver: coalesces state writes.
        let this = self.clone();
        self.rt.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                this.flush();
            }
        });
    }

    // ----- state access -------------------------------------------------

    pub fn snapshot(&self) -> RwLockReadGuard<'_, Snapshot> {
        self.snap.read()
    }

    /// Increments on every state change.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub(crate) fn mutate<R>(&self, f: impl FnOnce(&mut Snapshot) -> R) -> R {
        let r = f(&mut self.snap.write());
        self.revision.fetch_add(1, Ordering::Release);
        r
    }

    /// Mutate persisted game state and schedule a save.
    pub(crate) fn mutate_persisted<R>(&self, f: impl FnOnce(&mut Snapshot) -> R) -> R {
        let r = self.mutate(f);
        self.dirty.store(true, Ordering::Release);
        r
    }

    /// Write dirty state to disk now.
    pub fn flush(&self) {
        if self.dirty.swap(false, Ordering::AcqRel) {
            let (game, state, downloads) = {
                let s = self.snapshot();
                (s.game.as_ref().map(|g| g.id.clone()), s.game_state.clone(), s.downloads.clone())
            };
            if let Some(game) = game {
                if let Err(e) = state.save(&self.paths, &game) {
                    tracing::error!(error = %e, "saving game state");
                }
                if let Err(e) = downloads.save(&self.paths, &game) {
                    tracing::error!(error = %e, "saving download index");
                }
            }
        }
        if self.hash_cache_dirty.swap(false, Ordering::AcqRel) {
            let cache = self.hash_cache.lock().clone();
            let _ = crate::fsops::write_json_atomic(&self.paths.root.join("hash-cache.json"), &cache);
        }
    }

    pub fn spawn<F>(self: &Arc<Self>, fut: F)
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        let this = self.clone();
        self.rt.spawn(async move {
            if let Err(e) = fut.await {
                tracing::error!(error = %format!("{e:#}"), "task failed");
                this.notify(Level::Error, format!("{e:#}"));
            }
        });
    }

    /// Run a future to completion (CLI use).
    pub fn block_on<F: Future>(&self, fut: F) -> F::Output {
        self.rt.block_on(fut)
    }

    pub fn notify(&self, level: Level, text: impl Into<String>) {
        let text = text.into();
        tracing::info!(?level, "{text}");
        let id = self.next_note.fetch_add(1, Ordering::Relaxed);
        self.mutate(|s| {
            s.notifications.push(Notification { id, level, text, at: Instant::now() });
            if s.notifications.len() > 50 {
                s.notifications.remove(0);
            }
        });
    }

    pub fn dismiss_notification(&self, id: u64) {
        self.mutate(|s| s.notifications.retain(|n| n.id != id));
    }

    pub(crate) fn set_activity(&self, text: Option<String>) {
        self.mutate(|s| s.activity = text);
    }

    // ----- game ---------------------------------------------------------

    pub fn game(&self) -> Option<Arc<dyn GameSupport>> {
        self.snapshot().game.as_ref().and_then(|g| games::by_id(&g.id))
    }

    pub fn game_dir(&self) -> Option<PathBuf> {
        self.snapshot().game.as_ref().and_then(|g| g.dir.clone())
    }

    pub fn select_game(self: &Arc<Self>, id: &str) {
        let Some(game) = games::by_id(id) else { return };
        self.flush();
        let manual = self.snapshot().settings.game_paths.get(id).cloned();
        let (dir, store) = match manual {
            Some(p) => (Some(p), Some(Store::Manual)),
            None => match gamestore::discover(&game.store_ids()) {
                Some(found) => (Some(found.path), Some(found.store)),
                None => (None, None),
            },
        };
        let dir = dir.filter(|d| gamestore::has_required_files(d, game.required_files()));
        let state = GameState::load(&self.paths, id);
        let downloads = DownloadIndex::load(&self.paths, id);
        self.mutate(|s| {
            s.game = Some(GameInfo { id: id.to_string(), name: game.name().to_string(), dir, store });
            s.game_state = state;
            s.downloads = downloads;
            s.settings.active_game = Some(id.to_string());
        });
        let _ = self.snapshot().settings.save(&self.paths);
    }

    pub fn set_game_dir(self: &Arc<Self>, dir: PathBuf) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        if !gamestore::has_required_files(&dir, game.required_files()) {
            anyhow::bail!("{} does not look like a {} installation", dir.display(), game.name());
        }
        self.mutate(|s| {
            s.settings.game_paths.insert(game.id().to_string(), dir.clone());
            if let Some(g) = s.game.as_mut() {
                g.dir = Some(dir);
                g.store = Some(Store::Manual);
            }
        });
        self.snapshot().settings.save(&self.paths)
    }

    pub fn update_settings(&self, f: impl FnOnce(&mut Settings)) -> Result<()> {
        self.mutate(|s| f(&mut s.settings));
        let settings = self.snapshot().settings.clone();
        // Semaphores can only grow at runtime; shrinking applies on restart.
        let dl_now = self.dl_sem.available_permits();
        if settings.max_parallel_downloads > dl_now {
            self.dl_sem.add_permits(settings.max_parallel_downloads - dl_now);
        }
        settings.save(&self.paths)
    }

    // ----- Nexus login ----------------------------------------------------

    pub fn login(self: &Arc<Self>, api_key: String) {
        let key = api_key.trim().to_string();
        self.nexus.set_api_key(Some(key.clone()));
        self.mutate(|s| {
            s.logging_in = true;
            s.login_error = None;
        });
        let this = self.clone();
        self.spawn(async move {
            match this.validate_login().await {
                Ok(()) => {
                    Credentials { nexus_api_key: Some(key) }.save(&this.paths)?;
                    this.mutate(|s| s.has_api_key = true);
                    Ok(())
                }
                Err(e) => {
                    this.nexus.set_api_key(None);
                    Err(e)
                }
            }
        });
    }

    async fn validate_login(self: &Arc<Self>) -> Result<()> {
        self.mutate(|s| s.logging_in = true);
        let result = self.nexus.validate().await;
        self.mutate(|s| {
            s.logging_in = false;
            match &result {
                Ok(user) => {
                    s.user = Some(user.clone());
                    s.login_error = None;
                }
                Err(e) => s.login_error = Some(format!("{e:#}")),
            }
        });
        result.map(|_| ())
    }

    pub fn logout(&self) -> Result<()> {
        self.nexus.set_api_key(None);
        self.mutate(|s| {
            s.user = None;
            s.has_api_key = false;
        });
        Credentials::default().save(&self.paths)
    }

    // ----- mods -------------------------------------------------------------

    pub fn set_mod_enabled(self: &Arc<Self>, id: &str, enabled: bool) {
        self.mutate_persisted(|s| {
            if let Some(m) = s.game_state.mods.get_mut(id) {
                m.enabled = enabled;
            }
        });
    }

    pub fn remove_mod(self: &Arc<Self>, id: &str) {
        let id = id.to_string();
        let this = self.clone();
        self.spawn(async move {
            let game = this.game().ok_or_else(|| anyhow!("no game"))?;
            this.mutate_persisted(|s| s.game_state.mods.remove(&id));
            // Undeploy its files first, then delete the staging folder.
            this.deploy_now().await?;
            let staging = this.paths.staging(game.id()).join(&id);
            tokio::task::spawn_blocking(move || std::fs::remove_dir_all(staging)).await??;
            Ok(())
        });
    }

    // ----- deployment ---------------------------------------------------------

    pub fn deploy(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let summary = this.deploy_now().await?;
            let r = &summary.report;
            this.notify(
                if r.warnings.is_empty() { Level::Success } else { Level::Warning },
                format!(
                    "Deployed: {} linked, {} removed, {} unchanged, {} conflicts ({:.1}s){}",
                    r.linked,
                    r.removed,
                    r.unchanged,
                    r.conflicts,
                    summary.took.as_secs_f32(),
                    if r.warnings.is_empty() { String::new() } else { format!(", {} warnings", r.warnings.len()) }
                ),
            );
            Ok(())
        });
    }

    pub async fn deploy_now(self: &Arc<Self>) -> Result<DeploySummary> {
        let _guard = self.deploy_lock.lock().await;
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let game_dir = self.game_dir().ok_or_else(|| anyhow!("{} installation not found; set its folder in Settings", game.name()))?;
        self.set_activity(Some("Deploying mods…".into()));
        let (mods, load_order) = {
            let s = self.snapshot();
            let lo = s.game_state.collections.values().filter_map(|c| c.load_order.clone()).next_back();
            (s.game_state.mods.clone(), lo)
        };
        let staging = self.paths.staging(game.id());
        let manifest = self.paths.deployment_manifest(game.id());
        let started = Instant::now();
        let g = game.clone();
        let result = tokio::task::spawn_blocking(move || -> Result<deploy::DeployReport> {
            let report = deploy::deploy(g.as_ref(), &game_dir, &staging, &mods, &manifest)?;
            let enabled: Vec<&crate::state::ModEntry> =
                mods.values().filter(|m| m.enabled && m.mod_type != "collection").collect();
            let mut w = Vec::new();
            let ordered = deploy::deployment_order(&enabled, &mut w);
            let dirs: Vec<PathBuf> = ordered.iter().map(|m| staging.join(&m.id)).collect();
            let deployed: Vec<games::DeployedMod> = ordered
                .iter()
                .zip(dirs.iter())
                .map(|(m, d)| games::DeployedMod { id: &m.id, name: &m.name, mod_type: &m.mod_type, staging: d })
                .collect();
            let ctx = games::DeployContext { game_dir: &game_dir, mods: &deployed, collection_load_order: load_order.as_ref() };
            let mut report = report;
            if let Err(e) = g.after_deploy(&ctx) {
                report.warnings.push(format!("post-deploy: {e:#}"));
            }
            Ok(report)
        })
        .await?;
        self.set_activity(None);
        let report = result?;
        for w in report.warnings.iter().take(5) {
            tracing::warn!("deploy: {w}");
        }
        let summary = DeploySummary { at: Utc::now(), report, took: started.elapsed() };
        self.mutate(|s| s.last_deploy = Some(summary.clone()));
        Ok(summary)
    }

    pub fn purge(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let _guard = this.deploy_lock.lock().await;
            let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
            this.set_activity(Some("Purging deployed mods…".into()));
            let manifest = this.paths.deployment_manifest(game.id());
            let n = tokio::task::spawn_blocking(move || deploy::purge(&manifest)).await??;
            this.set_activity(None);
            this.notify(Level::Success, format!("Purged {n} deployed files"));
            Ok(())
        });
    }

    // ----- downloads ------------------------------------------------------

    pub(crate) fn register_active_download(&self, name: &str, collection: Option<&str>) -> (String, Arc<Progress>) {
        let id = uuid::Uuid::new_v4().to_string();
        let progress = Arc::new(Progress::default());
        self.mutate(|s| {
            s.active_downloads.push(ActiveDownload {
                id: id.clone(),
                name: name.to_string(),
                progress: progress.clone(),
                started: Instant::now(),
                collection: collection.map(String::from),
            })
        });
        (id, progress)
    }

    pub(crate) fn finish_active_download(&self, id: &str, entry: Option<DownloadEntry>) {
        self.mutate_persisted(|s| {
            s.active_downloads.retain(|d| d.id != id);
            if let Some(e) = entry {
                s.downloads.files.insert(e.id.clone(), e);
            }
        });
    }

    /// Cancel an active download.
    pub fn cancel_download(&self, id: &str) {
        if let Some(d) = self.snapshot().active_downloads.iter().find(|d| d.id == id) {
            d.progress.cancel();
        }
    }

    /// MD5 of a file, cached by (path, size, mtime) across runs.
    pub(crate) fn cached_md5(&self, path: &Path) -> Result<String> {
        let md = std::fs::metadata(path)?;
        let mtime = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if let Some((size, mt, md5)) = self.hash_cache.lock().entries.get(path) {
            if *size == md.len() && *mt == mtime {
                return Ok(md5.clone());
            }
        }
        let md5 = crate::archive::md5_file(path)?;
        self.hash_cache.lock().entries.insert(path.to_path_buf(), (md.len(), mtime, md5.clone()));
        self.hash_cache_dirty.store(true, Ordering::Release);
        Ok(md5)
    }

    /// Files in upstream Vortex's download folder for this game: (path, size).
    pub(crate) fn vortex_download_files(&self, game_id: &str) -> Vec<(PathBuf, u64)> {
        let s = self.snapshot();
        if !s.settings.reuse_vortex_downloads {
            return Vec::new();
        }
        let Some(root) = s.settings.vortex_downloads_root() else { return Vec::new() };
        drop(s);
        let dir = root.join(game_id);
        let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
        rd.filter_map(|e| e.ok())
            .filter_map(|e| {
                let md = e.metadata().ok()?;
                let name = e.file_name().to_string_lossy().to_string();
                (md.is_file() && !name.starts_with("__vortex") && !name.ends_with(".json"))
                    .then(|| (e.path(), md.len()))
            })
            .collect()
    }

    pub fn mods_by_collection(&self) -> BTreeMap<String, usize> {
        let mut out = BTreeMap::new();
        for m in self.snapshot().game_state.mods.values() {
            if let Some(c) = &m.collection {
                *out.entry(c.clone()).or_insert(0) += 1;
            }
        }
        out
    }
}

