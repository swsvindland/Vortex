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
//!    Starfield enables every new plugin, Morrowind none (their load order
//!    pages); the game's own masters stay enabled (`nativePlugins`).
//! 2. Collections installed since the last deploy: every plugin of their mods
//!    is activated unless the curator listed it as disabled, and their LOOT
//!    rules go into the userlist (`collections/util/gameSupport/gamebryo.tsx`).
//! 3. LOOT sorts the plugins (upstream autosort, on by default; a
//!    collection's last deploy always sorts). Not for Morrowind and
//!    Starfield, which sort on "Sort now" only.
//!
//! Morrowind keeps its plugin list in `Morrowind.ini` (`[Game Files]`), and
//! Oblivion and the Fallout 3 engine games order plugins by file date: both
//! through libloadorder too. Their plugins.txt lists only active plugins, so
//! the plugins seen so far are kept in `<data>/<game>/plugins-seen.txt`
//! (upstream keeps every plugin in its own load order state).
//!
//! Ghosting (upstream `util/ghost.ts`, `makeSetPluginGhost`): a ghosted
//! plugin is renamed to `<name>.ghost`, which the game doesn't load but
//! libloadorder and LOOT still list (inactive, in its place). A mod's
//! plugin is renamed in its staging folder too (`deploy::rename_deployed`),
//! as upstream. libloadorder unghosts a plugin it activates; deployments
//! follow that rename (`deploy::follow_plugin_renames_at`).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use loadorder::{GameSettings, LoadOrderMethod, WritableLoadOrder};

use super::loot::{self, LootFiles};
use super::{LootGame, NewPlugins};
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
        // Move deployment leaves `<plugin>.vortex_lnk` while the plugin is in
        // Data; a ghosted plugin is `<plugin>.ghost`.
        .map(|e| unghosted(crate::deploy::staged_name(&e.file_name().to_string_lossy())).to_string())
        .filter(|n| is_plugin(n))
        .collect();
    out.sort();
    out
}

/// `x.esp.ghost` → `x.esp` (upstream `unghost`); other names as they are.
pub fn unghosted(name: &str) -> &str {
    match name.len().checked_sub(6) {
        Some(end) if name.is_char_boundary(end) && name[end..].eq_ignore_ascii_case(".ghost") => &name[..end],
        _ => name,
    }
}

/// Where a plugin's file is in the data folder: `<name>`, or
/// `<name>.ghost` while it is ghosted. The second value says it is.
pub fn plugin_file(data: &Path, name: &str) -> (PathBuf, bool) {
    let plain = data.join(name);
    if fs::symlink_metadata(&plain).is_err() {
        let ghost = data.join(format!("{name}.ghost"));
        if fs::symlink_metadata(&ghost).is_ok() {
            return (ghost, true);
        }
    }
    (plain, false)
}

/// The plugins in the data folder, ghosted ones included (lowercased, without
/// `.ghost`): what a save's plugin list is checked against.
pub fn installed(lg: &LootGame, game_dir: &Path, local: Option<&Path>) -> Result<BTreeSet<String>> {
    let data = settings(lg.load_order_id, game_dir, local)?.plugins_directory();
    let Ok(rd) = fs::read_dir(&data) else { return Ok(BTreeSet::new()) };
    Ok(rd
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| !t.is_dir()))
        .map(|e| unghosted(&e.file_name().to_string_lossy()).to_lowercase())
        .filter(|n| is_plugin(n))
        .collect())
}

/// The plugins of each enabled mod that deploys into the Data folder (the
/// game's data mod type), by mod name, in deployment order.
pub fn mod_plugins(ctx: &DeployContext, data_mod_type: &str) -> Vec<(String, Vec<String>)> {
    ctx.mods
        .iter()
        .filter(|m| m.mod_type == data_mod_type)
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
        out.extend(read_names(&f));
    }
    out
}

/// The plugin names in a plugin list file, lowercased.
fn read_names(file: &Path) -> BTreeSet<String> {
    // Windows-1252 at worst; names are ASCII in practice, and a stray byte
    // only means a plugin is treated as new.
    let Ok(bytes) = fs::read(file) else { return BTreeSet::new() };
    String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| l.trim_start_matches('*').to_lowercase())
        .collect()
}

