//! The file requirements check: upstream's cases (`fileRequirementsCheck.test.ts`,
//! `mapRequirementsReport.test.ts`, the resolver's tests), then the whole
//! check and its actions against a local server.

use serde_json::{Value, json};

use super::*;
use crate::download_queue::tests::{GAME, engine_in, wait_for};
use crate::mod_meta::tests::{api_server, logged_in};
use crate::state::{DownloadEntry, DownloadOrigin, ModEntry, NexusRef};

/// A file version: id, its chain (update group) and its mod.
fn version(id: &str, chain: &str) -> FileVersion {
    FileVersion { id: id.into(), mod_id: format!("mod-of-{chain}"), mod_file_id: chain.into(), name: format!("name-{id}"), version: "1.0".into() }
}

fn row(source: &str, definition: &str, version: &str, chain: &str) -> CandidateRow {
    CandidateRow {
        source_version_id: source.into(),
        definition_id: definition.into(),
        mod_file_id: chain.into(),
        version_id: version.into(),
        position: "1.0".into(),
        category: "main".into(),
        mod_status: "published".into(),
        mod_id: format!("mod-of-{chain}"),
    }
}

fn file(uid: &str, place: Place) -> FileRef {
    FileRef {
        uid: uid.into(),
        mod_uid: format!("moduid-{uid}"),
        mod_name: format!("Mod {uid}"),
        summary: None,
        file_name: format!("{uid}.zip"),
        version: "1.0".into(),
        adult: false,
        domain: None,
        place,
    }
}

fn installed(uid: &str, enabled: bool) -> Installed {
    Installed { file: file(uid, Place::Installed { id: format!("vortex-{uid}"), enabled }), enabled, emits: true }
}

/// Resolve with what the endpoints would answer.
fn resolve_with(installed: Vec<Installed>, downloaded: &[&str], versions: &[FileVersion], rows: &[CandidateRow], mods: &[ModSummary]) -> Vec<SourceRequirements> {
    let owned = Owned { installed, downloaded: downloaded.iter().map(|uid| file(uid, Place::Downloaded(format!("download-{uid}")))).collect() };
    let mut candidates: HashMap<String, Vec<CandidateRow>> = HashMap::new();
    for r in rows {
        candidates.entry(r.source_version_id.clone()).or_default().push(r.clone());
    }
    let details = Details {
        versions: versions.iter().map(|v| (v.id.clone(), v.clone())).collect(),
        mods: mods.iter().map(|m| (m.id.clone(), m.clone())).collect(),
        domains: HashMap::new(),
    };
    resolve(&owned, &candidates, &details)
}

fn only(found: &[SourceRequirements]) -> &FileRequirement {
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].requirements.len(), 1, "{found:?}");
    &found[0].requirements[0]
}

fn replaces(fix: &Fix) -> Option<&str> {
    fix.replaces.as_ref().map(|f| f.uid.as_str())
}

#[test]
fn a_missing_file_is_offered_for_download() {
    let mods = [ModSummary { id: "mod-of-dep".into(), name: "SkyUI".into(), summary: "UI".into(), adult_content: true }];
    let found = resolve_with(vec![installed("src", true)], &[], &[version("src", "s"), version("cand", "dep")], &[row("src", "def", "cand", "dep")], &mods);
    let r = only(&found);
    assert_eq!((r.id.as_str(), r.category()), ("def", Category::Download));
    let f = &r.options[0].file;
    assert_eq!((f.uid.as_str(), f.mod_name.as_str(), f.file_name.as_str(), f.version.as_str(), f.adult), ("cand", "SkyUI", "name-cand", "1.0", true));
    assert_eq!(f.summary.as_deref(), Some("UI"));
    assert_eq!(f.place, Place::Nexus);
    assert_eq!(found[0].source.mod_name, "Mod src");
}

#[test]
fn collection_mods_satisfy_but_ask_for_nothing() {
    let mut managed = installed("coll", true);
    managed.emits = false;
    let versions = [version("a", "a"), version("coll", "c"), version("cand", "dep")];
    let found = resolve_with(vec![installed("a", true), managed.clone()], &[], &versions, &[row("a", "d1", "cand", "dep"), row("coll", "d2", "cand", "dep")], &[]);
    assert_eq!(only(&found).id, "d1");
    assert_eq!(found[0].source.uid, "a");
    // As a dependency it counts.
    assert!(resolve_with(vec![installed("a", true), managed], &[], &versions, &[row("a", "d1", "coll", "c")], &[]).is_empty());
}

