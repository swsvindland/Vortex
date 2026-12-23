//! Reinstall (replace or variant, replaying FOMOD choices), installing a
//! newer version over an old one, and removing mods with their archives.

use std::path::Path;
use std::sync::Arc;

use serde_json::json;

use super::{INSTALL_ACTION, REPLACE_ACTION};
use crate::download_queue::tests::{GAME, engine_in, wait_for};
use crate::engine::Engine;
use crate::nexus::updates::{UpdateState, update_state};
use crate::question::Question;
use crate::state::{ModRule, NexusRef, RuleKind};

fn zip(path: &Path, files: &[(&str, &[u8])]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (name, data) in files {
        w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut w, data).unwrap();
    }
    w.finish().unwrap();
}

const MODULE_CONFIG: &str = r#"<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="http://qconsulting.ca/fo3/ModConfig5.0.xsd">
  <moduleName>Colours</moduleName>
  <installSteps order="Explicit">
    <installStep name="Colour">
      <optionalFileGroups order="Explicit">
        <group name="Pick one" type="SelectExactlyOne">
          <plugins order="Explicit">
            <plugin name="Red">
              <description>Red</description>
              <files><folder source="red" destination="" priority="0"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor>
            </plugin>
            <plugin name="Blue">
              <description>Blue</description>
              <files><folder source="blue" destination="" priority="0"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor>
            </plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
  </installSteps>
</config>"#;

/// Import an archive as a finished download; returns its id.
fn download(e: &Arc<Engine>, path: &Path) -> String {
    e.block_on(e.import_downloads(vec![path.to_path_buf()], false)).unwrap().remove(0)
}

/// Run `f` on its own thread (it waits on questions and dialogs the test answers).
fn in_background<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> std::thread::JoinHandle<T> {
    std::thread::spawn(f)
}

fn question(e: &Engine) -> Question {
    wait_for("a question", || e.snapshot().question.is_some());
    e.snapshot().question.clone().unwrap()
}

fn staged(e: &Engine, id: &str) -> Vec<String> {
    let dir = e.paths.staging(GAME).join(id);
    let mut out: Vec<String> = walk(&dir).into_iter().map(|p| p.strip_prefix(&dir).unwrap().to_string_lossy().replace('\\', "/")).collect();
    out.sort();
    out
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().is_dir() {
            out.extend(walk(&e.path()));
        } else {
            out.push(e.path());
        }
    }
    out
}

