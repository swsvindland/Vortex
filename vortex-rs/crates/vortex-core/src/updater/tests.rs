//! Tests against `fixtures/releases.json`: GitHub's REST answer for a
//! release list. The three `v2.12.0*` entries are a recorded answer from
//! `GET /repos/Nexus-Mods/Vortex/releases` (fields trimmed, notes cut to
//! three lines); the `vortex-rs-v*` entries have the same shape and stand in
//! for the fork, whose list was empty (`[]`) when this was recorded
//! (2026-12-18). They mix publish dates and versions on purpose, as upstream's
//! `releaseResolver.test.ts` does.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use super::*;

const FIXTURE: &str = include_str!("fixtures/releases.json");

fn releases() -> Vec<GithubRelease> {
    serde_json::from_str(FIXTURE).unwrap()
}

fn tag(r: Option<&GithubRelease>) -> Option<&str> {
    r.map(|r| r.tag_name.as_str())
}

#[test]
fn reads_githubs_release_objects() {
    let all = releases();
    assert_eq!(all.len(), 12);
    let upstream = all.iter().find(|r| r.tag_name == "v2.12.0").unwrap();
    assert!(upstream.assets.iter().any(|a| a.digest.as_deref().is_some_and(|d| d.starts_with("sha256:"))));
    // Upstream's own tags are not ours.
    assert!(upstream.version().is_none());
    assert!(!upstream.is_eligible());
}

#[test]
fn picks_the_highest_version_per_channel_whatever_the_dates() {
    let all = releases();
    // 0.2.2 has no checksum and 0.5.0 is flagged pre-release without a suffix.
    assert_eq!(tag(pick_release(&all, UpdateChannel::Stable)), Some("vortex-rs-v0.2.1"));
    assert_eq!(tag(pick_release(&all, UpdateChannel::Beta)), Some("vortex-rs-v0.3.0-beta.2"));
}

#[test]
fn a_newer_stable_beats_an_older_beta_on_the_beta_channel() {
    let mut all = releases();
    all.retain(|r| r.tag_name != "vortex-rs-v0.3.0-beta.2" && r.tag_name != "vortex-rs-v0.3.0-beta.1");
    assert_eq!(tag(pick_release(&all, UpdateChannel::Beta)), Some("vortex-rs-v0.2.1"));
}

#[test]
fn drafts_mispublished_unversioned_and_unverifiable_releases_are_never_offered() {
    let all = releases();
    let by_tag = |t: &str| all.iter().find(|r| r.tag_name == t).unwrap();
    assert!(!by_tag("vortex-rs-v0.4.0").is_eligible(), "draft");
    assert!(!by_tag("vortex-rs-v0.5.0").is_eligible(), "pre-release flag without a version suffix");
    assert!(!by_tag("vortex-rs-v0.2.2").is_eligible(), "no published checksum");
    assert!(!by_tag("vortex-rs-vnext").is_eligible(), "not a version");
    assert!(by_tag("vortex-rs-v0.2.0").is_eligible(), "SHA256SUMS instead of <installer>.sha256");
    assert_eq!(by_tag("vortex-rs-v0.2.0").checksum_asset().unwrap().name, "SHA256SUMS");
    assert_eq!(by_tag("vortex-rs-v0.2.1").checksum_asset().unwrap().name, "vortex-rs-setup-0.2.1.exe.sha256");
    assert!(pick_release(&[], UpdateChannel::Beta).is_none());
    let drafts: Vec<GithubRelease> = all.iter().filter(|r| r.draft).cloned().collect();
    assert!(pick_release(&drafts, UpdateChannel::Stable).is_none());
}

#[test]
fn classifies_patches_updates_and_older_versions() {
    let v = |s: &str| Version::parse(s).unwrap();
    assert_eq!(classify(&v("0.2.0"), &v("0.2.1")), Some(UpdateKind::Patch));
    assert_eq!(classify(&v("0.2.0"), &v("0.2.1-beta.1")), Some(UpdateKind::Patch));
    assert_eq!(classify(&v("0.1.0"), &v("0.2.1")), Some(UpdateKind::Update));
    assert_eq!(classify(&v("0.9.3"), &v("1.0.0")), Some(UpdateKind::Update));
    assert_eq!(classify(&v("0.2.1"), &v("0.2.1")), None);
    assert_eq!(classify(&v("0.2.1"), &v("0.2.1+build.7")), None, "build metadata doesn't count");
    assert_eq!(classify(&v("0.3.0-beta.2"), &v("0.2.1")), None, "never a downgrade");
}