#[test]
fn a_disabled_mod_asks_for_nothing() {
    assert!(resolve_with(vec![installed("src", false)], &[], &[version("src", "s")], &[row("src", "def", "cand", "dep")], &[]).is_empty());
}

#[test]
fn a_wrong_version_is_replaced() {
    // `old` is of the same chain but not among the acceptable versions.
    let versions = [version("src", "s"), version("old", "dep"), version("new", "dep")];
    let rows = [row("src", "def", "new", "dep")];
    let found = resolve_with(vec![installed("src", true), installed("old", true)], &[], &versions, &rows, &[]);
    let r = only(&found);
    assert_eq!(r.category(), Category::Replace);
    assert_eq!((r.options[0].file.uid.as_str(), replaces(&r.options[0])), ("new", Some("old")));
    // Disabled, it doesn't matter: the file is just missing.
    let found = resolve_with(vec![installed("src", true), installed("old", false)], &[], &versions, &rows, &[]);
    assert_eq!(only(&found).category(), Category::Download);
}

#[test]
fn the_right_version_is_there_but_disabled() {
    let versions = [version("src", "s"), version("old", "dep"), version("right", "dep")];
    let rows = [row("src", "def", "right", "dep")];
    let found = resolve_with(vec![installed("src", true), installed("old", true), installed("right", false)], &[], &versions, &rows, &[]);
    let r = only(&found);
    assert_eq!(r.category(), Category::Switch);
    assert_eq!((r.options[0].file.uid.as_str(), replaces(&r.options[0])), ("right", Some("old")));
    // Nothing wrong enabled: the user turned it off on purpose.
    assert!(resolve_with(vec![installed("src", true), installed("right", false)], &[], &versions, &rows, &[]).is_empty());
}

#[test]
fn a_downloaded_file_is_offered_for_install() {
    let versions = [version("src", "s"), version("dl", "dep"), version("old", "dep")];
    let rows = [row("src", "def", "dl", "dep")];
    let found = resolve_with(vec![installed("src", true)], &["dl"], &versions, &rows, &[]);
    let r = only(&found);
    assert_eq!(r.category(), Category::InstallDownloaded);
    assert_eq!(r.options[0].file.place, Place::Downloaded("download-dl".into()));
    assert_eq!(replaces(&r.options[0]), None);
    // With a wrong version on, installing it switches versions.
    let found = resolve_with(vec![installed("src", true), installed("old", true)], &["dl"], &versions, &rows, &[]);
    assert_eq!(replaces(&only(&found).options[0]), Some("old"));
}

#[test]
fn an_enabled_acceptable_version_satisfies() {
    let versions = [version("src", "s"), version("dep", "dep")];
    assert!(resolve_with(vec![installed("src", true), installed("dep", true)], &[], &versions, &[row("src", "def", "dep", "dep")], &[]).is_empty());
    // One of two alternatives is enough, whichever comes first.
    let rows = [row("src", "or", "a", "g1"), row("src", "or", "b", "g2")];
    let versions = [version("src", "s"), version("b", "g2")];
    assert!(resolve_with(vec![installed("src", true), installed("b", true)], &[], &versions, &rows, &[]).is_empty());
    // The same file installed twice (variants): one enabled copy will do.
    let versions = [version("src", "s"), version("dep", "dep")];
    let twice = vec![installed("src", true), installed("dep", true), installed("dep", false)];
    assert!(resolve_with(twice, &[], &versions, &[row("src", "def", "dep", "dep")], &[]).is_empty());
}

