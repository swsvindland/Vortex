//! The engine side of the load order API: reading orders from the game,
//! storing them per profile and writing changes back (upstream
//! `file_based_loadorder/util/handlers.ts` and the page's actions).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use serde_json::Value;

use super::{
    ActionOutcome, LoadOrderAction, LoadOrderContext, LoadOrderEntry, LoadOrderProvider, StoredOrders, Validation,
    apply_wanted, collection_order_for, deployed_key, order_to_persist, read_stored, reconcile, same_order,
    sorted_providers, tab_name, write_stored,
};
use crate::deploy::Manifest;
use crate::engine::{Engine, Level};
use crate::games::GameSupport;
use crate::state::ModEntry;

/// One load order on the page (a tab when the game has several).
#[derive(Debug, Clone)]
pub struct LoadOrderView {
    pub id: String,
    pub tab: String,
    pub entries: Vec<LoadOrderEntry>,
    pub validation: Option<Validation>,
    pub toggleable: bool,
    pub instructions: String,
    pub conflict: Option<&'static str>,
    pub actions: Vec<LoadOrderAction>,
    /// The game's order could not be read or written.
    pub error: Option<String>,
}

/// The active game's load orders for the active profile.
#[derive(Debug, Clone, Default)]
pub struct LoadOrdersView {
    pub game: String,
    pub profile: String,
    pub orders: Vec<LoadOrderView>,
    /// A read is under way.
    pub loading: bool,
}

/// A collection's order waiting for the profile's next deployment, which
/// matches it with what the game has (`<profile>/collection-loadorder.json`).
pub fn pending_path(profile_dir: &Path) -> PathBuf {
    profile_dir.join("collection-loadorder.json")
}

