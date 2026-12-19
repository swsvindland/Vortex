//! The download queue: downloads that have not finished, kept across
//! restarts (port of `download_management`: `DownloadManager`'s queue with
//! pause and resume, resuming interrupted downloads on start, the Downloads
//! page actions, and importing dropped archives and links).
//!
//! A download lives in `DownloadIndex::queue` from the moment it is asked for
//! until it finished, then moves to `DownloadIndex::files` under the same id.
//! Its bytes go to a partial file in the download folder; the checkpoint of
//! how far each chunk got is saved with the index, so after a restart it
//! continues where it stopped (upstream `DownloadCheckpoint`).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use chrono::Utc;

use crate::download::{Cancelled, Paused, Progress};
use crate::engine::{ActiveDownload, Engine, Level, NoteAction, NoteCommand};
use crate::question::Question;
use crate::state::{AfterDownload, DownloadEntry, DownloadIndex, DownloadOrigin, DownloadSource, QueueState, QueuedDownload};

/// A download to start (upstream `start-download`).
#[derive(Debug, Clone)]
pub struct DownloadRequest {
    /// Display name.
    pub name: String,
    pub source: DownloadSource,
    /// File name to use when the server gives none.
    pub file_name_hint: Option<String>,
    pub version: Option<String>,
    pub collection: Option<String>,
    pub then: AfterDownload,
}

const LINK_EXPIRED: &str = "Sorry, the download link is no longer valid. Please restart the download.";

/// Why a download failed, in upstream's words where it has them
/// (`DownloadView.tsx` resume errors).
pub fn fail_cause(e: &anyhow::Error) -> String {
    for cause in e.chain() {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            // ENOSPC, ERROR_DISK_FULL, ERROR_HANDLE_DISK_FULL
            if io.kind() == std::io::ErrorKind::StorageFull || matches!(io.raw_os_error(), Some(28 | 39 | 112)) {
                return "The disk is full".into();
            }
            if io.kind() == std::io::ErrorKind::ConnectionReset {
                return "Server closed the connection, please check your internet connection".into();
            }
            if io.kind() == std::io::ErrorKind::TimedOut {
                return "Connection timed out, please check your internet connection".into();
            }
        }
        if let Some(r) = cause.downcast_ref::<reqwest::Error>() {
            if r.is_timeout() {
                return "Connection timed out, please check your internet connection".into();
            }
            if r.status().is_some_and(|s| matches!(s.as_u16(), 403 | 410)) {
                return LINK_EXPIRED.into();
            }
        }
    }
    let text = format!("{e:#}");
    if text.contains("HTTP 403") || text.contains("HTTP 410") {
        return LINK_EXPIRED.into();
    }
    text
}

/// What a row of the Downloads page shows for a download that has not finished.
pub fn state_label(q: &QueuedDownload, running: bool) -> &'static str {
    match q.state {
        _ if running && q.state != QueueState::Downloading => "Pending",
        QueueState::Pending => "Pending",
        QueueState::Downloading if running => "Downloading",
        // Stopped with the app: continues on the next start.
        QueueState::Downloading => "Interrupted",
        QueueState::Paused => "Paused",
        QueueState::Failed => "Failed",
    }
}

impl Engine {
    /// Change the download index of `game_id`, the active game's in memory
    /// or another game's on disk (a download outlives switching games).
    pub(crate) fn update_download_index<R>(&self, game_id: &str, f: impl FnOnce(&mut DownloadIndex) -> R) -> R {
        let active = self.snapshot().game.as_ref().is_some_and(|g| g.id == game_id);
        if active {
            return self.mutate_persisted(|s| f(&mut s.downloads));
        }
        let mut index = DownloadIndex::load(&self.paths, game_id);
        let r = f(&mut index);
        if let Err(e) = index.save(&self.paths, game_id) {
            tracing::error!(error = %e, game = game_id, "saving download index");
        }
        r
    }

