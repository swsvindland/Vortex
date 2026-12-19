//! Update detection on Nexus Mods API responses in the documented format
//! (`GET /v1/games/{game}/mods/{id}/files.json`, `.../mods/updated.json`).

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::*;
use crate::nexus::ModFiles;
use crate::state::{ModEntry, NexusRef};

fn files(name: &str) -> ModFiles {
    let text = match name {
        "chain" => include_str!("fixtures/files_chain.json"),
        "unlinked" => include_str!("fixtures/files_unlinked.json"),
        _ => unreachable!(),
    };
    serde_json::from_str(text).expect("recorded response parses")
}

fn installed(file_id: u64, version: &str) -> ModEntry {
    let mut m = ModEntry::new_for_test("better-lanterns");
    m.nexus = Some(NexusRef { domain: "skyrimspecialedition".into(), mod_id: 1290, file_id });
    m.version = Some(version.into());
    m
}

/// What `check_for_updates` does for one mod: look up, write the attributes.
fn check(m: &mut ModEntry, files: &ModFiles) -> bool {
    let file_id = m.nexus.as_ref().map(|n| n.file_id);
    let newest = newest_file(files, file_id.unwrap(), m.version.as_deref(), false);
    apply(&mut m.attributes, &newest, m.version.as_deref(), file_id)
}

#[test]
fn recorded_responses_parse() {
    let f = files("chain");
    assert_eq!(f.files.len(), 4);
    assert_eq!(f.file_updates.len(), 2);
    assert_eq!(f.files[2].category_name.as_deref(), Some("MAIN"));
    assert_eq!(f.files[1].changelog_html.as_deref(), Some("Fixed the lanterns in Riverwood."));
    let f = files("unlinked");
    assert_eq!(f.files[2].size_in_bytes, None);
    let list: Vec<UpdatedMod> = serde_json::from_str(include_str!("fixtures/updated_1w.json")).unwrap();
    assert_eq!(list[0], UpdatedMod { mod_id: 1290, latest_file_update: 1700000000, latest_mod_activity: 1700000300 });
}

#[test]
fn follows_the_update_chain_to_the_newest_file() {
    let f = files("chain");
    let chain = find_latest_update(&f.file_updates, 4410);
    assert_eq!(chain.iter().map(|u| u.new_file_id).collect::<Vec<_>>(), [5120, 6007]);

    let mut m = installed(4410, "1.0");
    assert!(check(&mut m, &f), "an update is found");
    assert_eq!(m.attributes["newestFileId"], json!(6007));
    assert_eq!(m.attributes["newestVersion"], json!("1.2"));
    assert_eq!(
        m.attributes["newestChangelog"],
        json!({ "format": "html", "content": "Fixed the lanterns in Riverwood.</br>Added lanterns to Whiterun.<br/>ESL-flagged." })
    );
    assert_eq!(update_state(&m), UpdateState::Update);
    assert_eq!(newest_file_id(&m), Some(6007));

    // Checking again finds nothing new.
    assert!(!check(&mut m, &f));
}

#[test]
fn the_newest_file_is_current() {
    let f = files("chain");
    let mut m = installed(6007, "1.2");
    assert!(!check(&mut m, &f));
    assert_eq!(m.attributes["newestFileId"], json!(6007));
    assert_eq!(update_state(&m), UpdateState::Current);
    assert!(!m.attributes.contains_key("newestChangelog"));

    // An optional file of the same mod has no chain and isn't the only
    // current file: it stays as it is.
    let mut optional = installed(6008, "1.2");
    check(&mut optional, &f);
    assert_eq!(update_state(&optional), UpdateState::Current);
}

#[test]
fn deleted_successors_are_skipped() {
    let mut f = files("chain");
    // The author deleted the newest upload.
    f.files.iter_mut().find(|x| x.file_id == 6007).unwrap().category_id = Some(6);
    let mut m = installed(4410, "1.0");
    check(&mut m, &f);
    assert_eq!(m.attributes["newestFileId"], json!("unknown"), "1.1 is an old version: pick on the website");
    assert_eq!(m.attributes["newestVersion"], json!("1.1"));
    assert_eq!(update_state(&m), UpdateState::UpdateSite);
}

#[test]
fn an_unlinked_main_file_is_the_update() {
    // The author uploaded 2.1.0 without saying it replaces 2.0.1; it is the
    // only file that isn't old or deleted.
    let f = files("unlinked");
    let mut m = installed(880, "2.0.1");
    m.nexus.as_mut().unwrap().mod_id = 320;
    assert!(check(&mut m, &f));
    assert_eq!(m.attributes["newestFileId"], json!(1022));
    assert_eq!(m.attributes["newestVersion"], json!("2.1.0"));
    assert_eq!(m.attributes["newestChangelog"]["content"], json!("Compatible with the new game patch."));
    assert_eq!(update_state(&m), UpdateState::Update);
}

