//! Endorsing, tracking, categories, mod details and the health check
//! against a local server answering like the Nexus Mods API. No real key,
//! no real server.

use std::io::{Read, Write};
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::{Value, json};

use super::*;
use crate::download_queue::tests::{GAME, engine_in, wait_for};
use crate::engine::Engine;
use crate::nexus::UserInfo;
use crate::state::{ModEntry, NexusRef};

/// One request the fake server got.
#[derive(Debug, Clone)]
pub(crate) struct Asked {
    pub method: String,
    pub path: String,
    pub body: String,
    pub keyed: bool,
}

/// A route: method, exact path (or, ending in `*`, a prefix), status, body.
pub(crate) type Route = (&'static str, String, u16, String);

/// Answers requests with the first matching route, 404 otherwise.
pub(crate) fn api_server(routes: Vec<Route>) -> (String, Arc<Mutex<Vec<Asked>>>) {
    answering(move |asked| {
        let route = routes
            .iter()
            .find(|(m, p, _, _)| *m == asked.method && (p == &asked.path || p.strip_suffix('*').is_some_and(|pre| asked.path.starts_with(pre))));
        route.map(|(_, _, status, body)| (*status, body.clone()))
    })
}

/// Answers each request with what `answer` says, 404 for `None`.
pub(crate) fn answering(answer: impl Fn(&Asked) -> Option<(u16, String)> + Send + 'static) -> (String, Arc<Mutex<Vec<Asked>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
        for sock in listener.incoming() {
            let Ok(mut sock) = sock else { continue };
            let mut data = Vec::new();
            let mut buf = [0u8; 4096];
            let head_end = loop {
                if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(i + 4);
                }
                match sock.read(&mut buf) {
                    Ok(0) | Err(_) => break None,
                    Ok(n) => data.extend_from_slice(&buf[..n]),
                }
            };
            let Some(head_end) = head_end else { continue };
            let head = String::from_utf8_lossy(&data[..head_end]).to_string();
            let len: usize = head
                .lines()
                .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)))
                .unwrap_or(0);
            while data.len() < head_end + len {
                match sock.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => data.extend_from_slice(&buf[..n]),
                }
            }
            let body = String::from_utf8_lossy(&data[head_end..]).to_string();
            let mut first = head.split(' ');
            let method = first.next().unwrap_or("").to_string();
            let path = first.next().unwrap_or("").to_string();
            let keyed = head.to_ascii_lowercase().contains("apikey: test-key");
            let request = Asked { method, path, body, keyed };
            log.lock().push(request.clone());
            let (status, body) = answer(&request).unwrap_or_else(|| (404, r#"{"message":"No Mod Found"}"#.to_string()));
            let _ = write!(
                sock,
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nx-rl-hourly-remaining: 99\r\nx-rl-daily-remaining: 2400\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (base, asked)
}

pub(crate) fn logged_in(e: &Engine, base: &str, premium: bool) {
    e.nexus.set_api_key(Some("test-key".into()));
    e.nexus.use_test_api(base);
    e.mutate(|s| {
        s.has_api_key = true;
        s.user = Some(UserInfo { user_id: 1, name: "tester".into(), is_premium: premium, is_supporter: false, profile_url: None })
    });
}

fn nexus_mod(id: &str, mod_id: u64, version: Option<&str>) -> ModEntry {
    let mut m = ModEntry::new_for_test(id);
    m.nexus = Some(NexusRef { domain: GAME.into(), mod_id, file_id: 1 });
    m.version = version.map(String::from);
    m
}

fn attr(e: &Engine, id: &str, key: &str) -> Option<Value> {
    e.snapshot().game_state.mods.get(id)?.attributes.get(key).cloned()
}

fn last_note(e: &Engine) -> String {
    e.snapshot().notifications.last().map(|n| n.text.clone()).unwrap_or_default()
}

#[test]
fn endorsing_toggles_and_sends_the_version() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let (base, asked) = api_server(vec![
        ("POST", format!("/v1/games/{GAME}/mods/1290/endorse"), 200, r#"{"message":"Updated","status":"Endorsed"}"#.into()),
        ("POST", format!("/v1/games/{GAME}/mods/1290/abstain"), 200, r#"{"message":"Updated","status":"Abstained"}"#.into()),
    ]);
    logged_in(&e, &base, false);
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("lanterns".into(), nexus_mod("lanterns", 1290, Some("1.2")));
    });
    assert_eq!(endorsed(&e.snapshot().game_state.mods["lanterns"]), Some("Undecided"));

    e.endorse_mod("lanterns");
    wait_for("endorsed", || attr(&e, "lanterns", "endorsed") == Some(json!("Endorsed")));
    e.endorse_mod("lanterns");
    wait_for("abstained", || attr(&e, "lanterns", "endorsed") == Some(json!("Abstained")));

    let asked = asked.lock().clone();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked.iter().all(|a| a.keyed && a.method == "POST"));
    assert!(asked[0].path.ends_with("/endorse"));
    assert_eq!(serde_json::from_str::<Value>(&asked[0].body).unwrap(), json!({ "Version": "1.2" }));
    assert!(asked[1].path.ends_with("/abstain"));
}