    fn queued(&self, game_id: &str, id: &str) -> Option<QueuedDownload> {
        self.update_download_index(game_id, |d| d.queue.get(id).cloned())
    }

    fn set_note(&self, id: &str, note: Option<String>) {
        self.mutate(|s| {
            if let Some(q) = s.downloads.queue.get_mut(id) {
                q.note = note;
            }
        });
    }

    /// Add a download to the queue, or find the unfinished one of the same
    /// file (it continues from where that one got). Returns its id.
    pub fn enqueue_download(&self, req: DownloadRequest) -> Result<String> {
        if self.game().is_none() {
            bail!("no game selected");
        }
        Ok(self.mutate_persisted(|s| {
            if let Some(q) = s.downloads.queue.values_mut().find(|q| q.source == req.source) {
                if q.then == AfterDownload::Keep {
                    q.then = req.then.clone();
                }
                if q.collection.is_none() {
                    q.collection = req.collection.clone();
                }
                return q.id.clone();
            }
            let id = uuid::Uuid::new_v4().simple().to_string();
            s.downloads.queue.insert(
                id.clone(),
                QueuedDownload {
                    id: id.clone(),
                    name: req.name,
                    source: req.source,
                    state: QueueState::Pending,
                    started_at: Utc::now(),
                    part: PathBuf::from(format!("__vortex_tmp_{id}")),
                    checkpoint: None,
                    received: 0,
                    size: None,
                    fail_cause: None,
                    file_name_hint: req.file_name_hint,
                    version: req.version,
                    collection: req.collection,
                    then: req.then,
                    note: None,
                },
            );
            id
        }))
    }

    /// Show a queued download as running and hand out its progress; `None`
    /// when it already runs or is not queued.
    pub(crate) fn begin_fetch(&self, id: &str) -> Option<Arc<Progress>> {
        self.mutate_persisted(|s| {
            if s.active_downloads.iter().any(|d| d.id == id) {
                return None;
            }
            let q = s.downloads.queue.get_mut(id)?;
            q.state = QueueState::Pending;
            q.fail_cause = None;
            let progress = Arc::new(Progress::resuming(q.checkpoint.clone()));
            s.active_downloads.push(ActiveDownload {
                id: id.to_string(),
                name: q.name.clone(),
                progress: progress.clone(),
                started: Instant::now(),
                collection: q.collection.clone(),
            });
            Some(progress)
        })
    }

    /// Start or continue a queued download in the background (upstream
    /// "Resume" and "Retry"). Free accounts are sent to the website for a
    /// Nexus Mods file, as the link has to come from there.
    pub fn resume_download(self: &Arc<Self>, id: &str) {
        self.start_queued(id, None, true);
    }

    pub(crate) fn start_queued(self: &Arc<Self>, id: &str, auth: Option<(String, i64)>, interactive: bool) {
        let Some(progress) = self.begin_fetch(id) else { return };
        let Some(game) = self.game() else { return };
        let (this, id, game_id) = (self.clone(), id.to_string(), game.id().to_string());
        self.spawn(async move { this.run_download(&game_id, &id, progress, auth, interactive).await.map(|_| ()) });
    }

    /// Download a queued file to the end, then do what it was downloaded
    /// for. Pausing and cancelling end it without an error.
    pub(crate) async fn run_download(
        self: &Arc<Self>,
        game_id: &str,
        id: &str,
        progress: Arc<Progress>,
        auth: Option<(String, i64)>,
        interactive: bool,
    ) -> Result<Option<String>> {
        let result = self.download_queued(game_id, id, &progress, auth, interactive).await;
        let (entry, then) = match result {
            Ok(r) => r,
            Err(e) => {
                self.record_stop(game_id, id, &progress, &e);
                if e.is::<Paused>() || e.is::<Cancelled>() {
                    return Ok(None);
                }
                let name = self.queued(game_id, id).map(|q| q.name).unwrap_or_default();
                return Err(anyhow!("Download failed: {name}: {}", fail_cause(&e)));
            }
        };
        match then {
            AfterDownload::Keep => {
                self.notify(Level::Success, format!("Download finished: {}", entry.file_name));
                Ok(None)
            }
            AfterDownload::Install => self.install_download(&entry.id).await,
            AfterDownload::Update { mod_id } => self.install_mod_update(&entry.id, &mod_id).await,
        }
    }

