//! The auto-updater: finds Vortex RS releases on GitHub, downloads the
//! installer, checks its SHA-256 and runs it when the user says so.
//!
//! Ports `src/main/src/extensions/autoupdater/releaseResolver.ts` (which
//! release: the highest eligible semver for the channel, never the newest by
//! date) and the updater state machine of `src/renderer/src/extensions/updater`
//! (upstream `docs/updater.md`: launch and 4-hourly checks that stay silent,
//! manual checks that always answer, patches downloaded in the background,
//! minor and major updates on "Download", "Restart Now" to install).
//!
//! Differences from upstream:
//! * releases are the fork's `vortex-rs-v*` tags (`swsvindland/Vortex`);
//! * the installer is checked against the SHA-256 published with the release
//!   (`<installer>.sha256` or `SHA256SUMS`, and GitHub's own asset digest when
//!   it has one) instead of `latest.yml`'s sha512, and again right before it runs;
//! * nothing installs on quit: the installer only runs from "Restart Now";
//! * no downgrade offers, no differential (blockmap) downloads, no analytics.

use std::cmp::Ordering as CmpOrdering;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use futures::StreamExt;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use crate::download::{Cancelled, Progress};
use crate::engine::{Engine, Level};

/// The running version (the workspace version in `Cargo.toml`).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Where releases are published (`VORTEX_RS_UPDATER_REPO` overrides).
pub const DEFAULT_REPO: &str = "swsvindland/Vortex";
/// Release tags are `vortex-rs-v<semver>`; the fork's other tags are upstream's.
pub const TAG_PREFIX: &str = "vortex-rs-v";
/// The installer puts this next to `vortex-rs.exe`. Its presence marks an
/// installed copy (upstream `identifyInstallType`: `Uninstall Vortex.exe`).
pub const UNINSTALLER_NAME: &str = "Uninstall Vortex RS.exe";
/// Upstream polls every 4 hours.
const CHECK_INTERVAL: Duration = Duration::from_secs(4 * 60 * 60);
/// The launch check waits for the window to settle.
const LAUNCH_DELAY: Duration = Duration::from_secs(5);
/// Manual checks are limited to one a minute (upstream's Settings button).
pub const MANUAL_CHECK_COOLDOWN: Duration = Duration::from_secs(60);
/// The newest releases are on the first page; upstream stops at three.
const MAX_PAGES: usize = 3;

/// The installer's file name in a release.
pub fn installer_name(version: &str) -> String {
    format!("vortex-rs-setup-{version}.exe")
}

/// `settings.update_channel` (upstream `settings.update.channel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum UpdateChannel {
    /// Releases only.
    #[default]
    #[serde(rename = "stable")]
    Stable,
    /// Pre-releases too; a newer stable release still wins over an older beta.
    #[serde(rename = "beta")]
    Beta,
    /// "No automatic updates": no launch or periodic checks. "Check now" still
    /// checks the stable channel, as upstream's does.
    #[serde(rename = "none")]
    Off,
}

impl<'de> Deserialize<'de> for UpdateChannel {
    /// Anything unknown reads as stable (upstream `toUpdateChannel`).
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(match Option::<String>::deserialize(d)?.as_deref() {
            Some("beta") => Self::Beta,
            Some("none") => Self::Off,
            _ => Self::Stable,
        })
    }
}

impl UpdateChannel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stable => "Stable",
            Self::Beta => "Beta",
            Self::Off => "No automatic updates",
        }
    }
}

// ----- GitHub's release list ------------------------------------------------

/// The fields of GitHub's release object that are used (REST `GET /repos/{repo}/releases`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GithubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub published_at: Option<String>,
    /// Release notes, Markdown.
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub html_url: Option<String>,
    #[serde(default)]
    pub assets: Vec<GithubAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GithubAsset {
    pub name: String,
    #[serde(default)]
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
    /// `sha256:<hex>`, computed by GitHub for assets uploaded since 2025.
    #[serde(default)]
    pub digest: Option<String>,
}

/// The version in a `vortex-rs-v<semver>` tag.
pub fn version_from_tag(tag: &str) -> Option<Version> {
    Version::parse(tag.strip_prefix(TAG_PREFIX)?).ok()
}

impl GithubRelease {
    pub fn version(&self) -> Option<Version> {
        version_from_tag(&self.tag_name)
    }

