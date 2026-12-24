//! Browsing against a local server that answers like the Nexus Mods API
//! (the answers have the shape of real ones, recorded without a login).

use std::io::Write as _;
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::{Value, json};

use super::*;
use crate::download_queue::tests::{GAME, engine_in, wait_for};
use crate::mod_meta::tests::{Asked, answering, logged_in};
use crate::nexus::browse::{Adult, CollectionSort, ModSort};
use crate::state::{DownloadEntry, DownloadOrigin, ModEntry, NexusRef};

type Log = Arc<Mutex<Vec<Asked>>>;

fn collection(n: u64) -> Value {
    json!({
        "id": 900 + n, "name": format!("Collection {n}"), "slug": format!("slug{n}"), "collectionStatus": "listed",
        "endorsements": 5023, "totalDownloads": 791291, "summary": "Built for co-op play.",
        "badges": (n == 1).then(|| json!([{ "name": "Easy install", "description": "Installs in one go" }])),
        "category": { "name": "Total Overhaul" },
        "game": { "domainName": GAME, "id": 3333, "name": "Cyberpunk 2077" },
        "latestPublishedRevision": { "revisionNumber": 114, "adultContent": n == 2, "modCount": 105, "totalSize": "464703554" },
        "tileImage": { "url": "https://media.nexusmods.com/1.webp", "thumbnailUrl": "https://media.nexusmods.com/t/1.webp" },
        "user": { "name": "Curator", "memberId": 35, "avatar": "https://avatars.nexusmods.com/35/100" }
    })
}

fn a_mod(n: u64) -> Value {
    json!({
        "id": ((3333u64 << 32) | n).to_string(), "game_scoped_id": n.to_string(),
        "game": { "id": "3333", "domain_name": GAME, "name": "Cyberpunk 2077" },
        "name": format!("Mod {n}"), "summary": "Loads things.", "version": "2.9.1", "author": { "id": "7", "name": "Author" },
        "category": { "id": "9", "name": "Modding Tools" },
        "thumbnail_url": "https://staticdelivery.nexusmods.com/1.png", "blurred_thumbnail_url": "https://images.nexusmods.com/b1.png",
        "endorsements": 503797, "downloads": 25376382, "unique_downloads": 8382984, "file_size_kilobytes": 381,
        "created_at": "2018-02-25T23:23:18Z", "updated_at": "2026-04-16T11:18:42Z", "adult": n == 3, "supports_vortex": true
    })
}

fn uid(n: u64) -> String {
    ((3333u64 << 32) | n).to_string()
}

fn mods_answer(mods: &[u64], total: u64, next: Option<&str>) -> (u16, String) {
    let mods: Vec<Value> = mods.iter().map(|n| a_mod(*n)).collect();
    (200, json!({ "data": { "mods": mods }, "meta": { "page_size": 20, "next_cursor": next, "type": "cursor", "total_count": total } }).to_string())
}

fn collections_answer(from: u64, count: u64, total: u64) -> (u16, String) {
    let nodes: Vec<Value> = (from..from + count).map(collection).collect();
    (200, json!({ "data": { "collectionsV2": { "totalCount": total, "nodes": nodes } } }).to_string())
}

/// The mod's page: which main file it downloads.
fn mod_page(n: u64, primary: bool, count: u32) -> (u16, String) {
    let page = json!({
        "id": uid(n), "game_scoped_id": n.to_string(), "game_id": "3333", "name": format!("Mod {n}"),
        "description": "[b]Bold[/b] words", "version": "2.9.1", "author": "Author", "adult_content": false,
        "category": { "id": "9", "name": "Modding Tools" }, "stats": {}, "status": "published",
        "tags": [{ "id": "1", "name": "Gameplay" }],
        "primary_image": { "url": "https://x/full.png", "large_thumbnail_url": "https://x/large.png", "blurred_large_thumbnail_url": "https://x/blurred.png" },
        "gallery_images": [{ "id": "1", "title": "One", "url": "https://x/full.png", "large_thumbnail_url": "https://x/large.png" }],
        "main_file_version": { "id": "1", "game_scoped_id": "501", "is_primary": primary, "supports_mod_managers": true, "count": count }
    });
    (200, json!({ "data": page }).to_string())
}

