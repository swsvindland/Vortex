//! The import dialogs against an engine on fake folders.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::state::{AppPaths, Settings};

const GAME: &str = "cyberpunk2077";

fn write(path: &Path, content: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn wait_for(what: &str, cond: impl Fn() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < Duration::from_secs(30), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// An engine on a fake data folder managing a fake Cyberpunk folder.
fn engine(tmp: &Path) -> (Arc<Engine>, std::path::PathBuf) {
    let root = tmp.join("data");
    let game_dir = tmp.join("game");
    write(&game_dir.join("bin/x64/Cyberpunk2077.exe"), b"exe");
    let paths = AppPaths { root: root.clone() };
    let mut settings = Settings { active_game: Some(GAME.into()), reuse_vortex_downloads: false, ..Default::default() };
    settings.game_paths.insert(GAME.into(), game_dir.clone());
    fs::create_dir_all(&root).unwrap();
    settings.save(&paths).unwrap();
    let engine = Engine::with_paths(paths).unwrap();
    engine.select_game(GAME);
    assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch a real game");
    (engine, game_dir)
}

fn view(e: &Engine) -> ImportView {
    e.snapshot().import.clone().expect("the dialog is open")
}

/// Whatever runs on this machine, the test goes on.
fn clear_blockers(e: &Engine) {
    e.mutate(|s| s.import.as_mut().unwrap().blockers.clear());
}

fn answer(e: &Engine, button: &str) {
    wait_for("a question", || e.snapshot().question.is_some());
    let id = e.snapshot().question.as_ref().unwrap().id;
    e.answer_question(id, button);
}

/// A Vortex that manages `game_dir` with one mod, two profiles and a download,
/// and has deployed the mod by hard link. Returns Vortex's data folder, the
/// staged file and Vortex's manifest with its text.
fn vortex_fixture(tmp: &Path, game_dir: &Path) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf, String) {
    let userdata = tmp.join("Vortex");
    let vstaging = userdata.join(GAME).join("mods");
    let staged = vstaging.join("ModA-1-1-1700000000").join("archive/pc/mod/a.archive");
    write(&staged, b"AAAA");
    write(&userdata.join("downloads").join(GAME).join("ModA-1-1-1700000000.zip"), b"zip");
    // Vortex deployed it by hard link.
    let deployed = game_dir.join("archive/pc/mod/a.archive");
    fs::create_dir_all(deployed.parent().unwrap()).unwrap();
    fs::hard_link(&staged, &deployed).unwrap();
    let time = fs::metadata(&deployed).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis();
    let vortex_manifest = game_dir.join("vortex.deployment.json");
    let manifest_text = json!({
        "version": 1, "instance": "x", "deploymentMethod": "hardlink_activator", "gameId": GAME,
        "files": [ { "relPath": "archive/pc/mod/a.archive", "source": "ModA-1-1-1700000000", "time": time as f64 } ]
    })
    .to_string();
    write(&vortex_manifest, manifest_text.as_bytes());
    let state = json!({
        "persistent": {
            "mods": { GAME: { "ModA-1-1-1700000000": {
                "id": "ModA-1-1-1700000000", "state": "installed", "type": "", "installationPath": "ModA-1-1-1700000000",
                "attributes": { "name": "Mod A", "version": "1", "source": "nexus", "modId": 1, "fileId": 1, "fileMD5": "abc" }
            } } },
            "profiles": {
                "p1": { "id": "p1", "gameId": GAME, "name": "Main", "modState": { "ModA-1-1-1700000000": { "enabled": true } } },
                "p2": { "id": "p2", "gameId": GAME, "name": "Vanilla", "modState": {} }
            },
            "downloads": { "files": { "d1": { "state": "finished", "game": [GAME], "localPath": "ModA-1-1-1700000000.zip", "size": 3 } } }
        },
        "settings": {
            "gameMode": { "discovered": { GAME: { "path": game_dir.to_string_lossy() } } },
            "mods": { "activator": { GAME: "hardlink_activator" } },
            "profiles": { "lastActiveProfile": { GAME: "p1" } }
        }
    });
    crate::import::vortex_db::write_dir(&userdata.join("state.v2"), &state).unwrap();
    (userdata, staged, vortex_manifest, manifest_text)
}

#[test]
fn imports_a_game_from_vortex_and_takes_over_its_deployment() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, game_dir) = engine(tmp.path());
    let (userdata, staged, vortex_manifest, manifest_text) = vortex_fixture(tmp.path(), &game_dir);
    let db_before: Vec<(String, Vec<u8>)> = fs::read_dir(userdata.join("state.v2"))
        .unwrap()
        .flatten()
        .map(|e| (e.file_name().to_string_lossy().to_string(), fs::read(e.path()).unwrap()))
        .collect();
    engine.import.lock().location = Some(VortexLocation { userdata: userdata.clone() });

    // Nothing deploys while Vortex's files are there.
    let roots = games::deployment_roots(engine.game().unwrap().as_ref(), &game_dir);
    assert_eq!(crate::deploy::vortex_deployed_not_adopted(&roots, &engine.paths.deployment_manifest(GAME)), 1);

    engine.open_import(ImportTool::Vortex);
    assert_eq!(view(&engine).step, ImportStep::Start);
    engine.import_next();
    wait_for("the games", || view(&engine).busy.is_none() && !view(&engine).rows.is_empty());
    clear_blockers(&engine);
    let v = view(&engine);
    assert_eq!(v.error, None);
    assert_eq!(v.rows.len(), 1);
    assert_eq!(v.rows[0].cells[1..], ["1", "0", "2", "1", "1"].map(String::from));
    assert!(v.rows[0].selected && v.can_next());

    engine.import_next();
    answer(&engine, "Take over");
    wait_for("the review", || view(&engine).step == ImportStep::Review);
    let v = view(&engine);
    assert!(v.failed.is_empty(), "{:?}", v.failed);
    assert!(v.summary[0].contains("1 mods") && v.summary[0].contains("1 deployed files taken over"), "{:?}", v.summary);
    assert!(v.log.as_ref().is_some_and(|l| l.is_file()));
    engine.import_next();
    assert!(engine.snapshot().import.is_none(), "Finish closes the dialog");

    wait_for("the game reloaded", || engine.snapshot().game_state.mods.contains_key("ModA-1-1-1700000000"));
    {
        let s = engine.snapshot();
        let m = &s.game_state.mods["ModA-1-1-1700000000"];
        assert!(m.enabled, "enabled in Vortex's active profile");
        assert_eq!(m.nexus.as_ref().map(|n| (n.mod_id, n.file_id)), Some((1, 1)));
        assert_eq!(s.game_state.active_profile, "p1");
        assert_eq!(s.game_state.profiles.len(), 2);
        assert!(s.downloads.files.contains_key("vortex:d1"));
        assert_eq!(s.settings.deploy_methods.get(GAME).map(String::as_str), Some("hardlink_activator"));
    }
    let ours = engine.paths.staging(GAME).join("ModA-1-1-1700000000").join("archive/pc/mod/a.archive");
    assert!(same_file::is_same_file(&ours, &staged).unwrap(), "linked, not copied");
    assert_eq!(crate::deploy::vortex_deployed_not_adopted(&roots, &engine.paths.deployment_manifest(GAME)), 0);

    // Vortex's own things are as they were.
    assert!(staged.is_file());
    assert_eq!(fs::read_to_string(&vortex_manifest).unwrap(), manifest_text);
    for (name, bytes) in db_before {
        assert_eq!(fs::read(userdata.join("state.v2").join(&name)).unwrap(), bytes, "{name} changed");
    }
    assert!(fs::read_dir(engine.paths.root.join("tmp")).map_or(true, |mut d| d.next().is_none()), "the copy is gone");
}