    /// `vortex-rs-setup-<version>.exe`.
    pub fn installer(&self) -> Option<&GithubAsset> {
        let want = installer_name(&self.version()?.to_string());
        self.assets.iter().find(|a| a.name.eq_ignore_ascii_case(&want))
    }

    /// The published SHA-256: `<installer>.sha256`, else `SHA256SUMS`.
    pub fn checksum_asset(&self) -> Option<&GithubAsset> {
        let installer = self.installer()?;
        let own = format!("{}.sha256", installer.name);
        self.assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(&own))
            .or_else(|| self.assets.iter().find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS") || a.name.eq_ignore_ascii_case("SHA256SUMS.txt")))
    }

    /// The prerelease flag and the version suffix say the same thing; when
    /// they disagree the release was mispublished and is not trusted.
    fn mismatched_prerelease(&self) -> bool {
        self.version().is_some_and(|v| self.prerelease == v.pre.is_empty())
    }

    /// Drafts, other tags and releases without an installer and its checksum
    /// are never offered.
    pub fn is_eligible(&self) -> bool {
        !self.draft && self.version().is_some() && self.installer().is_some() && self.checksum_asset().is_some() && !self.mismatched_prerelease()
    }
}

fn candidates(releases: &[GithubRelease], channel: UpdateChannel) -> impl Iterator<Item = (&GithubRelease, Version)> {
    releases
        .iter()
        .filter(|r| r.is_eligible())
        // Beta takes everything: a newer stable beats an older beta.
        .filter(move |r| channel == UpdateChannel::Beta || !r.prerelease)
        .filter_map(|r| r.version().map(|v| (r, v)))
}

/// The target release for a channel: the highest version among the eligible
/// ones. Never depends on the list's order or publish dates (upstream `pickRelease`).
pub fn pick_release(releases: &[GithubRelease], channel: UpdateChannel) -> Option<&GithubRelease> {
    let mut best: Option<(&GithubRelease, Version)> = None;
    for (r, v) in candidates(releases, channel) {
        // Build metadata doesn't count; a tie keeps the first seen.
        if best.as_ref().is_none_or(|(_, b)| v.cmp_precedence(b) == CmpOrdering::Greater) {
            best = Some((r, v));
        }
    }
    best.map(|(r, _)| r)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateKind {
    /// Same major and minor version (upstream `~current`): downloaded in the
    /// background, then offered for install.
    Patch,
    /// Minor or major: waits for "Download".
    Update,
}

/// What `target` is to the running `current` version: `None` unless newer.
/// A lower version is never offered (upstream offers one only after a
/// deliberate switch to Stable; Vortex RS doesn't).
pub fn classify(current: &Version, target: &Version) -> Option<UpdateKind> {
    if target.cmp_precedence(current) != CmpOrdering::Greater {
        return None;
    }
    Some(if target.major == current.major && target.minor == current.minor { UpdateKind::Patch } else { UpdateKind::Update })
}

/// The notes of one release the update spans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseNotes {
    pub version: String,
    /// `YYYY-MM-DD`.
    pub published: Option<String>,
    pub body: String,
}

/// An update on offer.
#[derive(Debug, Clone)]
pub struct Offer {
    pub version: String,
    pub tag: String,
    pub prerelease: bool,
    pub kind: UpdateKind,
    /// The release page on GitHub.
    pub page: String,
    pub installer: GithubAsset,
    pub checksum: GithubAsset,
    /// Every release between the running version and this one, newest first
    /// (upstream's What's New shows all of them, each under its version).
    pub notes: Vec<ReleaseNotes>,
}