    async fn download_queued(
        self: &Arc<Self>,
        game_id: &str,
        id: &str,
        progress: &Arc<Progress>,
        auth: Option<(String, i64)>,
        interactive: bool,
    ) -> Result<(DownloadEntry, AfterDownload)> {
        let q = self.queued(game_id, id).ok_or_else(|| anyhow!("the download is no longer queued"))?;
        let urls = match &q.source {
            DownloadSource::Direct { urls } => urls.clone(),
            DownloadSource::Nexus { domain, mod_id, file_id } => {
                match self.nexus_urls(id, domain, *mod_id, *file_id, auth, interactive, progress).await? {
                    Some(urls) => urls,
                    // A free account and nobody to send to the website: wait for "Resume".
                    None => bail!(Paused),
                }
            }
        };
        let _slot = self.download_slot(progress).await?;
        let entry = self.fetch(game_id, id, &urls, progress).await?;
        Ok((entry, q.then))
    }

    /// Links for a Nexus Mods file. Premium accounts ask the API; free ones
    /// get them from the website's "Slow download" button, which comes back
    /// as an nxm link (`None` when that can't be asked for now).
    #[allow(clippy::too_many_arguments)]
    async fn nexus_urls(
        self: &Arc<Self>,
        id: &str,
        domain: &str,
        mod_id: u64,
        file_id: u64,
        auth: Option<(String, i64)>,
        interactive: bool,
        progress: &Progress,
    ) -> Result<Option<Vec<String>>> {
        if auth.is_some() {
            return self.links_for(domain, mod_id, file_id, auth).await;
        }
        match self.known_premium().await {
            None => bail!("You are not logged in to Nexus Mods!"),
            Some(true) => self.links_for(domain, mod_id, file_id, None).await,
            Some(false) if !interactive => Ok(None),
            Some(false) => {
                let _manual = self.manual_sem.clone().acquire_owned().await?;
                progress.check()?;
                let (tx, mut rx) = tokio::sync::oneshot::channel();
                self.nxm_waiters.lock().insert((mod_id, file_id), tx);
                self.set_note(id, Some("Click \"Slow download\" on the page that just opened".into()));
                let page = crate::nexus::NexusClient::file_page_url(domain, mod_id, file_id);
                let _ = crate::ipc::open_url(&page);
                let started = Instant::now();
                let auth = loop {
                    tokio::select! {
                        r = &mut rx => break r.map_err(|_| anyhow!("download cancelled")),
                        _ = tokio::time::sleep(Duration::from_millis(250)) => {
                            if let Err(e) = progress.check() {
                                break Err(e);
                            }
                            if started.elapsed() > Duration::from_secs(20 * 60) {
                                break Err(anyhow!("timed out waiting for the website download; open {page}"));
                            }
                        }
                    }
                };
                self.nxm_waiters.lock().remove(&(mod_id, file_id));
                self.set_note(id, None);
                self.links_for(domain, mod_id, file_id, Some(auth?)).await
            }
        }
    }

    async fn links_for(&self, domain: &str, mod_id: u64, file_id: u64, auth: Option<(String, i64)>) -> Result<Option<Vec<String>>> {
        let key = auth.as_ref().map(|(k, e)| (k.as_str(), *e));
        let links = self.nexus.download_links(domain, mod_id, file_id, key).await?;
        Ok(Some(links.into_iter().map(|l| l.uri).collect()))
    }

