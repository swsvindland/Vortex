//! The plugins page's engine side (Bethesda games; upstream
//! `gamebryo_plugin_management`'s plugin list and "Sort now"), and what
//! comes with it: LOOT's information on each plugin, the cycle dialog's
//! fixes, the rule and group editors, "Enable all" on the multiple plugins
//! notice, externally added plugins (`autoEnable`) and profiles with their
//! own LOOT rules (`local_loot_rules`).

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use libloot::Database;

use crate::engine::{Engine, Level, NoteAction, NoteCommand};
use crate::games::gamebryo::loot::{self, Cycle, CycleFix, LootFiles, PluginInfo, UserRule};
use crate::games::gamebryo::{LootGame, plugins};

/// The user's LOOT rules and every group, for the rule and group editors
/// and the Group column.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LootLists {
    pub rules: Vec<UserRule>,
    pub groups: Vec<loot::GroupView>,
    /// Each installed plugin's group and whether the user chose it, by
    /// lowercased name.
    pub plugin_groups: BTreeMap<String, (String, bool)>,
}

fn read_lists(game: &libloot::Game, files: &LootFiles, plugins: &[String]) -> Result<LootLists> {
    loot::read_lists(game, files, |db| LootLists {
        rules: loot::user_rules(db, &files.userlist),
        groups: loot::group_views(db),
        plugin_groups: plugins
            .iter()
            .map(|p| {
                let (group, custom) = loot::plugin_group(db, p);
                (p.to_lowercase(), (group.unwrap_or_else(|| "default".into()), custom))
            })
            .collect(),
    })
}

/// Copy a file; a missing source is nothing to copy (upstream `copyIgnoringMissing`).
fn copy_ignoring_missing(src: &Path, dest: &Path) -> Result<()> {
    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    match fs::copy(src, dest) {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("copying {} to {}", src.display(), dest.display())),
    }
}

/// The global rules, kept while a profile with its own rules is active.
fn global_backup(userlist: &Path) -> PathBuf {
    let mut name = userlist.as_os_str().to_owned();
    name.push(".global");
    PathBuf::from(name)
}

/// Swap the active userlist between profiles that keep their own LOOT rules
/// (upstream `swapUserlistForProfile`). `old_dir`/`new_dir` are the folders
/// of the profiles left and entered, when they have their own rules.
pub fn swap_userlist(userlist: &Path, old_dir: Option<&Path>, new_dir: Option<&Path>) -> Result<()> {
    let backup = global_backup(userlist);
    if let Some(old) = old_dir {
        // Save the old profile's rules; back to the global ones.
        copy_ignoring_missing(userlist, &old.join("userlist.yaml"))?;
        if new_dir.is_none() {
            restore(&backup, userlist)?;
        }
    }
    if let Some(new) = new_dir {
        if old_dir.is_none() {
            copy_ignoring_missing(userlist, &backup)?;
        }
        let saved = new.join("userlist.yaml");
        if saved.is_file() {
            fs::copy(&saved, userlist).with_context(|| format!("restoring {}", userlist.display()))?;
        } else {
            // First time: the profile starts from the rules in place.
            copy_ignoring_missing(userlist, &saved)?;
        }
    }
    Ok(())
}

/// Put `backup` in place of `file`; no backup means there were no rules.
fn restore(backup: &Path, file: &Path) -> Result<()> {
    if backup.is_file() {
        fs::copy(backup, file).with_context(|| format!("restoring {}", file.display()))?;
    } else if let Err(e) = fs::remove_file(file)
        && e.kind() != ErrorKind::NotFound
    {
        return Err(e).with_context(|| format!("removing {}", file.display()));
    }
    Ok(())
}