impl Offer {
    /// The notes as one Markdown document, one section per version.
    pub fn notes_markdown(&self) -> String {
        if self.notes.is_empty() {
            return "No release notes were published with this version.".into();
        }
        self.notes
            .iter()
            .map(|n| match &n.published {
                Some(date) => format!("## {} ({date})\n\n{}", n.version, n.body.trim()),
                None => format!("## {}\n\n{}", n.version, n.body.trim()),
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }
}

/// The update for `current` on `channel`, if there is one (upstream `resolveUpdate`
/// with `classifyUpdate`). `Off` resolves like `Stable`: it is only used by a
/// manual check.
pub fn resolve(releases: &[GithubRelease], channel: UpdateChannel, current: &str) -> Option<Offer> {
    let channel = if channel == UpdateChannel::Off { UpdateChannel::Stable } else { channel };
    let current = Version::parse(current).ok()?;
    let picked = pick_release(releases, channel)?;
    let target = picked.version()?;
    let kind = classify(&current, &target)?;
    let mut spanned: Vec<(&GithubRelease, Version)> = candidates(releases, channel)
        .filter(|(_, v)| v.cmp_precedence(&current) == CmpOrdering::Greater && v.cmp_precedence(&target) != CmpOrdering::Greater)
        .collect();
    spanned.sort_by(|a, b| b.1.cmp_precedence(&a.1));
    let notes = spanned
        .into_iter()
        .filter_map(|(r, v)| {
            let body = r.body.as_deref().map(str::trim).filter(|b| !b.is_empty())?;
            Some(ReleaseNotes {
                version: v.to_string(),
                published: r.published_at.as_deref().and_then(|d| DateTime::parse_from_rfc3339(d).ok()).map(|d| d.format("%Y-%m-%d").to_string()),
                body: body.to_string(),
            })
        })
        .collect();
    Some(Offer {
        version: target.to_string(),
        tag: picked.tag_name.clone(),
        prerelease: picked.prerelease,
        kind,
        page: picked.html_url.clone().unwrap_or_else(|| format!("https://github.com/{DEFAULT_REPO}/releases/tag/{}", picked.tag_name)),
        installer: picked.installer()?.clone(),
        checksum: picked.checksum_asset()?.clone(),
        notes,
    })
}

/// The hash for `file_name` in a checksum file: `sha256sum` lines
/// (`<hex>  <name>`, `*<name>` in binary mode), or one bare hash.
pub fn parse_checksums(text: &str, file_name: &str) -> Option<String> {
    let is_hash = |h: &str| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit());
    let mut bare = None;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let (hash, name) = match line.split_once(char::is_whitespace) {
            Some((h, n)) => (h, Some(n.trim().trim_start_matches('*'))),
            None => (line, None),
        };
        if !is_hash(hash) {
            continue;
        }
        match name {
            Some(n) if n.eq_ignore_ascii_case(file_name) => return Some(hash.to_ascii_lowercase()),
            Some(_) => {}
            None => bare = bare.or(Some(hash.to_ascii_lowercase())),
        }
    }
    bare
}

/// Streaming SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// GitHub's unauthenticated limit (60 requests an hour) is used up.
#[derive(Debug, thiserror::Error)]
#[error("GitHub's request limit for this connection is used up until {}", .reset.with_timezone(&chrono::Local).format("%H:%M"))]
pub struct RateLimited {
    pub reset: DateTime<Utc>,
}

/// A verified installer on disk.
#[derive(Debug, Clone)]
pub struct Downloaded {
    pub path: PathBuf,
    pub sha256: String,
}

/// Talks to GitHub (or a stand-in: `VORTEX_RS_UPDATER_API_BASE`, as upstream's
/// `VORTEX_UPDATER_API_BASE`, and `VORTEX_RS_UPDATER_REPO`).
pub struct UpdateClient {
    http: reqwest::Client,
    api_base: String,
    repo: String,
}

