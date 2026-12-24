//! HTTP download engine (port of `src/main/src/downloading`).
//!
//! Differences from upstream, all aimed at speed:
//! * up to 8 ranged chunks per file (upstream: 4), sized by file size;
//! * a failed chunk resumes from the last byte written instead of the chunk start;
//! * every CDN mirror returned by Nexus is tried in turn (upstream: only the first);
//! * the caller runs many downloads in parallel (upstream default: one at a time).
//!
//! Like upstream (`manager.ts` `pause`/`resume`, `DownloadCheckpoint`), a
//! download can stop and continue later, also after a restart: the partial
//! file stays in the download folder and a [`Checkpoint`] records how far
//! each chunk got (only bytes flushed to the file count) and the server's
//! etag. On resume the server is asked again; when the file it offers is not
//! the same (size or etag), the download starts over.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncSeekExt, AsyncWrite, AsyncWriteExt};

use crate::fsops::DiskFull;

const MIN_CHUNKED_SIZE: u64 = 8 << 20;
const TARGET_CHUNK_SIZE: u64 = 16 << 20;
const MAX_CHUNKS: u64 = 8;
const MAX_ATTEMPTS: u32 = 6;
/// How often a chunk's position is flushed to the file and recorded.
const FLUSH_EVERY: u64 = 1 << 20;

/// Live progress shared with the UI. Reading it is lock-free.
#[derive(Debug, Default)]
pub struct Progress {
    pub received: AtomicU64,
    pub total: AtomicU64,
    pub cancelled: AtomicBool,
    pub paused: AtomicBool,
    /// A chunk failed for good: the other chunks of the attempt stop too.
    halted: AtomicBool,
    /// Where the download stands on disk.
    checkpoint: Mutex<Option<Checkpoint>>,
}

impl Progress {
    /// Continue from an earlier attempt that stopped at `checkpoint`.
    pub fn resuming(checkpoint: Option<Checkpoint>) -> Self {
        let p = Self::default();
        if let Some(cp) = &checkpoint {
            p.received.store(cp.received(), Ordering::Relaxed);
            p.total.store(cp.size.unwrap_or(0), Ordering::Relaxed);
        }
        *p.checkpoint.lock() = checkpoint;
        p
    }
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
    /// Stop, keeping what was downloaded so far (the download returns [`Paused`]).
    pub fn pause(&self) {
        self.paused.store(true, Ordering::Relaxed);
    }
    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }
    /// What is in the partial file so far, to resume from.
    pub fn checkpoint(&self) -> Option<Checkpoint> {
        self.checkpoint.lock().clone()
    }
    fn set_checkpoint(&self, cp: Checkpoint) {
        *self.checkpoint.lock() = Some(cp);
    }
    fn set_next(&self, chunk: usize, next: u64) {
        if let Some(c) = self.checkpoint.lock().as_mut().and_then(|cp| cp.chunks.get_mut(chunk)) {
            c.next = next;
        }
    }
    pub(crate) fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            bail!(Cancelled);
        }
        if self.paused.load(Ordering::Relaxed) {
            bail!(Paused);
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("download cancelled")]
pub struct Cancelled;

/// The download stopped on [`Progress::pause`]; its partial file stays.
#[derive(Debug, thiserror::Error)]
#[error("download paused")]
pub struct Paused;

/// A sibling chunk failed; this one stopped with it.
#[derive(Debug, thiserror::Error)]
#[error("download stopped")]
struct Halted;

/// How far a download got (upstream `DownloadCheckpoint`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    /// Size of the whole file, when the server said.
    pub size: Option<u64>,
    /// The server's etag, to tell whether it still offers the same file.
    #[serde(default)]
    pub etag: Option<String>,
    /// File name from the server's Content-Disposition.
    #[serde(default)]
    pub file_name: Option<String>,
    /// The server takes range requests (without them nothing can resume).
    pub ranges: bool,
    pub chunks: Vec<Chunk>,
}

/// Bytes `start..=end` of the file; `start..next` are on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunk {
    pub start: u64,
    pub next: u64,
    /// Inclusive; `u64::MAX` while the size is unknown.
    pub end: u64,
}