/// What the site says when all is well.
fn usual(r: &Asked) -> Option<(u16, String)> {
    let body: Value = serde_json::from_str(&r.body).unwrap_or_default();
    match (r.method.as_str(), r.path.as_str()) {
        ("POST", "/v2/graphql") => {
            let search = &body["variables"]["filter"]["generalSearch"][0]["value"];
            Some(match search.as_str() {
                Some(text) if text.trim().chars().count() < 2 => {
                    let error = json!({ "errors": [{ "message": "Wildcard value must have 2 or more characters", "extensions": { "code": "WILDCARD_ERROR" } }], "data": null });
                    (200, error.to_string())
                }
                Some(_) => collections_answer(1, 1, 1),
                None => {
                    let offset = body["variables"]["offset"].as_u64().unwrap();
                    collections_answer(offset + 1, 20.min(45 - offset), 45)
                }
            })
        }
        ("POST", "/v3/mods/search") if body["pagination"]["page_size"] == 1 => Some(mods_answer(&[1], 900, Some("x"))),
        ("POST", "/v3/mods/search") => Some(match body["pagination"]["cursor"].as_str() {
            None => mods_answer(&[1, 2, 3], 5, Some("page-2")),
            // Mod 3 moved: it comes again.
            Some("page-2") => mods_answer(&[3, 4, 5], 5, None),
            Some(_) => (422, json!({ "title": "Unprocessable Entity", "status": 422, "detail": "The cursor is not valid" }).to_string()),
        }),
        ("GET", p) if p == format!("/v3/mods/{}", uid(1)) => Some(mod_page(1, true, 1)),
        _ => None,
    }
}

fn browsing(tmp: &std::path::Path, answer: impl Fn(&Asked) -> Option<(u16, String)> + Send + 'static) -> (Arc<Engine>, Log) {
    let (e, asked, _) = browsing_at(tmp, answer);
    (e, asked)
}

/// The server's address too.
fn browsing_at(tmp: &std::path::Path, answer: impl Fn(&Asked) -> Option<(u16, String)> + Send + 'static) -> (Arc<Engine>, Log, String) {
    let e = engine_in(tmp, "data");
    let (base, asked) = answering(answer);
    e.nexus.use_test_api(&base);
    e.open_browse();
    wait_for("the first lists", || {
        let s = e.snapshot();
        !s.browse.collections.loading && !s.browse.mods.loading && s.browse.mods.all.is_some()
    });
    (e, asked, base)
}

/// Is this the request that only counts the mods? It comes at any time.
fn counts(r: &Asked) -> bool {
    serde_json::from_str::<Value>(&r.body).is_ok_and(|b| b["pagination"]["page_size"] == 1)
}

/// The last request to `path`, parsed.
fn last(asked: &Log, path: &str) -> Value {
    let asked = asked.lock();
    let r = asked.iter().rev().find(|r| r.path == path && !counts(r)).unwrap_or_else(|| panic!("{path} wasn't asked"));
    serde_json::from_str(&r.body).unwrap()
}

fn names(e: &Engine) -> Vec<String> {
    e.snapshot().browse.mods.items.iter().map(|m| m.name.clone()).collect()
}

fn quiet(e: &Engine) {
    wait_for("the lists", || {
        let s = e.snapshot();
        !s.browse.collections.loading && !s.browse.mods.loading
    });
}