impl UpdateClient {
    pub fn new() -> Result<Self> {
        let api_base = std::env::var("VORTEX_RS_UPDATER_API_BASE").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "https://api.github.com".into());
        let repo = std::env::var("VORTEX_RS_UPDATER_REPO").ok().filter(|s| s.contains('/')).unwrap_or_else(|| DEFAULT_REPO.into());
        Self::with(&api_base, &repo)
    }

    pub fn with(api_base: &str, repo: &str) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(format!("{}/{}", crate::nexus::APP_NAME, CURRENT_VERSION))
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .build()?;
        Ok(Self { http, api_base: api_base.trim_end_matches('/').to_string(), repo: repo.to_string() })
    }

    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// The repository's releases, newest first, following `Link: rel="next"`
    /// for at most three pages of 100.
    pub async fn releases(&self) -> Result<Vec<GithubRelease>> {
        let mut url = Some(format!("{}/repos/{}/releases?per_page=100", self.api_base, self.repo));
        let mut releases = Vec::new();
        let mut pages = 0;
        while let Some(page_url) = url.take() {
            if pages == MAX_PAGES {
                tracing::debug!(repo = self.repo, "release list truncated at {MAX_PAGES} pages");
                break;
            }
            let resp = self
                .http
                .get(&page_url)
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28")
                .send()
                .await
                .context("could not reach GitHub")?;
            let status = resp.status().as_u16();
            let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
            if (status == 403 || status == 429) && header("x-ratelimit-remaining").as_deref() == Some("0") {
                // A garbage reset header still waits a minute, not forever.
                let reset = header("x-ratelimit-reset")
                    .and_then(|s| s.parse::<i64>().ok())
                    .filter(|s| *s > 0)
                    .and_then(|s| DateTime::from_timestamp(s, 0))
                    .unwrap_or_else(|| Utc::now() + chrono::Duration::minutes(1));
                return Err(RateLimited { reset }.into());
            }
            let link = header("link");
            let body = resp.bytes().await.context("reading GitHub's answer")?;
            if !(200..300).contains(&status) {
                let snippet: String = String::from_utf8_lossy(&body).chars().take(200).collect();
                bail!("GitHub answered {status}: {snippet}");
            }
            let page: Vec<GithubRelease> = serde_json::from_slice(&body).context("GitHub's release list could not be read")?;
            releases.extend(page);
            pages += 1;
            url = next_page(link.as_deref());
        }
        Ok(releases)
    }

    /// The update on offer for `current`, if any.
    pub async fn check(&self, channel: UpdateChannel, current: &str) -> Result<Option<Offer>> {
        let releases = self.releases().await?;
        let ours = releases.iter().filter(|r| r.version().is_some()).count();
        let offer = resolve(&releases, channel, current);
        tracing::info!(repo = self.repo, releases = ours, offer = offer.as_ref().map(|o| o.version.as_str()), "update check");
        Ok(offer)
    }

    /// The SHA-256 published with the release for its installer.
    pub async fn published_sha256(&self, offer: &Offer) -> Result<String> {
        let resp = self.http.get(&offer.checksum.browser_download_url).send().await.context("could not reach GitHub")?.error_for_status()?;
        let body = resp.bytes().await?;
        anyhow::ensure!(body.len() < 64 << 10, "{} is too large to be a checksum file", offer.checksum.name);
        let text = String::from_utf8_lossy(&body);
        let hash = parse_checksums(&text, &offer.installer.name)
            .ok_or_else(|| anyhow!("{} has no SHA-256 for {}", offer.checksum.name, offer.installer.name))?;
        if let Some(github) = offer.installer.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")) {
            anyhow::ensure!(
                github.eq_ignore_ascii_case(&hash),
                "The SHA-256 published with Vortex RS {} does not match GitHub's record of the installer",
                offer.version
            );
        }
        Ok(hash)
    }

    /// Download the installer into `dir` and check it against the published
    /// SHA-256. A file that doesn't match is deleted.
    pub async fn download(&self, offer: &Offer, dir: &Path, progress: Arc<Progress>) -> Result<Downloaded> {
        let expected = self.published_sha256(offer).await?;
        tokio::fs::create_dir_all(dir).await.with_context(|| format!("creating {}", dir.display()))?;
        // `installer()` only matches `vortex-rs-setup-<semver>.exe`: a plain file name.
        let dest = dir.join(&offer.installer.name);
        if dest.is_file() {
            let path = dest.clone();
            if tokio::task::spawn_blocking(move || sha256_file(&path)).await??.eq(&expected) {
                return Ok(Downloaded { path: dest, sha256: expected });
            }
        }
        let part = dir.join(format!("{}.part", offer.installer.name));
        let result = self.fetch_to(&offer.installer.browser_download_url, &part, offer.installer.size, &progress).await;
        let actual = match result {
            Ok(hash) => hash,
            Err(e) => {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(e);
            }
        };
        if actual != expected {
            let _ = tokio::fs::remove_file(&part).await;
            bail!(
                "The downloaded installer is damaged or was changed on the way: its SHA-256 is {actual}, the release says {expected}. It was deleted."
            );
        }
        let _ = tokio::fs::remove_file(&dest).await;
        tokio::fs::rename(&part, &dest).await.with_context(|| format!("saving {}", dest.display()))?;
        Ok(Downloaded { path: dest, sha256: expected })
    }

    /// Stream `url` into `path`, hashing on the way.
    async fn fetch_to(&self, url: &str, path: &Path, size_hint: u64, progress: &Progress) -> Result<String> {
        let resp = self.http.get(url).send().await.context("could not reach GitHub")?.error_for_status()?;
        progress.total.store(resp.content_length().unwrap_or(size_hint), Ordering::Relaxed);
        progress.received.store(0, Ordering::Relaxed);
        let mut file = tokio::fs::File::create(path).await.with_context(|| format!("creating {}", path.display()))?;
        let mut hasher = Sha256::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            if progress.cancelled.load(Ordering::Relaxed) {
                bail!(Cancelled);
            }
            let chunk = chunk.context("the download was interrupted")?;
            hasher.update(&chunk);
            file.write_all(&chunk).await?;
            progress.received.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        }
        file.flush().await?;
        file.sync_all().await?;
        Ok(hex::encode(hasher.finalize()))
    }
}

