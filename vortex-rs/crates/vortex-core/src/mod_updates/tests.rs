//! "Check for Updates" and "Update" against a local server answering with
//! Nexus Mods API responses in the documented format.

use std::io::{Read, Write};
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::download::test_server::TestServer;
use crate::download_queue::tests::{GAME, engine_in, wait_for};
use crate::engine::{Engine, NoteCommand};
use crate::nexus::UserInfo;
use crate::nexus::updates::{UpdateState, update_state};
use crate::state::{ModEntry, NexusRef};

/// Answers `GET <path>` with the first route whose path starts with it,
/// 404 otherwise. Returns its address and the paths asked for.
fn api_server(routes: Vec<(String, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
        for sock in listener.incoming() {
            let Ok(mut sock) = sock else { continue };
            let mut head = Vec::new();
            let mut buf = [0u8; 1024];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                match sock.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => head.extend_from_slice(&buf[..n]),
                }
            }
            let text = String::from_utf8_lossy(&head).to_string();
            let path = text.split(' ').nth(1).unwrap_or("").to_string();
            let keyed = text.to_ascii_lowercase().contains("apikey: test-key");
            log.lock().push(if keyed { path.clone() } else { format!("NO KEY {path}") });
            let (status, body) = match routes.iter().find(|(p, _)| path == *p) {
                Some((_, body)) => ("200 OK", body.clone()),
                None => ("404 Not Found", r#"{"message":"No Mod Found"}"#.to_string()),
            };
            let _ = write!(
                sock,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nx-rl-hourly-remaining: 99\r\nx-rl-daily-remaining: 2400\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (base, asked)
}

fn nexus_mod(id: &str, mod_id: u64, file_id: u64, version: &str) -> ModEntry {
    let mut m = ModEntry::new_for_test(id);
    m.nexus = Some(NexusRef { domain: GAME.into(), mod_id, file_id });
    m.version = Some(version.into());
    m
}

fn logged_in(e: &Engine, base: &str, premium: bool) {
    e.nexus.set_api_key(Some("test-key".into()));
    e.nexus.use_test_api(base);
    e.mutate(|s| {
        s.has_api_key = true;
        s.user = Some(UserInfo { user_id: 1, name: "tester".into(), is_premium: premium, is_supporter: false, profile_url: None })
    });
}

const FILES: &str = include_str!("../nexus/updates/fixtures/files_chain.json");
const UPDATED: &str = include_str!("../nexus/updates/fixtures/updated_1w.json");

#[test]
fn check_for_updates_marks_mods_and_reports() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let (base, asked) = api_server(vec![
        (format!("/v1/games/{GAME}/mods/updated.json?period=1m"), UPDATED.to_string()),
        (format!("/v1/games/{GAME}/mods/1290/files"), FILES.to_string()),
    ]);
    logged_in(&e, &base, true);
    let now = chrono::Utc::now().timestamp_millis();
    e.mutate_persisted(|s| {
        let mods = &mut s.game_state.mods;
        mods.insert("lanterns".into(), nexus_mod("lanterns", 1290, 4410, "1.0"));
        // Hidden or deleted on the site: 404.
        let mut gone = nexus_mod("gone", 404, 1, "1.0");
        gone.attributes.insert("newestFileId".into(), json!(2));
        mods.insert("gone".into(), gone);
        // Its update was found a minute ago: not asked again yet.
        let mut recent = nexus_mod("recent", 1290, 5120, "1.1");
        recent.attributes.insert("lastUpdateTime".into(), json!(now - 60_000));
        mods.insert("recent".into(), recent);
        // Not from Nexus Mods.
        mods.insert("local".into(), ModEntry::new_for_test("local"));
    });

    let outdated = e.block_on(e.check_for_updates_async(None, true)).unwrap();
    assert_eq!(outdated, ["lanterns"]);
    let s = e.snapshot();
    let m = &s.game_state.mods["lanterns"];
    assert_eq!(m.attributes["newestFileId"], json!(6007));
    assert_eq!(m.attributes["newestVersion"], json!("1.2"));
    assert!(m.attributes["lastUpdateTime"].as_i64().unwrap() >= now);
    assert_eq!(update_state(m), UpdateState::Update);
    assert!(!s.game_state.mods["gone"].attributes.contains_key("newestFileId"), "nothing to update to");
    assert!(!s.checking_updates);
    let note = s.notifications.last().unwrap();
    assert_eq!(note.text, "1 mod update available");
    assert_eq!(note.actions[0].label, "Update All");
    assert_eq!(note.actions[0].command, NoteCommand::UpdateMods(vec!["lanterns".into()]));
    drop(s);
    let asked = asked.lock().clone();
    assert!(asked.iter().all(|p| !p.starts_with("NO KEY")), "{asked:?}");
    assert_eq!(asked.iter().filter(|p| p.contains("/mods/1290/files")).count(), 1, "{asked:?}");
    assert!(asked.iter().any(|p| p.contains("updated.json?period=1m")), "{asked:?}");

}

#[test]
fn the_regular_check_skips_mods_the_update_list_leaves_out() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let now = chrono::Utc::now().timestamp_millis();
    // Mod 1290 last changed an hour ago, mod 320 a year ago.
    let updated = json!([
        { "mod_id": 1290, "latest_file_update": now / 1000 - 3600, "latest_mod_activity": now / 1000 - 3600 },
        { "mod_id": 320, "latest_file_update": now / 1000 - 31_536_000, "latest_mod_activity": now / 1000 - 31_536_000 }
    ]);
    let (base, asked) = api_server(vec![
        (format!("/v1/games/{GAME}/mods/updated.json?period=1w"), updated.to_string()),
        (format!("/v1/games/{GAME}/mods/1290/files"), FILES.to_string()),
    ]);
    logged_in(&e, &base, false);
    let day = 24 * 3_600_000;
    e.mutate_persisted(|s| {
        let mut a = nexus_mod("lanterns", 1290, 4410, "1.0");
        a.attributes.insert("lastUpdateTime".into(), json!(now - 2 * day));
        let mut b = nexus_mod("loot", 320, 880, "2.0.1");
        b.attributes.insert("lastUpdateTime".into(), json!(now - 3 * day));
        s.game_state.mods.insert(a.id.clone(), a);
        s.game_state.mods.insert(b.id.clone(), b);
    });
    let outdated = e.block_on(e.check_for_updates_async(None, false)).unwrap();
    assert_eq!(outdated, ["lanterns"]);
    let asked = asked.lock().clone();
    assert!(!asked.iter().any(|p| p.contains("/mods/320/")), "not changed since it was checked: {asked:?}");
    let loot = e.snapshot().game_state.mods["loot"].attributes["lastUpdateTime"].as_i64().unwrap();
    assert!((now - 16 * 60_000..now).contains(&loot), "rechecked in 15 minutes' time");
    let note = e.snapshot().notifications.last().unwrap().clone();
    assert!(note.actions.is_empty(), "Update All is for premium accounts");
}