#[test]
fn alternatives_each_offer_what_they_need() {
    let rows = [row("src", "or", "a", "g1"), row("src", "or", "b", "g2"), row("src", "or", "c", "g3")];
    let versions = [version("src", "s"), version("a", "g1"), version("b", "g2"), version("wrong-b", "g2"), version("c", "g3")];
    // a: not owned; b: disabled with a wrong version enabled; c: downloaded.
    let found = resolve_with(vec![installed("src", true), installed("b", false), installed("wrong-b", true)], &["c"], &versions, &rows, &[]);
    let r = only(&found);
    assert_eq!((r.category(), r.options.len()), (Category::PickOne, 3));
    assert_eq!((r.options[0].file.uid.as_str(), &r.options[0].file.place), ("a", &Place::Nexus));
    assert_eq!((r.options[1].file.uid.as_str(), replaces(&r.options[1])), ("b", Some("wrong-b")));
    assert_eq!(r.options[2].file.place, Place::Downloaded("download-c".into()));
    // An alternative turned off on purpose hides the whole requirement.
    assert!(resolve_with(vec![installed("src", true), installed("b", false)], &["c"], &versions, &rows, &[]).is_empty());
}

#[test]
fn the_newest_available_candidate_is_recommended() {
    let versions = [version("src", "s")];
    let at = |v: &str, position: &str, category: &str, status: &str| CandidateRow {
        position: position.into(),
        category: category.into(),
        mod_status: status.into(),
        ..row("src", "def", v, "dep")
    };
    let pick = |rows: &[CandidateRow]| {
        let found = resolve_with(vec![installed("src", true)], &[], &versions, rows, &[]);
        found.first().map(|s| s.requirements[0].options[0].file.uid.clone())
    };
    // Active categories before old versions, then the highest position (a number, not text).
    assert_eq!(pick(&[at("v2", "2", "main", "published"), at("v10", "10", "update", "published"), at("v11", "11", "old_version", "published")]).as_deref(), Some("v10"));
    assert_eq!(pick(&[at("v1", "1", "archived", "hidden"), at("v3", "3", "old_version", "published")]).as_deref(), Some("v3"));
    // Removed files and mods that aren't up any more can't be had.
    assert_eq!(pick(&[at("v1", "1", "removed", "published"), at("v2", "2", "main", "under_moderation"), at("v3", "3", "unknown", "published")]), None);
}

#[test]
fn needing_vortex_itself_is_always_satisfied() {
    let versions = [version("src", "s")];
    let vortex = CandidateRow { mod_id: VORTEX_MOD_UID.into(), ..row("src", "def", "v", "g1") };
    assert!(resolve_with(vec![installed("src", true)], &[], &versions, std::slice::from_ref(&vortex), &[]).is_empty());
    assert!(resolve_with(vec![installed("src", true)], &[], &versions, &[vortex, row("src", "def", "x", "g2")], &[]).is_empty());
}

#[test]
fn issues_are_split_by_category_and_by_hidden() {
    let versions = [version("src", "s"), version("old", "r"), version("new", "r")];
    let rows = [row("src", "d1", "a", "g1"), row("src", "d2", "b", "g2"), row("src", "d3", "new", "r")];
    let found = resolve_with(vec![installed("src", true), installed("old", true)], &[], &versions, &rows, &[]);
    let view = HealthView { files: found, ..Default::default() };
    let mut settings = HealthSettings::default();
    let list = |s: &HealthSettings| -> Vec<(Category, Vec<String>, bool)> {
        view.file_issues(s).into_iter().map(|i| (i.category, i.requirements.iter().map(|r| r.id.clone()).collect(), i.hidden)).collect()
    };
    let d = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(list(&settings), [(Category::Download, d(&["d1", "d2"]), false), (Category::Replace, d(&["d3"]), false)]);
    assert_eq!(view.active_issues(&settings), 2);
    // A partly hidden file shows its other issue as active still.
    settings.hidden_file_requirements.insert("src".into(), d(&["d2", "d3"]));
    assert_eq!(
        list(&settings),
        [(Category::Download, d(&["d1"]), false), (Category::Download, d(&["d2"]), true), (Category::Replace, d(&["d3"]), true)]
    );
    assert_eq!(view.active_issues(&settings), 1);
}

// ----- against a server ---------------------------------------------------------------

/// `(game << 32) | id`, as Nexus Mods puts ids together.
fn uid(id: u64) -> String {
    composite(3333, id)
}

fn nexus_mod(id: &str, mod_id: u64, file_id: u64, enabled: bool) -> ModEntry {
    let mut m = ModEntry::new_for_test(id);
    m.nexus = Some(NexusRef { domain: GAME.into(), mod_id, file_id });
    m.version = Some("1.0".into());
    m.enabled = enabled;
    m
}