/// The `rel="next"` URL of a `Link` header.
fn next_page(link: Option<&str>) -> Option<String> {
    link?.split(',').find_map(|part| {
        let (url, params) = part.split_once(';')?;
        params.contains("rel=\"next\"").then(|| url.trim().trim_start_matches('<').trim_end_matches('>').to_string())
    })
}

// ----- where this copy runs from ---------------------------------------------

/// The folder of an installed copy: the one holding the running exe, when
/// the installer's uninstaller sits next to it.
pub fn install_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.join(UNINSTALLER_NAME).is_file().then(|| dir.to_path_buf())
}

/// `VORTEX_RS_DEV_UPDATER=1` turns the updater on in a copy that was not
/// installed (upstream `VORTEX_DEV_UPDATER`): it checks and downloads, but
/// can't install.
pub fn dev_updater() -> bool {
    std::env::var("VORTEX_RS_DEV_UPDATER").is_ok_and(|v| v == "1")
}

/// Run the installer for the copy in `dir`: visible, in update mode (no
/// questions, Vortex RS starts again when it is done). `/D=` must come last
/// and unquoted, spaces and all (NSIS).
#[cfg(windows)]
fn launch_installer(installer: &Path, dir: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new(installer)
        .arg("/UPDATE")
        .raw_arg(format!("/D={}", dir.display()))
        .spawn()
        .with_context(|| format!("starting {}", installer.display()))?;
    Ok(())
}

#[cfg(not(windows))]
fn launch_installer(_installer: &Path, _dir: &Path) -> Result<()> {
    bail!("Vortex RS installs updates on Windows only")
}

/// Leftovers in the updates folder: partial downloads, and installers for
/// this version or older (the update they carried is done).
fn remove_stale_installers(dir: &Path) {
    let Ok(current) = Version::parse(CURRENT_VERSION) else { return };
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let stale = name.ends_with(".part")
            || name
                .strip_prefix("vortex-rs-setup-")
                .and_then(|n| n.strip_suffix(".exe"))
                .and_then(|v| Version::parse(v).ok())
                .is_some_and(|v| v.cmp_precedence(&current) != CmpOrdering::Greater);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

// ----- the state the UI shows ------------------------------------------------

/// One state at a time, as upstream's `UpdaterState`.
#[derive(Debug, Clone, Default)]
pub enum UpdateState {
    /// Nothing on offer (also after a check that found nothing newer).
    #[default]
    Idle,
    Checking {
        manual: bool,
    },
    /// "Vortex RS {v} is available to download".
    Available(Arc<Offer>),
    /// `visible`: the user's own click started it (a patch found by a
    /// background check downloads without a word).
    Downloading {
        offer: Arc<Offer>,
        progress: Arc<Progress>,
        visible: bool,
    },
    /// "Vortex RS {v} is ready to install".
    Ready {
        offer: Arc<Offer>,
        installer: PathBuf,
        sha256: String,
    },
    /// "Vortex RS update failed". `retry` keeps the offer for another Download.
    Failed {
        error: String,
        retry: Option<Arc<Offer>>,
    },
}

#[derive(Debug, Clone, Default)]
pub struct UpdateStatus {
    pub state: UpdateState,
    /// The updater runs: an installed copy, or `VORTEX_RS_DEV_UPDATER=1`.
    pub active: bool,
    /// Installed with the installer, so an update can be installed.
    pub installed: bool,
    pub last_check: Option<DateTime<Utc>>,
    /// The last "Check now" (one a minute).
    pub last_manual: Option<Instant>,
    /// The user closed the update notice; it comes back with the next change.
    pub dismissed: bool,
    /// First start after an update from this version ("Vortex RS was updated to …").
    pub updated_from: Option<String>,
}

impl UpdateStatus {
    /// What "Check now" says while the updater works (upstream's busy label).
    pub fn busy(&self) -> Option<&'static str> {
        match self.state {
            UpdateState::Checking { .. } => Some("Checking..."),
            UpdateState::Downloading { .. } => Some("Downloading..."),
            _ => None,
        }
    }

    pub fn can_check_now(&self) -> bool {
        self.active && self.busy().is_none() && self.last_manual.is_none_or(|t| t.elapsed() >= MANUAL_CHECK_COOLDOWN)
    }
}

