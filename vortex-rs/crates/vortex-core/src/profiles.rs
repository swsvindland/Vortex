//! Profiles (port of the `profile_management` extension, reduced): each game
//! has named profiles, each with its own enabled mods and load order files.
//! Mods are installed once and shared; switching a profile changes which are
//! enabled and redeploys.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};

use crate::engine::{Engine, Level};

/// Where a collection install goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProfileTarget {
    /// The profile made for this collection if there is one (resuming, or a
    /// new revision), else a new profile when the curator recommends one,
    /// else the active profile.
    #[default]
    Auto,
    /// The active profile.
    Current,
    /// Always a new profile, named after the collection.
    New,
}

impl ProfileTarget {
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "current" => Some(Self::Current),
            "new" => Some(Self::New),
            _ => None,
        }
    }
}

/// `game/path/file.txt` → `game__path__file.txt`: one folder per profile.
pub(crate) fn saved_name(relative: &str) -> String {
    relative.replace(['/', '\\'], "__")
}

/// Leave one profile for another: copy the game's profile files into
/// `save_to`, then put `restore_from`'s copies in their place. A file the
/// new profile has no copy of is removed, so it starts from the game's
/// default (as a new profile starts with an empty load order upstream).
/// `files` are (name of the profile's copy, live file).
pub(crate) fn swap_profile_files(files: &[(String, PathBuf)], save_to: &Path, restore_from: &Path) -> Result<()> {
    for (name, live) in files {
        let live = live.as_path();
        let saved = save_to.join(name);
        if live.is_file() {
            fs::create_dir_all(save_to).with_context(|| format!("creating {}", save_to.display()))?;
            fs::copy(live, &saved).with_context(|| format!("saving {}", live.display()))?;
        } else {
            remove_if_present(&saved)?;
        }
        let stored = restore_from.join(name);
        if stored.is_file() {
            if let Some(parent) = live.parent() {
                fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
            }
            fs::copy(&stored, live).with_context(|| format!("restoring {}", live.display()))?;
        } else {
            remove_if_present(live)?;
        }
    }
    Ok(())
}

fn remove_if_present(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e).with_context(|| format!("removing {}", path.display())),
        _ => Ok(()),
    }
}

impl Engine {
    /// Switch to a profile from the UI: refused while a collection installs,
    /// then deploys the new profile's mods.
    pub fn switch_profile(self: &Arc<Self>, id: &str) {
        let id = id.to_string();
        let this = self.clone();
        self.spawn(async move { this.switch_profile_async(&id).await });
    }

    pub async fn switch_profile_async(self: &Arc<Self>, id: &str) -> Result<()> {
        if self.snapshot().installs.iter().any(|i| i.stage.is_running()) {
            bail!("Wait for the collection install to finish before switching profiles");
        }
        if self.activate_profile(id).await? {
            let name = self.snapshot().game_state.active_profile().map(|p| p.name.clone()).unwrap_or_default();
            if self.game_dir().is_some() {
                self.deploy_now().await.context("deploying the profile's mods")?;
            }
            self.notify(Level::Success, format!("Switched to profile \"{name}\""));
        }
        Ok(())
    }

    /// A profile by id, or by name (case ignored).
    pub fn find_profile(&self, id_or_name: &str) -> Option<String> {
        let s = self.snapshot();
        let profiles = &s.game_state.profiles;
        if profiles.contains_key(id_or_name) {
            return Some(id_or_name.to_string());
        }
        profiles.values().find(|p| p.name.eq_ignore_ascii_case(id_or_name.trim())).map(|p| p.id.clone())
    }