#[test]
fn collections_are_listed_without_a_login() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, asked) = browsing(tmp.path(), usual);
    {
        let s = e.snapshot();
        let list = &s.browse.collections;
        assert_eq!((list.items.len(), list.total, list.all), (20, 45, Some(45)));
        let c = &list.items[0];
        assert_eq!((c.name.as_str(), c.slug.as_str(), c.revision), ("Collection 1", "slug1", Some(114)));
        assert_eq!((c.mods, c.size, c.endorsements, c.adult), (105, 464703554, 5023, false));
        assert_eq!((c.author.as_deref(), c.category.as_deref()), (Some("Curator"), Some("Total Overhaul")));
        assert_eq!(c.picture.as_deref(), Some("https://media.nexusmods.com/t/1.webp"));
        assert_eq!(c.easy_install.as_deref(), Some("Installs in one go"));
        assert!(list.items[1].adult && list.items[1].easy_install.is_none());
        assert_eq!(c.page_url(), format!("https://www.nexusmods.com/games/{GAME}/collections/slug1"));
    }
    assert!(asked.lock().iter().all(|r| !r.keyed));
    // As upstream asks: listed ones of this game, no Wabbajack lists, the most endorsed first.
    let v = last(&asked, "/v2/graphql")["variables"].clone();
    assert_eq!(v["filter"]["gameDomain"], json!([{ "value": GAME, "op": "EQUALS" }]));
    assert_eq!(v["filter"]["collectionStatus"], json!([{ "value": "listed", "op": "EQUALS" }]));
    assert_eq!(v["filter"]["categoryName"], json!([{ "value": "Wabbajack Mod List", "op": "NOT_EQUALS" }]));
    assert!(v["filter"].get("generalSearch").is_none());
    assert_eq!((&v["sort"], &v["offset"], &v["count"]), (&json!([{ "endorsements": { "direction": "DESC" } }]), &json!(0), &json!(20)));
}

#[test]
fn collections_are_sorted_paged_and_searched() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, asked) = browsing(tmp.path(), usual);
    e.show_collections_page(3);
    quiet(&e);
    assert_eq!(e.snapshot().browse.collections.items.len(), 5, "the last page");
    assert_eq!(last(&asked, "/v2/graphql")["variables"]["offset"], 40);
    assert_eq!(e.snapshot().browse.collections.pages(), 3);
    e.show_collections_page(9);
    assert_eq!(e.snapshot().browse.collections.page, 3, "there are three pages");

    // Another sort or search starts on the first page.
    e.sort_collections(CollectionSort::HighestRated);
    quiet(&e);
    let v = last(&asked, "/v2/graphql")["variables"].clone();
    assert_eq!((&v["sort"], &v["offset"]), (&json!([{ "recentRating": { "direction": "DESC" } }]), &json!(0)));
    e.search_collections("  expanded ");
    quiet(&e);
    let v = last(&asked, "/v2/graphql")["variables"].clone();
    assert_eq!(v["filter"]["generalSearch"], json!([{ "value": "expanded", "op": "WILDCARD" }]));
    let s = e.snapshot();
    assert_eq!((s.browse.collections.items.len(), s.browse.collections.total), (1, 1));
    assert_eq!(s.browse.collections.all, Some(45), "the tab counts them all");
}

/// One letter is too short to look for; the box says so.
#[test]
fn a_search_that_is_too_short() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, asked) = browsing(tmp.path(), usual);
    // Other requests of the app's start may still come.
    let searches = || asked.lock().iter().filter(|r| ["/v2/graphql", "/v3/mods/search"].contains(&r.path.as_str())).count();
    let before = searches();
    e.search_collections("x");
    assert!(e.snapshot().browse.collections.too_short);
    assert!(!e.search_mods("x"), "nor for mods");
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(searches(), before, "nothing was asked");
    e.search_collections("");
    assert!(!e.snapshot().browse.collections.too_short);
}

