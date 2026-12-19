//! Tests for the table games: the table's sanity, detection in fake game
//! folders, where each game's mods install and deploy, and the setup steps
//! and deploy hooks. Everything runs in temporary folders; paths in the
//! user's real folders are only computed, never written.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::*;
use crate::games::{self, DeployedMod};
use crate::gamestore::has_required_files;
use crate::install::pipeline::{InstallOutcome, InstallRequest, install};

fn def(id: &str) -> &'static GameDef {
    table::find(id).unwrap_or_else(|| panic!("{id} is not in the table"))
}

fn game(id: &str) -> GenericGame {
    GenericGame(def(id))
}

fn write_tree(root: &Path, files: &[(&str, &str)]) {
    fs::create_dir_all(root).unwrap();
    for (rel, content) in files {
        let p = join_rel(root, rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }
}

/// A relative, `/`-separated path that stays inside its base.
fn is_relative(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains('\\')
        && !p.contains(':')
        && !p.split('/').any(|s| s == ".." || s.is_empty())
}

// ---------------------------------------------------------------------------
// The table.

/// Games upstream ships that other modules (or other ports) own.
const OWNED_ELSEWHERE: &[&str] = &[
    // Their own modules here.
    "cyberpunk2077",
    "skyrimse",
    // The Bethesda games' port.
    "skyrim",
    "skyrimvr",
    "enderal",
    "enderalspecialedition",
    "nehrim",
    "fallout3",
    "falloutnv",
    "fallout4",
    "fallout4vr",
    "oblivion",
    "morrowind",
    "starfield",
    // The games built on upstream's load order API, ported with it.
    "7daystodie",
    "baldursgate3",
    "bladeandsorcery",
    "bloodstainedritualofthenight",
    "codevein",
    "conanexiles",
    "microsoftflightsimulator",
    "spyroreignitedtrilogy",
    "witcher3",
    "xcom2",
    "xcom2-wotc",
];

/// Upstream folders whose extension is downloaded at runtime (no games in
/// their `info.json`), with the games the real extension registers.
const STUB_GAMES: &[(&str, &[&str])] = &[
    ("game-cyberpunk2077", &["cyberpunk2077"]),
    ("game-dmc5", &["devilmaycry5"]),
    ("game-mount-and-blade2", &["mountandblade2bannerlord"]),
    ("game-palworld", &["palworld"]),
    ("game-re2remake", &["residentevil22019"]),
    ("game-re3remake", &["residentevil32020"]),
    ("game-starfield", &["starfield"]),
    ("game-subnautica", &["subnautica"]),
    ("game-subnauticabelowzero", &["subnauticabelowzero"]),
];

#[test]
fn every_upstream_game_is_ported_or_owned_elsewhere() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../extensions/games");
    let Ok(entries) = fs::read_dir(&root) else { return }; // vortex-rs built outside the repo
    let ours: BTreeSet<&str> = games::all().iter().map(|g| g.id()).collect();
    let mut upstream = BTreeSet::new();
    for entry in entries.flatten().filter(|e| e.path().is_dir()) {
        let folder = entry.file_name().to_string_lossy().to_string();
        let info = read_text(&entry.path().join("info.json")).and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok());
        let ids: Vec<String> = match info.as_ref().and_then(|i| i.pointer("/contributes/games")).and_then(|g| g.as_object()) {
            Some(games) if !games.is_empty() => games.keys().cloned().collect(),
            _ => STUB_GAMES
                .iter()
                .find(|(f, _)| *f == folder)
                .unwrap_or_else(|| panic!("{folder}: no games in info.json and not a known stub"))
                .1
                .iter()
                .map(|s| s.to_string())
                .collect(),
        };
        upstream.extend(ids);
    }
    assert!(upstream.len() > 80, "found only {} upstream games", upstream.len());
    for id in &upstream {
        assert!(ours.contains(id.as_str()) || OWNED_ELSEWHERE.contains(&id.as_str()), "{id} is not ported");
    }
    for d in table::GAMES {
        assert!(upstream.contains(d.id), "{} is not an upstream game", d.id);
    }
}

#[test]
fn every_table_game_is_registered_once() {
    let all = games::all();
    let mut seen = BTreeSet::new();
    for g in &all {
        assert!(seen.insert(g.id()), "{} is registered twice", g.id());
    }
    for d in table::GAMES {
        assert!(seen.contains(d.id), "{} is not in games::all()", d.id);
    }
}