/// Everything a sync reads, taken from the engine's state up front so the
/// slow part runs off the async runtime.
pub(crate) struct Inputs {
    pub game: Arc<dyn GameSupport>,
    pub game_dir: PathBuf,
    pub game_data: PathBuf,
    pub staging: PathBuf,
    pub profile_id: String,
    pub profile_dir: PathBuf,
    pub mods: BTreeMap<String, ModEntry>,
    pub manifest: PathBuf,
    /// The order of the profile's collection, for profiles that have never
    /// stored one (orders written before the load order API existed).
    pub collection_order: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncMode {
    /// The page opened or Refresh: take what the game has. While nothing is
    /// deployed the stored order is held for the next deployment (upstream
    /// holds it across a purge).
    Read,
    /// After a deployment: the stored order where the game still has its
    /// entries (`reconcileLoadOrder`), or a collection's pending order.
    Deploy,
}

/// What a sync found.
pub(crate) struct Synced {
    pub orders: StoredOrders,
    pub views: Vec<LoadOrderView>,
    pub warnings: Vec<String>,
}

fn deployed_files(manifest: &Path) -> HashMap<String, String> {
    let manifest: Manifest = crate::fsops::read_json(manifest).ok().flatten().unwrap_or_default();
    manifest.files.into_iter().map(|(target, f)| (deployed_key(&target), f.mod_id)).collect()
}

fn view_for(provider: &dyn LoadOrderProvider, entries: Vec<LoadOrderEntry>) -> LoadOrderView {
    LoadOrderView {
        id: provider.id().to_string(),
        tab: tab_name(provider),
        entries,
        validation: None,
        toggleable: provider.toggleable_entries(),
        instructions: provider.usage_instructions().to_string(),
        conflict: provider.conflict_winner().map(|c| c.text()),
        actions: provider.actions(),
        error: None,
    }
}

impl Inputs {
    fn ctx<'a>(&'a self, stored: Option<&'a [LoadOrderEntry]>, deployed: &'a HashMap<String, String>) -> LoadOrderContext<'a> {
        LoadOrderContext {
            game_dir: &self.game_dir,
            profile_id: &self.profile_id,
            profile_dir: &self.profile_dir,
            game_data: &self.game_data,
            staging: &self.staging,
            mods: &self.mods,
            stored,
            deployed,
        }
    }

    fn providers(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        sorted_providers(self.game.load_orders())
    }

    pub(crate) fn view(&self, orders: Vec<LoadOrderView>) -> LoadOrdersView {
        LoadOrdersView { game: self.game.id().to_string(), profile: self.profile_id.clone(), orders, loading: false }
    }

    /// Read every load order from the game and settle what the profile keeps.
    pub(crate) fn sync(&self, mode: SyncMode) -> Synced {
        let deployed = deployed_files(&self.manifest);
        let mut stored_all = read_stored(&self.profile_dir).unwrap_or_else(|e| {
            tracing::warn!("load order: {e:#}");
            StoredOrders::new()
        });
        let pending_file = pending_path(&self.profile_dir);
        let mut pending: StoredOrders = crate::fsops::read_json(&pending_file).ok().flatten().unwrap_or_default();
        let mut views = Vec::new();
        let mut warnings = Vec::new();
        let mut changed = false;
        // Nothing deployed (a purge): hold the stored order for the next deployment.
        let held = mode == SyncMode::Read && deployed.is_empty();
        for provider in self.providers() {
            let provider = provider.as_ref();
            let id = provider.id().to_string();
            let stored = stored_all.get(&id).cloned();
            let ctx = self.ctx(stored.as_deref(), &deployed);
            if !provider.condition(&ctx) {
                continue;
            }
            let fresh = match provider.deserialize(&ctx) {
                Ok(fresh) => fresh,
                Err(e) => {
                    let mut view = view_for(provider, stored.clone().unwrap_or_default());
                    view.error = Some(format!("{e:#}"));
                    warnings.push(format!("Failed to read the load order: {e:#}"));
                    views.push(view);
                    continue;
                }
            };
            let prev = stored.clone().unwrap_or_default();
            let next = match mode {
                SyncMode::Read => order_to_persist(&prev, &fresh),
                SyncMode::Deploy => {
                    let wanted = pending.remove(&id).or_else(|| {
                        // A profile that never stored this order takes its collection's.
                        stored.is_none().then(|| self.collection_order.as_ref().and_then(|v| collection_order_for(provider, v))).flatten()
                    });
                    match wanted {
                        Some(wanted) => apply_wanted(provider, &wanted, &fresh, &self.mods),
                        None => reconcile(&prev, &fresh, &self.mods, provider.toggleable_entries()),
                    }
                }
            };
            let validation = provider.validate(&prev, &next);
            let mut view = view_for(provider, next.clone());
            if held {
                views.push(view);
                continue;
            }
            if let Some(v) = &validation {
                warnings.push(format!("Load order failed validation\n{}", v.message()));
            } else if (!same_order(&fresh, &next) || stored.as_ref().is_none_or(|s| !same_order(s, &next)))
                && let Err(e) = provider.serialize(&ctx, &next, &prev)
            {
                view.error = Some(format!("{e:#}"));
                warnings.push(format!("Failed to save the load order: {e:#}"));
            }
            view.validation = validation;
            if stored.as_ref() != Some(&next) {
                stored_all.insert(id, next);
                changed = true;
            }
            views.push(view);
        }
        if changed && let Err(e) = write_stored(&self.profile_dir, &stored_all) {
            warnings.push(format!("Failed to store the load order: {e:#}"));
        }
        if mode == SyncMode::Deploy && pending_file.exists() {
            let _ = std::fs::remove_file(&pending_file);
        }
        Synced { orders: stored_all, views, warnings }
    }

    /// Store `entries` as the profile's order `id` and write it to the game
    /// when it validates (`handleLoadOrderChange`).
    fn set_order(&self, id: &str, entries: Vec<LoadOrderEntry>) -> Result<(Option<Validation>, Option<String>)> {
        let provider = self.providers().into_iter().find(|p| p.id() == id).ok_or_else(|| anyhow!("unknown load order {id}"))?;
        let deployed = deployed_files(&self.manifest);
        let mut stored_all = read_stored(&self.profile_dir)?;
        let prev = stored_all.get(id).cloned().unwrap_or_default();
        let validation = provider.validate(&prev, &entries);
        stored_all.insert(id.to_string(), entries.clone());
        write_stored(&self.profile_dir, &stored_all)?;
        let mut error = None;
        if validation.is_none() && !same_order(&prev, &entries) {
            let ctx = self.ctx(Some(&entries), &deployed);
            if let Err(e) = provider.serialize(&ctx, &entries, &prev) {
                error = Some(format!("{e:#}"));
            }
        }
        Ok((validation, error))
    }

    fn run_action(&self, id: &str, action: &str, path: Option<&Path>) -> Result<ActionOutcome> {
        let provider = self.providers().into_iter().find(|p| p.id() == id).ok_or_else(|| anyhow!("unknown load order {id}"))?;
        let deployed = deployed_files(&self.manifest);
        let stored_all = read_stored(&self.profile_dir)?;
        let current = stored_all.get(id).cloned().unwrap_or_default();
        let ctx = self.ctx(Some(&current), &deployed);
        provider.run_action(&ctx, action, &current, path)
    }
}

