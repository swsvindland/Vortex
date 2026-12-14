//! Plugins (`.esp`, `.esm`, `.esl`) after a deployment: the core of upstream's
//! `gamebryo_plugin_management`. The game's own files (plugins.txt, and
//! loadorder.txt where the game uses one) are read and written with LOOT's
//! libloadorder, which knows every Bethesda game's format, its location under
//! `%LOCALAPPDATA%`, and the plugins the game always loads. They are the
//! state: each profile keeps its own copy (see `GameSupport::profile_files`).
//!
//! After every deploy, in upstream's order:
//! 1. Plugins seen for the first time: a mod's only plugin is activated, a
//!    mod with several gets a notice instead (upstream `onModEnabled`).
//! 2. Collections installed since the last deploy: every plugin of their mods
//!    is activated unless the curator listed it as disabled, and their LOOT
//!    rules go into the userlist (`collections/util/gameSupport/gamebryo.tsx`).
//! 3. LOOT sorts the plugins (upstream autosort, on by default; a
//!    collection's last deploy always sorts).
//!
//! Not ported yet: the plugins page, ghosting, per-profile LOOT rules.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use loadorder::GameSettings;

use super::LootGame;
use super::loot::{self, LootFiles};
use crate::engine::Level;
use crate::games::{DeployContext, PostDeploy};

pub fn is_plugin(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".esp", ".esm", ".esl"].iter().any(|ext| lower.ends_with(ext))
}

/// Plugin files at the top of a staging folder.
fn plugins_in(staging: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(staging) else { return Vec::new() };
    let mut out: Vec<String> = rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| is_plugin(n))
        .collect();
    out.sort();
    out
}

/// The plugins of each enabled mod that deploys into the Data folder (the
/// default mod type), by mod name, in deployment order.
pub fn mod_plugins(ctx: &DeployContext) -> Vec<(String, Vec<String>)> {
    ctx.mods
        .iter()
        .filter(|m| m.mod_type.is_empty())
        .map(|m| (m.name.to_string(), plugins_in(m.staging)))
        .filter(|(_, p)| !p.is_empty())
        .collect()
}

/// Names listed in the game's plugin list files before this deployment,
/// active or not (lowercased).
fn listed_before(settings: &GameSettings) -> BTreeSet<String> {
    let mut files = vec![settings.active_plugins_file().clone()];
    files.extend(settings.load_order_file().cloned());
    let mut out = BTreeSet::new();
    for f in files {
        // Windows-1252 at worst; names are ASCII in practice, and a stray
        // byte only means a plugin is treated as new.
        let Ok(bytes) = fs::read(&f) else { continue };
        for line in String::from_utf8_lossy(&bytes).lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            out.insert(line.trim_start_matches('*').to_lowercase());
        }
    }
    out
}

/// libloadorder's settings for the game: its plugin list under
/// `%LOCALAPPDATA%` (the store variant's folder for GOG and Epic installs),
/// or in `local` when given.
pub fn settings(game: loadorder::GameId, game_dir: &Path, local: Option<&Path>) -> Result<GameSettings> {
    let fallback = super::local_override();
    match local.or(fallback.as_deref()) {
        Some(local) => GameSettings::with_local_path(game, game_dir, local),
        None => GameSettings::new(game, game_dir),
    }
    .context("locating the game's plugin list")
}

/// The game's plugin list file (a profile file).
pub fn plugin_list_file(game: loadorder::GameId, game_dir: &Path) -> Option<PathBuf> {
    settings(game, game_dir, None).ok().map(|s| s.active_plugins_file().clone())
}

/// One row of the plugins page (upstream `PluginList.tsx`).
#[derive(Debug, Clone, PartialEq)]
pub struct PluginRow {
    pub name: String,
    pub enabled: bool,
    /// Loaded by the game no matter what (its own masters, Creation Club
    /// content): no toggle, as upstream.
    pub native: bool,
    pub master: bool,
    pub light: bool,
    /// The load order index the game gives it: `0A`, or `FE 003` for a
    /// light plugin. Only for enabled plugins.
    pub index: Option<String>,
    /// The mod the plugin comes from.
    pub mod_name: Option<String>,
}