#[test]
fn a_refused_endorsement_restores_the_old_state_and_says_why() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let (base, asked) = api_server(vec![(
        "POST",
        format!("/v1/games/{GAME}/mods/77/endorse"),
        403,
        r#"{"code":"NOT_DOWNLOADED_MOD","message":"You must download this mod before endorsing it."}"#.into(),
    )]);
    logged_in(&e, &base, false);
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("m".into(), nexus_mod("m", 77, Some("1.0")));
        s.game_state.mods.insert("noversion".into(), nexus_mod("noversion", 78, None));
    });
    e.endorse_mod("m");
    wait_for("the refusal", || last_note(&e).contains("not downloaded"));
    assert_eq!(last_note(&e), "You have not downloaded this mod from Nexus Mods yet.");
    assert_eq!(attr(&e, "m", "endorsed"), Some(json!("Undecided")));

    e.endorse_mod("noversion");
    assert_eq!(last_note(&e), "You can't endorse a mod that has no version set.");
    assert_eq!(asked.lock().len(), 1, "no request without a version");
}

#[test]
fn endorsements_and_tracked_mods_are_read_and_tracking_changes() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let (base, asked) = api_server(vec![
        (
            "GET",
            "/v1/user/endorsements".into(),
            200,
            json!([
                { "mod_id": 1, "domain_name": GAME, "date": 1, "version": "1", "status": "Endorsed" },
                { "mod_id": 2, "domain_name": GAME, "date": 1, "version": "1", "status": "Abstained" },
                { "mod_id": 1, "domain_name": "skyrimspecialedition", "date": 1, "version": "1", "status": "Abstained" }
            ])
            .to_string(),
        ),
        ("GET", "/v1/user/tracked_mods".into(), 200, json!([{ "mod_id": 2, "domain_name": GAME }]).to_string()),
        ("POST", format!("/v1/user/tracked_mods?domain_name={GAME}"), 200, r#"{"message":"User 1 is now Tracking Mod: 1"}"#.into()),
        ("DELETE", format!("/v1/user/tracked_mods?domain_name={GAME}"), 404, r#"{"message":"Not tracked"}"#.into()),
    ]);
    logged_in(&e, &base, false);
    e.mutate_persisted(|s| {
        for (id, n) in [("one", 1), ("two", 2), ("three", 3)] {
            s.game_state.mods.insert(id.into(), nexus_mod(id, n, Some("1")));
        }
        s.game_state.mods.insert("local".into(), ModEntry::new_for_test("local"));
    });
    e.block_on(e.refresh_endorsements()).unwrap();
    e.block_on(e.refresh_tracked()).unwrap();
    let s = e.snapshot();
    let mods = &s.game_state.mods;
    assert_eq!(endorsed(&mods["one"]), Some("Endorsed"));
    assert_eq!(endorsed(&mods["two"]), Some("Abstained"));
    assert_eq!(endorsed(&mods["three"]), Some("Undecided"));
    assert_eq!(endorsed(&mods["local"]), None);
    assert_eq!(e.is_tracked(&mods["two"]), Some(true));
    assert_eq!(e.is_tracked(&mods["one"]), Some(false));
    assert_eq!(e.is_tracked(&mods["local"]), None);
    drop(s);

    e.set_tracked(&["one".into(), "two".into()], true);
    wait_for("tracked", || e.is_tracked(&e.snapshot().game_state.mods["one"]) == Some(true));
    // Untracking one the server doesn't know as tracked is fine (as upstream).
    e.set_tracked(&["two".into()], false);
    wait_for("untracked", || e.is_tracked(&e.snapshot().game_state.mods["two"]) == Some(false));
    let asked = asked.lock().clone();
    let changes: Vec<(&str, &str)> =
        asked.iter().filter(|a| a.method != "GET").map(|a| (a.method.as_str(), a.body.as_str())).collect();
    assert_eq!(changes, [("POST", "mod_id=1"), ("DELETE", "mod_id=2")], "only what changes is sent");
}

#[test]
fn logged_out_nothing_is_sent() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("m".into(), nexus_mod("m", 77, Some("1.0")));
    });
    e.endorse_mod("m");
    assert!(last_note(&e).contains("not logged in"));
    e.set_tracked(&["m".into()], true);
    assert_eq!(last_note(&e), "You have to be logged in to track mods");
    assert_eq!(attr(&e, "m", "endorsed"), None);
}