#[test]
fn table_entries_are_sane() {
    // Upstream lists no required files for these two (any folder will do).
    const NO_REQUIRED_FILES: &[&str] = &["pillarsofeternity2", "teso"];
    let mut domains: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for d in table::GAMES {
        let id = d.id;
        assert!(!id.is_empty() && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()), "{id}: bad id");
        assert!(!d.name.is_empty(), "{id}: no name");
        assert!(!d.domain.is_empty() && d.domain.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()), "{id}: bad domain");
        domains.entry(d.domain).or_default().push(id);

        assert!(d.steam.iter().chain(d.gog).all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())), "{id}: store id");
        assert!(d.epic.iter().all(|s| !s.is_empty()), "{id}: epic id");
        assert!(!d.steam.is_empty() || !d.gog.is_empty() || !d.epic.is_empty() || d.find.is_some(), "{id}: can't be found");
        if d.launcher.contains(&Store::Steam) {
            assert!(!d.steam.is_empty(), "{id}: Steam launcher without a Steam id");
        }
        if d.launcher.contains(&Store::Epic) {
            assert!(!d.epic.is_empty(), "{id}: Epic launcher without an Epic id");
        }

        assert!(d.required_files.iter().all(|f| is_relative(f)), "{id}: required files must be relative");
        assert!(!d.required_files.is_empty() || NO_REQUIRED_FILES.contains(&id), "{id}: no required files");
        assert!(!d.executables.is_empty(), "{id}: no executable");
        assert!(d.executables.iter().all(|e| is_relative(e) && e.to_ascii_lowercase().ends_with(".exe")), "{id}: bad exe");
        assert!(d.mod_path.rel.is_empty() || is_relative(d.mod_path.rel), "{id}: bad mod path");
        assert!(d.ensure_dirs.iter().all(|l| is_relative(l.rel)), "{id}: bad folder to create");
        assert!(d.environment.iter().all(|(k, v)| !k.is_empty() && !v.is_empty()), "{id}: bad environment");
        if let Support::Basic(why) = d.support {
            assert!(!why.is_empty(), "{id}: basic support needs a reason");
        }

        let g = GenericGame(d);
        let installers = g.installers();
        let mut ids = BTreeSet::new();
        for i in &installers {
            // The stop-pattern installer is "basic" and may come with the
            // game's own of the same kind; every other id is unique.
            assert!(ids.insert(i.id().to_string()) || i.id() == "basic", "{id}: installer {} twice", i.id());
        }
        let types: Vec<&str> = g.mod_types().iter().map(|t| t.id).collect();
        let unique: BTreeSet<&str> = types.iter().copied().collect();
        assert_eq!(unique.len(), types.len(), "{id}: a mod type twice");
        assert!(d.undeployed.iter().all(|u| unique.contains(u)), "{id}: undeployed type isn't a mod type");

        let mut tools = BTreeSet::new();
        for t in d.tools {
            assert!(tools.insert(t.id), "{id}: tool {} twice", t.id);
            assert!(!t.executables.is_empty() && t.executables.iter().all(|e| is_relative(e)), "{id}: tool {}", t.id);
            assert!(t.required_files.iter().all(|e| is_relative(e)), "{id}: tool {}", t.id);
        }
    }
    for (domain, ids) in domains {
        // Neverwinter Nights and its Enhanced Edition share their Nexus page.
        assert!(ids.len() == 1 || domain == "neverwinter", "{domain} is the domain of {ids:?}");
    }
    assert_eq!(def("nwn").domain, "neverwinter");
    assert_eq!(def("nwnee").domain, "neverwinter");
    assert_eq!(def("teso").domain, "elderscrollsonline");
}

#[test]
fn every_game_is_detected_in_a_fake_folder() {
    let tmp = tempfile::tempdir().unwrap();
    for d in table::GAMES {
        let g = GenericGame(d);
        let dir = tmp.path().join(d.id);
        fs::create_dir_all(&dir).unwrap();
        if !d.required_files.is_empty() {
            assert!(!has_required_files(&dir, g.required_files()), "{}: an empty folder is detected", d.id);
        }
        for f in d.required_files.iter().chain(d.executables) {
            let p = join_rel(&dir, f);
            if node_extname(f).is_empty() {
                fs::create_dir_all(&p).unwrap();
            } else {
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(&p, "fake").unwrap();
            }
        }
        assert!(has_required_files(&dir, g.required_files()), "{}: not detected", d.id);
        assert!(g.executable_in(&dir).is_file(), "{}: no executable", d.id);
    }
}

#[test]
fn the_executable_is_the_one_the_folder_has() {
    let tmp = tempfile::tempdir().unwrap();
    let g = game("kingdomcomedeliverance");
    write_tree(tmp.path(), &[("Bin/Win64/KingdomCome.exe", "steam")]);
    assert_eq!(g.executable_in(tmp.path()), join_rel(tmp.path(), "Bin/Win64/KingdomCome.exe"));
    write_tree(tmp.path(), &[("Bin/Win64MasterMasterEpicPGO/KingdomCome.exe", "epic")]);
    assert_eq!(g.executable_in(tmp.path()), join_rel(tmp.path(), "Bin/Win64MasterMasterEpicPGO/KingdomCome.exe"));
}

#[test]
fn mod_paths_stay_in_the_game_or_user_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let (game_dir, home) = (tmp.path().join("game"), tmp.path().join("home"));
    let dirs = UserDirs::under(&home);
    for d in table::GAMES {
        let path = match d.mod_dir {
            Some(f) => f(&game_dir, &dirs),
            None => d.mod_path.resolve_in(&game_dir, &dirs),
        };
        assert!(path.starts_with(&game_dir) || path.starts_with(&home), "{}: {}", d.id, path.display());
        for l in d.ensure_dirs {
            let p = l.resolve_in(&game_dir, &dirs);
            assert!(p.starts_with(&game_dir) || p.starts_with(&home), "{}: {}", d.id, p.display());
        }
    }
    assert_eq!(def("battletech").mod_path.resolve_in(&game_dir, &dirs), join_rel(&home, "Documents/My Games/BattleTech/mods"));
    assert_eq!(def("factorio").mod_path.resolve_in(&game_dir, &dirs), join_rel(&home, "AppData/Roaming/Factorio/mods"));
    assert_eq!(
        def("prisonarchitect").mod_path.resolve_in(&game_dir, &dirs),
        join_rel(&home, "AppData/Local/Introversion/Prison Architect/mods")
    );
}

