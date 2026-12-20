//! The game extensions' `setup` steps, deploy hooks and computed paths: one
//! function per upstream function, referenced from the table.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::{Notice, UserDirs, join_rel, read_text, registry_value};
use crate::engine::Level;
use crate::games::{DeployContext, ModType, PostDeploy, PurgeContext};

fn warn(text: impl Into<String>) -> Vec<Notice> {
    vec![(Level::Warning, text.into())]
}

/// Files of a mod's staging folder, relative and `/`-separated.
fn staged_files(staging: &Path) -> Vec<String> {
    walkdir::WalkDir::new(staging)
        .min_depth(1)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.path().strip_prefix(staging).ok().map(|p| p.to_string_lossy().replace('\\', "/")))
        .collect()
}

// ---------------------------------------------------------------------------
// Notices about tools a game needs.

/// Dark Souls: DSfix provides the texture override folder mods go into.
pub fn darksouls_setup(game_dir: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    if game_dir.join("DATA").join("dsfix").join("tex_override").is_dir() {
        return Ok(Vec::new());
    }
    Ok(warn("Modding Dark Souls requires a tool called DSfix. Get it from https://www.nexusmods.com/darksouls/mods/19"))
}

fn umm_notice(game: &str) -> Vec<Notice> {
    if super::super::modtypes::umm_installed() {
        return Vec::new();
    }
    warn(format!(
        "You must install Unity Mod Manager to use mods with {game}. Get it from https://www.nexusmods.com/site/mods/21/"
    ))
}

pub fn gardenpaws_setup(_: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    Ok(umm_notice("Garden Paws"))
}

pub fn oxygennotincluded_setup(_: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    Ok(umm_notice("Oxygen Not Included"))
}

pub fn pathfinderkingmaker_setup(_: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    Ok(umm_notice("Pathfinder: Kingmaker"))
}

pub fn dawnofman_setup(_: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    if super::super::modtypes::umm_installed() {
        return Ok(Vec::new());
    }
    Ok(warn(
        "Most Dawn of Man mods require Unity Mod Manager to be installed to run correctly. Once installed, UMM must be \
         used to inject your mods into the game itself. Simpler \"Scenario\" mods can be used without UMM. Get it from \
         https://www.nexusmods.com/site/mods/21/",
    ))
}

pub fn sekiro_setup(game_dir: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    if game_dir.join("dinput8.dll").exists() {
        return Ok(Vec::new());
    }
    Ok(warn(
        "Sekiro requires \"Sekiro Mod Engine\" for mods to install and function correctly. Vortex is able to install Mod \
         Engine automatically (as a mod) but please ensure it is enabled and deployed at all times. Get it from \
         https://www.nexusmods.com/sekiro/mods/6",
    ))
}

pub fn monsterhunterworld_setup(game_dir: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    if ["loader-config.json", "loader.dll"].iter().all(|f| game_dir.join(f).exists()) {
        return Ok(Vec::new());
    }
    Ok(warn(
        "\"Stracker's Loader\" not installed/configured. Monster Hunter: World requires \"Stracker's Loader\" for most \
         mods to install and function correctly. Vortex is able to install Stracker's Loader automatically (as a mod) \
         but please ensure it is enabled and deployed at all times.",
    ))
}

// ---------------------------------------------------------------------------
// Config files a game needs for mods to load.

/// The Sims 3: a `Resource.cfg` that loads packages from `Mods/Packages`.
pub fn thesims3_setup(_: &Path, dirs: &UserDirs) -> Result<Vec<Notice>> {
    let cfg = join_rel(&dirs.documents, "Electronic Arts/The Sims 3/Mods/Resource.cfg");
    if !cfg.exists() {
        fs::create_dir_all(cfg.parent().expect("has parent"))?;
        fs::write(
            &cfg,
            "Priority 500\nPackedFile DCCache/*.dbc\nPackedFile Packages/*.package\nPackedFile Packages/*/*.package\n\
             PackedFile Packages/*/*/*.package\nPackedFile Packages/*/*/*/*.package\nPackedFile Packages/*/*/*/*/*.package\n",
        )
        .with_context(|| format!("writing {}", cfg.display()))?;
    }
    Ok(Vec::new())
}