const GAME_INFO: &str = r#"{"id":3333,"name":"Cyberpunk 2077","domain_name":"cyberpunk2077","categories":[
  {"category_id":1,"name":"Cyberpunk 2077","parent_category":false},
  {"category_id":3,"name":"Visuals and Graphics","parent_category":1},
  {"category_id":2,"name":"Miscellaneous","parent_category":1}
]}"#;

#[test]
fn categories_are_fetched_once_and_kept() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let (base, asked) = api_server(vec![("GET", format!("/v1/games/{GAME}"), 200, GAME_INFO.into())]);
    assert!(e.snapshot().categories.is_none());
    logged_in(&e, &base, false);
    e.maybe_fetch_categories();
    wait_for("categories", || e.snapshot().categories.is_some());
    let cats = e.snapshot().categories.clone().unwrap();
    assert_eq!(cats.nexus_game_id, Some(3333));
    assert_eq!(cats.categories["3"].order, 2, "API order");
    assert!(e.paths.game_root(GAME).join("categories.json").is_file());
    // Known now: not fetched again.
    e.maybe_fetch_categories();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(asked.lock().len(), 1);

    // The user's own survive "Fetch from Nexus Mods", which sorts by name.
    let mine = e.edit_categories(|c| crate::categories::add(c, "My patches", Some("1"))).unwrap();
    e.block_on(e.fetch_categories(true)).unwrap();
    let cats = e.snapshot().categories.clone().unwrap();
    assert_eq!(cats.categories[&mine].name, "My patches");
    assert_eq!(cats.categories["2"].order, 2, "Miscellaneous before Visuals");

    // Read back from disk (what the next run loads).
    drop(cats);
    let stored = crate::categories::GameCategories::load(&e.paths, GAME).unwrap();
    assert_eq!(stored.categories.len(), 4);
    assert_eq!(stored.nexus_game_id, Some(3333));
}