#[test]
fn skipping_a_game_with_vortexs_files_deployed_imports_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, game_dir) = engine(tmp.path());
    let userdata = tmp.path().join("Vortex");
    write(&userdata.join(GAME).join("mods").join("M").join("a.txt"), b"a");
    write(&game_dir.join("a.txt"), b"a");
    write(
        &game_dir.join("vortex.deployment.json"),
        json!({ "deploymentMethod": "move_activator", "files": [ { "relPath": "a.txt", "source": "M" } ] }).to_string().as_bytes(),
    );
    let state = json!({ "persistent": { "mods": { GAME: { "M": { "id": "M", "state": "installed", "installationPath": "M", "attributes": {} } } } },
                        "settings": { "gameMode": { "discovered": { GAME: { "path": game_dir.to_string_lossy() } } } } });
    crate::import::vortex_db::write_dir(&userdata.join("state.v2"), &state).unwrap();
    engine.import.lock().location = Some(VortexLocation { userdata });
    engine.open_import(ImportTool::Vortex);
    engine.import_next();
    wait_for("the games", || view(&engine).busy.is_none() && !view(&engine).rows.is_empty());
    clear_blockers(&engine);
    assert!(view(&engine).rows[0].note.as_deref().is_some_and(|n| n.contains("purge")));
    engine.import_next();
    wait_for("a question", || engine.snapshot().question.is_some());
    assert!(
        !engine.snapshot().question.as_ref().unwrap().buttons.iter().any(|b| b == "Take over"),
        "moved files can't be taken over"
    );
    answer(&engine, "Skip this game");
    wait_for("the review", || view(&engine).step == ImportStep::Review);
    assert!(view(&engine).summary[0].ends_with("skipped"));
    assert!(engine.snapshot().game_state.mods.is_empty());
    assert!(!engine.paths.staging(GAME).join("M").exists());
}

