//! The managed games: several can be managed at once and one is active, as
//! in upstream, where a game is managed while it has a profile and choosing
//! another one (`Spine.tsx`, `GamePicker.tsx`) leaves the rest as they are.
//!
//! Profiles are part of a game's saved state here, so a game is managed
//! while it has a `state.json`.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::engine::{CollectionInstall, DeploySummary, Engine, GameInfo, Level};
use crate::games;

/// What the window shows about a game that isn't saved, kept while another
/// game is the active one.
#[derive(Default)]
pub(crate) struct Parked {
    installs: Vec<CollectionInstall>,
    needs_deploy: bool,
    last_deploy: Option<DeploySummary>,
}

impl Engine {
    /// Look up the managed games again: those with saved state, and the active one.
    pub fn refresh_managed_games(&self) {
        let active = self.snapshot().game.as_ref().map(|g| g.id.clone());
        let mut managed: Vec<GameInfo> = games::all()
            .iter()
            .filter(|g| active.as_deref() == Some(g.id()) || self.paths.game_state(g.id()).is_file())
            .map(|g| {
                let found = self.locate_game(g.id());
                GameInfo { id: g.id().to_string(), name: g.name().to_string(), dir: found.dir, store: found.store }
            })
            .collect();
        managed.sort_by_key(|g| g.name.to_lowercase());
        self.mutate(|s| s.managed_games = managed);
    }

    /// Why another game can't be chosen right now: what runs works on the
    /// active game's mods and folder.
    pub fn game_switch_blocked(&self) -> Option<String> {
        // Deploying, purging and switching profiles hold this for long;
        // reading the load order after a game was chosen only for a moment.
        let started = Instant::now();
        let mut locked = self.deploy_lock.try_lock().is_err();
        while locked && started.elapsed() < Duration::from_millis(500) {
            std::thread::sleep(Duration::from_millis(5));
            locked = self.deploy_lock.try_lock().is_err();
        }
        let s = self.snapshot();
        if s.installs.iter().any(|i| i.stage.is_running()) {
            return Some("Wait for the collection install to finish, or cancel it,".into());
        }
        if let Some(r) = &s.removal {
            return Some(format!("Wait until {} is removed", r.name));
        }
        if s.external_changes.is_some() {
            return Some("Answer the question about files changed outside Vortex RS".into());
        }
        if s.transfer.is_some() {
            return Some("Wait for the folder to be moved".into());
        }
        if let Some(activity) = &s.activity {
            return Some(format!("Wait for this to finish ({})", activity.trim_end_matches('…')));
        }
        (s.deploying || locked).then(|| "Wait for the deployment to finish".into())
    }

    /// `false` (with a notification) when the active game has to stay for now.
    pub(crate) fn may_switch_to(&self, name: &str) -> bool {
        match self.game_switch_blocked() {
            Some(why) => {
                self.notify(Level::Warning, format!("{why} before switching to {name}."));
                false
            }
            None => true,
        }
    }

    /// Put what is shown about `from` aside and bring back what was shown about `to`.
    pub(crate) fn swap_parked(self: &Arc<Self>, from: &str, to: &str) {
        let mut parked = self.parked.lock();
        let back = parked.remove(to).unwrap_or_default();
        let aside = self.mutate(|s| Parked {
            installs: std::mem::replace(&mut s.installs, back.installs),
            needs_deploy: std::mem::replace(&mut s.needs_deploy, back.needs_deploy),
            last_deploy: std::mem::replace(&mut s.last_deploy, back.last_deploy),
        });
        parked.insert(from.to_string(), aside);
        drop(parked);
        // Dialogs and lists about the other game's mods.
        self.mutate(|s| {
            s.collection_updates.clear();
            s.collection_removal = None;
            s.overlays.clear();
            s.tool_icons.clear();
            s.game_icon = None;
            s.conflicts = None;
            s.rule_cycles.clear();
        });
    }