#[test]
fn a_failed_dialog_fetch_shows_in_the_dialog() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let (base, _) = api_server(vec![("GET", format!("/v1/games/{GAME}"), 500, r#"{"message":"down"}"#.into())]);
    logged_in(&e, &base, false);
    e.block_on(e.fetch_categories(true)).unwrap();
    let s = e.snapshot();
    let (title, detail) = s.categories_error.clone().unwrap();
    assert_eq!(title, "Failed to fetch categories from Nexus Mods");
    assert!(detail.contains("down"), "{detail}");
    assert!(s.categories.is_none());
}

fn graphql_mods(nodes: Value) -> String {
    json!({ "data": { "legacyMods": { "nodes": nodes } } }).to_string()
}

#[test]
fn mod_details_fill_in_what_the_mod_lacks() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let (base, asked) = api_server(vec![
        ("GET", format!("/v1/games/{GAME}"), 200, GAME_INFO.into()),
        (
            "POST",
            "/v2/graphql".into(),
            200,
            graphql_mods(json!([{
                "modId": 1290, "gameId": 3333, "name": "Lanterns", "summary": "Lights.", "description": "[b]Lights[/b]",
                "author": "Bright", "uploader": { "name": "uploads", "memberId": 9 }, "pictureUrl": "https://x/p.jpg",
                "category": "Visuals and Graphics", "adultContent": false,
                "modRequirements": { "nexusRequirements": { "nodes": [], "totalCount": 0 }, "dlcRequirements": [] }
            }])),
        ),
    ]);
    logged_in(&e, &base, false);
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("lanterns".into(), nexus_mod("lanterns", 1290, Some("1")));
    });
    e.want_mod_info("lanterns");
    wait_for("details", || attr(&e, "lanterns", "nexusInfoTime").is_some());
    let s = e.snapshot();
    let m = &s.game_state.mods["lanterns"];
    assert_eq!(m.attributes["shortDescription"], json!("Lights."));
    assert_eq!(m.attributes["uploader"], json!("uploads"));
    assert_eq!(m.attributes["category"], json!("3"), "the category's name becomes its id");
    assert_eq!(m.author.as_deref(), Some("Bright"));
    assert_eq!(authors(m), "Bright & uploads");
    assert_eq!(s.mod_meta.descriptions["lanterns"], "[b]Lights[/b]");
    drop(s);
    let asked = asked.lock().clone();
    let gql = asked.iter().find(|a| a.path == "/v2/graphql").unwrap();
    let body: Value = serde_json::from_str(&gql.body).unwrap();
    assert_eq!(body["variables"]["ids"], json!([{ "gameId": 3333, "modId": 1290 }]));
    // Asked once per run.
    e.want_mod_info("lanterns");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(asked.len(), 2);
}

#[test]
fn attributes_names_and_sources() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let mut m = nexus_mod("m", 5, Some("1.0"));
    m.category = Some("Old".into());
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("m".into(), m);
    });
    let ids = ["m".to_string()];
    e.set_mod_attribute(&ids, "customFileName", Some(json!("My name")));
    e.set_mod_attribute(&ids, "version", Some(json!("2.0")));
    e.set_mod_attribute(&ids, "category", Some(json!("3")));
    e.set_mod_attribute(&ids, "notes", Some(json!("")));
    let s = e.snapshot();
    let m = &s.game_state.mods["m"];
    assert_eq!(display_name(m), "My name");
    assert_eq!(m.version.as_deref(), Some("2.0"));
    assert_eq!(m.category, None, "a chosen category replaces the collection's");
    assert!(!m.attributes.contains_key("notes"), "empty removes");
    assert_eq!(source_name(m), "Nexus Mods");
    assert_eq!(source_name(&ModEntry::new_for_test("x")), "None");
    drop(s);
    e.set_mod_enabled("m", false);
    e.set_mod_enabled("m", true);
    assert!(time_attr(&e.snapshot().game_state.mods["m"], "enabledTime").is_some());
}

