//! The download queue against a local HTTP server: pause, resume, cancel,
//! retry, and downloads that continue after the app was closed.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::download::test_server::{TestServer, pattern};
use crate::engine::Engine;
use crate::state::{AppPaths, QueueState, Settings};

pub(crate) const GAME: &str = "cyberpunk2077";

/// An engine on a fake data folder and a fake game folder under `tmp`.
pub(crate) fn engine_in(tmp: &Path, name: &str) -> Arc<Engine> {
    let root = tmp.join(name);
    let game_dir = tmp.join("game");
    std::fs::create_dir_all(game_dir.join("bin/x64")).unwrap();
    std::fs::write(game_dir.join("bin/x64/Cyberpunk2077.exe"), b"exe").unwrap();
    std::fs::create_dir_all(&root).unwrap();
    let paths = AppPaths { root };
    if !paths.settings().exists() {
        let mut settings = Settings { active_game: Some(GAME.into()), reuse_vortex_downloads: false, ..Default::default() };
        settings.game_paths.insert(GAME.into(), game_dir.clone());
        settings.save(&paths).unwrap();
    }
    let engine = Engine::with_paths(paths).unwrap();
    assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch a real game");
    engine
}

/// Wait until `cond` holds (or fail after 30 s).
pub(crate) fn wait_for(what: &str, cond: impl Fn() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < Duration::from_secs(30), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn queue_state(e: &Engine, id: &str) -> Option<QueueState> {
    e.snapshot().downloads.queue.get(id).map(|q| q.state)
}

fn received(e: &Engine, id: &str) -> u64 {
    e.snapshot().active_downloads.iter().find(|d| d.id == id).map_or(0, |d| d.progress.received.load(Ordering::Relaxed))
}

fn only_queued(e: &Engine) -> String {
    let s = e.snapshot();
    assert_eq!(s.downloads.queue.len(), 1, "{:?}", s.downloads.queue.keys().collect::<Vec<_>>());
    s.downloads.queue.keys().next().unwrap().clone()
}

fn part_of(e: &Engine, id: &str) -> PathBuf {
    let q = e.snapshot().downloads.queue.get(id).unwrap().clone();
    e.paths.downloads(GAME).join(q.part)
}

#[test]
fn pause_resume_and_cancel() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let size = 20 << 20;
    let body = pattern(size);
    let server = TestServer::start(body.clone());
    server.served.delay_ms.store(2, Ordering::Relaxed);

    e.add_url(&server.url("Big%20Mod.7z"));
    let id = only_queued(&e);
    wait_for("bytes", || received(&e, &id) > (size as u64) / 4);
    e.pause_download(&id);
    wait_for("paused", || queue_state(&e, &id) == Some(QueueState::Paused) && e.snapshot().active_downloads.is_empty());
    let q = e.snapshot().downloads.queue[&id].clone();
    let had = q.checkpoint.as_ref().unwrap().received();
    assert!(had > 0 && q.received >= had, "{had} {}", q.received);
    assert!(part_of(&e, &id).exists(), "a paused download keeps its bytes");

    server.served.delay_ms.store(0, Ordering::Relaxed);
    server.quiet();
    e.resume_download(&id);
    wait_for("finished", || e.snapshot().downloads.files.contains_key(&id));
    let d = e.snapshot().downloads.files[&id].clone();
    assert_eq!(d.file_name, "Big Mod.7z");
    assert_eq!(std::fs::read(&d.path).unwrap(), body);
    assert_eq!(server.served.sent.load(Ordering::Relaxed), size as u64 - had, "resumed, not restarted");
    assert!(e.snapshot().downloads.queue.is_empty());
    assert_eq!(e.snapshot().downloads.sources.get(&id), Some(&crate::state::DownloadSource::Direct { urls: vec![server.url("Big%20Mod.7z")] }));

    // Cancel: gone, with its partial file.
    server.served.delay_ms.store(3, Ordering::Relaxed);
    e.add_url(&server.url("other.7z"));
    let id2 = only_queued(&e);
    wait_for("bytes", || received(&e, &id2) > 0);
    let part = part_of(&e, &id2);
    e.cancel_download(&id2);
    wait_for("cancelled", || e.snapshot().downloads.queue.is_empty() && e.snapshot().active_downloads.is_empty());
    assert!(!part.exists());
    assert!(!e.snapshot().downloads.files.contains_key(&id2));

    // Delete the finished one, archive and all.
    e.delete_downloads(std::slice::from_ref(&id)).unwrap();
    assert!(!d.path.exists());
    assert!(e.snapshot().downloads.files.is_empty());
}

#[test]
fn failed_downloads_can_be_retried() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let body = pattern(600_000);
    let server = TestServer::start(body.clone());
    // A server that can't resume drops the connection part-way.
    server.served.no_ranges.store(true, Ordering::Relaxed);
    *server.served.cut_after.lock() = Some(200_000);

    e.add_url(&server.url("plain.zip"));
    let id = only_queued(&e);
    wait_for("failed", || queue_state(&e, &id) == Some(QueueState::Failed));
    let q = e.snapshot().downloads.queue[&id].clone();
    assert!(q.fail_cause.is_some());
    wait_for("failure reported", || e.snapshot().notifications.iter().any(|n| n.text.starts_with("Download failed: plain.zip")));

    e.resume_download(&id);
    wait_for("finished", || e.snapshot().downloads.files.contains_key(&id));
    assert_eq!(std::fs::read(&e.snapshot().downloads.files[&id].path).unwrap(), body);
}