#[test]
fn a_failure_shows_and_can_be_tried_again() {
    let tmp = tempfile::tempdir().unwrap();
    let down = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let d = down.clone();
    let (e, _) = browsing(tmp.path(), move |r| {
        if counts(r) || !d.load(std::sync::atomic::Ordering::SeqCst) { usual(r) } else { Some((503, r#"{"title":"Down for maintenance"}"#.into())) }
    });
    {
        let s = e.snapshot();
        assert!(s.browse.collections.error.as_deref().unwrap().contains("503"), "{:?}", s.browse.collections.error);
        assert_eq!(s.browse.mods.error.as_deref(), Some("Down for maintenance"));
        assert!(s.notifications.is_empty(), "the page says it");
    }
    down.store(false, std::sync::atomic::Ordering::SeqCst);
    e.refresh_collections();
    e.retry_mods();
    quiet(&e);
    let s = e.snapshot();
    assert!(s.browse.collections.error.is_none() && s.browse.mods.error.is_none());
    assert_eq!((s.browse.collections.items.len(), s.browse.mods.items.len()), (20, 3));
}

#[test]
fn mods_come_page_by_page() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, asked) = browsing(tmp.path(), usual);
    {
        let s = e.snapshot();
        assert_eq!((s.browse.mods.total, s.browse.mods.all, s.browse.mods.has_more()), (5, Some(900), true));
        let m = &s.browse.mods.items[0];
        assert_eq!((m.uid.as_str(), m.mod_id, m.domain.as_str()), (uid(1).as_str(), 1, GAME));
        assert_eq!((m.author.as_str(), m.category.as_deref(), m.size), ("Author", Some("Modding Tools"), 381 * 1024));
        assert_eq!(m.picture.as_deref(), Some("https://staticdelivery.nexusmods.com/1.png"));
        assert_eq!(s.browse.mods.items[2].picture.as_deref(), Some("https://images.nexusmods.com/b1.png"), "adult: the blurred one");
    }
    // The view the page opens with: the most endorsed of the last week.
    let v = last(&asked, "/v3/mods/search");
    assert_eq!(v["sort"], json!({ "field": "endorsements", "direction": "desc" }));
    assert_eq!(v["filters"]["games"], json!([GAME]));
    assert_eq!((&v["filters"]["supports_mod_managers"], &v["filters"]["exclude_requirements"]), (&json!(true), &json!(["mod", "external"])));
    let since: chrono::DateTime<chrono::Utc> = v["filters"]["created_at"]["gte"].as_str().unwrap().parse().unwrap();
    assert!((chrono::Utc::now() - since - chrono::Duration::days(7)).num_seconds().abs() < 60);
    assert_eq!(v["pagination"], json!({ "type": "cursor", "page_size": 20 }));

    e.more_mods();
    wait_for("the second page", || !e.snapshot().browse.mods.loading_more);
    assert_eq!(names(&e), ["Mod 1", "Mod 2", "Mod 3", "Mod 4", "Mod 5"], "each once");
    assert!(!e.snapshot().browse.mods.has_more());
    let next = last(&asked, "/v3/mods/search");
    assert_eq!(next["pagination"]["cursor"], "page-2");
    assert_eq!(next["filters"], v["filters"], "a cursor belongs to its search");
    let count = asked.lock().len();
    e.more_mods();
    assert_eq!(asked.lock().len(), count, "that was the end");
}

/// A cursor the site no longer takes: the list starts again.
#[test]
fn a_refused_cursor_starts_the_list_again() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, _) = browsing(tmp.path(), |r| {
        if r.path == "/v3/mods/search" && !r.body.contains("cursor\":\"") { Some(mods_answer(&[1, 2], 5, Some("stale"))) } else { usual(r) }
    });
    e.more_mods();
    wait_for("the answer", || !e.snapshot().browse.mods.loading_more && !e.snapshot().browse.mods.loading);
    let s = e.snapshot();
    assert_eq!((s.browse.mods.items.len(), &s.browse.mods.error), (2, &None));
    assert!(s.browse.mods.has_more());
}

#[test]
fn mods_are_sorted_filtered_and_searched() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, asked) = browsing(tmp.path(), usual);
    e.pick_mod_view(ModView::Popular);
    quiet(&e);
    let v = last(&asked, "/v3/mods/search");
    assert_eq!(v["sort"], json!({ "field": "downloads", "direction": "desc" }));
    assert!(v["filters"].get("created_at").is_none(), "of all time");

    e.change_mods(|q| {
        (q.sort, q.descending) = (ModSort::Updated, false);
        q.days = Some(28);
        q.adult = Adult::Exclude;
        q.categories = vec!["Gameplay".into(), "Armour".into()];
    });
    quiet(&e);
    let v = last(&asked, "/v3/mods/search");
    assert_eq!(v["sort"], json!({ "field": "updated", "direction": "asc" }));
    assert!(v["filters"]["updated_at"]["gte"].is_string() && v["filters"].get("created_at").is_none(), "by the date it sorts by");
    assert_eq!((&v["filters"]["adult"], &v["filters"]["categories"]), (&json!("exclude"), &json!(["Gameplay", "Armour"])));
    assert_eq!(e.snapshot().browse.mods.query.active_filters(), 3);
    assert!(e.snapshot().browse.mods.changed());

    // The search stays when the view changes; each view keeps its changes.
    assert!(e.search_mods(" night city "));
    // Two searches at once may arrive in either order.
    quiet(&e);
    e.pick_mod_view(ModView::New);
    quiet(&e);
    let v = last(&asked, "/v3/mods/search");
    assert_eq!((&v["query"], &v["sort"]["field"]), (&json!("night city"), &json!("new")));
    assert!(!e.snapshot().browse.mods.changed());
    e.pick_mod_view(ModView::Popular);
    quiet(&e);
    assert_eq!(last(&asked, "/v3/mods/search")["sort"]["field"], "updated");
    assert_eq!(
        e.snapshot().browse.mods.query.website(GAME),
        format!(
            "https://www.nexusmods.com/games/{GAME}/mods?keyword=night+city&sort=updatedAt&sortDirection=ASC&timeRange=28&adultContent=false&categoryName=Gameplay&categoryName=Armour"
        )
    );
    e.reset_mod_view();
    quiet(&e);
    assert!(!e.snapshot().browse.mods.changed());
    assert_eq!(e.snapshot().browse.mods.query.text, "night city");
}