#[test]
fn mod_organizer_and_nmm_need_a_supported_game() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, _) = engine(tmp.path());
    engine.open_import(ImportTool::ModOrganizer);
    assert!(view(&engine).error.as_deref().is_some_and(|e| e.contains("can't import mods for Cyberpunk 2077")));
    engine.import_next();
    assert_eq!(view(&engine).step, ImportStep::Start, "no further");
    engine.import_cancel();
    assert!(engine.snapshot().import.is_none());
}

/// MO and NMM import into the game the dialog was opened for; these tests
/// point it at Skyrim SE while the engine manages the fake Cyberpunk, so
/// nothing reads the real Skyrim's plugin list.
fn open_for_skyrim(engine: &Arc<Engine>, tool: ImportTool) {
    engine.open_import(tool);
    engine.import.lock().game = Some("skyrimse".into());
    engine.mutate(|s| {
        let v = s.import.as_mut().unwrap();
        v.error = None;
        v.step = ImportStep::Setup;
    });
}

#[test]
fn imports_mods_from_a_portable_mod_organizer() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, _) = engine(tmp.path());
    let mo = tmp.path().join("MO2");
    write(&mo.join("ModOrganizer.ini"), b"[General]\ngameName=Skyrim Special Edition\n");
    let meta = b"[General]\nmodid=12604\nversion=d5.2.0.0\ninstallationFile=SkyUI-12604-5-2-1573062284.7z\ncategory=\"42,\"\n\n[installedFiles]\n1\\fileid=35407\n";
    write(&mo.join("mods/SkyUI/meta.ini"), meta);
    write(&mo.join("mods/SkyUI/interface/skyui.swf"), b"swf");
    write(&mo.join("mods/Tweaks/meta.ini"), b"[General]\nversion=f1.0\n");
    write(&mo.join("mods/Tweaks/tweaks.esp"), b"esp");
    write(&mo.join("downloads/SkyUI-12604-5-2-1573062284.7z"), b"archive");
    write(&mo.join("categories.dat"), b"42|User Interface|42|0\n");

    open_for_skyrim(&engine, ImportTool::ModOrganizer);
    engine.import_browse(tmp.path().join("nowhere"));
    assert!(view(&engine).error.as_deref().is_some_and(|e| e.starts_with("No valid MO installation")));
    engine.import_browse(mo.clone());
    wait_for("the mods", || view(&engine).busy.is_none() && view(&engine).rows.len() == 2);
    engine.mutate(|s| s.import.as_mut().unwrap().options = vec![ImportOption { id: "archives".into(), ..Default::default() }]);
    engine.import_set_option("archives", true);
    engine.import_next();
    wait_for("the review", || view(&engine).step == ImportStep::Review);
    let v = view(&engine);
    assert!(v.failed.is_empty(), "{:?}", v.failed);
    assert_eq!(v.summary[0], "Import successful");

    let state = GameState::load(&engine.paths, "skyrimse");
    let sky = &state.mods["SkyUI-12604-5-2-1573062284"];
    assert!(!sky.enabled, "imported disabled, as upstream");
    assert_eq!(sky.name, "SkyUI");
    assert_eq!(sky.version.as_deref(), Some("5.2"));
    assert_eq!(sky.category.as_deref(), Some("User Interface"));
    assert_eq!(sky.nexus.as_ref().map(|n| (n.domain.as_str(), n.mod_id, n.file_id)), Some(("skyrimspecialedition", 12604, 35407)));
    assert!(sky.archive_md5.is_some());
    assert_eq!(state.mods["Tweaks"].version.as_deref(), Some("1.0"));
    let staged = engine.paths.staging("skyrimse").join("SkyUI-12604-5-2-1573062284");
    assert!(staged.join("interface/skyui.swf").is_file());
    assert!(!staged.join("meta.ini").exists(), "MO's metadata stays behind");
    assert!(mo.join("mods/SkyUI/meta.ini").is_file(), "MO is not changed");
    let downloads = DownloadIndex::load(&engine.paths, "skyrimse");
    assert_eq!(downloads.files.len(), 1);
    assert!(engine.snapshot().game_state.mods.is_empty(), "the managed game is left alone");
}