impl Checkpoint {
    /// Bytes on disk.
    pub fn received(&self) -> u64 {
        self.chunks.iter().map(|c| c.next.saturating_sub(c.start)).sum()
    }
    /// Anything to continue from (upstream `isResumableCheckpoint`).
    pub fn is_resumable(&self) -> bool {
        self.ranges && self.received() > 0
    }
    fn plan(probe: &Probe) -> Self {
        let chunks = match probe.size {
            Some(size) if probe.ranges && size >= MIN_CHUNKED_SIZE => {
                let n = (size / TARGET_CHUNK_SIZE).clamp(2, MAX_CHUNKS);
                let len = size.div_ceil(n);
                (0..n)
                    .map(|i| i * len)
                    .take_while(|&start| start < size)
                    .map(|start| Chunk { start, next: start, end: (start + len).min(size) - 1 })
                    .collect()
            }
            Some(0) => Vec::new(),
            size => vec![Chunk { start: 0, next: 0, end: size.map_or(u64::MAX, |s| s - 1) }],
        };
        Self { size: probe.size, etag: probe.etag.clone(), file_name: probe.file_name.clone(), ranges: probe.ranges, chunks }
    }
    /// The server still offers the same file and `part` holds what we recorded.
    fn continues(&self, probe: &Probe, part: &Path) -> bool {
        let same_file = probe.ranges
            && self.ranges
            && self.size.is_some()
            && probe.size == self.size
            && match (&self.etag, &probe.etag) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            };
        let len = std::fs::metadata(part).map(|m| m.len()).ok();
        let on_disk = match (self.chunks.as_slice(), len) {
            (_, None) => false,
            ([single], Some(len)) => len >= single.next,
            (_, Some(len)) => Some(len) == self.size,
        };
        same_file && on_disk && self.received() > 0
    }
    fn chunked(&self) -> bool {
        self.chunks.len() > 1
    }
}

#[derive(Debug, Clone)]
pub struct Finished {
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Clone)]
pub struct Downloader {
    http: reqwest::Client,
}

#[derive(Debug, Clone, Default)]
struct Probe {
    size: Option<u64>,
    ranges: bool,
    file_name: Option<String>,
    etag: Option<String>,
}

