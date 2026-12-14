//! LOOT: sorting plugins with the masterlist, the prelude and the user's own
//! rules (upstream `gamebryo_plugin_management/autosort.ts`, which drives the
//! same library through its Node binding), and taking in the rules a
//! collection brings (`collections/util/gameSupport/gamebryo.tsx` `parser`).
//!
//! The files are laid out as upstream lays them out in its own data folder,
//! but in Vortex RS's, so nothing here touches Vortex's or LOOT's files.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use libloot::metadata::{File, Group, PluginMetadata};
use libloot::{EvalMode, Game, GameType, MetadataWriteOptions};

use crate::collections::types::{LootRef, PluginRules};

/// The masterlist branch (upstream `LOOT_LIST_REVISION`), the one matching
/// this libloot version.
pub const LIST_REVISION: &str = "v0.29";

pub fn masterlist_url(repo: &str) -> String {
    format!("https://raw.githubusercontent.com/loot/{repo}/{LIST_REVISION}/masterlist.yaml")
}

pub fn prelude_url() -> String {
    format!("https://raw.githubusercontent.com/loot/prelude/{LIST_REVISION}/prelude.yaml")
}

/// Where the LOOT metadata files of one game are kept.
#[derive(Debug, Clone)]
pub struct LootFiles {
    pub masterlist: PathBuf,
    pub prelude: PathBuf,
    pub userlist: PathBuf,
}

impl LootFiles {
    /// Upstream `metadataLists.ts`: `<game>/masterlist/masterlist.yaml`,
    /// `<game>/userlist.yaml` and `loot_prelude/prelude.yaml`.
    pub fn new(game_data: &Path, app_data: &Path) -> Self {
        LootFiles {
            masterlist: game_data.join("masterlist").join("masterlist.yaml"),
            prelude: app_data.join("loot_prelude").join("prelude.yaml"),
            userlist: game_data.join("userlist.yaml"),
        }
    }
}

/// A LOOT handle on a game install. `local` overrides where the plugin list
/// lives (tests); otherwise libloot finds it under `%LOCALAPPDATA%`.
pub fn open(game_type: GameType, game_dir: &Path, local: Option<&Path>) -> Result<Game> {
    let fallback = super::local_override();
    let game = match local.or(fallback.as_deref()) {
        Some(local) => Game::with_local_path(game_type, game_dir, local),
        None => Game::new(game_type, game_dir),
    };
    game.map_err(anyhow::Error::new).context("opening the game for LOOT")
}

fn load_metadata(game: &Game, files: &LootFiles) -> Result<()> {
    let db = game.database();
    let mut db = db.write().map_err(|_| anyhow!("LOOT's database lock is poisoned"))?;
    if files.masterlist.is_file() {
        let loaded = if files.prelude.is_file() {
            db.load_masterlist_with_prelude(&files.masterlist, &files.prelude)
        } else {
            db.load_masterlist(&files.masterlist)
        };
        loaded.map_err(anyhow::Error::new).with_context(|| format!("reading {}", files.masterlist.display()))?;
    }
    if files.userlist.is_file() {
        db.load_userlist(&files.userlist)
            .map_err(anyhow::Error::new)
            .with_context(|| format!("reading {}", files.userlist.display()))?;
    }
    Ok(())
}

fn to_file(r: &LootRef) -> File {
    match r {
        LootRef::Name(name) => File::new(name.clone()),
        LootRef::Full { name, display, condition } => {
            let mut f = File::new(name.clone());
            if let Some(d) = display {
                f = f.with_display_name(d.clone());
            }
            if let Some(c) = condition {
                f = f.with_condition(c.clone());
            }
            f
        }
    }
}

/// `refs` added to `files` unless a file of the same name is there already.
fn with_added(files: &[File], refs: &[LootRef]) -> Option<Vec<File>> {
    let mut out = files.to_vec();
    for r in refs {
        if !out.iter().any(|f| f.name().as_str().eq_ignore_ascii_case(r.name())) {
            out.push(to_file(r));
        }
    }
    (out.len() != files.len()).then_some(out)
}