#[test]
fn setup_runs_in_fake_folders_for_every_game() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let dirs = UserDirs::under(&home);
    for d in table::GAMES {
        // Two levels down, so lookups above the game folder stay in the temp folder.
        let game_dir = tmp.path().join("library").join("common").join(d.id);
        fs::create_dir_all(&game_dir).unwrap();
        GenericGame(d).setup_in(&game_dir, &dirs).unwrap_or_else(|e| panic!("{}: {e:#}", d.id));
        for l in d.ensure_dirs {
            assert!(l.resolve_in(&game_dir, &dirs).is_dir(), "{}: {} not created", d.id, l.rel);
        }
    }
}

// ---------------------------------------------------------------------------
// Installs: each game's typical archive, installed through the pipeline,
// ends up where upstream puts it.

struct Installed {
    _tmp: tempfile::TempDir,
    game_dir: PathBuf,
    staging: PathBuf,
    outcome: InstallOutcome,
    /// Where each staged file deploys to.
    deployed: Vec<PathBuf>,
}

fn install_mod(id: &str, files: &[(&str, &str)], game_files: &[(&str, &str)]) -> Installed {
    let tmp = tempfile::tempdir().unwrap();
    let game_dir = tmp.path().join("game");
    write_tree(&game_dir, game_files);
    let src = tmp.path().join("archive");
    write_tree(&src, files);
    let staging = tmp.path().join("staging");
    let g = game(id);
    let outcome = install(&InstallRequest {
        archive: &src,
        game: &g,
        game_dir: &game_dir,
        staging_root: &staging,
        folder: "testmod",
        mod_name: "Test Mod",
        choices: None,
        file_list: None,
        unattended: true,
        prompt: None,
        nexus_mod_id: None,
    })
    .unwrap_or_else(|e| panic!("{id}: {e:#}"));
    let root = games::mod_deploy_root(&g, &outcome.mod_type, "testmod", &game_dir);
    let staged = staging.join("testmod");
    let deployed = walkdir::WalkDir::new(&staged)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .map(|e| root.join(e.path().strip_prefix(&staged).unwrap()))
        .collect();
    Installed { _tmp: tmp, game_dir, staging, outcome, deployed }
}

/// `base:rel` with base one of the game or user folders (computed, not written).
fn expected(spec: &str, game_dir: &Path) -> PathBuf {
    let (base, rel) = spec.split_once(':').unwrap();
    let dirs = UserDirs::current();
    let base = match base {
        "game" => game_dir.to_path_buf(),
        "docs" => dirs.documents.clone(),
        "mygames" => dirs.my_games.clone(),
        "appdata" => dirs.app_data.clone(),
        "local" => dirs.local_app_data.clone(),
        "sims4" => hooks::sims4_base(&dirs),
        "galciv" => hooks::galciv3_mod_dir(game_dir, &dirs),
        other => panic!("unknown base {other}"),
    };
    join_rel(&base, rel)
}

struct Case {
    game: &'static str,
    files: &'static [(&'static str, &'static str)],
    game_files: &'static [(&'static str, &'static str)],
    mod_type: Option<&'static str>,
    expect: &'static [&'static str],
}

const fn case(game: &'static str, files: &'static [(&'static str, &'static str)], expect: &'static [&'static str]) -> Case {
    Case { game, files, game_files: &[], mod_type: None, expect }
}

/// Games whose installers are tested in their own module.
const OWN_TESTS: &[&str] = &["darkestdungeon", "halothemasterchiefcollection", "palworld", "subnautica", "subnauticabelowzero"];

