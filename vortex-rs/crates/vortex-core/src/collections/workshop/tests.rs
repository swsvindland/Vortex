//! Making a collection, exporting it and installing the export with the
//! port's own installer, in temporary folders.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use super::export::{Inputs, PluginData, build};
use super::*;
use crate::collections::types::{GroupRule, LootRef, PluginRule, PluginRules};
use crate::download_queue::tests::{GAME, engine_in};
use crate::engine::{Engine, MemberStatus};
use crate::install::{FomodChoices, FomodGroupChoice, FomodPluginChoice, FomodStepChoice};
use crate::load_order::LoadOrderEntry;
use crate::profiles::ProfileTarget;
use crate::state::{DownloadEntry, DownloadOrigin, ModEntry, ModRule, NexusRef, RuleKind};

pub(super) fn write(path: &Path, data: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

fn zip_of(path: &Path, files: &[(&str, &[u8])]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, data) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

/// Put an archive into the engine's download folder and its list.
fn add_download(e: &Engine, file: &str, files: &[(&str, &[u8])], nexus: Option<(u64, u64)>, name: &str, version: &str) -> String {
    let path = e.paths.downloads(GAME).join(file);
    zip_of(&path, files);
    list_download(e, &path, nexus, name, version)
}

fn list_download(e: &Engine, path: &Path, nexus: Option<(u64, u64)>, name: &str, version: &str) -> String {
    let id = format!("dl-{name}");
    let entry = DownloadEntry {
        id: id.clone(),
        file_name: path.file_name().unwrap().to_string_lossy().into_owned(),
        path: path.to_path_buf(),
        size: fs::metadata(path).unwrap().len(),
        md5: Some(crate::archive::md5_file(path).unwrap()),
        nexus: nexus.map(|(mod_id, file_id)| NexusRef { domain: GAME.into(), mod_id, file_id }),
        origin: DownloadOrigin::Own,
        finished_at: chrono::Utc::now(),
        name: Some(name.into()),
        version: Some(version.into()),
    };
    e.mutate_persisted(|s| s.downloads.files.insert(id.clone(), entry));
    id
}

const FOMOD: &str = r#"<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<moduleName>Picker</moduleName>
<installSteps order="Explicit"><installStep name="Main"><optionalFileGroups order="Explicit">
<group name="Pick" type="SelectExactlyOne"><plugins order="Explicit">
<plugin name="Red"><description/><files><file source="red.archive" destination="archive/pc/mod/red.archive"/></files><typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
<plugin name="Blue"><description/><files><file source="blue.archive" destination="archive/pc/mod/blue.archive"/></files><typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
</plugins></group></optionalFileGroups></installStep></installSteps></config>"#;

fn blue() -> FomodChoices {
    FomodChoices {
        kind: "fomod".into(),
        options: vec![FomodStepChoice {
            name: "Main".into(),
            groups: vec![FomodGroupChoice { name: "Pick".into(), choices: vec![FomodPluginChoice { name: "Blue".into(), idx: 1 }] }],
        }],
    }
}

fn install(e: &Arc<Engine>, download: &str) -> String {
    e.block_on(e.install_download(download)).unwrap().unwrap()
}

/// Every file under a folder with its content.
fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| {
            let rel = e.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            (rel, fs::read(e.path()).unwrap())
        })
        .collect()
}

const OLD_INI: &[u8] = b"[Rendering]\nDistance=100\nShadows=true\nGrass=true\nReflections=true\nCrowds=true\nAmbient=0.25\nSunlight=0.75\nMoonlight=0.15\nFog=0.55\n[Player]\nHealth=100\nStamina=100\nSpeed=1.0\nJump=1.0\n[World]\nTraffic=1.0\nPolice=1.0\nWeather=true\nSeasons=false\nTimescale=8\nLoot=1.0\nPrices=1.0\nVendors=true\nRespawn=48\n[Camera]\nFov=80\nBob=false\nShake=0.5\nZoom=1.0\n[Audio]\nMusic=1.0\nVoices=1.0\nEffects=1.0\nRadio=1.0\n";

/// The curator's setup: a plain mod, one with installer options, one edited
/// by hand, one replicated, a generated one and an optional one.
struct Curator {
    tmp: tempfile::TempDir,
    engine: Arc<Engine>,
    ids: BTreeMap<&'static str, String>,
    new_ini: Vec<u8>,
}

impl Curator {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let e = engine_in(tmp.path(), "curator");
        let mut ids = BTreeMap::new();
        let plain = add_download(&e, "Plain-10-1-0.zip", &[("archive/pc/mod/plain.archive", b"plain")], Some((10, 100)), "Plain", "1.0");
        ids.insert("plain", install(&e, &plain));