#[test]
fn content_types_follow_upstreams_table() {
    let p = std::path::Path::new;
    assert_eq!(content_type("skyrimse", p("SKSE/Plugins/x.dll")), Some("extender"));
    assert_eq!(content_type("cyberpunk2077", p("x.dll")), None);
    assert_eq!(content_type("stardewvalley", p("x.dll")), Some("plugin"));
    assert_eq!(content_type("skyrimse", p("a.ESP")), Some("plugin"));
    assert_eq!(content_type("skyrimse", p("textures/a.dds")), Some("texture"));
    assert_eq!(content_type("skyrimse", p("a.png")), None);
    assert_eq!(content_type("stardewvalley", p("a.png")), Some("texture"));
    assert_eq!(content_type("x", p("manifest.json")), None);
    assert_eq!(content_type("x", p("config.json")), Some("config"));
    assert_eq!(content_type("thesims4", p("a.py")), Some("script"));
    assert_eq!(content_type("x", p("a.py")), Some("executable"));

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("mod");
    std::fs::create_dir_all(dir.join("meshes")).unwrap();
    std::fs::write(dir.join("meshes/a.nif"), b"").unwrap();
    std::fs::write(dir.join("a.esp"), b"").unwrap();
    std::fs::write(dir.join("readme.txt"), b"").unwrap();
    assert_eq!(classify_content("skyrimse", &dir, true), (vec!["plugin".into(), "mesh".into(), "fomod".into()], false));
    std::fs::create_dir_all(tmp.path().join("empty")).unwrap();
    assert_eq!(classify_content("skyrimse", &tmp.path().join("empty"), false), (vec![], true));
}

#[test]
fn content_is_worked_out_in_the_background() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let dir = e.paths.staging(GAME).join("m");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.archive"), b"").unwrap();
    std::fs::write(dir.join("b.xml"), b"").unwrap();
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("m".into(), ModEntry::new_for_test("m"));
    });
    e.ensure_mod_content(vec!["m".into()]);
    wait_for("content", || attr(&e, "m", "content").is_some());
    assert_eq!(attr(&e, "m", "content"), Some(json!(["config"])));
    assert_eq!(attr(&e, "m", "noContent"), Some(json!(false)));
    assert_eq!(e.snapshot().mod_meta.content_pending, 0);
}

// ----- health check ----------------------------------------------------------------

fn files(ids: &[(u64, u32)]) -> String {
    let files: Vec<Value> = ids
        .iter()
        .map(|(id, cat)| json!({ "file_id": id, "name": format!("file {id}"), "file_name": format!("file-{id}.zip"), "version": "1.0", "category_id": cat, "uploaded_timestamp": id }))
        .collect();
    json!({ "files": files, "file_updates": [] }).to_string()
}