const CASES: &[Case] = &[
    case("ahatintime", &[("MyHatMod/modinfo.ini", ""), ("MyHatMod/Content/a.upk", "")], &[
        "game:HatInTimeGame/Mods/MyHatMod/modinfo.ini",
        "game:HatInTimeGame/Mods/MyHatMod/Content/a.upk",
    ]),
    case("battletech", &[("CoolMech/mod.json", "{}")], &["mygames:BattleTech/mods/CoolMech/mod.json"]),
    case("breakingwheel", &[("x.txt", "")], &["game:ModdingTools/x.txt"]),
    case("daggerfallunity", &[("windows/cool.dfmod", ""), ("linux/cool.dfmod", ""), ("README.txt", "")], &[
        "game:DaggerfallUnity_Data/StreamingAssets/Mods/cool.dfmod",
        "game:DaggerfallUnity_Data/StreamingAssets/README.txt",
    ]),
    case("darksouls", &[("a.dds", "")], &["game:DATA/dsfix/tex_override/a.dds"]),
    case("darksouls2", &[("SeamlessCoop/ds2sc_launcher.exe", ""), ("SeamlessCoop/ds2sc.dll", "")], &[
        "game:Game/ds2sc_launcher.exe",
        "game:Game/ds2sc.dll",
    ]),
    Case {
        mod_type: Some("dom-scene-modtype"),
        ..case("dawnofman", &[("MyScenario/my.scn.xml", "")], &["docs:DawnOfMan/Scenarios/TestMod/my.scn.xml"])
    },
    case("dawnofman", &[("Cool/Info.json", "{}"), ("Cool/a.dll", "")], &["game:Mods/TestMod/Info.json", "game:Mods/TestMod/a.dll"]),
    case("devilmaycry5", &[("MyMod/natives/STM/Foo.TEX", "")], &["game:natives/stm/foo.tex"]),
    case("divinityoriginalsin2", &[("Cool.pak", "")], &["docs:Larian Studios/Divinity Original Sin 2/Mods/Cool.pak"]),
    case("divinityoriginalsin2definitiveedition", &[("Cool.pak", "")], &[
        "docs:Larian Studios/Divinity Original Sin 2 Definitive Edition/Mods/Cool.pak",
    ]),
    case("dragonage", &[("x.erf", "")], &["docs:BioWare/Dragon Age/packages/core/override/x.erf"]),
    case("dragonage2", &[("x.erf", "")], &["docs:BioWare/Dragon Age 2/packages/core/override/x.erf"]),
    case("dragonsdogma", &[("Mod/nativePC/rom/x.arc", "")], &["game:nativePC/rom/x.arc"]),
    case("elex", &[("Mod/data/packed/x.pak", "")], &["game:data/packed/x.pak"]),
    case("factorio", &[("cool_1.0.0/info.json", "{}")], &["appdata:Factorio/mods/cool_1.0.0/info.json"]),
    case("galacticcivilizations3", &[("a.xml", ""), ("b.faction", "")], &["galciv:Mods/a.xml", "galciv:Factions/b.faction"]),
    case("gardenpaws", &[("MyMod/x.dll", "")], &["game:Mods/MyMod/x.dll"]),
    case("greedfall", &[("Mod/datalocal/x.spk", "")], &["game:datalocal/x.spk"]),
    case("grimdawn", &[("mymod/database/x.arz", "")], &["game:mods/mymod/database/x.arz"]),
    case("grimrock", &[("dungeon.dat", "")], &["docs:Almost Human/Legend of Grimrock/Dungeons/dungeon.dat"]),
    case("kenshi", &[("Folder/cool.mod", ""), ("Folder/x.png", "")], &["game:mods/cool/cool.mod", "game:mods/cool/x.png"]),
    case("kerbalspaceprogram", &[("MyMod/x.cfg", "")], &["game:GameData/MyMod/x.cfg"]),
    case("kingdomcomedeliverance", &[("MyMod/mod.manifest", ""), ("MyMod/Data/x.pak", ""), ("readme.txt", "")], &[
        "game:Mods/testmod/mod.manifest",
        "game:Mods/testmod/Data/x.pak",
    ]),
    Case { mod_type: Some("kotor-root"), ..case("kotor", &[("Mod/override/x.2da", "")], &["game:override/x.2da"]) },
    case("kotor2", &[("x.2da", "")], &["game:override/x.2da"]),
    case("mbwarband", &[("CoolMod/module.ini", ""), ("CoolMod/Resource/a.brf", "")], &[
        "game:modules/Test Mod/module.ini",
        "game:modules/Test Mod/Resource/a.brf",
    ]),
    case("mbwithfireandsword", &[("a.brf", "")], &["game:modules/Ogniem i Mieczem/resource/a.brf"]),
    case("mountandblade", &[("a.dds", ""), ("b.txt", "")], &["game:modules/native/textures/a.dds", "game:modules/native/b.txt"]),
    case("monsterhunterworld", &[("Mod/nativePC/em/x.tex", "")], &["game:nativePC/em/x.tex"]),
    Case {
        mod_type: Some("mhwstrackermodloader"),
        ..case("monsterhunterworld", &[("loader.dll", ""), ("loader-config.json", "{}")], &["game:loader.dll"])
    },
    case(
        "mountandblade2bannerlord",
        &[("Cool/SubModule.xml", r#"<Module><Id value="CoolMod"/></Module>"#), ("Cool/bin/Win64_Shipping_Client/Cool.dll", "")],
        &["game:Modules/CoolMod/SubModule.xml", "game:Modules/CoolMod/bin/Win64_Shipping_Client/Cool.dll"],
    ),
    case("neverwinter2", &[("cool.mod", ""), ("readme.txt", "")], &["docs:Neverwinter Nights 2/modules/cool.mod"]),
    Case {
        mod_type: Some("nomanssky-deprecated-pak"),
        ..case("nomanssky", &[("MyMod/x.pak", "")], &["game:GAMEDATA/PCBANKS/MODS/MyMod/x.pak"])
    },
    case("nomanssky", &[("MyMod/x.MXML", "")], &["game:GAMEDATA/MODS/MyMod/x.MXML"]),
    case("nwn", &[("cool.mod", ""), ("portrait.tga", "")], &["game:modules/cool.mod", "game:portraits/portrait.tga"]),
    case("nwnee", &[("cool.hak", "")], &["docs:Neverwinter Nights/hak/cool.hak"]),
    case("oxygennotincluded", &[("MyMod/mod.yaml", "")], &["game:Mods/MyMod/mod.yaml"]),
    case("pathfinderkingmaker", &[("MyMod/Info.json", "{}")], &["game:Mods/MyMod/Info.json"]),
    case("pathfinderwrathoftherighteous", &[("MyMod/Info.json", "{}"), ("MyMod/MyMod.dll", "")], &[
        "game:Mods/MyMod/Info.json",
        "game:Mods/MyMod/MyMod.dll",
    ]),
    case("pillarsofeternity2", &[("MyMod/manifest.json", "{}"), ("MyMod/x.gamedatabundle", "")], &[
        "game:PillarsOfEternityII_Data/override/testmod/manifest.json",
        "game:PillarsOfEternityII_Data/override/testmod/x.gamedatabundle",
    ]),
    case("prisonarchitect", &[("MyMod/manifest.txt", "")], &["local:Introversion/Prison Architect/mods/MyMod/manifest.txt"]),
    case("residentevil22019", &[("natives/STM/a.tex", "")], &["game:natives/stm/a.tex"]),
    case("residentevil32020", &[("x/natives/STM/a.tex", "")], &["game:natives/stm/a.tex"]),
    case(
        "rimworld",
        &[("CoolMod/About/About.xml", "<ModMetaData><packageId>Author.Cool</packageId></ModMetaData>"), ("CoolMod/Defs/x.xml", "")],
        &["game:Mods/Author_Cool/About/About.xml", "game:Mods/Author_Cool/Defs/x.xml"],
    ),
    case("sekiro", &[("x.partsbnd.dcx", "")], &["game:mods/parts/x.partsbnd.dcx"]),
    case("shadowrunreturns", &[("MyPack/data/x.txt", ""), ("MyPack/project.cpack.txt", "")], &[
        "game:Shadowrun_Data/StreamingAssets/ContentPacks/testmod/data/x.txt",
        "game:Shadowrun_Data/StreamingAssets/ContentPacks/testmod/project.cpack.txt",
    ]),
    case("starbound", &[("cool.pak", "")], &["game:mods/cool.pak"]),
    case("stardewvalley", &[("Cool/manifest.json", r#"{"Name":"Cool"}"#), ("Cool/Cool.dll", "")], &["game:Mods/Cool/Cool.dll"]),
    case("stateofdecay", &[("Mod/libs/x.xml", "")], &["game:game/libs/x.xml"]),
    case("survivingmars", &[("Folder/ModContent.hpk", ""), ("Folder/metadata.lua", "")], &[
        "appdata:Surviving Mars/mods/Folder/ModContent.hpk",
        "appdata:Surviving Mars/mods/Folder/metadata.lua",
    ]),
    case("teamfortress2", &[("Mod/custom/cool.vpk", "")], &["game:tf/custom/cool.vpk"]),
    case("teso", &[("MyAddon/MyAddon.txt", "")], &["docs:Elder Scrolls Online/live/Addons/MyAddon/MyAddon.txt"]),
    case("thesims3", &[("cool.package", "")], &["docs:Electronic Arts/The Sims 3/Mods/Packages/cool.package"]),
    Case {
        mod_type: Some("sims4mixed"),
        ..case("thesims4", &[("Lot/x.trayitem", ""), ("Lot/x.blueprint", ""), ("Mod/cool.package", "")], &[
            "sims4:Tray/x.trayitem",
            "sims4:Tray/x.blueprint",
            "sims4:Mods/Vortex Mods/cool.package",
        ])
    },
    case("thesims4", &[("Sub/cool.package", "")], &["sims4:Mods/Vortex Mods/cool.package"]),
    case("torchlight2", &[("x/cool.mod", "")], &["mygames:runic games/torchlight 2/mods/cool/cool.mod"]),
    case("totalwarthreekingdoms", &[("x/cool.pack", "")], &["game:data/cool.pack"]),
    Case {
        mod_type: Some("bepinex-plugin"),
        ..case("untitledgoosegame", &[("MyPlugin.dll", "")], &["game:BepInEx/plugins/MyPlugin.dll"])
    },
    case("vampirebloodlines", &[("Mod/Vampire/python/x.py", "")], &["game:Vampire/python/x.py"]),
    case("warthunder", &[("skin/x.dds", "")], &["game:UserSkins/skin/x.dds"]),
    Case { mod_type: Some("warthunder-audio-modtype"), ..case("warthunder", &[("x.fsb", "")], &["game:sound/mod/x.fsb"]) },
    case("witcher", &[("x.dds", "")], &["game:Data/Override/x.dds"]),
    case("witcher2", &[("Mod/CookedPC/characters/x.w2ent", "")], &["game:CookedPC/characters/x.w2ent"]),
    Case {
        mod_type: Some("witcher2user"),
        ..case("witcher2", &[("MyMod/cook.hash", ""), ("MyMod/x.dzip", "")], &["game:UserContent/MyMod/cook.hash"])
    },
    case("wolcenlordsofmayhem", &[("Mod/Game/Umbra/x.xml", "")], &["game:Game/Umbra/x.xml"]),
    Case {
        game_files: &[("version.xml", "<version.xml><version> v.1.23.0.1 #1234</version></version.xml>")],
        ..case("worldoftanks", &[("gui/x.swf", "")], &["game:res_mods/1.23.0.1/gui/x.swf"])
    },
    case("x4foundations", &[("myext/content.xml", r#"<content id="myext" name="My Ext"/>"#), ("myext/x.xml", "")], &[
        "game:extensions/myext/content.xml",
        "game:extensions/myext/x.xml",
    ]),
    case("xrebirth", &[("content.xml", r#"<content id="myrb" name="RB"/>"#), ("aiscripts/a.xml", "")], &[
        "game:extensions/myrb/content.xml",
        "game:extensions/myrb/aiscripts/a.xml",
    ]),
];

#[test]
fn every_game_installs_into_its_folders() {
    for c in CASES {
        let m = install_mod(c.game, c.files, c.game_files);
        if let Some(t) = c.mod_type {
            assert_eq!(m.outcome.mod_type, t, "{}: mod type", c.game);
        }
        for e in c.expect {
            let want = expected(e, &m.game_dir);
            assert!(
                m.deployed.contains(&want),
                "{}: {} isn't deployed; got {:?} (installer {})",
                c.game,
                want.display(),
                m.deployed,
                m.outcome.installer
            );
        }
    }
}

#[test]
fn every_game_has_an_install_test() {
    let tested: BTreeSet<&str> = CASES.iter().map(|c| c.game).chain(OWN_TESTS.iter().copied()).collect();
    for d in table::GAMES {
        assert!(tested.contains(d.id), "{} has no install test", d.id);
    }
}

#[test]
fn mods_outside_the_games_folders_are_left_out() {
    let m = install_mod("daggerfallunity", &[("windows/cool.dfmod", ""), ("linux/cool.dfmod", "")], &[]);
    assert_eq!(m.deployed.len(), 1);
    let m = install_mod("neverwinter2", &[("cool.mod", ""), ("readme.txt", "")], &[]);
    assert_eq!(m.deployed.len(), 1);
}

#[test]
fn unexpected_archives_install_with_a_warning() {
    let m = install_mod("dragonsdogma", &[("x.arc", "")], &[]);
    assert_eq!(m.outcome.installer, "dddainvalidmod");
    assert!(m.deployed.contains(&join_rel(&m.game_dir, "nativePC/x.arc")));
    assert!(m.outcome.warnings.iter().any(|w| w.contains("does not fit the expected packaging pattern")), "{:?}", m.outcome.warnings);
}

#[test]
fn tslpatcher_mods_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("archive");
    write_tree(&src, &[("tslpatchdata/changes.ini", ""), ("TSLPatcher.exe", "")]);
    let g = game("kotor");
    let err = install(&InstallRequest {
        archive: &src,
        game: &g,
        game_dir: tmp.path(),
        staging_root: &tmp.path().join("staging"),
        folder: "x",
        mod_name: "X",
        choices: None,
        file_list: None,
        unattended: true,
        prompt: None,
        nexus_mod_id: None,
    })
    .unwrap_err();
    assert!(format!("{err:#}").contains("TSLPatcher"), "{err:#}");
}

#[test]
fn unity_mod_manager_installs_but_does_not_deploy() {
    let m = install_mod(
        "pathfinderwrathoftherighteous",
        &[("UnityModManager/UnityModManager.exe", ""), ("UnityModManager/UnityModManager.dll", "")],
        &[],
    );
    assert_eq!(m.outcome.mod_type, "umm");
    assert!(!game("pathfinderwrathoftherighteous").deploys("umm"));
    assert!(game("pathfinderwrathoftherighteous").deploys(""));
}

// ---------------------------------------------------------------------------
// Deploying, and the deploy hooks.

fn deploy_one(id: &str, m: &Installed) {
    let mut mods = BTreeMap::new();
    mods.insert("testmod".to_string(), crate::state::ModEntry::new_for_test("testmod"));
    let manifest = m.staging.parent().unwrap().join("deployment.json");
    let g = game(id);
    crate::deploy::deploy(&g, &m.game_dir, &m.staging, &mods, &manifest).unwrap();
}

#[test]
fn kingdom_come_mods_deploy_into_their_own_folder_and_load_order() {
    let m = install_mod("kingdomcomedeliverance", &[("MyMod/mod.manifest", ""), ("MyMod/Data/x.pak", "")], &[
        ("Mods/UserMod/mod.manifest", ""),
        ("Mods/mod_order.txt", "UserMod\nGoneMod"),
    ]);
    deploy_one("kingdomcomedeliverance", &m);
    assert!(join_rel(&m.game_dir, "Mods/testmod/Data/x.pak").is_file());
    let staged = m.staging.join("testmod");
    let mods = [DeployedMod { id: "testmod", name: "Test Mod", mod_type: "", staging: &staged }];
    let data = m.staging.parent().unwrap().join("data");
    game("kingdomcomedeliverance").after_deploy(&games::DeployContext::simple(&m.game_dir, &mods, &data)).unwrap();
    assert_eq!(fs::read_to_string(join_rel(&m.game_dir, "Mods/mod_order.txt")).unwrap(), "UserMod\ntestmod");
}

#[test]
fn kingdom_come_folders_drop_punctuation() {
    assert_eq!(hooks::kcd_folder("My Mod-1.0"), "MyMod10");
    assert_eq!(hooks::kcd_subdir("", "a.b"), Some("ab".to_string()));
    assert_eq!(hooks::kcd_subdir("dinput", "a.b"), None);
}

#[test]
fn pillars_mods_deploy_each_into_their_own_folder() {
    let m = install_mod("pillarsofeternity2", &[("MyMod/manifest.json", "{}")], &[]);
    deploy_one("pillarsofeternity2", &m);
    assert!(join_rel(&m.game_dir, "PillarsOfEternityII_Data/override/testmod/manifest.json").is_file());
}

#[test]
fn greedfall_deploys_touch_the_files() {
    let m = install_mod("greedfall", &[("datalocal/x.spk", "data")], &[]);
    deploy_one("greedfall", &m);
    let target = join_rel(&m.game_dir, "datalocal/x.spk");
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    fs::File::options().write(true).open(&target).unwrap().set_modified(old).unwrap();
    let staged = m.staging.join("testmod");
    let mods = [DeployedMod { id: "testmod", name: "Test Mod", mod_type: "", staging: &staged }];
    let data = m.staging.parent().unwrap().join("data");
    let post = game("greedfall").after_deploy(&games::DeployContext::simple(&m.game_dir, &mods, &data)).unwrap();
    assert!(post.warnings.is_empty(), "{:?}", post.warnings);
    assert!(fs::metadata(&target).unwrap().modified().unwrap() > old);
}

#[test]
fn divinity_asks_to_enable_new_paks_once() {
    let tmp = tempfile::tempdir().unwrap();
    let staged = tmp.path().join("staging");
    write_tree(&staged, &[("Cool.pak", "")]);
    let mods = [DeployedMod { id: "cool", name: "Cool", mod_type: "", staging: &staged }];
    let data = tmp.path().join("data");
    let g = game("divinityoriginalsin2definitiveedition");
    let ctx = games::DeployContext::simple(tmp.path(), &mods, &data);
    assert_eq!(g.after_deploy(&ctx).unwrap().notices.len(), 1);
    assert!(g.after_deploy(&ctx).unwrap().notices.is_empty());
}

#[test]
fn dragon_age_addins_are_merged_and_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let live = tmp.path().join("Settings/AddIns.xml");
    let base = tmp.path().join("data/AddIns.base.xml");
    write_tree(tmp.path(), &[(
        "Settings/AddIns.xml",
        "<?xml version=\"1.0\"?>\n<AddInsList>\n  <AddInItem UID=\"mine\" Name=\"Mine\" />\n</AddInsList>",
    )]);
    let manifest = "<Manifest><AddInsList><AddInItem UID=\"cool\" Name=\"Cool\"><Title/></AddInItem>\
                    <AddInItem UID=\"mine\" Name=\"Dup\" /></AddInsList></Manifest>";
    hooks::sync_addins(&live, &base, &[manifest.to_string()]).unwrap();
    let merged = fs::read_to_string(&live).unwrap();
    assert!(merged.contains("UID=\"cool\"") && merged.contains("<Title/>"), "{merged}");
    assert_eq!(merged.matches("UID=\"mine\"").count(), 1, "{merged}");
    assert!(roxmltree::Document::parse(&merged).is_ok());
    hooks::restore_addins(&live, &base).unwrap();
    assert!(!fs::read_to_string(&live).unwrap().contains("cool"));
    assert!(!base.exists());
}

#[test]
fn dragon_age_starts_an_empty_addins_list() {
    let merged = hooks::merge_addins("", &[(Some("a".into()), "<AddInItem UID=\"a\" />".into())]);
    assert!(merged.starts_with("<?xml") && merged.contains("<AddInItem UID=\"a\" />"), "{merged}");
    assert!(roxmltree::Document::parse(&merged).is_ok());
}

// ---------------------------------------------------------------------------
// Setup steps.

#[test]
fn the_sims_3_gets_a_resource_cfg() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = UserDirs::under(tmp.path());
    game("thesims3").setup_in(&tmp.path().join("game"), &dirs).unwrap();
    let cfg = fs::read_to_string(join_rel(&dirs.documents, "Electronic Arts/The Sims 3/Mods/Resource.cfg")).unwrap();
    assert!(cfg.starts_with("Priority 500\nPackedFile DCCache/*.dbc\n") && cfg.contains("Packages/*/*/*/*/*.package"));
    assert!(join_rel(&dirs.documents, "Electronic Arts/The Sims 3/Mods/Packages").is_dir());
}

#[test]
fn the_sims_4_resource_cfg_gets_one_vortex_block() {
    let fresh = hooks::sims4_resource_cfg(None);
    assert!(fresh.starts_with("Priority 500\nPackedFile *.package\nPackedFile */*.package\n"));
    assert!(fresh.ends_with("\n\nPriority 1337\nPackedFile Vortex Mods/*.package\nPackedFile Vortex Mods/*/*.package\n\
         PackedFile Vortex Mods/*/*/*.package\nPackedFile Vortex Mods/*/*/*/*.package\n\
         PackedFile Vortex Mods/*/*/*/*/*.package\nPackedFile Vortex Mods/*/*/*/*/*/*.package"));
    // As upstream: the blank line before the block grows to two once, then stays.
    let again = hooks::sims4_resource_cfg(Some(&fresh));
    assert_eq!(hooks::sims4_resource_cfg(Some(&again)), again);
    assert_eq!(again.matches("Priority 1337").count(), 1);
    let user = "Priority 500\nPackedFile *.package\n\n\nPriority 1337\nPackedFile old/*.package\nPriority 20\nPackedFile x";
    let updated = hooks::sims4_resource_cfg(Some(user));
    assert!(!updated.contains("old/*.package") && updated.contains("Priority 20\nPackedFile x"));
    assert_eq!(updated.matches("Priority 1337").count(), 1);
}

#[test]
fn the_sims_4_enables_script_mods() {
    let ini = "[options]\r\nscriptmodsenabled = 0\r\nother = 3\r\n[other]\r\nx = 1\r\n";
    let out = hooks::sims4_enable_mods(ini).unwrap();
    assert!(out.contains("scriptmodsenabled = 1") && out.contains("modsdisabled = 0") && out.contains("other = 3"));
    assert!(out.find("modsdisabled").unwrap() < out.find("[other]").unwrap());
    assert!(hooks::sims4_enable_mods("[game]\r\nx = 1").is_none());

    let tmp = tempfile::tempdir().unwrap();
    let dirs = UserDirs::under(tmp.path());
    let base = hooks::sims4_base(&dirs);
    write_tree(&base, &[("Options.ini", ini)]);
    game("thesims4").setup_in(&tmp.path().join("game"), &dirs).unwrap();
    assert!(base.join("Mods").join("Vortex Mods").is_dir());
    assert!(fs::read_to_string(base.join("Mods").join("Resource.cfg")).unwrap().contains("Priority 1337"));
    assert!(fs::read_to_string(base.join("Options.ini")).unwrap().contains("scriptmodsenabled = 1"));
}

#[test]
fn war_thunder_enables_sound_mods() {
    let tmp = tempfile::tempdir().unwrap();
    let config = "video{\n  mode:t=\"fullscreen\"\n}\nsound{\n  speakerMode:t=\"stereo\"\n}\nother{\n}\n";
    write_tree(tmp.path(), &[("config.blk", config)]);
    game("warthunder").setup_in(tmp.path(), &UserDirs::under(tmp.path())).unwrap();
    let out = fs::read_to_string(tmp.path().join("config.blk")).unwrap();
    assert!(out.contains("enable_mod:b=yes") && out.contains("mode:t=\"fullscreen\"") && out.contains("other{"), "{out}");
    assert!(!out.contains("stereo"));
    assert!(tmp.path().join("sound").join("mod").is_dir());
}

#[test]
fn no_mans_sky_enables_mods() {
    let tmp = tempfile::tempdir().unwrap();
    write_tree(tmp.path(), &[("GAMEDATA/PCBANKS/DISABLEMODS.TXT", "")]);
    game("nomanssky").setup_in(tmp.path(), &UserDirs::under(tmp.path())).unwrap();
    assert!(join_rel(tmp.path(), "GAMEDATA/PCBANKS/ENABLEMODS.TXT").is_file());
    assert!(!join_rel(tmp.path(), "GAMEDATA/PCBANKS/DISABLEMODS.TXT").exists());
}

#[test]
fn untitled_goose_game_gets_its_bepinex_config() {
    let tmp = tempfile::tempdir().unwrap();
    game("untitledgoosegame").setup_in(tmp.path(), &UserDirs::under(tmp.path())).unwrap();
    let cfg = fs::read_to_string(join_rel(tmp.path(), "BepInEx/config/BepInEx.cfg")).unwrap();
    assert_eq!(cfg, hooks::GOOSE_BEPINEX_CFG);
}

#[test]
fn pillars_gets_a_mod_config() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = UserDirs::under(tmp.path());
    game("pillarsofeternity2").setup_in(&tmp.path().join("game"), &dirs).unwrap();
    let path = join_rel(&dirs.local_low, "Obsidian Entertainment/Pillars of Eternity II/modconfig.json");
    assert_eq!(fs::read_to_string(&path).unwrap(), "{\n  \"Entries\": []\n}");
    fs::write(&path, "{\"Entries\":[1]}").unwrap();
    game("pillarsofeternity2").setup_in(&tmp.path().join("game"), &dirs).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "{\"Entries\":[1]}");
}

#[test]
fn neverwinter_ee_warns_about_other_mod_folders() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = UserDirs::under(tmp.path());
    let g = game("nwnee");
    assert!(g.setup_in(&tmp.path().join("game"), &dirs).unwrap().is_empty());
    assert!(join_rel(&dirs.documents, "Neverwinter Nights/override").is_dir());
    fs::create_dir_all(dirs.documents.join("Neverwinter Nights 2")).unwrap();
    let notes = g.setup_in(&tmp.path().join("game"), &dirs).unwrap();
    assert_eq!(notes.len(), 1);
    assert!(notes[0].1.contains("Multiple mod paths detected"));
}

#[test]
fn games_that_need_a_tool_say_so() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = UserDirs::under(tmp.path());
    for (id, text, tool) in [
        ("darksouls", "DSfix", "DATA/dsfix/tex_override/"),
        ("sekiro", "Sekiro Mod Engine", "dinput8.dll"),
        ("monsterhunterworld", "Stracker's Loader", "loader.dll"),
    ] {
        let dir = tmp.path().join(id);
        fs::create_dir_all(&dir).unwrap();
        let notes = game(id).setup_in(&dir, &dirs).unwrap();
        assert!(notes.iter().any(|(_, n)| n.contains(text)), "{id}: {notes:?}");
        if let Some(folder) = tool.strip_suffix('/') {
            fs::create_dir_all(join_rel(&dir, folder)).unwrap();
        } else {
            write_tree(&dir, &[(tool, "")]);
        }
        if id == "monsterhunterworld" {
            write_tree(&dir, &[("loader-config.json", "{}")]);
        }
        assert!(game(id).setup_in(&dir, &dirs).unwrap().is_empty(), "{id}");
    }
}

