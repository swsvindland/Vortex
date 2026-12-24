//! Pictures from the web, kept as files: the page draws files, not addresses.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Result, bail};
use futures::StreamExt;
use parking_lot::Mutex;

use crate::engine::Engine;

/// Pictures nobody looked at for this long are deleted.
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);
const MAX_BYTES: usize = 16 << 20;
const AT_ONCE: usize = 6;

/// Asked for in this run: the file, or `None` while it is on its way or when
/// it couldn't be had.
pub(crate) struct Pictures {
    known: Mutex<HashMap<String, Option<PathBuf>>>,
    slots: tokio::sync::Semaphore,
    pruned: AtomicBool,
}

impl Default for Pictures {
    fn default() -> Self {
        Self { known: Mutex::default(), slots: tokio::sync::Semaphore::new(AT_ONCE), pruned: AtomicBool::new(false) }
    }
}

fn folder(root: &Path) -> PathBuf {
    root.join("cache").join("browse")
}

fn file_of(root: &Path, url: &str) -> PathBuf {
    use sha2::Digest;
    folder(root).join(hex::encode(&sha2::Sha256::digest(url.as_bytes())[..16]))
}

/// Delete the pictures that weren't used for a while.
pub(super) fn prune(dir: &Path) {
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = file.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > KEEP));
        if old {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

impl Pictures {
    pub(super) fn prune_once(&self, root: &Path) {
        if !self.pruned.swap(true, Ordering::Relaxed) {
            let dir = folder(root);
            std::thread::spawn(move || prune(&dir));
        }
    }
}

async fn fetch(url: &str, file: &Path) -> Result<()> {
    let http = reqwest::Client::builder()
        .user_agent(crate::nexus::APP_NAME)
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(60))
        .build()?;
    let resp = http.get(url).send().await?.error_for_status()?;
    let mut body = resp.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = body.next().await {
        bytes.extend_from_slice(&chunk?);
        if bytes.len() > MAX_BYTES {
            bail!("the picture is too large");
        }
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Whole or not at all: the page may draw it any moment.
    let part = file.with_extension("part");
    std::fs::write(&part, &bytes)?;
    std::fs::rename(&part, file)?;
    Ok(())
}

impl Engine {
    /// The picture at `url` as a file, or `None` until it is there (the page
    /// draws again then). One that can't be had is asked for once.
    pub fn web_picture(self: &Arc<Self>, url: &str) -> Option<PathBuf> {
        if !url.starts_with("https://") && !(cfg!(test) && url.starts_with("http://127.0.0.1")) {
            return None;
        }
        let mut known = self.pictures.known.lock();
        if let Some(state) = known.get(url) {
            return state.clone();
        }
        let file = file_of(&self.paths.root, url);
        if file.is_file() {
            // Used again: it stays.
            let _ = std::fs::File::options().append(true).open(&file).and_then(|f| f.set_modified(std::time::SystemTime::now()));
            known.insert(url.to_string(), Some(file.clone()));
            return Some(file);
        }
        known.insert(url.to_string(), None);
        drop(known);
        let (this, url) = (self.clone(), url.to_string());
        self.spawn(async move {
            let _slot = this.pictures.slots.acquire().await?;
            match fetch(&url, &file).await {
                Ok(()) => {
                    this.pictures.known.lock().insert(url, Some(file));
                    this.mutate(|_| ());
                }
                Err(e) => tracing::info!("picture: {e:#}"),
            }
            Ok(())
        });
        None
    }
}