impl Engine {
    /// Set the updater up for this run: note an update that just happened,
    /// clear old installers, and (when active) check at launch and every 4 hours.
    pub fn start_updater(self: &Arc<Self>) {
        let installed = install_dir().is_some();
        let active = installed || dev_updater();
        let previous = self.snapshot().settings.last_version.clone();
        let updated_from = previous.clone().filter(|p| {
            matches!((Version::parse(p), Version::parse(CURRENT_VERSION)), (Ok(p), Ok(c)) if c.cmp_precedence(&p) == CmpOrdering::Greater)
        });
        if previous.as_deref() != Some(CURRENT_VERSION) {
            let _ = self.update_settings(|s| s.last_version = Some(CURRENT_VERSION.to_string()));
        }
        remove_stale_installers(&self.paths.updates());
        self.mutate(|s| {
            s.update.active = active;
            s.update.installed = installed;
            s.update.updated_from = updated_from;
        });
        tracing::info!(active, installed, version = CURRENT_VERSION, "updater initialized");
        if !active {
            return;
        }
        let this = self.clone();
        self.spawn(async move {
            tokio::time::sleep(LAUNCH_DELAY).await;
            loop {
                if this.snapshot().settings.update_channel != UpdateChannel::Off {
                    this.check_for_update(false);
                }
                tokio::time::sleep(CHECK_INTERVAL).await;
            }
        });
    }

    /// Look for an update. Background checks (`manual == false`) stay silent
    /// unless they find one; a manual check always answers. Ignored while a
    /// check or a download runs.
    pub fn check_for_update(self: &Arc<Self>, manual: bool) {
        let (status, channel) = {
            let s = self.snapshot();
            (s.update.clone(), s.settings.update_channel)
        };
        if !status.active || status.busy().is_some() {
            return;
        }
        let previous = status.state.clone();
        self.mutate(|s| {
            s.update.state = UpdateState::Checking { manual };
            if manual {
                s.update.last_manual = Some(Instant::now());
                s.update.dismissed = false;
            }
        });
        let this = self.clone();
        self.spawn(async move {
            let result = async { UpdateClient::new()?.check(channel, CURRENT_VERSION).await }.await;
            this.finish_check(result, previous, manual);
            Ok(())
        });
    }

    fn finish_check(self: &Arc<Self>, result: Result<Option<Offer>>, previous: UpdateState, manual: bool) {
        match result {
            Ok(None) => {
                self.mutate(|s| {
                    s.update.state = UpdateState::Idle;
                    s.update.last_check = Some(Utc::now());
                });
                if manual {
                    self.notify(Level::Success, format!("Vortex RS {CURRENT_VERSION} is up to date"));
                }
            }
            Ok(Some(offer)) => {
                // A staged installer survives a re-check that finds the same version.
                if let UpdateState::Ready { offer: staged, .. } = &previous
                    && staged.version == offer.version
                {
                    self.mutate(|s| {
                        s.update.state = previous.clone();
                        s.update.last_check = Some(Utc::now());
                        if manual {
                            s.update.dismissed = false;
                        }
                    });
                    return;
                }
                let same_as_before = matches!(&previous, UpdateState::Available(o) if o.version == offer.version);
                let offer = Arc::new(offer);
                self.mutate(|s| {
                    s.update.state = UpdateState::Available(offer.clone());
                    s.update.last_check = Some(Utc::now());
                    if manual || !same_as_before {
                        s.update.dismissed = false;
                    }
                });
                // Patches download on their own (upstream `shouldAutoDownload`:
                // installed copies only); a manual check shows the download.
                if offer.kind == UpdateKind::Patch && self.snapshot().update.installed {
                    self.start_update_download(manual);
                }
            }
            Err(e) => {
                tracing::warn!("update check failed: {e:#}");
                self.mutate(|s| {
                    // Offline is normal: a background check changes nothing.
                    s.update.state = if manual { UpdateState::Failed { error: format!("{e:#}"), retry: None } } else { previous };
                    if manual {
                        s.update.dismissed = false;
                    }
                });
            }
        }
    }