        // Installed with "Blue" (as the installer dialog records it).
        let picker = add_download(
            &e,
            "Picker-20-2-0.zip",
            &[("fomod/ModuleConfig.xml", FOMOD.as_bytes()), ("red.archive", b"red"), ("blue.archive", b"blue")],
            Some((20, 200)),
            "Picker",
            "2.0",
        );
        let id = install(&e, &picker);
        let staged = e.paths.staging(GAME).join(&id);
        let _ = fs::remove_file(staged.join("archive/pc/mod/red.archive"));
        write(&staged.join("archive/pc/mod/blue.archive"), b"blue");
        e.mutate_persisted(|s| {
            let m = s.game_state.mods.get_mut(&id).unwrap();
            m.attributes.insert("installerChoices".into(), serde_json::to_value(blue()).unwrap());
        });
        ids.insert("picker", id);

        // One of its files was edited after installing.
        let edited = add_download(
            &e,
            "Settings-30-3-0.zip",
            &[("engine/config/platform/pc/a.ini", OLD_INI), ("engine/config/platform/pc/b.ini", b"[B]\nx=1\n")],
            Some((30, 300)),
            "Settings",
            "3.0",
        );
        let id = install(&e, &edited);
        let new_ini = String::from_utf8(OLD_INI.to_vec()).unwrap().replace("Distance=100", "Distance=250").into_bytes();
        write(&e.paths.staging(GAME).join(&id).join("engine/config/platform/pc/a.ini"), &new_ini);
        ids.insert("edited", id);

        // Only some of the archive's files are kept: "Replicate".
        let partly = add_download(
            &e,
            "Partly.zip",
            &[("archive/pc/mod/keep.archive", b"keep"), ("archive/pc/mod/drop.archive", b"drop")],
            None,
            "Partly",
            "4.0",
        );
        let id = install(&e, &partly);
        fs::remove_file(e.paths.staging(GAME).join(&id).join("archive/pc/mod/drop.archive")).unwrap();
        ids.insert("partly", id);

        // Made on this PC: no archive.
        let id = "Generated Output".to_string();
        write(&e.paths.staging(GAME).join(&id).join("r6/scripts/generated/generated.reds"), b"// generated");
        let mut m = ModEntry::new_for_test(&id);
        m.version = Some("1.0".into());
        e.mutate_persisted(|s| s.game_state.mods.insert(id.clone(), m));
        ids.insert("generated", id);

        let extra = add_download(
            &e,
            "Extra-50-1-5.zip",
            &[("archive/pc/mod/extra.archive", b"extra"), ("engine/config/platform/pc/b.ini", b"[B]\nx=5\n")],
            Some((50, 500)),
            "Extra",
            "1.5",
        );
        ids.insert("extra", install(&e, &extra));

        // Plain loads after Settings, which leaves a file they both have to Extra.
        e.mutate_persisted(|s| {
            let mods = &mut s.game_state.mods;
            let target = ids["edited"].clone();
            mods.get_mut(&ids["plain"]).unwrap().rules.push(ModRule { kind: RuleKind::After, target });
            mods.get_mut(&ids["edited"]).unwrap().file_overrides = vec!["engine/config/platform/pc/b.ini".into()];
            for m in mods.values_mut() {
                m.enabled = true;
            }
        });
        Self { tmp, engine: e, ids, new_ini }
    }

    fn collection(&self) -> String {
        let e = &self.engine;
        let id = e.create_collection_from_profile("default", "My Setup").unwrap().id;
        e.edit_collection(&id, |c| {
            c.summary = "Everything I use".into();
            c.instructions = "Read this first".into();
            c.recommend_new_profile = true;
            let mut set = |key: &str, f: &dyn Fn(&mut Member)| f(c.members.iter_mut().find(|m| m.mod_id == self.ids[key]).unwrap());
            set("edited", &|m| {
                m.save_edits = true;
                m.file_overrides = true;
                m.instructions = "Restart afterwards".into();
                m.phase = 1;
            });
            set("partly", &|m| {
                m.source = SourceType::Direct;
                m.url = "https://example.com/partly.zip".into();
                m.install = InstallMode::Clone;
            });
            set("generated", &|m| m.source = SourceType::Bundle);
            set("extra", &|m| {
                m.optional = true;
                m.version = VersionRule::Latest;
            });
        })
        .unwrap();
        id
    }

    fn export(&self, id: &str) -> PathBuf {
        let out = self.tmp.path().join("out").join("collection_0.7z");
        let done = self.engine.block_on(self.engine.export_collection_now(id, &out, false)).unwrap();
        assert_eq!(done.problems, Vec::<String>::new());
        assert_eq!(done.path, out);
        out
    }
}

fn unpack(archive: &Path, to: &Path) -> Value {
    crate::archive::extract(archive, to).unwrap();
    serde_json::from_slice(&fs::read(to.join("collection.json")).unwrap()).unwrap()
}

