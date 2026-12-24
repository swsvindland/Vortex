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
use crate::gamestore::Store;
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
    /// Buttons on the notification (upstream notification `actions`).
    pub actions: Vec<NoteAction>,
    /// The rest of upstream's `INotification` (`notifications.rs`).
    pub extra: crate::notifications::NoteExtra,
}

#[derive(Debug, Clone)]
pub struct NoteAction {
    pub label: String,
    pub command: NoteCommand,
}

/// What a notification's button does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteCommand {
    /// "Update All" after an update check.
    UpdateMods(Vec<String>),
    /// "Install All" after importing archives.
    InstallDownloads(Vec<String>),
    /// "Delete" a damaged archive.
    DeleteDownload(String),
    /// "Delete & Redownload" a damaged archive, then install it.
    Redownload(String),
    /// "Enable all": turn these plugins on (the multiple plugins notice).
    EnablePlugins(Vec<String>),
    /// "Show": the plugins page, filtered to the plugins of this mod (the app's).
    ShowPlugins(String),
    /// "More": the dialog for the cycle that stopped LOOT's sort (the app's).
    ShowCycle,
    /// A button of a check's notification (`test_runner.rs`); the notification stays.
    Check(String, crate::test_runner::CheckAction),
    /// A button of the script extender errors notice (`script_extender.rs`).
    ExtenderErrors(crate::script_extender::ExtenderAction),
    /// "Download": open a web page (a missing interpreter's, `interpreters.rs`).
    OpenUrl(String),
    /// "Save to file": a mod report, by its notification id (the app's).
    SaveModReport(String),
    /// "Share": upload a mod report (the app's).
    ShareModReport(String),
    /// "Save copy": a state backup, saved where the user picks (the app's).
    SaveBackupCopy(PathBuf),
    /// "Show": the Saves page, with the saves that couldn't be read (the app's).
    ShowSaves,
    /// "Resume": go on with a collection install that waits for free space.
    ResumeInstall(String),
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
    /// This copy of the game can't use it (`games::ModFit::Unusable`).
    /// Nothing went wrong, and there is nothing to retry.
    Unusable,
}

impl MemberStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Installed | Self::Failed | Self::Skipped | Self::Manual | Self::Unusable)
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
            // The only game with such a copy (`GameSupport::port`) is on the Mac.
            Self::Unusable => "Not for Mac",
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
    /// The curator's instructions for this mod (Markdown).
    pub instructions: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallStage {
    Resolving,
    DownloadingCollection,
    /// Downloaded and waiting for the user to choose a profile and start
    /// (upstream's "collection added" dialog, driver step `query`).
    Added,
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
            Self::Added => "Ready to install",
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
        !matches!(self, Self::Added | Self::Done | Self::Failed | Self::Cancelled)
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
    /// The website's short description of the collection.
    pub summary: Option<String>,
    /// The curator asks for the collection to get a profile of its own.
    pub recommend_new_profile: bool,
    /// Game versions the curator made the collection with.
    pub game_versions: Vec<String>,
    /// The installed game's version, if it could be read.
    pub installed_game_version: Option<String>,
    /// Profile the mods go into, once the install was started.
    pub profile: Option<String>,
    /// Bethesda games: "Skip plugin rules" in the install dialog.
    pub skip_plugin_rules: bool,
    /// The drive that is full, while the install waits for space on it
    /// ([`Engine::continue_collection_install`]).
    pub paused: Option<String>,
    /// How often the user went on after such a pause.
    pub resumes: u32,
}

impl CollectionInstall {
    /// A fresh entry for a collection being looked up.
    pub(crate) fn new(slug: &str, revision: u32, cancel: Arc<AtomicBool>) -> Self {
        Self {
            slug: slug.to_string(),
            name: slug.to_string(),
            revision,
            author: String::new(),
            stage: InstallStage::Resolving,
            members: Vec::new(),
            started: Instant::now(),
            elapsed: None,
            error: None,
            current_phase: None,
            cancel,
            instructions: None,
            summary: None,
            recommend_new_profile: false,
            game_versions: Vec::new(),
            installed_game_version: None,
            profile: None,
            skip_plugin_rules: false,
            paused: None,
            resumes: 0,
        }
    }

    /// Cancelled, but what was going on hasn't stopped yet.
    pub fn cancelling(&self) -> bool {
        self.stage.is_running() && self.cancel.load(Ordering::Relaxed)
    }