/// The Sims 4's folder in Documents depends on the game's language.
const SIMS4_LOCALES: &[(&str, &str)] = &[
    ("en_US", "The Sims 4"),
    ("de_DE", "Die Sims 4"),
    ("es_ES", "Los Sims 4"),
    ("fr_FR", "Les\u{a0}Sims\u{a0}4"),
    ("nl_NL", "De Sims 4"),
];
const SIMS4_PRIORITY: u32 = 1337;
const SIMS4_SUB: &str = "Vortex Mods";

/// `Documents\Electronic Arts\<The Sims 4 in the game's language>`.
pub fn sims4_base(dirs: &UserDirs) -> PathBuf {
    let ea = dirs.documents.join("Electronic Arts");
    let locale = registry_value(false, "Software\\Maxis\\The Sims 4", "Locale")
        .and_then(|l| SIMS4_LOCALES.iter().find(|(k, _)| *k == l))
        .or_else(|| SIMS4_LOCALES.iter().find(|(_, folder)| ea.join(folder).is_dir()))
        .unwrap_or(&SIMS4_LOCALES[0]);
    ea.join(locale.1)
}

/// Mods go to `Mods\Vortex Mods` so they stay apart from the user's own.
pub fn thesims4_mod_dir(_: &Path, dirs: &UserDirs) -> PathBuf {
    sims4_base(dirs).join("Mods").join(SIMS4_SUB)
}

/// `Resource.cfg` without a previous Vortex block, plus Vortex's.
pub fn sims4_resource_cfg(existing: Option<&str>) -> String {
    let filtered = match existing {
        None => (1..=6)
            .map(|depth| format!("PackedFile {}*.package", "*/".repeat(depth - 1)))
            .fold("Priority 500".to_string(), |acc, l| format!("{acc}\n{l}")),
        Some(data) => {
            let mut keep = true;
            let mut last_empty = false;
            let mut lines = Vec::new();
            for line in data.split('\n') {
                if line == format!("Priority {SIMS4_PRIORITY}") {
                    keep = false;
                } else if line.starts_with("Priority") {
                    keep = true;
                }
                if !keep {
                    continue;
                }
                if line.is_empty() {
                    if last_empty {
                        continue;
                    }
                    last_empty = true;
                } else {
                    last_empty = false;
                }
                lines.push(line);
            }
            lines.join("\n")
        }
    };
    let ours = (1..=6)
        .map(|depth| format!("PackedFile {SIMS4_SUB}/{}*.package", "*/".repeat(depth - 1)))
        .fold(format!("Priority {SIMS4_PRIORITY}"), |acc, l| format!("{acc}\n{l}"));
    format!("{filtered}\n\n{ours}")
}

/// Script mods on, mods not disabled, in `Options.ini`'s `[options]`.
pub fn sims4_enable_mods(ini: &str) -> Option<String> {
    let wanted = [("scriptmodsenabled", "1"), ("modsdisabled", "0")];
    let mut out = Vec::new();
    let mut in_options = false;
    let mut found = false;
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let flush = |out: &mut Vec<String>, seen: &BTreeSet<&str>| {
        for (k, v) in wanted {
            if !seen.contains(k) {
                out.push(format!("{k} = {v}"));
            }
        }
    };
    for line in ini.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if in_options {
                flush(&mut out, &seen);
            }
            in_options = trimmed.eq_ignore_ascii_case("[options]");
            found |= in_options;
            out.push(line.to_string());
            continue;
        }
        if in_options
            && let Some((key, _)) = trimmed.split_once('=')
            && let Some((k, v)) = wanted.iter().find(|(k, _)| key.trim().eq_ignore_ascii_case(k))
        {
            seen.insert(k);
            out.push(format!("{k} = {v}"));
            continue;
        }
        out.push(line.to_string());
    }
    if in_options {
        flush(&mut out, &seen);
    }
    found.then(|| out.join("\r\n") + "\r\n")
}