#[test]
fn resolves_the_offer_with_the_notes_of_every_version_it_spans() {
    let all = releases();
    let offer = resolve(&all, UpdateChannel::Stable, "0.1.0").unwrap();
    assert_eq!(offer.version, "0.2.1");
    assert_eq!(offer.kind, UpdateKind::Update);
    assert_eq!(offer.installer.name, "vortex-rs-setup-0.2.1.exe");
    assert_eq!(offer.page, "https://github.com/swsvindland/Vortex/releases/tag/vortex-rs-v0.2.1");
    let versions: Vec<&str> = offer.notes.iter().map(|n| n.version.as_str()).collect();
    assert_eq!(versions, ["0.2.1", "0.2.0"]);
    assert_eq!(offer.notes[0].published.as_deref(), Some("2026-12-09"));
    let md = offer.notes_markdown();
    assert!(md.starts_with("## 0.2.1 (2026-12-09)\n\n### Fixed"), "{md}");
    assert!(md.contains("## 0.2.0 (2026-12-01)"));

    let beta = resolve(&all, UpdateChannel::Beta, "0.2.0").unwrap();
    assert_eq!(beta.version, "0.3.0-beta.2");
    assert!(beta.prerelease);
    let versions: Vec<&str> = beta.notes.iter().map(|n| n.version.as_str()).collect();
    assert_eq!(versions, ["0.3.0-beta.2", "0.3.0-beta.1", "0.2.1"]);

    assert_eq!(resolve(&all, UpdateChannel::Stable, "0.2.0").unwrap().kind, UpdateKind::Patch);
    // "Check now" with updates off looks at stable.
    assert_eq!(resolve(&all, UpdateChannel::Off, "0.1.0").unwrap().version, "0.2.1");
    assert!(resolve(&all, UpdateChannel::Stable, "0.2.1").is_none());
    assert!(resolve(&all, UpdateChannel::Stable, "0.3.0-beta.2").is_none());
    // The fork's list as recorded: nothing published yet.
    assert!(resolve(&serde_json::from_str::<Vec<GithubRelease>>("[]").unwrap(), UpdateChannel::Stable, "0.1.0").is_none());
}

#[test]
fn parses_sha256sum_files() {
    let h = "a".repeat(64);
    let other = "b".repeat(64);
    assert_eq!(parse_checksums(&format!("{h}  vortex-rs-setup-0.2.1.exe\n"), "vortex-rs-setup-0.2.1.exe"), Some(h.clone()));
    assert_eq!(parse_checksums(&format!("{h} *vortex-rs-setup-0.2.1.exe"), "vortex-rs-setup-0.2.1.exe"), Some(h.clone()));
    let sums = format!("# SHA-256\n{other}  vortex-rs-0.2.1-symbols.zip\n{}  VORTEX-RS-SETUP-0.2.1.EXE\n", h.to_uppercase());
    assert_eq!(parse_checksums(&sums, "vortex-rs-setup-0.2.1.exe"), Some(h.clone()));
    assert_eq!(parse_checksums(&format!("{h}\n"), "anything.exe"), Some(h.clone()));
    assert_eq!(parse_checksums(&format!("{other}  something-else.exe"), "vortex-rs-setup-0.2.1.exe"), None);
    assert_eq!(parse_checksums("not a hash  vortex-rs-setup-0.2.1.exe", "vortex-rs-setup-0.2.1.exe"), None);
}

#[test]
fn reads_the_channel_leniently() {
    let read = |s: &str| serde_json::from_str::<UpdateChannel>(s).unwrap();
    assert_eq!(read("\"beta\""), UpdateChannel::Beta);
    assert_eq!(read("\"none\""), UpdateChannel::Off);
    assert_eq!(read("\"next\""), UpdateChannel::Stable, "retired channel");
    assert_eq!(read("null"), UpdateChannel::Stable);
    assert_eq!(serde_json::to_string(&UpdateChannel::Off).unwrap(), "\"none\"");
}

