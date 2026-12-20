//! The engine side of where things are stored and of state safety: choosing
//! the deployment method, moving the staging and download folders, state
//! backups and restore, and refusing to deploy while the saved state could
//! not be read.
//!
//! Upstream: `mod_management/views/Settings.tsx` (staging folder, method),
//! `mod_management/eventHandlers.ts` (`onGameModeActivated`: the default
//! method, "Deployment method no longer supported"), `index.ts`
//! (`genUpdateModDeployment`: "Deployment not possible"),
//! `download_management/views/Settings.tsx` (download folder) and the
//! `recovery` extension (backups).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};

use crate::backups::{self, BackupInfo, BackupKind};
use crate::deploy::{self, DeployMethod, Unavailable};
use crate::engine::{Engine, Level};
use crate::games::GameSupport;
use crate::state::{DownloadIndex, GameState, Settings};
use crate::storage::{self, Transferred};

/// Saved state that could not be read. While one is open, deploy and purge
/// refuse: an empty state would make them remove every deployed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateProblem {
    Settings(String),
    Game { game: String, error: String },
}

impl StateProblem {
    pub fn error(&self) -> &str {
        match self {
            Self::Settings(e) | Self::Game { error: e, .. } => e,
        }
    }
}

/// A deployment method and why it can't be used here, if it can't.
#[derive(Debug, Clone)]
pub struct MethodView {
    pub method: DeployMethod,
    pub problem: Option<Unavailable>,
}

/// A folder move in progress (the modal with the progress bar).
#[derive(Debug, Clone)]
pub struct TransferView {
    pub title: String,
    pub file: Option<String>,
    pub fraction: f32,
}

/// Which program holds the data folder, for the lock message.
pub(crate) fn holder_name() -> String {
    let exe = std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_string()));
    match exe.as_deref() {
        Some("vortex-cli") => "vortex-cli".into(),
        _ => "Vortex RS".into(),
    }
}

impl Engine {
    // ----- state problems ---------------------------------------------------

    pub(crate) fn note_state_problem(&self, problem: StateProblem) {
        self.mutate(|s| {
            if !s.state_problems.contains(&problem) {
                s.state_problems.push(problem);
            }
        });
    }

    /// Is `game`'s state (or the settings) unreadable? Its state file is then
    /// never written over, and deploy and purge refuse.
    pub fn state_broken(&self, game: &str) -> bool {
        self.snapshot().state_problems.iter().any(|p| match p {
            StateProblem::Settings(_) => true,
            StateProblem::Game { game: g, .. } => g == game,
        })
    }

    /// Only the game's own state file is protected from being saved over
    /// (the settings have a `.corrupt` copy and are saved by many places).
    pub(crate) fn game_state_broken(&self, game: &str) -> bool {
        self.snapshot().state_problems.iter().any(|p| matches!(p, StateProblem::Game { game: g, .. } if g == game))
    }

    pub(crate) fn refuse_while_state_broken(&self, game: &str) -> Result<()> {
        let s = self.snapshot();
        let Some(problem) = s.state_problems.iter().find(|p| match p {
            StateProblem::Settings(_) => true,
            StateProblem::Game { game: g, .. } => g == game,
        }) else {
            return Ok(());
        };
        let what = match problem {
            StateProblem::Settings(_) => "the settings",
            StateProblem::Game { .. } => "this game's mod list",
        };
        tracing::warn!("deploy refused, {what} unreadable: {}", problem.error());
        bail!(
            "Vortex RS won't deploy or purge: {what} could not be read when it started. Restore a backup \
             in Settings → Workarounds, or rebuild the list there."
        )
    }