impl Engine {
    /// Re-read the plugin list in the background.
    pub fn refresh_plugins(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            this.refresh_plugins_now().await;
            Ok(())
        });
    }

    /// Re-read the plugin list into the snapshot (`None` for games without plugins).
    pub(crate) async fn refresh_plugins_now(self: &Arc<Self>) {
        let (Some(game), Some(game_dir)) = (self.game(), self.game_dir()) else {
            self.mutate(|s| s.plugins = None);
            return;
        };
        let Some(lg) = game.loot() else {
            self.mutate(|s| s.plugins = None);
            return;
        };
        let staging = self.paths.staging(game.id());
        let game_data = self.paths.game_root(game.id());
        let (mods, auto_enable, need_info): (Vec<(String, PathBuf)>, bool, bool) = {
            let s = self.snapshot();
            let mods = s
                .game_state
                .mods
                .values()
                .filter(|m| m.enabled && m.mod_type == lg.data_mod_type)
                .map(|m| (m.name.clone(), staging.join(&m.id)))
                .collect();
            (mods, s.settings.plugins_auto_enable, s.plugin_info.is_empty())
        };
        // Not while a deploy or a sort writes the list.
        let guard = self.deploy_lock.try_lock().ok();
        let mut changed_outside = self.snapshot().plugin_list_changed;
        if guard.is_some() && !changed_outside && self.plugin_list_changed_outside() {
            changed_outside = true;
            self.mutate(|s| s.plugin_list_changed = true);
        }
        let may_write = auto_enable && guard.is_some() && !changed_outside;
        let follow = guard.is_some().then(|| self.paths.deployment_manifest(game.id()));
        let rows = tokio::task::spawn_blocking(move || {
            let providers = plugins::providers(mods.iter().map(|(n, p)| (n.as_str(), p.as_path())));
            let enabled =
                if may_write { plugins::enable_external(&lg, &game_dir, None, &game_data, &providers)? } else { Vec::new() };
            let info = if need_info { loot::read_info(&game_data) } else { BTreeMap::new() };
            let rows = plugins::list(&lg, &game_dir, None, &providers);
            // Reading the list unghosts the active plugins: their staged files follow.
            if let Some(manifest) = follow
                && let Err(e) = crate::deploy::follow_unghosted_plugins_at(&manifest)
            {
                tracing::warn!("following renamed plugins: {e:#}");
            }
            rows.map(|rows| (rows, enabled, info))
        })
        .await
        .map_err(|e| anyhow!("{e}"))
        .and_then(|r| r);
        drop(guard);
        let (rows, enabled) = match rows {
            Ok((rows, enabled, info)) => {
                if !info.is_empty() {
                    self.mutate(|s| s.plugin_info = info);
                }
                (Ok(rows), enabled)
            }
            Err(e) => (Err(e), Vec::new()),
        };
        if !enabled.is_empty() {
            self.remember_plugin_list();
            self.notify(Level::Info, format!("Enabled plugins added outside Vortex RS: {}", enabled.join(", ")));
        }
        self.mutate(|s| match rows {
            Ok(rows) => {
                s.plugins = Some(rows);
                s.plugins_error = None;
            }
            Err(e) => {
                s.plugins = Some(Vec::new());
                s.plugins_error = Some(format!("{e:#}"));
            }
        });
    }

    /// Turn plugins on or off (the plugins page's toggles). Ghosted plugins
    /// are unghosted first, as upstream's "Enable" and "Disable".
    pub fn set_plugins_enabled(self: &Arc<Self>, names: Vec<String>, enabled: bool) {
        let this = self.clone();
        self.spawn(async move {
            let _guard = this.deploy_lock.lock().await;
            let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
            let lg = game.loot().ok_or_else(|| anyhow!("{} has no plugins", game.name()))?;
            let game_dir = this.game_dir().ok_or_else(|| anyhow!("{} installation not found", game.name()))?;
            let manifest = this.paths.deployment_manifest(game.id());
            let result = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
                let problems = plugins::set_ghosted(&lg, &game_dir, None, &manifest, &names, false)?;
                plugins::set_enabled(&lg, &game_dir, None, &names, enabled)?;
                crate::deploy::follow_unghosted_plugins_at(&manifest)?;
                Ok(problems)
            })
            .await?;
            this.remember_plugin_list();
            this.refresh_plugins_now().await;
            let problems = result?;
            if !problems.is_empty() {
                this.notify(Level::Warning, format!("Failed to unghost plugins:\n{}", problems.join("\n")));
            }
            Ok(())
        });
    }

    /// Move a plugin up (negative) or down the load order: Morrowind's
    /// "Move up" and "Move down" (upstream's drag and drop).
    pub fn move_plugin(self: &Arc<Self>, name: String, by: isize) {
        let this = self.clone();
        self.spawn(async move {
            let _guard = this.deploy_lock.lock().await;
            let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
            let lg = game.loot().ok_or_else(|| anyhow!("{} has no plugins", game.name()))?;
            let game_dir = this.game_dir().ok_or_else(|| anyhow!("{} installation not found", game.name()))?;
            let result = tokio::task::spawn_blocking(move || plugins::move_plugin(&lg, &game_dir, None, &name, by)).await?;
            this.remember_plugin_list();
            this.refresh_plugins_now().await;
            result
        });
    }

    /// Ghost plugins or unghost them (the plugins page's "Ghost" and the
    /// "Ghost" status, upstream `makeSetPluginGhost`): a ghosted plugin is
    /// off and the game doesn't see it, but it keeps its place in the list.
    pub fn set_plugins_ghosted(self: &Arc<Self>, names: Vec<String>, ghost: bool) {
        let this = self.clone();
        self.spawn(async move {
            let _guard = this.deploy_lock.lock().await;
            let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
            let lg = game.loot().ok_or_else(|| anyhow!("{} has no plugins", game.name()))?;
            let game_dir = this.game_dir().ok_or_else(|| anyhow!("{} installation not found", game.name()))?;
            let manifest = this.paths.deployment_manifest(game.id());
            let result =
                tokio::task::spawn_blocking(move || plugins::set_ghosted(&lg, &game_dir, None, &manifest, &names, ghost)).await?;
            this.remember_plugin_list();
            this.refresh_plugins_now().await;
            let problems = result?;
            if !problems.is_empty() {
                let what = if ghost { "Failed to ghost plugins" } else { "Failed to unghost plugins" };
                this.notify(Level::Warning, format!("{what}:\n{}", problems.join("\n")));
            }
            Ok(())
        });
    }

    /// Sort the plugins with LOOT now (upstream's "Sort now").
    pub fn sort_plugins(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let _guard = this.deploy_lock.lock().await;
            let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
            let lg = game.loot().ok_or_else(|| anyhow!("{} has no plugins", game.name()))?;
            let game_dir = this.game_dir().ok_or_else(|| anyhow!("{} installation not found", game.name()))?;
            this.add_history(crate::history::PLUGINS, game.id(), crate::history::Event::PluginsSorted);
            this.dismiss_cycle_notices();
            this.mutate(|s| s.sorting_plugins = true);
            this.set_activity(Some("Sorting plugins with LOOT…".into()));
            if let Some(problem) = this.update_masterlist(game.id(), &lg).await {
                this.notify(Level::Warning, problem);
            }
            let files = this.loot_files(game.id());
            let result = tokio::task::spawn_blocking(move || -> Result<loot::Sorted> {
                plugins::sort(&lg, &game_dir, None, &files)
            })
            .await;
            this.set_activity(None);
            this.remember_plugin_list();
            this.mutate(|s| s.sorting_plugins = false);
            this.refresh_plugins_now().await;
            match result? {
                Ok(sorted) => {
                    this.store_plugin_info(game.id(), sorted.info);
                    // The masterlist may be new: the groups with it.
                    this.refresh_loot_lists();
                    let text = if sorted.changed { "LOOT sorting successful" } else { "LOOT sorting successful: the load order was already sorted" };
                    this.notify(Level::Success, text);
                    Ok(())
                }
                Err(e) => match e.downcast_ref::<Cycle>() {
                    Some(cycle) => {
                        this.report_cycle(cycle.clone());
                        Ok(())
                    }
                    None => Err(e.context("Plugins not sorted")),
                },
            }
        });
    }

    fn loot_files(&self, game_id: &str) -> LootFiles {
        LootFiles::new(&self.paths.game_root(game_id), &self.paths.root)
    }

    fn loot_context(&self) -> Result<(LootGame, PathBuf, LootFiles)> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let lg = game.loot().ok_or_else(|| anyhow!("{} has no plugins", game.name()))?;
        let game_dir = self.game_dir().ok_or_else(|| anyhow!("{} installation not found", game.name()))?;
        Ok((lg, game_dir, self.loot_files(game.id())))
    }

    fn store_plugin_info(&self, game_id: &str, info: BTreeMap<String, PluginInfo>) {
        if let Err(e) = loot::write_info(&self.paths.game_root(game_id), &info) {
            tracing::warn!("{e:#}");
        }
        self.mutate(|s| s.plugin_info = info);
    }

    /// What a deploy's plugin handling has to report.
    pub(crate) fn plugins_after_deploy(
        self: &Arc<Self>,
        multiple: Vec<(String, Vec<String>)>,
        info: Option<BTreeMap<String, PluginInfo>>,
        cycle: Option<Cycle>,
    ) {
        // The deploy wrote the plugin list.
        self.remember_plugin_list();
        for (mod_name, plugins) in multiple {
            // Upstream `notifyMultiplePlugins`.
            self.notify_with(
                Level::Info,
                format!("The mod \"{mod_name}\" contains multiple plugins"),
                vec![
                    NoteAction { label: "Show".into(), command: NoteCommand::ShowPlugins(mod_name) },
                    NoteAction { label: "Enable all".into(), command: NoteCommand::EnablePlugins(plugins) },
                ],
            );
        }
        if let (Some(info), Some(game)) = (info, self.game()) {
            self.store_plugin_info(game.id(), info);
            self.refresh_loot_lists();
        }
        if let Some(cycle) = cycle {
            self.report_cycle(cycle);
        }
    }

    fn dismiss_cycle_notices(&self) {
        let ids: Vec<u64> =
            self.snapshot().notifications.iter().filter(|n| n.actions.iter().any(|a| a.command == NoteCommand::ShowCycle)).map(|n| n.id).collect();
        for id in ids {
            self.dismiss_notification(id);
        }
    }

    /// Upstream `reportCycle`: a warning whose "More" opens the dialog.
    fn report_cycle(&self, cycle: Cycle) {
        tracing::warn!("LOOT: {cycle}");
        self.dismiss_cycle_notices();
        self.mutate(|s| s.plugin_cycle = Some(cycle));
        self.notify_with(
            Level::Warning,
            "Plugins not sorted because of cyclic rules",
            vec![NoteAction { label: "More".into(), command: NoteCommand::ShowCycle }],
        );
    }

    /// Close the cycle dialog without changing anything.
    pub fn close_cycle(&self) {
        self.mutate(|s| s.plugin_cycle = None);
    }

    /// The cycle dialog's "Apply Selected": change the rules, then sort again.
    pub fn apply_cycle_fixes(self: &Arc<Self>, fixes: Vec<CycleFix>) {
        self.close_cycle();
        if fixes.is_empty() {
            return;
        }
        self.dismiss_cycle_notices();
        let this = self.clone();
        self.spawn(async move {
            this.edit_lists_now(move |game, files| loot::apply_cycle_fixes(game, files, &fixes)).await?;
            this.sort_plugins();
            Ok(())
        });
    }

    /// Read the rules and groups into the snapshot.
    pub fn refresh_loot_lists(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move { this.edit_lists_now(|_, _| Ok(())).await });
    }

    /// Change the userlist (`edit` gets the game and the files; doing
    /// nothing just reads the lists), then read the lists back.
    async fn edit_lists_now(
        self: &Arc<Self>,
        edit: impl FnOnce(&libloot::Game, &LootFiles) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let (lg, game_dir, files) = self.loot_context()?;
        let names: Vec<String> = self.snapshot().plugins.iter().flatten().map(|r| r.name.clone()).collect();
        let _guard = self.deploy_lock.lock().await;
        let lists = tokio::task::spawn_blocking(move || -> Result<LootLists> {
            let game = loot::open(lg.game_type, &game_dir, None)?;
            edit(&game, &files)?;
            // A fresh handle: the edit's database holds what it loaded.
            let game = loot::open(lg.game_type, &game_dir, None)?;
            read_lists(&game, &files, &names)
        })
        .await??;
        self.mutate(|s| {
            for (name, (group, custom)) in &lists.plugin_groups {
                if let Some(info) = s.plugin_info.get_mut(name) {
                    info.group = Some(group.clone());
                    info.custom_group = *custom;
                }
            }
            s.loot_lists = Some(lists);
        });
        Ok(())
    }

    fn edit_userlist(self: &Arc<Self>, edit: impl FnOnce(&mut Database) -> Result<()> + Send + 'static) {
        let this = self.clone();
        self.spawn(async move { this.edit_lists_now(move |game, files| loot::edit_userlist(game, files, edit)).await });
    }

    /// Add a custom plugin rule ("Manage Rules").
    pub fn add_plugin_rule(self: &Arc<Self>, rule: UserRule) {
        self.edit_userlist(move |db| {
            if !loot::add_rule(db, &rule)? {
                bail!("Duplicate rule \"{} {} {}\"", rule.plugin, rule.kind.verb(), rule.reference);
            }
            Ok(())
        });
    }

    pub fn remove_plugin_rule(self: &Arc<Self>, rule: UserRule) {
        self.edit_userlist(move |db| loot::remove_rule(db, &rule));
    }

    /// The Group column: put a plugin in a group, or (`None`) back in the
    /// masterlist's.
    pub fn set_plugin_group(self: &Arc<Self>, plugin: String, group: Option<String>) {
        self.edit_userlist(move |db| loot::set_group(db, &plugin, group.as_deref()));
    }

    /// "Manage Groups": a new group, loading after "default".
    pub fn add_plugin_group(self: &Arc<Self>, name: String) {
        self.edit_userlist(move |db| {
            if name.trim().is_empty() {
                bail!("A group needs a name");
            }
            if !loot::add_group(db, name.trim()) {
                bail!("A group named \"{}\" exists already", name.trim());
            }
            Ok(())
        });
    }

    pub fn remove_plugin_group(self: &Arc<Self>, name: String) {
        self.edit_userlist(move |db| {
            loot::remove_group(db, &name);
            Ok(())
        });
    }

    /// "Manage Groups": `group` loads after `after`.
    pub fn add_group_rule(self: &Arc<Self>, group: String, after: String) {
        self.edit_userlist(move |db| {
            if group.eq_ignore_ascii_case(&after) {
                bail!("A group can't load after itself");
            }
            loot::add_group_rule(db, &group, &after);
            Ok(())
        });
    }

    pub fn remove_group_rule(self: &Arc<Self>, group: String, after: String) {
        self.edit_userlist(move |db| {
            loot::remove_group_rule(db, &group, &after);
            Ok(())
        });
    }

    /// "Reset Plugin Rules": only the masterlist's rules remain.
    pub fn reset_plugin_rules(self: &Arc<Self>) {
        self.edit_userlist(|db| {
            loot::reset_userlist(db);
            Ok(())
        });
    }

    /// The "LOOT Rules" profile feature. For the active profile the rules
    /// swap right away (upstream backs up the global rules and seeds the
    /// profile's copy, or saves it and restores the global ones).
    pub fn set_profile_loot_rules(self: &Arc<Self>, id: &str, on: bool) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let changed_active = self.mutate_persisted(|s| {
            let active = s.game_state.active_profile == id;
            let p = s.game_state.profiles.get_mut(id).ok_or_else(|| anyhow!("unknown profile {id}"))?;
            let changed = p.local_loot_rules != on;
            p.local_loot_rules = on;
            anyhow::Ok(active && changed)
        })?;
        self.flush();
        if changed_active && game.loot().is_some() {
            let userlist = self.loot_files(game.id()).userlist;
            let dir = self.paths.profile_dir(game.id(), id);
            if on {
                swap_userlist(&userlist, None, Some(&dir))?;
            } else {
                swap_userlist(&userlist, Some(&dir), None)?;
            }
            self.refresh_loot_lists();
        }
        Ok(())
    }

    /// The plugin list files and where the copy of what Vortex RS last wrote
    /// or accepted is kept. Only for the games upstream's plugin management
    /// handles: Morrowind's and Starfield's lists belong to their load order
    /// pages.
    fn plugin_list_copies(&self) -> Option<Vec<(PathBuf, PathBuf)>> {
        let game = self.game()?;
        let lg = game.loot().filter(|lg| lg.autosort)?;
        let game_dir = self.game_dir()?;
        let known = self.paths.game_root(game.id()).join("plugin-list");
        Some(plugins::profile_files(&lg, &game_dir).into_iter().map(|(name, live)| (live, known.join(name))).collect())
    }

    /// Remember the plugin list as it is now, as Vortex RS's own.
    pub(crate) fn remember_plugin_list(&self) {
        for (live, known) in self.plugin_list_copies().unwrap_or_default() {
            let result = if live.is_file() {
                copy_ignoring_missing(&live, &known)
            } else {
                fs::remove_file(&known).or_else(|e| if e.kind() == ErrorKind::NotFound { Ok(()) } else { Err(e) }).map_err(Into::into)
            };
            if let Err(e) = result {
                tracing::warn!("remembering the plugin list: {e:#}");
            }
        }
    }

    /// Whether another tool or the game changed the plugin list since
    /// Vortex RS last wrote it (upstream's `PluginFileConflict.ForeignChange`).
    /// The first time, the list in place is taken as it is.
    fn plugin_list_changed_outside(&self) -> bool {
        let copies = self.plugin_list_copies().unwrap_or_default();
        if copies.iter().all(|(_, known)| !known.exists()) {
            self.remember_plugin_list();
            return false;
        }
        copies.iter().any(|(live, known)| fs::read(live).ok() != fs::read(known).ok())
    }

    /// "Plugin list changed outside Vortex": keep the files as they are.
    pub fn keep_plugin_list(self: &Arc<Self>) {
        self.remember_plugin_list();
        self.mutate(|s| s.plugin_list_changed = false);
        self.refresh_plugins();
    }

    /// ... or revert to the load order Vortex RS manages.
    pub fn revert_plugin_list(self: &Arc<Self>) {
        for (live, known) in self.plugin_list_copies().unwrap_or_default() {
            let result = if known.is_file() { copy_ignoring_missing(&known, &live) } else { Ok(()) };
            if let Err(e) = result {
                self.notify(Level::Error, format!("Failed to revert the plugin list: {e:#}"));
            }
        }
        self.mutate(|s| s.plugin_list_changed = false);
        self.refresh_plugins();
    }

    /// On a profile switch: swap the userlist when either profile keeps its
    /// own LOOT rules.
    pub(crate) fn swap_loot_rules(&self, game_id: &str, old: (&str, bool), new: (&str, bool)) -> Result<()> {
        if !old.1 && !new.1 {
            return Ok(());
        }
        let userlist = self.loot_files(game_id).userlist;
        let old_dir = old.1.then(|| self.paths.profile_dir(game_id, old.0));
        let new_dir = new.1.then(|| self.paths.profile_dir(game_id, new.0));
        swap_userlist(&userlist, old_dir.as_deref(), new_dir.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_with_their_own_rules_swap_the_userlist() {
        let tmp = tempfile::tempdir().unwrap();
        let userlist = tmp.path().join("skyrimse").join("userlist.yaml");
        fs::create_dir_all(userlist.parent().unwrap()).unwrap();
        fs::write(&userlist, "global").unwrap();
        let (a, b) = (tmp.path().join("profiles/a"), tmp.path().join("profiles/b"));

        // Into a profile with its own rules: seeded from the global ones.
        swap_userlist(&userlist, None, Some(&a)).unwrap();
        assert_eq!(fs::read_to_string(a.join("userlist.yaml")).unwrap(), "global");
        fs::write(&userlist, "a's rules").unwrap();
        // From one such profile to another.
        swap_userlist(&userlist, Some(&a), Some(&b)).unwrap();
        assert_eq!(fs::read_to_string(a.join("userlist.yaml")).unwrap(), "a's rules");
        assert_eq!(fs::read_to_string(&userlist).unwrap(), "a's rules", "b starts from what is in place");
        fs::write(&userlist, "b's rules").unwrap();
        // Back to a profile without: the global rules return.
        swap_userlist(&userlist, Some(&b), None).unwrap();
        assert_eq!(fs::read_to_string(&userlist).unwrap(), "global");
        // And into a again: its own rules.
        swap_userlist(&userlist, None, Some(&a)).unwrap();
        assert_eq!(fs::read_to_string(&userlist).unwrap(), "a's rules");
        assert_eq!(fs::read_to_string(global_backup(&userlist)).unwrap(), "global");
    }
}