    /// Make `id` the active profile and swap the game's profile files. Does
    /// not deploy: the caller does (the game keeps the old profile's files
    /// until then, so `needs_deploy` is set). `Ok(false)` if it was active.
    pub(crate) async fn activate_profile(self: &Arc<Self>, id: &str) -> Result<bool> {
        let _guard = self.deploy_lock.lock().await;
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let previous = self.snapshot().game_state.active_profile.clone();
        let features = |pid: &str| {
            let s = self.snapshot();
            s.game_state.profiles.get(pid).map(|p| (p.local_game_settings, p.local_saves)).unwrap_or_default()
        };
        let (old_settings, _) = features(&previous);
        let (new_settings, new_saves) = features(id);
        let loot_rules = |pid: &str| self.snapshot().game_state.profiles.get(pid).is_some_and(|p| p.local_loot_rules);
        let (old_rules, new_rules) = (loot_rules(&previous), loot_rules(id));
        let local = self.local_settings(game.as_ref());
        // Upstream refuses profiles with their own settings until the game
        // has run once and written its INIs.
        if let Some((settings, my_games, _)) = &local
            && (old_settings || new_settings)
            && previous != id
        {
            let missing = crate::game_settings::missing_files(settings, my_games);
            if !missing.is_empty() {
                bail!("An error occurred activating profile: {}", crate::game_settings::missing_message(&missing));
            }
        }
        let changed = self.mutate_persisted(|s| {
            let changed = s.game_state.switch_profile(id)?;
            if changed {
                s.needs_deploy = true;
            }
            Ok::<_, anyhow::Error>(changed)
        })?;
        if !changed {
            return Ok(false);
        }
        if let Some(game_dir) = self.game_dir() {
            let files = game.profile_files(&game_dir);
            let save_to = self.paths.profile_dir(game.id(), &previous);
            let restore_from = self.paths.profile_dir(game.id(), id);
            tokio::task::spawn_blocking(move || swap_profile_files(&files, &save_to, &restore_from))
                .await?
                .context("swapping the profiles' load order files")?;
        }
        if game.loot().is_some() {
            // Profiles with their own LOOT rules (upstream `swapUserlistForProfile`).
            self.swap_loot_rules(game.id(), (&previous, old_rules), (id, new_rules))
                .context("swapping the profiles' LOOT rules")?;
            // The new profile's plugin list is Vortex RS's own.
            self.remember_plugin_list();
        }
        if let Some((settings, my_games, backup)) = local {
            let leaving = old_settings.then(|| self.paths.profile_dir(game.id(), &previous));
            let entering = new_settings.then(|| self.paths.profile_dir(game.id(), id));
            let applied = crate::game_settings::applied_settings(&settings, id, new_saves);
            let tweaks = self.ini_tweaks_for_bake(&settings.file_names());
            tokio::task::spawn_blocking(move || {
                crate::game_settings::swap_settings(&settings, &my_games, &backup, leaving.as_deref(), entering.as_deref())
                    .context("failed to swap game settings file")?;
                crate::game_settings::bake_with_tweaks(&settings, &my_games, &tweaks, &applied).context("Failed to bake settings files")
            })
            .await??;
        }
        self.flush();
        Ok(true)
    }

    /// The game's settings files, its My Games folder, and where the shared
    /// settings are kept while a profile's own are in place.
    pub(crate) fn local_settings(
        &self,
        game: &dyn crate::games::GameSupport,
    ) -> Option<(crate::game_settings::SettingsFiles, PathBuf, PathBuf)> {
        let store = self.snapshot().game.as_ref().and_then(|g| g.store.clone());
        let settings = game.game_settings(store.as_ref())?;
        let my_games = crate::game_settings::my_games_root(&self.game_dir().unwrap_or_default()).join(settings.my_games);
        Some((settings, my_games, self.paths.game_root(game.id()).join("game-settings-backup")))
    }