impl Downloader {
    pub fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(format!("{}/{}", crate::nexus::APP_NAME, crate::nexus::APP_VERSION))
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(32)
            .build()?;
        Ok(Self { http })
    }

    /// A small file (a few MB at most) fetched into memory.
    pub async fn fetch(&self, url: &str) -> Result<Vec<u8>> {
        let resp = self.http.get(url).send().await?.error_for_status()?;
        Ok(resp.bytes().await?.to_vec())
    }

    /// Download the first working URL of `urls` into `dest_dir`.
    /// The final file name comes from Content-Disposition, the URL, or `name_hint`.
    /// Nothing is left behind when it fails.
    pub async fn download(
        &self,
        urls: &[String],
        dest_dir: &Path,
        name_hint: Option<&str>,
        progress: Arc<Progress>,
    ) -> Result<Finished> {
        let part = dest_dir.join(format!("__vortex_tmp_{}", uuid::Uuid::new_v4().simple()));
        let result = self.download_to(urls, dest_dir, &part, name_hint, progress).await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&part).await;
        }
        result
    }

    /// Like [`Downloader::download`], writing to the partial file `part`. When
    /// `progress` holds the checkpoint of an earlier attempt that wrote `part`,
    /// the download continues where that one stopped. On pause or failure the
    /// partial file stays, so it can be resumed; cancelling deletes it.
    pub async fn download_to(
        &self,
        urls: &[String],
        dest_dir: &Path,
        part: &Path,
        name_hint: Option<&str>,
        progress: Arc<Progress>,
    ) -> Result<Finished> {
        tokio::fs::create_dir_all(dest_dir).await?;
        let mut last_err = anyhow!("no download URL");
        for url in urls {
            if let Err(e) = progress.check() {
                return Err(self.stopped(e, part).await);
            }
            match self.download_one(url, dest_dir, part, name_hint, progress.clone()).await {
                Ok(f) => return Ok(f),
                Err(e) if e.is::<Cancelled>() || e.is::<Paused>() => return Err(self.stopped(e, part).await),
                // Another mirror doesn't help.
                Err(e) if DiskFull::caused(&e) => return Err(e),
                Err(e) => {
                    tracing::warn!(url = redact(url), error = %e, "download from mirror failed");
                    last_err = e;
                }
            }
        }
        Err(last_err)
    }

    /// A cancelled download leaves nothing behind.
    async fn stopped(&self, e: anyhow::Error, part: &Path) -> anyhow::Error {
        if e.is::<Cancelled>() {
            let _ = tokio::fs::remove_file(part).await;
        }
        e
    }

    async fn probe(&self, url: &str) -> Result<Probe> {
        let resp = self.http.head(url).send().await?;
        if !resp.status().is_success() {
            bail!("HTTP {} from download server", resp.status());
        }
        let h = resp.headers();
        if h.get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|ct| ct.starts_with("text/html")) {
            bail!("download server returned a web page instead of a file");
        }
        let text = |name: &str| h.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
        Ok(Probe {
            size: text("content-length").and_then(|v| v.parse().ok()),
            ranges: text("accept-ranges").as_deref() == Some("bytes"),
            file_name: text("content-disposition").as_deref().and_then(content_disposition_name),
            etag: text("etag"),
        })
    }

    async fn download_one(
        &self,
        url: &str,
        dest_dir: &Path,
        part: &Path,
        name_hint: Option<&str>,
        progress: Arc<Progress>,
    ) -> Result<Finished> {
        let probe = self.probe(url).await.unwrap_or_default();
        let cp = match progress.checkpoint().filter(|cp| cp.continues(&probe, part)) {
            Some(cp) => {
                tracing::info!(part = %part.display(), from = cp.received(), "resuming download");
                cp
            }
            None => {
                let _ = tokio::fs::remove_file(part).await;
                Checkpoint::plan(&probe)
            }
        };
        progress.total.store(cp.size.unwrap_or(0), Ordering::Relaxed);
        progress.received.store(cp.received(), Ordering::Relaxed);
        let chunked = cp.chunked();
        let file_name = probe.file_name.clone().or(cp.file_name.clone());
        progress.set_checkpoint(cp);

        if chunked {
            self.chunked(url, part, progress.clone()).await?;
        } else {
            self.single(url, part, progress.clone()).await?;
        }

        let name = file_name
            .or_else(|| url_file_name(url))
            .or_else(|| name_hint.map(String::from))
            .unwrap_or_else(|| "download".to_string());
        let final_path = free_name(dest_dir, &crate::fsops::sanitize_file_name(&name));
        tokio::fs::rename(part, &final_path)
            .await
            .with_context(|| format!("moving download to {}", final_path.display()))?;
        let size = tokio::fs::metadata(&final_path).await?.len();
        Ok(Finished { path: final_path, size })
    }

    async fn chunked(&self, url: &str, part: &Path, progress: Arc<Progress>) -> Result<()> {
        let cp = progress.checkpoint().ok_or_else(|| anyhow!("no download plan"))?;
        let size = cp.size.ok_or_else(|| anyhow!("unknown size"))?;
        {
            let f = tokio::fs::OpenOptions::new().write(true).create(true).truncate(false).open(part).await?;
            if f.metadata().await?.len() != size {
                f.set_len(size).await?;
            }
        }
        let mut tasks = Vec::new();
        for (idx, chunk) in cp.chunks.iter().enumerate().filter(|(_, c)| c.next <= c.end) {
            let this = self.clone();
            let url = url.to_string();
            let part = part.to_path_buf();
            let progress = progress.clone();
            let (start, end) = (chunk.next, chunk.end);
            tasks.push(tokio::spawn(async move { this.range(&url, &part, idx, start, end, progress).await }));
        }
        // Every chunk stops cleanly (recording where it got) before an error is returned.
        let mut first_err: Option<anyhow::Error> = None;
        for t in tasks {
            let r = t.await.map_err(|e| anyhow!("download task failed: {e}")).and_then(|r| r);
            if let Err(e) = r {
                // The chunk that failed explains it, not the ones it stopped.
                if first_err.as_ref().is_none_or(|f| f.is::<Halted>()) {
                    first_err = Some(e);
                }
            }
        }
        progress.halted.store(false, Ordering::Relaxed);
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Download bytes [start, end] into the file at offset `start`, retrying from
    /// the last written byte. The chunk's position is recorded as it is flushed.
    async fn range(&self, url: &str, part: &Path, idx: usize, start: u64, end: u64, progress: Arc<Progress>) -> Result<()> {
        let mut file = tokio::fs::OpenOptions::new().write(true).open(part).await?;
        let mut pos = start;
        let mut flushed = start;
        let mut attempt = 0;
        let result: Result<()> = async {
            while pos <= end {
                progress.check_chunk()?;
                let result: Result<()> = async {
                    let resp = send(self.http.get(url).header("Range", format!("bytes={pos}-{end}"))).await?;
                    if resp.status().as_u16() != 206 {
                        bail!("server ignored range request (HTTP {})", resp.status());
                    }
                    file.seek(std::io::SeekFrom::Start(pos)).await?;
                    let mut stream = resp.bytes_stream();
                    while let Some(bytes) = stream.next().await {
                        progress.check_chunk()?;
                        let bytes = bytes?;
                        let take = bytes.len().min((end + 1 - pos) as usize);
                        file.write_all(&bytes[..take]).await?;
                        pos += take as u64;
                        progress.received.fetch_add(take as u64, Ordering::Relaxed);
                        if pos - flushed >= FLUSH_EVERY {
                            file.flush().await?;
                            flushed = pos;
                            progress.set_next(idx, pos);
                        }
                        if pos > end {
                            break;
                        }
                    }
                    Ok(())
                }
                .await;
                match result {
                    Ok(()) if pos > end => break,
                    Ok(()) => {} // stream ended early; retry from pos
                    Err(e) if e.is::<Cancelled>() || e.is::<Paused>() || e.is::<Halted>() => return Err(e),
                    Err(e) => {
                        if write_failed(&e) {
                            rewind(&progress, &mut pos, flushed);
                        }
                        attempt += 1;
                        if attempt >= MAX_ATTEMPTS || DiskFull::caused(&e) {
                            progress.halted.store(true, Ordering::Relaxed);
                            return Err(e.context(format!("downloading bytes {pos}-{end}")));
                        }
                        tracing::debug!(error = %e, attempt, "chunk failed, retrying");
                    }
                }
                if pos <= end {
                    attempt = attempt.max(1);
                    tokio::time::sleep(backoff(attempt)).await;
                }
            }
            Ok(())
        }
        .await;
        // Whatever happened, record what is on disk.
        let written = record(&mut file, &progress, idx, pos, flushed).await;
        result.and(written)
    }

    /// One stream from the start (or from where it stopped, if the server takes ranges).
    async fn single(&self, url: &str, part: &Path, progress: Arc<Progress>) -> Result<()> {
        let cp = progress.checkpoint().ok_or_else(|| anyhow!("no download plan"))?;
        let ranges = cp.ranges;
        let mut pos: u64 = cp.chunks.first().map_or(0, |c| c.next);
        let mut file = if pos > 0 {
            let mut f = tokio::fs::OpenOptions::new().write(true).open(part).await?;
            f.set_len(pos).await?;
            f.seek(std::io::SeekFrom::Start(pos)).await?;
            f
        } else {
            tokio::fs::File::create(part).await?
        };
        let mut flushed = pos;
        let mut attempt = 0;
        let result: Result<()> = async {
            loop {
                progress.check()?;
                let mut req = self.http.get(url);
                if pos > 0 {
                    req = req.header("Range", format!("bytes={pos}-"));
                }
                let result: Result<()> = async {
                    let resp = send(req).await?;
                    let status = resp.status();
                    if !status.is_success() {
                        bail!("HTTP {status} from download server");
                    }
                    if pos > 0 && status.as_u16() != 206 {
                        // server restarted from zero
                        pos = 0;
                        flushed = 0;
                        file.set_len(0).await?;
                        file.seek(std::io::SeekFrom::Start(0)).await?;
                        progress.received.store(0, Ordering::Relaxed);
                        progress.set_next(0, 0);
                    }
                    // A failed write leaves the file's position anywhere.
                    file.seek(std::io::SeekFrom::Start(pos)).await?;
                    if let Some(len) = resp.content_length() {
                        progress.total.store(pos + len, Ordering::Relaxed);
                    }
                    let mut stream = resp.bytes_stream();
                    while let Some(bytes) = stream.next().await {
                        progress.check()?;
                        let bytes = bytes?;
                        file.write_all(&bytes).await?;
                        pos += bytes.len() as u64;
                        progress.received.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                        if pos - flushed >= FLUSH_EVERY {
                            file.flush().await?;
                            flushed = pos;
                            progress.set_next(0, pos);
                        }
                    }
                    Ok(())
                }
                .await;
                match result {
                    Ok(()) => break,
                    Err(e) if e.is::<Cancelled>() || e.is::<Paused>() => return Err(e),
                    Err(e) => {
                        if write_failed(&e) {
                            rewind(&progress, &mut pos, flushed);
                        }
                        attempt += 1;
                        if attempt >= MAX_ATTEMPTS || DiskFull::caused(&e) || (!ranges && pos > 0) {
                            return Err(e);
                        }
                        tokio::time::sleep(backoff(attempt)).await;
                    }
                }
            }
            Ok(())
        }
        .await;
        let written = record(&mut file, &progress, 0, pos, flushed).await;
        result.and(written)
    }
}