#[test]
fn follows_link_headers() {
    let link = r#"<https://api.github.com/repositories/1/releases?per_page=100&page=2>; rel="next", <https://api.github.com/repositories/1/releases?per_page=100&page=9>; rel="last""#;
    assert_eq!(next_page(Some(link)).as_deref(), Some("https://api.github.com/repositories/1/releases?per_page=100&page=2"));
    assert_eq!(next_page(Some(r#"<https://x/releases?page=1>; rel="prev""#)), None);
    assert_eq!(next_page(None), None);
}

#[test]
fn removes_only_stale_installers() {
    let dir = tempfile::tempdir().unwrap();
    let current = Version::parse(CURRENT_VERSION).unwrap();
    let newer = format!("{}.{}.{}", current.major, current.minor, current.patch + 1);
    for name in [installer_name(CURRENT_VERSION), installer_name("0.0.1"), installer_name(&newer), "x.exe.part".into(), "notes.txt".into()] {
        std::fs::write(dir.path().join(name), b"x").unwrap();
    }
    remove_stale_installers(dir.path());
    let mut left: Vec<String> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, [String::from("notes.txt"), installer_name(&newer)]);
}

// ----- over HTTP, against a stand-in for GitHub ------------------------------

fn payload(version: &str) -> Vec<u8> {
    // The fixture's installer digests are the SHA-256 of this.
    format!("{} test payload", installer_name(version)).into_bytes()
}

/// A tiny HTTP/1.1 server answering GitHub's routes from the fixture, with
/// download URLs pointed at itself and the list split into two pages.
struct FakeGithub {
    base: String,
    requests: Arc<parking_lot::Mutex<Vec<String>>>,
}

impl FakeGithub {
    fn start(mut releases: serde_json::Value, rate_limited: bool, tamper: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let text = serde_json::to_string(&releases).unwrap().replace("https://github.com/swsvindland/Vortex/releases/download/", &format!("{base}/download/"));
        releases = serde_json::from_str(&text).unwrap();
        let list = releases.as_array().unwrap().clone();
        let (first, second) = list.split_at(list.len().min(5));
        let (first, second) = (serde_json::to_vec(first).unwrap(), serde_json::to_vec(second).unwrap());
        let requests = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let seen = requests.clone();
        let next = format!("<{base}/repos/swsvindland/Vortex/releases?per_page=100&page=2>; rel=\"next\"");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req.split_whitespace().nth(1).unwrap_or("").to_string();
                seen.lock().push(path.clone());
                let (status, headers, body): (&str, String, Vec<u8>) = if path.starts_with("/repos/swsvindland/Vortex/releases") {
                    if rate_limited {
                        ("403 Forbidden", "x-ratelimit-remaining: 0\r\nx-ratelimit-reset: 1893456000\r\n".into(), b"{\"message\":\"API rate limit exceeded\"}".to_vec())
                    } else if path.contains("page=2") {
                        ("200 OK", String::new(), second.clone())
                    } else {
                        ("200 OK", format!("link: {next}\r\n"), first.clone())
                    }
                } else if let Some(file) = path.strip_prefix("/download/") {
                    let (tag, name) = file.split_once('/').unwrap();
                    let version = tag.strip_prefix(TAG_PREFIX).unwrap();
                    let installer = installer_name(version);
                    let hash = hex::encode(Sha256::digest(payload(version)));
                    if name == installer {
                        let mut bytes = payload(version);
                        if tamper {
                            bytes[0] ^= 1;
                        }
                        ("200 OK", String::new(), bytes)
                    } else if name.ends_with(".sha256") {
                        ("200 OK", String::new(), format!("{hash}  {installer}\n").into_bytes())
                    } else if name == "SHA256SUMS" {
                        ("200 OK", String::new(), format!("{}  other.zip\n{hash} *{installer}\n", "0".repeat(64)).into_bytes())
                    } else {
                        ("404 Not Found", String::new(), Vec::new())
                    }
                } else {
                    ("404 Not Found", String::new(), Vec::new())
                };
                let head = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n{headers}\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&body);
            }
        });
        Self { base, requests }
    }

    fn client(&self) -> UpdateClient {
        UpdateClient::with(&self.base, DEFAULT_REPO).unwrap()
    }
}