/// Every installed plugin in load order, as the game will load them.
/// `providers` maps lowercased plugin names to the mod they come from.
pub fn list(lg: &LootGame, game_dir: &Path, local: Option<&Path>, providers: &BTreeMap<String, String>) -> Result<Vec<PluginRow>> {
    let settings = settings(lg.load_order_id, game_dir, local)?;
    let data = settings.plugins_directory();
    let natives: HashSet<String> = settings.implicitly_active_plugins().iter().map(|n| n.to_lowercase()).collect();
    let mut lo = settings.into_load_order();
    lo.load().context("reading the plugin list")?;
    let esp_id = lg.load_order_id.to_esplugin_id();
    let (mut full, mut light) = (0u32, 0u32);
    let mut rows = Vec::new();
    for name in lo.plugin_names() {
        let mut header = esplugin::Plugin::new(esp_id, &data.join(name));
        let parsed = header.parse_file(esplugin::ParseOptions::header_only()).is_ok();
        let lower = name.to_lowercase();
        let is_light = parsed && header.is_light_plugin();
        let is_master = parsed && header.is_master_file();
        let enabled = lo.is_active(name);
        let index = enabled.then(|| {
            if is_light {
                light += 1;
                format!("FE {:03X}", light - 1)
            } else {
                full += 1;
                format!("{:02X}", full - 1)
            }
        });
        rows.push(PluginRow {
            name: name.to_string(),
            enabled,
            native: natives.contains(&lower),
            master: is_master,
            light: is_light,
            index,
            mod_name: providers.get(&lower).cloned(),
        });
    }
    Ok(rows)
}

/// Turn plugins on or off in the game's plugin list.
pub fn set_enabled(lg: &LootGame, game_dir: &Path, local: Option<&Path>, names: &[String], enabled: bool) -> Result<()> {
    let settings = settings(lg.load_order_id, game_dir, local)?;
    let plugins_file = settings.active_plugins_file().clone();
    let mut lo = settings.into_load_order();
    lo.load().context("reading the plugin list")?;
    for name in names {
        if enabled { lo.activate(name) } else { lo.deactivate(name) }.with_context(|| name.clone())?;
    }
    if let Some(dir) = plugins_file.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    lo.save().with_context(|| format!("writing {}", plugins_file.display()))
}

/// Which mod each plugin comes from (lowercased plugin name → mod name).
pub fn providers<'a>(mods: impl IntoIterator<Item = (&'a str, &'a Path)>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, staging) in mods {
        for p in plugins_in(staging) {
            out.insert(p.to_lowercase(), name.to_string());
        }
    }
    out
}

