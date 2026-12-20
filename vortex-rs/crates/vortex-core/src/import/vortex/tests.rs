use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::*;
use crate::deploy::DeployMethod;
use crate::state::{DEFAULT_PROFILE_ID, ModEntry};

fn write(path: &Path, content: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn skyrim() -> std::sync::Arc<dyn GameSupport> {
    games::by_id("skyrimse").unwrap()
}

/// A Vortex with two Skyrim profiles, a collection and one other game.
struct Fixture {
    _tmp: tempfile::TempDir,
    data: VortexData,
    game_dir: PathBuf,
    staging: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let userdata = tmp.path().join("Vortex");
    let game_dir = tmp.path().join("game");
    let vstaging = userdata.join("skyrimse").join("mods");
    write(&vstaging.join("SkyUI-12604-5-2").join("Interface/skyui.swf"), "swf");
    write(&vstaging.join("Patch").join("patch.esp"), "esp");
    write(&vstaging.join("my collection").join("collection.json"), &json!({
        "info": { "name": "My Collection", "author": "curator", "domainName": "skyrimspecialedition" },
        "mods": [
            { "name": "SkyUI", "version": "5.2", "optional": false, "domainName": "skyrimspecialedition", "source": { "type": "nexus", "modId": 12604, "fileId": 1 } },
            { "name": "Extra", "version": "1", "optional": true, "domainName": "skyrimspecialedition", "source": { "type": "nexus", "modId": 2, "fileId": 2 } }
        ],
        "modRules": []
    }).to_string());
    write(&userdata.join("downloads").join("skyrimse").join("SkyUI-12604-5-2.7z"), "archive");
    write(&userdata.join("skyrimse").join("profiles").join("p1").join("plugins.txt"), "*patch.esp\n");
    write(&userdata.join("skyrimse").join("profiles").join("p1").join("skyrim.ini"), "[General]\n");
    let data_dir = game_dir.join("Data");
    let state = json!({
        "persistent": {
            "mods": {
                "skyrimse": {
                    "SkyUI-12604-5-2": {
                        "id": "SkyUI-12604-5-2", "state": "installed", "type": "", "installationPath": "SkyUI-12604-5-2",
                        "attributes": {
                            "name": "SkyUI", "logicalFileName": "SkyUI 5.2", "version": "5.2", "source": "nexus",
                            "modId": 12604, "fileId": "1", "downloadGame": "skyrimse", "fileMD5": "AAA", "fileName": "SkyUI-12604-5-2.7z",
                            "fileSize": 7, "installTime": "2024-03-01T10:00:00.000Z", "author": "schlangster", "category": 42,
                            "installerChoices": { "type": "fomod", "options": [ { "name": "Main", "groups": [] } ] }
                        },
                        "rules": [ { "type": "before", "reference": { "fileMD5": "BBB" } }, { "type": "after", "reference": { "id": "gone" } } ],
                        "fileOverrides": [ data_dir.join("Interface").join("skyui.swf").to_string_lossy() ],
                        "enabledINITweaks": [ "tweak.ini" ]
                    },
                    "Patch": {
                        "id": "Patch", "state": "installed", "type": "", "installationPath": "Patch",
                        "attributes": { "customFileName": "My patch", "fileMD5": "BBB", "referenceTag": "tag-patch" }
                    },
                    "Downloading": { "id": "Downloading", "state": "downloaded", "installationPath": "Downloading", "attributes": {} },
                    "Gone": { "id": "Gone", "state": "installed", "installationPath": "Gone", "attributes": { "name": "Gone" } },
                    "my collection": {
                        "id": "my collection", "state": "installed", "type": "collection", "installationPath": "my collection",
                        "attributes": { "name": "My Collection", "collectionSlug": "abcdef", "revisionNumber": 3, "installTime": "2024-03-02T10:00:00.000Z" },
                        "rules": [
                            { "type": "requires", "reference": { "fileMD5": "AAA", "tag": "tag-skyui" } },
                            { "type": "recommends", "reference": { "tag": "tag-patch" } }
                        ]
                    }
                },
                "cyberpunk2077": { "x": { "id": "x", "state": "installed", "installationPath": "x", "attributes": {} } }
            },
            "profiles": {
                "p1": { "id": "p1", "gameId": "skyrimse", "name": "Main", "lastActivated": 1700000000000u64,
                        "modState": { "SkyUI-12604-5-2": { "enabled": true }, "Patch": { "enabled": false } },
                        "features": { "local_saves": true, "local_game_settings": true } },
                "p2": { "id": "p2", "gameId": "skyrimse", "name": "Testing", "lastActivated": 1600000000000u64,
                        "modState": { "Patch": { "enabled": true }, "Gone": { "enabled": true } } },
                "p3": { "id": "p3", "gameId": "cyberpunk2077", "name": "Default", "modState": {} }
            },
            "downloads": { "files": {
                "d1": { "state": "finished", "game": ["skyrimse"], "localPath": "SkyUI-12604-5-2.7z", "size": 7, "fileMD5": "AAA",
                        "fileTime": 1700000000000u64, "modInfo": { "name": "SkyUI", "version": "5.2",
                        "nexus": { "ids": { "gameId": "skyrimspecialedition", "modId": 12604, "fileId": 1 } } } },
                "d2": { "state": "finished", "game": ["skyrimse"], "localPath": "missing.7z" },
                "d3": { "state": "paused", "game": ["skyrimse"], "localPath": "partial.7z" },
                "d4": { "state": "finished", "game": ["cyberpunk2077"], "localPath": "cp.zip" }
            } },
            "categories": { "skyrimse": { "42": { "name": "User Interface", "order": 0 } } },
            "loadOrder": { "p1": [ { "id": "patch.esp", "modId": "Patch", "enabled": true, "name": "patch.esp" } ] },
            "loadOrders": { "p2": { "named": { "Patch": { "pos": 0, "enabled": true } } } }
        },
        "settings": {
            "gameMode": { "discovered": { "skyrimse": {
                "path": game_dir.to_string_lossy(),
                "tools": {
                    "skse64": { "id": "skse64", "path": game_dir.join("skse64_loader.exe").to_string_lossy(), "parameters": ["-x"] },
                    "abc123": { "id": "abc123", "name": "xEdit", "custom": true, "path": "C:\\Tools\\SSEEdit.exe", "onStart": "hide" }
                }
            } } },
            "mods": { "activator": { "skyrimse": "hardlink_activator" } },
            "profiles": { "lastActiveProfile": { "skyrimse": "p1" } },
            "interface": { "primaryTool": { "skyrimse": "skse64" }, "tools": { "pinned": { "skyrimse": { "abc123": true, "skse64": false } } } }
        }
    });
    let staging = tmp.path().join("rs").join("skyrimse").join("mods");
    Fixture { data: VortexData { userdata, state }, game_dir, staging, _tmp: tmp }
}

#[test]
fn summary_counts_per_game() {
    let f = fixture();
    let s = summarize(&f.data);
    assert_eq!(s.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["cyberpunk2077", "skyrimse"]);
    let sky = &s[1];
    assert!(sky.supported);
    assert_eq!((sky.mods, sky.collections, sky.profiles, sky.downloads), (3, 1, 2, 1));
    assert_eq!(sky.staging, f.data.userdata.join("skyrimse").join("mods"));
    assert_eq!(sky.method.as_deref(), Some("hardlink_activator"));
    assert_eq!(s[0].profiles, 1);
}

#[test]
fn converts_mods_profiles_orders_downloads_and_tools() {
    let f = fixture();
    let game = skyrim();
    let c = convert(&f.data, game.as_ref(), &GameState::default(), &DownloadIndex::default(), None, &f.staging);

    assert_eq!(c.mods.keys().collect::<Vec<_>>(), ["Patch", "SkyUI-12604-5-2"]);
    assert_eq!(c.missing, ["Gone"]);
    assert_eq!(c.folders.len(), 3, "both mods and the collection");
    let sky = &c.mods["SkyUI-12604-5-2"];
    assert_eq!(sky.name, "SkyUI 5.2", "upstream's display name");
    assert_eq!(sky.nexus, Some(NexusRef { domain: "skyrimspecialedition".into(), mod_id: 12604, file_id: 1 }));
    assert_eq!(sky.archive_md5.as_deref(), Some("AAA"));
    assert_eq!(sky.archive_size, Some(7));
    assert_eq!(sky.category.as_deref(), Some("User Interface"));
    assert_eq!(sky.attributes["category"], json!(42), "the id stays in the attributes");
    assert_eq!(sky.installed_at.to_rfc3339(), "2024-03-01T10:00:00+00:00");
    assert_eq!(sky.rules, [ModRule { kind: RuleKind::Before, target: "Patch".into() }], "unresolvable rules are dropped");
    assert_eq!(sky.file_overrides, ["Interface/skyui.swf"]);
    assert_eq!(sky.attributes["enabledINITweaks"], json!(["tweak.ini"]));
    assert_eq!(sky.attributes["importedFrom"], json!("Vortex"));
    assert_eq!(sky.installer_choices.as_ref().map(|c| c.options.len()), Some(1));
    assert_eq!(sky.collection.as_deref(), Some("abcdef"));
    assert_eq!(c.mods["Patch"].name, "My patch");
    assert_eq!(c.mods["Patch"].collection.as_deref(), Some("abcdef"));
    assert_eq!(c.mods["Patch"].tag.as_deref(), Some("tag-patch"));

    let coll = &c.collections["abcdef"];
    assert_eq!((coll.name.as_str(), coll.revision, coll.required, coll.optional), ("My Collection", 3, 1, 1));
    assert_eq!(coll.folder, "my collection");
    assert!(coll.plugin_setup.is_some(), "a Bethesda game");

    assert_eq!(c.profiles.len(), 2);
    let p1 = c.profiles.iter().find(|p| p.vortex_id == "p1").unwrap();
    assert_eq!(p1.profile.name, "Main");
    assert!(p1.profile.local_saves && p1.profile.local_game_settings);
    assert_eq!(p1.enabled.iter().collect::<Vec<_>>(), ["SkyUI-12604-5-2"]);
    assert_eq!(p1.load_orders["default"][0].mod_id.as_deref(), Some("Patch"));
    let names: Vec<&str> = p1.files.iter().map(|(_, n)| n.as_str()).collect();
    assert!(names.contains(&"plugins.txt") && names.contains(&"Skyrim.ini"), "{names:?}");
    let p2 = c.profiles.iter().find(|p| p.vortex_id == "p2").unwrap();
    assert_eq!(p2.enabled.iter().collect::<Vec<_>>(), ["Patch"], "a mod that isn't there is not enabled");
    assert_eq!(p2.load_orders["named"][0].id, "Patch", "the old map form");
    assert_eq!(c.last_active.as_deref(), Some("p1"));

    assert_eq!(c.downloads.len(), 1);
    let d = &c.downloads[0];
    assert_eq!((d.id.as_str(), d.origin, d.md5.as_deref()), ("vortex:d1", DownloadOrigin::Vortex, Some("AAA")));
    assert_eq!(d.nexus.as_ref().map(|n| n.mod_id), Some(12604));

    assert_eq!(c.tools["skse64"].parameters.as_deref(), Some(&["-x".to_string()][..]));
    assert!(!c.tools["skse64"].custom);
    assert!(c.tools["abc123"].custom);
    assert_eq!(c.tools["abc123"].name.as_deref(), Some("xEdit"));
    assert_eq!(c.tools["abc123"].on_start, OnStart::Hide);
    assert_eq!(c.primary_tool, Some(Some("skse64".into())));
    assert_eq!(c.pinned, ["abc123"]);
    assert_eq!(c.game_dir.as_deref(), Some(f.game_dir.as_path()));
}

#[test]
fn a_fresh_game_takes_vortexs_profiles() {
    let f = fixture();
    let c = convert(&f.data, skyrim().as_ref(), &GameState::default(), &DownloadIndex::default(), None, &f.staging);
    let mut state = GameState::default();
    state.ensure_profiles();
    let merged = merge(&mut state, &c);
    assert!(merged.took_active);
    assert!(!state.profiles.contains_key(DEFAULT_PROFILE_ID), "the empty default profile goes");
    assert_eq!(state.active_profile, "p1");
    assert!(state.mods["SkyUI-12604-5-2"].enabled);
    assert!(!state.mods["Patch"].enabled);
    assert_eq!(state.enabled_in("p2").into_iter().collect::<Vec<_>>(), ["Patch"]);
    assert_eq!(state.collections.len(), 1);
}

#[test]
fn an_existing_setup_keeps_its_profile_and_mods() {
    let f = fixture();
    let mut state = GameState::default();
    state.mods.insert("Patch".into(), ModEntry::new_for_test("Patch"));
    state.mods.insert("Mine".into(), ModEntry::new_for_test("Mine"));
    state.ensure_profiles();
    state.create_profile("Main", None, None);
    let c = convert(&f.data, skyrim().as_ref(), &state, &DownloadIndex::default(), None, &f.staging);
    assert_eq!(c.already, ["My patch"], "Vortex RS's own mod stays");
    assert_eq!(c.mods.keys().collect::<Vec<_>>(), ["SkyUI-12604-5-2"]);
    assert_eq!(c.ids["Patch"], "Patch");
    let merged = merge(&mut state, &c);
    assert!(!merged.took_active);
    assert_eq!(state.active_profile, DEFAULT_PROFILE_ID);
    assert!(state.mods["Mine"].enabled && !state.mods["SkyUI-12604-5-2"].enabled);
    let main = &state.profiles[&merged.profiles["p1"]];
    assert_eq!(main.name, "Main (2)", "names stay unique");
    assert!(main.enabled.contains("SkyUI-12604-5-2"));
}

#[test]
fn ids_avoid_folders_already_in_staging() {
    let f = fixture();
    write(&f.staging.join("Patch").join("old.txt"), "left over");
    let c = convert(&f.data, skyrim().as_ref(), &GameState::default(), &DownloadIndex::default(), None, &f.staging);
    assert_eq!(c.ids["Patch"], "Patch (2)");
    assert!(c.mods.contains_key("Patch (2)"));
    assert_eq!(c.profiles.iter().find(|p| p.vortex_id == "p2").unwrap().load_orders["named"][0].id, "Patch (2)");
}

#[test]
fn folders_are_linked_or_copied() {
    let tmp = tempfile::tempdir().unwrap();
    let from = tmp.path().join("from");
    write(&from.join("a/b.txt"), "b");
    write(&from.join("c.txt"), "cc");
    let mut seen = 0;
    let linked = transfer_folder(&from, &tmp.path().join("linked"), true, &mut |b| seen += b).unwrap();
    assert_eq!((linked.files, linked.bytes, linked.copied, seen), (2, 3, 0, 3));
    assert!(same_file::is_same_file(from.join("a/b.txt"), tmp.path().join("linked/a/b.txt")).unwrap());
    let copied = transfer_folder(&from, &tmp.path().join("copied"), false, &mut |_| {}).unwrap();
    assert_eq!(copied.files, 2);
    assert!(!same_file::is_same_file(from.join("c.txt"), tmp.path().join("copied/c.txt")).unwrap());
    assert!(transfer_folder(&from, &tmp.path().join("copied"), false, &mut |_| {}).is_err(), "never into an existing folder");
    assert_eq!(folder_size(&from), (2, 3));
}

fn mtime_ms(p: &Path) -> f64 {
    fs::metadata(p).unwrap().modified().unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs_f64() * 1000.0
}

#[test]
fn taking_over_vortexs_deployment() {
    let tmp = tempfile::tempdir().unwrap();
    let game = skyrim();
    let game_dir = tmp.path().join("game");
    let data = game_dir.join("Data");
    let vstaging = tmp.path().join("vortex-mods");
    let staging = tmp.path().join("rs-mods");
    let manifest_path = tmp.path().join("deployment.json");
    for (rel, content) in [("a.esp", "a"), ("b.txt", "b"), ("c.txt", "c"), ("sub/d.txt", "d")] {
        write(&vstaging.join("m1").join(rel), content);
        fs::create_dir_all(data.join(rel).parent().unwrap()).unwrap();
        fs::hard_link(vstaging.join("m1").join(rel), data.join(rel)).unwrap();
    }
    // The game's own b.txt, which Vortex moved aside.
    write(&data.join("b.txt.vortex_backup"), "original b");
    // c.txt was changed in the game folder after Vortex deployed it.
    let c_time = mtime_ms(&data.join("c.txt")) - 60_000.0;
    fs::remove_file(data.join("c.txt")).unwrap();
    write(&data.join("c.txt"), "the user's c");
    let files: Vec<Value> = ["a.esp", "b.txt", "sub/d.txt"]
        .iter()
        .map(|r| json!({ "relPath": r, "source": "m1", "time": mtime_ms(&data.join(r)) }))
        .chain(std::iter::once(json!({ "relPath": "c.txt", "source": "m1", "time": c_time })))
        .collect();
    let vortex_manifest = data.join("vortex.deployment.json");
    write(&vortex_manifest, &json!({ "version": 1, "instance": "x", "deploymentMethod": "hardlink_activator", "files": files }).to_string());
    let roots = games::deployment_roots(game.as_ref(), &game_dir);
    assert_eq!(deploy::vortex_deployed_not_adopted(&roots, &manifest_path), 4, "Vortex's files block deployment");

    // Import: the staged folder linked over under another id.
    transfer_folder(&vstaging.join("m1"), &staging.join("Mod One"), true, &mut |_| {}).unwrap();
    let manifests = vortex_manifests(game.as_ref(), &game_dir);
    assert_eq!(deployed_count(&manifests), 4);
    let ids = HashMap::from([("m1".to_string(), "Mod One".to_string())]);
    let report = adopt_deployment(&manifests, &game_dir, &staging, &ids, &manifest_path).unwrap();
    assert_eq!(report, Adopted { files: 4, linked: 3, changed: 1, backups: 1 });
    assert_eq!(deploy::vortex_deployed_not_adopted(&roots, &manifest_path), 0, "now they are ours");

    // A deployment keeps them, and asks about nothing but the changed file.
    let mut mods = BTreeMap::new();
    let mut m = ModEntry::new_for_test("Mod One");
    m.enabled = true;
    mods.insert(m.id.clone(), m);
    let changes = crate::external_changes::detect(&manifest_path, &game_dir, &mods).unwrap();
    assert_eq!(changes.len(), 1);
    assert!(changes[0].path.ends_with("c.txt"));
    let r = deploy::deploy_full(game.as_ref(), &game_dir, &staging, &mods, &manifest_path, DeployMethod::Hardlink, &HashMap::new(), &Default::default())
        .unwrap();
    assert_eq!((r.linked, r.removed, r.unchanged), (0, 0, 3), "{r:?}");

    // Purge takes them out and puts the game's file back.
    let p = deploy::purge(&manifest_path).unwrap();
    assert_eq!(p.removed, 3);
    assert_eq!(fs::read_to_string(data.join("b.txt")).unwrap(), "original b");
    assert!(!data.join("a.esp").exists() && !data.join("sub").exists());
    assert_eq!(fs::read_to_string(data.join("c.txt")).unwrap(), "the user's c", "changed outside: left alone");
    assert_eq!(deploy::vortex_deployed_not_adopted(&roots, &manifest_path), 0);

    // Vortex deploying again makes its files Vortex's again.
    std::thread::sleep(std::time::Duration::from_millis(20));
    let text = fs::read_to_string(&vortex_manifest).unwrap();
    write(&vortex_manifest, &format!("{text} "));
    assert_eq!(deploy::vortex_deployed_not_adopted(&roots, &manifest_path), 4);
}

#[test]
fn move_deployments_cannot_be_taken_over() {
    assert_eq!(vortex_method(Some("hardlink_activator")), Some(DeployMethod::Hardlink));
    assert_eq!(vortex_method(Some("symlink_activator_elevate")), Some(DeployMethod::Symlink));
    assert_eq!(vortex_method(None), Some(DeployMethod::Hardlink));
    assert_eq!(vortex_method(Some("move_activator")), None);
    let m = |method: &str| VortexManifest {
        method: Some(method.into()),
        files: vec![DeployedFile { rel_path: "a".into(), source: "m".into(), ..Default::default() }],
        ..Default::default()
    };
    assert_eq!(adoptable(&[m("symlink_activator"), m("symlink_activator")]), Some(DeployMethod::Symlink));
    assert_eq!(adoptable(&[m("hardlink_activator"), m("move_activator")]), None);
    assert_eq!(adoptable(&[]), Some(DeployMethod::Hardlink));
    let tmp = tempfile::tempdir().unwrap();
    assert!(adopt_deployment(&[m("move_activator")], tmp.path(), tmp.path(), &HashMap::new(), &tmp.path().join("d.json")).is_err());
}

#[test]
fn reads_a_synthetic_vortex_database() {
    let f = fixture();
    let tmp = tempfile::tempdir().unwrap();
    let userdata = tmp.path().join("Vortex");
    super::super::vortex_db::write_dir(&userdata.join("state.v2"), &f.data.state).unwrap();
    let loc = VortexLocation { userdata: userdata.clone() };
    assert!(loc.exists());
    let read = VortexData::load(&loc, &tmp.path().join("scratch")).unwrap();
    assert_eq!(read.userdata, userdata);
    assert_eq!(read.game_ids(), ["cyberpunk2077", "skyrimse"]);
    assert_eq!(read.mods("skyrimse").len(), 4);
    assert_eq!(read.profiles("skyrimse").len(), 2);
    assert_eq!(read.state["persistent"]["loadOrder"], f.data.state["persistent"]["loadOrder"]);
}

/// A read-only look at a copy of a real Vortex data folder: set
/// `VORTEX_IMPORT_SMOKE` to the copy. Reads nothing but the copy (no game,
/// staging or download folders) and prints counts only.
#[test]
#[ignore]
fn smoke_real_copy() {
    let Some(dir) = std::env::var_os("VORTEX_IMPORT_SMOKE") else { return };
    let scratch = tempfile::tempdir().unwrap();
    let db = PathBuf::from(dir).join("state.v2");
    let state = super::super::vortex_db::read_copy(&db, scratch.path(), super::super::vortex_db::WANTED).unwrap();
    let data = VortexData { userdata: scratch.path().join("none"), state };
    let ids = data.game_ids();
    println!("games: {}", ids.len());
    for id in &ids {
        let mods = data.mods(id);
        let collections = mods.iter().filter(|(_, m)| m.get("type").and_then(Value::as_str) == Some("collection")).count();
        let downloads = entries(data.get(&["persistent", "downloads", "files"]))
            .filter(|(_, d)| d.get("state").and_then(Value::as_str) == Some("finished"))
            .filter(|(_, d)| strings(d.get("game")).first() == Some(id))
            .count();
        let orders = data.profiles(id).iter().filter(|(p, _)| data.get(&["persistent", "loadOrder", p]).is_some()).count();
        let tools = entries(data.get(&["settings", "gameMode", "discovered", id, "tools"])).count();
        println!(
            "  supported: {}, mods {}, collections {}, profiles {}, downloads {}, profiles with a load order {}, tools {}",
            games::by_id(id).is_some(),
            mods.len() - collections,
            collections,
            data.profiles(id).len(),
            downloads,
            orders,
            tools
        );
    }
}