pub fn thesims4_setup(_: &Path, dirs: &UserDirs) -> Result<Vec<Notice>> {
    let base = sims4_base(dirs);
    let mods = base.join("Mods");
    fs::create_dir_all(mods.join(SIMS4_SUB))?;
    let cfg = mods.join("Resource.cfg");
    let existing = fs::read_to_string(&cfg).ok();
    fs::write(&cfg, sims4_resource_cfg(existing.as_deref())).with_context(|| format!("writing {}", cfg.display()))?;
    let options = base.join("Options.ini");
    if let Some(updated) = read_text(&options).as_deref().and_then(sims4_enable_mods) {
        fs::write(&options, updated).with_context(|| format!("writing {}", options.display()))?;
    }
    Ok(Vec::new())
}

/// The mixed type (tray items and mods) deploys to the Sims 4 folder.
pub fn thesims4_types() -> Vec<ModType> {
    vec![ModType { id: "sims4mixed", priority: 25, target: |dir| sims4_base(&UserDirs::of(dir)), test: None }]
}

/// War Thunder: mods in `UserSkins`, sound mods enabled in `config.blk`.
pub fn warthunder_setup(game_dir: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    let config = game_dir.join("config.blk");
    let Some(data) = read_text(&config) else { return Ok(Vec::new()) };
    let re = regex::Regex::new(r"(?mR)^sound\{[\s\S]*?\}$").expect("valid regex");
    let sound = "sound{\n  speakerMode:t=\"auto\"\n  fmod_sound_enable:b=yes\n  enable_mod:b=yes\n}";
    let updated = re.replace(&data, regex::NoExpand(sound));
    if updated != data {
        fs::write(&config, updated.as_bytes()).with_context(|| format!("writing {}", config.display()))?;
    }
    Ok(Vec::new())
}

/// No Man's Sky reads mods only once `DISABLEMODS.TXT` is renamed.
pub fn nomanssky_setup(game_dir: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    let banks = game_dir.join("GAMEDATA").join("PCBANKS");
    let disabled = banks.join("DISABLEMODS.TXT");
    if disabled.exists() {
        fs::rename(&disabled, banks.join("ENABLEMODS.TXT")).context("enabling mods (DISABLEMODS.TXT)")?;
    }
    Ok(Vec::new())
}

pub fn nomanssky_types() -> Vec<ModType> {
    vec![
        ModType {
            id: "nomanssky-binaries",
            priority: 90,
            target: |g| g.join("Binaries"),
            test: Some(|ins| ins.iter().any(|i| matches!(i, crate::install::Instruction::Copy { source, .. } if source.to_ascii_lowercase().ends_with(".dll")))),
        },
        ModType {
            id: "nomanssky-deprecated-pak",
            priority: 100,
            target: |g| g.join("GAMEDATA").join("PCBANKS").join("MODS"),
            test: Some(|ins| ins.iter().any(|i| matches!(i, crate::install::Instruction::Copy { source, .. } if source.to_ascii_lowercase().ends_with(".pak")))),
        },
    ]
}

/// Untitled Goose Game: the BepInEx config upstream ships for the game.
pub const GOOSE_BEPINEX_CFG: &str = include_str!("assets/goose-BepInEx.cfg");

pub fn untitledgoose_setup(game_dir: &Path, _: &UserDirs) -> Result<Vec<Notice>> {
    let dest = game_dir.join("BepInEx").join("config").join("BepInEx.cfg");
    if !dest.exists() {
        fs::create_dir_all(dest.parent().expect("has parent"))?;
        fs::write(&dest, GOOSE_BEPINEX_CFG).with_context(|| format!("writing {}", dest.display()))?;
    }
    Ok(Vec::new())
}

/// Pillars of Eternity II reads its mod list from `modconfig.json`.
pub fn pillars2_setup(_: &Path, dirs: &UserDirs) -> Result<Vec<Notice>> {
    let config = join_rel(&dirs.local_low, "Obsidian Entertainment/Pillars of Eternity II/modconfig.json");
    if !config.exists() {
        fs::create_dir_all(config.parent().expect("has parent"))?;
        fs::write(&config, "{\n  \"Entries\": []\n}").with_context(|| format!("writing {}", config.display()))?;
    }
    Ok(Vec::new())
}