/// Where the plugins seen so far are kept, for games whose plugin list
/// holds only the active ones.
fn seen_file(settings: &GameSettings, game_data: &Path) -> Option<PathBuf> {
    (settings.load_order_method() == LoadOrderMethod::Timestamp).then(|| game_data.join("plugins-seen.txt"))
}

fn save_load_order(lo: &mut dyn WritableLoadOrder, game: loadorder::GameId, plugins_file: &Path) -> Result<()> {
    if let Some(dir) = plugins_file.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    keeping_ini_tail(game, plugins_file, || lo.save().with_context(|| format!("writing {}", plugins_file.display())))
}

/// Run `write`, which may save the plugin list. Morrowind.ini holds much
/// more than the plugin list, and libloadorder rewrites it only up to its
/// `[Game Files]` section: everything after that section is put back if
/// `write` dropped it, and a file without the section gets one first.
fn keeping_ini_tail<T>(game: loadorder::GameId, ini: &Path, write: impl FnOnce() -> Result<T>) -> Result<T> {
    if game != loadorder::GameId::Morrowind {
        return write();
    }
    let tail = morrowind_ini_tail(ini)?;
    let out = write()?;
    if let Some(tail) = tail.filter(|t| !t.is_empty()) {
        let mut text = fs::read(ini).with_context(|| format!("reading {}", ini.display()))?;
        if ini_tail_of(&text).is_none() {
            let newline: &[u8] = if tail.windows(2).any(|w| w == b"\r\n") { b"\r\n" } else { b"\n" };
            if !text.ends_with(b"\n") {
                text.extend_from_slice(newline);
            }
            text.extend_from_slice(newline);
            text.extend_from_slice(&tail);
            fs::write(ini, text).with_context(|| format!("writing {}", ini.display()))?;
        }
    }
    Ok(out)
}

/// LOOT's sort of the game's plugins (`loot::sort`, "Sort now"), keeping the
/// rest of Morrowind.ini.
pub fn sort(lg: &LootGame, game_dir: &Path, local: Option<&Path>, files: &LootFiles) -> Result<loot::Sorted> {
    let plugins_file = settings(lg.load_order_id, game_dir, local)?.active_plugins_file().clone();
    let mut game = loot::open(lg.game_type, game_dir, local)?;
    keeping_ini_tail(lg.load_order_id, &plugins_file, || loot::sort(&mut game, files, lg.main_master))
}

/// The sections after `[Game Files]` in Morrowind.ini's text, if any.
fn ini_tail_of(bytes: &[u8]) -> Option<Vec<u8>> {
    let lines: Vec<&[u8]> = bytes.split_inclusive(|b| *b == b'\n').collect();
    let start = lines.iter().position(|l| l.starts_with(b"[Game Files]"))?;
    lines[start + 1..].iter().position(|l| l.trim_ascii().starts_with(b"[")).map(|i| lines[start + 1 + i..].concat())
}

/// The sections after `[Game Files]` in Morrowind.ini (libloadorder would
/// drop them), adding a `[Game Files]` header at the end when it has none.
fn morrowind_ini_tail(ini: &Path) -> Result<Option<Vec<u8>>> {
    let bytes = match fs::read(ini) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", ini.display())),
    };
    if !bytes.split_inclusive(|b| *b == b'\n').any(|l| l.starts_with(b"[Game Files]")) {
        let mut text = bytes.clone();
        let newline: &[u8] = if bytes.windows(2).any(|w| w == b"\r\n") { b"\r\n" } else { b"\n" };
        if !text.is_empty() && !text.ends_with(b"\n") {
            text.extend_from_slice(newline);
        }
        text.extend_from_slice(b"[Game Files]");
        text.extend_from_slice(newline);
        fs::write(ini, text).with_context(|| format!("writing {}", ini.display()))?;
        return Ok(None);
    }
    Ok(ini_tail_of(&bytes))
}