#[test]
fn reinstall_replays_choices_and_keeps_the_mod() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    // Someone answers the FOMOD dialog (the app's engine; the CLI takes defaults).
    e.set_interactive(true);
    let archive = tmp.path().join("in/Colours.zip");
    zip(
        &archive,
        &[
            ("fomod/ModuleConfig.xml", MODULE_CONFIG.as_bytes()),
            ("red/archive/pc/mod/red.archive", b"red"),
            ("blue/archive/pc/mod/blue.archive", b"blue"),
        ],
    );
    let dl = download(&e, &archive);

    // First install: pick Blue.
    let task = in_background({
        let (e, dl) = (e.clone(), dl.clone());
        move || e.block_on(e.install_download(&dl))
    });
    wait_for("the installer", || e.snapshot().installer_dialog.is_some());
    e.dialog_select(0, 1);
    e.dialog_next();
    let id = task.join().unwrap().unwrap().unwrap();
    assert_eq!(staged(&e, &id), ["archive/pc/mod/blue.archive"]);
    assert!(e.snapshot().game_state.mods[&id].attributes.contains_key("installerChoices"));
    assert!(e.game_dir().unwrap().join("archive/pc/mod/blue.archive").exists(), "deployed");

    // A second profile without it, a rule and an override on it.
    let other = e.create_profile("Other", None).unwrap();
    e.mutate_persisted(|s| {
        let m = s.game_state.mods.get_mut(&id).unwrap();
        m.rules.push(ModRule { kind: RuleKind::After, target: "something".into() });
        m.file_overrides.push("archive/pc/mod/blue.archive".into());
    });
    assert!(e.can_reinstall(&id));

    // Reinstall, replacing: the dialog comes back with Blue preselected.
    let task = in_background({
        let (e, id) = (e.clone(), id.clone());
        move || e.block_on(e.reinstall_mod(&id))
    });
    let q = question(&e);
    assert_eq!(q.title, "Install options");
    assert!(q.text.starts_with("\"Colours\" is already installed on your system."), "{}", q.text);
    assert_eq!(q.choices.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["Replace the existing mod", "Install as variant of the existing mod"]);
    assert_eq!(q.selected.as_deref(), Some("replace"));
    assert_eq!(q.checkboxes[0].text, "Pre-populate installer options from existing mod");
    assert!(q.checkboxes[0].value);
    e.answer_question(q.id, "Continue");
    wait_for("the installer", || e.snapshot().installer_dialog.is_some());
    let view = e.snapshot().installer_dialog.clone().unwrap().view;
    let blue = &view.groups[0].options[1];
    assert!(blue.selected && blue.preset, "{view:?}");
    assert!(!view.groups[0].options[0].selected);
    e.dialog_next();
    assert_eq!(task.join().unwrap().unwrap().as_deref(), Some(id.as_str()), "same mod");
    {
        let s = e.snapshot();
        assert_eq!(s.game_state.mods.len(), 1);
        let m = &s.game_state.mods[&id];
        assert_eq!(m.rules.len(), 1, "rules kept");
        assert_eq!(m.file_overrides.len(), 1);
        assert!(m.enabled, "still enabled in the active profile");
        assert!(!s.game_state.enabled_in(&other).contains(&id), "still disabled in the other one");
    }
    assert_eq!(staged(&e, &id), ["archive/pc/mod/blue.archive"]);

    // Reinstall as a variant, with Red this time.
    let task = in_background({
        let (e, id) = (e.clone(), id.clone());
        move || e.block_on(e.reinstall_mod(&id))
    });
    let q = question(&e);
    e.question_select(q.id, "variant");
    e.answer_question(q.id, "Continue");
    let q = question(&e);
    assert_eq!(q.title, "Install options - Name mod variant");
    assert_eq!(q.input.as_ref().map(|(l, v)| (l.as_str(), v.as_str())), Some(("Variant", "2")));
    e.answer_question(q.id, "Continue");
    wait_for("the installer", || e.snapshot().installer_dialog.is_some());
    e.dialog_select(0, 0);
    e.dialog_next();
    let variant = task.join().unwrap().unwrap().unwrap();
    assert_ne!(variant, id);
    assert!(variant.ends_with("+2"), "{variant}");
    let s = e.snapshot();
    assert_eq!(s.game_state.mods.len(), 2);
    assert_eq!(s.game_state.mods[&variant].attributes["variant"], json!("2"));
    drop(s);
    assert_eq!(staged(&e, &variant), ["archive/pc/mod/red.archive"]);
}

#[test]
fn cancelling_the_question_installs_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let archive = tmp.path().join("in/Plain.zip");
    zip(&archive, &[("archive/pc/mod/plain.archive", b"1")]);
    let dl = download(&e, &archive);
    let id = e.block_on(e.install_download(&dl)).unwrap().unwrap();
    let installed_at = e.snapshot().game_state.mods[&id].installed_at;

    let task = in_background({
        let (e, dl) = (e.clone(), dl.clone());
        move || e.block_on(e.install_download(&dl))
    });
    let q = question(&e);
    assert!(q.checkboxes.is_empty(), "no recorded choices to offer");
    e.dismiss_question(q.id);
    let err = task.join().unwrap().unwrap_err();
    assert!(crate::install::Cancelled::caused(&err));
    assert_eq!(e.snapshot().game_state.mods[&id].installed_at, installed_at, "untouched");
}