    /// Load `id`'s state for the engine. A file that can't be read becomes a
    /// [`StateProblem`] (and an empty list on screen) instead of a silent
    /// "no mods". A game managed for the first time gets the suggested
    /// staging folder when that option is on.
    pub(crate) fn load_game_state(&self, id: &str, game_dir: Option<&Path>) -> GameState {
        let first_time = !self.paths.game_state(id).exists();
        if first_time {
            self.suggest_staging_for_new_game(id, game_dir);
        }
        match GameState::try_load(&self.paths, id) {
            Ok(s) => {
                self.mutate(|snap| snap.state_problems.retain(|p| !matches!(p, StateProblem::Game { game, .. } if game == id)));
                s
            }
            Err(e) => {
                self.note_state_problem(StateProblem::Game { game: id.to_string(), error: format!("{e:#}") });
                self.notify(Level::Error, "Data corrupted: this game's mod list can't be read. See Settings → Workarounds.");
                let mut s = GameState::default();
                s.ensure_profiles();
                s
            }
        }
    }

    fn suggest_staging_for_new_game(&self, id: &str, game_dir: Option<&Path>) {
        let s = self.snapshot().settings.clone();
        let Some(dir) = game_dir else { return };
        if !s.suggest_staging_path || s.staging_folders.contains_key(id) {
            return;
        }
        let default = self.paths.default_staging(id);
        if std::fs::read_dir(&default).is_ok_and(|mut d| d.next().is_some()) {
            return;
        }
        let suggestion = storage::suggest_staging(dir, &self.paths.root);
        if suggestion == storage::default_staging_pattern() {
            return;
        }
        tracing::info!(game = id, suggestion, "using the suggested staging folder");
        let _ = self.update_settings(|s| {
            s.staging_folders.insert(id.to_string(), suggestion);
        });
    }

    /// "Continue" in the settings problem dialog: keep the defaults.
    pub fn continue_with_default_settings(&self) {
        self.mutate(|s| s.state_problems.retain(|p| !matches!(p, StateProblem::Settings(_))));
        let _ = self.snapshot().settings.save(&self.paths);
    }

    // ----- deployment method --------------------------------------------------