/// The file couldn't be written (what the server sent is a `reqwest::Error`).
fn write_failed(e: &anyhow::Error) -> bool {
    e.is::<std::io::Error>()
}

/// Go back to what is surely in the file. Tokio writes in the background and
/// reports a failure with a later call: `pos` already counts bytes that never
/// got there, and going on from it would leave a hole in the file.
fn rewind(progress: &Progress, pos: &mut u64, flushed: u64) {
    progress.received.fetch_sub(pos.saturating_sub(flushed), Ordering::Relaxed);
    *pos = (*pos).min(flushed);
}

/// Write out what is buffered and note where the chunk stands. The last
/// bytes may only fail here: the download isn't complete then.
async fn record<W: AsyncWrite + Unpin>(file: &mut W, progress: &Progress, chunk: usize, mut pos: u64, flushed: u64) -> Result<()> {
    let written = file.flush().await;
    if written.is_err() {
        rewind(progress, &mut pos, flushed);
    }
    progress.set_next(chunk, pos);
    written.context("writing the download")
}

impl Progress {
    /// Chunks also stop once a sibling chunk failed for good.
    fn check_chunk(&self) -> Result<()> {
        self.check()?;
        if self.halted.load(Ordering::Relaxed) {
            bail!(Halted);
        }
        Ok(())
    }
}