// ---------------------------------------------------------------------------
// Paths and versions read from the game.

#[test]
fn galciv3_uses_the_crusade_folder_when_there_is_one() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = UserDirs::under(tmp.path());
    assert_eq!(hooks::galciv3_mod_dir(tmp.path(), &dirs), dirs.my_games.join("GalCiv3"));
    fs::create_dir_all(dirs.my_games.join("GC3Crusade")).unwrap();
    assert_eq!(hooks::galciv3_mod_dir(tmp.path(), &dirs), dirs.my_games.join("GC3Crusade"));
}

#[test]
fn world_of_tanks_mods_go_into_the_versions_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = UserDirs::under(tmp.path());
    assert_eq!(hooks::worldoftanks_mod_dir(tmp.path(), &dirs), tmp.path());
    write_tree(tmp.path(), &[("version.xml", "<version.xml><version> v.1.24.1.0 #1660</version></version.xml>")]);
    assert_eq!(hooks::worldoftanks_mod_dir(tmp.path(), &dirs), join_rel(tmp.path(), "res_mods/1.24.1.0"));
}

#[test]
fn versions_come_from_the_games_own_files() {
    let tmp = tempfile::tempdir().unwrap();
    write_tree(tmp.path(), &[
        ("version.inf", "[Version Info]\r\nExtVersion=1.2 (11.5)\r\n"),
        ("Modules/native/module.ini", "load_textures = 1\nworks_with_version_max = 1011\n"),
    ]);
    assert_eq!(game("vampirebloodlines").installed_version(tmp.path()).as_deref(), Some("1.2 (11.5)"));
    assert_eq!(game("mountandblade").installed_version(tmp.path()).as_deref(), Some("1011"));
}

#[test]
fn games_start_through_their_stores_where_upstream_does() {
    assert!(game("kingdomcomedeliverance").requires_launcher(&Store::Epic));
    assert!(!game("kingdomcomedeliverance").requires_launcher(&Store::Steam));
    assert!(game("rimworld").requires_launcher(&Store::Steam));
    assert!(!game("grimdawn").requires_launcher(&Store::Steam));
    assert_eq!(game("halothemasterchiefcollection").parameters(), &["option2"]);
}