    /// "Download": fetch the offered installer and check its SHA-256.
    pub fn download_update(self: &Arc<Self>) {
        self.start_update_download(true);
    }

    fn start_update_download(self: &Arc<Self>, visible: bool) {
        let offer = match self.snapshot().update.state.clone() {
            UpdateState::Available(o) => o,
            UpdateState::Failed { retry: Some(o), .. } => o,
            _ => return,
        };
        let progress = Arc::new(Progress::default());
        self.mutate(|s| {
            s.update.state = UpdateState::Downloading { offer: offer.clone(), progress: progress.clone(), visible };
            if visible {
                s.update.dismissed = false;
            }
        });
        let this = self.clone();
        let dir = self.paths.updates();
        self.spawn(async move {
            let started = Instant::now();
            let result = async { UpdateClient::new()?.download(&offer, &dir, progress.clone()).await }.await;
            match result {
                Ok(done) => {
                    tracing::info!(version = offer.version, file = %done.path.display(), took = ?started.elapsed(), "update downloaded and verified");
                    this.mutate(|s| {
                        s.update.state = UpdateState::Ready { offer, installer: done.path, sha256: done.sha256 };
                        s.update.dismissed = false;
                    });
                }
                // Closing the download cancels it; nothing is offered again
                // until the next check.
                Err(e) if e.is::<Cancelled>() => {
                    tracing::info!(version = offer.version, "update download cancelled");
                    this.mutate(|s| {
                        s.update.state = UpdateState::Available(offer);
                        s.update.dismissed = true;
                    });
                }
                Err(e) => {
                    tracing::warn!(version = offer.version, "update download failed: {e:#}");
                    this.mutate(|s| {
                        s.update.state = UpdateState::Failed { error: format!("{e:#}"), retry: Some(offer) };
                        s.update.dismissed = false;
                    });
                }
            }
            Ok(())
        });
    }

    pub fn cancel_update_download(&self) {
        if let UpdateState::Downloading { progress, .. } = &self.snapshot().update.state {
            progress.cancel();
        }
    }

    /// Hide the update notice until something changes.
    pub fn dismiss_update(&self) {
        self.mutate(|s| s.update.dismissed = true);
    }

    pub fn dismiss_updated_notice(&self) {
        self.mutate(|s| s.update.updated_from = None);
    }

    /// "Restart Now": run the downloaded installer for this copy. Only ever
    /// called from the user's click. The caller quits right after, so the
    /// installer can replace the files.
    pub fn install_update(&self) -> Result<()> {
        let UpdateState::Ready { offer, installer, sha256 } = self.snapshot().update.state.clone() else {
            bail!("No update is ready to install");
        };
        let dir = install_dir().ok_or_else(|| {
            anyhow!(
                "This copy of Vortex RS was not installed with its installer, so it can't install updates. The installer for {} was downloaded to {}.",
                offer.version,
                installer.display()
            )
        })?;
        // It sat in the data folder since the download: check it again.
        let now = sha256_file(&installer)?;
        if now != sha256 {
            let _ = std::fs::remove_file(&installer);
            let error = format!("The downloaded installer for Vortex RS {} changed since it was checked, so it was deleted. Download it again.", offer.version);
            self.mutate(|s| {
                s.update.state = UpdateState::Failed { error: error.clone(), retry: Some(offer.clone()) };
                s.update.dismissed = false;
            });
            bail!(error);
        }
        self.flush();
        launch_installer(&installer, &dir)?;
        tracing::info!(version = offer.version, installer = %installer.display(), "installer started; quitting");
        Ok(())
    }
}

#[cfg(test)]
mod tests;