/// Store a collection's load orders for `profile_dir`; the profile's next
/// full deployment matches them with what the game has and writes them
/// (upstream's collection parser sets the curator's order).
pub fn store_collection_orders(game: &dyn GameSupport, profile_dir: &Path, collection_order: &Value) -> Result<usize> {
    let mut pending = StoredOrders::new();
    for provider in sorted_providers(game.load_orders()) {
        match collection_order_for(provider.as_ref(), collection_order) {
            Some(entries) => {
                pending.insert(provider.id().to_string(), entries);
            }
            None => tracing::debug!(order = provider.id(), "collection has no entries for this load order"),
        }
    }
    let (_, named) = super::collection_orders(collection_order);
    for id in named.keys() {
        if !game.load_orders().iter().any(|p| p.id() == id) {
            tracing::warn!(order = %id, "collection load order for a load order the game doesn't register");
        }
    }
    if pending.is_empty() {
        return Ok(0);
    }
    crate::fsops::write_json_atomic(&pending_path(profile_dir), &pending)?;
    Ok(pending.len())
}

impl Engine {
    /// The active game's load orders, as its tabs list them.
    pub fn load_order_providers(&self) -> Vec<Arc<dyn LoadOrderProvider>> {
        self.game().map(|g| sorted_providers(g.load_orders())).unwrap_or_default()
    }

    /// The game has a load order page.
    pub fn has_load_order(&self) -> bool {
        self.game().is_some_and(|g| !g.load_orders().is_empty())
    }

    pub(crate) fn load_order_inputs(&self) -> Option<Inputs> {
        let game = self.game()?;
        if game.load_orders().is_empty() {
            return None;
        }
        let game_dir = self.game_dir()?;
        let s = self.snapshot();
        let gs = &s.game_state;
        let profile_id = gs.active_profile.clone();
        let collection_order = gs.collection_load_order();
        Some(Inputs {
            game_dir,
            game_data: self.paths.game_root(game.id()),
            staging: self.paths.staging(game.id()),
            profile_dir: self.paths.profile_dir(game.id(), &profile_id),
            profile_id,
            mods: gs.mods.clone(),
            manifest: self.paths.deployment_manifest(game.id()),
            collection_order,
            game,
        })
    }