#[test]
fn the_health_check_finds_missing_requirements() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let req = |id: &str, mod_id: &str, external: bool| {
        json!({ "id": id, "gameId": "3333", "modId": mod_id, "modName": format!("Mod {mod_id}"), "notes": "Needed for lights", "url": "", "externalRequirement": external })
    };
    let (base, asked) = api_server(vec![
        ("GET", format!("/v1/games/{GAME}"), 200, GAME_INFO.into()),
        (
            "POST",
            "/v2/graphql".into(),
            200,
            graphql_mods(json!([{
                "modId": 10, "gameId": 3333, "modRequirements": {
                    "nexusRequirements": { "nodes": [
                        req("r1", "20", false), // installed
                        req("r2", "30", false), // missing, one main file
                        req("r3", "40", false), // missing, two main files: not suggested
                        req("r4", "50", true)   // external
                    ], "totalCount": 4 },
                    "dlcRequirements": [
                        { "gameExpansion": { "id": "7", "name": "Phantom Liberty" }, "notes": "For the new district" },
                        { "gameExpansion": null, "notes": "" }
                    ]
                }
            }])),
        ),
        ("GET", format!("/v1/games/{GAME}/mods/30/files"), 200, files(&[(301, 1), (302, 4)])),
        ("GET", format!("/v1/games/{GAME}/mods/40/files"), 200, files(&[(401, 1), (402, 1)])),
    ]);
    // Logged out: the check says so and asks nothing.
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("ten".into(), nexus_mod("ten", 10, Some("1")));
        s.game_state.mods.insert("twenty".into(), nexus_mod("twenty", 20, Some("1")));
        // A collection's mod: satisfies, isn't checked itself.
        let mut c = nexus_mod("coll", 60, Some("1"));
        c.collection = Some("abc".into());
        s.game_state.mods.insert("coll".into(), c);
    });
    e.request_health_check(true);
    wait_for("logged-out result", || e.snapshot().health.last_run.is_some() && !e.snapshot().health.running);
    assert!(e.snapshot().health.logged_out);
    assert!(asked.lock().is_empty());

    logged_in(&e, &base, false);
    e.request_health_check(true);
    wait_for("result", || !e.snapshot().health.logged_out && e.snapshot().health.last_run.is_some() && !e.snapshot().health.running);
    let h = e.snapshot().health.clone();
    assert_eq!(h.missing.len(), 1, "{h:?}");
    let m = &h.missing[0];
    assert_eq!((m.id.as_str(), m.mod_id, m.main_file.file_id), ("r2", 30, 301));
    assert_eq!(m.required_by, "ten");
    assert_eq!(m.notes.as_deref(), Some("Needed for lights"));
    assert_eq!(m.mod_url, format!("https://www.nexusmods.com/{GAME}/mods/30"));
    assert_eq!(h.message, "Found 1 requirement issues across 1 mods");
    // DLCs are collected for the log; they aren't issues, as nothing can tell whether they are there.
    let dlc: Vec<_> = h.dlc.iter().map(|d| (d.mod_name.as_str(), d.name.as_str(), d.id.as_deref(), d.notes.as_deref())).collect();
    assert_eq!(dlc, [("ten", "Phantom Liberty", Some("7"), Some("For the new district")), ("ten", "Unknown DLC", None, None)]);
    assert_eq!(h.active_issues(&e.snapshot().settings.health_check), 1);
    let body: Value =
        serde_json::from_str(&asked.lock().iter().find(|a| a.path == "/v2/graphql").unwrap().body).unwrap();
    let ids = json!([{ "gameId": 3333, "modId": 10 }, { "gameId": 3333, "modId": 20 }]);
    assert_eq!(body["variables"]["ids"], ids, "the enabled mods not from a collection");

    // Hidden: kept in the settings by the requiring mod.
    e.set_requirement_hidden(&[(10, "r2".into())], true);
    let s = e.snapshot();
    assert!(s.health.missing[0].hidden);
    assert_eq!(s.settings.health_check.hidden_requirements["10"], ["r2"]);
    assert_eq!(s.health.active().count(), 0);
    drop(s);

    // Cached: running again asks only for nothing new.
    let before = asked.lock().len();
    e.request_health_check(true);
    std::thread::sleep(std::time::Duration::from_millis(300));
    wait_for("second run", || !e.snapshot().health.running);
    let after = asked.lock().clone();
    assert!(after[before..].iter().all(|a| a.path != "/v2/graphql"), "{:?}", &after[before..]);
    assert!(e.snapshot().health.missing[0].hidden);
}

#[test]
fn the_health_check_runs_by_itself_after_the_mods_settle() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("ten".into(), nexus_mod("ten", 10, Some("1")));
    });
    // The app's ticker: every 100 ms, whether or not anything changed.
    let start = std::time::Instant::now();
    while e.snapshot().health.last_run.is_none() && start.elapsed() < std::time::Duration::from_secs(5) {
        e.health_check_on_change();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let h = e.snapshot().health.clone();
    assert!(h.last_run.is_some(), "never ran");
    assert!(h.logged_out, "{h:?}");
    assert!(start.elapsed() >= std::time::Duration::from_millis(500), "debounced");

    // Nothing changed: no second run.
    let first = h.last_run;
    for _ in 0..8 {
        e.health_check_on_change();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(e.snapshot().health.last_run, first);
}
