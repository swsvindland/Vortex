//! Nexus Mods API client (port of `nexus_integration` + `@nexusmods/nexus-api`).
//!
//! Authentication uses the user's personal API key (`apikey` header). Upstream
//! Vortex logs in with OAuth using the client id Nexus registered for Vortex;
//! this port identifies itself as its own application instead, so OAuth can be
//! added once it has its own registered client.

pub mod browse;
pub mod community;
pub mod file_versions;
pub mod nxm;
pub mod updates;
pub mod v3;

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub const API_BASE: &str = "https://api.nexusmods.com";
pub const WEBSITE: &str = "https://www.nexusmods.com";
pub const API_KEYS_PAGE: &str = "https://www.nexusmods.com/settings/api-keys";
pub const APP_NAME: &str = "Vortex-RS";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const PROTOCOL_VERSION: &str = "1.7.3";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UserInfo {
    pub user_id: u64,
    pub name: String,
    pub is_premium: bool,
    pub is_supporter: bool,
    pub profile_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DownloadUrl {
    #[serde(rename = "URI")]
    pub uri: String,
    pub name: String,
    pub short_name: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct FileInfo {
    pub file_id: u64,
    pub name: String,
    pub version: Option<String>,
    pub category_id: Option<u32>,
    pub category_name: Option<String>,
    pub size_kb: Option<u64>,
    pub size_in_bytes: Option<u64>,
    pub file_name: String,
    pub uploaded_timestamp: Option<i64>,
    pub mod_version: Option<String>,
    pub is_primary: Option<bool>,
    pub description: Option<String>,
    #[serde(default)]
    pub changelog_html: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct FileUpdate {
    pub new_file_id: u64,
    pub new_file_name: String,
    pub old_file_id: u64,
    pub old_file_name: String,
    pub uploaded_timestamp: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ModFiles {
    pub files: Vec<FileInfo>,
    #[serde(default)]
    pub file_updates: Vec<FileUpdate>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ModInfo {
    pub mod_id: u64,
    pub name: Option<String>,
    pub summary: Option<String>,
    pub version: Option<String>,
    pub author: Option<String>,
    pub picture_url: Option<String>,
    pub category_id: Option<u32>,
    pub domain_name: Option<String>,
    pub status: Option<String>,
    pub available: Option<bool>,
    pub updated_timestamp: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct RateLimits {
    pub hourly_remaining: Option<i64>,
    pub daily_remaining: Option<i64>,
}

#[derive(Debug, thiserror::Error)]
pub enum NexusError {
    #[error("not logged in to Nexus Mods")]
    NotLoggedIn,
    #[error("Nexus Mods rate limit reached; try again later")]
    RateLimited,
    #[error("Nexus Mods refused the request (HTTP {status}): {message}")]
    Http { status: u16, message: String },
    #[error("{0}")]
    GraphQl(String),
}

/// Client-side token bucket matching `@nexusmods/nexus-api`'s Quota:
/// 500 tokens, one token back every 50 ms.
struct Quota {
    tokens: f64,
    last: Instant,
}

impl Quota {
    const MAX: f64 = 500.0;
    const RATE_PER_SEC: f64 = 20.0;

    fn take(&mut self) -> Duration {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * Self::RATE_PER_SEC).min(Self::MAX);
        self.tokens -= 1.0;
        if self.tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64(-self.tokens / Self::RATE_PER_SEC)
        }
    }
}

#[derive(Clone)]
pub struct NexusClient {
    inner: Arc<Inner>,
}

struct Inner {
    http: reqwest::Client,
    api_key: Mutex<Option<String>>,
    user: Mutex<Option<UserInfo>>,
    quota: Mutex<Quota>,
    limits: Mutex<RateLimits>,
    /// Tests: a local server answering in place of the API.
    #[cfg(test)]
    test_base: Mutex<Option<String>>,
}

fn user_agent() -> String {
    format!(
        "{APP_NAME}/{APP_VERSION} ({}; {})",
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

impl NexusClient {
    pub fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(user_agent())
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            inner: Arc::new(Inner {
                http,
                api_key: Mutex::new(None),
                user: Mutex::new(None),
                quota: Mutex::new(Quota { tokens: Quota::MAX, last: Instant::now() }),
                limits: Mutex::new(RateLimits::default()),
                #[cfg(test)]
                test_base: Mutex::new(None),
            }),
        })
    }

    fn api_base(&self) -> String {
        #[cfg(test)]
        if let Some(base) = self.inner.test_base.lock().clone() {
            return base;
        }
        API_BASE.to_string()
    }

    /// Tests: send v1 API requests to `base` (a local server) instead.
    #[cfg(test)]
    pub(crate) fn use_test_api(&self, base: &str) {
        *self.inner.test_base.lock() = Some(base.to_string());
    }

    pub fn set_api_key(&self, key: Option<String>) {
        *self.inner.api_key.lock() = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
        *self.inner.user.lock() = None;
    }

    pub fn has_api_key(&self) -> bool {
        self.inner.api_key.lock().is_some()
    }

    pub fn user(&self) -> Option<UserInfo> {
        self.inner.user.lock().clone()
    }

    pub fn rate_limits(&self) -> RateLimits {
        self.inner.limits.lock().clone()
    }

    fn request(&self, method: reqwest::Method, url: &str) -> Result<reqwest::RequestBuilder> {
        let key = self.inner.api_key.lock().clone().ok_or(NexusError::NotLoggedIn)?;
        Ok(self.bare_request(method, url).header("apikey", key))
    }

    /// A request anybody may make (browsing): with the key if there is one.
    fn open_request(&self, method: reqwest::Method, url: &str) -> reqwest::RequestBuilder {
        let key = self.inner.api_key.lock().clone();
        let request = self.bare_request(method, url);
        match key {
            Some(key) => request.header("apikey", key),
            None => request,
        }
    }

    fn bare_request(&self, method: reqwest::Method, url: &str) -> reqwest::RequestBuilder {
        self.inner
            .http
            .request(method, url)
            .header("Application-Name", APP_NAME)
            .header("Application-Version", APP_VERSION)
            .header("Protocol-Version", PROTOCOL_VERSION)
            .header("Accept", "application/json")
    }

    async fn wait_quota(&self) {
        let delay = self.inner.quota.lock().take();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }

    fn record_limits(&self, resp: &reqwest::Response) {
        let h = resp.headers();
        let get = |name: &str| h.get(name).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
        if let (Some(hourly), Some(daily)) = (get("x-rl-hourly-remaining"), get("x-rl-daily-remaining")) {
            *self.inner.limits.lock() = RateLimits { hourly_remaining: Some(hourly), daily_remaining: Some(daily) };
        }
    }

    /// Send with quota, 429 back-off (2 retries) and error mapping.
    async fn send_json<T: DeserializeOwned>(&self, build: impl Fn() -> Result<reqwest::RequestBuilder>) -> Result<T> {
        let mut attempt = 0;
        loop {
            self.wait_quota().await;
            let resp = crate::download::send(build()?).await.context("contacting Nexus Mods")?;
            self.record_limits(&resp);
            let status = resp.status();
            if status.as_u16() == 429 {
                attempt += 1;
                if attempt > 2 {
                    return Err(NexusError::RateLimited.into());
                }
                tokio::time::sleep(Duration::from_secs(attempt)).await;
                continue;
            }
            let text = resp.text().await?;
            if !status.is_success() {
                let message = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| {
                        v.get("message").or_else(|| v.get("error")).and_then(|m| m.as_str()).map(String::from)
                    })
                    .unwrap_or_else(|| text.chars().take(200).collect());
                return Err(NexusError::Http { status: status.as_u16(), message }.into());
            }
            return serde_json::from_str(&text)
                .with_context(|| format!("unexpected response from Nexus Mods: {}", text.chars().take(200).collect::<String>()));
        }
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let url = format!("{}{path}", self.api_base());
        self.send_json(|| self.request(reqwest::Method::GET, &url)).await
    }

    /// GET /v1/users/validate — checks the key and reads membership.
    pub async fn validate(&self) -> Result<UserInfo> {
        #[derive(Deserialize)]
        struct Validate {
            user_id: u64,
            name: String,
            is_premium: bool,
            is_supporter: bool,
            profile_url: Option<String>,
        }
        let v: Validate = self.get("/v1/users/validate").await?;
        let info = UserInfo {
            user_id: v.user_id,
            name: v.name,
            is_premium: v.is_premium,
            is_supporter: v.is_supporter,
            profile_url: v.profile_url,
        };
        *self.inner.user.lock() = Some(info.clone());
        Ok(info)
    }

    pub async fn mod_info(&self, game: &str, mod_id: u64) -> Result<ModInfo> {
        self.get(&format!("/v1/games/{game}/mods/{mod_id}")).await
    }

    pub async fn file_info(&self, game: &str, mod_id: u64, file_id: u64) -> Result<FileInfo> {
        self.get(&format!("/v1/games/{game}/mods/{mod_id}/files/{file_id}")).await
    }

    pub async fn mod_files(&self, game: &str, mod_id: u64) -> Result<ModFiles> {
        self.get(&format!("/v1/games/{game}/mods/{mod_id}/files")).await
    }

    /// CDN links for a mod file. Premium users (or files with direct downloads
    /// enabled) pass `key = None`; free users pass the key/expires from the
    /// website-generated nxm link.
    pub async fn download_links(
        &self,
        game: &str,
        mod_id: u64,
        file_id: u64,
        key: Option<(&str, i64)>,
    ) -> Result<Vec<DownloadUrl>> {
        let mut path = format!("/v1/games/{game}/mods/{mod_id}/files/{file_id}/download_link");
        if let Some((key, expires)) = key {
            path.push_str(&format!("?key={key}&expires={expires}"));
        }
        let links: Vec<DownloadUrl> = self.get(&path).await?;
        if links.is_empty() {
            bail!("Nexus Mods returned no download location for file {file_id}");
        }
        Ok(links)
    }

    /// POST /v2/graphql
    pub async fn graphql<T: DeserializeOwned>(&self, query: &str, variables: Value, root: &str) -> Result<T> {
        if !self.has_api_key() {
            return Err(NexusError::NotLoggedIn.into());
        }
        self.open_graphql(query, variables, root).await
    }

    /// The same without needing a login.
    async fn open_graphql<T: DeserializeOwned>(&self, query: &str, variables: Value, root: &str) -> Result<T> {
        let url = format!("{}/v2/graphql", self.api_base());
        let body = json!({ "query": query, "variables": variables });
        let resp: Value = self
            .send_json(|| Ok(self.open_request(reqwest::Method::POST, &url).json(&body)))
            .await?;
        if let Some(errors) = resp.get("errors").and_then(|e| e.as_array()).filter(|e| !e.is_empty()) {
            let msg = errors
                .iter()
                .map(|e| {
                    let code = e.pointer("/extensions/code").and_then(|c| c.as_str()).unwrap_or("");
                    let m = e.get("message").and_then(|m| m.as_str()).unwrap_or("unknown error");
                    if code.is_empty() { m.to_string() } else { format!("{m} ({code})") }
                })
                .collect::<Vec<_>>()
                .join("; ");
            if resp.pointer(&format!("/data/{root}")).map_or(true, Value::is_null) {
                return Err(NexusError::GraphQl(msg).into());
            }
            tracing::warn!(errors = %msg, "partial GraphQL errors");
        }
        let data = resp
            .pointer(&format!("/data/{root}"))
            .cloned()
            .ok_or_else(|| anyhow!("GraphQL response missing data.{root}"))?;
        serde_json::from_value(data).with_context(|| format!("decoding GraphQL {root}"))
    }

    /// Follow a collection revision's `downloadLink` (server-relative path) to CDN links.
    pub async fn collection_download_links(&self, download_link: &str) -> Result<Vec<DownloadUrl>> {
        #[derive(Deserialize)]
        struct Reply {
            download_links: Option<Vec<DownloadUrl>>,
            download_link: Option<DownloadUrl>,
        }
        let url = if download_link.starts_with("http") {
            download_link.to_string()
        } else {
            format!("{API_BASE}{download_link}")
        };
        // The endpoint has answered both as an object and as a bare array.
        let v: Value = self.send_json(|| self.request(reqwest::Method::GET, &url)).await?;
        let links = if v.is_array() {
            serde_json::from_value::<Vec<DownloadUrl>>(v)?
        } else {
            let r: Reply = serde_json::from_value(v)?;
            r.download_links.or(r.download_link.map(|l| vec![l])).unwrap_or_default()
        };
        if links.is_empty() {
            bail!("Nexus Mods returned no download location for the collection");
        }
        Ok(links)
    }

    /// Mods of a game changed within `period` (`1d`, `1w` or `1m`), upstream
    /// `getRecentlyUpdatedMods`.
    pub async fn updated_mods(&self, game: &str, period: &str) -> Result<Vec<updates::UpdatedMod>> {
        self.get(&format!("/v1/games/{game}/mods/updated.json?period={period}")).await
    }

    /// The files tab of a mod page.
    pub fn mod_files_page_url(game: &str, mod_id: u64) -> String {
        format!("{WEBSITE}/{game}/mods/{mod_id}?tab=files")
    }

    /// Website page where a free user clicks "slow download" for one file.
    pub fn file_page_url(game: &str, mod_id: u64, file_id: u64) -> String {
        format!("{WEBSITE}/{game}/mods/{mod_id}?tab=files&file_id={file_id}&nmm=1")
    }
}
