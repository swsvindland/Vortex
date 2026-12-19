//! Upstream `recovery`'s "Reset to manifest": enable the mods the last
//! deployment placed files of, disable the others. (Its backups and the
//! Workarounds settings are `backups.rs` and `storage_ops.rs`.)

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::anyhow;

use crate::engine::{Engine, Level};
use crate::question::Question;

impl Engine {
    /// The mods with files in the last deployment's manifest.
    pub fn mods_in_manifest(&self) -> BTreeSet<String> {
        let Some(game) = self.snapshot().game.as_ref().map(|g| g.id.clone()) else { return BTreeSet::new() };
        crate::deploy::read_manifest(&self.paths.deployment_manifest(&game))
            .ok()
            .flatten()
            .map(|m| m.files.into_values().map(|f| f.mod_id).collect())
            .unwrap_or_default()
    }

    /// The mods whose enabled state differs from the last deployment's
    /// (collections, which have no files, stay as they are).
    pub(crate) fn reset_to_manifest_now(&self, deployed: &BTreeSet<String>) -> usize {
        self.mutate_persisted(|s| {
            let mut changed = 0;
            for m in s.game_state.mods.values_mut().filter(|m| m.mod_type != "collection") {
                let enabled = deployed.contains(&m.id);
                if m.enabled != enabled {
                    m.enabled = enabled;
                    if enabled {
                        m.attributes.insert("enabledTime".into(), serde_json::json!(chrono::Utc::now().timestamp_millis()));
                    }
                    changed += 1;
                }
            }
            if changed > 0 {
                s.needs_deploy = true;
            }
            changed
        })
    }

    /// The Mods page's "Reset to manifest" (upstream `resetToManifest`).
    pub fn reset_to_manifest(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            if this.snapshot().game.is_none() {
                return Err(anyhow!("no game selected"));
            }
            let deployed = this.mods_in_manifest();
            if deployed.is_empty() {
                this.notify(Level::Info, "No mods currently deployed");
            }
            let answer = this
                .ask(Question::new(
                    "Reset to last deployment",
                    "This will enable all mods that were enabled for the last deployment and disable all that weren't. \
                     It doesn't revert anything else like mod order rules.",
                    &["Cancel", "Continue"],
                ))
                .await;
            if answer.is("Continue") {
                this.reset_to_manifest_now(&deployed);
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use crate::deploy::{DeployMethod, Manifest, ManifestFile};
    use crate::engine::Engine;
    use crate::state::{AppPaths, ModEntry, Settings};

    #[test]
    fn reset_follows_the_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let game_dir = tmp.path().join("game");
        let exe = game_dir.join("bin/x64/Cyberpunk2077.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"exe").unwrap();
        let paths = AppPaths { root: root.clone() };
        let mut settings = Settings { active_game: Some("cyberpunk2077".into()), reuse_vortex_downloads: false, ..Default::default() };
        settings.game_paths.insert("cyberpunk2077".into(), game_dir.clone());
        std::fs::create_dir_all(&root).unwrap();
        settings.save(&paths).unwrap();
        let engine = Engine::with_paths(paths.clone()).unwrap();
        assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch the real game");
        assert!(engine.mods_in_manifest().is_empty());

        engine.mutate_persisted(|s| {
            for (id, enabled) in [("deployed-off", false), ("deployed-on", true), ("new-on", true), ("new-off", false)] {
                let mut m = ModEntry::new_for_test(id);
                m.enabled = enabled;
                s.game_state.mods.insert(id.into(), m);
            }
            let mut c = ModEntry::new_for_test("coll");
            c.mod_type = "collection".into();
            s.game_state.mods.insert("coll".into(), c);
        });
        let mut manifest = Manifest {
            game_dir: game_dir.clone(),
            method: DeployMethod::Hardlink,
            staging: None,
            files: Default::default(),
            backups: Default::default(),
            created_dirs: Default::default(),
            deployed_at: None,
            adopted: Vec::new(),
        };
        for id in ["deployed-off", "deployed-on"] {
            let file = ManifestFile { mod_id: id.into(), source: root.join(id), size: 1, mtime: None, file_id: None };
            manifest.files.insert(game_dir.join(id), file);
        }
        crate::fsops::write_json_atomic(&paths.deployment_manifest("cyberpunk2077"), &manifest).unwrap();
        let deployed = engine.mods_in_manifest();
        assert_eq!(deployed.iter().map(String::as_str).collect::<Vec<_>>(), ["deployed-off", "deployed-on"]);

        assert_eq!(engine.reset_to_manifest_now(&deployed), 2);
        let s = engine.snapshot();
        let enabled = |id: &str| s.game_state.mods[id].enabled;
        assert!(enabled("deployed-off") && enabled("deployed-on") && !enabled("new-on") && !enabled("new-off"));
        assert!(enabled("coll"), "collections are left alone");
        assert!(s.needs_deploy);
    }
}