/// Neverwinter Nights: Enhanced Edition: other folders the game might use
/// instead of the one Vortex deploys to.
pub fn nwnee_setup(_: &Path, dirs: &UserDirs) -> Result<Vec<Notice>> {
    let re = regex::Regex::new(r"^Neverwinter Nights$|^Neverwinter Nights.[0-9]$").expect("valid regex");
    let Ok(entries) = fs::read_dir(&dirs.documents) else { return Ok(Vec::new()) };
    let candidates: Vec<String> =
        entries.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| re.is_match(n)).collect();
    if candidates.len() < 2 {
        return Ok(Vec::new());
    }
    Ok(warn(format!(
        "Multiple mod paths detected: {}. Vortex will only deploy mods to \"{}\"; rename or remove the others so the \
         game uses the same one, or your mods might not show in the game.",
        candidates.iter().map(|c| format!("\"{}\"", dirs.documents.join(c).display())).collect::<Vec<_>>().join(", "),
        dirs.documents.join("Neverwinter Nights").display()
    )))
}

// ---------------------------------------------------------------------------
// Mod paths that depend on what is installed.

/// Galactic Civilizations III: the Crusade expansion's folder when present.
pub fn galciv3_mod_dir(_: &Path, dirs: &UserDirs) -> PathBuf {
    let crusade = dirs.my_games.join("GC3Crusade");
    if crusade.is_dir() { crusade } else { dirs.my_games.join("GalCiv3") }
}

pub fn galciv3_types() -> Vec<ModType> {
    vec![ModType {
        id: "galciv3crusade",
        priority: 25,
        target: |dir| UserDirs::of(dir).my_games.join("GC3Crusade"),
        // In Proton this is never so, and needn't be: `galciv3_mod_dir` finds the folder.
        test: Some(|_| UserDirs::current().my_games.join("GC3Crusade").is_dir()),
    }]
}

/// World of Tanks: `res_mods\<game version>`.
pub fn worldoftanks_mod_dir(game_dir: &Path, _: &UserDirs) -> PathBuf {
    let version = read_text(&game_dir.join("version.xml")).and_then(|xml| {
        let doc = roxmltree::Document::parse(&xml).ok()?;
        let v = doc.root_element().children().find(|n| n.has_tag_name("version"))?.text()?.to_string();
        let re = regex::Regex::new(r" ?v.([0-9.]*) .*").expect("valid regex");
        Some(re.replace(&v, "$1").trim().to_string())
    });
    match version {
        Some(v) if !v.is_empty() => game_dir.join("res_mods").join(v),
        _ => game_dir.to_path_buf(),
    }
}

/// Vampire: The Masquerade - Bloodlines: the Unofficial Patch's folder,
/// when it is installed.
pub fn vtmb_types() -> Vec<ModType> {
    vec![ModType { id: "vtmb-up-modtype", priority: 25, target: |g| g.join("Unofficial_Patch"), test: None }]
}

/// Upstream's `getGameVersion` for Bloodlines: `version.inf`'s `ExtVersion`.
pub fn vtmb_version(game_dir: &Path) -> Option<String> {
    let text = read_text(&game_dir.join("version.inf"))?;
    let mut section = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            section = t.trim_matches(['[', ']']).to_string();
        } else if section == "Version Info"
            && let Some((k, v)) = t.split_once('=')
            && k.trim() == "ExtVersion"
        {
            return Some(v.trim().to_string());
        }
    }
    None
}

/// The Witcher (1 and 2): user content with a `cook.hash` goes to its own folder.
pub fn witcher_types() -> Vec<ModType> {
    vec![ModType { id: "witcheruser", priority: 25, target: |g| g.join("Data").join("Override"), test: Some(has_cook_hash) }]
}

pub fn witcher2_types() -> Vec<ModType> {
    vec![ModType { id: "witcher2user", priority: 25, target: |g| g.join("UserContent"), test: Some(has_cook_hash) }]
}

fn has_cook_hash(ins: &[crate::install::Instruction]) -> bool {
    ins.iter().any(|i| {
        matches!(i, crate::install::Instruction::Copy { destination, .. } if crate::install::paths::file_name(destination) == "cook.hash")
    })
}

/// War Thunder: sound banks into `sound\mod`.
pub fn warthunder_types() -> Vec<ModType> {
    vec![ModType {
        id: "warthunder-audio-modtype",
        priority: 25,
        target: |g| g.join("sound").join("mod"),
        test: Some(|ins| ins.iter().any(|i| matches!(i, crate::install::Instruction::Copy { source, .. } if source.ends_with(".fsb")))),
    }]
}