#[test]
fn not_logged_in() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    assert!(e.block_on(e.check_for_updates_async(None, true)).unwrap().is_empty());
    let note = e.snapshot().notifications.last().unwrap().text.clone();
    assert_eq!(note, "An error occurred checking for mod updates: You are not logged in to Nexus Mods!");
}

/// "Update": the newest file downloads through the queue and replaces the
/// old version (one profile: no question).
#[test]
fn update_downloads_and_replaces() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let archive = tmp.path().join("v2.zip");
    {
        let mut w = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
        w.start_file("archive/pc/mod/lanterns_v2.archive", zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(b"v2").unwrap();
        w.finish().unwrap();
    }
    let cdn = TestServer::start(std::fs::read(&archive).unwrap());
    let links = json!([{ "URI": cdn.url("Better%20Lanterns-1290-1-2.zip"), "name": "Nexus CDN", "short_name": "Nexus CDN" }]);
    let (base, _) = api_server(vec![(format!("/v1/games/{GAME}/mods/1290/files/6007/download_link"), links.to_string())]);
    logged_in(&e, &base, true);

    let staging = e.paths.staging(GAME).join("lanterns");
    std::fs::create_dir_all(staging.join("archive/pc/mod")).unwrap();
    std::fs::write(staging.join("archive/pc/mod/lanterns_v1.archive"), b"v1").unwrap();
    e.mutate_persisted(|s| {
        let mut m = nexus_mod("lanterns", 1290, 4410, "1.0");
        m.name = "Better Lanterns".into();
        m.attributes.insert("newestFileId".into(), json!(6007));
        m.attributes.insert("newestVersion".into(), json!("1.2"));
        s.game_state.mods.insert(m.id.clone(), m);
    });
    e.block_on(e.update_mods_async(vec!["lanterns".into()])).unwrap();
    wait_for("the update", || e.snapshot().game_state.mods["lanterns"].version.as_deref() == Some("1.2"));
    let s = e.snapshot();
    let m = &s.game_state.mods["lanterns"];
    assert_eq!(m.nexus.as_ref().unwrap().file_id, 6007);
    assert_eq!(update_state(m), UpdateState::Current);
    assert_eq!(s.game_state.mods.len(), 1);
    let d = s.downloads.files.values().next().unwrap();
    assert_eq!(d.file_name, "Better Lanterns-1290-1-2.zip");
    assert_eq!(d.nexus.as_ref().map(|n| n.file_id), Some(6007));
    drop(s);
    assert!(staging.join("archive/pc/mod/lanterns_v2.archive").exists());
    assert!(!staging.join("archive/pc/mod/lanterns_v1.archive").exists());
}

#[test]
fn collection_mods_ask_first() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    e.mutate_persisted(|s| {
        let mut m = nexus_mod("member", 1, 10, "1.0");
        m.collection = Some("best-of".into());
        m.attributes.insert("newestFileId".into(), Value::from(11));
        s.game_state.mods.insert(m.id.clone(), m);
    });
    let task = std::thread::spawn({
        let e = e.clone();
        move || e.block_on(e.confirm_collection_updates(vec!["member".into()]))
    });
    wait_for("the warning", || e.snapshot().question.is_some());
    let q = e.snapshot().question.clone().unwrap();
    assert_eq!(q.title, "Update this mod?");
    assert_eq!(q.message, ["best-of"]);
    assert!(!q.enabled("Update anyway"), "needs the box ticked");
    e.answer_question(q.id, "Update anyway");
    assert!(e.snapshot().question.is_some(), "a disabled button does nothing");
    e.question_toggle(q.id, "ack");
    e.answer_question(q.id, "Update anyway");
    assert_eq!(task.join().unwrap(), ["member"]);
}