pub fn after_deploy(lg: &LootGame, ctx: &DeployContext) -> Result<PostDeploy> {
    let mut out = PostDeploy::default();
    let settings = settings(lg.load_order_id, ctx.game_dir, ctx.plugin_list_dir)?;
    let known = listed_before(&settings);
    let plugins_file = settings.active_plugins_file().clone();
    let mut lo = settings.into_load_order();
    lo.load().context("reading the plugin list")?;

    // Plugins a collection's setup decides about.
    let set_up: Vec<(Vec<String>, &crate::games::PendingPluginSetup)> =
        ctx.plugin_setups.iter().map(|s| (s.members.iter().flat_map(|m| plugins_in(m)).collect(), s)).collect();
    let covered: HashSet<String> = set_up.iter().flat_map(|(p, _)| p.iter().map(|n| n.to_lowercase())).collect();

    // 1. New plugins.
    for (mod_name, plugins) in mod_plugins(ctx) {
        let new: Vec<&String> = plugins
            .iter()
            .filter(|p| !known.contains(&p.to_lowercase()) && !covered.contains(&p.to_lowercase()))
            .filter(|p| lo.index_of(p).is_some())
            .collect();
        if new.is_empty() {
            continue;
        }
        if plugins.len() == 1 {
            for p in new {
                if !lo.is_active(p)
                    && let Err(e) = lo.activate(p)
                {
                    out.warnings.push(format!("{p}: not activated: {e}"));
                }
            }
        } else if ctx.run_tools {
            // Deploys between collection phases stay quiet: the collection
            // decides about its plugins at the end (upstream enables all of
            // them during a collection install and drops these notices).
            out.notices.push((
                Level::Info,
                format!(
                    "The mod \"{mod_name}\" contains multiple plugins ({}). None were enabled: \
                     choose the ones you want in the game's plugin list.",
                    plugins.join(", ")
                ),
            ));
        }
    }

    // 2. Collections: their plugins on or off.
    for (plugins, s) in &set_up {
        let listed: BTreeMap<String, Option<bool>> = s
            .setup
            .plugins
            .iter()
            .flatten()
            .map(|p| (p.name.to_lowercase(), p.enabled))
            .collect();
        for p in plugins {
            if lo.index_of(p).is_none() {
                continue;
            }
            let enable = listed.get(&p.to_lowercase()).copied().flatten() != Some(false);
            let result = match (enable, lo.is_active(p)) {
                (true, false) => lo.activate(p),
                (false, true) => lo.deactivate(p),
                _ => Ok(()),
            };
            if let Err(e) = result {
                out.warnings.push(format!("{}: {p}: not {}: {e}", s.slug, if enable { "activated" } else { "deactivated" }));
            }
        }
    }

    if let Some(dir) = plugins_file.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    lo.save().with_context(|| format!("writing {}", plugins_file.display()))?;
    drop(lo);

    // 3. LOOT: the collections' rules, then the sort.
    let rules: Vec<_> = set_up
        .iter()
        .filter(|(_, s)| !s.skip_rules)
        .filter_map(|(_, s)| s.setup.rules.as_ref().map(|r| (s.slug.as_str(), r)))
        .collect();
    let sort = ctx.run_tools && (ctx.sort_plugins || !ctx.plugin_setups.is_empty());
    if rules.is_empty() && !sort {
        return Ok(out);
    }
    let files = LootFiles::new(ctx.game_data, ctx.app_data);
    let mut game = loot::open(lg.game_type, ctx.game_dir, ctx.plugin_list_dir)?;
    for (slug, r) in rules {
        if let Err(e) = loot::merge_rules(&game, &files.userlist, r) {
            out.warnings.push(format!("{slug}: plugin rules not applied: {e:#}"));
        }
    }
    if sort {
        match loot::sort(&mut game, &files, lg.main_master) {
            Ok(sorted) if sorted.changed => out.notices.push((Level::Success, "LOOT sorting successful".into())),
            Ok(_) => {}
            Err(e) => {
                let text = format!("Plugins not sorted: {e:#}");
                out.notices.push((Level::Warning, text.clone()));
                out.warnings.push(text);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::collections::types::{CollectionPlugin, LootRef, PluginRule, PluginRules, PluginSetup};
    use crate::games::{DeployedMod, PendingPluginSetup};

    pub(crate) const SKYRIM: LootGame = LootGame {
        game_type: libloot::GameType::SkyrimSE,
        load_order_id: loadorder::GameId::SkyrimSE,
        masterlist_repo: "skyrimse",
        main_master: "Skyrim.esm",
    };

    /// A plugin file with a valid TES4 header (enough for libloadorder and LOOT).
    pub(crate) fn plugin(path: &Path, master: bool) {
        // TES4 record: type, data size, flags, form id, vc info, version, unknown;
        // then a HEDR subrecord (version, record count, next object id).
        let mut data = Vec::new();
        data.extend_from_slice(b"TES4");
        data.extend_from_slice(&18u32.to_le_bytes());
        data.extend_from_slice(&(if master { 1u32 } else { 0 }).to_le_bytes());
        data.extend_from_slice(&[0u8; 12]);
        data.extend_from_slice(b"HEDR");
        data.extend_from_slice(&12u16.to_le_bytes());
        data.extend_from_slice(&1.7f32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&0x800u32.to_le_bytes());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    struct Fixture {
        tmp: tempfile::TempDir,
    }

    impl Fixture {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            let f = Fixture { tmp };
            fs::create_dir_all(f.local()).unwrap();
            fs::create_dir_all(f.data()).unwrap();
            fs::create_dir_all(f.game()).unwrap();
            fs::write(f.game().join("SkyrimSE.exe"), b"").unwrap();
            plugin(&f.game().join("Data/Skyrim.esm"), true);
            f
        }
        fn game(&self) -> PathBuf {
            self.tmp.path().join("game")
        }
        fn local(&self) -> PathBuf {
            self.tmp.path().join("local")
        }
        fn data(&self) -> PathBuf {
            self.tmp.path().join("data")
        }
        fn staging(&self, m: &str) -> PathBuf {
            self.tmp.path().join("staging").join(m)
        }
        /// Mod `m` with these plugins, staged and deployed.
        fn add(&self, m: &str, plugins: &[&str]) {
            for p in plugins {
                plugin(&self.staging(m).join(p), false);
                plugin(&self.game().join("Data").join(p), false);
            }
        }
        fn plugins_txt(&self) -> String {
            fs::read_to_string(self.local().join("Plugins.txt")).unwrap_or_default()
        }
        fn run(&self, mods: &[&str], setups: &[PendingPluginSetup], sort: bool) -> PostDeploy {
            let dirs: Vec<PathBuf> = mods.iter().map(|m| self.staging(m)).collect();
            let deployed: Vec<DeployedMod> =
                mods.iter().zip(&dirs).map(|(m, d)| DeployedMod { id: m, name: m, mod_type: "", staging: d }).collect();
            let (game, data, local) = (self.game(), self.data(), self.local());
            let ctx = DeployContext {
                plugin_setups: setups,
                sort_plugins: sort,
                plugin_list_dir: Some(&local),
                ..DeployContext::simple(&game, &deployed, &data)
            };
            after_deploy(&SKYRIM, &ctx).unwrap()
        }
    }

    #[test]
    fn a_mods_only_plugin_is_activated_and_kept_in_order() {
        let f = Fixture::new();
        f.add("a", &["A.esp"]);
        f.add("b", &["B.esp"]);
        // The user had B listed but inactive.
        fs::write(f.local().join("Plugins.txt"), "B.esp\n").unwrap();

        let out = f.run(&["a", "b"], &[], false);
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        let text = f.plugins_txt();
        // B stays inactive (the user's choice), A is new and active.
        assert!(text.lines().any(|l| l == "B.esp"), "{text}");
        assert!(text.lines().any(|l| l == "*A.esp"), "{text}");

        // The mod providing A is disabled: its file is gone, and so is its entry.
        fs::remove_file(f.game().join("Data/A.esp")).unwrap();
        f.run(&["b"], &[], false);
        let text = f.plugins_txt();
        assert!(!text.contains("A.esp"), "{text}");
        assert!(text.lines().any(|l| l == "B.esp"), "{text}");
    }

    #[test]
    fn a_mod_with_several_plugins_asks_instead() {
        let f = Fixture::new();
        f.add("multi", &["One.esp", "Two.esp"]);
        let out = f.run(&["multi"], &[], false);
        assert_eq!(out.notices.len(), 1, "{:?}", out.notices);
        assert!(out.notices[0].1.contains("One.esp, Two.esp"));
        let text = f.plugins_txt();
        assert!(text.lines().any(|l| l == "One.esp") && text.lines().any(|l| l == "Two.esp"), "{text}");
        // Seen once: no second notice.
        assert!(f.run(&["multi"], &[], false).notices.is_empty());
    }

    fn setup(f: &Fixture, mods: &[&str], plugins: Option<Vec<CollectionPlugin>>, rules: Option<PluginRules>) -> PendingPluginSetup {
        PendingPluginSetup {
            slug: "coll".into(),
            setup: PluginSetup { plugins, rules },
            skip_rules: false,
            members: mods.iter().map(|m| f.staging(m)).collect(),
        }
    }

    #[test]
    fn a_collection_sets_its_plugins_and_rules_then_loot_sorts() {
        let f = Fixture::new();
        f.add("multi", &["One.esp", "Two.esp"]);
        f.add("c", &["C.esp"]);
        // C was on before the collection; its curator has it off.
        fs::write(f.local().join("Plugins.txt"), "*C.esp\n").unwrap();
        let s = setup(
            &f,
            &["multi", "c"],
            Some(vec![CollectionPlugin { name: "c.esp".into(), enabled: Some(false) }]),
            Some(PluginRules {
                plugins: vec![PluginRule {
                    name: "One.esp".into(),
                    after: vec![LootRef::Name("Two.esp".into())],
                    ..Default::default()
                }],
                groups: Vec::new(),
            }),
        );
        let out = f.run(&["multi", "c"], &[s], false);
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        // The collection's plugins: no "several plugins" notice for them.
        assert!(out.notices.iter().all(|(_, n)| !n.contains("multiple")), "{:?}", out.notices);

        let lines: Vec<String> = f.plugins_txt().lines().map(String::from).collect();
        assert!(lines.contains(&"*One.esp".into()) && lines.contains(&"*Two.esp".into()), "{lines:?}");
        assert!(lines.contains(&"C.esp".into()), "the curator has C off: {lines:?}");
        // The rule is in the userlist, and the sort followed it.
        let userlist = fs::read_to_string(f.data().join("userlist.yaml")).unwrap();
        assert!(userlist.contains("One.esp") && userlist.contains("Two.esp"), "{userlist}");
        let pos = |n: &str| lines.iter().position(|l| l.trim_start_matches('*') == n).unwrap();
        assert!(pos("Two.esp") < pos("One.esp"), "{lines:?}");
    }

    #[test]
    fn skipped_rules_leave_the_userlist_alone() {
        let f = Fixture::new();
        f.add("a", &["A.esp"]);
        let mut s = setup(
            &f,
            &["a"],
            None,
            Some(PluginRules { plugins: vec![PluginRule { name: "A.esp".into(), group: Some("Late".into()), ..Default::default() }], groups: Vec::new() }),
        );
        s.skip_rules = true;
        let out = f.run(&["a"], &[s], false);
        assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        assert!(!f.data().join("userlist.yaml").exists());
        assert!(f.plugins_txt().lines().any(|l| l == "*A.esp"));
    }

    /// Rules are added, never removed or overwritten: the user's own group stays.
    #[test]
    fn rules_merge_into_the_users_own() {
        let f = Fixture::new();
        f.add("a", &["A.esp"]);
        fs::write(
            f.data().join("userlist.yaml"),
            "groups:\n  - name: Mine\nplugins:\n  - name: A.esp\n    group: Mine\n    after: [ 'Skyrim.esm' ]\n",
        )
        .unwrap();
        let rules = PluginRules {
            plugins: vec![PluginRule {
                name: "A.esp".into(),
                group: Some("Theirs".into()),
                after: vec![LootRef::Name("skyrim.esm".into()), LootRef::Name("Update.esm".into())],
                ..Default::default()
            }],
            groups: vec![crate::collections::types::GroupRule { name: "Theirs".into(), after: vec![LootRef::Name("Mine".into())] }],
        };
        let files = LootFiles::new(&f.data(), &f.data());
        let game = loot::open(SKYRIM.game_type, &f.game(), Some(&f.local())).unwrap();
        assert!(loot::merge_rules(&game, &files.userlist, &rules).unwrap());
        let text = fs::read_to_string(&files.userlist).unwrap();
        assert!(text.contains("group: Mine") || text.contains("group: 'Mine'"), "{text}");
        assert!(text.contains("Update.esm"), "{text}");
        assert_eq!(text.matches("kyrim.esm").count(), 1, "no duplicate rule: {text}");
        assert!(text.contains("Theirs"), "{text}");
        // Nothing new the second time.
        let game = loot::open(SKYRIM.game_type, &f.game(), Some(&f.local())).unwrap();
        assert!(!loot::merge_rules(&game, &files.userlist, &rules).unwrap());
    }
}