fn mod_of<'a>(manifest: &'a Value, name: &str) -> &'a Value {
    manifest["mods"].as_array().unwrap().iter().find(|m| m["name"] == name).unwrap_or_else(|| panic!("no {name}: {manifest:#}"))
}

/// The strongest check: what one setup exports installs in another, empty
/// one, and leaves the same files in its game folder.
#[test]
fn an_exported_collection_installs_the_same_mods() {
    let curator = Curator::new();
    let archive = curator.export(&curator.collection());

    let tmp = tempfile::tempdir().unwrap();
    let user = engine_in(tmp.path(), "user");
    // What a download would bring.
    for (file, nexus, name, version) in [
        ("Plain-10-1-0.zip", Some((10, 100)), "Plain", "1.0"),
        ("Picker-20-2-0.zip", Some((20, 200)), "Picker", "2.0"),
        ("Settings-30-3-0.zip", Some((30, 300)), "Settings", "3.0"),
        ("Partly.zip", None, "Partly", "4.0"),
        ("Extra-50-1-5.zip", Some((50, 500)), "Extra", "1.5"),
    ] {
        let to = user.paths.downloads(GAME).join(file);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::copy(curator.engine.paths.downloads(GAME).join(file), &to).unwrap();
        list_download(&user, &to, nexus, name, version);
    }
    user.block_on(user.install_collection_from_folder(archive, true, ProfileTarget::Current)).unwrap();

    let s = user.snapshot();
    let run = &s.installs[0];
    assert_eq!(run.name, "My Setup");
    assert_eq!(run.count(MemberStatus::Installed), 6, "{:#?}", run.members);
    let by_name = |name: &str| s.game_state.mods.values().find(|m| m.name == name).unwrap_or_else(|| panic!("{name} missing"));
    assert_eq!(by_name("Picker").installer_choices, Some(blue()));
    assert!(by_name("Plain").rules.contains(&ModRule { kind: RuleKind::After, target: by_name("Settings").id.clone() }));
    assert_eq!(by_name("Settings").file_overrides, ["engine/config/platform/pc/b.ini"]);

    // Mod for mod, the same files as the curator has.
    let staging = |e: &Engine, id: &str| tree(&e.paths.staging(GAME).join(id));
    for (key, name) in
        [("plain", "Plain"), ("picker", "Picker"), ("edited", "Settings"), ("partly", "Partly"), ("generated", "Generated Output"), ("extra", "Extra")]
    {
        assert_eq!(staging(&user, &by_name(name).id), staging(&curator.engine, &curator.ids[key]), "{name}");
    }
    let game = tmp.path().join("game");
    assert_eq!(fs::read(game.join("engine/config/platform/pc/a.ini")).unwrap(), curator.new_ini, "the edit is there");
    assert_eq!(fs::read(game.join("engine/config/platform/pc/b.ini")).unwrap(), b"[B]\nx=5\n", "Extra's, by the file override");
    assert_eq!(fs::read(game.join("r6/scripts/generated/generated.reds")).unwrap(), b"// generated");
    assert!(game.join("archive/pc/mod/blue.archive").is_file() && !game.join("archive/pc/mod/red.archive").exists());
    assert!(!game.join("archive/pc/mod/drop.archive").exists());
}