    /// Work out which methods work for the active game (Settings → Mods).
    pub fn refresh_deploy_methods(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let Some(game) = this.game() else { return Ok(()) };
            let Some(game_dir) = this.game_dir() else {
                this.mutate(|s| s.deploy_methods.clear());
                return Ok(());
            };
            this.method_statuses(game, game_dir).await?;
            Ok(())
        });
    }

    async fn method_statuses(self: &Arc<Self>, game: Arc<dyn GameSupport>, game_dir: PathBuf) -> Result<Vec<MethodView>> {
        let staging = self.paths.staging(game.id());
        let views = tokio::task::spawn_blocking(move || {
            deploy::method_statuses(game.as_ref(), &game_dir, &staging)
                .into_iter()
                .map(|(method, problem)| MethodView { method, problem })
                .collect::<Vec<_>>()
        })
        .await?;
        self.mutate(|s| s.deploy_methods = views.clone());
        Ok(views)
    }

    /// The method a deploy uses now: the one set for the game while it
    /// works, else (none set yet) the one the last deployment used, else
    /// the first that works, which is then stored ("Using default
    /// deployment method"). Never a silent fallback.
    pub(crate) async fn deploy_method_now(self: &Arc<Self>, game: Arc<dyn GameSupport>, game_dir: PathBuf) -> Result<DeployMethod> {
        let configured = self.snapshot().settings.deploy_methods.get(game.id()).and_then(|id| DeployMethod::from_id(id));
        let views = self.method_statuses(game.clone(), game_dir).await?;
        let works = |m: DeployMethod| views.iter().any(|v| v.method == m && v.problem.is_none());
        if let Some(m) = configured {
            if works(m) {
                return Ok(m);
            }
            let p = views.iter().find(|v| v.method == m).and_then(|v| v.problem.clone());
            let (why, fix) = p.map(|p| (p.description, p.solution)).unwrap_or_else(|| ("unknown".into(), None));
            bail!(
                "Deployment not possible: Deployment method \"{}\" not available because: {why}{}",
                m.name(),
                fix.map(|f| format!(" {f}")).unwrap_or_default()
            );
        }
        let previous = deploy::read_manifest(&self.paths.deployment_manifest(game.id()))
            .ok()
            .flatten()
            .filter(|m| !m.files.is_empty())
            .map(|m| m.method);
        let chosen = previous.filter(|m| works(*m)).or_else(|| views.iter().find(|v| v.problem.is_none()).map(|v| v.method));
        match chosen {
            Some(m) => {
                self.update_settings(|s| {
                    s.deploy_methods.insert(game.id().to_string(), m.id().to_string());
                })?;
                self.notify(Level::Info, format!("Using default deployment method: {}", m.name()));
                Ok(m)
            }
            None => {
                let reasons: Vec<String> = views
                    .iter()
                    .filter_map(|v| v.problem.as_ref().map(|p| format!("{}: {}", v.method.name(), p.description)))
                    .collect();
                let fix = views.iter().find_map(|v| v.problem.as_ref().and_then(|p| p.solution.clone()));
                bail!(
                    "Deployment not possible: no deployment method is available for {} ({}).{}",
                    game.name(),
                    reasons.join("; "),
                    fix.map(|f| format!(" {f}")).unwrap_or_default()
                )
            }
        }
    }

    /// Settings → Mods → Deployment method → Apply: purge what the old
    /// method deployed, switch, and deploy again.
    pub fn set_deploy_method(self: &Arc<Self>, method: DeployMethod) {
        let this = self.clone();
        self.spawn(async move {
            {
                let _guard = this.deploy_lock.lock().await;
                this.refuse_while_running()?;
                let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
                this.refuse_while_state_broken(game.id())?;
                let game_dir = this.game_dir().ok_or_else(|| anyhow!("Game not discovered."))?;
                let views = this.method_statuses(game.clone(), game_dir).await?;
                if let Some(p) = views.iter().find(|v| v.method == method).and_then(|v| v.problem.clone()) {
                    bail!("Deployment method \"{}\" not available because: {}", method.name(), p.description);
                }
                let manifest_path = this.paths.deployment_manifest(game.id());
                let deployed = deploy::read_manifest(&manifest_path)?.filter(|m| !m.files.is_empty());
                if let Some(m) = deployed.filter(|m| m.method != method) {
                    this.set_activity(Some(format!("Purging what {} deployed…", m.method.name())));
                    let r = tokio::task::spawn_blocking(move || deploy::purge(&manifest_path)).await;
                    this.set_activity(None);
                    let r = r??;
                    for w in &r.warnings {
                        tracing::warn!("purge: {w}");
                    }
                    if !r.warnings.is_empty() {
                        this.notify(Level::Warning, format!("{} files were left in place (see the log)", r.warnings.len()));
                    }
                }
                this.update_settings(|s| {
                    s.deploy_methods.insert(game.id().to_string(), method.id().to_string());
                })?;
                this.mutate(|s| s.needs_deploy = true);
            }
            this.notify(Level::Info, format!("Deployment method: {}", method.name()));
            this.deploy_now().await?;
            Ok(())
        });
    }

    // ----- staging folder -------------------------------------------------------

    fn set_transfer(&self, title: &str, file: Option<String>, fraction: f32) {
        self.mutate(|s| s.transfer = Some(TransferView { title: title.to_string(), file, fraction }));
    }

    /// A closure reporting folder-move progress at most every 100 ms.
    fn transfer_progress(self: &Arc<Self>, title: &'static str) -> impl Fn(u64, u64, &Path) + Send + 'static {
        let this = self.clone();
        let last = parking_lot::Mutex::new(Instant::now() - Duration::from_secs(1));
        move |done, total, file| {
            let mut l = last.lock();
            if l.elapsed() >= Duration::from_millis(100) || done >= total {
                *l = Instant::now();
                let name = file.file_name().map(|n| n.to_string_lossy().to_string());
                this.set_transfer(title, name, done as f32 / total.max(1) as f32);
            }
        }
    }

    fn refuse_while_busy(&self) -> Result<()> {
        let s = self.snapshot();
        if s.installs.iter().any(|i| i.stage.is_running()) || s.deploying {
            bail!("Wait until the running install or deployment is done, then try again.");
        }
        Ok(())
    }

    /// Settings → Mods → Mod Staging Folder → Apply (upstream `applyPaths`):
    /// check the new folder, purge, move the staging folder there with
    /// progress, store the pattern and deploy again. `reinitialize`: the
    /// current folder is missing and the user agreed to start an empty one.
    pub fn change_staging_folder(self: &Arc<Self>, pattern: String, reinitialize: bool) {
        let this = self.clone();
        self.spawn(async move {
            let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
            let id = game.id().to_string();
            let game_dir = this.game_dir();
            if game_dir.is_none() {
                bail!("Not discovered: the active game is not discovered correctly.");
            }
            let pattern = pattern.trim().to_string();
            let old = this.paths.staging(&id);
            let new = storage::resolve_pattern(&pattern, Some(&id), &this.paths.root);
            let store = |this: &Arc<Engine>| {
                this.update_settings(|s| {
                    if pattern.is_empty() || pattern == storage::default_staging_pattern() {
                        s.staging_folders.remove(&id);
                    } else {
                        s.staging_folders.insert(id.clone(), pattern.clone());
                    }
                })
            };
            // The same folder written another way ({game} spelled out): just store it.
            if storage::is_child_or_same(&old, &new) && storage::is_child_or_same(&new, &old) {
                store(&this)?;
                return Ok(());
            }
            storage::check_staging_move(&old, &new, game_dir.as_deref(), &this.paths.downloads(&id))
                .map_err(|e| anyhow!("Invalid path selected: {e}"))?;
            storage::check_target_empty(&new, storage::STAGING_DIR_TAG).map_err(|e| anyhow!("Invalid Destination: {e}"))?;
            if !old.is_dir() && !reinitialize {
                bail!("Missing staging folder: Vortex RS is unable to find your current mods staging folder {}.", old.display());
            }
            this.refuse_while_busy()?;
            if !old.is_dir() {
                // "Reinitialize": start an empty folder there. Nothing is
                // purged: what is deployed may be the only copy left.
                let _guard = this.deploy_lock.lock().await;
                std::fs::create_dir_all(&new)?;
                let _ = storage::write_tag(&new, storage::STAGING_DIR_TAG, Some(&id));
                store(&this)?;
                this.refresh_deploy_methods();
                this.notify(Level::Success, format!("New mod staging folder: {}", new.display()));
                return Ok(());
            }
            let moved: Result<()> = async {
                let _guard = this.deploy_lock.lock().await;
                this.refuse_while_running()?;
                this.refuse_while_state_broken(&id)?;
                this.flush();
                this.set_transfer("Purging previous deployment", None, 0.0);
                let manifest = this.paths.deployment_manifest(&id);
                let m = manifest.clone();
                let purged = tokio::task::spawn_blocking(move || deploy::purge(&m))
                    .await
                    .map_err(|e| anyhow!("{e}"))
                    .and_then(|r| r)
                    .map_err(|e| e.context("Failed to purge previous deployment"))?;
                for w in &purged.warnings {
                    tracing::warn!("purge: {w}");
                }
                // A file still deployed would point at (or, moved, belong in)
                // the old folder: don't move it out from under it.
                let left = deploy::read_manifest(&manifest)?.map(|m| m.files.len()).unwrap_or(0);
                if left > 0 {
                    bail!(
                        "{left} deployed files could not be removed (in use?), so the staging folder was not moved. \
                         Close the game and its tools, then try again."
                    );
                }
                this.set_transfer("Moving mod staging folder", None, 0.0);
                let progress = this.transfer_progress("Moving mod staging folder");
                let (from, to) = (old.clone(), new.clone());
                let outcome = tokio::task::spawn_blocking(move || storage::transfer_dir(&from, &to, &progress))
                    .await
                    .map_err(|e| anyhow!("{e}"))
                    .and_then(|r| r)
                    .map_err(|e| e.context("Failed to move directories"))?;
                let _ = storage::write_tag(&new, storage::STAGING_DIR_TAG, Some(&id));
                store(&this)?;
                if let Transferred::CleanupFailed(e) = &outcome {
                    this.notify(
                        Level::Warning,
                        format!(
                            "Cleanup failed: the mods staging folder has been copied successfully to your chosen \
                             destination! Clean-up of the old staging folder has been cancelled ({e}). Old staging \
                             folder: {}",
                            old.display()
                        ),
                    );
                }
                Ok(())
            }
            .await;
            this.mutate(|s| s.transfer = None);
            // Put the mods back, from wherever the staging folder is now.
            this.mutate(|s| s.needs_deploy = true);
            this.refresh_deploy_methods();
            let redeploy = this.deploy_now().await;
            moved?;
            this.notify(Level::Success, format!("Mod staging folder moved to {}", new.display()));
            redeploy.map(|_| ())
        });
    }

    // ----- download folder ------------------------------------------------------

    /// Settings → Downloads → Downloads Folder → Apply: move every game's
    /// downloads there with progress and point the download lists at them.
    pub fn change_download_folder(self: &Arc<Self>, pattern: String) {
        let this = self.clone();
        self.spawn(async move {
            let pattern = pattern.trim().to_string();
            let old = this.paths.downloads_base();
            let new = storage::resolve_pattern(&pattern, None, &this.paths.root);
            let store = |this: &Arc<Engine>| {
                this.update_settings(|s| {
                    s.download_folder = (!pattern.is_empty() && pattern != storage::default_downloads_pattern()).then(|| pattern.clone());
                })
            };
            if storage::is_child_or_same(&old, &new) && storage::is_child_or_same(&new, &old) {
                store(&this)?;
                return Ok(());
            }
            storage::check_downloads_move(&old, &new).map_err(|e| anyhow!("Invalid path selected: {e}"))?;
            storage::check_target_empty(&new, storage::DOWNLOADS_DIR_TAG).map_err(|e| anyhow!("Invalid Destination: {e}"))?;
            if !this.snapshot().active_downloads.is_empty() {
                bail!("Wait until the downloads are done, then try again.");
            }
            this.refuse_while_busy()?;
            this.flush();
            this.set_transfer("Moving download folder", None, 0.0);
            let progress = this.transfer_progress("Moving download folder");
            let (from, to) = (old.clone(), new.clone());
            let result = tokio::task::spawn_blocking(move || storage::transfer_dir(&from, &to, &progress)).await;
            this.mutate(|s| s.transfer = None);
            let outcome = result.map_err(|e| anyhow!("{e}"))?.map_err(|e| e.context("Failed to move directories"))?;
            let _ = storage::write_tag(&new, storage::DOWNLOADS_DIR_TAG, None);
            store(&this)?;
            let fixed = repoint_download_lists(&new, &old);
            tracing::info!(entries = fixed, "download lists repointed to {}", new.display());
            if let Some(game) = this.game() {
                let downloads = DownloadIndex::load(&this.paths, game.id());
                this.mutate(|s| s.downloads = downloads);
            }
            if let Transferred::CleanupFailed(e) = outcome {
                this.notify(
                    Level::Warning,
                    format!(
                        "Cleanup failed: the downloads folder has been copied successfully to your chosen destination! \
                         Clean-up of the old downloads folder has been cancelled ({e}). Old downloads folder: {}",
                        old.display()
                    ),
                );
            }
            this.notify(Level::Success, format!("Download folder moved to {}", new.display()));
            Ok(())
        });
    }

    // ----- backups --------------------------------------------------------------

    /// Settings → Workarounds → Create Backup (or the hourly one).
    pub fn create_backup(self: &Arc<Self>, kind: BackupKind) {
        let this = self.clone();
        self.spawn(async move {
            this.flush();
            let paths = this.paths.clone();
            let path = tokio::task::spawn_blocking(move || backups::create(&paths, kind)).await??;
            if kind == BackupKind::Manual {
                // Upstream `recovery`: "Save copy" puts a copy where the user picks.
                let save = crate::engine::NoteAction { label: "Save copy".into(), command: crate::engine::NoteCommand::SaveBackupCopy(path) };
                this.send_note(crate::notifications::Note::new(Level::Success, "Backup created").display(Duration::from_secs(4)).actions(vec![save]));
            }
            Ok(())
        });
    }

    /// The backups there are, newest first (reads a few files).
    pub fn list_backups(&self) -> Vec<BackupInfo> {
        backups::list(&self.paths)
    }

    /// Restore the backup at `path`: settings and mod lists go back to then
    /// (mods and files on disk are not touched), and the problems they had
    /// are cleared.
    pub fn restore_backup(self: &Arc<Self>, path: PathBuf) {
        let this = self.clone();
        self.spawn(async move {
            this.refuse_while_busy()?;
            let _guard = this.deploy_lock.lock().await;
            let backup = {
                let p = path.clone();
                tokio::task::spawn_blocking(move || backups::read(&p)).await??
            };
            let keep_locations = !this.snapshot().state_problems.iter().any(|p| matches!(p, StateProblem::Settings(_)));
            this.flush();
            this.restoring.store(true, Ordering::Release);
            let result = {
                let (paths, b) = (this.paths.clone(), backup.clone());
                tokio::task::spawn_blocking(move || backups::restore(&paths, &b, keep_locations)).await
            };
            let result = match result {
                Ok(r) => r,
                Err(e) => Err(anyhow!("{e}")),
            };
            if let Err(e) = result {
                this.restoring.store(false, Ordering::Release);
                return Err(e.context("Failed to restore the backup"));
            }
            let settings = Settings::try_load(&this.paths).unwrap_or_default();
            storage::apply_settings(&this.paths, &settings);
            this.dirty.store(false, Ordering::Release);
            this.mutate(|s| {
                s.settings = settings;
                s.state_problems.clear();
            });
            this.parked.lock().clear();
            this.restoring.store(false, Ordering::Release);
            let active = this.snapshot().settings.active_game.clone();
            if let Some(id) = active {
                this.activate_game(&id);
            }
            this.mutate(|s| s.needs_deploy = true);
            tracing::info!("replaced state kept in {}", backups::backup_dir(&this.paths).join("before_restore").display());
            this.notify(
                Level::Success,
                format!(
                    "Restored the state from {}. Check your mods, then deploy.",
                    backup.created.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")
                ),
            );
            Ok(())
        });
    }

    /// No backup to restore: rebuild the active game's mod list from its
    /// staging folder, enabling what the last deployment deployed.
    pub fn rebuild_game_state(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let _guard = this.deploy_lock.lock().await;
            let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
            let id = game.id().to_string();
            let staging = this.paths.staging(&id);
            let manifest = deploy::read_manifest(&this.paths.deployment_manifest(&id)).ok().flatten();
            let game_dir = this.game_dir();
            let g = game.clone();
            let state = tokio::task::spawn_blocking(move || backups::rebuild_from_staging(g.as_ref(), game_dir.as_deref(), &staging, manifest.as_ref()))
                .await??;
            let path = this.paths.game_state(&id);
            if path.is_file() {
                let _ = std::fs::copy(&path, path.with_extension("json.corrupt"));
            }
            state.save(&this.paths, &id)?;
            let n = state.mods.len();
            this.mutate(|s| {
                s.state_problems.retain(|p| !matches!(p, StateProblem::Game { game, .. } if *game == id));
                s.game_state = state;
            });
            this.notify(
                Level::Success,
                format!("Rebuilt the mod list from the staging folder: {n} mods. Names, versions, rules and collections are not known any more."),
            );
            Ok(())
        });
    }

    /// The startup backup now, then an hourly one while running. Skipped
    /// while state problems are open (a backup never takes a broken state).
    pub(crate) fn start_backups(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            if this.snapshot().state_problems.is_empty() {
                let paths = this.paths.clone();
                if let Err(e) = tokio::task::spawn_blocking(move || backups::create(&paths, BackupKind::Startup)).await? {
                    tracing::warn!("startup backup: {e:#}");
                }
            }
            loop {
                tokio::time::sleep(Duration::from_secs(60 * 60)).await;
                if !this.snapshot().state_problems.is_empty() {
                    continue;
                }
                this.flush();
                let paths = this.paths.clone();
                if let Err(e) = tokio::task::spawn_blocking(move || backups::create(&paths, BackupKind::Hourly)).await? {
                    this.notify(Level::Error, format!("Failed to create state backup: {e:#}"));
                }
            }
        });
    }
}