    /// What the install is doing, in a few words.
    pub fn status_label(&self) -> &'static str {
        match self.stage {
            InstallStage::Deploying | InstallStage::Finalizing if self.cancelling() => "Cancelling when the deployment is done",
            _ if self.cancelling() => "Cancelling",
            _ if self.paused.is_some() => "Paused",
            stage => stage.label(),
        }
    }

    /// The installed game is not one of the versions the collection was made
    /// for (upstream's "Game version mismatch"). False when either is unknown.
    pub fn game_version_mismatch(&self) -> bool {
        match &self.installed_game_version {
            Some(v) => !self.game_versions.is_empty() && !self.game_versions.iter().any(|g| g == v),
            None => false,
        }
    }

    /// Optional mods left out of the install.
    pub fn optional_available(&self) -> usize {
        self.members.iter().filter(|m| m.optional && m.status == MemberStatus::Skipped).count()
    }

    /// Mods that could not be installed: (required, optional).
    pub fn failed_counts(&self) -> (usize, usize) {
        let failed = |m: &&MemberView| matches!(m.status, MemberStatus::Failed | MemberStatus::Manual);
        let required = self.members.iter().filter(failed).filter(|m| !m.optional).count();
        let optional = self.members.iter().filter(failed).filter(|m| m.optional).count();
        (required, optional)
    }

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
    /// Every managed game by name, the active one included (`managed_games.rs`).
    pub managed_games: Vec<GameInfo>,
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
    /// Mods changed since the last deployment ("Apply" button).
    pub needs_deploy: bool,
    pub deploying: bool,
    /// The files of the deployment that runs.
    pub deploy_progress: Option<Arc<crate::progress::WorkProgress>>,
    /// The collection that is being removed.
    pub removal: Option<crate::progress::RemovalProgress>,
    /// Bethesda games: the installed plugins in load order (plugins page).
    pub plugins: Option<Vec<games::gamebryo::plugins::PluginRow>>,
    /// The plugins could not be read.
    pub plugins_error: Option<String>,
    pub sorting_plugins: bool,
    /// What LOOT said about each plugin at the last sort, by lowercased name.
    pub plugin_info: std::collections::BTreeMap<String, games::gamebryo::loot::PluginInfo>,
    /// The cycle that stopped the last sort, for its dialog.
    pub plugin_cycle: Option<games::gamebryo::loot::Cycle>,
    /// The user's LOOT rules and the groups, for the editors and the Group column.
    pub loot_lists: Option<crate::plugin_list::LootLists>,
    /// The plugin list was changed outside Vortex RS: keep or revert?
    pub plugin_list_changed: bool,
    /// The FOMOD installer dialog waiting for the user.
    pub installer_dialog: Option<crate::installer_dialog::InstallerDialog>,
    /// A question an install waits on (upstream `api.showDialog` from an installer).
    pub install_question: Option<crate::installer_dialog::InstallQuestion>,
    /// The active game's tools (Tools page), hidden ones included.
    pub tools: Vec<crate::tools::ToolView>,
    /// The tool Play starts; `None` starts the game.
    pub primary_tool: Option<String>,
    /// Tools pinned to the menu, in order.
    pub pinned_tools: Vec<String>,
    /// The game or an exclusive tool is running: Play waits, deploys refuse.
    pub game_running: bool,
    /// The last thing started, for the window's "On Start" behaviour.
    pub started: Option<crate::starter::Started>,
    /// The auto-updater (`updater.rs`).
    pub update: crate::updater::UpdateStatus,
    /// A question waiting for the user (`Engine::ask`).
    pub question: Option<crate::question::Question>,
    /// Mods are being checked for updates.
    pub checking_updates: bool,
    /// Saved state that could not be read: deploy and purge refuse meanwhile.
    pub state_problems: Vec<crate::storage_ops::StateProblem>,
    /// The active game's deployment methods and why some can't be used.
    pub deploy_methods: Vec<crate::storage_ops::MethodView>,
    /// A staging or download folder move in progress.
    pub transfer: Option<crate::storage_ops::TransferView>,
    /// File conflicts between the enabled mods; `None` until computed.
    pub conflicts: Option<Arc<crate::conflicts::Conflicts>>,
    /// Groups of enabled mods whose load order rules form a cycle.
    pub rule_cycles: Vec<Vec<String>>,
    /// Files changed outside Vortex RS, waiting for the user before a deployment.
    pub external_changes: Option<Arc<Vec<crate::external_changes::ExternalChange>>>,
    /// Newer revisions of installed collections, by slug.
    pub collection_updates: BTreeMap<String, crate::collections::manage::RevisionUpdate>,
    /// A new revision dropped mods: keep or remove them?
    pub collection_cleanup: Option<crate::collections::manage::CollectionCleanup>,
    /// "Remove collection" asked, with what it would remove.
    pub collection_removal: Option<crate::collections::manage::CollectionRemoval>,
    /// Curators' instructions for mods, shown beside everything else.
    pub overlays: Vec<crate::collections::manage::Overlay>,
    /// Games with a load order: the active profile's orders (Load Order page).
    pub load_orders: Option<crate::load_order::engine::LoadOrdersView>,
    /// The active game's tool icons by tool id, and the game's own
    /// (`exe_icon.rs`), as extracted PNGs.
    pub tool_icons: BTreeMap<String, PathBuf>,
    pub game_icon: Option<PathBuf>,
    /// The game scan in progress (`discovery.rs`).
    pub discovery: Option<crate::discovery::DiscoveryProgress>,
    /// News, new files and changelogs for the dashboard (`feeds.rs`), by feed.
    pub feeds: BTreeMap<String, crate::feeds::FeedState>,
    /// The import dialog (Vortex, Mod Organizer, NMM).
    pub import: Option<crate::import::ImportView>,
    /// The active game's mod categories; `None` until fetched once.
    pub categories: Option<Arc<crate::categories::GameCategories>>,
    pub categories_fetching: bool,
    /// The Categories dialog's fetch failed: (title, detail).
    pub categories_error: Option<crate::categories::FetchError>,
    /// Tracked mods, fetched descriptions, content in progress (Mods page).
    pub mod_meta: crate::mod_meta::MetaView,
    /// The Health Check's result.
    pub health: crate::health_check::HealthView,
    /// The Saves page (Bethesda games).
    pub saves: crate::saves::SavesState,
    /// The collections the user makes (`collections/workshop`).
    pub workshop: crate::collections::workshop::WorkshopView,
    /// The Browse page (`browse`).
    pub browse: crate::browse::BrowseView,
}

impl Snapshot {
    /// Work runs that should go on at full speed while the user looks at
    /// something else (macOS slows down an app whose window is covered).
    pub fn working(&self) -> bool {
        !self.active_downloads.is_empty()
            || self.activity.is_some()
            || self.deploying
            || self.removal.is_some()
            || self.transfer.is_some()
            || self.discovery.is_some()
            || self.installs.iter().any(|i| i.stage.is_running() && i.paused.is_none())
            || self.import.as_ref().is_some_and(|i| i.step == crate::import::ImportStep::Working)
            || matches!(self.update.state, crate::updater::UpdateState::Downloading { .. })
    }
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
    pub(crate) dirty: AtomicBool,
    /// The last attempt to save failed (a full disk); see [`Engine::flush`].
    save_failed: AtomicBool,
    /// A backup is being restored: nothing in memory is saved meanwhile.
    pub(crate) restoring: AtomicBool,
    /// Only one program changes the data folder at a time.
    _data_lock: crate::storage::DataLock,
    next_note: AtomicU64,
    hash_cache: Mutex<HashCache>,
    hash_cache_dirty: AtomicBool,
    /// Free accounts: downloads waiting for the user to click through on the website.
    pub(crate) nxm_waiters: Mutex<HashMap<(u64, u64), tokio::sync::oneshot::Sender<(String, i64)>>>,
    /// One website click-through at a time.
    pub(crate) manual_sem: Arc<tokio::sync::Semaphore>,
    /// Where each game is installed, found once per run (store lookups read
    /// the registry and library files).
    discovered: Mutex<HashMap<String, GameLocation>>,
    /// What is shown about the managed games that aren't active.
    pub(crate) parked: Mutex<HashMap<String, crate::managed_games::Parked>>,
    /// When each game's LOOT masterlist was last fetched.
    masterlist_checked: Mutex<HashMap<String, Instant>>,
    /// The FOMOD installer dialog on screen.
    pub(crate) dialog: Mutex<Option<crate::installer_dialog::ActiveDialog>>,
    /// Held by the install whose dialog shows; the next one waits.
    pub(crate) dialog_turn: Mutex<()>,
    /// The installer question on screen.
    pub(crate) question: Mutex<Option<crate::installer_dialog::ActiveQuestion>>,
    /// A user is there to answer: installers' dialogs, the external changes
    /// dialog (see `Engine::set_interactive`).
    pub(crate) interactive: AtomicBool,
    /// The game and tools started from here that are still running.
    pub(crate) running: Mutex<Vec<crate::starter::Running>>,
    /// The process watcher is on.
    pub(crate) monitoring: AtomicBool,
    /// Questions waiting for the user.
    pub(crate) questions: Mutex<crate::question::Questions>,
    /// Recently updated mods lists, for update checks.
    pub(crate) update_lists: crate::mod_updates::UpdateLists,
    /// "Remember my choice" when installing newer versions.
    pub(crate) remembered_version_choice: Mutex<Option<String>>,
    /// Conflict detection's cache and progress.
    pub(crate) conflict_check: Mutex<crate::conflicts::ConflictCheck>,
    /// Where the external changes dialog's answer goes.
    pub(crate) external_reply: Mutex<Option<tokio::sync::oneshot::Sender<Option<Vec<crate::external_changes::ChangeAction>>>>>,
    /// Where the answer about a new revision's dropped mods goes.
    pub(crate) cleanup_reply: Mutex<Option<tokio::sync::oneshot::Sender<Vec<String>>>>,
    /// The import dialog's own data.
    pub(crate) import: Mutex<crate::import::Session>,
    /// Mod details and content bookkeeping (`mod_meta.rs`).
    pub(crate) mod_meta: crate::mod_meta::MetaState,
    /// The Health Check's caches (`health_check.rs`).
    pub(crate) health: crate::health_check::HealthState,
    /// The checks of the setup (`test_runner.rs`).
    pub(crate) checks: crate::test_runner::Runner,
    /// Script extender errors seen since the game last ran (`script_extender.rs`).
    pub(crate) extender: crate::script_extender::ExtenderState,
    /// The event history (`history.rs`).
    pub(crate) history: crate::history::HistoryState,
    /// Mod reports waiting to be saved or shared (`mod_report`).
    pub(crate) mod_reports: crate::mod_report::Reports,
    /// The Browse page's pictures (`browse/pictures.rs`).
    pub(crate) pictures: crate::browse::pictures::Pictures,
}