    /// A game chosen for the first time has no state file yet: write one, so
    /// that it stays managed when another game is chosen.
    pub(crate) fn keep_managed(&self, id: &str) {
        if !self.paths.game_state(id).is_file() && !self.game_state_broken(id) {
            self.dirty.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use crate::engine::{CollectionInstall, Engine, InstallStage};
    use crate::state::{AppPaths, ModEntry, Settings};

    const CYBERPUNK: &str = "cyberpunk2077";
    const SKYRIM: &str = "skyrimse";

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    /// Fake Cyberpunk and Skyrim SE installations and an empty data folder.
    fn setup(tmp: &Path, active: Option<&str>) -> AppPaths {
        for f in crate::games::by_id(CYBERPUNK).unwrap().required_files() {
            touch(&tmp.join("cp").join(f));
        }
        for f in crate::games::by_id(SKYRIM).unwrap().required_files() {
            touch(&tmp.join("sky").join(f));
        }
        let paths = AppPaths { root: tmp.join("data") };
        let mut settings = Settings { active_game: active.map(str::to_string), reuse_vortex_downloads: false, ..Default::default() };
        settings.game_paths.insert(CYBERPUNK.into(), tmp.join("cp"));
        settings.game_paths.insert(SKYRIM.into(), tmp.join("sky"));
        std::fs::create_dir_all(&paths.root).unwrap();
        settings.save(&paths).unwrap();
        paths
    }

    fn managed(engine: &Engine) -> Vec<String> {
        engine.snapshot().managed_games.iter().map(|g| g.id.clone()).collect()
    }

    fn active(engine: &Engine) -> Option<String> {
        engine.snapshot().game.as_ref().map(|g| g.id.clone())
    }

    #[test]
    fn choosing_a_second_game_keeps_the_first_managed() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = setup(tmp.path(), None);
        let engine = Engine::with_paths(paths.clone()).unwrap();
        // No game is managed until one is chosen.
        assert_eq!(active(&engine), None);
        assert!(managed(&engine).is_empty());

        assert!(engine.select_game(CYBERPUNK));
        engine.mutate_persisted(|s| s.game_state.mods.insert("m".into(), ModEntry::new_for_test("m")));
        engine.mutate(|s| s.needs_deploy = true);
        assert!(engine.select_game(SKYRIM), "{:?}", engine.snapshot().notifications.iter().map(|n| n.text.clone()).collect::<Vec<_>>());
        assert_eq!(active(&engine).as_deref(), Some(SKYRIM));
        assert_eq!(managed(&engine), [CYBERPUNK, SKYRIM]);
        assert!(engine.snapshot().game_state.mods.is_empty(), "Skyrim has its own mods");
        assert!(!engine.snapshot().needs_deploy, "nothing to apply for Skyrim");

        // Back again: its mods and its pending deployment are as they were.
        assert!(engine.select_game(CYBERPUNK));
        assert_eq!(managed(&engine), [CYBERPUNK, SKYRIM]);
        assert!(engine.snapshot().game_state.mods.contains_key("m"));
        assert!(engine.snapshot().needs_deploy);

        // And after a restart (the background saver keeps this engine, and
        // its lock on the data folder: start from a copy).
        engine.flush();
        let again = AppPaths { root: tmp.path().join("again") };
        for id in [CYBERPUNK, SKYRIM] {
            std::fs::create_dir_all(again.game_root(id)).unwrap();
            std::fs::copy(paths.game_state(id), again.game_state(id)).unwrap();
        }
        std::fs::copy(paths.root.join("settings.json"), again.root.join("settings.json")).unwrap();
        let engine = Engine::with_paths(again).unwrap();
        assert_eq!(active(&engine).as_deref(), Some(CYBERPUNK));
        assert_eq!(managed(&engine), [CYBERPUNK, SKYRIM]);
    }

    /// A full disk: the mod list stayed unsaved, and nobody was told.
    #[test]
    fn a_failed_save_is_tried_again_and_told_once() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = setup(tmp.path(), Some(CYBERPUNK));
        let engine = Engine::with_paths(paths.clone()).unwrap();
        engine.flush();
        // A folder in the file's place can't be written over.
        let file = paths.game_state(CYBERPUNK);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        let told = || engine.snapshot().notifications.iter().filter(|n| n.text.contains("could not be saved")).count();

        engine.mutate_persisted(|s| s.game_state.mods.insert("m".into(), ModEntry::new_for_test("m")));
        engine.flush();
        engine.flush();
        assert_eq!(told(), 1);
        assert!(!engine.select_game(SKYRIM), "the changes are only in memory");
        assert_eq!(active(&engine).as_deref(), Some(CYBERPUNK));

        std::fs::remove_dir(&file).unwrap();
        engine.flush();
        assert_eq!(told(), 0, "the message goes once it is saved");
        let saved = crate::state::GameState::try_load(&paths, CYBERPUNK).unwrap();
        assert!(saved.mods.contains_key("m"), "without another change to the list");
        assert!(engine.select_game(SKYRIM));
    }

    #[test]
    fn a_running_collection_install_keeps_its_game() {
        let tmp = tempfile::tempdir().unwrap();
        let paths = setup(tmp.path(), Some(CYBERPUNK));
        let engine = Engine::with_paths(paths).unwrap();
        let set_stage = |stage: InstallStage| {
            engine.mutate(|s| {
                let mut i = CollectionInstall::new("test", 1, Arc::new(AtomicBool::new(false)));
                i.stage = stage;
                s.installs = vec![i];
            })
        };
        set_stage(InstallStage::Installing);
        assert!(!engine.select_game(SKYRIM), "its mods would end up in the other game");
        assert_eq!(active(&engine).as_deref(), Some(CYBERPUNK));
        assert!(engine.snapshot().notifications.iter().any(|n| n.text.contains("Skyrim")), "says why");

        // A finished one is put aside and comes back with its game.
        set_stage(InstallStage::Failed);
        assert!(engine.select_game(SKYRIM));
        assert!(engine.snapshot().installs.is_empty());
        assert!(engine.select_game(CYBERPUNK));
        assert_eq!(engine.snapshot().installs.len(), 1);
    }
}
