//! Every game ported from upstream's bundled game extensions, one entry per
//! `registerGame` (except Skyrim SE and Cyberpunk 2077, which have their own
//! modules, and the Bethesda and load-order games other modules own).
//! Ordered by name.

use std::sync::Arc;

use super::Support::Basic;
use super::{GameDef, LinuxBuild, Loc, hooks, installers as inst};
use crate::games::{ModType, ToolDef, modtypes, stardewvalley};
use crate::gamestore::Store;
use crate::install::Installer;

const STEAM: &[Store] = &[Store::Steam];
const EPIC: &[Store] = &[Store::Epic];
const EPIC_STEAM: &[Store] = &[Store::Epic, Store::Steam];

const AHATINTIME_TOOLS: &[ToolDef] = &[ToolDef::new("HatinTimeEditor", "Modding Tools", &["Binaries/ModManager.exe"])];
const DARKSOULS2_TOOLS: &[ToolDef] = &[ToolDef {
    short_name: Some("Co-op"),
    relative: true,
    exclusive: true,
    ..ToolDef::new("ds2seamlesscoop", "Dark Souls II Seamless Co-op", &["Game/ds2sc_launcher.exe"])
}];
const MCC_TOOLS: &[ToolDef] = &[ToolDef { relative: true, ..ToolDef::new("haloassemblytool", "Assembly", &["Assembly.exe"]) }];
const MHW_TOOLS: &[ToolDef] = &[
    ToolDef::new("HunterPie", "HunterPie", &["HunterPie.exe"]),
    ToolDef::new("SmartHunter", "SmartHunter", &["SmartHunter.exe"]),
    ToolDef { shell: true, ..ToolDef::new("MHWTransmog", "MHW Transmog", &["MHWTransmog.exe"]) },
];
const SHADOWRUN_TOOLS: &[ToolDef] = &[ToolDef { relative: true, ..ToolDef::new("shadowruneditor", "Editor", &["ShadowrunEditor.exe"]) }];
const SIMS4_TOOLS: &[ToolDef] = &[ToolDef {
    required_files: &["game/bin/TS4.exe"],
    relative: true,
    ..ToolDef::new("exe32bit", "The Sims 4 (32 bit)", &["game/bin_le/TS4.exe"])
}];
const TF2_TOOLS: &[ToolDef] = &[ToolDef::new("hammer", "Hammer", &["hammer.exe"])];
const TW3K_TOOLS: &[ToolDef] = &[
    ToolDef { relative: true, ..ToolDef::new("TW3KingdomsTweak", "Tweak", &["assembly_kit/binaries/Tweak.retail.x64.exe"]) },
    ToolDef { relative: true, ..ToolDef::new("TW3KingdomsBOB", "B.O.B.", &["assembly_kit/binaries/BoB.retail.x64.exe"]) },
];

fn darksouls2_installers() -> Vec<Arc<dyn Installer>> {
    inst::darksouls2()
}

fn dragonage_installers() -> Vec<Arc<dyn Installer>> {
    modtypes::dazip_installers()
}

fn dragonage_types() -> Vec<ModType> {
    vec![ModType { id: "dazip", priority: 25, target: |dir| super::documents(dir, "BioWare/Dragon Age"), test: None }]
}

fn dragonage2_types() -> Vec<ModType> {
    vec![ModType { id: "dazip", priority: 25, target: |g| g.join("addins"), test: None }]
}

fn goose_installers() -> Vec<Arc<dyn Installer>> {
    modtypes::bepinex_installers(hooks::GOOSE_BEPINEX_CFG)
}

fn wotr_installers() -> Vec<Arc<dyn Installer>> {
    modtypes::umm_installers()
}

fn sims4_installers() -> Vec<Arc<dyn Installer>> {
    let mut all = inst::thesims4();
    all.push(inst::thesims4_basic());
    all
}

fn mab_version(game_dir: &std::path::Path) -> Option<String> {
    inst::mountandblade_version(game_dir, "native", "works_with_version_max")
}

fn mbwarband_version(game_dir: &std::path::Path) -> Option<String> {
    inst::mountandblade_version(game_dir, "native", "compatible_multiplayer_version_no")
}

fn mbwfas_version(game_dir: &std::path::Path) -> Option<String> {
    inst::mountandblade_version(game_dir, "Ogniem i Mieczem", "module_version")
}

const UMM_NOTICE: &str = "needs Unity Mod Manager, which Vortex RS asks for but does not download";