/// A slow answer to an earlier search never replaces a later one's.
#[test]
fn only_the_last_search_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, _) = browsing(tmp.path(), |r| {
        if r.body.contains("generalSearch") && r.body.contains("slow") {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        usual(r)
    });
    e.search_collections("slow one");
    e.search_collections("");
    wait_for("both answers", || !e.snapshot().browse.collections.loading);
    std::thread::sleep(std::time::Duration::from_millis(250));
    assert_eq!(e.snapshot().browse.collections.total, 45);
}

#[test]
fn the_open_mod_has_its_description_and_files() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, asked) = browsing(tmp.path(), usual);
    // The first of the list is open from the start.
    wait_for("the details", || e.snapshot().browse.page_of(&uid(1)).is_some());
    let s = e.snapshot();
    assert_eq!(s.browse.open.as_deref(), Some(uid(1).as_str()));
    let page = s.browse.page_of(&uid(1)).unwrap();
    assert_eq!((page.description.as_str(), &page.tags), ("[b]Bold[/b] words", &vec!["Gameplay".to_string()]));
    assert_eq!(page.pictures[0].url, "https://x/large.png");
    assert_eq!(page.main_file.as_ref().map(|f| (f.file_id, f.primary, f.count)), Some((501, true, 1)));
    drop(s);
    e.open_browsed_mod(&uid(2));
    wait_for("its failure", || e.snapshot().browse.page_error.is_some());
    assert_eq!(e.snapshot().browse.open.as_deref(), Some(uid(2).as_str()));
    e.open_browsed_mod(&uid(1));
    assert!(e.snapshot().browse.page_error.is_none());
    let pages = asked.lock().iter().filter(|r| r.path == format!("/v3/mods/{}", uid(1))).count();
    assert_eq!(pages, 1, "kept");
}

fn listed(e: &Engine, n: u64) -> crate::nexus::browse::ListedMod {
    e.snapshot().browse.mods.items.iter().find(|m| m.mod_id == n).unwrap().clone()
}

fn downloaded(e: &Engine, mod_id: u64, file_id: u64) -> String {
    let id = format!("dl-{file_id}");
    let entry = DownloadEntry {
        id: id.clone(),
        file_name: format!("{file_id}.zip"),
        path: e.paths.downloads(GAME).join(format!("{file_id}.zip")),
        size: 1,
        md5: None,
        nexus: Some(NexusRef { domain: GAME.into(), mod_id, file_id }),
        origin: DownloadOrigin::Own,
        finished_at: chrono::Utc::now(),
        name: None,
        version: None,
    };
    e.mutate(|s| s.downloads.files.insert(id.clone(), entry));
    id
}