/// Point every download list under `new_base` at the files' new place.
/// Returns how many entries changed.
fn repoint_download_lists(new_base: &Path, old_base: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(new_base) else { return 0 };
    let mut changed = 0;
    for e in rd.flatten() {
        let list = e.path().join("downloads.json");
        let Ok(Some(mut index)) = crate::fsops::read_json::<DownloadIndex>(&list) else { continue };
        let mut n = 0;
        for d in index.files.values_mut() {
            if let Ok(rest) = d.path.strip_prefix(old_base) {
                d.path = new_base.join(rest);
                n += 1;
            }
        }
        if n > 0 && crate::fsops::write_json_atomic(&list, &index).is_ok() {
            changed += n;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{DownloadEntry, DownloadOrigin};

    #[test]
    fn download_lists_follow_the_move() {
        let dir = tempfile::tempdir().unwrap();
        let (old, new) = (dir.path().join("old"), dir.path().join("new"));
        let mut index = DownloadIndex::default();
        for (id, path) in [("own", old.join("g/a.zip")), ("vortex", dir.path().join("vortex/b.zip"))] {
            index.files.insert(
                id.into(),
                DownloadEntry {
                    id: id.into(),
                    file_name: "x".into(),
                    path,
                    size: 1,
                    md5: None,
                    nexus: None,
                    origin: if id == "own" { DownloadOrigin::Own } else { DownloadOrigin::Vortex },
                    finished_at: chrono::Utc::now(),
                    name: None,
                    version: None,
                },
            );
        }
        crate::fsops::write_json_atomic(&new.join("g/downloads.json"), &index).unwrap();
        assert_eq!(repoint_download_lists(&new, &old), 1);
        let back: DownloadIndex = crate::fsops::read_json(&new.join("g/downloads.json")).unwrap().unwrap();
        assert_eq!(back.files["own"].path, new.join("g/a.zip"));
        assert_eq!(back.files["vortex"].path, dir.path().join("vortex/b.zip"), "Vortex's own folder is not ours");
    }

    fn wait_until(what: &str, mut f: impl FnMut() -> bool) {
        let start = Instant::now();
        while !f() {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// A fake Cyberpunk folder and a data folder whose settings point there.
    fn fake_install(tmp: &Path) -> (crate::state::AppPaths, PathBuf) {
        let root = tmp.join("data");
        let game_dir = tmp.join("game");
        std::fs::create_dir_all(game_dir.join("bin/x64")).unwrap();
        std::fs::write(game_dir.join("bin/x64/Cyberpunk2077.exe"), b"exe").unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let paths = crate::state::AppPaths { root };
        let mut settings = Settings { active_game: Some("cyberpunk2077".into()), reuse_vortex_downloads: false, ..Default::default() };
        settings.game_paths.insert("cyberpunk2077".into(), game_dir.clone());
        settings.save(&paths).unwrap();
        (paths, game_dir)
    }

    #[test]
    fn a_broken_state_blocks_deploy_until_restored() {
        let tmp = tempfile::tempdir().unwrap();
        let (paths, game_dir) = fake_install(tmp.path());
        // A good backup from earlier, then the state file breaks.
        let mut good = GameState::default();
        good.mods.insert("m1".into(), crate::state::ModEntry::new_for_test("m1"));
        good.ensure_profiles();
        good.save(&paths, "cyberpunk2077").unwrap();
        let staged = paths.staging("cyberpunk2077").join("m1/archive/pc/mod/a.archive");
        std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
        std::fs::write(&staged, b"mod").unwrap();
        backups::create(&paths, BackupKind::Manual).unwrap();
        let broken = b"{\"mods\": {\"m1\": {\"id\": \"m1\", \"na";
        std::fs::write(paths.game_state("cyberpunk2077"), broken).unwrap();

        let engine = Engine::with_paths(paths.clone()).unwrap();
        assert!(engine.state_broken("cyberpunk2077"));
        assert!(engine.snapshot().game_state.mods.is_empty());
        let e = engine.clone();
        let err = engine.block_on(async move { e.deploy_now().await }).unwrap_err();
        assert!(format!("{err:#}").contains("won't deploy or purge"), "{err:#}");
        // Changes in the meantime are never saved over the file.
        engine.mutate_persisted(|s| s.game_state.ensure_profiles());
        engine.flush();
        assert_eq!(std::fs::read(paths.game_state("cyberpunk2077")).unwrap(), broken);
        assert!(paths.game_state("cyberpunk2077").with_extension("json.corrupt").is_file());

        // One writer: a second program can't open this data folder.
        let second = Engine::with_paths(paths.clone()).err().expect("the data folder is locked");
        assert!(format!("{second:#}").contains("Only one program can change your mods at a time"), "{second:#}");

        engine.restore_backup(backups::backup_path(&paths, BackupKind::Manual));
        let start = Instant::now();
        while engine.state_broken("cyberpunk2077") || engine.snapshot().game_state.mods.len() != 1 {
            let notes: Vec<String> = engine.snapshot().notifications.iter().map(|n| n.text.clone()).collect();
            assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for the restore: {notes:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
        let e = engine.clone();
        let summary = engine.block_on(async move { e.deploy_now().await }).unwrap();
        assert_eq!(summary.report.linked, 1);
        assert_eq!(std::fs::read(game_dir.join("archive/pc/mod/a.archive")).unwrap(), b"mod");
        // The first deploy picked the method that works and remembered it.
        assert_eq!(engine.snapshot().settings.deploy_methods["cyberpunk2077"], "hardlink_activator");
    }

    #[test]
    fn the_staging_folder_moves_and_mods_follow() {
        let tmp = tempfile::tempdir().unwrap();
        let (paths, game_dir) = fake_install(tmp.path());
        let mut state = GameState::default();
        state.mods.insert("m1".into(), crate::state::ModEntry::new_for_test("m1"));
        state.ensure_profiles();
        state.save(&paths, "cyberpunk2077").unwrap();
        let staged = paths.staging("cyberpunk2077").join("m1/archive/pc/mod/a.archive");
        std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
        std::fs::write(&staged, b"mod").unwrap();
        let engine = Engine::with_paths(paths.clone()).unwrap();
        let e = engine.clone();
        engine.block_on(async move { e.deploy_now().await }).unwrap();

        let target = tmp.path().join("Mods Elsewhere");
        engine.change_staging_folder(target.join("{game}").display().to_string(), false);
        let new = target.join("cyberpunk2077");
        wait_until("the move", || engine.snapshot().notifications.iter().any(|n| n.text.contains("Mod staging folder moved")));
        assert_eq!(paths.staging("cyberpunk2077"), new);
        assert!(new.join("m1/archive/pc/mod/a.archive").is_file());
        assert!(new.join(storage::STAGING_DIR_TAG).is_file());
        assert!(!staged.exists(), "moved, not copied");
        // Redeployed from the new place.
        let deployed = game_dir.join("archive/pc/mod/a.archive");
        wait_until("the redeploy", || {
            deploy::read_manifest(&paths.deployment_manifest("cyberpunk2077"))
                .ok()
                .flatten()
                .is_some_and(|m| m.files.get(&deployed).is_some_and(|f| f.source.starts_with(&new)))
        });
        assert!(same_file::is_same_file(&deployed, new.join("m1/archive/pc/mod/a.archive")).unwrap());

        // Into a folder that holds other files: refused, nothing moves.
        let full = tmp.path().join("full");
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join("stuff.txt"), b"x").unwrap();
        engine.change_staging_folder(full.display().to_string(), false);
        wait_until("the refusal", || engine.snapshot().notifications.iter().any(|n| n.text.contains("Invalid Destination")));
        assert_eq!(paths.staging("cyberpunk2077"), new);
    }
}