// ---------------------------------------------------------------------------
// Games that keep each mod in its own folder.

/// Kingdom Come: Deliverance names a mod's folder after its id without
/// the characters from space to `.` (upstream `transformId`).
pub fn kcd_folder(id: &str) -> String {
    id.chars().filter(|c| !(' '..='.').contains(c)).collect()
}

pub fn kcd_subdir(mod_type: &str, id: &str) -> Option<String> {
    (mod_type.is_empty()).then(|| kcd_folder(id))
}

/// Pillars of Eternity II and Shadowrun Returns: each mod in a folder of its id.
pub fn own_folder(mod_type: &str, id: &str) -> Option<String> {
    (mod_type.is_empty()).then(|| id.to_string())
}

/// Kingdom Come: Deliverance loads the mods listed in `Mods\mod_order.txt`.
/// Upstream writes it from its load order page; here the deploy order
/// decides, and folders the user added by hand stay listed first.
pub fn kcd_after_deploy(ctx: &DeployContext) -> Result<PostDeploy> {
    let mods_dir = ctx.game_dir.join("Mods");
    let managed: Vec<String> = ctx
        .mods
        .iter()
        .filter(|m| m.mod_type.is_empty())
        .filter(|m| {
            staged_files(m.staging).iter().any(|f| {
                let ext = super::ext_lower(f);
                matches!(ext.as_str(), ".pak" | ".cfg" | ".manifest")
            })
        })
        .map(|m| kcd_folder(m.id))
        .collect();
    write_kcd_order(&mods_dir, &managed)?;
    Ok(PostDeploy::default())
}

pub fn write_kcd_order(mods_dir: &Path, managed: &[String]) -> Result<()> {
    let file = mods_dir.join("mod_order.txt");
    let existing = read_text(&file).unwrap_or_default();
    // Manually added mods: listed before, not one of ours, still there.
    let mut order: Vec<String> = existing
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty() && !managed.contains(l) && mods_dir.join(l).is_dir())
        .collect();
    order.extend(managed.iter().cloned());
    fs::create_dir_all(mods_dir)?;
    fs::write(&file, order.join("\n")).with_context(|| format!("writing {}", file.display()))
}

// ---------------------------------------------------------------------------
// Deploy hooks.

/// GreedFall only loads mod files newer than its own: touch what was deployed.
pub fn greedfall_after_deploy(ctx: &DeployContext) -> Result<PostDeploy> {
    let root = ctx.game_dir.join("datalocal");
    let now = std::time::SystemTime::now();
    let mut post = PostDeploy::default();
    for m in ctx.mods.iter().filter(|m| m.mod_type.is_empty()) {
        for rel in staged_files(m.staging) {
            let target = root.join(&rel);
            if let Err(e) = fs::File::options().write(true).open(&target).and_then(|f| f.set_modified(now)) {
                post.warnings.push(format!("Failed to change file access/modified time of {rel}: {e}"));
            }
        }
    }
    Ok(post)
}

/// Divinity: Original Sin 2: new `.pak` mods need enabling in the game.
pub fn dos2_after_deploy(ctx: &DeployContext) -> Result<PostDeploy> {
    let record = ctx.game_data.join("deployed-paks.txt");
    let before: BTreeSet<String> = read_text(&record).unwrap_or_default().lines().map(str::to_string).collect();
    let now: BTreeSet<String> = ctx
        .mods
        .iter()
        .filter(|m| m.mod_type.is_empty())
        .flat_map(|m| staged_files(m.staging))
        .filter(|f| super::ext_lower(f) == ".pak")
        .collect();
    let mut post = PostDeploy::default();
    if now.iter().any(|p| !before.contains(p)) {
        post.notices.push((Level::Info, "Please remember to enable mods in-game".to_string()));
    }
    let _ = fs::create_dir_all(ctx.game_data);
    fs::write(&record, now.into_iter().collect::<Vec<_>>().join("\n"))?;
    Ok(post)
}

// ---------------------------------------------------------------------------
// Dragon Age: Origins: add-ins are registered in `Settings\AddIns.xml`;
// upstream merges each `.dazip` manifest's `AddInItem`s into it.