#[test]
fn what_the_user_already_has_of_a_mod() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, _) = browsing(tmp.path(), usual);
    let (one, two) = (listed(&e, 1), listed(&e, 2));
    let have = |m| have(&e.snapshot(), m);
    assert_eq!(have(&one), Have::Nothing);
    let id = downloaded(&e, 1, 501);
    assert_eq!(have(&one), Have::Downloaded(id));

    let mut m = ModEntry::new_for_test("installed");
    m.nexus = Some(NexusRef { domain: GAME.to_uppercase(), mod_id: 1, file_id: 500 });
    e.mutate(|s| s.game_state.mods.insert(m.id.clone(), m));
    assert_eq!(have(&one), Have::Installed { mod_id: "installed".into(), update: false });
    // Of two files, the one with an update.
    let mut m = ModEntry::new_for_test("older");
    m.nexus = Some(NexusRef { domain: GAME.into(), mod_id: 1, file_id: 499 });
    m.version = Some("1.0".into());
    m.attributes.insert("newestVersion".into(), json!("2.0"));
    m.attributes.insert("newestFileId".into(), json!(501));
    e.mutate(|s| s.game_state.mods.insert(m.id.clone(), m));
    assert_eq!(have(&one), Have::Installed { mod_id: "older".into(), update: true });
    assert_eq!(have(&two), Have::Nothing);
}

/// The button downloads the mod's main file through the queue and installs it.
#[test]
fn installing_goes_through_the_download_queue() {
    let tmp = tempfile::tempdir().unwrap();
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("archive/pc/mod/one.archive", zip::write::SimpleFileOptions::default()).unwrap();
    zip.write_all(b"one").unwrap();
    let cdn = crate::download::test_server::TestServer::start(zip.finish().unwrap().into_inner());
    let url = cdn.url("Mod%201.zip");
    let (e, asked, base) = browsing_at(tmp.path(), move |r| match r.path.as_str() {
        "/v1/games/cyberpunk2077/mods/1/files/501" => {
            Some((200, json!({ "file_id": 501, "name": "Mod 1", "file_name": "Mod 1-1-2-9-1.zip", "version": "2.9.1" }).to_string()))
        }
        "/v1/games/cyberpunk2077/mods/1/files/501/download_link" => {
            Some((200, json!([{ "URI": url, "name": "CDN", "short_name": "CDN" }]).to_string()))
        }
        _ => usual(r),
    });
    logged_in(&e, &base, true);
    e.install_browsed_mod(&uid(1));
    assert_eq!(have(&e.snapshot(), &listed(&e, 1)), Have::Installing);
    wait_for("the install", || e.snapshot().browse.installing.is_empty());
    let s = e.snapshot();
    let m = s.game_state.mods.values().next().unwrap_or_else(|| panic!("{:?}", s.notifications));
    assert_eq!(m.nexus.as_ref().map(|n| (n.mod_id, n.file_id)), Some((1, 501)));
    assert!(matches!(have(&s, &s.browse.mods.items[0]), Have::Installed { .. }));
    assert!(asked.lock().iter().any(|r| r.path.ends_with("download_link") && r.keyed));
}

/// Several main files and none of them the primary one: the user picks.
#[test]
fn a_mod_with_several_main_files_asks_which() {
    let tmp = tempfile::tempdir().unwrap();
    let files = json!({ "files": [
        { "file_id": 501, "name": "Lite", "version": "1.0", "category_id": 1, "file_name": "a.zip", "is_primary": false, "uploaded_timestamp": 10, "size_in_bytes": 2048 },
        { "file_id": 502, "name": "Full", "version": "1.1", "category_id": 1, "file_name": "b.zip", "is_primary": false, "uploaded_timestamp": 20, "size_in_bytes": 4096 },
        { "file_id": 503, "name": "Old", "version": "0.9", "category_id": 4, "file_name": "c.zip", "is_primary": false, "uploaded_timestamp": 30 }
    ], "file_updates": [] });
    let (e, asked, base) = browsing_at(tmp.path(), move |r| match r.path.as_str() {
        "/v1/games/cyberpunk2077/mods/1/files" => Some((200, files.to_string())),
        p if p == format!("/v3/mods/{}", uid(1)) => Some(mod_page(1, false, 2)),
        _ => usual(r),
    });
    logged_in(&e, &base, true);
    e.install_browsed_mod(&uid(1));
    wait_for("the question", || e.snapshot().question.is_some());
    let q = e.snapshot().question.clone().unwrap();
    assert_eq!(q.title, "Choose a file to install");
    assert_eq!(q.choices.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["Full", "Lite"], "the newest first, no old files");
    e.answer_question(q.id, "Cancel");
    wait_for("the end", || e.snapshot().browse.installing.is_empty());
    assert!(e.snapshot().notifications.is_empty(), "{:?}", e.snapshot().notifications);
    assert!(!asked.lock().iter().any(|r| r.path.contains("download_link")));
}