/// A newer file of an installed Nexus mod, with two profiles: replace it in
/// both, or install it next to it for the active profile only.
#[test]
fn updates_replace_the_old_version_or_go_alongside() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let nexus = |file_id| NexusRef { domain: GAME.into(), mod_id: 10, file_id };
    let set_download = |id: &str, file_id: u64, version: &str| {
        e.mutate_persisted(|s| {
            let d = s.downloads.files.get_mut(id).unwrap();
            d.nexus = Some(nexus(file_id));
            d.name = Some("Lanterns".into());
            d.version = Some(version.into());
        })
    };
    let v1 = tmp.path().join("in/Lanterns-10-1-0.zip");
    zip(&v1, &[("archive/pc/mod/lanterns_v1.archive", b"1")]);
    let dl1 = download(&e, &v1);
    set_download(&dl1, 100, "1.0");
    let id = e.block_on(e.install_download(&dl1)).unwrap().unwrap();
    let active = e.snapshot().game_state.active_profile.clone();
    let other = e.create_profile("Other", Some(active.as_str())).unwrap();
    e.mutate_persisted(|s| {
        let m = s.game_state.mods.get_mut(&id).unwrap();
        m.rules.push(ModRule { kind: RuleKind::Before, target: "x".into() });
        // What an update check found.
        m.attributes.insert("newestFileId".into(), json!(200));
        m.attributes.insert("newestVersion".into(), json!("2.0"));
    });
    assert_eq!(update_state(&e.snapshot().game_state.mods[&id]), UpdateState::Update);

    let v2 = tmp.path().join("in/Lanterns-10-2-0.zip");
    zip(&v2, &[("archive/pc/mod/lanterns_v2.archive", b"2")]);
    let dl2 = download(&e, &v2);
    set_download(&dl2, 200, "2.0");
    let task = in_background({
        let (e, dl2, id) = (e.clone(), dl2.clone(), id.clone());
        move || e.block_on(e.install_mod_update(&dl2, &id))
    });
    let q = question(&e);
    assert_eq!(q.title, "Lanterns");
    assert_eq!(q.buttons, ["Cancel", REPLACE_ACTION, INSTALL_ACTION]);
    assert_eq!(q.checkboxes[0].text, "Remember my choice");
    e.answer_question(q.id, REPLACE_ACTION);
    assert_eq!(task.join().unwrap().unwrap().as_deref(), Some(id.as_str()));
    {
        let s = e.snapshot();
        assert_eq!(s.game_state.mods.len(), 1);
        let m = &s.game_state.mods[&id];
        assert_eq!(m.version.as_deref(), Some("2.0"));
        assert_eq!(m.nexus.as_ref().unwrap().file_id, 200);
        assert_eq!(m.rules.len(), 1);
        assert!(m.enabled);
        assert!(s.game_state.enabled_in(&other).contains(&id), "updated in every profile");
        assert_eq!(update_state(m), UpdateState::Current);
    }
    assert_eq!(staged(&e, &id), ["archive/pc/mod/lanterns_v2.archive"]);
    let game_dir = e.game_dir().unwrap();
    assert!(game_dir.join("archive/pc/mod/lanterns_v2.archive").exists());
    assert!(!game_dir.join("archive/pc/mod/lanterns_v1.archive").exists(), "the old file is gone from the game");

    // Version 3, for the active profile only.
    e.mutate_persisted(|s| {
        s.game_state.mods.get_mut(&id).unwrap().attributes.insert("newestFileId".into(), json!(300));
    });
    let v3 = tmp.path().join("in/Lanterns-10-3-0.zip");
    zip(&v3, &[("archive/pc/mod/lanterns_v3.archive", b"3")]);
    let dl3 = download(&e, &v3);
    set_download(&dl3, 300, "3.0");
    // Found on its own (upstream `findPreviousVersionMod`).
    let task = in_background({
        let (e, dl3) = (e.clone(), dl3.clone());
        move || e.block_on(e.install_download(&dl3))
    });
    let q = question(&e);
    e.answer_question(q.id, INSTALL_ACTION);
    let new = task.join().unwrap().unwrap().unwrap();
    assert_ne!(new, id);
    let s = e.snapshot();
    assert_eq!(s.game_state.mods.len(), 2);
    assert!(s.game_state.mods[&new].enabled && !s.game_state.mods[&id].enabled, "swapped in the active profile");
    assert!(s.game_state.enabled_in(&other).contains(&id) && !s.game_state.enabled_in(&other).contains(&new));
    assert_eq!(s.game_state.mods[&new].rules.len(), 1, "rules copied");
}

#[test]
fn removing_a_mod_with_its_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let archive = tmp.path().join("in/Gone.zip");
    zip(&archive, &[("archive/pc/mod/gone.archive", b"1")]);
    let dl = download(&e, &archive);
    let id = e.block_on(e.install_download(&dl)).unwrap().unwrap();
    let path = e.snapshot().downloads.files[&dl].path.clone();
    assert!(e.snapshot().downloads.files[&dl].installed_as(&e.snapshot().game_state.mods[&id]));

    e.confirm_remove_mods(vec![id.clone()]);
    let q = question(&e);
    assert_eq!(q.title, "Confirm removal");
    assert_eq!(q.message, ["Gone"]);
    assert_eq!(q.checkboxes.iter().map(|c| (c.text.as_str(), c.value)).collect::<Vec<_>>(), [("Remove Mod", true), ("Delete Archive", false)]);
    e.question_toggle(q.id, "archive");
    e.answer_question(q.id, "Remove");
    wait_for("removed", || e.snapshot().game_state.mods.is_empty() && e.snapshot().downloads.files.is_empty());
    assert!(!path.exists(), "archive deleted");
    assert!(!e.paths.staging(GAME).join(&id).exists());
    assert!(!e.game_dir().unwrap().join("archive/pc/mod/gone.archive").exists());
}