/// Where a game is installed, and how that was found.
#[derive(Debug, Clone, Default)]
pub struct GameLocation {
    pub dir: Option<PathBuf>,
    pub store: Option<Store>,
}

impl Engine {
    pub fn new() -> Result<Arc<Self>> {
        Self::with_paths(AppPaths::default_location())
    }

    pub fn with_paths(paths: AppPaths) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&paths.root).with_context(|| format!("creating {}", paths.root.display()))?;
        let data_lock = crate::storage::lock_data_folder(&paths.root, &crate::storage_ops::holder_name())?;
        paths.protect_secrets();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .max_blocking_threads(64)
            .thread_name("vortex-engine")
            .enable_all()
            .build()?;
        let (settings, settings_problem) = match Settings::try_load(&paths) {
            Ok(s) => (s, None),
            Err(e) => (Settings::default(), Some(format!("{e:#}"))),
        };
        crate::storage::apply_settings(&paths, &settings);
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
            save_failed: AtomicBool::new(false),
            restoring: AtomicBool::new(false),
            _data_lock: data_lock,
            next_note: AtomicU64::new(1),
            hash_cache: Mutex::new(hash_cache),
            hash_cache_dirty: AtomicBool::new(false),
            nxm_waiters: Mutex::new(HashMap::new()),
            manual_sem: Arc::new(tokio::sync::Semaphore::new(1)),
            discovered: Mutex::new(HashMap::new()),
            parked: Default::default(),
            masterlist_checked: Mutex::new(HashMap::new()),
            dialog: Mutex::new(None),
            dialog_turn: Mutex::new(()),
            question: Mutex::new(None),
            interactive: AtomicBool::new(false),
            running: Mutex::new(Vec::new()),
            monitoring: AtomicBool::new(false),
            questions: Mutex::new(Default::default()),
            update_lists: Default::default(),
            remembered_version_choice: Mutex::new(None),
            conflict_check: Mutex::new(Default::default()),
            external_reply: Mutex::new(None),
            cleanup_reply: Mutex::new(None),
            import: Mutex::new(Default::default()),
            mod_meta: Default::default(),
            health: Default::default(),
            checks: Default::default(),
            extender: Default::default(),
            history: Default::default(),
            mod_reports: Default::default(),
            pictures: Default::default(),
        });
        if let Some(e) = settings_problem {
            engine.note_state_problem(crate::storage_ops::StateProblem::Settings(e));
            engine.notify(
                Level::Error,
                "Data corrupted: the settings can't be read, so the defaults are used. Vortex RS won't deploy or purge \
                 until you restore a backup or continue with the defaults (Settings → Workarounds).",
            );
        }
        engine.init();
        Ok(engine)
    }

    fn init(self: &Arc<Self>) {
        // Without a game chosen before, none is managed: the Games page has them.
        let active = self.snapshot().settings.active_game.clone();
        let active = active.or_else(|| crate::interface::recently_managed(&self.paths, None).into_iter().next().map(|(id, _)| id));
        if !active.is_some_and(|id| self.select_game(&id)) {
            self.refresh_managed_games();
        }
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
        self.start_backups();
    }

    // ----- state access -------------------------------------------------

    pub fn snapshot(&self) -> RwLockReadGuard<'_, Snapshot> {
        // Recursive: parking_lot is task-fair, so a plain nested `read()` on a
        // thread that already holds one deadlocks as soon as a writer queues.
        // Render code reads in several places per frame; that must never hang.
        self.snap.read_recursive()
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
        if self.restoring.load(Ordering::Acquire) {
            return;
        }
        // What changed since the last save goes into the event history.
        self.record_history();
        // Running downloads: save how far they got, so they continue after a restart.
        if self.sync_download_checkpoints() {
            self.dirty.store(true, Ordering::Release);
        }
        if self.dirty.swap(false, Ordering::AcqRel) {
            let mut failed = None;
            let (game, state, downloads) = {
                let s = self.snapshot();
                (s.game.as_ref().map(|g| g.id.clone()), s.game_state.clone(), s.downloads.clone())
            };
            // A state that failed to load is never saved over (the empty
            // list on screen is not what the file holds).
            if let Some(game) = game.filter(|g| !self.game_state_broken(g)) {
                if let Err(e) = state.save(&self.paths, &game) {
                    failed = Some(e.context("The mod list could not be saved"));
                }
                if let Err(e) = downloads.save(&self.paths, &game) {
                    failed = failed.or(Some(e.context("The download list could not be saved")));
                }
            }
            self.saved(failed);
        }
        if self.hash_cache_dirty.swap(false, Ordering::AcqRel) {
            let cache = self.hash_cache.lock().clone();
            let _ = crate::fsops::write_json_atomic(&self.paths.root.join("hash-cache.json"), &cache);
        }
    }

    /// The state was saved, or not (a full disk): then it stays dirty, so the
    /// background saver keeps trying, and the user is told once.
    fn saved(&self, failed: Option<anyhow::Error>) {
        const KEY: &str = "save-failed";
        let Some(e) = failed else {
            if self.save_failed.swap(false, Ordering::AcqRel) {
                tracing::info!("the state could be saved again");
                self.dismiss_note(KEY);
            }
            return;
        };
        self.dirty.store(true, Ordering::Release);
        if !self.save_failed.swap(true, Ordering::AcqRel) {
            tracing::error!("{e:#}");
            let text = format!(
                "{e:#}\nVortex RS keeps trying. Don't close it until this message is gone, or it forgets the latest changes."
            );
            self.send_note(crate::notifications::Note::new(Level::Error, text).id(KEY).no_dismiss());
        }
    }

    pub fn spawn<F>(self: &Arc<Self>, fut: F)
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        let this = self.clone();
        self.rt.spawn(async move {
            match fut.await {
                Ok(()) => {}
                // The user said so: nothing to report.
                Err(e) if crate::install::Cancelled::caused(&e) => tracing::info!("{e:#}"),
                Err(e) => {
                    tracing::error!(error = %format!("{e:#}"), "task failed");
                    this.notify(Level::Error, format!("{e:#}"));
                }
            }
        });
    }

    /// Run a future to completion (CLI use).
    pub fn block_on<F: Future>(&self, fut: F) -> F::Output {
        self.rt.block_on(fut)
    }

    /// Debug builds only: put a made-up collection install on screen, so the
    /// collection dialogs can be looked at without Nexus Mods (`--demo`).
    #[cfg(debug_assertions)]
    pub fn show_demo_install(&self, install: CollectionInstall) {
        self.mutate(|s| {
            s.installs.retain(|i| i.slug != install.slug);
            s.installs.push(install);
        });
    }

    pub fn notify(&self, level: Level, text: impl Into<String>) {
        self.notify_with(level, text, Vec::new());
    }

    /// A notification with buttons.
    pub fn notify_with(&self, level: Level, text: impl Into<String>, actions: Vec<NoteAction>) {
        self.send_note(crate::notifications::Note::new(level, text).actions(actions));
    }

    /// Add a notification built with [`crate::notifications::Note`] (upstream
    /// `addNotification`): a suppressed id is dropped, a repeated id replaces
    /// the earlier one. Returns its id, `None` when suppressed.
    pub fn send_note(&self, note: crate::notifications::Note) -> Option<u64> {
        let (level, text, actions, mut extra) = note.into_parts();
        extra.updated = Some(Instant::now());
        if extra.key.as_ref().is_some_and(|k| extra.allow_suppress && self.snapshot().settings.suppressed.contains(k)) {
            tracing::debug!(?level, "suppressed: {text}");
            return None;
        }
        tracing::info!(?level, "{text}");
        let id = self.next_note.fetch_add(1, Ordering::Relaxed);
        self.mutate(|s| {
            let mut at = Instant::now();
            if let Some(key) = &extra.key
                && let Some(i) = s.notifications.iter().position(|n| n.extra.key.as_ref() == Some(key))
            {
                // Upstream keeps the first creation time of a replaced notification.
                at = s.notifications.remove(i).at;
            }
            s.notifications.push(Notification { id, level, text, at, actions, extra });
            if s.notifications.len() > crate::notifications::MAX_NOTIFICATIONS {
                s.notifications.remove(0);
            }
        });
        Some(id)
    }

    /// Take back the notification with the id `key` ([`crate::notifications::Note::id`]).
    pub(crate) fn dismiss_note(&self, key: &str) {
        self.mutate(|s| s.notifications.retain(|n| n.extra.key.as_deref() != Some(key)));
    }

    /// A click on a notification's button: does it and dismisses the notification.
    pub fn run_note_action(self: &Arc<Self>, note: u64, index: usize) {
        let command = self
            .snapshot()
            .notifications
            .iter()
            .find(|n| n.id == note)
            .and_then(|n| n.actions.get(index))
            .map(|a| a.command.clone());
        match &command {
            // These notifications stay until what they report is gone.
            Some(NoteCommand::Check(id, action)) => return self.run_check_action(id, *action),
            Some(NoteCommand::ExtenderErrors(action)) => return self.run_extender_action(*action),
            _ => {}
        }
        self.dismiss_notification(note);
        match command {
            Some(NoteCommand::UpdateMods(ids)) => self.update_mods(ids),
            Some(NoteCommand::InstallDownloads(ids)) => {
                for id in ids {
                    let this = self.clone();
                    self.spawn(async move { this.install_download(&id).await.map(|_| ()) });
                }
            }
            Some(NoteCommand::DeleteDownload(id)) => {
                if let Err(e) = self.delete_downloads(&[id]) {
                    self.notify(Level::Error, format!("{e:#}"));
                }
            }
            Some(NoteCommand::Redownload(id)) => {
                if let Err(e) = self.redownload(&id, crate::state::AfterDownload::Install) {
                    self.notify(Level::Error, format!("{e:#}"));
                }
            }
            Some(NoteCommand::EnablePlugins(names)) => self.set_plugins_enabled(names, true),
            Some(NoteCommand::ResumeInstall(slug)) => self.continue_collection_install(&slug),
            Some(NoteCommand::OpenUrl(url)) => {
                if let Err(e) = crate::ipc::open_url(&url) {
                    self.notify(Level::Error, format!("Failed to open {url}: {e}"));
                }
            }
            // Pages and dialogs: the app opens them.
            Some(NoteCommand::ShowPlugins(_) | NoteCommand::ShowCycle | NoteCommand::ShowSaves | NoteCommand::SaveModReport(_) | NoteCommand::ShareModReport(_) | NoteCommand::SaveBackupCopy(_)) => {}
            Some(NoteCommand::Check(..) | NoteCommand::ExtenderErrors(_)) | None => {}
        }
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

    /// Where `id` is installed: the folder set by hand, else the one its store
    /// reports, as long as it has the game's required files (upstream game
    /// discovery). Cached for the run; setting a folder updates it.
    pub fn locate_game(&self, id: &str) -> GameLocation {
        if let Some(found) = self.discovered.lock().get(id) {
            return found.clone();
        }
        let Some(game) = games::by_id(id) else { return GameLocation::default() };
        let manual = self.snapshot().settings.game_paths.get(id).cloned();
        let (dir, store) = match manual {
            Some(p) => (Some(p), Some(Store::Manual)),
            None => match game.discover() {
                Some(found) => (Some(found.path), Some(found.store)),
                None => (None, None),
            },
        };
        let found = match dir.filter(|d| game.is_installed_in(d)) {
            Some(dir) => GameLocation { dir: Some(dir), store },
            None => GameLocation::default(),
        };
        self.discovered.lock().insert(id.to_string(), found.clone());
        found
    }

    /// Make `id` the active game, managing it if it wasn't. The other managed
    /// games stay managed (`managed_games.rs`). `false` when the active game
    /// has to stay for now; the user is told why.
    pub fn select_game(self: &Arc<Self>, id: &str) -> bool {
        let Some(game) = games::by_id(id) else { return false };
        let other = self.snapshot().game.as_ref().is_some_and(|g| g.id != id);
        if other {
            if !self.may_switch_to(game.name()) {
                return false;
            }
            self.flush();
            if self.save_failed.load(Ordering::Acquire) {
                // Its latest changes are only in memory.
                self.notify(Level::Warning, format!("This game's mod list has to be saved before switching to {}.", game.name()));
                return false;
            }
        }
        self.activate_game(id)
    }

    /// [`Engine::select_game`] for work that already made sure nothing else
    /// uses the active game (restoring a backup, an import).
    pub(crate) fn activate_game(self: &Arc<Self>, id: &str) -> bool {
        let Some(game) = games::by_id(id) else { return false };
        let previous = self.snapshot().game.as_ref().map(|g| g.id.clone()).filter(|p| p != id);
        self.flush();
        if let Some(previous) = &previous {
            self.swap_parked(previous, id);
        }
        let GameLocation { dir, store } = self.locate_game(id);
        let state = self.load_game_state(id, dir.as_deref());
        let downloads = DownloadIndex::load(&self.paths, id);
        let workshop = crate::collections::workshop::WorkshopView::load(&self.paths, id);
        self.mutate(|s| {
            s.workshop = workshop;
            s.game = Some(GameInfo { id: id.to_string(), name: game.name().to_string(), dir, store });
            s.game_state = state;
            s.downloads = downloads;
            s.settings.active_game = Some(id.to_string());
            s.plugins = None;
            s.plugins_error = None;
            s.deploy_methods.clear();
            s.saves = Default::default();
            s.load_orders = None;
        });
        let _ = self.snapshot().settings.save(&self.paths);
        self.keep_managed(id);
        self.remove_leftovers(id);
        self.refresh_managed_games();
        self.refresh_deploy_methods();
        if game.loot().is_some() {
            self.refresh_plugins();
        }
        if !game.load_orders().is_empty() {
            self.refresh_load_orders();
        }
        self.refresh_tools();
        self.discover_tools();
        self.backdate_archives();
        self.resume_interrupted_downloads();
        self.reset_mod_meta();
        self.load_categories();
        self.maybe_fetch_categories();
        self.setup_game();
        self.trigger_checks(crate::test_runner::Event::GameActivated);
        self.check_extender_errors();
        true
    }

    /// The game's `setup` (mod folders, config files, notices), off the UI thread.
    fn setup_game(self: &Arc<Self>) {
        let (Some(game), Some(dir)) = (self.game(), self.game_dir()) else { return };
        let this = self.clone();
        self.spawn(async move {
            if let Err(e) = crate::runtime::ensure_ready(&dir, game.name()) {
                this.notify(Level::Warning, e.to_string());
                return Ok(());
            }
            let notices = tokio::task::spawn_blocking(move || game.setup(&dir)).await??;
            for (level, text) in notices {
                this.notify(level, text);
            }
            Ok(())
        });
    }

    pub fn set_game_dir(self: &Arc<Self>, dir: PathBuf) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        self.set_game_dir_for(game.id(), dir)
    }

    /// Set where game `id` is installed, managed or not.
    pub fn set_game_dir_for(self: &Arc<Self>, id: &str, dir: PathBuf) -> Result<()> {
        let game = games::by_id(id).ok_or_else(|| anyhow!("unknown game {id}"))?;
        if !game.is_installed_in(&dir) {
            anyhow::bail!("{} does not look like a {} installation", dir.display(), game.name());
        }
        self.discovered
            .lock()
            .insert(id.to_string(), GameLocation { dir: Some(dir.clone()), store: Some(Store::Manual) });
        self.mutate(|s| {
            s.settings.game_paths.insert(id.to_string(), dir.clone());
            if let Some(g) = s.game.as_mut().filter(|g| g.id == id) {
                g.dir = Some(dir);
                g.store = Some(Store::Manual);
            }
        });
        self.refresh_managed_games();
        self.snapshot().settings.save(&self.paths)
    }

    pub fn update_settings(&self, f: impl FnOnce(&mut Settings)) -> Result<()> {
        self.mutate(|s| f(&mut s.settings));
        let settings = self.snapshot().settings.clone();
        crate::storage::apply_settings(&self.paths, &settings);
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
        if result.is_ok() {
            self.after_login();
        }
        result.map(|_| ())
    }

    pub fn logout(&self) -> Result<()> {
        self.nexus.set_api_key(None);
        self.mutate(|s| {
            s.user = None;
            s.has_api_key = false;
            s.mod_meta.tracked = None;
            s.health = Default::default();
        });
        Credentials::default().save(&self.paths)
    }

    // ----- mods -------------------------------------------------------------

    pub fn set_mod_enabled(self: &Arc<Self>, id: &str, enabled: bool) {
        self.mutate_persisted(|s| {
            if let Some(m) = s.game_state.mods.get_mut(id) {
                if m.enabled != enabled {
                    m.enabled = enabled;
                    s.needs_deploy = true;
                    // The "Enabled Time" column (upstream `enabledTime`).
                    if enabled {
                        m.attributes.insert("enabledTime".into(), serde_json::json!(Utc::now().timestamp_millis()));
                    }
                }
            }
        });
    }

    pub fn remove_mod(self: &Arc<Self>, id: &str) {
        let id = id.to_string();
        let this = self.clone();
        self.spawn(async move {
            let game = this.game().ok_or_else(|| anyhow!("no game"))?;
            // Files the game added to the mod's folders go with it (`new_file_monitor.rs`).
            this.check_added_files().await;
            this.mutate_persisted(|s| {
                s.game_state.mods.remove(&id);
                s.game_state.forget_mod(&id);
                // Other mods' load order rules on it go too (upstream `did-remove-mod`).
                for m in s.game_state.mods.values_mut() {
                    m.rules.retain(|r| {
                        !(r.target == id && matches!(r.kind, crate::state::RuleKind::Before | crate::state::RuleKind::After | crate::state::RuleKind::Conflicts))
                    });
                }
            });
            // Undeploy its files first, then delete the staging folder.
            this.deploy_now().await?;
            let staging = this.paths.staging(game.id()).join(&id);
            tokio::task::spawn_blocking(move || crate::fsops::remove_tree(&staging)).await??;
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
        self.deploy_with(true).await
    }

    /// `run_tools: false` links files and writes load orders but skips slow
    /// external tools (REDmod); the deploy stays pending until a full one runs.
    pub(crate) async fn deploy_with(self: &Arc<Self>, run_tools: bool) -> Result<DeploySummary> {
        let _guard = self.deploy_lock.lock().await;
        self.refuse_while_running()?;
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        self.refuse_while_state_broken(game.id())?;
        let game_dir = self.game_dir().ok_or_else(|| anyhow!("{} installation not found; set its folder in Settings", game.name()))?;
        crate::runtime::ensure_ready(&game_dir, game.name())?;
        // Files an import took over from Vortex are ours.
        let theirs = deploy::vortex_deployed_not_adopted(
            &games::deployment_roots(game.as_ref(), &game_dir),
            &self.paths.deployment_manifest(game.id()),
        );
        if theirs > 0 {
            anyhow::bail!(
                "Vortex has {theirs} files deployed in {}. Purge them in Vortex first (Mods → Purge), \
                 so the two managers don't overwrite each other's files.",
                game_dir.display()
            );
        }
        let method = self.deploy_method_now(game.clone(), game_dir.clone()).await?;
        // Plugins libloadorder unghosted are ours still, not external changes.
        if game.loot().is_some()
            && let Err(e) = deploy::follow_plugin_renames_at(&self.paths.deployment_manifest(game.id()))
        {
            tracing::warn!("following renamed plugins: {e:#}");
        }
        // Files changed outside Vortex RS since the last deployment: the user decides first.
        self.settle_external_changes(&game_dir).await?;
        // Files added to deployed mods' folders since the last deployment (`new_file_monitor.rs`).
        self.check_added_files().await;
        self.set_activity(Some("Deploying mods…".into()));
        let progress: Arc<crate::progress::WorkProgress> = Default::default();
        self.mutate(|s| {
            s.deploying = true;
            s.deploy_progress = Some(progress.clone());
        });
        self.add_history(crate::history::MODS, game.id(), crate::history::Event::WillDeploy);
        let staging = self.paths.staging(game.id());
        let (mods, load_order, setups, auto_sort) = {
            let s = self.snapshot();
            let gs = &s.game_state;
            // A collection's plugin setup is applied by the full deploy that
            // follows its install, not by those between its phases.
            let pending = if run_tools { gs.active_profile().map(|p| p.pending_plugin_setup.clone()).unwrap_or_default() } else { Vec::new() };
            let setups: Vec<games::PendingPluginSetup> = pending
                .iter()
                .filter_map(|slug| {
                    let c = gs.collections.get(slug)?;
                    Some(games::PendingPluginSetup {
                        slug: slug.clone(),
                        setup: c.plugin_setup.clone()?,
                        skip_rules: c.skip_plugin_rules,
                        members: gs
                            .mods
                            .values()
                            .filter(|m| m.enabled && m.collection.as_deref() == Some(slug.as_str()))
                            .map(|m| staging.join(&m.id))
                            .collect(),
                    })
                })
                .collect();
            (gs.mods.clone(), gs.collection_load_order(), setups, s.settings.plugins_auto_sort)
        };
        // FNIS (`fnis.rs`): its data mod is deployed once FNIS ran, after the rest.
        let mut mods = mods;
        let fnis = if run_tools { self.fnis_before_deploy(game.clone(), &game_dir, &mut mods).await } else { None };
        let fnis_dir = game_dir.clone();
        if run_tools {
            self.fetch_script_compiler(game.as_ref(), &game_dir, &mods).await;
        }
        let sort_plugins = run_tools && auto_sort;
        if let Some(lg) = game.loot()
            && lg.autosort
            && (sort_plugins || (run_tools && !setups.is_empty()))
            && let Some(problem) = self.update_masterlist(game.id(), &lg).await
        {
            self.notify(Level::Warning, problem);
        }
        let applied: Vec<String> = setups.iter().map(|s| s.slug.clone()).collect();
        let manifest = self.paths.deployment_manifest(game.id());
        let (game_data, app_data) = (self.paths.game_root(game.id()), self.paths.root.clone());
        let started = Instant::now();
        let g = game.clone();
        // Load orders are read back and written by full deploys only
        // (upstream leaves them alone while a collection installs).
        let lo_inputs = self.load_order_inputs();
        type Notices = Option<games::PostDeploy>;
        type LoadOrders = Option<(crate::load_order::engine::LoadOrdersView, Vec<String>)>;
        let result = tokio::task::spawn_blocking(move || -> Result<(deploy::DeployReport, Notices, LoadOrders)> {
            use crate::load_order::engine::SyncMode;
            // Games whose mod folders follow the load order settle it first.
            let early = lo_inputs.as_ref().is_some_and(|i| i.game.load_orders().iter().any(|p| p.read_before_deploy()));
            let mut synced = None;
            if run_tools && early {
                synced = lo_inputs.as_ref().map(|i| i.sync(SyncMode::Deploy));
            }
            let folders: HashMap<String, String> = match &lo_inputs {
                Some(i) => {
                    let orders = match &synced {
                        Some(s) => s.orders.clone(),
                        None => crate::load_order::read_stored(&i.profile_dir).unwrap_or_default(),
                    };
                    mods.values().filter_map(|m| g.mod_folder(m, &orders).map(|f| (m.id.clone(), f))).collect()
                }
                None => HashMap::new(),
            };
            let report = deploy::deploy_full(g.as_ref(), &game_dir, &staging, &mods, &manifest, method, &folders, &progress)?;
            if run_tools && !early {
                synced = lo_inputs.as_ref().map(|i| i.sync(SyncMode::Deploy));
            }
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
            let ctx = games::DeployContext {
                game_dir: &game_dir,
                mods: &deployed,
                collection_load_order: load_order.as_ref(),
                run_tools,
                game_data: &game_data,
                app_data: &app_data,
                plugin_setups: &setups,
                sort_plugins,
                plugin_list_dir: None,
                load_orders: synced.as_ref().map(|s| &s.orders),
            };
            let mut report = report;
            let post = match g.after_deploy(&ctx) {
                Ok(post) => {
                    let mut post = post;
                    report.warnings.extend(std::mem::take(&mut post.warnings));
                    Some(post)
                }
                Err(e) => {
                    report.warnings.push(format!("post-deploy: {e:#}"));
                    None
                }
            };
            let orders = match (synced, &lo_inputs) {
                (Some(synced), Some(i)) => Some((i.view(synced.views), synced.warnings)),
                _ => None,
            };
            Ok((report, post, orders))
        })
        .await;
        self.set_activity(None);
        let ok = matches!(result, Ok(Ok(_)));
        // The setups are done once the game's hook ran through.
        let applied_ok = matches!(result, Ok(Ok((_, Some(_), _))));
        self.mutate(|s| {
            s.deploying = false;
            s.deploy_progress = None;
            if ok {
                s.needs_deploy = !run_tools;
            }
        });
        if applied_ok && !applied.is_empty() {
            self.mutate_persisted(|s| {
                let active = s.game_state.active_profile.clone();
                if let Some(p) = s.game_state.profiles.get_mut(&active) {
                    p.pending_plugin_setup.retain(|slug| !applied.contains(slug));
                }
            });
        }
        let (report, post, orders) = result??;
        let mut report = report;
        if let Some(run) = fnis {
            match self.fnis_after_deploy(run, game.clone(), fnis_dir, method).await {
                Ok(Some(more)) => {
                    report.linked += more.linked;
                    report.warnings.extend(more.warnings);
                }
                Ok(None) => {}
                Err(e) => self.notify(Level::Error, format!("Failed to deploy FNIS Data: {e:#}")),
            }
        }
        self.add_history(crate::history::MODS, game.id(), crate::history::Event::DidDeploy);
        if sort_plugins && game.loot().is_some() {
            self.add_history(crate::history::PLUGINS, game.id(), crate::history::Event::PluginsSorted);
        }
        let post = post.unwrap_or_default();
        for (level, text) in post.notices {
            self.notify(level, text);
        }
        self.plugins_after_deploy(post.multiple_plugins, post.loot_info, post.loot_cycle);
        if let Some((view, warnings)) = orders {
            self.mutate(|s| s.load_orders = Some(view));
            for w in warnings {
                self.notify(Level::Warning, w);
            }
        }
        if let Err(e) = self.bake_settings().await {
            self.notify(Level::Error, format!("Failed to bake settings files: {e:#}"));
        }
        if game.loot().is_some() {
            self.refresh_plugins_now().await;
        }
        for w in report.warnings.iter().take(50) {
            tracing::warn!("deploy: {w}");
        }
        if report.warnings.len() > 50 {
            tracing::warn!("deploy: … and {} more warnings", report.warnings.len() - 50);
        }
        self.save_file_snapshot(false).await;
        let summary = DeploySummary { at: Utc::now(), report, took: started.elapsed() };
        self.mutate(|s| s.last_deploy = Some(summary.clone()));
        // A mod may have brought a tool (SKSE in a collection).
        self.discover_tools();
        Ok(summary)
    }

    /// Fetch LOOT's masterlist and prelude for `game_id` (upstream
    /// `util/masterlist.ts`: plain HTTPS from LOOT's GitHub repositories, on
    /// LOOT start and when a collection installs, at most every 30 minutes).
    /// On failure the files already there are used. Returns the problem, if any.
    pub(crate) async fn update_masterlist(&self, game_id: &str, lg: &games::gamebryo::LootGame) -> Option<String> {
        use games::gamebryo::loot;
        {
            let mut checked = self.masterlist_checked.lock();
            if checked.get(game_id).is_some_and(|t| t.elapsed() < Duration::from_secs(30 * 60)) {
                return None;
            }
            checked.insert(game_id.to_string(), Instant::now());
        }
        let files = loot::LootFiles::new(&self.paths.game_root(game_id), &self.paths.root);
        let mut problems = Vec::new();
        for (url, path) in [(loot::masterlist_url(lg.masterlist_repo), files.masterlist), (loot::prelude_url(), files.prelude)] {
            let fetched = async {
                let bytes = self.downloader.fetch(&url).await?;
                let dir = path.parent().ok_or_else(|| anyhow!("no folder"))?;
                tokio::fs::create_dir_all(dir).await?;
                let tmp = path.with_extension("yaml.tmp");
                tokio::fs::write(&tmp, &bytes).await?;
                tokio::fs::rename(&tmp, &path).await?;
                anyhow::Ok(())
            }
            .await;
            if let Err(e) = fetched {
                tracing::warn!("LOOT list {url}: {e:#}");
                problems.push(format!("{e:#}"));
            }
        }
        (!problems.is_empty()).then(|| format!("Failed to update the LOOT masterlist: {}", problems.join("; ")))
    }

    pub fn purge(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let _guard = this.deploy_lock.lock().await;
            this.refuse_while_running()?;
            let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
            this.refuse_while_state_broken(game.id())?;
            this.check_added_files().await;
            this.set_activity(Some("Purging deployed mods…".into()));
            let manifest = this.paths.deployment_manifest(game.id());
            let (g, game_dir, game_data) = (game.clone(), this.game_dir(), this.paths.game_root(game.id()));
            let result = tokio::task::spawn_blocking(move || {
                let mut r = deploy::purge(&manifest)?;
                let mut notices = Vec::new();
                if let Some(game_dir) = game_dir {
                    let ctx = games::PurgeContext { game_dir: &game_dir, game_data: &game_data };
                    match g.after_purge(&ctx) {
                        Ok(post) => {
                            r.warnings.extend(post.warnings);
                            notices = post.notices;
                        }
                        Err(e) => r.warnings.push(format!("post-purge: {e:#}")),
                    }
                }
                anyhow::Ok((r, notices))
            })
            .await;
            this.set_activity(None);
            let (r, notices) = result??;
            for (level, text) in notices {
                this.notify(level, text);
            }
            this.save_file_snapshot(true).await;
            if let Err(e) = this.purge_settings().await {
                this.notify(Level::Error, format!("Failed to purge ini edits: {e:#}"));
            }
            this.discover_tools();
            if this.has_load_order() {
                // Shows what the game has now; the profile keeps its order for the next deployment.
                this.refresh_load_orders();
            }
            for w in &r.warnings {
                tracing::warn!("purge: {w}");
            }
            if r.warnings.is_empty() {
                this.notify(Level::Success, format!("Purged {} deployed files", r.removed));
            } else {
                this.notify(
                    Level::Warning,
                    format!(
                        "Purged {} deployed files; {} left in place or not restored (changed outside Vortex RS or in use, see the log)",
                        r.removed,
                        r.warnings.len()
                    ),
                );
            }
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

    /// Cancel a download: a running one stops, a paused or failed one is
    /// forgotten; either way its partial file is deleted.
    pub fn cancel_download(&self, id: &str) {
        let running = self.snapshot().active_downloads.iter().find(|d| d.id == id).map(|d| d.progress.clone());
        match running {
            Some(p) => p.cancel(),
            None => {
                self.drop_queued_download(id);
            }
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

    // ----- nxm links and single mods -------------------------------------------

    /// Handle an `nxm://` link (from the website or a second launch).
    pub fn handle_nxm(self: &Arc<Self>, url: &str) {
        let parsed = match crate::nexus::nxm::NxmUrl::parse(url) {
            Ok(p) => p,
            Err(e) => {
                self.notify(Level::Error, format!("Not a valid nxm link: {e:#}"));
                return;
            }
        };
        match parsed.kind {
            // Like upstream: download it, then ask (profile, start now or later).
            crate::nexus::nxm::NxmKind::Collection { .. } => self.add_collection(url.to_string()),
            crate::nexus::nxm::NxmKind::Mod { mod_id, file_id } => {
                let auth = parsed.key.clone().zip(parsed.expires);
                if let Some(auth) = auth.clone() {
                    if let Some(tx) = self.nxm_waiters.lock().remove(&(mod_id, file_id)) {
                        let _ = tx.send(auth);
                        return;
                    }
                }
                let this = self.clone();
                let domain = parsed.game_domain.clone();
                self.spawn(async move { this.download_and_install_mod(&domain, mod_id, file_id, auth).await });
            }
            _ => {}
        }
    }

    /// Download one Nexus file and install it as a standalone mod. The
    /// download goes through the queue, so it can be paused and continues
    /// after a restart; a file downloaded before is installed right away
    /// (upstream `AlreadyDownloaded`).
    pub async fn download_and_install_mod(
        self: &Arc<Self>,
        domain: &str,
        mod_id: u64,
        file_id: u64,
        auth: Option<(String, i64)>,
    ) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        if !domain.eq_ignore_ascii_case(game.nexus_domain()) {
            return Err(games::other_game_error("That file", domain, game.as_ref()));
        }
        let existing = {
            let s = self.snapshot();
            s.downloads.by_nexus(mod_id, file_id).filter(|d| !s.downloads.broken.contains_key(&d.id)).map(|d| d.id.clone())
        };
        if let Some(id) = existing {
            self.install_download(&id).await?;
            return Ok(());
        }
        let info = self.nexus.file_info(domain, mod_id, file_id).await.ok();
        let id = self.enqueue_download(crate::download_queue::DownloadRequest {
            name: info.as_ref().map(|f| f.name.clone()).unwrap_or_else(|| format!("{mod_id}-{file_id}")),
            source: crate::state::DownloadSource::Nexus { domain: domain.to_string(), mod_id, file_id },
            file_name_hint: info.as_ref().map(|f| f.file_name.clone()),
            version: info.as_ref().and_then(|f| f.version.clone()),
            collection: None,
            then: crate::state::AfterDownload::Install,
        })?;
        // Already running (a second click on the website): that one goes on.
        let Some(progress) = self.begin_fetch(&id) else { return Ok(()) };
        self.run_download(game.id(), &id, progress, auth, true).await?;
        Ok(())
    }

    /// Install a downloaded archive as a standalone mod, then deploy.
    pub async fn install_archive(self: &Arc<Self>, archive: PathBuf, download_id: Option<String>) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let game_dir = self.game_dir().ok_or_else(|| anyhow!("{} installation not found", game.name()))?;
        let entry = download_id.and_then(|id| self.snapshot().downloads.files.get(&id).cloned());
        let mod_name = entry
            .as_ref()
            .and_then(|e| e.name.clone())
            .unwrap_or_else(|| archive.file_stem().unwrap_or_default().to_string_lossy().to_string());
        let staging = self.paths.staging(game.id());
        std::fs::create_dir_all(&staging)?;
        let folder = {
            let s = self.snapshot();
            crate::state::unique_folder(&s.game_state.mods, &staging, &mod_name)
        };
        self.set_activity(Some(format!("Installing {mod_name}…")));
        let _permit = self.install_sem.clone().acquire_owned().await?;
        let (g, a, f, n) = (game.clone(), archive.clone(), folder.clone(), mod_name.clone());
        let prompt = self.install_prompt();
        let nexus_mod_id = entry.as_ref().and_then(|e| e.nexus.as_ref()).map(|n| n.mod_id);
        let outcome = tokio::task::spawn_blocking(move || {
            crate::install::pipeline::install(&crate::install::pipeline::InstallRequest {
                archive: &a,
                game: g.as_ref(),
                game_dir: &game_dir,
                staging_root: &staging,
                folder: &f,
                mod_name: &n,
                choices: None,
                file_list: None,
                unattended: false,
                prompt: prompt.as_deref(),
                nexus_mod_id,
            })
        })
        .await?;
        self.set_activity(None);
        let outcome = outcome.map_err(|e| self.archive_install_failed(e, entry.as_ref()))?;
        let (auto_enable, auto_deploy) = {
            let s = &self.snapshot().settings;
            (s.auto_enable, s.auto_deploy)
        };
        let mod_entry = crate::state::ModEntry {
            id: folder.clone(),
            name: mod_name.clone(),
            version: entry.as_ref().and_then(|e| e.version.clone()),
            mod_type: outcome.mod_type.clone(),
            enabled: auto_enable,
            installed_at: Utc::now(),
            archive_name: archive.file_name().map(|n| n.to_string_lossy().to_string()),
            archive_md5: entry.as_ref().and_then(|e| e.md5.clone()),
            archive_size: entry.as_ref().map(|e| e.size),
            nexus: entry.as_ref().and_then(|e| e.nexus.clone()),
            collection: None,
            tag: None,
            author: None,
            category: None,
            installer: outcome.installer.clone(),
            installer_choices: None,
            patches: None,
            file_list_hash: None,
            file_overrides: Vec::new(),
            rules: Vec::new(),
            attributes: outcome.attributes.clone(),
        };
        let from_nexus = mod_entry.nexus.is_some();
        self.mutate_persisted(|s| {
            s.game_state.mods.insert(folder.clone(), mod_entry);
            s.needs_deploy |= auto_enable && !auto_deploy;
        });
        // Upstream looks up every mod added (`retrieveModInfo`).
        if from_nexus {
            self.mod_installed_from_nexus(&folder);
        }
        if auto_enable && auto_deploy {
            self.deploy_now().await?;
        }
        self.notify(Level::Success, format!("Installed {mod_name}"));
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_install_is_work_until_it_ends_or_waits() {
        let mut s = Snapshot::default();
        assert!(!s.working());
        s.installs.push(CollectionInstall::new("abc", 1, Arc::default()));
        s.installs[0].stage = InstallStage::Installing;
        assert!(s.working());
        // It waits for the user to free space on a drive.
        s.installs[0].paused = Some("/".into());
        assert!(!s.working());
        s.installs[0].paused = None;
        for stage in [InstallStage::Added, InstallStage::Done, InstallStage::Failed, InstallStage::Cancelled] {
            s.installs[0].stage = stage;
            assert!(!s.working(), "{stage:?}");
        }
        s.activity = Some("Deploying mods…".into());
        assert!(s.working());
    }
}