/// A mod without a file a mod manager can take says so.
#[test]
fn a_mod_without_files_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, _, base) = browsing_at(tmp.path(), |r| {
        if r.path == format!("/v3/mods/{}", uid(1)) {
            let mut page: Value = serde_json::from_str(&mod_page(1, true, 1).1).unwrap();
            page["data"]["main_file_version"] = Value::Null;
            return Some((200, page.to_string()));
        }
        usual(r)
    });
    logged_in(&e, &base, true);
    e.install_browsed_mod(&uid(1));
    wait_for("the note", || !e.snapshot().notifications.is_empty());
    assert!(e.snapshot().browse.installing.is_empty());
    let note = e.snapshot().notifications.last().unwrap().text.clone();
    assert!(note.contains("Failed to install Mod 1") && note.contains("isn't available through Vortex"), "{note}");
}

/// "Add collection" is the same as following the site's link.
#[test]
fn adding_a_collection_uses_its_latest_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, _) = browsing(tmp.path(), usual);
    let c = e.snapshot().browse.collections.items[0].clone();
    assert_eq!(c.nxm(), format!("nxm://{GAME}/collections/slug1/revisions/114"));
    assert!(!collection_added(&e.snapshot(), "slug1"));
    e.mutate(|s| {
        let entry = json!({ "slug": "slug1", "name": "Collection 1", "revision": 114, "folder": "x", "installed_at": chrono::Utc::now(), "required": 1, "optional": 0 });
        s.game_state.collections.insert("slug1".into(), serde_json::from_value(entry).unwrap());
    });
    assert!(collection_added(&e.snapshot(), "slug1"));
}

#[test]
fn the_games_categories_are_a_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let (e, _) = browsing(tmp.path(), |r| {
        if r.path == format!("/v3/games/{GAME}/mod-categories") {
            let c = |id: &str, name: &str, parent: Option<&str>| json!({ "id": id, "game_scoped_id": id, "name": name, "parent_id": parent });
            return Some((200, json!({ "data": { "categories": [c("3", "Swords", Some("2")), c("2", "Weapons", None), c("1", "Armour", None)] } }).to_string()));
        }
        usual(r)
    });
    e.load_browse_categories();
    wait_for("the categories", || !matches!(e.snapshot().browse.categories, Categories::Loading));
    let s = e.snapshot();
    let Categories::Loaded(list) = &s.browse.categories else { panic!("{:?}", s.browse.categories) };
    assert_eq!(list, &[("Armour".to_string(), 0), ("Weapons".to_string(), 0), ("Swords".to_string(), 1)]);
}

/// Pictures are kept as files, so the page can draw them.
#[test]
fn pictures_are_kept_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let (base, asked) = answering(|r| if r.path == "/pic.png" { Some((200, "picture".into())) } else { None });
    let url = format!("{base}/pic.png");
    assert_eq!(e.web_picture(&url), None, "on its way");
    wait_for("the picture", || e.web_picture(&url).is_some());
    let path = e.web_picture(&url).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"picture");
    assert!(path.starts_with(&e.paths.root));
    // A missing one is asked for once.
    let gone = format!("{base}/gone.png");
    e.web_picture(&gone);
    wait_for("the answer", || asked.lock().iter().any(|r| r.path == "/gone.png"));
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(e.web_picture(&gone), None);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(asked.lock().len(), 2);
    assert_eq!(e.web_picture("file:///etc/hosts"), None, "only pictures from the web");
    assert_eq!(asked.lock().len(), 2);
}

/// Old pictures don't pile up.
#[test]
fn old_pictures_are_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("browse");
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["old", "new"] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(40 * 24 * 3600);
    std::fs::File::options().write(true).open(dir.join("old")).unwrap().set_modified(long_ago).unwrap();
    pictures::prune(&dir);
    assert!(!dir.join("old").exists() && dir.join("new").exists());
}
