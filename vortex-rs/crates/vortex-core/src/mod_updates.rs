//! Checking installed Nexus Mods files for updates and updating them (port
//! of `nexus_integration`'s `checkModVersionsImpl` / `onCheckModsVersion`,
//! `onModsUpdate` / `onModUpdate`, the Mods page's "Check for Updates" and
//! the warning before updating a collection's mod).
//!
//! Like upstream there is no timer: mods are checked when the user asks
//! ("Check for Updates" for all of them, "Check for Update" for some).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use anyhow::Result;
use chrono::Utc;
use futures::StreamExt;
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::download_queue::DownloadRequest;
use crate::engine::{Engine, Level, NoteAction, NoteCommand};
use crate::nexus::updates::{self, Candidate, Newest, UpdateState, UpdatedMod};
use crate::nexus::{NexusClient, NexusError};
use crate::question::Question;
use crate::state::{AfterDownload, DownloadSource, ModEntry};

/// Lists of recently updated mods, by game domain (upstream keeps them in
/// `session.nexus.lastUpdate`).
#[derive(Default)]
pub(crate) struct UpdateLists(Mutex<HashMap<String, CachedList>>);

#[derive(Clone)]
struct CachedList {
    /// When it was fetched, ms, minus five minutes (as upstream).
    time: i64,
    range: i64,
    list: Vec<UpdatedMod>,
}

/// Mods with a known newer file (the "Update" state).
pub fn outdated(mods: &BTreeMap<String, ModEntry>) -> Vec<String> {
    mods.values()
        .filter(|m| m.mod_type != "collection" && updates::update_state(m) == UpdateState::Update)
        .map(|m| m.id.clone())
        .collect()
}

impl Engine {
    /// "Check for Updates": check `ids`, or every mod.
    pub fn check_for_updates(self: &Arc<Self>, ids: Option<Vec<String>>) {
        let this = self.clone();
        self.spawn(async move { this.check_for_updates_async(ids, true).await.map(|_| ()) });
    }

    /// Check mods for newer files and say what was found. `force` checks
    /// every mod; otherwise only those Nexus Mods lists as changed since
    /// their last check. Returns the ids of enabled mods with an update.
    pub async fn check_for_updates_async(self: &Arc<Self>, ids: Option<Vec<String>>, force: bool) -> Result<Vec<String>> {
        if !self.nexus.has_api_key() {
            self.notify(Level::Error, "An error occurred checking for mod updates: You are not logged in to Nexus Mods!");
            return Ok(Vec::new());
        }
        let started = self.mutate(|s| !std::mem::replace(&mut s.checking_updates, true));
        if !started {
            return Ok(Vec::new());
        }
        // Upstream refreshes the endorsements with every update check.
        let this = self.clone();
        self.spawn(async move {
            if let Err(e) = this.refresh_endorsements().await {
                tracing::warn!(error = %format!("{e:#}"), "refreshing endorsements");
            }
            Ok(())
        });
        let result = self.check_updates_inner(ids.clone(), force).await;
        self.mutate(|s| s.checking_updates = false);
        let errors = match result {
            Ok(errors) => errors,
            Err(e) => {
                self.notify(Level::Error, format!("An error occurred checking for mod updates: {e:#}"));
                return Ok(Vec::new());
            }
        };
        if !errors.is_empty() {
            self.notify(Level::Warning, format!("Some mods could not be checked for updates\n{}", errors.join("\n")));
        }
        let (outdated, premium) = {
            let s = self.snapshot();
            let ids: Option<BTreeSet<&String>> = ids.as_ref().map(|v| v.iter().collect());
            let outdated: Vec<String> = outdated(&s.game_state.mods)
                .into_iter()
                .filter(|id| ids.as_ref().is_none_or(|ids| ids.contains(id)))
                .filter(|id| s.game_state.mods.get(id).is_some_and(|m| m.enabled))
                .collect();
            (outdated, s.user.as_ref().is_some_and(|u| u.is_premium))
        };
        if outdated.is_empty() {
            self.notify(Level::Success, "All mods up to date");
        } else {
            let n = outdated.len();
            let text = format!("{n} mod update{} available", if n == 1 { "" } else { "s" });
            let actions = if premium {
                vec![NoteAction { label: "Update All".into(), command: NoteCommand::UpdateMods(outdated.clone()) }]
            } else {
                Vec::new()
            };
            self.notify_with(Level::Success, text, actions);
        }
        Ok(outdated)
    }