/// The manifest has upstream's fields, spelled its way (`ICollection.ts`).
#[test]
fn the_manifest_is_written_as_upstream_writes_it() {
    let curator = Curator::new();
    let archive = curator.export(&curator.collection());
    let folder = curator.tmp.path().join("unpacked");
    let c = unpack(&archive, &folder);

    assert_eq!(c["info"]["name"], "My Setup");
    assert_eq!(c["info"]["author"], "Anonymous", "nobody is logged in");
    assert_eq!(c["info"]["authorUrl"], "");
    assert_eq!(c["info"]["description"], "Everything I use");
    assert_eq!(c["info"]["installInstructions"], "Read this first");
    assert_eq!(c["info"]["domainName"], GAME);
    assert!(c["info"]["gameVersions"].is_array());
    assert_eq!(c["collectionConfig"], json!({ "recommendNewProfile": true, "excludePluginRules": false, "referenceTagScheme": "v1" }));
    assert_eq!(c["tools"], json!([]));

    let plain = mod_of(&c, "Plain");
    assert_eq!(plain["version"], "1.0");
    assert_eq!(plain["optional"], false);
    assert_eq!(plain["domainName"], GAME);
    assert_eq!(plain["phase"], 0);
    let source = &plain["source"];
    assert_eq!((&source["type"], &source["modId"], &source["fileId"]), (&json!("nexus"), &json!(10), &json!(100)));
    assert_eq!(source["updatePolicy"], "exact");
    assert_eq!(source["logicalFilename"], "Plain");
    assert_eq!(source["md5"].as_str().unwrap().len(), 32);
    assert!(source["fileSize"].as_u64().unwrap() > 0);
    assert!(!source["tag"].as_str().unwrap().is_empty());
    for absent in ["hashes", "choices", "patches", "instructions", "fileOverrides"] {
        assert!(plain.get(absent).is_none(), "{absent}: {plain:#}");
    }

    let picker = mod_of(&c, "Picker");
    assert_eq!(picker["choices"], serde_json::to_value(blue()).unwrap(), "same installer options by default");

    let edited = mod_of(&c, "Settings");
    let crc = format!("{:08X}", crc32fast::hash(OLD_INI));
    assert_eq!(edited["patches"], json!({ "engine/config/platform/pc/a.ini": crc }));
    assert_eq!(edited["instructions"], "Restart afterwards");
    assert_eq!(edited["phase"], 1);
    assert_eq!(edited["fileOverrides"], json!(["engine/config/platform/pc/b.ini"]));
    let patch = fs::read(folder.join("patches/Settings/engine/config/platform/pc/a.ini.diff")).unwrap();
    assert_eq!(&patch[..8], b"BSDIFF40");

    let partly = mod_of(&c, "Partly");
    assert_eq!(partly["source"]["type"], "direct");
    assert_eq!(partly["source"]["url"], "https://example.com/partly.zip");
    assert_eq!(partly["hashes"].as_array().unwrap().len(), 1);
    assert_eq!(partly["hashes"][0]["path"], "archive/pc/mod/keep.archive");

    let generated = mod_of(&c, "Generated Output");
    assert_eq!(generated["source"]["type"], "bundle");
    assert_eq!(generated["source"]["fileExpression"], "Bundled - Generated Output (v1.0)");
    assert!(generated["source"].get("md5").is_none(), "the site repacks bundled files");
    assert!(folder.join("bundled/Bundled - Generated Output (v1.0)/r6/scripts/generated/generated.reds").is_file());

    let extra = mod_of(&c, "Extra");
    assert_eq!(extra["optional"], true);
    assert_eq!(extra["phase"], 666, "optional mods install last");
    assert_eq!(extra["source"]["updatePolicy"], "latest");

    let rules = c["modRules"].as_array().unwrap();
    assert_eq!(rules.len(), 1, "{rules:#?}");
    assert_eq!(rules[0]["type"], "after");
    assert_eq!(rules[0]["source"]["logicalFileName"], "Plain");
    assert_eq!(rules[0]["source"]["versionMatch"], "1.0.0");
    assert_eq!(rules[0]["source"]["fileExpression"], "Plain-10-1-0");
    assert_eq!(rules[0]["reference"]["fileMD5"], edited["source"]["md5"]);
}

#[test]
fn a_switched_off_rule_stays_out() {
    let curator = Curator::new();
    let e = &curator.engine;
    let id = curator.collection();
    let rules = e.collection_rules(&id);
    assert_eq!(rules.len(), 1);
    assert_eq!((rules[0].source.as_str(), rules[0].kind, rules[0].reference.as_str()), ("Plain (v1.0)", RuleKind::After, "Settings (v3.0)"));
    assert!(rules[0].enabled);
    e.edit_collection(&id, |c| {
        c.disabled_rules.insert(rules[0].id.clone());
    })
    .unwrap();
    assert!(!e.collection_rules(&id)[0].enabled);
    let c = unpack(&curator.export(&id), &curator.tmp.path().join("unpacked"));
    assert_eq!(c["modRules"], json!([]));
}

#[test]
fn replicating_an_edited_mod_or_a_missing_archive_is_reported() {
    let curator = Curator::new();
    let e = &curator.engine;
    let id = curator.collection();
    e.edit_collection(&id, |c| {
        for m in &mut c.members {
            if m.mod_id == curator.ids["edited"] {
                m.save_edits = false;
                m.install = InstallMode::Clone;
            }
            if m.mod_id == curator.ids["generated"] {
                m.source = SourceType::Nexus;
            }
        }
    })
    .unwrap();
    let out = curator.tmp.path().join("out.7z");
    let err = format!("{:#}", e.block_on(e.export_collection_now(&id, &out, false)).unwrap_err());
    assert!(err.contains("Settings") && err.contains("replicate"), "{err}");
    assert!(err.contains("doesn't have Nexus as its source"), "{err}");
    assert!(!out.exists(), "nothing half-made is left");
    assert!(e.snapshot().workshop.job.is_none());

    // Hash differences can't be waved through (upstream `mayIgnore: false`).
    assert!(e.block_on(e.export_collection_now(&id, &out, true)).is_err());
    e.edit_collection(&id, |c| c.members.iter_mut().for_each(|m| m.install = InstallMode::Fresh)).unwrap();
    // The rest can: the collection goes out without that mod.
    let done = e.block_on(e.export_collection_now(&id, &out, true)).unwrap();
    assert_eq!(done.problems.len(), 1, "{:?}", done.problems);
    let c = unpack(&out, &curator.tmp.path().join("unpacked"));
    assert!(c["mods"].as_array().unwrap().iter().all(|m| m["name"] != "Generated Output"));
}