#[test]
fn damaged_archives_are_marked_for_redownload() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let archive = tmp.path().join("in/Broken.zip");
    std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
    std::fs::write(&archive, b"PK\x03\x04 truncated").unwrap();
    let dl = download(&e, &archive);
    let err = e.block_on(e.install_download(&dl)).unwrap_err();
    assert!(crate::install::Cancelled::caused(&err), "reported by its notification: {err:#}");
    assert!(e.snapshot().downloads.broken.contains_key(&dl));
    let note = e.snapshot().notifications.last().cloned().unwrap();
    assert!(note.text.starts_with("Installation failed, archive is damaged"), "{}", note.text);
    // Imported by hand: Vortex doesn't know where to get it again.
    assert_eq!(note.actions.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["Delete"]);
    e.run_note_action(note.id, 0);
    assert!(e.snapshot().downloads.files.is_empty());
}

#[test]
fn previous_versions() {
    use super::previous_version;
    let mut old = crate::state::ModEntry::new_for_test("old");
    old.name = "Main File".into();
    old.nexus = Some(NexusRef { domain: GAME.into(), mod_id: 5, file_id: 50 });
    let mut d = crate::state::DownloadEntry {
        id: "d".into(),
        file_name: "x.zip".into(),
        path: "x.zip".into(),
        size: 1,
        md5: None,
        nexus: Some(NexusRef { domain: GAME.into(), mod_id: 5, file_id: 60 }),
        origin: crate::state::DownloadOrigin::Own,
        finished_at: chrono::Utc::now(),
        name: Some("Main File".into()),
        version: None,
    };
    assert_eq!(previous_version([&old], &d).map(|m| m.id.as_str()), Some("old"), "same name");
    d.name = Some("Optional File".into());
    assert!(previous_version([&old], &d).is_none());
    old.attributes.insert("newestFileId".into(), json!(60));
    assert_eq!(previous_version([&old], &d).map(|m| m.id.as_str()), Some("old"), "named by the update check");
    d.nexus.as_mut().unwrap().mod_id = 6;
    assert!(previous_version([&old], &d).is_none(), "another mod");
}

/// Single mods in the Mac version of the game: what works is deployed where
/// that version reads it, and what doesn't is refused with the reason.
#[test]
fn single_mods_in_the_mac_version_of_cyberpunk() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    let game = e.game_dir().unwrap();
    std::fs::remove_dir_all(game.join("bin")).unwrap();
    let program = game.join("Cyberpunk2077.app/Contents/MacOS/Cyberpunk2077");
    std::fs::create_dir_all(program.parent().unwrap()).unwrap();
    std::fs::write(program, "").unwrap();
    let install = |name: &str, files: &[(&str, &[u8])]| {
        let archive = tmp.path().join(format!("in/{name}.zip"));
        zip(&archive, files);
        e.block_on(e.install_download(&download(&e, &archive)))
    };
    let told = |text: &str| e.snapshot().notifications.iter().any(|n| n.text.contains(text));

    let id = install("Textures", &[("archive/pc/mod/t.archive", b"t")]).unwrap().unwrap();
    assert_eq!(staged(&e, &id), ["archive/pc/mod/t.archive"], "as the author packed it");
    assert!(game.join("archive/Mac/mod/t.archive").is_file() && !game.join("archive/pc").exists());
    assert_eq!(e.snapshot().game_state.mods[&id].partly_usable(), None);

    let id = install("Clothes", &[("archive/pc/mod/c.archive", b"c"), ("archive/pc/mod/c.archive.xl", b"xl")]).unwrap().unwrap();
    assert!(game.join("archive/Mac/mod/c.archive").is_file());
    assert!(e.snapshot().game_state.mods[&id].partly_usable().unwrap().contains("ArchiveXL"));
    assert!(told("Clothes\nOnly part of this mod works on the Mac"));

    let error = install("Overlay", &[("bin/x64/plugins/cyber_engine_tweaks/mods/O/init.lua", b"o")]).unwrap_err();
    assert!(crate::install::Cancelled::caused(&error), "told already: {error:#}");
    assert!(told("Overlay was not installed\nDoesn't work on the Mac: it needs Cyber Engine Tweaks"));
    assert_eq!(e.snapshot().game_state.mods.len(), 2);
    assert!(!game.join("bin").exists());
}