fn fixture_value() -> serde_json::Value {
    serde_json::from_str(FIXTURE).unwrap()
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

#[test]
fn checks_over_http_across_pages() {
    let github = FakeGithub::start(fixture_value(), false, false);
    let offer = runtime().block_on(github.client().check(UpdateChannel::Stable, "0.1.0")).unwrap().unwrap();
    // 0.2.1 is on the first page, 0.2.0's notes on the second.
    assert_eq!(offer.version, "0.2.1");
    assert_eq!(offer.notes.len(), 2);
    let requests = github.requests.lock().clone();
    assert_eq!(requests, ["/repos/swsvindland/Vortex/releases?per_page=100", "/repos/swsvindland/Vortex/releases?per_page=100&page=2"]);
}

#[test]
fn a_rate_limit_is_reported_as_such() {
    let github = FakeGithub::start(fixture_value(), true, false);
    let err = runtime().block_on(github.client().releases()).unwrap_err();
    let limited = err.downcast_ref::<RateLimited>().expect("a RateLimited error");
    assert_eq!(limited.reset.timestamp(), 1893456000);
}

#[test]
fn downloads_and_verifies_the_installer() {
    let github = FakeGithub::start(fixture_value(), false, false);
    let rt = runtime();
    let client = github.client();
    let dir = tempfile::tempdir().unwrap();
    // The second time the verified file already there is used again.
    for (current, fetched) in [("0.1.0", payload("0.2.1").len() as u64), ("0.1.9", 0)] {
        let offer = rt.block_on(client.check(UpdateChannel::Stable, current)).unwrap().unwrap();
        assert_eq!(offer.version, "0.2.1");
        let progress = Arc::new(Progress::default());
        let done = rt.block_on(client.download(&offer, dir.path(), progress.clone())).unwrap();
        assert_eq!(done.path, dir.path().join("vortex-rs-setup-0.2.1.exe"));
        assert_eq!(std::fs::read(&done.path).unwrap(), payload("0.2.1"));
        assert_eq!(done.sha256, sha256_file(&done.path).unwrap());
        assert_eq!(progress.received.load(Ordering::Relaxed), fetched);
    }
    // A release that publishes SHA256SUMS and has no GitHub digest.
    let mut only_020 = fixture_value();
    only_020.as_array_mut().unwrap().retain(|r| r["tag_name"] == "vortex-rs-v0.2.0");
    let github = FakeGithub::start(only_020, false, false);
    let offer = rt.block_on(github.client().check(UpdateChannel::Stable, "0.1.0")).unwrap().unwrap();
    assert_eq!(offer.checksum.name, "SHA256SUMS");
    let done = rt.block_on(github.client().download(&offer, dir.path(), Arc::new(Progress::default()))).unwrap();
    assert_eq!(std::fs::read(done.path).unwrap(), payload("0.2.0"));
}

#[test]
fn a_tampered_installer_is_refused_and_deleted() {
    let github = FakeGithub::start(fixture_value(), false, true);
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let offer = rt.block_on(github.client().check(UpdateChannel::Stable, "0.1.0")).unwrap().unwrap();
    let err = rt.block_on(github.client().download(&offer, dir.path(), Arc::new(Progress::default()))).unwrap_err();
    assert!(format!("{err:#}").contains("damaged or was changed"), "{err:#}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "nothing left behind");
}

#[test]
fn a_checksum_that_disagrees_with_githubs_digest_is_refused() {
    let mut releases = fixture_value();
    for r in releases.as_array_mut().unwrap() {
        if r["tag_name"] == "vortex-rs-v0.2.1" {
            r["assets"][0]["digest"] = serde_json::Value::String(format!("sha256:{}", "f".repeat(64)));
        }
    }
    let github = FakeGithub::start(releases, false, false);
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let offer = rt.block_on(github.client().check(UpdateChannel::Stable, "0.1.0")).unwrap().unwrap();
    let err = rt.block_on(github.client().download(&offer, dir.path(), Arc::new(Progress::default()))).unwrap_err();
    assert!(format!("{err:#}").contains("does not match GitHub's record"), "{err:#}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn a_cancelled_download_leaves_nothing() {
    let github = FakeGithub::start(fixture_value(), false, false);
    let rt = runtime();
    let dir = tempfile::tempdir().unwrap();
    let offer = rt.block_on(github.client().check(UpdateChannel::Stable, "0.1.0")).unwrap().unwrap();
    let progress = Arc::new(Progress::default());
    progress.cancel();
    let err = rt.block_on(github.client().download(&offer, dir.path(), progress)).unwrap_err();
    assert!(err.is::<Cancelled>());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