const EMPTY_ADDINS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<AddInsList></AddInsList>";

fn addins_file(dirs: &UserDirs) -> PathBuf {
    join_rel(&dirs.documents, "BioWare/Dragon Age/Settings/AddIns.xml")
}

/// The `AddInItem` elements of a manifest, as written.
fn addin_items(manifest: &str) -> Vec<(Option<String>, String)> {
    let Ok(doc) = roxmltree::Document::parse(manifest) else { return Vec::new() };
    doc.descendants()
        .filter(|n| n.has_tag_name("AddInItem") && n.parent().is_some_and(|p| p.has_tag_name("AddInsList")))
        .map(|n| (n.attribute("UID").map(str::to_string), manifest[n.range()].to_string()))
        .collect()
}

/// `base` with `items` added to its list (items it lists already are kept once).
pub fn merge_addins(base: &str, items: &[(Option<String>, String)]) -> String {
    let base = if roxmltree::Document::parse(base).is_ok_and(|d| d.root_element().has_tag_name("AddInsList")) { base } else { EMPTY_ADDINS };
    let mut seen: BTreeSet<String> = addin_items(base).into_iter().filter_map(|(uid, _)| uid).collect();
    let mut add = String::new();
    for (uid, xml) in items {
        if let Some(uid) = uid
            && !seen.insert(uid.clone())
        {
            continue;
        }
        add.push_str("\n  ");
        add.push_str(xml);
    }
    if add.is_empty() {
        return base.to_string();
    }
    if let Some(i) = base.rfind("</AddInsList>") {
        return format!("{}{add}\n{}", &base[..i], &base[i..]);
    }
    let re = regex::Regex::new(r"<AddInsList\s*/>").expect("valid regex");
    re.replace(base, format!("<AddInsList>{add}\n</AddInsList>").as_str()).to_string()
}

pub fn dragonage_after_deploy(ctx: &DeployContext) -> Result<PostDeploy> {
    let manifests: Vec<String> = ctx
        .mods
        .iter()
        .filter(|m| m.mod_type == "dazip")
        .flat_map(|m| {
            staged_files(m.staging)
                .into_iter()
                .filter(|f| crate::install::paths::file_name(f).eq_ignore_ascii_case("manifest.xml"))
                .filter_map(|f| read_text(&m.staging.join(f)))
                .collect::<Vec<_>>()
        })
        .collect();
    sync_addins(&addins_file(&UserDirs::of(ctx.game_dir)), &ctx.game_data.join("AddIns.base.xml"), &manifests)?;
    Ok(PostDeploy::default())
}

/// Write the merged list, keeping the user's own file to restore on purge.
pub fn sync_addins(live: &Path, base_copy: &Path, manifests: &[String]) -> Result<()> {
    if manifests.is_empty() && !base_copy.exists() {
        return Ok(());
    }
    if !base_copy.exists() {
        let base = read_text(live).unwrap_or_else(|| EMPTY_ADDINS.to_string());
        fs::create_dir_all(base_copy.parent().expect("has parent"))?;
        fs::write(base_copy, base)?;
    }
    let base = read_text(base_copy).unwrap_or_else(|| EMPTY_ADDINS.to_string());
    let items: Vec<(Option<String>, String)> = manifests.iter().flat_map(|m| addin_items(m)).collect();
    fs::create_dir_all(live.parent().expect("has parent"))?;
    fs::write(live, merge_addins(&base, &items)).with_context(|| format!("writing {}", live.display()))?;
    if manifests.is_empty() {
        fs::remove_file(base_copy)?;
    }
    Ok(())
}

pub fn dragonage_after_purge(ctx: &PurgeContext) -> Result<PostDeploy> {
    restore_addins(&addins_file(&UserDirs::of(ctx.game_dir)), &ctx.game_data.join("AddIns.base.xml"))?;
    Ok(PostDeploy::default())
}