const GAME_INFO: &str = r#"{"id":3333,"name":"Cyberpunk 2077","domain_name":"cyberpunk2077","categories":[]}"#;
const CANDIDATES: &str = "/v3/mod-file-versions/dependencies/ranges/materialized/batch";
const VERSIONS: &str = "/v3/mod-file-versions/batch";
const MODS: &str = "/v3/mods/batch";

fn version_row(file: u64, chain: &str, mod_id: u64) -> Value {
    json!({ "id": uid(file), "mod_id": uid(mod_id), "mod_file_id": chain, "name": format!("File {file}"), "version": "2.0", "position": "1", "manifest_url": null })
}

fn candidate_row(source: u64, definition: &str, file: u64, chain: &str, mod_id: u64) -> Value {
    json!({ "source_version_id": uid(source), "definition_id": definition, "mod_file_id": chain, "version_id": uid(file),
            "position": "1.5", "category": "main", "mod_status": "published", "mod_id": uid(mod_id) })
}

fn candidates_body(rows: Value) -> String {
    let n = rows.as_array().unwrap().len();
    json!({ "data": { "candidates": rows }, "meta": { "page": 1, "page_size": 5000, "total_count": n } }).to_string()
}

fn check(e: &std::sync::Arc<Engine>) -> HealthView {
    let before = e.snapshot().health.last_run;
    e.request_health_check(true);
    wait_for("the check", || e.snapshot().health.last_run != before && !e.snapshot().health.running);
    e.snapshot().health.clone()
}

/// Only this check, so the server needs no answers for the other one.
fn files_only(e: &Engine) {
    e.update_settings(|s| s.health_check.mod_requirements_enabled = false).unwrap();
}