/// The app closes while a download runs: the queue and the partial file are
/// on disk, and the next start continues from the checkpoint.
#[test]
fn downloads_continue_after_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let first = engine_in(tmp.path(), "first");
    let size = 24 << 20;
    let body = pattern(size);
    let server = TestServer::start(body.clone());
    server.served.delay_ms.store(2, Ordering::Relaxed);

    first.add_url(&server.url("mod.7z"));
    let id = only_queued(&first);
    wait_for("bytes", || received(&first, &id) > (size as u64) / 3);
    // What the saver writes while the download runs.
    first.flush();
    let saved = std::fs::read_to_string(first.paths.downloads_index(GAME)).unwrap();
    let index: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(index["queue"][&id]["state"], "downloading");
    assert!(index["queue"][&id]["checkpoint"]["chunks"].is_array());

    // Stop it for good, as closing the app would, and look at what's on disk
    // the way the next start sees it: a download that was running.
    first.pause_download(&id);
    wait_for("stopped", || queue_state(&first, &id) == Some(QueueState::Paused));
    first.flush();
    let second_root = tmp.path().join("second");
    let downloads = second_root.join("downloads").join(GAME);
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::copy(first.paths.settings(), second_root.join("settings.json")).unwrap();
    for entry in std::fs::read_dir(first.paths.downloads(GAME)).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), downloads.join(entry.file_name())).unwrap();
    }
    let mut index: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(downloads.join("downloads.json")).unwrap()).unwrap();
    index["queue"][&id]["state"] = "downloading".into();
    let had = serde_json::from_value::<crate::download::Checkpoint>(index["queue"][&id]["checkpoint"].clone()).unwrap().received();
    assert!(had > 0);
    std::fs::write(downloads.join("downloads.json"), serde_json::to_vec(&index).unwrap()).unwrap();

    server.served.delay_ms.store(0, Ordering::Relaxed);
    server.quiet();
    let second = engine_in(tmp.path(), "second");
    wait_for("finished after the restart", || second.snapshot().downloads.files.contains_key(&id));
    let d = second.snapshot().downloads.files[&id].clone();
    assert_eq!(std::fs::read(&d.path).unwrap(), body);
    assert_eq!(server.served.sent.load(Ordering::Relaxed), size as u64 - had, "only the missing bytes");
    assert!(server.served.requests.lock().iter().all(|(start, _)| *start > 0), "no chunk started over");
    assert!(second.snapshot().downloads.queue.is_empty());
    second.flush();
    let index: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(second.paths.downloads_index(GAME)).unwrap()).unwrap();
    assert!(index.get("queue").is_none(), "nothing left queued");
}

#[test]
fn dropped_archives_and_shortcuts() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let outside = tmp.path().join("elsewhere");
    std::fs::create_dir_all(&outside).unwrap();
    let archive = outside.join("Dropped Mod.zip");
    std::fs::write(&archive, b"not really a zip").unwrap();
    std::fs::write(outside.join("notes.txt"), b"text").unwrap();

    let ids = e.block_on(e.import_downloads(vec![archive.clone(), outside.join("notes.txt")], false)).unwrap();
    assert_eq!(ids.len(), 1, "only archives are imported");
    let d = e.snapshot().downloads.files[&ids[0]].clone();
    assert_eq!(d.path, e.paths.downloads(GAME).join("Dropped Mod.zip"));
    assert!(archive.exists(), "imports copy");
    assert!(d.md5.is_some());
    let note = e.snapshot().notifications.last().cloned().unwrap();
    assert!(note.text.starts_with("File imported"), "{}", note.text);
    assert_eq!(note.actions[0].label, "Install All");

    // Importing the same file again finds the download it already is.
    let again = e.block_on(e.import_downloads(vec![d.path.clone()], false)).unwrap();
    assert_eq!(again, ids);

    let body = pattern(1000);
    let server = TestServer::start(body.clone());
    let shortcut = outside.join("link.url");
    std::fs::write(&shortcut, format!("[InternetShortcut]\r\nURL={}\r\n", server.url("linked.7z"))).unwrap();
    assert_eq!(super::read_url_shortcut(&shortcut), Some(server.url("linked.7z")));
    e.add_dropped(vec![shortcut], false);
    wait_for("linked download", || e.snapshot().downloads.files.values().any(|d| d.file_name == "linked.7z"));
}

#[test]
fn failure_messages() {
    use super::fail_cause;
    let io = |kind| anyhow::Error::from(std::io::Error::from(kind)).context("writing");
    assert_eq!(fail_cause(&io(std::io::ErrorKind::StorageFull)), "The disk is full");
    assert_eq!(
        fail_cause(&io(std::io::ErrorKind::ConnectionReset)),
        "Server closed the connection, please check your internet connection"
    );
    assert_eq!(
        fail_cause(&anyhow::anyhow!("HTTP 410 Gone from download server")),
        "Sorry, the download link is no longer valid. Please restart the download."
    );
    assert_eq!(fail_cause(&anyhow::anyhow!("something else")), "something else");
}

/// The key of a website link, and the links Nexus Mods answers with, work
/// for whoever has them: a failed download isn't saved (or logged) with them.
#[test]
fn failures_dont_name_the_download_key() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    // Nobody listens there any more.
    let nobody = format!("http://{}", std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap());
    e.nexus.set_api_key(Some("test-key".into()));
    e.nexus.use_test_api(&nobody);
    let api = e.block_on(e.nexus.download_links(GAME, 1, 2, Some(("one-time-key", 1797712817)))).unwrap_err();
    let request = reqwest::Client::new().get(format!("{nobody}/a.zip?md5=one-time-key"));
    let server = anyhow::Error::from(e.block_on(crate::download::send(request)).unwrap_err());
    for (error, place) in [(api, "/files/2/download_link"), (server, "/a.zip")] {
        let cause = super::fail_cause(&error);
        assert!(cause.contains(place), "{cause}");
        assert!(!cause.contains("one-time-key"), "{cause}");
    }
}