#[test]
fn only_a_fully_installed_collection_is_exported() {
    let curator = Curator::new();
    let e = &curator.engine;
    let id = curator.collection();
    e.mutate_persisted(|s| s.game_state.mods.remove(&curator.ids["plain"]));
    let err = e.block_on(e.export_collection_now(&id, &curator.tmp.path().join("out.7z"), true)).unwrap_err();
    assert!(format!("{err:#}").starts_with("Can only export collections that are fully installed"), "{err:#}");
    assert!(format!("{err:#}").contains("Plain"), "{err:#}");
}

#[test]
fn a_collection_follows_its_profile() {
    let curator = Curator::new();
    let e = &curator.engine;
    let id = curator.collection();
    assert_eq!(id, "vortex_collection_default");
    e.mutate_persisted(|s| {
        s.game_state.mods.get_mut(&curator.ids["plain"]).unwrap().enabled = false;
        s.game_state.mods.insert("New".into(), ModEntry::new_for_test("New"));
    });
    let made = e.create_collection_from_profile("default", "ignored").unwrap();
    assert!(made.updated);
    assert_eq!((made.id.as_str(), made.name.as_str()), (id.as_str(), "My Setup"));
    let c = e.snapshot().workshop.collections[&id].clone();
    assert!(!c.members.iter().any(|m| m.mod_id == curator.ids["plain"]));
    assert!(c.members.iter().any(|m| m.mod_id == "New"));
    let extra = c.members.iter().find(|m| m.mod_id == curator.ids["extra"]).unwrap();
    assert!(extra.optional && extra.version == VersionRule::Latest, "settings are kept");

    // Linked to another collection, the profile updates that one.
    let other = e.create_empty_collection("Another").unwrap();
    e.link_profile("default", Some(&other)).unwrap();
    assert_eq!(e.create_collection_from_profile("default", "x").unwrap().id, other);
    e.link_profile("default", None).unwrap();
    assert_eq!(e.create_collection_from_profile("default", "x").unwrap().id, id);
}

#[test]
fn a_quick_collection_has_the_nexus_mods_only() {
    let curator = Curator::new();
    let e = &curator.engine;
    let id = e.create_quick_collection("My mods: today").unwrap();
    let c = e.snapshot().workshop.collections[&id].clone();
    let mut names: Vec<&str> = c.members.iter().map(|m| m.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["Extra", "Picker", "Plain", "Settings"]);
    assert!(c.members.iter().all(|m| m.version == VersionRule::Exact && !m.optional));
    assert_ne!(id, "vortex_collection_default");
    e.mutate_persisted(|s| s.game_state.mods.clear());
    assert!(e.create_quick_collection("My mods: today").is_err(), "nothing to put into it");
}

#[test]
fn workshop_collections_survive_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "first");
    for bad in ["ab", &"x".repeat(37)] {
        assert_eq!(e.create_empty_collection(bad).unwrap_err().to_string(), "Name must be between 3-36 characters long");
    }
    let id = e.create_empty_collection("Kept").unwrap();
    assert!(e.edit_collection(&id, |c| c.name = "x".into()).is_err());
    assert_eq!(e.snapshot().workshop.collections[&id].name, "Kept");
    e.add_to_collection(&id, &["nothing".into()]).unwrap();
    assert!(e.snapshot().workshop.collections[&id].members.is_empty(), "unknown mods aren't added");

    // The next start reads the same file (one folder can't be open twice).
    let next = AppPaths { root: tmp.path().join("second") };
    write(&file(&next, GAME), &fs::read(file(&e.paths, GAME)).unwrap());
    let again = engine_in(tmp.path(), "second");
    assert_eq!(again.snapshot().workshop.collections[&id].name, "Kept");
    again.remove_workshop_collection(&id).unwrap();
    assert!(WorkshopView::load(&again.paths, GAME).collections.is_empty());

    // A broken file is kept aside.
    write(&file(&next, GAME), b"{ not json");
    assert!(WorkshopView::load(&next, GAME).collections.is_empty());
    assert!(file(&next, GAME).with_extension("json.corrupt").is_file());
}