#[test]
fn the_whole_check_and_its_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    files_only(&e);
    let (base, asked) = api_server(vec![
        ("GET", format!("/v1/games/{GAME}"), 200, GAME_INFO.into()),
        (
            "POST",
            CANDIDATES.into(),
            200,
            candidates_body(json!([
                candidate_row(101, "d1", 201, "chain-20", 20), // missing
                candidate_row(101, "d2", 302, "chain-30", 30), // 301 is on, 302 off
                candidate_row(101, "d3", 401, "chain-40", 40), // downloaded only
            ])),
        ),
        (
            "POST",
            VERSIONS.into(),
            200,
            json!({ "data": { "versions": [
                version_row(101, "chain-10", 10), version_row(201, "chain-20", 20),
                version_row(301, "chain-30", 30), version_row(302, "chain-30", 30), version_row(401, "chain-40", 40)
            ] } })
            .to_string(),
        ),
        (
            "POST",
            MODS.into(),
            200,
            json!({ "data": { "mods": [
                { "id": uid(20), "game_id": "3333", "name": "Twenty", "summary": "The twentieth", "status": "published", "thumbnail_url": null, "adult_content": true },
                { "id": uid(40), "game_id": "3333", "name": "Forty", "summary": "", "status": "published", "adult_content": false }
            ] } })
            .to_string(),
        ),
    ]);
    logged_in(&e, &base, true);
    let archive = tmp.path().join("forty.zip");
    std::fs::write(&archive, b"PK").unwrap();
    e.mutate_persisted(|s| {
        for m in [nexus_mod("ten", 10, 101, true), nexus_mod("thirty-old", 30, 301, true), nexus_mod("thirty", 30, 302, false)] {
            s.game_state.mods.insert(m.id.clone(), m);
        }
        let download = |id: &str, file_id: u64, path: &std::path::Path| DownloadEntry {
            id: id.into(),
            file_name: format!("{id}.zip"),
            path: path.into(),
            size: 2,
            md5: None,
            nexus: Some(NexusRef { domain: GAME.into(), mod_id: 40, file_id }),
            origin: DownloadOrigin::Own,
            finished_at: chrono::Utc::now(),
            name: None,
            version: None,
        };
        s.downloads.files.insert("dl-40".into(), download("dl-40", 401, &archive));
    });

    let h = check(&e);
    assert!(h.errors.is_empty(), "{:?}", h.errors);
    assert_eq!(h.file_message, "Found 3 file requirements across 1 files");
    let [source] = &h.files[..] else { panic!("{:?}", h.files) };
    assert_eq!((source.source.mod_name.as_str(), source.source.uid.as_str()), ("ten", uid(101).as_str()));
    let missing = &source.requirements[0].options[0].file;
    assert_eq!((missing.mod_name.as_str(), missing.file_name.as_str(), missing.adult), ("Twenty", "File 201", true));
    assert_eq!(missing.mod_page().as_deref(), Some("https://www.nexusmods.com/cyberpunk2077/mods/20"));
    assert_eq!(missing.file_page().as_deref(), Some("https://www.nexusmods.com/cyberpunk2077/mods/20?tab=files&file_id=201&nmm=1"));
    assert_eq!(source.requirements[1].category(), Category::Switch);
    let downloaded = &source.requirements[2].options[0].file;
    assert_eq!((downloaded.mod_name.as_str(), &downloaded.place), ("Forty", &Place::Downloaded("dl-40".into())));

    // What was asked: the enabled files' dependencies, everything installed, the surfaced mods.
    let bodies = |path: &str| -> Vec<Value> {
        asked.lock().iter().filter(|a| a.path == path).map(|a| serde_json::from_str(&a.body).unwrap()).collect()
    };
    assert!(asked.lock().iter().all(|a| a.keyed));
    assert_eq!(bodies(CANDIDATES), [json!({ "version_ids": [uid(101), uid(301)], "page": 1, "page_size": 5000 })]);
    assert_eq!(bodies(VERSIONS)[0], json!({ "version_ids": [uid(101), uid(302), uid(301)] }));

    // Again: nothing but what the server left out the last time.
    let before = asked.lock().len();
    let h = check(&e);
    assert_eq!(h.files.len(), 1);
    let after: Vec<String> = asked.lock()[before..].iter().map(|a| a.path.clone()).collect();
    assert!(!after.iter().any(|p| p == CANDIDATES || p == VERSIONS), "{after:?}");

    // Hiding is kept by source file.
    let issues = h.file_issues(&e.snapshot().settings.health_check);
    let switch = issues.iter().find(|i| i.category == Category::Switch).unwrap();
    e.set_file_issues_hidden(std::slice::from_ref(switch), true);
    assert_eq!(e.snapshot().settings.health_check.hidden_file_requirements[&uid(101)], ["d2"]);
    e.set_file_issues_hidden(std::slice::from_ref(switch), false);
    assert!(e.snapshot().settings.health_check.hidden_file_requirements.is_empty());

    // Switching: the right version on, the wrong one off; the issue is gone.
    let fix = switch.requirements[0].options[0].clone();
    e.apply_fixes(vec![fix]);
    wait_for("the switch", || {
        let s = e.snapshot();
        s.game_state.mods["thirty"].enabled && !s.game_state.mods["thirty-old"].enabled
    });
    let h = check(&e);
    assert_eq!(h.files[0].requirements.len(), 2, "{:?}", h.files);

    // Turned off in the settings.
    e.update_settings(|s| s.health_check.file_requirements_enabled = false).unwrap();
    let h = check(&e);
    assert!(h.files.is_empty());
    assert_eq!(h.file_message, "File requirements check disabled");
}

/// The candidates come in pages.
#[test]
fn every_page_of_candidates_is_read() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    // The server answers every page with the same row out of two.
    let (base, asked) = api_server(vec![(
        "POST",
        CANDIDATES.into(),
        200,
        json!({ "data": { "candidates": [candidate_row(1, "d", 2, "c", 3)] }, "meta": { "page": 1, "page_size": 1, "total_count": 2 } }).to_string(),
    )]);
    logged_in(&e, &base, false);
    let rows = e.block_on(e.nexus.dependency_candidates(&[uid(1)])).unwrap();
    assert_eq!(rows.len(), 2);
    let pages: Vec<u64> = asked.lock().iter().map(|a| serde_json::from_str::<Value>(&a.body).unwrap()["page"].as_u64().unwrap()).collect();
    assert_eq!(pages, [1, 2]);
}