/// The profile files of a game's plugin list: plugins.txt, and loadorder.txt
/// where the game has one (upstream registers both). Not Morrowind.ini,
/// which holds the game's settings too.
pub fn profile_files(lg: &LootGame, game_dir: &Path) -> Vec<(String, PathBuf)> {
    if lg.load_order_id == loadorder::GameId::Morrowind {
        return Vec::new();
    }
    let Ok(settings) = settings(lg.load_order_id, game_dir, None) else { return Vec::new() };
    let mut out = vec![("plugins.txt".to_string(), settings.active_plugins_file().clone())];
    out.extend(settings.load_order_file().map(|f| ("loadorder.txt".to_string(), f.clone())));
    out
}

/// libloadorder's settings for the game: its plugin list under
/// `%LOCALAPPDATA%` (the store variant's folder for GOG and Epic installs),
/// or in `local` when given.
pub fn settings(game: loadorder::GameId, game_dir: &Path, local: Option<&Path>) -> Result<GameSettings> {
    let fallback = super::local_dir(game, game_dir);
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
    /// Renamed to `<name>.ghost` so the game doesn't see it (upstream
    /// status "Ghost").
    pub ghost: bool,
}

/// Every installed plugin in load order, as the game will load them.
/// `providers` maps lowercased plugin names to the mod they come from.
pub fn list(lg: &LootGame, game_dir: &Path, local: Option<&Path>, providers: &BTreeMap<String, String>) -> Result<Vec<PluginRow>> {
    let settings = settings(lg.load_order_id, game_dir, local)?;
    let data = settings.plugins_directory();
    let natives: HashSet<String> = settings
        .implicitly_active_plugins()
        .iter()
        .map(|n| n.to_lowercase())
        .chain(lg.natives.iter().map(|n| n.to_lowercase()))
        .collect();
    let mut lo = settings.into_load_order();
    lo.load().context("reading the plugin list")?;
    let esp_id = lg.load_order_id.to_esplugin_id();
    let (mut full, mut light) = (0u32, 0u32);
    let mut rows = Vec::new();
    for name in lo.plugin_names() {
        let (path, ghost) = plugin_file(&data, name);
        let mut header = esplugin::Plugin::new(esp_id, &path);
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
            ghost,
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
    save_load_order(lo.as_mut(), lg.load_order_id, &plugins_file)
}

/// Move a plugin `by` places up (negative) or down the load order
/// (upstream `morrowind-plugin-management`'s drag and drop: Morrowind's
/// order is the plugins' dates and `[Game Files]`, which libloadorder both
/// writes). The game's rules (masters first) are kept: a move that breaks
/// them fails.
pub fn move_plugin(lg: &LootGame, game_dir: &Path, local: Option<&Path>, name: &str, by: isize) -> Result<()> {
    let settings = settings(lg.load_order_id, game_dir, local)?;
    let plugins_file = settings.active_plugins_file().clone();
    let mut lo = settings.into_load_order();
    lo.load().context("reading the plugin list")?;
    let mut order: Vec<String> = lo.plugin_names().iter().map(|n| n.to_string()).collect();
    let at = order.iter().position(|n| n.eq_ignore_ascii_case(name)).with_context(|| format!("{name} is not installed"))?;
    let to = at.saturating_add_signed(by).min(order.len().saturating_sub(1));
    if to == at {
        return Ok(());
    }
    let moved = order.remove(at);
    order.insert(to, moved);
    // The whole order, so libloadorder checks it all (masters first).
    let refs: Vec<&str> = order.iter().map(String::as_str).collect();
    lo.set_load_order(&refs).with_context(|| format!("{name} can't load there"))?;
    save_load_order(lo.as_mut(), lg.load_order_id, &plugins_file)
}

/// Ghost plugins or unghost them (upstream `makeSetPluginGhost`). Ghosting
/// turns them off first and leaves the game's own plugins alone; a plugin
/// we deployed is renamed in its mod's staging folder too, through the
/// deployment manifest at `manifest`. Returns what failed, by plugin.
pub fn set_ghosted(
    lg: &LootGame,
    game_dir: &Path,
    local: Option<&Path>,
    manifest: &Path,
    names: &[String],
    ghost: bool,
) -> Result<Vec<String>> {
    let settings = settings(lg.load_order_id, game_dir, local)?;
    let data = settings.plugins_directory();
    let plugins_file = settings.active_plugins_file().clone();
    let natives: HashSet<String> = settings
        .implicitly_active_plugins()
        .iter()
        .map(|n| n.to_lowercase())
        .chain(lg.natives.iter().map(|n| n.to_lowercase()))
        .collect();
    let names: Vec<&String> = names.iter().filter(|n| !ghost || !natives.contains(&n.to_lowercase())).collect();
    if ghost {
        let mut lo = settings.into_load_order();
        lo.load().context("reading the plugin list")?;
        let active: Vec<&&String> = names.iter().filter(|n| lo.is_active(n)).collect();
        if !active.is_empty() {
            for name in active {
                lo.deactivate(name).with_context(|| name.to_string())?;
            }
            save_load_order(lo.as_mut(), lg.load_order_id, &plugins_file)?;
        }
    }
    let mut problems = Vec::new();
    for name in names {
        let (from, ghosted) = plugin_file(&data, name);
        if ghosted == ghost {
            continue;
        }
        let to = if ghost { data.join(format!("{name}.ghost")) } else { data.join(name.as_str()) };
        let result = match crate::deploy::rename_deployed(manifest, &from, &to) {
            Ok(true) => Ok(()),
            Ok(false) => crate::fsops::rename_no_clobber(&from, &to).map_err(anyhow::Error::from),
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            problems.push(format!("{name}: {e:#}"));
        }
    }
    Ok(problems)
}

/// Apply a save's plugin list (upstream `set-plugin-list` from "Restore
/// Save Game Plugins"): its plugins first, in its order, and on; the others
/// after them, off. Where the save's order breaks the game's rules, the
/// rules win: the game's early loaders first, then masters before the rest;
/// an order libloadorder still refuses is left as it was. Plugins the save
/// lists that aren't installed are skipped. Returns warnings.
pub fn set_plugin_list(lg: &LootGame, game_dir: &Path, local: Option<&Path>, list: &[String]) -> Result<Vec<String>> {
    let settings = settings(lg.load_order_id, game_dir, local)?;
    let data = settings.plugins_directory();
    let plugins_file = settings.active_plugins_file().clone();
    let early: Vec<String> = settings.early_loading_plugins().iter().map(|n| n.to_lowercase()).collect();
    let implicit: Vec<String> = settings.implicitly_active_plugins().iter().map(|n| n.to_lowercase()).collect();
    let mut lo = settings.into_load_order();
    lo.load().context("reading the plugin list")?;
    let installed: Vec<String> = lo.plugin_names().iter().map(|n| n.to_string()).collect();
    let by_lower: BTreeMap<String, &String> = installed.iter().map(|n| (n.to_lowercase(), n)).collect();
    let mut seen = HashSet::new();
    let mut order: Vec<String> =
        list.iter().filter_map(|n| by_lower.get(&n.to_lowercase())).filter(|n| seen.insert(n.to_lowercase())).map(|n| n.to_string()).collect();
    let mut active = order.clone();
    order.extend(installed.iter().filter(|n| seen.insert(n.to_lowercase())).cloned());
    let esp_id = lg.load_order_id.to_esplugin_id();
    order.sort_by_cached_key(|n| {
        let lower = n.to_lowercase();
        if let Some(i) = early.iter().position(|e| *e == lower) {
            return (i, 0u8);
        }
        let mut header = esplugin::Plugin::new(esp_id, &plugin_file(&data, n).0);
        let master = header.parse_file(esplugin::ParseOptions::header_only()).is_ok() && header.is_master_file();
        (early.len(), if master { 0 } else { 1 })
    });
    let mut warnings = Vec::new();
    let refs: Vec<&str> = order.iter().map(String::as_str).collect();
    if let Err(e) = lo.set_load_order(&refs) {
        warnings.push(format!("The save's load order can't be used, the plugins keep theirs: {e}"));
    }
    // The game loads these anyway; libloadorder wants them listed.
    for n in &installed {
        if implicit.contains(&n.to_lowercase()) && !active.iter().any(|a| a.eq_ignore_ascii_case(n)) {
            active.push(n.clone());
        }
    }
    let refs: Vec<&str> = active.iter().map(String::as_str).collect();
    lo.set_active_plugins(&refs).context("enabling the save's plugins")?;
    save_load_order(lo.as_mut(), lg.load_order_id, &plugins_file)?;
    Ok(warnings)
}

/// Enable plugins added to the game outside Vortex RS: in the Data folder,
/// not listed before, and from no mod (upstream's "Enable externally added
/// plugins automatically", `autoEnable`). Mods' plugins are left to the
/// next deploy. Returns the plugins enabled.
pub fn enable_external(
    lg: &LootGame,
    game_dir: &Path,
    local: Option<&Path>,
    game_data: &Path,
    providers: &BTreeMap<String, String>,
) -> Result<Vec<String>> {
    let settings = settings(lg.load_order_id, game_dir, local)?;
    let seen = seen_file(&settings, game_data);
    let mut known = listed_before(&settings);
    if let Some(f) = &seen {
        known.extend(read_names(f));
    }
    // Nothing was listed yet: the game's first run, not plugins just added.
    if known.is_empty() {
        return Ok(Vec::new());
    }
    let plugins_file = settings.active_plugins_file().clone();
    let data = settings.plugins_directory();
    let mut lo = settings.into_load_order();
    lo.load().context("reading the plugin list")?;
    let new: Vec<String> = lo
        .plugin_names()
        .iter()
        .filter(|n| !known.contains(&n.to_lowercase()) && !providers.contains_key(&n.to_lowercase()) && !lo.is_active(n))
        // Activating would unghost it.
        .filter(|n| !plugin_file(&data, n).1)
        .map(|n| n.to_string())
        .collect();
    let mut enabled = Vec::new();
    for name in new {
        match lo.activate(&name) {
            Ok(()) => enabled.push(name),
            Err(e) => tracing::warn!("{name}: not activated: {e}"),
        }
    }
    if enabled.is_empty() {
        return Ok(enabled);
    }
    save_load_order(lo.as_mut(), lg.load_order_id, &plugins_file)?;
    if let Some(f) = &seen {
        known.extend(enabled.iter().map(|n| n.to_lowercase()));
        let text: String = known.iter().map(|n| format!("{n}\n")).collect();
        fs::write(f, text).with_context(|| format!("writing {}", f.display()))?;
    }
    Ok(enabled)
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
    let seen = seen_file(&settings, ctx.game_data);
    let mut known = listed_before(&settings);
    if let Some(f) = &seen {
        known.extend(read_names(f));
    }
    let plugins_file = settings.active_plugins_file().clone();
    let data = settings.plugins_directory();
    let mut lo = settings.into_load_order();
    lo.load().context("reading the plugin list")?;

    // The game's own masters stay on (upstream lists them as always enabled).
    for native in lg.natives {
        if lo.index_of(native).is_some()
            && !lo.is_active(native)
            && let Err(e) = lo.activate(native)
        {
            out.warnings.push(format!("{native}: not activated: {e}"));
        }
    }

    // Plugins a collection's setup decides about.
    let set_up: Vec<(Vec<String>, &crate::games::PendingPluginSetup)> =
        ctx.plugin_setups.iter().map(|s| (s.members.iter().flat_map(|m| plugins_in(m)).collect(), s)).collect();
    let covered: HashSet<String> = set_up.iter().flat_map(|(p, _)| p.iter().map(|n| n.to_lowercase())).collect();

    // 1. New plugins.
    for (mod_name, plugins) in mod_plugins(ctx, lg.data_mod_type) {
        let new: Vec<&String> = plugins
            .iter()
            .filter(|p| !known.contains(&p.to_lowercase()) && !covered.contains(&p.to_lowercase()))
            .filter(|p| lo.index_of(p).is_some())
            // A ghosted plugin stays as the user left it.
            .filter(|p| !plugin_file(&data, p).1)
            .collect();
        if new.is_empty() || lg.new_plugins == NewPlugins::Leave {
            continue;
        }
        if plugins.len() == 1 || lg.new_plugins == NewPlugins::EnableAll {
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
            out.multiple_plugins.push((mod_name.clone(), new.into_iter().cloned().collect()));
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

    save_load_order(lo.as_mut(), lg.load_order_id, &plugins_file)?;
    if let Some(f) = &seen {
        known.extend(lo.plugin_names().iter().map(|n| n.to_lowercase()));
        let mut text: String = known.iter().map(|n| format!("{n}\n")).collect();
        if text.is_empty() {
            text.push('\n');
        }
        if let Some(dir) = f.parent() {
            fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        fs::write(f, text).with_context(|| format!("writing {}", f.display()))?;
    }
    drop(lo);

    // 3. LOOT: the collections' rules, then the sort.
    let rules: Vec<_> = set_up
        .iter()
        .filter(|(_, s)| !s.skip_rules)
        .filter_map(|(_, s)| s.setup.rules.as_ref().map(|r| (s.slug.as_str(), r)))
        .collect();
    let sort = lg.autosort && ctx.run_tools && (ctx.sort_plugins || !ctx.plugin_setups.is_empty());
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
        match keeping_ini_tail(lg.load_order_id, &plugins_file, || loot::sort(&mut game, &files, lg.main_master)) {
            Ok(sorted) => {
                if sorted.changed {
                    out.notices.push((Level::Success, "LOOT sorting successful".into()));
                }
                out.loot_info = Some(sorted.info);
            }
            Err(e) => {
                let text = format!("Plugins not sorted: {e:#}");
                match e.downcast_ref::<loot::Cycle>() {
                    // The engine tells the user, with the dialog to fix it.
                    Some(cycle) => out.loot_cycle = Some(cycle.clone()),
                    None => out.notices.push((Level::Warning, text.clone())),
                }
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

    pub(crate) const SKYRIM: LootGame =
        LootGame::new(libloot::GameType::SkyrimSE, loadorder::GameId::SkyrimSE, "skyrimse", "Skyrim.esm");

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

    /// What follows `[Game Files]` in Morrowind.ini survives a rewrite of
    /// the plugin list, once, and is left alone when nothing was written.
    #[test]
    fn morrowind_ini_keeps_its_other_sections() {
        let tmp = tempfile::tempdir().unwrap();
        let ini = tmp.path().join("Morrowind.ini");
        let original = "[General]\r\nA=1\r\n[Game Files]\r\nGameFile0=Morrowind.esm\r\n\r\n[Archives]\r\nArchive 0=Tribunal.bsa\r\n";
        fs::write(&ini, original).unwrap();
        let morrowind = loadorder::GameId::Morrowind;
        keeping_ini_tail(morrowind, &ini, || Ok(())).unwrap();
        assert_eq!(fs::read_to_string(&ini).unwrap(), original);
        // As libloadorder writes it: the prelude, then the plugins.
        keeping_ini_tail(morrowind, &ini, || Ok(fs::write(&ini, "[General]\r\nA=1\r\n[Game Files]\r\nGameFile0=B.esp\n")?)).unwrap();
        assert_eq!(
            fs::read_to_string(&ini).unwrap(),
            "[General]\r\nA=1\r\n[Game Files]\r\nGameFile0=B.esp\n\r\n[Archives]\r\nArchive 0=Tribunal.bsa\r\n"
        );
        // Other games' files are theirs alone.
        let txt = tmp.path().join("plugins.txt");
        keeping_ini_tail(loadorder::GameId::Oblivion, &txt, || Ok(fs::write(&txt, "[Game Files]\n")?)).unwrap();
        assert_eq!(fs::read_to_string(&txt).unwrap(), "[Game Files]\n");
    }

    /// On Linux a Windows game's plugin list is in its Proton folder, and its
    /// profiles keep it from there.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_proton_game_keeps_its_plugin_list_in_its_windows_folders() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = crate::runtime::tests::library(tmp.path(), "489830", "Skyrim Special Edition");
        fs::write(dir.join("SkyrimSE.exe"), "MZ").unwrap();
        let local = tmp.path().join("steamapps/compatdata/489830/pfx/drive_c/users/steamuser/AppData/Local/Skyrim Special Edition");
        fs::create_dir_all(&local).unwrap();
        assert_eq!(profile_files(&SKYRIM, &dir), [("plugins.txt".to_string(), local.join("Plugins.txt"))]);
    }

    /// A plugin with a valid header for `game`: Morrowind's TES3 record and
    /// Oblivion's shorter record header differ from the later games'.
    pub(crate) fn plugin_for(game: loadorder::GameId, path: &Path, master: bool) {
        use loadorder::GameId;
        let data = match game {
            GameId::Morrowind => {
                // TES3: type, size, unknown, flags; HEDR (u32 size): version,
                // file type (1 = master), author[32], description[256], records.
                let mut hedr = Vec::new();
                hedr.extend_from_slice(&1.3f32.to_le_bytes());
                hedr.extend_from_slice(&(if master { 1u32 } else { 0 }).to_le_bytes());
                hedr.extend_from_slice(&[0u8; 32 + 256]);
                hedr.extend_from_slice(&0u32.to_le_bytes());
                let mut data = Vec::new();
                data.extend_from_slice(b"TES3");
                data.extend_from_slice(&((8 + hedr.len()) as u32).to_le_bytes());
                data.extend_from_slice(&[0u8; 8]);
                data.extend_from_slice(b"HEDR");
                data.extend_from_slice(&(hedr.len() as u32).to_le_bytes());
                data.extend_from_slice(&hedr);
                data
            }
            GameId::Oblivion => {
                // A 20-byte record header: no version fields.
                let mut data = Vec::new();
                data.extend_from_slice(b"TES4");
                data.extend_from_slice(&18u32.to_le_bytes());
                data.extend_from_slice(&(if master { 1u32 } else { 0 }).to_le_bytes());
                data.extend_from_slice(&[0u8; 8]);
                data.extend_from_slice(b"HEDR");
                data.extend_from_slice(&12u16.to_le_bytes());
                data.extend_from_slice(&1.0f32.to_le_bytes());
                data.extend_from_slice(&0u32.to_le_bytes());
                data.extend_from_slice(&0x800u32.to_le_bytes());
                data
            }
            _ => return plugin(path, master),
        };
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
    fn plugins_added_outside_are_enabled_when_asked() {
        let f = Fixture::new();
        f.add("a", &["A.esp"]);
        f.run(&["a"], &[], false);
        // One from the Creation Kit, one from a mod not deployed yet.
        plugin(&f.game().join("Data/Mine.esp"), false);
        plugin(&f.game().join("Data/FromMod.esp"), false);
        let providers = BTreeMap::from([("frommod.esp".to_string(), "m".to_string())]);
        let local = f.local();
        let enabled = enable_external(&SKYRIM, &f.game(), Some(&local), &f.data(), &providers).unwrap();
        assert_eq!(enabled, ["Mine.esp"]);
        let text = f.plugins_txt();
        assert!(text.lines().any(|l| l == "*Mine.esp") && !text.lines().any(|l| l == "*FromMod.esp"), "{text}");
        // Listed now: turned off by the user, it stays off.
        set_enabled(&SKYRIM, &f.game(), Some(&local), &["Mine.esp".to_string()], false).unwrap();
        assert!(enable_external(&SKYRIM, &f.game(), Some(&local), &f.data(), &providers).unwrap().is_empty());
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
        assert_eq!(out.multiple_plugins, vec![("multi".to_string(), vec!["One.esp".to_string(), "Two.esp".to_string()])]);
        let text = f.plugins_txt();
        assert!(text.lines().any(|l| l == "One.esp") && text.lines().any(|l| l == "Two.esp"), "{text}");
        // Seen once: no second notice.
        assert!(f.run(&["multi"], &[], false).multiple_plugins.is_empty());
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
        assert!(out.multiple_plugins.is_empty(), "{:?}", out.multiple_plugins);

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

    fn row<'a>(rows: &'a [PluginRow], name: &str) -> &'a PluginRow {
        rows.iter().find(|r| r.name == name).unwrap_or_else(|| panic!("{name} not listed: {rows:?}"))
    }

    #[test]
    fn ghosted_plugins_stay_listed_and_off() {
        let f = Fixture::new();
        f.add("a", &["A.esp", "B.esp"]);
        fs::write(f.local().join("Plugins.txt"), "*A.esp\n*B.esp\n").unwrap();
        let (game, local) = (f.game(), f.local());
        let manifest = f.data().join("deployment.json");
        let rows_now = || list(&SKYRIM, &game, Some(&local), &BTreeMap::new()).unwrap();

        let names = vec!["A.esp".to_string(), "Skyrim.esm".to_string()];
        assert!(set_ghosted(&SKYRIM, &game, Some(&local), &manifest, &names, true).unwrap().is_empty());
        assert!(game.join("Data/A.esp.ghost").is_file() && !game.join("Data/A.esp").exists());
        assert!(game.join("Data/Skyrim.esm").is_file(), "the game's own plugins are never ghosted");
        let rows = rows_now();
        assert!(row(&rows, "A.esp").ghost && !row(&rows, "A.esp").enabled, "{rows:?}");
        assert!(!row(&rows, "B.esp").ghost && row(&rows, "B.esp").enabled);
        // Still listed, off, in its place.
        assert_eq!(f.plugins_txt().lines().collect::<Vec<_>>(), ["A.esp", "*B.esp"]);
        assert!(installed(&SKYRIM, &game, Some(&local)).unwrap().contains("a.esp"));
        // Staged plugins of a mod are found under their ghosted name too.
        fs::rename(f.staging("a").join("A.esp"), f.staging("a").join("A.esp.ghost")).unwrap();
        assert_eq!(plugins_in(&f.staging("a")), ["A.esp", "B.esp"]);

        // Enabling unghosts it (libloadorder does).
        set_enabled(&SKYRIM, &game, Some(&local), &["A.esp".to_string()], true).unwrap();
        assert!(game.join("Data/A.esp").is_file() && !game.join("Data/A.esp.ghost").exists());
        assert!(!row(&rows_now(), "A.esp").ghost);

        // Unghosting alone leaves it off.
        set_ghosted(&SKYRIM, &game, Some(&local), &manifest, &names, true).unwrap();
        assert!(set_ghosted(&SKYRIM, &game, Some(&local), &manifest, &names, false).unwrap().is_empty());
        let rows = rows_now();
        assert!(!row(&rows, "A.esp").ghost && !row(&rows, "A.esp").enabled, "{rows:?}");
        // Never onto another file.
        fs::write(game.join("Data/B.esp.ghost"), b"in the way").unwrap();
        let problems = set_ghosted(&SKYRIM, &game, Some(&local), &manifest, &["B.esp".to_string()], true).unwrap();
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(game.join("Data/B.esp").is_file());
    }

    #[test]
    fn a_saves_plugin_list_is_restored() {
        let f = Fixture::new();
        f.add("a", &["A.esp", "B.esp", "C.esp"]);
        plugin(&f.game().join("Data/M.esm"), true);
        fs::write(f.local().join("Plugins.txt"), "*M.esm\n*A.esp\n*B.esp\nC.esp\n").unwrap();
        let (game, local) = (f.game(), f.local());
        let manifest = f.data().join("deployment.json");
        set_ghosted(&SKYRIM, &game, Some(&local), &manifest, &["C.esp".to_string()], true).unwrap();

        // The save: C before A, a master after them, and a plugin not installed.
        let save: Vec<String> =
            ["Skyrim.esm", "C.esp", "a.esp", "M.esm", "Missing.esp"].iter().map(|s| s.to_string()).collect();
        let warnings = set_plugin_list(&SKYRIM, &game, Some(&local), &save).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        // Masters first; the save's plugins on in its order, B after them, off.
        assert_eq!(f.plugins_txt().lines().collect::<Vec<_>>(), ["*M.esm", "*C.esp", "*A.esp", "B.esp"]);
        assert!(game.join("Data/C.esp").is_file(), "an enabled plugin is unghosted");
    }
}