pub fn restore_addins(live: &Path, base_copy: &Path) -> Result<()> {
    if let Some(base) = read_text(base_copy) {
        fs::write(live, base).with_context(|| format!("restoring {}", live.display()))?;
        fs::remove_file(base_copy)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Finding games outside the stores.

fn reg_dir(key: &str, value: &str) -> Option<PathBuf> {
    super::registry_dir(key, value)
}

pub fn find_dragonage() -> Option<PathBuf> {
    reg_dir("Software\\Wow6432Node\\BioWare\\Dragon Age", "Path")
}

pub fn find_dragonage2() -> Option<PathBuf> {
    reg_dir("Software\\Wow6432Node\\BioWare\\Dragon Age 2", "Install Dir")
        .or_else(|| reg_dir("Software\\Wow6432Node\\BioWare\\Dragon Age II", "Install Dir"))
}

pub fn find_thesims3() -> Option<PathBuf> {
    reg_dir("Software\\WOW6432Node\\Sims\\The Sims 3", "Install Dir")
}

pub fn find_thesims4() -> Option<PathBuf> {
    reg_dir("Software\\Maxis\\The Sims 4", "Install Dir")
}

pub fn find_witcher() -> Option<PathBuf> {
    reg_dir("Software\\CD Project Red\\Witcher", "InstallFolder")
        .or_else(|| reg_dir("Software\\WOW6432Node\\CD Project Red\\Witcher", "InstallFolder"))
}

pub fn find_witcher2() -> Option<PathBuf> {
    reg_dir("Software\\CD Project Red\\The Witcher 2", "InstallFolder")
        .or_else(|| reg_dir("Software\\WOW6432Node\\CD Project Red\\The Witcher 2", "InstallFolder"))
}

pub fn find_torchlight2() -> Option<PathBuf> {
    reg_dir("SOFTWARE\\WOW6432Node\\runic games\\torchlight ii", "instdir")
}

pub fn find_teso() -> Option<PathBuf> {
    let base = registry_value(false, "Software\\Wow6432Node\\Zenimax_Online\\Launcher", "InstallPath")?;
    let dir = PathBuf::from(base).join("Launcher");
    dir.is_dir().then_some(dir)
}

pub fn find_nwn() -> Option<PathBuf> {
    reg_dir("Software\\Wow6432Node\\Bioware\\NWN\\Neverwinter", "Location")
}

pub fn find_nwn2() -> Option<PathBuf> {
    reg_dir("Software\\Wow6432Node\\Obsidian\\NWN 2\\Neverwinter", "Location")
        .or_else(|| reg_dir("Software\\Obsidian\\NWN 2\\Neverwinter", "Location"))
}

/// `HKLM\...\Uninstall\Steam App <id>`'s `InstallLocation` (Mount & Blade, NWN:EE).
fn steam_uninstall(id: &str) -> Option<PathBuf> {
    reg_dir(&format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Steam App {id}"), "InstallLocation")
}

pub fn find_mountandblade() -> Option<PathBuf> {
    steam_uninstall("22100")
}

pub fn find_mbwarband() -> Option<PathBuf> {
    steam_uninstall("48700")
}

pub fn find_mbwithfireandsword() -> Option<PathBuf> {
    steam_uninstall("48720")
}

pub fn find_monsterhunterworld() -> Option<PathBuf> {
    steam_uninstall("582010")
}

pub fn find_nwnee() -> Option<PathBuf> {
    steam_uninstall("704450")
}

/// World of Tanks: the Wargaming launcher lists the game under its key.
pub fn find_worldoftanks() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Wargaming.net\\Launcher\\Apps\\wot").ok()?;
        let (_, value) = key.enum_values().filter_map(|v| v.ok()).next()?;
        let path = PathBuf::from(value.to_string());
        path.is_dir().then_some(path)
    }
    #[cfg(not(windows))]
    None
}

/// Daggerfall Unity writes where it runs from into its environment log.
pub fn find_daggerfallunity() -> Option<PathBuf> {
    let log = join_rel(&UserDirs::current().local_low, "Daggerfall Workshop/Daggerfall Unity/DFTFU_Environment.log");
    let text = read_text(&log)?;
    // `CommandLine | "C:\Games\DFU\DaggerfallUnity.exe"`
    let line = text.lines().find(|l| l.contains("DaggerfallUnity.exe"))?;
    let path = line.get("CommandLine | ".len()..)?.trim().replace('"', "");
    let dir = Path::new(&path).parent()?.to_path_buf();
    dir.is_dir().then_some(dir)
}