#[test]
fn a_failed_check_says_so_and_keeps_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    files_only(&e);
    let (base, _) = api_server(vec![("GET", format!("/v1/games/{GAME}"), 200, GAME_INFO.into())]);
    logged_in(&e, &base, false);
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("ten".into(), nexus_mod("ten", 10, 101, true));
    });
    let h = check(&e);
    assert!(h.files.is_empty());
    assert_eq!(h.file_message, "Failed to check file-level requirements");
    assert!(h.errors.iter().any(|m| m.starts_with("Failed to check file-level requirements: ")), "{:?}", h.errors);
}

/// A server that doesn't answer mustn't keep the check running.
#[test]
fn a_slow_check_is_stopped_with_a_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let (base, _) = api_server(vec![("GET", format!("/v1/games/{GAME}"), 200, GAME_INFO.into())]);
    logged_in(&e, &base, false);
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("ten".into(), nexus_mod("ten", 10, 101, true));
    });
    let (found, error) = e.block_on(e.check_file_requirements_within(std::time::Duration::ZERO));
    assert!(found.files.is_empty());
    assert_eq!(error.as_deref(), Some("Health check timed out after 0ms"));
    let s = e.snapshot();
    let note = s.notifications.iter().find(|n| n.extra.title.as_deref() == Some("Health check timed out")).expect("a warning");
    assert_eq!(note.text, "File Requirements took too long and was stopped. Refresh to try again.");
}

#[test]
fn nothing_installed_asks_for_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    files_only(&e);
    let (base, asked) = api_server(vec![]);
    logged_in(&e, &base, false);
    let h = check(&e);
    assert_eq!(h.file_message, "All file requirements satisfied (checked 0 files)");
    assert!(asked.lock().is_empty());
}

/// Installing a downloaded file enables it, whatever "Enable Mods when
/// installed" says, and turns the wrong version off.
#[test]
fn installing_a_downloaded_file_makes_it_the_active_version() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    e.update_settings(|s| {
        s.auto_enable = false;
        s.auto_deploy = false;
    })
    .unwrap();
    let archive = tmp.path().join("right.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).unwrap());
    zip.start_file("archive/pc/mod/right.archive", zip::write::SimpleFileOptions::default()).unwrap();
    std::io::Write::write_all(&mut zip, b"x").unwrap();
    zip.finish().unwrap();
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("wrong".into(), nexus_mod("wrong", 30, 301, true));
        s.downloads.files.insert(
            "dl".into(),
            DownloadEntry {
                id: "dl".into(),
                file_name: "right.zip".into(),
                path: archive.clone(),
                size: std::fs::metadata(&archive).unwrap().len(),
                md5: None,
                // Another mod page, so it isn't taken for a newer version of the wrong one.
                nexus: Some(NexusRef { domain: GAME.into(), mod_id: 31, file_id: 302 }),
                origin: DownloadOrigin::Own,
                finished_at: chrono::Utc::now(),
                name: Some("Right".into()),
                version: Some("2.0".into()),
            },
        );
    });
    let wrong = FileRef { place: Place::Installed { id: "wrong".into(), enabled: true }, ..file(&uid(301), Place::Nexus) };
    e.apply_fixes(vec![Fix { file: file(&uid(302), Place::Downloaded("dl".into())), replaces: Some(wrong) }]);
    wait_for("the install", || {
        let s = e.snapshot();
        !s.game_state.mods["wrong"].enabled && s.game_state.mods.values().any(|m| m.enabled && m.nexus.as_ref().is_some_and(|n| n.file_id == 302))
    });
}

/// A change to a disabled mod or to the downloads counts for this check, so it runs by itself.
#[test]
fn downloads_and_disabled_mods_trigger_the_check() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let runs = |e: &std::sync::Arc<Engine>| {
        let before = e.snapshot().health.last_run;
        for _ in 0..12 {
            e.health_check_on_change();
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        e.snapshot().health.last_run != before
    };
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("ten".into(), nexus_mod("ten", 10, 101, true));
    });
    assert!(runs(&e));
    assert!(!runs(&e), "nothing changed");
    e.mutate_persisted(|s| {
        s.game_state.mods.insert("off".into(), nexus_mod("off", 30, 301, false));
    });
    assert!(runs(&e), "a disabled version of a required file");
}
