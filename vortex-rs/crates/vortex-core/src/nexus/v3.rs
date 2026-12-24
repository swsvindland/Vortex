//! The v3 API (`https://api.nexusmods.com/v3`, `packages/nexus-api-v3`):
//! JSON answers under `data`, errors as problem+json, and the upload sessions
//! collections go through (`util_v3/uploadV3.ts`, `src/main/src/uploading/`).

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures::StreamExt;
use reqwest::Method;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::{NexusClient, NexusError};

/// How often the state of an upload is asked for, and how many times
/// (`POLL_INTERVAL_MS`, `POLL_MAX_ATTEMPTS`): five minutes.
const POLL_INTERVAL: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 2000 });
const POLL_ATTEMPTS: u32 = 150;
/// Answers with a state this version doesn't know before giving up.
const UNKNOWN_STATES: u32 = 3;
/// Tries again after a failed transfer (upstream's shared `retry` strategy).
const RETRIES: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(if cfg!(test) { 5 } else { 1000 });
/// How much of the file is read at a time, which is how often progress moves.
const CHUNK: usize = 256 * 1024;

/// The v3 API said no (upstream `V3ApiError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{detail}")]
pub struct V3Error {
    pub status: u16,
    pub detail: String,
    /// Which part of the request is wrong and why.
    pub fields: Vec<(String, String)>,
}

impl V3Error {
    fn from_answer(status: u16, body: &str) -> Self {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Problem {
            title: String,
            detail: String,
            message: String,
            errors: Vec<Field>,
        }
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Field {
            pointer: String,
            detail: String,
        }
        let p: Problem = serde_json::from_str(body).unwrap_or_default();
        let detail = [p.detail, p.title, p.message].into_iter().find(|t| !t.is_empty());
        Self {
            status,
            detail: detail.unwrap_or_else(|| format!("Nexus Mods refused the request (HTTP {status})")),
            fields: p.errors.into_iter().map(|f| (f.pointer, f.detail)).collect(),
        }
    }

    /// The reasons as the "More" dialog lists them.
    pub fn text(&self) -> String {
        if self.fields.is_empty() {
            return self.detail.clone();
        }
        self.fields.iter().map(|(at, why)| format!("{at}: {why}")).collect::<Vec<_>>().join("\n")
    }
}

#[derive(Deserialize)]
struct Data<T> {
    data: T,
}

/// `POST /uploads/multipart`: where the parts of a file go.
#[derive(Debug, Clone, Deserialize)]
struct Session {
    id: String,
    part_size_bytes: u64,
    part_presigned_urls: Vec<String>,
    complete_presigned_url: String,
}

/// What a collection's upload made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRevision {
    pub collection_id: String,
    /// Only for a new collection.
    pub slug: Option<String>,
    pub revision_id: String,
    pub revision: u32,
    pub status: String,
}

/// Ids are strings in v3; older servers sent numbers.
fn id_text(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), String::from)
}

impl NexusClient {
    /// A v3 request. `Ok(None)` for an answer without content (204).
    pub(super) async fn v3<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Option<T>> {
        if !self.has_api_key() {
            return Err(NexusError::NotLoggedIn.into());
        }
        self.open_v3(method, path, body).await
    }

    /// The same without needing a login.
    pub(super) async fn open_v3<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Option<T>> {
        let url = format!("{}/v3{path}", self.api_base());
        let mut attempt = 0;
        loop {
            self.wait_quota().await;
            let mut request = self.open_request(method.clone(), &url);
            if let Some(body) = body {
                request = request.json(body);
            }
            let resp = request.send().await.context("contacting Nexus Mods")?;
            self.record_limits(&resp);
            let status = resp.status().as_u16();
            if status == 429 {
                attempt += 1;
                if attempt > 2 {
                    return Err(NexusError::RateLimited.into());
                }
                tokio::time::sleep(RETRY_DELAY * attempt).await;
                continue;
            }
            let text = resp.text().await?;
            if !(200..300).contains(&status) {
                return Err(V3Error::from_answer(status, &text).into());
            }
            if text.trim().is_empty() {
                return Ok(None);
            }
            return serde_json::from_str(&text)
                .map(Some)
                .with_context(|| format!("unexpected response from Nexus Mods: {}", text.chars().take(200).collect::<String>()));
        }
    }