    /// The profile's "Game Settings" and "Save Games" (upstream profile
    /// features). Turning "Save Games" on or off for the active profile
    /// points the game at the profile's saves right away; its own settings
    /// take effect when the profile is next switched to (as upstream).
    pub fn set_profile_features(&self, id: &str, local_game_settings: bool, local_saves: bool) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let (active, saves_changed) = self.mutate_persisted(|s| {
            let active = s.game_state.active_profile == id;
            let p = s.game_state.profiles.get_mut(id).ok_or_else(|| anyhow!("unknown profile {id}"))?;
            let saves_changed = p.local_saves != local_saves;
            p.local_game_settings = local_game_settings;
            p.local_saves = local_saves;
            anyhow::Ok((active, saves_changed))
        })?;
        self.flush();
        if active
            && saves_changed
            && let Some((settings, my_games, _)) = self.local_settings(game.as_ref())
        {
            let applied = crate::game_settings::applied_settings(&settings, id, local_saves);
            let tweaks = self.ini_tweaks_for_bake(&settings.file_names());
            crate::game_settings::bake_with_tweaks(&settings, &my_games, &tweaks, &applied).context("Failed to bake settings files")?;
        }
        Ok(())
    }

    /// Write the game's INIs with Vortex's settings for the active profile
    /// (upstream's `bake-settings`, after every deploy).
    pub(crate) async fn bake_settings(&self) -> Result<()> {
        let Some(game) = self.game() else { return Ok(()) };
        let Some((settings, my_games, _)) = self.local_settings(game.as_ref()) else { return Ok(()) };
        let (id, saves) = {
            let s = self.snapshot();
            (s.game_state.active_profile.clone(), s.game_state.active_profile().is_some_and(|p| p.local_saves))
        };
        let applied = crate::game_settings::applied_settings(&settings, &id, saves);
        // The enabled mods' and collections' INI tweaks (upstream `ini_prep`).
        let tweaks = self.ini_tweaks_for_bake(&settings.file_names());
        tokio::task::spawn_blocking(move || crate::game_settings::bake_with_tweaks(&settings, &my_games, &tweaks, &applied)).await?
    }

    /// Put the user's own INIs back (upstream `purgeChanges`, on purge).
    pub(crate) async fn purge_settings(&self) -> Result<()> {
        let Some(game) = self.game() else { return Ok(()) };
        let Some((settings, my_games, _)) = self.local_settings(game.as_ref()) else { return Ok(()) };
        tokio::task::spawn_blocking(move || crate::game_settings::purge(&settings, &my_games)).await?
    }

    /// Backdate the game's own archives so loose files from mods win
    /// (upstream archive invalidation's "archive-backdate", on game
    /// activation).
    pub(crate) fn backdate_archives(self: &Arc<Self>) {
        let Some(game) = self.game() else { return };
        let Some(game_dir) = self.game_dir() else { return };
        let store = self.snapshot().game.as_ref().and_then(|g| g.store.clone());
        let Some(invalidation) = game.game_settings(store.as_ref()).and_then(|s| s.invalidation) else { return };
        let data = game_dir.join(game.mod_path());
        let this = self.clone();
        self.spawn(async move {
            match tokio::task::spawn_blocking(move || crate::game_settings::backdate_archives(&data, &invalidation)).await? {
                Ok(0) => {}
                Ok(n) => tracing::info!("Updated timestamps on {n} archive files for game {}", game.id()),
                Err(e) => this.notify(Level::Error, format!("Failed to read bsa/ba2 files: {e:#}")),
            }
            anyhow::Ok(())
        });
    }

    /// Add an empty profile, or one with the active profile's mods enabled.
    pub fn create_profile(&self, name: &str, copy_from: Option<&str>) -> Result<String> {
        if name.trim().is_empty() {
            bail!("A profile needs a name");
        }
        let id = self.mutate_persisted(|s| s.game_state.create_profile(name, copy_from, None));
        self.flush();
        Ok(id)
    }

    /// A new, empty profile for a collection, named after it (upstream's
    /// "Create new profile" in the collection install dialog). Not activated.
    pub fn create_collection_profile(&self, slug: &str, name: &str) -> String {
        let id = self.mutate_persisted(|s| s.game_state.create_profile(name, None, Some(slug.to_string())));
        self.flush();
        id
    }

    pub fn rename_profile(&self, id: &str, name: &str) -> Result<()> {
        self.mutate_persisted(|s| s.game_state.rename_profile(id, name))?;
        self.flush();
        Ok(())
    }

    /// Delete an inactive profile and its saved load order files. Mods stay
    /// installed. Returns the profile's own save games folder, if it had one
    /// with something in it: upstream asks whether to remove it.
    pub fn remove_profile(&self, id: &str) -> Result<Option<PathBuf>> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let removed = self.mutate_persisted(|s| s.game_state.remove_profile(id))?;
        let saves = self
            .local_settings(game.as_ref())
            .filter(|_| removed.local_saves)
            .map(|(settings, my_games, _)| crate::saves::saves_dir(&my_games, &settings, &removed.id, true))
            .filter(|dir| fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()));
        self.flush();
        let dir = self.paths.profile_dir(game.id(), id);
        if let Err(e) = fs::remove_dir_all(&dir)
            && e.kind() != ErrorKind::NotFound
        {
            tracing::warn!(error = %e, "removing {}", dir.display());
        }
        self.notify(Level::Info, format!("Deleted profile \"{}\"", removed.name));
        Ok(saves)
    }

    /// Remove a deleted profile's save games folder (upstream "Remove" in
    /// the "Profile deleted" question). Only a profile's own folder under
    /// the game's `Saves`.
    pub fn remove_profile_saves(&self, dir: &Path) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let (settings, my_games, _) = self.local_settings(game.as_ref()).ok_or_else(|| anyhow!("this game has no save games"))?;
        if dir.parent() != Some(crate::saves::saves_dir(&my_games, &settings, "", false).as_path()) {
            bail!("{} is not a profile's save games folder", dir.display());
        }
        let profile = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if self.snapshot().game_state.profiles.contains_key(&profile) {
            bail!("the profile still exists");
        }
        fs::remove_dir_all(dir).with_context(|| format!("Failed to remove savegame {}", dir.display()))
    }

    /// Pick (and activate) the profile a collection installs into. Returns
    /// the profile's name when it changed.
    pub(crate) async fn profile_for_collection(
        self: &Arc<Self>,
        slug: &str,
        name: &str,
        target: ProfileTarget,
        recommends_new: bool,
    ) -> Result<Option<String>> {
        let (existing, active) = {
            let s = self.snapshot();
            let existing = s
                .game_state
                .profiles
                .values()
                .filter(|p| p.collection.as_deref() == Some(slug))
                .max_by_key(|p| p.last_activated)
                .map(|p| p.id.clone());
            (existing, s.game_state.active_profile.clone())
        };
        // `None`: make a new one.
        let chosen: Option<String> = match (target, existing) {
            (ProfileTarget::Current, _) => return Ok(None),
            (ProfileTarget::Auto, Some(id)) => Some(id),
            (ProfileTarget::Auto, None) if !recommends_new => return Ok(None),
            (ProfileTarget::Auto | ProfileTarget::New, _) => None,
        };
        if chosen.as_deref() == Some(active.as_str()) {
            return Ok(None);
        }
        // Switching under a running install would move its mods to the wrong profile.
        if self.snapshot().installs.iter().any(|i| i.slug != slug && i.stage.is_running()) {
            bail!("Another collection is still installing. Start this one when it is done, so each goes into its own profile.");
        }
        let id = match chosen {
            Some(id) => id,
            None => self.mutate_persisted(|s| s.game_state.create_profile(name, None, Some(slug.to_string()))),
        };
        self.activate_profile(&id).await?;
        let profile = self.snapshot().game_state.active_profile().map(|p| p.name.clone()).unwrap_or_default();
        self.notify(Level::Info, format!("Installing into profile \"{profile}\""));
        Ok(Some(profile))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swaps_profile_files() {
        let game = tempfile::tempdir().unwrap();
        let store = tempfile::tempdir().unwrap();
        let (a, b) = (store.path().join("a"), store.path().join("b"));
        let files = crate::games::in_game_dir(game.path(), &["archive/pc/mod/modlist.txt", "V2077/modlist.txt"]);
        fs::create_dir_all(game.path().join("archive/pc/mod")).unwrap();
        fs::write(game.path().join("archive/pc/mod/modlist.txt"), "a1").unwrap();

        // Leaving A for a new profile B: A's file is kept, B starts without one.
        swap_profile_files(&files, &a, &b).unwrap();
        assert_eq!(fs::read_to_string(a.join("archive__pc__mod__modlist.txt")).unwrap(), "a1");
        assert!(!a.join("V2077__modlist.txt").exists());
        assert!(!game.path().join("archive/pc/mod/modlist.txt").exists());

        // B writes its own orders; going back to A restores A's and removes B's REDmod list.
        fs::write(game.path().join("archive/pc/mod/modlist.txt"), "b1").unwrap();
        fs::create_dir_all(game.path().join("V2077")).unwrap();
        fs::write(game.path().join("V2077/modlist.txt"), "b2").unwrap();
        swap_profile_files(&files, &b, &a).unwrap();
        assert_eq!(fs::read_to_string(game.path().join("archive/pc/mod/modlist.txt")).unwrap(), "a1");
        assert!(!game.path().join("V2077/modlist.txt").exists());
        assert_eq!(fs::read_to_string(b.join("V2077__modlist.txt")).unwrap(), "b2");

        // And back to B.
        swap_profile_files(&files, &a, &b).unwrap();
        assert_eq!(fs::read_to_string(game.path().join("archive/pc/mod/modlist.txt")).unwrap(), "b1");
        assert_eq!(fs::read_to_string(game.path().join("V2077/modlist.txt")).unwrap(), "b2");
    }
}