    /// Whether the account is premium, once the login check is done
    /// (`None`: not logged in).
    async fn known_premium(&self) -> Option<bool> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            {
                let s = self.snapshot();
                if let Some(u) = &s.user {
                    return Some(u.is_premium);
                }
                if !self.nexus.has_api_key() || (s.login_error.is_some() && !s.logging_in) {
                    return None;
                }
            }
            if Instant::now() > deadline {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }

    /// Wait for a free download slot; pausing or cancelling stops the wait.
    async fn download_slot(&self, progress: &Progress) -> Result<tokio::sync::OwnedSemaphorePermit> {
        loop {
            progress.check()?;
            tokio::select! {
                p = self.dl_sem.clone().acquire_owned() => return Ok(p?),
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    }

    /// Download a queued file from `urls` (the caller holds a download slot)
    /// and file it with the finished downloads. When it stops early, the
    /// queue records why and how far it got.
    pub(crate) async fn fetch(self: &Arc<Self>, game_id: &str, id: &str, urls: &[String], progress: &Arc<Progress>) -> Result<DownloadEntry> {
        let result = self.fetch_inner(game_id, id, urls, progress).await;
        if let Err(e) = &result {
            self.record_stop(game_id, id, progress, e);
        }
        result
    }

    async fn fetch_inner(self: &Arc<Self>, game_id: &str, id: &str, urls: &[String], progress: &Arc<Progress>) -> Result<DownloadEntry> {
        let q = self.queued(game_id, id).ok_or_else(|| anyhow!("the download is no longer queued"))?;
        self.update_download_index(game_id, |d| {
            if let Some(q) = d.queue.get_mut(id) {
                q.state = QueueState::Downloading;
            }
        });
        let dest = self.paths.downloads(game_id);
        let done = self.downloader.download_to(urls, &dest, &dest.join(&q.part), q.file_name_hint.as_deref(), progress.clone()).await?;
        let (this, path) = (self.clone(), done.path.clone());
        let md5 = tokio::task::spawn_blocking(move || this.cached_md5(&path)).await??;
        let entry = DownloadEntry {
            id: id.to_string(),
            file_name: done.path.file_name().unwrap_or_default().to_string_lossy().to_string(),
            path: done.path.clone(),
            size: done.size,
            md5: Some(md5),
            nexus: q.source.nexus(),
            origin: DownloadOrigin::Own,
            finished_at: Utc::now(),
            name: Some(q.name.clone()),
            version: q.version.clone(),
        };
        self.update_download_index(game_id, |d| {
            d.queue.remove(id);
            if matches!(q.source, DownloadSource::Direct { .. }) {
                d.sources.insert(id.to_string(), q.source.clone());
            }
            d.files.insert(id.to_string(), entry.clone());
        });
        self.mutate(|s| s.active_downloads.retain(|d| d.id != id));
        Ok(entry)
    }

    /// A queued download stopped before it finished: paused (keeps its
    /// bytes), failed (keeps them too, "Retry" continues) or cancelled
    /// (gone, with its partial file).
    fn record_stop(&self, game_id: &str, id: &str, progress: &Progress, e: &anyhow::Error) {
        let cancelled = e.is::<Cancelled>() || progress.cancelled.load(Ordering::Relaxed);
        self.mutate(|s| s.active_downloads.retain(|d| d.id != id));
        let part = self.update_download_index(game_id, |d| {
            if cancelled {
                return d.queue.remove(id).map(|q| q.part);
            }
            if let Some(q) = d.queue.get_mut(id) {
                q.checkpoint = progress.checkpoint().or(q.checkpoint.take());
                q.received = progress.received.load(Ordering::Relaxed);
                q.size = Some(progress.total.load(Ordering::Relaxed)).filter(|s| *s > 0).or(q.size);
                q.note = None;
                if e.is::<Paused>() {
                    q.state = QueueState::Paused;
                    q.fail_cause = None;
                } else {
                    q.state = QueueState::Failed;
                    q.fail_cause = Some(fail_cause(e));
                }
            }
            None
        });
        if let Some(part) = part {
            let _ = std::fs::remove_file(self.paths.downloads(game_id).join(part));
        }
    }

    /// Copy the checkpoints of running downloads into the queue, so they are
    /// saved; `true` when there was any.
    pub(crate) fn sync_download_checkpoints(&self) -> bool {
        let running: Vec<(String, Arc<Progress>)> = {
            let s = self.snapshot();
            s.active_downloads
                .iter()
                .filter(|d| s.downloads.queue.contains_key(&d.id))
                .map(|d| (d.id.clone(), d.progress.clone()))
                .collect()
        };
        if running.is_empty() {
            return false;
        }
        self.mutate(|s| {
            for (id, progress) in running {
                if let Some(q) = s.downloads.queue.get_mut(&id) {
                    if let Some(cp) = progress.checkpoint() {
                        q.checkpoint = Some(cp);
                    }
                    q.received = progress.received.load(Ordering::Relaxed);
                    let total = progress.total.load(Ordering::Relaxed);
                    if total > 0 {
                        q.size = Some(total);
                    }
                }
            }
        });
        true
    }

    /// On start: downloads that were running when the app closed continue
    /// (upstream resumes those with a checkpoint). Collection downloads wait
    /// for their collection's install, free-account Nexus downloads for
    /// "Resume" (the link has to come from the website).
    pub(crate) fn resume_interrupted_downloads(self: &Arc<Self>) {
        let ids: Vec<String> = {
            let s = self.snapshot();
            s.downloads
                .queue
                .values()
                .filter(|q| matches!(q.state, QueueState::Pending | QueueState::Downloading))
                .filter(|q| !s.active_downloads.iter().any(|d| d.id == q.id))
                .map(|q| q.id.clone())
                .collect()
        };
        for id in ids {
            let collection = self.snapshot().downloads.queue.get(&id).and_then(|q| q.collection.clone());
            if collection.is_some() {
                self.mutate_persisted(|s| {
                    if let Some(q) = s.downloads.queue.get_mut(&id) {
                        q.state = QueueState::Paused;
                    }
                });
                continue;
            }
            self.start_queued(&id, None, false);
        }
    }

    /// Pause a running download; it keeps what it has (upstream "Pause").
    pub fn pause_download(&self, id: &str) {
        if let Some(d) = self.snapshot().active_downloads.iter().find(|d| d.id == id) {
            d.progress.pause();
        }
    }

    /// Stop and forget an unfinished download that is not running (paused or
    /// failed), with its partial file. `false` when there was none.
    pub(crate) fn drop_queued_download(&self, id: &str) -> bool {
        let part = self.mutate_persisted(|s| {
            let dir = s.game.as_ref().map(|g| self.paths.downloads(&g.id))?;
            s.downloads.queue.remove(id).map(|q| dir.join(q.part))
        });
        match part {
            Some(part) => {
                let _ = std::fs::remove_file(part);
                true
            }
            None => false,
        }
    }

    /// Delete finished downloads and their archives (upstream "Delete").
    /// Archives in upstream Vortex's download folder are only forgotten.
    pub fn delete_downloads(&self, ids: &[String]) -> Result<()> {
        let removed: Vec<DownloadEntry> = self.mutate_persisted(|s| {
            ids.iter()
                .filter_map(|id| {
                    s.downloads.sources.remove(id);
                    s.downloads.broken.remove(id);
                    s.downloads.files.remove(id)
                })
                .collect()
        });
        let mut failed = Vec::new();
        for d in removed {
            if d.origin == DownloadOrigin::Own
                && let Err(e) = std::fs::remove_file(&d.path)
                && e.kind() != std::io::ErrorKind::NotFound
            {
                failed.push(format!("{}: {e}", d.file_name));
            }
        }
        for id in ids {
            self.drop_queued_download(id);
        }
        if !failed.is_empty() {
            bail!("Some archives could not be deleted:\n{}", failed.join("\n"));
        }
        Ok(())
    }

    /// Ask, then delete (upstream "Confirm Deletion").
    pub fn confirm_delete_downloads(self: &Arc<Self>, ids: Vec<String>) {
        let this = self.clone();
        self.spawn(async move {
            let names: Vec<String> = {
                let s = this.snapshot();
                ids.iter()
                    .filter_map(|id| {
                        s.downloads.files.get(id).map(|d| d.file_name.clone()).or_else(|| s.downloads.queue.get(id).map(|q| q.name.clone()))
                    })
                    .collect()
            };
            let answer = this
                .ask(Question::new("Confirm Deletion", "Do you really want to delete this archive?", &["Cancel", "Delete"]).message(names))
                .await;
            if answer.is("Delete") {
                this.delete_downloads(&ids)?;
            }
            Ok(())
        });
    }

    /// Download a file again: a damaged archive, or a finished download
    /// whose file is gone (upstream "Delete & Redownload").
    pub fn redownload(self: &Arc<Self>, id: &str, then: AfterDownload) -> Result<()> {
        let (entry, source) = {
            let s = self.snapshot();
            let entry = s.downloads.files.get(id).cloned().ok_or_else(|| anyhow!("unknown download"))?;
            let source = entry
                .nexus
                .as_ref()
                .map(|n| DownloadSource::Nexus { domain: n.domain.clone(), mod_id: n.mod_id, file_id: n.file_id })
                .or_else(|| s.downloads.sources.get(id).cloned());
            (entry, source)
        };
        let Some(source) = source else { bail!("Vortex doesn't know where {} was downloaded from", entry.file_name) };
        self.delete_downloads(&[id.to_string()])?;
        let id = self.enqueue_download(DownloadRequest {
            name: entry.name.clone().unwrap_or_else(|| entry.file_name.clone()),
            source,
            file_name_hint: Some(entry.file_name.clone()),
            version: entry.version.clone(),
            collection: None,
            then,
        })?;
        self.start_queued(&id, None, true);
        Ok(())
    }

    // ----- adding downloads -------------------------------------------------

    /// Links and files dropped onto the app, or entered: archives are copied
    /// into the download folder (upstream `import-downloads`) and installed
    /// when `install`; links are downloaded; nxm links go to Nexus Mods.
    pub fn add_dropped(self: &Arc<Self>, paths: Vec<PathBuf>, install: bool) {
        let mut files = Vec::new();
        for p in paths {
            // Internet shortcuts dragged from a browser's address bar.
            let is_shortcut = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("url"));
            match is_shortcut.then(|| read_url_shortcut(&p)).flatten() {
                Some(url) => self.add_url(&url),
                None => files.push(p),
            }
        }
        if !files.is_empty() {
            let this = self.clone();
            self.spawn(async move { this.import_downloads(files, install).await.map(|_| ()) });
        }
    }

    /// A link entered or dropped: `nxm://` goes to Nexus Mods, anything else
    /// is downloaded (upstream opens other links in its browser first).
    pub fn add_url(self: &Arc<Self>, url: &str) {
        let url = url.trim();
        if url.to_ascii_lowercase().starts_with("nxm://") {
            self.handle_nxm(url);
            return;
        }
        let url = if url.contains("://") { url.to_string() } else { format!("https://{url}") };
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            self.notify(Level::Error, format!("Not a download link: {url}"));
            return;
        }
        let name = crate::download::url_file_name(&url).unwrap_or_else(|| url.clone());
        let req = DownloadRequest {
            name,
            source: DownloadSource::Direct { urls: vec![url] },
            file_name_hint: None,
            version: None,
            collection: None,
            then: AfterDownload::Keep,
        };
        match self.enqueue_download(req) {
            Ok(id) => self.start_queued(&id, None, true),
            Err(e) => self.notify(Level::Error, format!("{e:#}")),
        }
    }