/// Take a collection's plugin rules into the userlist, the way upstream's
/// parser does: groups it doesn't have are added and get the collection's
/// "after" groups; a plugin gets the collection's group only if the user gave
/// it none, and every rule the user doesn't have yet. Nothing is removed.
/// Returns whether the userlist changed (and was written).
pub fn merge_rules(game: &Game, userlist: &Path, rules: &PluginRules) -> Result<bool> {
    let db = game.database();
    let mut db = db.write().map_err(|_| anyhow!("LOOT's database lock is poisoned"))?;
    if userlist.is_file() {
        db.load_userlist(userlist).map_err(anyhow::Error::new).with_context(|| format!("reading {}", userlist.display()))?;
    }
    let mut changed = false;

    let mut groups: Vec<Group> = db.user_groups().to_vec();
    for wanted in &rules.groups {
        let i = match groups.iter().position(|g| g.name().eq_ignore_ascii_case(&wanted.name)) {
            Some(i) => i,
            None => {
                groups.push(Group::new(wanted.name.clone()));
                changed = true;
                groups.len() - 1
            }
        };
        let mut after = groups[i].after_groups().to_vec();
        for a in &wanted.after {
            if !after.iter().any(|x| x.eq_ignore_ascii_case(a.name())) {
                after.push(a.name().to_string());
            }
        }
        if after.len() != groups[i].after_groups().len() {
            let g = &groups[i];
            let mut rebuilt = Group::new(g.name().to_string()).with_after_groups(after);
            if let Some(d) = g.description() {
                rebuilt = rebuilt.with_description(d.to_string());
            }
            groups[i] = rebuilt;
            changed = true;
        }
    }
    if changed {
        db.set_user_groups(groups);
    }

    for rule in &rules.plugins {
        let existing = db.plugin_user_metadata(&rule.name, EvalMode::DoNotEvaluate).map_err(anyhow::Error::new)?;
        let mut meta = match existing {
            Some(m) => m,
            None => PluginMetadata::new(&rule.name).map_err(|e| anyhow!("{}: {e}", rule.name))?,
        };
        let mut touched = false;
        if let Some(group) = &rule.group
            && meta.group().is_none()
        {
            meta.set_group(group.clone());
            touched = true;
        }
        if let Some(files) = with_added(meta.load_after_files(), &rule.after) {
            meta.set_load_after_files(files);
            touched = true;
        }
        if let Some(files) = with_added(meta.requirements(), &rule.requires) {
            meta.set_requirements(files);
            touched = true;
        }
        if let Some(files) = with_added(meta.incompatibilities(), &rule.incompatible) {
            meta.set_incompatibilities(files);
            touched = true;
        }
        if touched {
            db.set_plugin_user_metadata(meta);
            changed = true;
        }
    }

    if changed {
        if let Some(dir) = userlist.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let mut options = MetadataWriteOptions::new();
        options.set_truncate(true);
        db.write_user_metadata(userlist, &options)
            .map_err(anyhow::Error::new)
            .with_context(|| format!("writing {}", userlist.display()))?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// LOOT's real lists parse with this libloot (network; run with `--ignored`).
    #[test]
    #[ignore]
    fn the_real_masterlist_parses() {
        let tmp = tempfile::tempdir().unwrap();
        let files = LootFiles::new(&tmp.path().join("skyrimse"), tmp.path());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dl = crate::download::Downloader::new().unwrap();
        for (url, path) in [(masterlist_url("skyrimse"), &files.masterlist), (prelude_url(), &files.prelude)] {
            let bytes = rt.block_on(dl.fetch(&url)).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        let game_dir = tmp.path().join("game");
        std::fs::create_dir_all(game_dir.join("Data")).unwrap();
        std::fs::write(game_dir.join("SkyrimSE.exe"), b"").unwrap();
        let local = tmp.path().join("local");
        std::fs::create_dir_all(&local).unwrap();
        let game = open(GameType::SkyrimSE, &game_dir, Some(&local)).unwrap();
        load_metadata(&game, &files).unwrap();
        let groups = game.database().read().unwrap().groups(libloot::MergeMode::WithUserMetadata);
        assert!(groups.len() > 5, "{} groups", groups.len());
        drop(game);

        // A sort with the real lists, on plugins the masterlist knows.
        for (name, master) in [("Skyrim.esm", true), ("Update.esm", true), ("SkyUI_SE.esp", false), ("RaceMenu.esp", false)] {
            crate::games::gamebryo::plugins::tests::plugin(&game_dir.join("Data").join(name), master);
        }
        std::fs::write(local.join("Plugins.txt"), "*RaceMenu.esp\n*SkyUI_SE.esp\n").unwrap();
        let mut game = open(GameType::SkyrimSE, &game_dir, Some(&local)).unwrap();
        let sorted = sort(&mut game, &files, "Skyrim.esm").map_err(|e| format!("{e:?}")).unwrap();
        assert_eq!(sorted.order.len(), 4, "{:?}", sorted.order);
    }
}

/// The result of a sort.
#[derive(Debug, Clone, PartialEq)]
pub struct Sorted {
    /// Every installed plugin, in the new order.
    pub order: Vec<String>,
    /// Whether the order differs from the one before (and was saved).
    pub changed: bool,
}

/// Sort every installed plugin, active or not, and save the new order
/// (upstream's autosort: `loot.sortPlugins` then writing the load order).
/// Plugins are loaded fully, as LOOT needs their records to find overlaps,
/// except the main master, whose header is enough (as upstream does). A
/// plugin LOOT can't read keeps its place at the end.
pub fn sort(game: &mut Game, files: &LootFiles, main_master: &str) -> Result<Sorted> {
    load_metadata(game, files)?;
    game.load_current_load_order_state().map_err(anyhow::Error::new).context("reading the load order")?;
    let names: Vec<String> = game.load_order().iter().map(|s| s.to_string()).collect();
    let (main, rest): (Vec<&String>, Vec<&String>) = names.iter().partition(|n| n.eq_ignore_ascii_case(main_master));
    let as_paths = |v: &[&String]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
    let (main_paths, rest_paths) = (as_paths(&main), as_paths(&rest));
    if !main_paths.is_empty() {
        let refs: Vec<&Path> = main_paths.iter().map(PathBuf::as_path).collect();
        game.load_plugin_headers(&refs).map_err(anyhow::Error::new).context("reading the main master")?;
    }
    let refs: Vec<&Path> = rest_paths.iter().map(PathBuf::as_path).collect();
    game.load_plugins(&refs).map_err(anyhow::Error::new).context("reading the plugins")?;
    let (readable, unreadable): (Vec<&String>, Vec<&String>) = names.iter().partition(|n| game.plugin(n).is_some());
    let name_refs: Vec<&str> = readable.iter().map(|s| s.as_str()).collect();
    let mut order = game.sort_plugins(&name_refs).map_err(anyhow::Error::new)?;
    order.extend(unreadable.into_iter().cloned());
    let changed = order != names;
    if changed {
        let refs: Vec<&str> = order.iter().map(String::as_str).collect();
        game.set_load_order(&refs).map_err(anyhow::Error::new).context("saving the sorted load order")?;
    }
    Ok(Sorted { order, changed })
}