fn backoff(attempt: u32) -> Duration {
    let base = 1000u64.saturating_mul(1 << (attempt.saturating_sub(1)).min(5));
    let jitter = rand::random_range(0..200u64);
    Duration::from_millis((base + jitter).min(30_000))
}

/// Send a request. Its error doesn't show the URL's query, for the same reason
/// as [`redact`]: errors are logged, and saved with the failed download.
pub(crate) async fn send(request: reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response> {
    request.send().await.map_err(|mut e| {
        if let Some(url) = e.url_mut() {
            url.set_query(None);
        }
        e
    })
}

/// A URL for the log, without its query (Nexus CDN links carry the user's
/// download key there).
fn redact(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

/// `filename*=UTF-8''...` wins over `filename="..."`.
fn content_disposition_name(header: &str) -> Option<String> {
    let mut plain = None;
    for part in header.split(';').map(str::trim) {
        if let Some(v) = part.strip_prefix("filename*=") {
            let v = v.trim_matches('"');
            let encoded = v.split_once("''").map(|(_, e)| e).unwrap_or(v);
            if let Ok(decoded) = percent_encoding::percent_decode_str(encoded).decode_utf8() {
                return Some(decoded.to_string());
            }
        } else if let Some(v) = part.strip_prefix("filename=") {
            plain = Some(v.trim_matches('"').to_string());
        }
    }
    plain.filter(|s| !s.is_empty())
}

pub(crate) fn url_file_name(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let last = parsed.path_segments()?.filter(|s| !s.is_empty()).last()?;
    let decoded = percent_encoding::percent_decode_str(last).decode_utf8().ok()?.to_string();
    (!decoded.is_empty()).then_some(decoded)
}

/// `name.ext`, or `name.<unix ms>.ext` if that already exists.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) => (s.to_string(), format!(".{e}")),
        None => (name.to_string(), String::new()),
    };
    let ts = chrono::Utc::now().timestamp_millis();
    dir.join(format!("{stem}.{ts}{ext}"))
}

