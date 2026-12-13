//! Profiles (port of the `profile_management` extension, reduced): each game
//! has named profiles, each with its own enabled mods and load order files.
//! Mods are installed once and shared; switching a profile changes which are
//! enabled and redeploys.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;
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
fn saved_name(relative: &str) -> String {
    relative.replace(['/', '\\'], "__")
}

/// Leave one profile for another: copy the game's profile files into
/// `save_to`, then put `restore_from`'s copies in their place. A file the
/// new profile has no copy of is removed, so it starts from the game's
/// default (as a new profile starts with an empty load order upstream).
pub(crate) fn swap_profile_files(game_dir: &Path, files: &[&str], save_to: &Path, restore_from: &Path) -> Result<()> {
    for relative in files {
        let live = game_dir.join(relative);
        let name = saved_name(relative);
        let saved = save_to.join(&name);
        if live.is_file() {
            fs::create_dir_all(save_to).with_context(|| format!("creating {}", save_to.display()))?;
            fs::copy(&live, &saved).with_context(|| format!("saving {}", live.display()))?;
        } else {
            remove_if_present(&saved)?;
        }
        let stored = restore_from.join(&name);
        if stored.is_file() {
            if let Some(parent) = live.parent() {
                fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
            }
            fs::copy(&stored, &live).with_context(|| format!("restoring {}", live.display()))?;
        } else {
            remove_if_present(&live)?;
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
            let files = game.profile_files();
            let save_to = self.paths.profile_dir(game.id(), &previous);
            let restore_from = self.paths.profile_dir(game.id(), id);
            tokio::task::spawn_blocking(move || swap_profile_files(&game_dir, files, &save_to, &restore_from))
                .await?
                .context("swapping the profiles' load order files")?;
        }
        self.flush();
        Ok(true)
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

    pub fn rename_profile(&self, id: &str, name: &str) -> Result<()> {
        self.mutate_persisted(|s| s.game_state.rename_profile(id, name))?;
        self.flush();
        Ok(())
    }

    /// Delete an inactive profile and its saved load order files. Mods stay installed.
    pub fn remove_profile(&self, id: &str) -> Result<()> {
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let removed = self.mutate_persisted(|s| s.game_state.remove_profile(id))?;
        self.flush();
        let dir = self.paths.profile_dir(game.id(), id);
        if let Err(e) = fs::remove_dir_all(&dir)
            && e.kind() != ErrorKind::NotFound
        {
            tracing::warn!(error = %e, "removing {}", dir.display());
        }
        self.notify(Level::Info, format!("Deleted profile \"{}\"", removed.name));
        Ok(())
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
        let files = ["archive/pc/mod/modlist.txt", "V2077/modlist.txt"];
        fs::create_dir_all(game.path().join("archive/pc/mod")).unwrap();
        fs::write(game.path().join("archive/pc/mod/modlist.txt"), "a1").unwrap();

        // Leaving A for a new profile B: A's file is kept, B starts without one.
        swap_profile_files(game.path(), &files, &a, &b).unwrap();
        assert_eq!(fs::read_to_string(a.join("archive__pc__mod__modlist.txt")).unwrap(), "a1");
        assert!(!a.join("V2077__modlist.txt").exists());
        assert!(!game.path().join("archive/pc/mod/modlist.txt").exists());

        // B writes its own orders; going back to A restores A's and removes B's REDmod list.
        fs::write(game.path().join("archive/pc/mod/modlist.txt"), "b1").unwrap();
        fs::create_dir_all(game.path().join("V2077")).unwrap();
        fs::write(game.path().join("V2077/modlist.txt"), "b2").unwrap();
        swap_profile_files(game.path(), &files, &b, &a).unwrap();
        assert_eq!(fs::read_to_string(game.path().join("archive/pc/mod/modlist.txt")).unwrap(), "a1");
        assert!(!game.path().join("V2077/modlist.txt").exists());
        assert_eq!(fs::read_to_string(b.join("V2077__modlist.txt")).unwrap(), "b2");

        // And back to B.
        swap_profile_files(game.path(), &files, &a, &b).unwrap();
        assert_eq!(fs::read_to_string(game.path().join("archive/pc/mod/modlist.txt")).unwrap(), "b1");
        assert_eq!(fs::read_to_string(game.path().join("V2077/modlist.txt")).unwrap(), "b2");
    }
}