#[test]
fn imports_archives_from_nmm() {
    let tmp = tempfile::tempdir().unwrap();
    let (engine, _) = engine(tmp.path());
    let mods = tmp.path().join("NMM/Mods");
    let virt = tmp.path().join("NMM/Virtual");
    write(&mods.join("SkyUI-12604-5-2-1573062284.7z"), b"archive");
    write(&mods.join("Other-99-1-0.zip"), b"zip");
    write(&mods.join("cache/SkyUI-12604-5-2-1573062284/cacheInfo.txt"), b"x@@-@@y");
    write(
        &mods.join("cache/SkyUI-12604-5-2-1573062284/fomod/info.xml"),
        b"<fomod><Name>SkyUI</Name><Version>5.2</Version><Id>12604</Id><DownloadId>35407</DownloadId></fomod>",
    );
    write(&nmm::virtual_config_path(&virt), br#"<virtualModActivator fileVersion="0.3.0.0"><modList /></virtualModActivator>"#);
    let instance = nmm::Instance { virtual_folder: virt, link_folder: None, mods: mods.clone() };

    open_for_skyrim(&engine, ImportTool::Nmm);
    engine.mutate(|s| {
        s.import.as_mut().unwrap().options =
            vec![ImportOption { id: "install".into(), label: "Install".into(), on_review: true, ..Default::default() }]
    });
    let generation = engine.import_generation();
    engine.load_nmm_archives(generation, instance);
    wait_for("the archives", || view(&engine).busy.is_none() && view(&engine).rows.len() == 2);
    clear_blockers(&engine);
    let v = view(&engine);
    assert_eq!(v.rows[1].cells[1..4], ["SkyUI", "5.2", "12604"].map(String::from));
    assert!(v.space.as_ref().is_none_or(|s| s.needed == 10));
    engine.import_toggle_row("Other-99-1-0.zip");
    engine.import_next();
    wait_for("the review", || view(&engine).step == ImportStep::Review);
    assert!(view(&engine).failed.is_empty(), "{:?}", view(&engine).failed);
    let downloads = DownloadIndex::load(&engine.paths, "skyrimse");
    assert_eq!(downloads.files.len(), 1);
    let d = downloads.files.values().next().unwrap();
    assert_eq!(d.nexus.as_ref().map(|n| (n.mod_id, n.file_id)), Some((12604, 35407)));
    assert_eq!((d.name.as_deref(), d.origin), (Some("SkyUI"), DownloadOrigin::Own));
    assert!(mods.join("SkyUI-12604-5-2-1573062284.7z").is_file(), "NMM's copy stays");
    engine.import_next();
    assert!(engine.snapshot().import.is_none());
}

/// For checking the dialog by hand: writes a fake Vortex and a fake
/// Cyberpunk 2077 folder into `VORTEX_IMPORT_LIVE`. Start the app with
/// `VORTEX_RS_VORTEX_DATA=<that>/Vortex` and a `VORTEX_RS_DATA` whose
/// settings manage `<that>/game`.
#[test]
#[ignore]
fn live_fixture() {
    let Some(root) = std::env::var_os("VORTEX_IMPORT_LIVE").map(std::path::PathBuf::from) else { return };
    let game_dir = root.join("game");
    write(&game_dir.join("bin/x64/Cyberpunk2077.exe"), b"exe");
    vortex_fixture(&root, &game_dir);
}