    /// Read the load orders from the game for the page (the page opening, "Refresh List").
    pub fn refresh_load_orders(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            this.refresh_load_orders_now().await;
            Ok(())
        });
    }

    pub(crate) async fn refresh_load_orders_now(self: &Arc<Self>) {
        let Some(inputs) = self.load_order_inputs() else {
            self.mutate(|s| s.load_orders = None);
            return;
        };
        self.mutate(|s| {
            if let Some(v) = s.load_orders.as_mut() {
                v.loading = true;
            }
        });
        let _guard = self.deploy_lock.lock().await;
        let result = tokio::task::spawn_blocking(move || {
            let synced = inputs.sync(SyncMode::Read);
            (inputs, synced)
        })
        .await;
        match result {
            Ok((inputs, synced)) => {
                let view = inputs.view(synced.views);
                self.mutate(|s| s.load_orders = Some(view));
                for w in synced.warnings {
                    self.notify(Level::Warning, w);
                }
            }
            Err(e) => {
                self.mutate(|s| s.load_orders = None);
                self.notify(Level::Error, format!("Failed to read the load order: {e}"));
            }
        }
    }

    /// The user reordered or toggled entries (drag and drop, the index box,
    /// a checkbox). Shown at once; stored and written to the game behind.
    pub fn set_load_order(self: &Arc<Self>, id: &str, entries: Vec<LoadOrderEntry>) {
        let orders_deployment = self.load_order_providers().iter().any(|p| p.id() == id && p.orders_deployment());
        self.mutate(|s| {
            if let Some(view) = s.load_orders.as_mut().and_then(|v| v.orders.iter_mut().find(|o| o.id == id)) {
                view.entries = entries.clone();
            }
            if orders_deployment {
                s.needs_deploy = true;
            }
        });
        let Some(inputs) = self.load_order_inputs() else { return };
        let this = self.clone();
        let id = id.to_string();
        self.spawn(async move {
            let _guard = this.deploy_lock.lock().await;
            let lo = id.clone();
            let (validation, error) = tokio::task::spawn_blocking(move || inputs.set_order(&lo, entries)).await??;
            this.mutate(|s| {
                if let Some(view) = s.load_orders.as_mut().and_then(|v| v.orders.iter_mut().find(|o| o.id == id)) {
                    view.validation = validation.clone();
                    view.error = error.clone();
                }
            });
            if let Some(v) = validation {
                this.notify(Level::Warning, format!("Load order failed validation\n{}", v.message()));
            }
            if let Some(e) = error {
                this.notify(Level::Error, format!("Failed to save the load order: {e}"));
            }
            Ok(())
        });
    }

    /// "Sort by Deploy Order": managed entries in the order mods deploy
    /// (their rules), locked entries first, entries of no mod last.
    pub fn sort_load_order_by_deploy_order(self: &Arc<Self>, id: &str) {
        let (entries, order, warnings) = {
            let s = self.snapshot();
            let Some(view) = s.load_orders.as_ref().and_then(|v| v.orders.iter().find(|o| o.id == id)) else { return };
            let enabled: Vec<&ModEntry> = s.game_state.mods.values().filter(|m| m.enabled && m.mod_type != "collection").collect();
            let mut warnings = Vec::new();
            let order: HashMap<String, usize> = crate::deploy::deployment_order(&enabled, &mut warnings)
                .iter()
                .enumerate()
                .map(|(i, m)| (m.id.clone(), i))
                .collect();
            (view.entries.clone(), order, warnings)
        };
        if !warnings.is_empty() {
            self.notify(Level::Error, format!("Failed to sort mods\n{}", warnings.join("\n")));
            return;
        }
        let mut sorted = entries;
        sorted.sort_by_key(|e| {
            let rank = e.mod_id.as_ref().and_then(|m| order.get(m)).copied();
            (!e.is_locked(), rank.is_none(), rank.unwrap_or(usize::MAX))
        });
        self.set_load_order(id, sorted);
    }

    /// "Load Order Export": the order as a file for another setup.
    pub fn export_load_order(self: &Arc<Self>, id: &str, path: PathBuf) {
        let entries = {
            let s = self.snapshot();
            s.load_orders.as_ref().and_then(|v| v.orders.iter().find(|o| o.id == id)).map(|o| o.entries.clone())
        };
        let Some(entries) = entries else { return };
        let body = super::export_file(id, &entries);
        let this = self.clone();
        self.spawn(async move {
            match tokio::fs::write(&path, body).await {
                Ok(()) => this.notify(Level::Success, "Load order exported"),
                Err(e) => this.notify(Level::Error, format!("Failed to export load order\n{e}")),
            }
            Ok(())
        });
    }

    /// "Load Order Import": a file exported by "Load Order Export".
    pub fn import_load_order(self: &Arc<Self>, id: &str, path: PathBuf) {
        let this = self.clone();
        let id = id.to_string();
        self.spawn(async move {
            let parsed = tokio::fs::read_to_string(&path).await.map_err(anyhow::Error::from).and_then(|data| super::parse_file(&data));
            match parsed {
                Ok((entries, from)) => {
                    if from.as_deref().is_some_and(|f| f != id) {
                        this.notify(Level::Warning, "File came from another load order");
                    }
                    this.set_load_order(&id, entries);
                    this.notify(Level::Success, "Load order imported");
                }
                Err(e) => this.notify(Level::Error, format!("Failed to import load order\n{e:#}")),
            }
            Ok(())
        });
    }

    /// One of the game's own buttons on the page.
    pub fn run_load_order_action(self: &Arc<Self>, id: &str, action: &str, path: Option<PathBuf>) {
        let Some(inputs) = self.load_order_inputs() else { return };
        let this = self.clone();
        let (id, action) = (id.to_string(), action.to_string());
        self.spawn(async move {
            let lo = id.clone();
            let outcome = {
                let _guard = this.deploy_lock.lock().await;
                tokio::task::spawn_blocking(move || inputs.run_action(&lo, &action, path.as_deref())).await?
            };
            let outcome = outcome?;
            for w in outcome.warnings {
                this.notify(Level::Warning, w);
            }
            if let Some(order) = outcome.order {
                this.set_load_order(&id, order);
            }
            if let Some(notice) = outcome.notice {
                this.notify(Level::Success, notice);
            }
            Ok(())
        });
    }
}