#[test]
fn problems_are_the_edit_pages() {
    let mut nexus = ModEntry::new_for_test("m");
    nexus.nexus = Some(NexusRef { domain: GAME.into(), mod_id: 1, file_id: 2 });
    nexus.version = Some("1.0".into());
    let kinds = |member: &Member, m: &ModEntry| problems(member, m).iter().map(|p| p.kind).collect::<Vec<_>>();
    let base = Member::new(&nexus);
    assert_eq!(kinds(&base, &nexus), Vec::<&str>::new());
    let mut unknown = nexus.clone();
    unknown.nexus = None;
    unknown.version = None;
    assert_eq!(kinds(&base, &unknown), ["invalid-ids", "no-version-set"]);

    let with = |f: &dyn Fn(&mut Member)| {
        let mut m = base.clone();
        f(&mut m);
        kinds(&m, &nexus)
    };
    assert_eq!(with(&|m| (m.version, m.install) = (VersionRule::Prefer, InstallMode::Clone)), ["replicate-fuzzy-version"]);
    assert_eq!(
        with(&|m| (m.version, m.install) = (VersionRule::Latest, InstallMode::Choices)),
        ["choices-fuzzy-version", "installer-choices-not-saved"]
    );
    assert_eq!(with(&|m| (m.version, m.source) = (VersionRule::Latest, SourceType::Bundle)), ["bundled-fuzzy-version", "bundle-copyright"]);
    assert_eq!(
        with(&|m| (m.version, m.source) = (VersionRule::Prefer, SourceType::Direct)),
        ["web-fuzzy-version", "web-url-missing", "direct-download"]
    );
    assert_eq!(
        with(&|m| (m.save_edits, m.install, m.source) = (true, InstallMode::Clone, SourceType::Bundle)),
        ["local-edits-bundle", "replicate-vs-binpatch", "bundle-copyright"]
    );
    assert_eq!(with(&|m| (m.save_edits, m.version) = (true, VersionRule::Prefer)), ["local-edits-fuzzy-version"]);
}

#[test]
fn defaults_follow_how_a_mod_was_installed() {
    let mut m = ModEntry::new_for_test("m");
    assert_eq!((Member::new(&m).install, Member::new(&m).source), (InstallMode::Fresh, SourceType::Nexus));
    m.installer_choices = Some(blue());
    assert_eq!(Member::new(&m).install, InstallMode::Choices);
    m.attributes.insert("source".into(), json!("website"));
    m.attributes.insert("url".into(), json!("https://example.com/mod"));
    let member = Member::new(&m);
    assert_eq!((member.source, member.url.as_str()), (SourceType::Browse, "https://example.com/mod"));
}

fn bare_inputs(game: &str, tmp: &Path, mods: Vec<ModEntry>) -> Inputs {
    let mut c = WorkshopCollection::new("c", "Name", "Me");
    c.members = mods.iter().map(Member::new).collect();
    c.members.iter_mut().for_each(|m| m.source = SourceType::Bundle);
    Inputs {
        collection: c,
        game: crate::games::by_id(game).unwrap(),
        game_dir: Some(tmp.join("game")),
        staging: tmp.join("staging"),
        mods: mods.into_iter().map(|m| (m.id.clone(), m)).collect(),
        archives: BTreeMap::new(),
        categories: None,
        tools: Vec::new(),
        orders: Default::default(),
        plugins: None,
    }
}

/// `gamebryo.tsx` `generate`: the enabled plugins of the collection's mods in
/// load order, and the user's rules about them.
#[test]
fn bethesda_plugins_and_their_rules_go_along() {
    let tmp = tempfile::tempdir().unwrap();
    for f in ["a/First.esp", "a/Light.esl", "a/Sub/No.esp", "a/readme.txt", "b/Second.esm", "b/Off.esp"] {
        write(&tmp.path().join("staging").join(f), b"x");
    }
    let mut inputs = bare_inputs("skyrimse", tmp.path(), vec![ModEntry::new_for_test("a"), ModEntry::new_for_test("b")]);
    let rule = |name: &str, group: Option<&str>, after: &[&str]| PluginRule {
        name: name.into(),
        group: group.map(String::from),
        after: after.iter().map(|a| LootRef::Name(a.to_string())).collect(),
        ..Default::default()
    };
    inputs.plugins = Some(PluginData {
        list: [("Skyrim.esm", true), ("second.esm", true), ("light.esl", true), ("First.esp", true), ("Off.esp", false)]
            .map(|(n, on)| (n.to_string(), on))
            .to_vec(),
        rules: PluginRules {
            plugins: vec![rule("first.esp", Some("Late"), &["Second.esm"]), rule("Other.esp", None, &["First.esp"])],
            groups: vec![GroupRule { name: "Late".into(), after: vec![LootRef::Name("default".into())] }],
        },
    });
    let built = build(&inputs, &tmp.path().join("out"), &|_, _, _| {}, &|| false).unwrap();
    assert_eq!(built.problems.len(), 0);
    assert_eq!(
        built.manifest["plugins"],
        json!([
            { "name": "Second.esm", "enabled": true },
            { "name": "Light.esl", "enabled": true },
            { "name": "First.esp", "enabled": true }
        ])
    );
    assert_eq!(
        built.manifest["pluginRules"],
        json!({ "plugins": [{ "name": "first.esp", "group": "Late", "after": ["Second.esm"] }], "groups": [{ "name": "Late", "after": ["default"] }] })
    );
    inputs.collection.exclude_plugin_rules = true;
    let built = build(&inputs, &tmp.path().join("out"), &|_, _, _| {}, &|| false).unwrap();
    assert!(built.manifest.get("pluginRules").is_none());
    assert!(built.manifest.get("plugins").is_some());
}