    /// Returns the messages of mods that could not be checked.
    async fn check_updates_inner(self: &Arc<Self>, ids: Option<Vec<String>>, force: bool) -> Result<Vec<String>> {
        let now = Utc::now().timestamp_millis();
        let mods: Vec<ModEntry> = {
            let s = self.snapshot();
            s.game_state.mods.values().filter(|m| ids.as_ref().is_none_or(|ids| ids.contains(&m.id))).cloned().collect()
        };
        let candidates: Vec<Candidate> = mods
            .iter()
            .filter(|m| m.mod_type != "collection")
            .filter_map(|m| {
                let n = m.nexus.as_ref()?;
                let last = m.attributes.get("lastUpdateTime").and_then(Value::as_i64);
                (now - last.unwrap_or(0) > updates::UPDATE_CHECK_DELAY).then(|| Candidate {
                    id: m.id.clone(),
                    domain: n.domain.clone(),
                    mod_id: n.mod_id,
                    last_update: last,
                })
            })
            .collect();
        tracing::info!(count = candidates.len(), force, "[update check] checking mods for update (nexus)");

        let domains: BTreeSet<&str> = candidates.iter().map(|c| c.domain.as_str()).collect();
        let mut lists = BTreeMap::new();
        for domain in domains {
            let min_age = updates::min_age(candidates.iter().filter(|c| c.domain == domain));
            match self.recent_updates(domain, min_age, now).await {
                Ok(list) => {
                    lists.insert(domain.to_string(), list);
                }
                Err(e) if is_rate_limited(&e) => return Err(e),
                Err(e) => tracing::warn!(domain, error = %format!("{e:#}"), "fetching the recently updated mods"),
            }
        }
        let filtered = updates::filter_by_update_list(&candidates, &lists, now);

        let by_id: HashMap<&str, &ModEntry> = mods.iter().map(|m| (m.id.as_str(), m)).collect();
        let jobs: Vec<(Candidate, bool)> =
            candidates.iter().map(|c| (c.clone(), force || filtered.contains(c.id.as_str()))).collect();
        let checks: Vec<(Candidate, Option<Result<crate::nexus::ModFiles>>)> =
            futures::stream::iter(jobs.into_iter().map(|(c, check)| {
                let this = self.clone();
                async move {
                    if !check {
                        return (c, None);
                    }
                    if this.nearly_rate_limited() {
                        return (c, Some(Err(anyhow::Error::from(NexusError::RateLimited))));
                    }
                    let files = this.nexus.mod_files(&c.domain, c.mod_id).await;
                    (c, Some(files))
                }
            }))
            .buffer_unordered(4)
            .collect()
            .await;

        let mut errors = Vec::new();
        self.mutate_persisted(|s| {
            for (c, result) in &checks {
                let Some(m) = s.game_state.mods.get_mut(&c.id) else { continue };
                let file_id = m.nexus.as_ref().map(|n| n.file_id);
                match result {
                    // Not in the list of changed mods: skip it for a while.
                    None => {
                        m.attributes.insert("lastUpdateTime".into(), json!(now - 15 * updates::ONE_MINUTE));
                    }
                    Some(Ok(files)) => {
                        let newest = updates::newest_file(files, file_id.unwrap_or(0), m.version.as_deref(), false);
                        if updates::apply(&mut m.attributes, &newest, m.version.as_deref(), file_id) {
                            tracing::info!(mod_id = %m.id, "[update check] Mod update detected");
                            m.attributes.insert("lastUpdateTime".into(), json!(now));
                        }
                    }
                    Some(Err(e)) => match e.downcast_ref::<NexusError>() {
                        // Gone or hidden: nothing to update to.
                        Some(NexusError::Http { status: 403 | 404, .. }) => {
                            updates::apply(&mut m.attributes, &Newest::default(), None, None);
                        }
                        _ => {
                            let name = by_id.get(c.id.as_str()).map_or(c.id.as_str(), |m| m.name.as_str());
                            errors.push(format!("{name}: {e:#}"));
                        }
                    },
                }
            }
        });
        Ok(errors)
    }

    /// Upstream `fetchRecentUpdates`: the mods of a game changed in a period
    /// reaching back to `min_age`, fetched at most every five minutes.
    async fn recent_updates(&self, domain: &str, min_age: i64, now: i64) -> Result<Vec<UpdatedMod>> {
        if let Some(c) = self.update_lists.0.lock().get(domain).cloned()
            && now - c.time < updates::UPDATE_LIST_TIMEOUT
            && now - min_age < c.range
        {
            return Ok(c.list);
        }
        let (period, range) = updates::update_period(now, min_age);
        let list = self.nexus.updated_mods(domain, period).await?;
        self.update_lists
            .0
            .lock()
            .insert(domain.to_string(), CachedList { time: now - 5 * updates::ONE_MINUTE, range, list: list.clone() });
        Ok(list)
    }

    /// Too few API requests left this hour and day to go on (Nexus Mods
    /// allows requests while either has some left).
    fn nearly_rate_limited(&self) -> bool {
        let l = self.nexus.rate_limits();
        matches!((l.hourly_remaining, l.daily_remaining), (Some(h), Some(d)) if h <= 10 && d <= 10)
    }

