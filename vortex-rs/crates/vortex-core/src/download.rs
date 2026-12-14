//! HTTP download engine (port of `src/main/src/downloading`).
//!
//! Differences from upstream, all aimed at speed:
//! * up to 8 ranged chunks per file (upstream: 4), sized by file size;
//! * a failed chunk resumes from the last byte written instead of the chunk start;
//! * every CDN mirror returned by Nexus is tried in turn (upstream: only the first);
//! * the caller runs many downloads in parallel (upstream default: one at a time).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures::StreamExt;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};

const MIN_CHUNKED_SIZE: u64 = 8 << 20;
const TARGET_CHUNK_SIZE: u64 = 16 << 20;
const MAX_CHUNKS: u64 = 8;
const MAX_ATTEMPTS: u32 = 6;

/// Live progress shared with the UI. Reading it is lock-free.
#[derive(Debug, Default)]
pub struct Progress {
    pub received: AtomicU64,
    pub total: AtomicU64,
    pub cancelled: AtomicBool,
}

impl Progress {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
    fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Relaxed) {
            bail!(Cancelled);
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
#[error("download cancelled")]
pub struct Cancelled;

#[derive(Debug, Clone)]
pub struct Finished {
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Clone)]
pub struct Downloader {
    http: reqwest::Client,
}

