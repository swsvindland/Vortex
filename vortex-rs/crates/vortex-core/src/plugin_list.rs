//! The plugins page's engine side (Bethesda games; upstream
//! `gamebryo_plugin_management`'s plugin list and "Sort now").

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow};

use crate::engine::{Engine, Level};
use crate::games::gamebryo::{loot, plugins};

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
        let mods: Vec<(String, PathBuf)> = self
            .snapshot()
            .game_state
            .mods
            .values()
            .filter(|m| m.enabled && m.mod_type.is_empty())
            .map(|m| (m.name.clone(), staging.join(&m.id)))
            .collect();
        let rows = tokio::task::spawn_blocking(move || {
            let providers = plugins::providers(mods.iter().map(|(n, p)| (n.as_str(), p.as_path())));
            plugins::list(&lg, &game_dir, None, &providers)
        })
        .await
        .map_err(|e| anyhow!("{e}"))
        .and_then(|r| r);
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

    /// Turn plugins on or off (the plugins page's toggles).
    pub fn set_plugins_enabled(self: &Arc<Self>, names: Vec<String>, enabled: bool) {
        let this = self.clone();
        self.spawn(async move {
            let _guard = this.deploy_lock.lock().await;
            let game = this.game().ok_or_else(|| anyhow!("no game selected"))?;
            let lg = game.loot().ok_or_else(|| anyhow!("{} has no plugins", game.name()))?;
            let game_dir = this.game_dir().ok_or_else(|| anyhow!("{} installation not found", game.name()))?;
            let result = tokio::task::spawn_blocking(move || plugins::set_enabled(&lg, &game_dir, None, &names, enabled)).await?;
            this.refresh_plugins_now().await;
            result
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
            this.mutate(|s| s.sorting_plugins = true);
            this.set_activity(Some("Sorting plugins with LOOT…".into()));
            if let Some(problem) = this.update_masterlist(game.id(), &lg).await {
                this.notify(Level::Warning, problem);
            }
            let files = loot::LootFiles::new(&this.paths.game_root(game.id()), &this.paths.root);
            let result = tokio::task::spawn_blocking(move || -> Result<loot::Sorted> {
                let mut handle = loot::open(lg.game_type, &game_dir, None)?;
                loot::sort(&mut handle, &files, lg.main_master)
            })
            .await;
            this.set_activity(None);
            this.mutate(|s| s.sorting_plugins = false);
            this.refresh_plugins_now().await;
            match result? {
                Ok(sorted) => {
                    let text = if sorted.changed { "LOOT sorting successful" } else { "LOOT sorting successful: the load order was already sorted" };
                    this.notify(Level::Success, text);
                    Ok(())
                }
                Err(e) => Err(e.context("Plugins not sorted")),
            }
        });
    }
}