/// `loadOrder` and `fbLoadOrders` hold the entries of the collection's mods.
#[test]
fn load_orders_go_along_without_other_mods() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("staging/a/x.pak"), b"x");
    let entry = |id: &str, m: Option<&str>| {
        let mut e = LoadOrderEntry::new(id, id);
        e.mod_id = m.map(String::from);
        e
    };
    let list = vec![entry("other", Some("b")), entry("mine", Some("a")), entry("loose", None)];
    let mut inputs = bare_inputs("codevein", tmp.path(), vec![ModEntry::new_for_test("a")]);
    inputs.orders.insert("default".into(), list.clone());
    let built = build(&inputs, &tmp.path().join("out"), &|_, _, _| {}, &|| false).unwrap();
    assert_eq!(built.manifest["loadOrder"].as_array().unwrap().len(), 1);
    assert_eq!(built.manifest["loadOrder"][0]["id"], "mine");
    assert!(built.manifest.get("fbLoadOrders").is_none());

    // Read back as an install does.
    let parsed: crate::collections::types::CollectionJson = serde_json::from_value(built.manifest).unwrap();
    let provider = &inputs.game.load_orders()[0];
    let back = crate::load_order::collection_order_for(provider.as_ref(), &parsed.load_orders().unwrap()).unwrap();
    assert_eq!(back[0].id, "mine");

    // Games on upstream's older load order page: an object by mod.
    let mut inputs = bare_inputs("conanexiles", tmp.path(), vec![ModEntry::new_for_test("a")]);
    inputs.orders.insert("default".into(), list);
    let built = build(&inputs, &tmp.path().join("out"), &|_, _, _| {}, &|| false).unwrap();
    assert_eq!(built.manifest["loadOrder"], json!({ "a": { "pos": 0, "enabled": true } }));
}

#[test]
fn enabled_ini_tweaks_and_chosen_tools_go_along() {
    let tmp = tempfile::tempdir().unwrap();
    write(&tmp.path().join("staging/a/Ini Tweaks/Bright [Skyrim].ini"), b"[Display]\nx=1\n");
    write(&tmp.path().join("staging/a/Ini Tweaks/Dark [Skyrim].ini"), b"[Display]\nx=0\n");
    let mut m = ModEntry::new_for_test("a");
    crate::ini_tweaks::set_enabled(&mut m.attributes, "Bright [Skyrim].ini", true);
    let mut inputs = bare_inputs("skyrimse", tmp.path(), vec![m]);
    let tool = |id: &str, path: PathBuf, custom: bool| {
        let mut entry = crate::tools::ToolEntry { name: Some(id.to_uppercase()), path: Some(path), custom, ..Default::default() };
        entry.parameters = Some(vec!["-x".into()]);
        (id.to_string(), entry)
    };
    let entries = [
        tool("inside", tmp.path().join("game/Tools/xEdit.exe"), true),
        tool("outside", tmp.path().join("elsewhere/Thing.exe"), true),
        tool("not-chosen", tmp.path().join("game/No.exe"), true),
    ]
    .into();
    inputs.tools = crate::tools::list(inputs.game.as_ref(), &entries, None);
    inputs.collection.included_tools = ["inside", "outside"].map(String::from).into();
    let out = tmp.path().join("out");
    let built = build(&inputs, &out, &|_, _, _| {}, &|| false).unwrap();
    assert_eq!(fs::read_dir(out.join("INI Tweaks")).unwrap().count(), 1);
    assert!(out.join("INI Tweaks/Bright [Skyrim].ini").is_file());
    let tools = built.manifest["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2, "{tools:#?}");
    assert_eq!(tools[0]["name"], "INSIDE");
    assert_eq!(tools[0]["exe"], "Tools/xEdit.exe", "relative inside the game folder");
    assert_eq!(tools[0]["args"], json!(["-x"]));
    assert!(Path::new(tools[1]["exe"].as_str().unwrap()).is_absolute());
}

#[test]
fn an_edit_that_changes_most_of_a_file_is_not_patched() {
    let old = vec![7u8; 4000];
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let new: Vec<u8> = (0..4000)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        })
        .collect();
    assert!(super::export::patch_of(&old, &new).unwrap().is_none());
    let mut small = old.clone();
    small[10] = 9;
    let patch = super::export::patch_of(&old, &small).unwrap().unwrap();
    let mut out = Vec::new();
    qbsdiff::Bspatch::new(&patch).unwrap().apply(&old, std::io::Cursor::new(&mut out)).unwrap();
    assert_eq!(out, small);
}