struct Probe {
    size: Option<u64>,
    ranges: bool,
    file_name: Option<String>,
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
    pub async fn download(
        &self,
        urls: &[String],
        dest_dir: &Path,
        name_hint: Option<&str>,
        progress: Arc<Progress>,
    ) -> Result<Finished> {
        tokio::fs::create_dir_all(dest_dir).await?;
        let mut last_err = anyhow!("no download URL");
        for url in urls {
            progress.check()?;
            match self.download_one(url, dest_dir, name_hint, progress.clone()).await {
                Ok(f) => return Ok(f),
                Err(e) if e.is::<Cancelled>() => return Err(e),
                Err(e) => {
                    tracing::warn!(url, error = %e, "download from mirror failed");
                    progress.received.store(0, Ordering::Relaxed);
                    last_err = e;
                }
            }
        }
        Err(last_err)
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
        Ok(Probe {
            size: h.get("content-length").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()),
            ranges: h.get("accept-ranges").and_then(|v| v.to_str().ok()) == Some("bytes"),
            file_name: h
                .get("content-disposition")
                .and_then(|v| v.to_str().ok())
                .and_then(content_disposition_name),
        })
    }

    async fn download_one(
        &self,
        url: &str,
        dest_dir: &Path,
        name_hint: Option<&str>,
        progress: Arc<Progress>,
    ) -> Result<Finished> {
        let probe = self.probe(url).await.unwrap_or(Probe { size: None, ranges: false, file_name: None });
        let tmp = dest_dir.join(format!("__vortex_tmp_{}", uuid::Uuid::new_v4().simple()));
        progress.total.store(probe.size.unwrap_or(0), Ordering::Relaxed);
        progress.received.store(0, Ordering::Relaxed);

        let result = match probe.size {
            Some(size) if probe.ranges && size >= MIN_CHUNKED_SIZE => {
                self.chunked(url, &tmp, size, progress.clone()).await
            }
            _ => self.single(url, &tmp, probe.ranges, progress.clone()).await,
        };
        if let Err(e) = result {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e);
        }

        let name = probe
            .file_name
            .or_else(|| url_file_name(url))
            .or_else(|| name_hint.map(String::from))
            .unwrap_or_else(|| "download".to_string());
        let final_path = free_name(dest_dir, &crate::fsops::sanitize_file_name(&name));
        tokio::fs::rename(&tmp, &final_path)
            .await
            .with_context(|| format!("moving download to {}", final_path.display()))?;
        let size = tokio::fs::metadata(&final_path).await?.len();
        Ok(Finished { path: final_path, size })
    }

    async fn chunked(&self, url: &str, tmp: &Path, size: u64, progress: Arc<Progress>) -> Result<()> {
        {
            let f = tokio::fs::File::create(tmp).await?;
            f.set_len(size).await?;
        }
        let chunks = (size / TARGET_CHUNK_SIZE).clamp(2, MAX_CHUNKS);
        let chunk_len = size.div_ceil(chunks);
        let mut tasks = Vec::new();
        for i in 0..chunks {
            let start = i * chunk_len;
            if start >= size {
                break;
            }
            let end = (start + chunk_len).min(size) - 1;
            let this = self.clone();
            let url = url.to_string();
            let tmp = tmp.to_path_buf();
            let progress = progress.clone();
            tasks.push(tokio::spawn(async move { this.range(&url, &tmp, start, end, progress).await }));
        }
        for t in tasks {
            t.await.map_err(|e| anyhow!("download task failed: {e}"))??;
        }
        Ok(())
    }

    /// Download bytes [start, end] into the file at offset `start`, retrying from
    /// the last written byte.
    async fn range(&self, url: &str, tmp: &Path, start: u64, end: u64, progress: Arc<Progress>) -> Result<()> {
        let mut file = tokio::fs::OpenOptions::new().write(true).open(tmp).await?;
        let mut pos = start;
        let mut attempt = 0;
        while pos <= end {
            progress.check()?;
            let result: Result<()> = async {
                let resp = self
                    .http
                    .get(url)
                    .header("Range", format!("bytes={pos}-{end}"))
                    .send()
                    .await?;
                if resp.status().as_u16() != 206 {
                    bail!("server ignored range request (HTTP {})", resp.status());
                }
                file.seek(std::io::SeekFrom::Start(pos)).await?;
                let mut stream = resp.bytes_stream();
                while let Some(bytes) = stream.next().await {
                    progress.check()?;
                    let bytes = bytes?;
                    let take = bytes.len().min((end + 1 - pos) as usize);
                    file.write_all(&bytes[..take]).await?;
                    pos += take as u64;
                    progress.received.fetch_add(take as u64, Ordering::Relaxed);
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
                Err(e) if e.is::<Cancelled>() => return Err(e),
                Err(e) => {
                    attempt += 1;
                    if attempt >= MAX_ATTEMPTS {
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
        file.flush().await?;
        Ok(())
    }

    async fn single(&self, url: &str, tmp: &Path, ranges: bool, progress: Arc<Progress>) -> Result<()> {
        let mut file = tokio::fs::File::create(tmp).await?;
        let mut pos: u64 = 0;
        let mut attempt = 0;
        loop {
            progress.check()?;
            let mut req = self.http.get(url);
            if pos > 0 {
                req = req.header("Range", format!("bytes={pos}-"));
            }
            let result: Result<bool> = async {
                let resp = req.send().await?;
                let status = resp.status();
                if !status.is_success() {
                    bail!("HTTP {status} from download server");
                }
                if pos > 0 && status.as_u16() != 206 {
                    // server restarted from zero
                    pos = 0;
                    file.set_len(0).await?;
                    file.seek(std::io::SeekFrom::Start(0)).await?;
                    progress.received.store(0, Ordering::Relaxed);
                }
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
                }
                Ok(true)
            }
            .await;
            match result {
                Ok(_) => break,
                Err(e) if e.is::<Cancelled>() => return Err(e),
                Err(e) => {
                    attempt += 1;
                    if attempt >= MAX_ATTEMPTS || (!ranges && pos > 0) {
                        return Err(e);
                    }
                    tokio::time::sleep(backoff(attempt)).await;
                }
            }
        }
        file.flush().await?;
        Ok(())
    }
}

fn backoff(attempt: u32) -> Duration {
    let base = 1000u64.saturating_mul(1 << (attempt.saturating_sub(1)).min(5));
    let jitter = rand::random_range(0..200u64);
    Duration::from_millis((base + jitter).min(30_000))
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

fn url_file_name(url: &str) -> Option<String> {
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

#[cfg(test)]
mod tests {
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
}