    /// Copy archives into the download folder; installs them after when
    /// `install` (upstream: dropped onto the Mods page with "install after
    /// download" on). Returns the new download ids.
    pub async fn import_downloads(self: &Arc<Self>, paths: Vec<PathBuf>, install: bool) -> Result<Vec<String>> {
        let game = self.game().ok_or_else(|| anyhow!("Can't import downloads while no game is managed"))?;
        let dir = self.paths.downloads(game.id());
        std::fs::create_dir_all(&dir)?;
        let mut ids = Vec::new();
        for source in paths {
            match self.import_one(&source, &dir).await {
                Ok(Some(id)) => ids.push(id),
                Ok(None) => {}
                Err(e) => self.notify(Level::Warning, format!("Import Failed: {}: {e:#}", source.display())),
            }
        }
        if install {
            for id in &ids {
                let (this, id) = (self.clone(), id.clone());
                self.spawn(async move { this.install_download(&id).await.map(|_| ()) });
            }
        } else if !ids.is_empty() {
            let names: Vec<String> = {
                let s = self.snapshot();
                ids.iter().filter_map(|id| s.downloads.files.get(id).map(|d| d.file_name.clone())).collect()
            };
            let install_all = NoteAction { label: "Install All".into(), command: NoteCommand::InstallDownloads(ids.clone()) };
            self.notify_with(Level::Success, format!("File imported\n{}", names.join("\n")), vec![install_all]);
        }
        Ok(ids)
    }