pub static GAMES: &[GameDef] = &[
    GameDef {
        id: "ahatintime",
        name: "A Hat in Time",
        domain: "ahatintime",
        steam: &["253230"],
        required_files: &["Binaries/Win64/HatInTimeGame.exe"],
        executables: &["Binaries/Win64/HatInTimeGame.exe"],
        mod_path: Loc::game("HatInTimeGame/Mods"),
        ensure_dirs: &[Loc::game("HatInTimeGame/Mods")],
        installers: inst::ahatintime,
        tools: AHATINTIME_TOOLS,
        environment: &[("SteamAPPId", "253230")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "battletech",
        name: "BattleTech",
        domain: "battletech",
        steam: &["637090"],
        required_files: &["BattleTech.exe", "BattleTechLauncher.exe"],
        executables: &["BattleTech.exe"],
        mod_path: Loc::documents("My Games/BattleTech/mods"),
        ensure_dirs: &[Loc::game("Mods"), Loc::documents("My Games/BattleTech/mods")],
        environment: &[("SteamAPPId", "637090")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "breakingwheel",
        name: "Breaking Wheel",
        domain: "breakingwheel",
        steam: &["545890"],
        required_files: &["Ellie_Ball_Project.exe"],
        executables: &["Ellie_Ball_Project.exe"],
        mod_path: Loc::game("ModdingTools"),
        ensure_dirs: &[Loc::game("ModdingTools")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "daggerfallunity",
        name: "Daggerfall Unity",
        domain: "daggerfallunity",
        find: Some(hooks::find_daggerfallunity),
        required_files: &["DaggerfallUnity.exe"],
        executables: &["DaggerfallUnity.exe"],
        mod_path: Loc::game("DaggerfallUnity_Data/StreamingAssets"),
        ensure_dirs: &[Loc::game("DaggerfallUnity_Data/StreamingAssets/Mods")],
        installers: inst::daggerfallunity_all,
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "darkestdungeon",
        name: "Darkest Dungeon",
        domain: "darkestdungeon",
        steam: &["262060"],
        gog: &["1450711444"],
        epic: &["36cbf259e631478eaac6ea244e55a709"],
        find: Some(super::darkestdungeon::find_game),
        required_files: &["_windowsnosteam/win64/Darkest.exe"],
        executables: &["_windows/win64/Darkest.exe", "_windowsnosteam/win64/Darkest.exe"],
        mod_path: Loc::game("mods"),
        ensure_dirs: &[Loc::game("mods")],
        installers: super::darkestdungeon::installers,
        mod_types: super::darkestdungeon::mod_types,
        launcher: EPIC,
        environment: &[("SteamAPPId", "262060")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "darksouls",
        name: "Dark Souls",
        domain: "darksouls",
        steam: &["211420"],
        required_files: &["DATA/DARKSOULS.exe"],
        executables: &["DATA/DARKSOULS.exe"],
        mod_path: Loc::game("DATA/dsfix/tex_override"),
        launcher: STEAM,
        setup: Some(hooks::darksouls_setup),
        environment: &[("SteamAPPId", "211420")],
        support: Basic("texture mods need DSfix, which the user installs"),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "darksouls2",
        name: "Dark Souls II",
        domain: "darksouls2",
        steam: &["236430", "335300"],
        required_files: &["Game/DarksoulsII.exe"],
        executables: &["Game/DarksoulsII.exe"],
        installers: darksouls2_installers,
        mod_types: inst::darksouls2_types,
        tools: DARKSOULS2_TOOLS,
        environment: &[("SteamAPPId", "236430")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "dawnofman",
        name: "Dawn of Man",
        domain: "dawnofman",
        steam: &["858810"],
        gog: &["1899257943"],
        required_files: &["DawnOfMan.exe"],
        executables: &["DawnOfMan.exe"],
        mod_path: Loc::game("Mods"),
        ensure_dirs: &[Loc::game("Mods"), Loc::documents("DawnOfMan/Scenarios")],
        installers: inst::dawnofman,
        mod_types: inst::dawnofman_types,
        setup: Some(hooks::dawnofman_setup),
        environment: &[("SteamAPPId", "858810")],
        support: Basic(UMM_NOTICE),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "devilmaycry5",
        name: "Devil May Cry 5",
        domain: "devilmaycry5",
        steam: &["601150"],
        required_files: &["DevilMayCry5.exe", "re_chunk_000.pak"],
        executables: &["DevilMayCry5.exe"],
        installers: inst::re_engine,
        environment: &[("SteamAPPId", "601150")],
        support: Basic("the game only loads loose files once its .pak is invalidated, which upstream does with QuickBMS"),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "divinityoriginalsin2",
        name: "Divinity: Original Sin 2 Original Edition",
        domain: "divinityoriginalsin2",
        steam: &["435150"],
        gog: &["1584823040"],
        required_files: &["bin/SupportTool.exe"],
        executables: &["bin/SupportTool.exe"],
        mod_path: Loc::documents("Larian Studios/Divinity Original Sin 2/Mods"),
        ensure_dirs: &[Loc::documents("Larian Studios/Divinity Original Sin 2/Mods")],
        after_deploy: Some(hooks::dos2_after_deploy),
        environment: &[("SteamAPPId", "435150")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "divinityoriginalsin2definitiveedition",
        name: "Divinity: Original Sin 2 Definitive Edition",
        domain: "divinityoriginalsin2definitiveedition",
        steam: &["435150"],
        gog: &["1584823040"],
        required_files: &["DefEd/bin/SupportTool.exe"],
        executables: &["DefEd/bin/SupportTool.exe"],
        mod_path: Loc::documents("Larian Studios/Divinity Original Sin 2 Definitive Edition/Mods"),
        ensure_dirs: &[Loc::documents("Larian Studios/Divinity Original Sin 2 Definitive Edition/Mods")],
        after_deploy: Some(hooks::dos2_after_deploy),
        environment: &[("SteamAPPId", "435150")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "dragonage",
        name: "Dragon Age: Origins",
        domain: "dragonage",
        steam: &["17450", "47810"],
        find: Some(hooks::find_dragonage),
        required_files: &["bin_ship/daorigins.exe"],
        executables: &["bin_ship/daorigins.exe"],
        mod_path: Loc::documents("BioWare/Dragon Age/packages/core/override"),
        ensure_dirs: &[
            Loc::documents("BioWare/Dragon Age/packages/core/override"),
            Loc::documents("BioWare/Dragon Age/AddIns"),
            Loc::documents("BioWare/Dragon Age/Settings"),
        ],
        installers: dragonage_installers,
        mod_types: dragonage_types,
        launcher: STEAM,
        after_deploy: Some(hooks::dragonage_after_deploy),
        after_purge: Some(hooks::dragonage_after_purge),
        environment: &[("SteamAPPId", "17450")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "dragonage2",
        name: "Dragon Age 2",
        domain: "dragonage2",
        steam: &["1238040", "15543"],
        find: Some(hooks::find_dragonage2),
        required_files: &["bin_ship/dragonage2.exe"],
        executables: &["bin_ship/dragonage2.exe"],
        mod_path: Loc::documents("BioWare/Dragon Age 2/packages/core/override"),
        ensure_dirs: &[Loc::documents("BioWare/Dragon Age 2/packages/core/override")],
        installers: dragonage_installers,
        mod_types: dragonage2_types,
        environment: &[("SteamAPPId", "1238040")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "dragonsdogma",
        name: "Dragon's Dogma",
        domain: "dragonsdogma",
        steam: &["367500"],
        required_files: &["DDDA.exe"],
        executables: &["DDDA.exe"],
        mod_path: Loc::game("nativePC"),
        ensure_dirs: &[Loc::game("nativePC")],
        installers: inst::dragonsdogma,
        environment: &[("SteamAPPId", "367500")],
        support: Basic("mods that change game_main.arc or title.arc need ARCtool to merge, which isn't ported"),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "elex",
        name: "Elex",
        domain: "elex",
        steam: &["411300"],
        required_files: &["system/ELEX.exe"],
        executables: &["system/ELEX.exe"],
        mod_path: Loc::game("data/packed"),
        installers: inst::elex,
        environment: &[("SteamAPPId", "411300")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "factorio",
        name: "Factorio",
        domain: "factorio",
        steam: &["427520"],
        required_files: &["data/core/graphics/factorio.ico"],
        executables: &["bin/x64/Factorio.exe"],
        mod_path: Loc::app_data("Factorio/mods"),
        ensure_dirs: &[Loc::app_data("Factorio/mods")],
        dinput: false,
        environment: &[("SteamAPPId", "427520")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "galacticcivilizations3",
        name: "Galactic Civilizations III",
        domain: "galacticcivilizations3",
        steam: &["976210"],
        gog: &["1444400383"],
        required_files: &["GalCiv3.exe"],
        executables: &["GalCiv3.exe"],
        mod_dir: Some(hooks::galciv3_mod_dir),
        installers: inst::galciv3,
        mod_types: hooks::galciv3_types,
        environment: &[("SteamAPPId", "976210")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "gardenpaws",
        name: "Garden Paws",
        domain: "gardenpaws",
        steam: &["840010"],
        required_files: &["GardenPaws.exe"],
        executables: &["GardenPaws.exe"],
        mod_path: Loc::game("Mods"),
        ensure_dirs: &[Loc::game("Mods")],
        setup: Some(hooks::gardenpaws_setup),
        environment: &[("SteamAPPId", "840010")],
        support: Basic(UMM_NOTICE),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "greedfall",
        name: "GreedFall",
        domain: "greedfall",
        steam: &["606880"],
        required_files: &["GreedFall.exe"],
        executables: &["GreedFall.exe"],
        mod_path: Loc::game("datalocal"),
        ensure_dirs: &[Loc::game("datalocal")],
        installers: inst::greedfall,
        after_deploy: Some(hooks::greedfall_after_deploy),
        environment: &[("SteamAPPId", "606880")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "grimdawn",
        name: "Grim Dawn",
        domain: "grimdawn",
        steam: &["219990"],
        gog: &["1449651388"],
        required_files: &["Grim Dawn.exe"],
        executables: &["Grim Dawn.exe"],
        mod_path: Loc::game("mods"),
        ensure_dirs: &[Loc::game("mods")],
        environment: &[("SteamAPPId", "219990")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "grimrock",
        name: "Legend of Grimrock",
        domain: "grimrock",
        steam: &["207170"],
        required_files: &["grimrock.exe"],
        executables: &["grimrock.exe"],
        mod_path: Loc::documents("Almost Human/Legend of Grimrock/Dungeons"),
        ensure_dirs: &[Loc::documents("Almost Human/Legend of Grimrock/Dungeons")],
        environment: &[("SteamAPPId", "207170")],
        linux: Some(LinuxBuild::new("Grimrock.bin.x86", &["Grimrock.bin.x86"])),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "halothemasterchiefcollection",
        name: "Halo: The Master Chief Collection",
        domain: "halothemasterchiefcollection",
        steam: &["976730"],
        required_files: &["mcclauncher.exe"],
        executables: &["mcclauncher.exe"],
        installers: super::mcc::installers,
        mod_types: super::mcc::mod_types,
        undeployed: &["halo-mcc-plug-and-play-modtype"],
        tools: MCC_TOOLS,
        launcher: STEAM,
        parameters: &["option2"],
        after_deploy: Some(super::mcc::after_deploy),
        after_purge: Some(super::mcc::after_purge),
        version: Some(super::mcc::game_version),
        environment: &[("SteamAPPId", "976730")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "kenshi",
        name: "Kenshi",
        domain: "kenshi",
        steam: &["233860"],
        required_files: &["OgreMain_x64.dll", "data/kenshi.ico"],
        executables: &["kenshi_GOG_x64.exe", "kenshi_x64.exe"],
        mod_path: Loc::game("mods"),
        ensure_dirs: &[Loc::game("mods")],
        installers: inst::kenshi,
        launcher: STEAM,
        environment: &[("SteamAPPId", "233860")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "kerbalspaceprogram",
        name: "Kerbal Space Program",
        domain: "kerbalspaceprogram",
        steam: &["220200"],
        required_files: &["GameData/Squad"],
        executables: &["KSP_x64.exe"],
        mod_path: Loc::game("GameData"),
        environment: &[("SteamAPPId", "220200")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "kingdomcomedeliverance",
        name: "Kingdom Come: Deliverance",
        domain: "kingdomcomedeliverance",
        steam: &["379430"],
        epic: &["Eel"],
        required_files: &["Data/Levels/rataje/level.pak"],
        executables: &["Bin/Win64MasterMasterEpicPGO/KingdomCome.exe", "Bin/Win64/KingdomCome.exe"],
        mod_path: Loc::game("Mods"),
        ensure_dirs: &[Loc::game("Mods")],
        installers: inst::kingdomcomedeliverance,
        subdir: Some(hooks::kcd_subdir),
        after_deploy: Some(hooks::kcd_after_deploy),
        launcher: EPIC,
        environment: &[("SteamAPPId", "379430"), ("EpicAPPId", "Eel")],
        support: Basic("mod_order.txt follows the deploy order: upstream's load order page isn't ported"),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "kotor",
        name: "Star Wars: KOTOR",
        domain: "kotor",
        steam: &["32370"],
        gog: &["1207666283"],
        required_files: &["swkotor.exe"],
        executables: &["swkotor.exe"],
        mod_path: Loc::game("override"),
        ensure_dirs: &[Loc::game("override")],
        installers: inst::kotor,
        mod_types: inst::kotor_types,
        environment: &[("SteamAPPId", "32370")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "kotor2",
        name: "Star Wars: KOTOR II",
        domain: "kotor2",
        steam: &["208580"],
        gog: &["1421404581"],
        required_files: &["swkotor2.exe"],
        executables: &["swkotor2.exe"],
        mod_path: Loc::game("override"),
        ensure_dirs: &[Loc::game("override")],
        installers: inst::kotor,
        mod_types: inst::kotor_types,
        launcher: STEAM,
        environment: &[("SteamAPPId", "208580")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "mbwarband",
        name: "Mount & Blade: Warband",
        domain: "mbwarband",
        steam: &["48700"],
        find: Some(hooks::find_mbwarband),
        required_files: &["mb_warband.exe"],
        executables: &["mb_warband.exe"],
        mod_path: Loc::game("modules"),
        ensure_dirs: &[Loc::game("modules")],
        installers: inst::mountandblade,
        version: Some(mbwarband_version),
        environment: &[("SteamAPPId", "48700")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "mbwithfireandsword",
        name: "Mount & Blade: With Fire and Sword",
        domain: "mbwithfireandsword",
        steam: &["48720"],
        find: Some(hooks::find_mbwithfireandsword),
        required_files: &["mb_wfas.exe"],
        executables: &["mb_wfas.exe"],
        mod_path: Loc::game("modules"),
        ensure_dirs: &[Loc::game("modules")],
        installers: inst::mountandblade,
        version: Some(mbwfas_version),
        environment: &[("SteamAPPId", "48720")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "monsterhunterworld",
        name: "Monster Hunter: World",
        domain: "monsterhunterworld",
        steam: &["582010"],
        find: Some(hooks::find_monsterhunterworld),
        required_files: &["MonsterHunterWorld.exe"],
        executables: &["MonsterHunterWorld.exe"],
        mod_path: Loc::game("nativePC"),
        ensure_dirs: &[Loc::game("nativePC")],
        installers: inst::monsterhunterworld,
        mod_types: inst::monsterhunterworld_types,
        tools: MHW_TOOLS,
        setup: Some(hooks::monsterhunterworld_setup),
        environment: &[("SteamAPPId", "582010")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "mountandblade",
        name: "Mount & Blade",
        domain: "mountandblade",
        steam: &["22100"],
        find: Some(hooks::find_mountandblade),
        required_files: &["mount&blade.exe"],
        executables: &["mount&blade.exe"],
        mod_path: Loc::game("modules"),
        ensure_dirs: &[Loc::game("modules")],
        installers: inst::mountandblade,
        version: Some(mab_version),
        environment: &[("SteamAPPId", "22100")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "mountandblade2bannerlord",
        name: "Mount & Blade II: Bannerlord",
        domain: "mountandblade2bannerlord",
        steam: &["261550"],
        gog: &["1802539526", "1564781494"],
        epic: &["Chickadee"],
        required_files: &["bin", "Modules"],
        executables: &["bin/Win64_Shipping_Client/Bannerlord.exe"],
        installers: inst::bannerlord,
        environment: &[("SteamAPPId", "261550")],
        support: Basic(
            "modules install into Modules\\<id>; the load order page and launcher arguments upstream builds with \
             BUTR's .NET module manager aren't ported",
        ),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "neverwinter2",
        name: "Neverwinter Nights 2",
        domain: "neverwinter2",
        find: Some(hooks::find_nwn2),
        required_files: &["nwn2.exe"],
        executables: &["nwn2.exe"],
        mod_path: Loc::documents("Neverwinter Nights 2"),
        ensure_dirs: &[Loc::documents("Neverwinter Nights 2/modules"), Loc::documents("Neverwinter Nights 2/override")],
        installers: inst::neverwinter2,
        mod_types: inst::neverwinter2_types,
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "nomanssky",
        name: "No Man's Sky",
        domain: "nomanssky",
        steam: &["275850"],
        required_files: &["Binaries/NMS.exe"],
        executables: &["Binaries/NMS.exe"],
        mod_path: Loc::game("GAMEDATA/MODS"),
        ensure_dirs: &[Loc::game("GAMEDATA/MODS"), Loc::game("GAMEDATA/PCBANKS/MODS")],
        mod_types: hooks::nomanssky_types,
        setup: Some(hooks::nomanssky_setup),
        environment: &[("SteamAPPId", "275850")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "nwn",
        name: "Neverwinter Nights",
        domain: "neverwinter",
        find: Some(hooks::find_nwn),
        required_files: &["nwmain.exe"],
        executables: &["nwmain.exe"],
        ensure_dirs: &[
            Loc::game("modules"),
            Loc::game("portraits"),
            Loc::game("erf"),
            Loc::game("hak"),
            Loc::game("tlk"),
            Loc::game("music"),
            Loc::game("ambient"),
            Loc::game("database"),
            Loc::game("movies"),
            Loc::game("override"),
        ],
        installers: inst::nwn,
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "nwnee",
        name: "Neverwinter Nights: Enhanced Edition",
        domain: "neverwinter",
        steam: &["704450"],
        find: Some(hooks::find_nwnee),
        required_files: &["bin/win32/nwmain.exe"],
        executables: &["bin/win32/nwmain.exe"],
        mod_path: Loc::documents("Neverwinter Nights"),
        ensure_dirs: &[
            Loc::documents("Neverwinter Nights/modules"),
            Loc::documents("Neverwinter Nights/portraits"),
            Loc::documents("Neverwinter Nights/erf"),
            Loc::documents("Neverwinter Nights/hak"),
            Loc::documents("Neverwinter Nights/tlk"),
            Loc::documents("Neverwinter Nights/music"),
            Loc::documents("Neverwinter Nights/ambient"),
            Loc::documents("Neverwinter Nights/database"),
            Loc::documents("Neverwinter Nights/movies"),
            Loc::documents("Neverwinter Nights/override"),
        ],
        installers: inst::nwn,
        setup: Some(hooks::nwnee_setup),
        environment: &[("SteamAPPId", "704450")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "oxygennotincluded",
        name: "Oxygen Not Included",
        domain: "oxygennotincluded",
        steam: &["457140"],
        required_files: &["OxygenNotIncluded.exe"],
        executables: &["OxygenNotIncluded.exe"],
        mod_path: Loc::game("Mods"),
        ensure_dirs: &[Loc::game("Mods")],
        setup: Some(hooks::oxygennotincluded_setup),
        environment: &[("SteamAPPId", "457140")],
        support: Basic(UMM_NOTICE),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "palworld",
        name: "Palworld",
        domain: "palworld",
        steam: &["1623730"],
        required_files: &["Palworld.exe"],
        executables: &["Palworld.exe"],
        installers: super::palworld::installers,
        mod_types: super::palworld::mod_types,
        ensure_dirs: super::palworld::ENSURE_DIRS,
        undeployed: super::palworld::UNDEPLOYED,
        subdir: Some(super::palworld::subdir),
        setup: Some(super::palworld::setup),
        after_deploy: Some(super::palworld::after_deploy),
        after_purge: Some(super::palworld::after_purge),
        environment: &[("SteamAPPId", "1623730")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "pathfinderkingmaker",
        name: "Pathfinder: Kingmaker",
        domain: "pathfinderkingmaker",
        steam: &["640820"],
        required_files: &["Kingmaker.exe"],
        executables: &["Kingmaker.exe"],
        mod_path: Loc::game("Mods"),
        ensure_dirs: &[Loc::game("Mods")],
        setup: Some(hooks::pathfinderkingmaker_setup),
        environment: &[("SteamAPPId", "640820")],
        support: Basic(UMM_NOTICE),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "pathfinderwrathoftherighteous",
        name: "Pathfinder: Wrath of the Righteous",
        domain: "pathfinderwrathoftherighteous",
        steam: &["1184370"],
        gog: &["1207187357"],
        required_files: &["Wrath.exe"],
        executables: &["Wrath.exe"],
        mod_path: Loc::game("Mods"),
        ensure_dirs: &[Loc::game("Mods")],
        installers: wotr_installers,
        mod_types: modtypes::umm_mod_types,
        undeployed: &["umm"],
        environment: &[("SteamAPPId", "1184370")],
        support: Basic("Unity Mod Manager installs as a mod but isn't downloaded automatically (upstream needs Premium for that)"),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "pillarsofeternity2",
        name: "Pillars of Eternity II: Deadfire",
        domain: "pillarsofeternity2",
        steam: &["560130"],
        executables: &["PillarsOfEternityII.exe"],
        mod_path: Loc::game("PillarsOfEternityII_Data/override"),
        ensure_dirs: &[Loc::game("PillarsOfEternityII_Data/override")],
        installers: inst::pillarsofeternity2,
        subdir: Some(hooks::own_folder),
        setup: Some(hooks::pillars2_setup),
        environment: &[("SteamAPPId", "560130")],
        support: Basic("the load order page isn't ported; the game's own mod manager sets the order"),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "prisonarchitect",
        name: "Prison Architect",
        domain: "prisonarchitect",
        steam: &["233450"],
        required_files: &["Prison Architect64.exe"],
        executables: &["Prison Architect64.exe"],
        mod_path: Loc::local_app_data("Introversion/Prison Architect/mods"),
        ensure_dirs: &[Loc::local_app_data("Introversion/Prison Architect/mods")],
        linux: Some(LinuxBuild {
            mod_path: Some(Loc::home(".Prison Architect/mods")),
            ..LinuxBuild::new("PrisonArchitect", &["PrisonArchitect"])
        }),
        launcher: STEAM,
        environment: &[("SteamAPPId", "233450")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "residentevil22019",
        name: "Resident Evil 2 (2019)",
        domain: "residentevil22019",
        steam: &["883710", "895950"],
        required_files: &["re2.exe", "re_chunk_000.pak"],
        executables: &["re2.exe"],
        installers: inst::re_engine,
        environment: &[("SteamAPPId", "883710")],
        support: Basic("the game only loads loose files once its .pak is invalidated, which upstream does with QuickBMS"),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "residentevil32020",
        name: "Resident Evil 3 (2020)",
        domain: "residentevil32020",
        steam: &["952060"],
        required_files: &["re3.exe", "re_chunk_000.pak"],
        executables: &["re3.exe"],
        installers: inst::re_engine,
        environment: &[("SteamAPPId", "952060")],
        support: Basic("the game only loads loose files once its .pak is invalidated, which upstream does with QuickBMS"),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "rimworld",
        name: "RimWorld",
        domain: "rimworld",
        steam: &["294100"],
        required_files: &["RimWorldWin64.exe"],
        executables: &["RimWorldWin64.exe"],
        mod_path: Loc::game("Mods"),
        ensure_dirs: &[Loc::game("Mods")],
        installers: inst::rimworld,
        launcher: STEAM,
        environment: &[("SteamAPPId", "294100")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "sekiro",
        name: "Sekiro",
        domain: "sekiro",
        steam: &["814380"],
        required_files: &["sekiro.exe"],
        executables: &["sekiro.exe"],
        mod_path: Loc::game("mods"),
        ensure_dirs: &[Loc::game("mods/parts")],
        installers: inst::sekiro_all,
        setup: Some(hooks::sekiro_setup),
        environment: &[("SteamAPPId", "814380")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "shadowrunreturns",
        name: "Shadowrun Returns",
        domain: "shadowrunreturns",
        steam: &["234650"],
        required_files: &["Shadowrun.exe"],
        executables: &["Shadowrun.exe"],
        mod_path: Loc::game("Shadowrun_Data/StreamingAssets/ContentPacks"),
        ensure_dirs: &[Loc::game("Shadowrun_Data/StreamingAssets/ContentPacks")],
        installers: inst::shadowrunreturns,
        subdir: Some(hooks::own_folder),
        tools: SHADOWRUN_TOOLS,
        environment: &[("SteamAPPId", "234650")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "starbound",
        name: "Starbound",
        domain: "starbound",
        steam: &["211820"],
        required_files: &["assets/packed.pak", "assets/user/songs/12 Days Of Christmas.abc"],
        executables: &["win64/starbound.exe"],
        mod_path: Loc::game("mods"),
        ensure_dirs: &[Loc::game("mods")],
        environment: &[("SteamAPPId", "211820")],
        linux: Some(LinuxBuild::new("linux/run-client.sh", &["assets/packed.pak", "linux/run-client.sh"])),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "stardewvalley",
        name: "Stardew Valley",
        domain: "stardewvalley",
        steam: &["413150"],
        gog: &["1453375253"],
        required_files: &["Stardew Valley.exe"],
        executables: &["Stardew Valley.exe"],
        mod_path: Loc::game("Mods"),
        ensure_dirs: &[Loc::game("Mods")],
        installers: stardewvalley::installers,
        mod_types: stardewvalley::mod_types,
        tools: stardewvalley::TOOLS,
        setup: Some(stardewvalley::setup),
        linux: Some(LinuxBuild::new("StardewValley", &["StardewValley"])),
        version: Some(stardewvalley::version),
        environment: &[("SteamAPPId", "413150")],
        support: Basic(
            "no SMAPI download from the notice, configuration mod sync, SMAPI.io compatibility column or SMAPI log \
             viewer; the installers and mod types are complete",
        ),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "stateofdecay",
        name: "State of Decay",
        domain: "stateofdecay",
        steam: &["241540", "329430"],
        required_files: &["StateOfDecay.exe"],
        executables: &["StateOfDecay.exe"],
        mod_path: Loc::game("game"),
        installers: inst::stateofdecay,
        environment: &[("SteamAPPId", "241540")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "subnautica",
        name: "Subnautica",
        domain: "subnautica",
        steam: &["264710"],
        epic: &["Jaguar"],
        required_files: &["Subnautica.exe"],
        executables: &["Subnautica.exe"],
        mod_path: Loc::game("BepInEx/plugins"),
        mod_dir: Some(super::subnautica::mod_dir),
        ensure_dirs: &[Loc::game("QMods"), Loc::game("BepInEx/plugins")],
        installers: super::subnautica::installers,
        mod_types: super::subnautica::mod_types,
        launcher: EPIC_STEAM,
        setup: Some(super::subnautica::setup),
        after_deploy: Some(super::subnautica::after_deploy),
        version: Some(super::subnautica::version),
        environment: &[("SteamAPPId", "264710")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "subnauticabelowzero",
        name: "Subnautica: Below Zero",
        domain: "subnauticabelowzero",
        steam: &["848450"],
        epic: &["foxglove"],
        required_files: &["SubnauticaZero.exe"],
        executables: &["SubnauticaZero.exe"],
        mod_path: Loc::game("BepInEx/plugins"),
        ensure_dirs: &[Loc::game("QMods"), Loc::game("BepInEx/plugins")],
        installers: super::subnautica::installers,
        mod_types: super::subnautica::mod_types_bz,
        launcher: EPIC_STEAM,
        setup: Some(super::subnautica::setup_bz),
        after_deploy: Some(super::subnautica::after_deploy_bz),
        version: Some(super::subnautica::version_bz),
        environment: &[("SteamAPPId", "848450")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "survivingmars",
        name: "Surviving Mars",
        domain: "survivingmars",
        steam: &["464920"],
        gog: &["2129244347"],
        epic: &["Ovenbird"],
        required_files: &["Packs/Cubemaps.hpk"],
        executables: &["MarsSteam.exe", "MarsGOG.exe", "MarsEpic.exe"],
        mod_path: Loc::app_data("Surviving Mars/mods"),
        ensure_dirs: &[Loc::app_data("Surviving Mars/mods")],
        installers: inst::survivingmars,
        environment: &[("SteamAPPId", "464920")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "teamfortress2",
        name: "Team Fortress 2",
        domain: "teamfortress2",
        steam: &["440"],
        required_files: &["tf/gameinfo.txt"],
        executables: &["tf_win64.exe"],
        mod_path: Loc::game("tf/custom"),
        ensure_dirs: &[Loc::game("tf/custom")],
        installers: inst::teamfortress2,
        tools: TF2_TOOLS,
        environment: &[("SteamAPPId", "440")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "teso",
        name: "The Elder Scrolls Online",
        domain: "elderscrollsonline",
        steam: &["306130"],
        find: Some(hooks::find_teso),
        executables: &["Bethesda.net_Launcher.exe"],
        mod_path: Loc::documents("Elder Scrolls Online/live/Addons"),
        ensure_dirs: &[Loc::documents("Elder Scrolls Online/live/Addons")],
        environment: &[("SteamAPPId", "306130")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "thesims3",
        name: "The Sims 3",
        domain: "thesims3",
        steam: &["47890"],
        find: Some(hooks::find_thesims3),
        required_files: &["game/bin/TS3.exe"],
        executables: &["game/bin/TS3.exe"],
        mod_path: Loc::documents("Electronic Arts/The Sims 3/Mods/Packages"),
        ensure_dirs: &[Loc::documents("Electronic Arts/The Sims 3/Mods/Packages")],
        setup: Some(hooks::thesims3_setup),
        environment: &[("SteamAPPId", "47890")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "thesims4",
        name: "The Sims 4",
        domain: "thesims4",
        find: Some(hooks::find_thesims4),
        required_files: &["game/bin/TS4_x64.exe"],
        executables: &["game/bin/TS4_x64.exe"],
        mod_dir: Some(hooks::thesims4_mod_dir),
        installers: sims4_installers,
        mod_types: hooks::thesims4_types,
        tools: SIMS4_TOOLS,
        setup: Some(hooks::thesims4_setup),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "torchlight2",
        name: "Torchlight II",
        domain: "torchlight2",
        steam: &["200710"],
        gog: &["1958228073"],
        find: Some(hooks::find_torchlight2),
        required_files: &["Torchlight2.exe", "ModLauncher.exe"],
        executables: &["ModLauncher.exe"],
        mod_path: Loc::documents("My Games/runic games/torchlight 2/mods"),
        ensure_dirs: &[Loc::documents("My Games/runic games/torchlight 2/mods")],
        installers: inst::torchlight2,
        launcher: STEAM,
        environment: &[("SteamAPPId", "200710")],
        linux: Some(LinuxBuild::new("ModLauncher.bin.x86", &["Torchlight2.bin.x86", "ModLauncher.bin.x86"])),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "totalwarthreekingdoms",
        name: "Total War: Three Kingdoms",
        domain: "totalwarthreekingdoms",
        steam: &["779340"],
        gog: &["1717887914"],
        epic: &["769f2fee68e9477180da900ccccbbcf0"],
        required_files: &["Three_Kingdoms.exe"],
        executables: &["Launcher.exe", "Three_Kingdoms.exe"],
        mod_path: Loc::game("data"),
        installers: inst::totalwarthreekingdoms,
        tools: TW3K_TOOLS,
        launcher: EPIC_STEAM,
        environment: &[("SteamAPPId", "779340")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "untitledgoosegame",
        name: "Untitled Goose Game",
        domain: "untitledgoosegame",
        epic: &["Flour"],
        required_files: &["Untitled.exe", "UnityPlayer.dll"],
        executables: &["Untitled.exe"],
        mod_path: Loc::game("BepInEx/plugins"),
        ensure_dirs: &[Loc::game("BepInEx/plugins"), Loc::game("BepInEx/patchers")],
        installers: goose_installers,
        mod_types: modtypes::bepinex_mod_types,
        launcher: EPIC,
        setup: Some(hooks::untitledgoose_setup),
        support: Basic("BepInEx installs as a mod but isn't downloaded automatically"),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "vampirebloodlines",
        name: "Vampire: The Masquerade Bloodlines",
        domain: "vampirebloodlines",
        steam: &["2600"],
        gog: &["1207659240"],
        required_files: &["Vampire.exe"],
        executables: &["Vampire.exe"],
        mod_path: Loc::game("Vampire"),
        ensure_dirs: &[Loc::game("Vampire"), Loc::game("Unofficial_Patch")],
        installers: inst::vampirebloodlines,
        mod_types: hooks::vtmb_types,
        launcher: STEAM,
        version: Some(hooks::vtmb_version),
        environment: &[("SteamAPPId", "2600")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "warthunder",
        name: "War Thunder",
        domain: "warthunder",
        steam: &["236390"],
        required_files: &["aces.vromfs.bin"],
        executables: &["win64/aces.exe"],
        mod_path: Loc::game("UserSkins"),
        ensure_dirs: &[Loc::game("UserSkins"), Loc::game("sound/mod")],
        mod_types: hooks::warthunder_types,
        setup: Some(hooks::warthunder_setup),
        environment: &[("SteamAPPId", "236390")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "witcher",
        name: "The Witcher",
        domain: "witcher",
        steam: &["20900"],
        find: Some(hooks::find_witcher),
        required_files: &["system/witcher.exe"],
        executables: &["system/witcher.exe"],
        mod_path: Loc::game("Data/Override"),
        ensure_dirs: &[Loc::game("Data/Override")],
        mod_types: hooks::witcher_types,
        environment: &[("SteamAPPId", "20900")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "witcher2",
        name: "The Witcher 2",
        domain: "witcher2",
        steam: &["20920"],
        find: Some(hooks::find_witcher2),
        required_files: &["bin/witcher2.exe", "bin/userContentManager.exe"],
        executables: &["bin/witcher2.exe"],
        mod_path: Loc::game("CookedPC"),
        ensure_dirs: &[Loc::game("CookedPC")],
        installers: inst::witcher2,
        mod_types: hooks::witcher2_types,
        environment: &[("SteamAPPId", "20920")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "wolcenlordsofmayhem",
        name: "Wolcen: Lords Of Mayhem",
        domain: "wolcenlordsofmayhem",
        steam: &["424370"],
        required_files: &["win_x64/Wolcen.exe"],
        executables: &["win_x64/Wolcen.exe"],
        mod_path: Loc::game("Game"),
        ensure_dirs: &[Loc::game("Mods")],
        installers: inst::wolcen,
        environment: &[("SteamAPPId", "424370")],
        support: Basic("XML files two mods both change aren't merged, as upstream does: the later mod wins"),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "worldoftanks",
        name: "World Of Tanks",
        domain: "worldoftanks",
        find: Some(hooks::find_worldoftanks),
        required_files: &["WorldOfTanks.exe", "version.xml"],
        executables: &["WorldOfTanks.exe"],
        mod_dir: Some(hooks::worldoftanks_mod_dir),
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "x4foundations",
        name: "X4: Foundations",
        domain: "x4foundations",
        steam: &["392160"],
        gog: &["1395669635"],
        required_files: &["X4.exe"],
        executables: &["X4.exe"],
        mod_path: Loc::game("extensions"),
        ensure_dirs: &[Loc::game("extensions")],
        installers: inst::x4foundations,
        mod_types: inst::x4foundations_types,
        environment: &[("SteamAPPId", "392160")],
        ..GameDef::DEFAULT
    },
    GameDef {
        id: "xrebirth",
        name: "X Rebirth",
        domain: "xrebirth",
        steam: &["2870"],
        required_files: &["XRebirth.exe"],
        executables: &["XRebirth.exe"],
        mod_path: Loc::game("extensions"),
        installers: inst::xrebirth,
        ..GameDef::DEFAULT
    },
];

/// The table entry for a game id.
pub fn find(id: &str) -> Option<&'static GameDef> {
    GAMES.iter().find(|d| d.id == id)
}