#[test]
fn a_removed_file_is_found_by_version() {
    let f = files("unlinked");
    // File 700 is no longer listed; its version matches the current file's.
    let mut m = installed(700, "v2.1");
    let newest = newest_file(&f, 700, m.version.as_deref(), false);
    // Not the only current file's chain: the fallback picks 1022 first.
    assert_eq!(newest.file.as_ref().and_then(|f| f.file_id), Some(1022));
    check(&mut m, &f);
    assert_eq!(update_state(&m), UpdateState::Update);

    // With two current files the fallback doesn't apply; the version does.
    let mut f2 = f.clone();
    f2.files[2].category_id = Some(3);
    f2.files[2].category_name = Some("OPTIONAL".into());
    let newest = newest_file(&f2, 700, Some("2.1.0"), false);
    assert_eq!(newest.file.and_then(|f| f.file_id), Some(1022));
    let none = newest_file(&f2, 700, Some("9.9"), false);
    assert_eq!(none, Newest::default());
}

#[test]
fn nothing_known_clears_the_attributes() {
    let mut attrs = Map::new();
    attrs.insert("newestFileId".into(), json!(5));
    attrs.insert("newestVersion".into(), json!("1.1"));
    attrs.insert("lastUpdateTime".into(), json!(1));
    apply(&mut attrs, &Newest::default(), Some("1.0"), Some(4));
    assert!(attrs.is_empty());
}

#[test]
fn update_chains_with_loops_end() {
    let mut f = files("chain");
    f.file_updates.push(crate::nexus::FileUpdate {
        new_file_id: 4410,
        new_file_name: String::new(),
        old_file_id: 6007,
        old_file_name: String::new(),
        uploaded_timestamp: None,
    });
    let chain = find_latest_update(&f.file_updates, 4410);
    assert_eq!(chain.len(), 2);
}

#[test]
fn update_state_compares_cleaned_versions() {
    let mut m = installed(1, "1.2");
    m.attributes.insert("newestVersion".into(), Value::from("v1.2.0"));
    assert_eq!(update_state(&m), UpdateState::Current);
    m.attributes.insert("newestVersion".into(), Value::from("1.1"));
    assert_eq!(update_state(&m), UpdateState::Update, "downgrades count");
    m.nexus = None;
    assert_eq!(update_state(&m), UpdateState::Current, "no source, no update");
}

#[test]
fn version_clean_matches_semver_coerce() {
    assert_eq!(version_clean("1.2"), "1.2.0");
    assert_eq!(version_clean("v1.2.3"), "1.2.3");
    assert_eq!(version_clean("1.2.3.4"), "1.2.3");
    assert_eq!(version_clean("2.0.0-beta.2"), "2.0.0-beta.2");
    assert_eq!(version_clean("1.02"), "1.2.0");
    assert_eq!(version_clean("Release 7"), "7.0.0");
    assert_eq!(version_clean("SE"), "0.0.0-SE");
    assert_eq!(version_clean(""), "0.0.0-");
}

#[test]
fn the_update_list_picks_what_to_check() {
    let list: Vec<UpdatedMod> = serde_json::from_str(include_str!("fixtures/updated_1w.json")).unwrap();
    let now = 1_700_100_000_000;
    let c = |id: &str, domain: &str, mod_id: u64, last: Option<i64>| Candidate {
        id: id.into(),
        domain: domain.into(),
        mod_id,
        last_update: last,
    };
    let mods = vec![
        // Changed after its last check.
        c("lanterns", "skyrimspecialedition", 1290, Some(1_699_000_000_000)),
        // Last checked after its last change.
        c("loot", "skyrimspecialedition", 320, Some(now - 2 * ONE_DAY)),
        // Not in the list and checked recently.
        c("quiet", "skyrimspecialedition", 5, Some(now - 2 * ONE_DAY)),
        // Not checked for over 28 days.
        c("stale", "skyrimspecialedition", 6, Some(now - 29 * ONE_DAY)),
        // Never checked.
        c("new", "skyrimspecialedition", 7, None),
        // No list for its game.
        c("other", "fallout4", 8, Some(now)),
    ];
    let lists = BTreeMap::from([("skyrimspecialedition".to_string(), list)]);
    let mut picked: Vec<&str> = filter_by_update_list(&mods, &lists, now).into_iter().collect();
    picked.sort();
    assert_eq!(picked, ["lanterns", "new", "other", "stale"]);

    assert_eq!(min_age(&mods), now - 29 * ONE_DAY);
    assert_eq!(update_period(now, now - ONE_DAY / 2).0, "1d");
    assert_eq!(update_period(now, now - 3 * ONE_DAY).0, "1w");
    assert_eq!(update_period(now, 0), ("1m", ONE_MONTH));
}