    // ----- updating ---------------------------------------------------------

    /// The "Update" action: download each mod's newest file and install it
    /// over the old one (upstream `mods-update` / `mod-update`). Mods whose
    /// newest file is unknown open their files page instead.
    pub fn update_mods(self: &Arc<Self>, ids: Vec<String>) {
        let this = self.clone();
        self.spawn(async move { this.update_mods_async(ids).await });
    }

    pub async fn update_mods_async(self: &Arc<Self>, ids: Vec<String>) -> Result<()> {
        let ids = self.confirm_collection_updates(ids).await;
        for id in ids {
            let Some(m) = self.snapshot().game_state.mods.get(&id).cloned() else { continue };
            let Some(n) = m.nexus.clone() else { continue };
            match updates::update_state(&m) {
                UpdateState::Current => continue,
                UpdateState::UpdateSite => {
                    let _ = crate::ipc::open_url(&NexusClient::mod_files_page_url(&n.domain, n.mod_id));
                    continue;
                }
                UpdateState::Update => {}
            }
            // A newer version without its file id (only the version differs):
            // the user picks the file on the website.
            let Some(newest) = updates::newest_file_id(&m).filter(|f| *f != n.file_id) else {
                let _ = crate::ipc::open_url(&NexusClient::mod_files_page_url(&n.domain, n.mod_id));
                continue;
            };
            let existing = {
                let s = self.snapshot();
                s.downloads.by_nexus(n.mod_id, newest).filter(|d| !s.downloads.broken.contains_key(&d.id)).map(|d| d.id.clone())
            };
            if let Some(dl) = existing {
                let this = self.clone();
                self.spawn(async move { this.install_mod_update(&dl, &id).await.map(|_| ()) });
                continue;
            }
            let version = m.attributes.get("newestVersion").and_then(Value::as_str).map(String::from);
            let dl = self.enqueue_download(DownloadRequest {
                name: match &version {
                    Some(v) => format!("{} {v}", m.name),
                    None => m.name.clone(),
                },
                source: DownloadSource::Nexus { domain: n.domain.clone(), mod_id: n.mod_id, file_id: newest },
                file_name_hint: None,
                version,
                collection: None,
                then: AfterDownload::Update { mod_id: id.clone() },
            })?;
            self.start_queued(&dl, None, true);
        }
        Ok(())
    }

    /// Mods of a collection were picked by its curator: ask before updating
    /// them (upstream `confirmCollectionModUpdate` / `selectModsToUpdate`).
    /// Returns the mods to go on with.
    async fn confirm_collection_updates(self: &Arc<Self>, ids: Vec<String>) -> Vec<String> {
        let memberships: BTreeMap<String, String> = {
            let s = self.snapshot();
            ids.iter()
                .filter_map(|id| {
                    let slug = s.game_state.mods.get(id)?.collection.clone()?;
                    let name = s.game_state.collections.get(&slug).map(|c| c.name.clone()).unwrap_or(slug);
                    Some((id.clone(), name))
                })
                .collect()
        };
        if memberships.is_empty() {
            return ids;
        }
        let names: Vec<String> = memberships.values().cloned().collect::<BTreeSet<_>>().into_iter().collect();
        let others: Vec<String> = ids.iter().filter(|id| !memberships.contains_key(*id)).cloned().collect();
        let q = if ids.len() == 1 {
            Question::new("Update this mod?", "This mod is part of the following collections:", &["Cancel", "Update anyway"])
                .message(names)
                .after("These collections use a version selected by their curator.\n\nIf the curator recommends this update, you can continue. Otherwise, updating may cause the collection to stop working as intended.")
                .checkbox("ack", "I understand that updating this mod may affect my collection.", false)
                .require_checked("ack", &["Update anyway"])
        } else {
            let buttons: &[&str] =
                if others.is_empty() { &["Cancel", "Update all"] } else { &["Cancel", "Update non-collection mods", "Update all"] };
            Question::new("Update these mods?", "Some of these mods are part of the following collections:", buttons)
                .message(names)
                .after("These collections use a version selected by their curator.\n\nIf the curator recommends these updates, you can continue. Otherwise, updating may cause the collections to stop working as intended.")
                .checkbox("ack", "I understand that updating these mods may affect my collection.", false)
                .require_checked("ack", &["Update all"])
        };
        let answer = self.ask(q).await;
        match answer.button.as_str() {
            "Update anyway" | "Update all" => ids,
            "Update non-collection mods" => others,
            _ => Vec::new(),
        }
    }
}

fn is_rate_limited(e: &anyhow::Error) -> bool {
    matches!(e.downcast_ref::<NexusError>(), Some(NexusError::RateLimited))
}

#[cfg(test)]
mod tests;