    async fn import_one(self: &Arc<Self>, source: &Path, dir: &Path) -> Result<Option<String>> {
        let md = std::fs::metadata(source).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => anyhow!("File doesn't exist"),
            _ => anyhow!(e),
        })?;
        if md.is_dir() {
            bail!("folders can't be imported, drop an archive");
        }
        let file_name = source.file_name().ok_or_else(|| anyhow!("no file name"))?.to_string_lossy().to_string();
        if !crate::archive::is_archive_name(&file_name) {
            bail!("not an archive Vortex can install");
        }
        let dest = dir.join(&file_name);
        let same = std::fs::canonicalize(source).ok().zip(std::fs::canonicalize(&dest).ok()).is_some_and(|(a, b)| a == b);
        if dest.exists() && !same {
            let answer = self
                .ask(
                    Question::new("File exists", "This file already exists, do you want to replace it?", &["Cancel", "Replace"])
                        .message(vec![dest.display().to_string()]),
                )
                .await;
            if !answer.is("Replace") {
                return Ok(None);
            }
            // The old download of that file goes with it.
            let old: Vec<String> = self.snapshot().downloads.files.values().filter(|d| d.path == dest).map(|d| d.id.clone()).collect();
            self.delete_downloads(&old)?;
        }
        if !same {
            self.set_activity(Some(format!("Importing file {file_name}")));
            let (from, to) = (source.to_path_buf(), dest.clone());
            let copied = tokio::task::spawn_blocking(move || std::fs::copy(from, to)).await?;
            self.set_activity(None);
            copied?;
        }
        let existing = self.snapshot().downloads.files.values().find(|d| d.path == dest).map(|d| d.id.clone());
        if let Some(id) = existing {
            return Ok(Some(id));
        }
        let (this, path) = (self.clone(), dest.clone());
        let md5 = tokio::task::spawn_blocking(move || this.cached_md5(&path)).await??;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let entry = DownloadEntry {
            id: id.clone(),
            file_name,
            path: dest,
            size: md.len(),
            md5: Some(md5),
            nexus: None,
            origin: DownloadOrigin::Own,
            finished_at: Utc::now(),
            name: None,
            version: None,
        };
        self.mutate_persisted(|s| {
            s.downloads.files.insert(id.clone(), entry);
        });
        Ok(Some(id))
    }
}

/// The address in a Windows internet shortcut (`[InternetShortcut]` `URL=`).
pub fn read_url_shortcut(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().find_map(|l| l.trim().strip_prefix("URL=").map(|u| u.trim().to_string())).filter(|u| !u.is_empty())
}

#[cfg(test)]
pub(crate) mod tests;