#[test]
fn versions_are_coerced_as_upstream_does() {
    for (from, to) in [
        ("1.0", Some("1.0.0")),
        ("v2", Some("2.0.0")),
        ("1.2.3", Some("1.2.3")),
        ("1.2.3.4", Some("1.2.3-4")),
        ("1.2.3-beta", Some("1.2.3-beta")),
        ("01.02", Some("1.2.0")),
        ("final", None),
        ("", None),
    ] {
        assert_eq!(super::export::coerce_to_semver(from).as_deref(), to, "{from}");
    }
}

#[test]
fn a_new_collection_asks_for_a_name_that_fits() {
    let curator = Curator::new();
    let e = &curator.engine;
    let ask = |title: &str| {
        crate::download_queue::tests::wait_for(title, || e.snapshot().question.as_ref().is_some_and(|q| q.title == title));
        e.snapshot().question.clone().unwrap()
    };
    e.make_profile_collection(None);
    let q = ask("New collection from profile");
    assert!(!q.enabled("Create") || !q.input.as_ref().unwrap().1.is_empty());
    e.question_input(q.id, "ab");
    e.answer_question(q.id, "Create");
    crate::download_queue::tests::wait_for("asked again", || e.snapshot().question.as_ref().is_some_and(|n| n.id != q.id));
    let q = ask("New collection from profile");
    assert_eq!(q.message, ["Name must be between 3-36 characters long"]);
    assert_eq!(q.input.as_ref().unwrap().1, "ab", "what was typed is kept");
    e.question_input(q.id, " Abc ");
    e.answer_question(q.id, "Create");
    crate::download_queue::tests::wait_for("made", || e.snapshot().workshop.open.is_some());
    let id = e.take_workshop_open().unwrap();
    assert_eq!(e.take_workshop_open(), None);
    assert_eq!(e.snapshot().workshop.collections[&id].name, "Abc");
    // From now on the profile updates it without a question.
    assert!(e.block_on(e.profile_collection("default")).unwrap().unwrap().updated);
}

#[test]
fn mods_are_added_and_removed_from_the_mods_page() {
    let curator = Curator::new();
    let e = &curator.engine;
    let plain = vec![curator.ids["plain"].clone()];
    assert_eq!(e.collection_actions(&plain), (false, false), "no collection yet");
    let id = e.create_empty_collection("Mine").unwrap();
    assert_eq!(e.collection_actions(&plain), (true, false));
    let answer = |button: &str| {
        crate::download_queue::tests::wait_for("a question", || e.snapshot().question.is_some());
        let q = e.snapshot().question.clone().unwrap();
        assert_eq!(q.message, ["Plain (v1.0)"]);
        assert_eq!(q.selected.as_deref(), Some(id.as_str()));
        e.answer_question(q.id, button);
        crate::download_queue::tests::wait_for("the answer", || e.snapshot().question.is_none());
    };
    let members = || e.snapshot().workshop.collections[&id].members.len();
    e.ask_change_collection(plain.clone(), true);
    answer("Add");
    crate::download_queue::tests::wait_for("added", || members() == 1);
    assert_eq!(e.collection_actions(&plain), (false, true));
    e.ask_change_collection(plain.clone(), false);
    answer("Remove");
    crate::download_queue::tests::wait_for("removed", || members() == 0);
    assert!(e.snapshot().game_state.mods.contains_key(&plain[0]), "still installed");
}

/// The Cyberpunk list with an exported archive that was changed and exported again.
#[test]
fn a_new_export_replaces_the_one_before() {
    let curator = Curator::new();
    let e = &curator.engine;
    let id = e.create_empty_collection("Small").unwrap();
    e.add_to_collection(&id, &[curator.ids["generated"].clone()]).unwrap();
    e.edit_collection(&id, |c| c.members[0].source = SourceType::Bundle).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let user = engine_in(tmp.path(), "user");
    let game = tmp.path().join("game/r6/scripts/generated/generated.reds");
    for text in ["// first", "// second"] {
        write(&e.paths.staging(GAME).join(&curator.ids["generated"]).join("r6/scripts/generated/generated.reds"), text.as_bytes());
        let archive = curator.export(&id);
        user.block_on(user.install_collection_from_folder(archive, false, ProfileTarget::Current)).unwrap();
        assert_eq!(fs::read_to_string(&game).unwrap(), text);
    }
    let s = user.snapshot();
    assert_eq!(s.game_state.collections.keys().collect::<Vec<_>>(), ["local-small"]);
    let mods: Vec<&ModEntry> = s.game_state.mods.values().filter(|m| m.mod_type != "collection").collect();
    assert_eq!(mods.len(), 2, "the one from the first export is kept");
    assert_eq!(mods.iter().filter(|m| m.enabled).count(), 1, "but turned off");
}