    async fn v3_data<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<&Value>) -> Result<T> {
        let answer: Option<Data<T>> = self.v3(method, path, body).await?;
        answer.map(|a| a.data).ok_or_else(|| anyhow!("Nexus Mods answered without data"))
    }

    /// Upload `file` as `file_name` and wait until the site has it. Returns
    /// the upload's id. `sent` counts the bytes; setting `stop` ends it (the
    /// session is then never finalised and expires on the server).
    pub async fn upload_file(&self, file: &Path, file_name: &str, sent: &Arc<AtomicU64>, stop: &Arc<AtomicBool>) -> Result<String> {
        let size = tokio::fs::metadata(file).await.with_context(|| format!("reading {}", file.display()))?.len();
        let session: Session =
            self.v3_data(Method::POST, "/uploads/multipart", Some(&json!({ "size_bytes": size, "filename": file_name }))).await?;
        let parts = session.part_presigned_urls.len() as u64;
        let expected = size.div_ceil(session.part_size_bytes.max(1));
        if parts != expected {
            bail!(
                "Multipart layout mismatch: server returned {parts} presigned URLs but {size} bytes at {} bytes/part needs {expected}",
                session.part_size_bytes
            );
        }
        let mut etags = Vec::new();
        for (i, url) in session.part_presigned_urls.iter().enumerate() {
            let start = i as u64 * session.part_size_bytes;
            let len = session.part_size_bytes.min(size - start);
            etags.push(self.put_part(url, file, start, len, file_name, sent, stop).await.with_context(|| format!("uploading part {} of {parts}", i + 1))?);
        }
        self.complete(&session.complete_presigned_url, &etags).await?;
        let _: Value = self.v3_data(Method::POST, &format!("/uploads/{}/finalise", session.id), None).await?;
        self.wait_available(&session.id, stop).await?;
        Ok(session.id)
    }

    /// Send `len` bytes from `start` to a presigned address. That one gets
    /// neither the API key nor the app's headers, only what it was signed for.
    #[expect(clippy::too_many_arguments, reason = "one call site; they are the part's description")]
    async fn put_part(
        &self,
        url: &str,
        file: &Path,
        start: u64,
        len: u64,
        file_name: &str,
        sent: &Arc<AtomicU64>,
        stop: &Arc<AtomicBool>,
    ) -> Result<String> {
        let build = || async {
            sent.store(start, Ordering::Relaxed);
            let mut f = tokio::fs::File::open(file).await?;
            f.seek(std::io::SeekFrom::Start(start)).await?;
            let (sent, stop) = (sent.clone(), stop.clone());
            let body = futures::stream::try_unfold((f, len), move |(mut f, left)| {
                let (sent, stop) = (sent.clone(), stop.clone());
                async move {
                    if stop.load(Ordering::Acquire) {
                        return Err(std::io::Error::other("cancelled"));
                    }
                    let mut buf = vec![0; CHUNK.min(left as usize)];
                    if buf.is_empty() {
                        return Ok(None);
                    }
                    let n = f.read(&mut buf).await?;
                    if n == 0 {
                        return Err(std::io::ErrorKind::UnexpectedEof.into());
                    }
                    buf.truncate(n);
                    sent.fetch_add(n as u64, Ordering::Relaxed);
                    Ok(Some((buf, (f, left - n as u64))))
                }
            });
            Ok(self
                .inner
                .http
                .put(url)
                .timeout(Duration::from_secs(60 * 60))
                .header("content-type", "application/octet-stream")
                .header("content-length", len)
                .header("content-disposition", format!("attachment; filename=\"{file_name}\""))
                .body(reqwest::Body::wrap_stream(body.boxed())))
        };
        let resp = retried(build, stop).await?;
        let etag = resp.headers().get("etag").and_then(|v| v.to_str().ok()).filter(|e| !e.is_empty());
        etag.map(String::from).ok_or_else(|| anyhow!("the server did not return an ETag"))
    }

    /// Close the transfer: S3's `CompleteMultipartUpload`.
    async fn complete(&self, url: &str, etags: &[String]) -> Result<()> {
        let parts: String = etags
            .iter()
            .enumerate()
            .map(|(i, etag)| format!("  <Part>\n    <PartNumber>{}</PartNumber>\n    <ETag>{etag}</ETag>\n  </Part>\n", i + 1))
            .collect();
        let xml = format!("<CompleteMultipartUpload>\n{parts}</CompleteMultipartUpload>");
        let build = || async { Ok(self.inner.http.post(url).header("content-type", "application/xml").body(xml.clone())) };
        let text = retried(build, &AtomicBool::new(false)).await?.text().await?;
        // S3 answers 200 first and may report a failure in the body.
        if text.contains("<Error>") {
            let code = text.split("<Code>").nth(1).and_then(|t| t.split("</Code>").next()).unwrap_or("unknown");
            bail!("Multipart completion reported an error: {code}");
        }
        Ok(())
    }

    /// Upstream `pollUploadAvailable`.
    async fn wait_available(&self, id: &str, stop: &AtomicBool) -> Result<()> {
        #[derive(Deserialize)]
        struct Upload {
            #[serde(default)]
            state: String,
        }
        let mut unknown = 0;
        for _ in 0..POLL_ATTEMPTS {
            if stop.load(Ordering::Acquire) {
                bail!(crate::install::Cancelled);
            }
            let upload: Upload = self.v3_data(Method::GET, &format!("/uploads/{id}"), None).await?;
            match upload.state.as_str() {
                "available" => return Ok(()),
                "created" => unknown = 0,
                other => {
                    tracing::warn!("upload {id} reported unknown state {other:?}");
                    unknown += 1;
                    if unknown >= UNKNOWN_STATES {
                        bail!("Upload {id} reported unknown state \"{other}\" {unknown} times");
                    }
                }
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
        bail!("Upload {id} did not become available within {} s", POLL_INTERVAL.as_secs() * u64::from(POLL_ATTEMPTS))
    }

    /// Make a new collection, or a new revision of `collection`, from an
    /// upload. It starts as a draft only its owner sees.
    pub async fn submit_collection(&self, collection: Option<&str>, name: &str, upload: &str, payload: &Value) -> Result<NewRevision> {
        #[derive(Deserialize)]
        struct Created {
            id: Value,
            #[serde(default)]
            slug: Option<String>,
            #[serde(default)]
            revision_id: Value,
            revision_number: u32,
            #[serde(default)]
            revision_status: String,
        }
        let body = json!({ "upload_id": upload, "collection_data": payload });
        match collection {
            None => {
                let c: Created = self.v3_data(Method::POST, "/collections", Some(&body)).await?;
                Ok(NewRevision {
                    collection_id: id_text(&c.id),
                    slug: c.slug,
                    revision_id: id_text(&c.revision_id),
                    revision: c.revision_number,
                    status: c.revision_status,
                })
            }
            Some(id) => {
                let _: Option<Value> = self.v3(Method::PATCH, &format!("/collections/{id}"), Some(&json!({ "name": name }))).await?;
                let r: Created = self.v3_data(Method::POST, &format!("/collections/{id}/revisions"), Some(&body)).await?;
                Ok(NewRevision {
                    collection_id: id.to_string(),
                    slug: None,
                    revision_id: id_text(&r.id),
                    revision: r.revision_number,
                    status: r.revision_status,
                })
            }
        }
    }
}

/// Send a transfer request, again after a network error or an answer that
/// says to try later.
async fn retried<F>(build: impl Fn() -> F, stop: &AtomicBool) -> Result<reqwest::Response>
where
    F: Future<Output = Result<reqwest::RequestBuilder>>,
{
    let mut attempt = 0;
    loop {
        let stopped = || stop.load(Ordering::Acquire);
        if stopped() {
            bail!(crate::install::Cancelled);
        }
        let failure = match build().await?.send().await {
            Ok(r) if r.status().is_success() => return Ok(r),
            Ok(r) if matches!(r.status().as_u16(), 408 | 429 | 500 | 502 | 503 | 504) => format!("the server answered HTTP {}", r.status().as_u16()),
            Ok(r) => bail!("the server answered HTTP {}", r.status().as_u16()),
            Err(_) if stopped() => bail!(crate::install::Cancelled),
            // Without the address: it is signed, so whoever has it can upload.
            Err(e) => format!("{:#}", anyhow::Error::from(e.without_url())),
        };
        if attempt == RETRIES {
            bail!(failure);
        }
        tracing::warn!("upload: {failure}; trying again");
        tokio::time::sleep(RETRY_DELAY * 2u32.pow(attempt)).await;
        attempt += 1;
    }
}