/// A small HTTP/1.1 file server for tests: HEAD, GET and ranges, with
/// throttling, a changing file, and dropped connections on demand.
#[cfg(test)]
pub(crate) mod test_server {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    use parking_lot::Mutex;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[derive(Default)]
    pub struct Served {
        pub body: Mutex<Vec<u8>>,
        pub etag: Mutex<String>,
        pub no_ranges: AtomicBool,
        /// Milliseconds to wait between 16 KiB blocks.
        pub delay_ms: AtomicU64,
        /// GET requests: (first byte, last byte).
        pub requests: Mutex<Vec<(u64, u64)>>,
        /// Body bytes sent, all requests together.
        pub sent: AtomicU64,
        /// Close the connection once this many more body bytes went out (once).
        pub cut_after: Mutex<Option<u64>>,
    }

    pub struct TestServer {
        pub base: String,
        pub served: Arc<Served>,
    }

    impl TestServer {
        /// Serves `body` at any path, on its own thread.
        pub fn start(body: Vec<u8>) -> Self {
            let served = Arc::new(Served::default());
            *served.body.lock() = body;
            *served.etag.lock() = "\"v1\"".into();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let s = served.clone();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
                rt.block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    loop {
                        let Ok((sock, _)) = listener.accept().await else { continue };
                        let s = s.clone();
                        tokio::spawn(async move {
                            let _ = serve(sock, s).await;
                        });
                    }
                });
            });
            Self { base, served }
        }
        pub fn url(&self, name: &str) -> String {
            format!("{}/{name}", self.base)
        }
        /// Wait until connections a stopped download left behind are gone
        /// (nothing sent for 200 ms), then start counting from zero.
        pub fn quiet(&self) {
            loop {
                self.served.sent.store(0, Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(200));
                if self.served.sent.load(Ordering::Relaxed) == 0 {
                    break;
                }
            }
            self.served.requests.lock().clear();
        }
    }

    async fn serve(mut sock: tokio::net::TcpStream, s: Arc<Served>) -> std::io::Result<()> {
        let mut head = Vec::new();
        let mut buf = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = sock.read(&mut buf).await?;
            if n == 0 {
                return Ok(());
            }
            head.extend_from_slice(&buf[..n]);
        }
        let text = String::from_utf8_lossy(&head).to_string();
        let method = text.split(' ').next().unwrap_or("").to_string();
        let range = text.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("range").then(|| v.trim().trim_start_matches("bytes=").to_string())
        });
        let body = s.body.lock().clone();
        let len = body.len() as u64;
        let ranges = !s.no_ranges.load(Ordering::Relaxed);
        let etag = s.etag.lock().clone();
        let (status, first, last) = match range.filter(|_| ranges && method == "GET") {
            Some(r) => {
                let (a, b) = r.split_once('-').unwrap_or((&r, ""));
                let a: u64 = a.parse().unwrap_or(0);
                let b: u64 = b.parse().unwrap_or(len - 1).min(len - 1);
                ("206 Partial Content", a, b)
            }
            None => ("200 OK", 0, len.saturating_sub(1)),
        };
        let count = if len == 0 { 0 } else { last + 1 - first };
        let mut header = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: application/octet-stream\r\nETag: {etag}\r\nConnection: close\r\n",
            if method == "HEAD" { len } else { count }
        );
        if ranges {
            header.push_str("Accept-Ranges: bytes\r\n");
        }
        if status.starts_with("206") {
            header.push_str(&format!("Content-Range: bytes {first}-{last}/{len}\r\n"));
        }
        header.push_str("\r\n");
        sock.write_all(header.as_bytes()).await?;
        if method != "GET" || count == 0 {
            return Ok(());
        }
        s.requests.lock().push((first, last));
        let mut pos = first;
        while pos <= last {
            let block_end = (pos + 16 * 1024).min(last + 1);
            let mut take = block_end - pos;
            let cut = {
                let mut cut = s.cut_after.lock();
                match *cut {
                    Some(left) if left <= take => {
                        take = left;
                        *cut = None;
                        true
                    }
                    Some(left) => {
                        *cut = Some(left - take);
                        false
                    }
                    None => false,
                }
            };
            sock.write_all(&body[pos as usize..(pos + take) as usize]).await?;
            s.sent.fetch_add(take, Ordering::Relaxed);
            pos += take;
            if cut {
                return Ok(());
            }
            let delay = s.delay_ms.load(Ordering::Relaxed);
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
        }
        sock.flush().await
    }

    /// Test bytes that differ at every offset (so misplaced chunks show).
    pub fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i as u32).wrapping_mul(2654435761).to_le_bytes()[1]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::test_server::{TestServer, pattern};
    use super::*;

    #[test]
    fn disposition() {
        assert_eq!(
            content_disposition_name("attachment; filename=\"a b.zip\"").as_deref(),
            Some("a b.zip")
        );
        assert_eq!(
            content_disposition_name("attachment; filename=\"x.zip\"; filename*=UTF-8''%E2%9C%93%20ok.7z").as_deref(),
            Some("\u{2713} ok.7z")
        );
    }

    #[test]
    fn url_names() {
        assert_eq!(
            url_file_name("https://cf-files.nexusmods.com/cdn/3333/107/Cyber%20Engine%20Tweaks-107-1-32-1.zip?md5=x").as_deref(),
            Some("Cyber Engine Tweaks-107-1-32-1.zip")
        );
    }

    /// Takes every write and fails when it is flushed, as Tokio's `File`
    /// does on a full disk.
    struct FullDisk;

    impl AsyncWrite for FullDisk {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::ErrorKind::StorageFull.into()))
        }
        fn poll_shutdown(self: std::pin::Pin<&mut Self>, _: &mut std::task::Context<'_>) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    /// Bytes that never reached a full disk aren't counted as downloaded: the
    /// download would continue after them and leave a hole in the archive.
    #[test]
    fn bytes_that_were_not_written_are_fetched_again() {
        let chunks = vec![Chunk { start: 0, end: 999, next: 100 }];
        let cp = Checkpoint { size: Some(1000), etag: None, file_name: None, ranges: true, chunks };
        let progress = Progress::resuming(Some(cp));
        // 100 bytes are in the file, 300 more were handed to Tokio.
        progress.received.store(400, Ordering::Relaxed);
        let e = rt().block_on(record(&mut FullDisk, &progress, 0, 400, 100)).unwrap_err();
        assert!(DiskFull::caused(&e), "{e:#}");
        assert_eq!(progress.checkpoint().unwrap().chunks[0].next, 100);
        assert_eq!(progress.received.load(Ordering::Relaxed), 100);
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap()
    }

    /// Wait until `cond` holds (or fail after 20 s).
    fn wait_for(cond: impl Fn() -> bool) {
        let start = std::time::Instant::now();
        while !cond() {
            assert!(start.elapsed() < Duration::from_secs(20), "timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn chunked_download_is_complete() {
        let body = pattern(20 << 20);
        let server = TestServer::start(body.clone());
        let dir = tempfile::tempdir().unwrap();
        let progress = Arc::new(Progress::default());
        let done = rt()
            .block_on(Downloader::new().unwrap().download(&[server.url("big.7z")], dir.path(), None, progress.clone()))
            .unwrap();
        assert_eq!(done.path.file_name().unwrap(), "big.7z");
        assert_eq!(std::fs::read(&done.path).unwrap(), body);
        assert!(server.served.requests.lock().len() >= 2, "ranged chunks");
        let cp = progress.checkpoint().unwrap();
        assert!(cp.chunks.iter().all(|c| c.next == c.end + 1), "{cp:?}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no partial file left");
    }

    /// Pause half-way, keep only the checkpoint (as the download queue saves
    /// it), and continue with a new downloader: only the missing bytes are
    /// fetched and the file comes out whole.
    #[test]
    fn paused_download_resumes_from_its_checkpoint() {
        let size = 24 << 20;
        let body = pattern(size);
        let server = TestServer::start(body.clone());
        server.served.delay_ms.store(2, Ordering::Relaxed);
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("__vortex_tmp_x");
        let url = server.url("mod.zip");
        let runtime = rt();

        let progress = Arc::new(Progress::default());
        let task = {
            let (url, dir, part, progress) = (url.clone(), dir.path().to_path_buf(), part.clone(), progress.clone());
            runtime.spawn(async move { Downloader::new().unwrap().download_to(&[url], &dir, &part, None, progress).await })
        };
        wait_for(|| progress.received.load(Ordering::Relaxed) > (size as u64) / 3);
        progress.pause();
        let err = runtime.block_on(task).unwrap().unwrap_err();
        assert!(err.is::<Paused>(), "{err:#}");
        let saved = serde_json::to_string(&progress.checkpoint().unwrap()).unwrap();
        assert!(part.exists(), "the partial file stays");
        let cp: Checkpoint = serde_json::from_str(&saved).unwrap();
        let had = cp.received();
        assert!(had > 0 && had < size as u64, "{had}");
        assert!(cp.is_resumable());

        server.served.delay_ms.store(0, Ordering::Relaxed);
        server.quiet();
        let resumed = Arc::new(Progress::resuming(Some(cp)));
        assert_eq!(resumed.received.load(Ordering::Relaxed), had);
        let done = runtime
            .block_on(Downloader::new().unwrap().download_to(&[url], dir.path(), &part, None, resumed.clone()))
            .unwrap();
        assert_eq!(std::fs::read(&done.path).unwrap(), body);
        let sent = server.served.sent.load(Ordering::Relaxed);
        assert_eq!(sent, size as u64 - had, "only the missing bytes were downloaded again");
        assert!(server.served.requests.lock().iter().all(|(first, _)| *first > 0), "no chunk restarted from zero");
        assert!(!part.exists());
    }

    /// The server offers a different file now (etag changed): start over.
    #[test]
    fn changed_file_starts_over() {
        let size = 10 << 20;
        let server = TestServer::start(pattern(size));
        server.served.delay_ms.store(2, Ordering::Relaxed);
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("__vortex_tmp_y");
        let runtime = rt();
        let progress = Arc::new(Progress::default());
        let task = {
            let (url, dir, part, progress) = (server.url("a.zip"), dir.path().to_path_buf(), part.clone(), progress.clone());
            runtime.spawn(async move { Downloader::new().unwrap().download_to(&[url], &dir, &part, None, progress).await })
        };
        wait_for(|| progress.received.load(Ordering::Relaxed) > 2 << 20);
        progress.pause();
        assert!(runtime.block_on(task).unwrap().is_err());

        let new_body: Vec<u8> = pattern(size).into_iter().map(|b| b ^ 0x5a).collect();
        *server.served.body.lock() = new_body.clone();
        *server.served.etag.lock() = "\"v2\"".into();
        server.served.delay_ms.store(0, Ordering::Relaxed);
        let resumed = Arc::new(Progress::resuming(progress.checkpoint()));
        let done = runtime
            .block_on(Downloader::new().unwrap().download_to(&[server.url("a.zip")], dir.path(), &part, None, resumed))
            .unwrap();
        assert_eq!(std::fs::read(&done.path).unwrap(), new_body);
    }

    /// A dropped connection continues from the last byte, and a small file
    /// without range support downloads in one stream.
    #[test]
    fn dropped_connections_and_plain_servers() {
        let body = pattern(12 << 20);
        let server = TestServer::start(body.clone());
        *server.served.cut_after.lock() = Some(3 << 20);
        let dir = tempfile::tempdir().unwrap();
        let runtime = rt();
        let done = runtime
            .block_on(Downloader::new().unwrap().download(&[server.url("c.zip")], dir.path(), None, Arc::new(Progress::default())))
            .unwrap();
        assert_eq!(std::fs::read(&done.path).unwrap(), body);

        let small = pattern(300_000);
        let plain = TestServer::start(small.clone());
        plain.served.no_ranges.store(true, Ordering::Relaxed);
        let progress = Arc::new(Progress::default());
        let done = runtime
            .block_on(Downloader::new().unwrap().download(&[plain.url("d.zip")], dir.path(), None, progress.clone()))
            .unwrap();
        assert_eq!(std::fs::read(&done.path).unwrap(), small);
        assert!(!progress.checkpoint().unwrap().ranges, "a plain server can't resume");
    }

    #[test]
    fn cancel_leaves_nothing() {
        let server = TestServer::start(pattern(10 << 20));
        server.served.delay_ms.store(5, Ordering::Relaxed);
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("__vortex_tmp_z");
        let runtime = rt();
        let progress = Arc::new(Progress::default());
        let task = {
            let (url, dir, part, progress) = (server.url("e.zip"), dir.path().to_path_buf(), part.clone(), progress.clone());
            runtime.spawn(async move { Downloader::new().unwrap().download_to(&[url], &dir, &part, None, progress).await })
        };
        wait_for(|| progress.received.load(Ordering::Relaxed) > 0);
        progress.cancel();
        let err = runtime.block_on(task).unwrap().unwrap_err();
        assert!(err.is::<Cancelled>());
        assert!(!part.exists());
    }
}
