//! Health Check (port of `health_check`): two checks, "File Requirements"
//! (`health_check/file_requirements.rs`) and "Nexus Mod Requirements"
//! (`checks/modRequirementsCheck.ts`, here): mods that the enabled Nexus
//! Mods mods list as requirements on their pages and that aren't installed.
//!
//! As upstream: only enabled mods count as installed; mods a collection
//! installed satisfy requirements but their own aren't checked (the curator
//! took care of them); external requirements are left out; a missing mod is
//! only suggested when it has exactly one main file; requirements are cached
//! for four hours; runs when the game, the enabled mods or the login change,
//! and on "Refresh". Hidden requirements are kept by the requiring mod's
//! Nexus Mods id (`persistent.healthCheck.hiddenRequirements`). The DLCs a
//! mod's page lists are collected but, as upstream, not shown: nothing can
//! tell whether they are there. They go to the log.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{DateTime, Utc};
use futures::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::engine::{Engine, GameInfo, Level};
use crate::nexus::community::{ModDetails, ModRequirements};
use crate::nexus::{NexusClient, WEBSITE};
use crate::notifications::Note;

pub mod file_requirements;

/// How long fetched requirements and file lists are used.
const CACHE_TTL: Duration = Duration::from_secs(4 * 3600);
/// How long the file requirements check may take (upstream's default for a check).
const TIMEOUT: Duration = Duration::from_secs(30);
/// Nexus Mods file category of main files.
const MAIN_FILE: u32 = 1;

/// The health check's settings and hidden entries (upstream `persistent.healthCheck`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HealthSettings {
    /// "Missing mod requirements suggestions".
    pub mod_requirements_enabled: bool,
    /// "Missing file requirements warnings".
    pub file_requirements_enabled: bool,
    /// Requirement ids hidden, by the requiring mod's Nexus Mods id.
    pub hidden_requirements: BTreeMap<String, Vec<String>>,
    /// File requirement ids hidden, by the requiring file's id
    /// ([`file_requirements::FileRef::uid`]).
    pub hidden_file_requirements: BTreeMap<String, Vec<String>>,
}

impl Default for HealthSettings {
    fn default() -> Self {
        Self {
            mod_requirements_enabled: true,
            file_requirements_enabled: true,
            hidden_requirements: BTreeMap::new(),
            hidden_file_requirements: BTreeMap::new(),
        }
    }
}

/// The required mod's main file.
#[derive(Debug, Clone, PartialEq)]
pub struct MainFile {
    pub file_id: u64,
    pub name: String,
    pub version: Option<String>,
}

/// A mod that a mod may need and that isn't installed.
#[derive(Debug, Clone, PartialEq)]
pub struct MissingRequirement {
    /// The requirement's id on Nexus Mods.
    pub id: String,
    pub domain: String,
    pub mod_id: u64,
    /// The required mod's name (or its link or notes when it has none).
    pub mod_name: String,
    /// The requiring mod author's note.
    pub notes: Option<String>,
    /// The required mod's page.
    pub mod_url: String,
    pub main_file: MainFile,
    /// The mod that needs it: its Nexus Mods id, Vortex RS id, name and page.
    pub required_by_mod_id: u64,
    pub required_by: String,
    pub required_by_name: String,
    pub required_by_url: String,
    /// Hidden by the user (shown under "Hidden").
    pub hidden: bool,
}

/// A DLC a mod's page lists as required (upstream `IMissingRequiredDlc`).
#[derive(Debug, Clone, PartialEq)]
pub struct DlcNeeded {
    pub mod_name: String,
    pub name: String,
    pub id: Option<String>,
    pub notes: Option<String>,
}

/// The checks' results, as the Health Check page shows them.
#[derive(Debug, Clone, Default)]
pub struct HealthView {
    pub running: bool,
    /// When a result was last stored ("Last updated").
    pub last_run: Option<DateTime<Utc>>,
    pub missing: Vec<MissingRequirement>,
    /// The mod requirements check's summary (`IHealthCheckResult.message`).
    pub message: String,
    /// What went wrong in either check.
    pub errors: Vec<String>,
    /// The checks couldn't run because nobody is logged in.
    pub logged_out: bool,
    /// DLCs the checked mods need: whether they are there can't be told.
    pub dlc: Vec<DlcNeeded>,
    /// What enabled files still need.
    pub files: Vec<file_requirements::SourceRequirements>,
    /// The file requirements check's summary.
    pub file_message: String,
}

impl HealthView {
    /// Entries not hidden.
    pub fn active(&self) -> impl Iterator<Item = &MissingRequirement> {
        self.missing.iter().filter(|m| !m.hidden)
    }
}

/// Main files by (domain, mod id), with when they were fetched.
type MainFiles = HashMap<(String, u64), (Instant, Vec<MainFile>)>;

/// Caches and run bookkeeping.
#[derive(Default)]
pub(crate) struct HealthState {
    /// Requirements by (game id, mod id), with when they were fetched.
    requirements: Mutex<HashMap<(u64, u64), (Instant, ModRequirements)>>,
    /// Main files by (domain, mod id).
    main_files: Mutex<MainFiles>,
    files: file_requirements::Caches,
    running: AtomicBool,
    rerun: AtomicBool,
    /// What the mods and downloads looked like at the last automatic run.
    mods_key: AtomicU64,
    /// The engine revision last looked at.
    seen_revision: AtomicU64,
    /// When they were seen changing (debounce).
    changed_at: Mutex<Option<Instant>>,
}

/// What the mod requirements check found.
#[derive(Debug, Default)]
struct ModsChecked {
    missing: Vec<MissingRequirement>,
    message: String,
    errors: Vec<String>,
    dlc: Vec<DlcNeeded>,
}

/// A requirement as it is decided: what it needs and who needs it.
struct Candidate<'a> {
    node: &'a crate::nexus::community::Requirement,
    required_by_mod_id: u64,
    required_by: String,
    required_by_name: String,
    required_by_url: String,
}

/// The missing requirements among `checked` mods' requirements, before
/// main files are known (the decision part of `modRequirementsCheck`).
fn unsatisfied<'a>(
    game_id: u64,
    checked: &[(u64, String, String)],
    installed: &HashSet<u64>,
    requirements: &'a HashMap<u64, ModRequirements>,
    domain: &str,
) -> Vec<Candidate<'a>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (nexus_id, vortex_id, name) in checked {
        let Some(reqs) = requirements.get(nexus_id) else { continue };
        for node in &reqs.nexus_requirements.nodes {
            if node.external_requirement {
                continue;
            }
            let Some(target) = node.mod_id.trim().parse::<u64>().ok().filter(|m| *m > 0) else { continue };
            // Another game's mod: its domain isn't known here.
            if !node.game_id.is_empty() && node.game_id.trim().parse::<u64>().ok() != Some(game_id) {
                continue;
            }
            if installed.contains(&target) || !seen.insert((*nexus_id, target)) {
                continue;
            }
            out.push(Candidate {
                node,
                required_by_mod_id: *nexus_id,
                required_by: vortex_id.clone(),
                required_by_name: name.clone(),
                required_by_url: format!("{WEBSITE}/{domain}/mods/{nexus_id}"),
            });
        }
    }
    out
}

/// The DLCs `checked` mods list (upstream `dlcRequirements`).
fn dlc_needed(checked: &[(u64, String, String)], requirements: &HashMap<u64, ModRequirements>) -> Vec<DlcNeeded> {
    let mut out = Vec::new();
    for (nexus_id, _, mod_name) in checked {
        for dlc in requirements.get(nexus_id).iter().flat_map(|r| &r.dlc_requirements) {
            let (id, name) = dlc.game_expansion.as_ref().map(|g| (g.id.as_str(), g.name.as_str())).unwrap_or_default();
            out.push(DlcNeeded {
                mod_name: mod_name.clone(),
                name: if name.is_empty() { "Unknown DLC".into() } else { name.into() },
                id: Some(id.to_string()).filter(|id| !id.is_empty()),
                notes: dlc.notes.clone().filter(|n| !n.trim().is_empty()),
            });
        }
    }
    out
}

/// Upstream's text about DLCs (`buildDetailsString`).
fn dlc_details(needed: &[DlcNeeded]) -> String {
    let mut out = String::from("=== DLC Requirements (Please Verify) ===");
    let mut last = "";
    for d in needed {
        if d.mod_name != last {
            out.push_str(&format!("\n{}:", d.mod_name));
            last = &d.mod_name;
        }
        out.push_str(&format!("\n  • {}{}", d.name, d.notes.as_ref().map(|n| format!(" ({n})")).unwrap_or_default()));
    }
    out
}

impl Engine {
    /// Run the checks (upstream's triggers; `manual` is "Refresh", which also
    /// runs while a collection installs). A run already going runs once more
    /// after it.
    pub fn request_health_check(self: &Arc<Self>, manual: bool) {
        tracing::debug!(manual, "health check requested");
        if !manual && self.snapshot().installs.iter().any(|i| i.stage.is_running()) {
            return;
        }
        if self.health.running.swap(true, Ordering::AcqRel) {
            self.health.rerun.store(true, Ordering::Release);
            return;
        }
        let this = self.clone();
        self.spawn(async move {
            loop {
                this.mutate(|s| s.health.running = true);
                let result = this.run_health_check().await;
                this.mutate(|s| s.health.running = false);
                if let Err(e) = result {
                    tracing::error!(error = %format!("{e:#}"), "health check");
                    this.notify(Level::Error, "Failed to run health checks: An error occurred while running health checks. Please check the logs for details.");
                }
                if !this.health.rerun.swap(false, Ordering::AcqRel) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            this.health.running.store(false, Ordering::Release);
            Ok(())
        });
    }

    /// Called as state changes (the app's ticker): runs the check 500 ms
    /// after the Nexus Mods mods and downloads stopped changing.
    pub fn health_check_on_change(self: &Arc<Self>) {
        // Nothing changed since the last call: only the debounce can be due.
        let rev = self.revision();
        if self.health.seen_revision.swap(rev, Ordering::AcqRel) == rev {
            let mut changed = self.health.changed_at.lock();
            if changed.is_some_and(|t| t.elapsed() >= Duration::from_millis(500)) {
                *changed = None;
                drop(changed);
                self.request_health_check(false);
            }
            return;
        }
        let key = {
            let s = self.snapshot();
            let mut h = std::collections::hash_map::DefaultHasher::new();
            s.game.as_ref().map(|g| g.id.clone()).hash(&mut h);
            for m in s.game_state.mods.values().filter(|m| m.nexus.is_some()) {
                (&m.id, m.enabled).hash(&mut h);
            }
            // A requirement can be downloaded already.
            for d in s.downloads.files.values().filter(|d| d.nexus.is_some()) {
                d.id.hash(&mut h);
            }
            h.finish()
        };
        let mut changed = self.health.changed_at.lock();
        if self.health.mods_key.swap(key, Ordering::AcqRel) != key {
            *changed = Some(Instant::now());
            return;
        }
        if changed.is_some_and(|t| t.elapsed() >= Duration::from_millis(500)) {
            *changed = None;
            drop(changed);
            self.request_health_check(false);
        }
    }

    /// Hide or show one entry.
    pub fn set_requirement_hidden(&self, entries: &[(u64, String)], hidden: bool) {
        let _ = self.update_settings(|s| {
            for (by, id) in entries {
                let list = s.health_check.hidden_requirements.entry(by.to_string()).or_default();
                list.retain(|x| x != id);
                if hidden {
                    list.push(id.clone());
                }
            }
            s.health_check.hidden_requirements.retain(|_, l| !l.is_empty());
        });
        let hidden_now = self.snapshot().settings.health_check.hidden_requirements.clone();
        self.mutate(|s| {
            for m in &mut s.health.missing {
                m.hidden = hidden_now.get(&m.required_by_mod_id.to_string()).is_some_and(|l| l.contains(&m.id));
            }
        });
    }

    /// "1-click install": premium members download and install the main file
    /// here; everybody else gets its page on the website.
    pub fn install_requirement(self: &Arc<Self>, r: &MissingRequirement) {
        let premium = self.snapshot().user.as_ref().is_some_and(|u| u.is_premium);
        if !premium {
            let _ = crate::ipc::open_url(&NexusClient::file_page_url(&r.domain, r.mod_id, r.main_file.file_id));
            return;
        }
        let (this, r) = (self.clone(), r.clone());
        self.spawn(async move {
            let result = this.download_and_install_mod(&r.domain, r.mod_id, r.main_file.file_id, None).await;
            if let Err(e) = &result
                && !crate::install::Cancelled::caused(e)
            {
                this.notify(Level::Error, format!("Failed to install requirement: {}: {e:#}", r.mod_name));
            }
            Ok(())
        });
    }

    /// Both checks, each storing its result as it finishes.
    async fn run_health_check(self: &Arc<Self>) -> Result<()> {
        let (game, settings) = {
            let s = self.snapshot();
            (s.game.clone(), s.settings.health_check.clone())
        };
        let Some(game) = game else {
            self.mutate(|s| {
                let message = "No game selected".to_string();
                s.health = HealthView { running: true, last_run: Some(Utc::now()), file_message: message.clone(), message, ..Default::default() };
            });
            return Ok(());
        };
        let logged_out = (settings.mod_requirements_enabled || settings.file_requirements_enabled) && !self.nexus.has_api_key();
        // The game changed while a check ran: its result doesn't belong here.
        let store = |put: &dyn Fn(&mut HealthView)| {
            self.mutate(|s| {
                if s.game.as_ref().is_some_and(|g| g.id == game.id) {
                    s.health.last_run = Some(Utc::now());
                    s.health.logged_out = logged_out;
                    put(&mut s.health);
                }
            })
        };
        // The errors shown are this run's.
        self.mutate(|s| s.health.errors.clear());
        let mods = async {
            let found = match (settings.mod_requirements_enabled, logged_out) {
                (false, _) => ModsChecked { message: "Mod requirements check disabled".into(), ..Default::default() },
                (_, true) => ModsChecked { message: "Not logged into Nexus Mods".into(), ..Default::default() },
                _ => self.check_mod_requirements(&game, &settings.hidden_requirements).await?,
            };
            store(&|h| {
                h.missing = found.missing.clone();
                h.dlc = found.dlc.clone();
                h.message = found.message.clone();
                h.errors.extend(found.errors.iter().cloned());
            });
            Ok(())
        };
        let files = async {
            let (found, error) = match (settings.file_requirements_enabled, logged_out) {
                (false, _) => (file_requirements::Found::nothing("File requirements check disabled"), None),
                (_, true) => (file_requirements::Found::nothing("Not logged into Nexus Mods"), None),
                _ => self.check_file_requirements_within(TIMEOUT).await,
            };
            store(&|h| {
                h.files = found.files.clone();
                h.file_message = found.message.clone();
                h.errors.extend(error.clone());
            });
        };
        let (mods, ()) = tokio::join!(mods, files);
        mods
    }

    /// The file requirements check, stopped when it takes too long, and what
    /// to show when it failed.
    async fn check_file_requirements_within(self: &Arc<Self>, limit: Duration) -> (file_requirements::Found, Option<String>) {
        match tokio::time::timeout(limit, self.check_file_requirements()).await {
            Ok(Ok(found)) => (found, None),
            Ok(Err(e)) => {
                tracing::error!(error = %format!("{e:#}"), "Failed to check file-level requirements");
                let message = "Failed to check file-level requirements";
                (file_requirements::Found::nothing(message), Some(format!("{message}: {e:#}")))
            }
            Err(_) => {
                let message = format!("Health check timed out after {}ms", limit.as_millis());
                self.send_note(
                    Note::new(Level::Warning, "File Requirements took too long and was stopped. Refresh to try again.")
                        .title("Health check timed out")
                        .id("health-check-timeout-check-file-level-requirements")
                        .display(Duration::from_secs(10)),
                );
                (file_requirements::Found::nothing(&format!("Health check failed: {message}")), Some(message))
            }
        }
    }

    async fn check_mod_requirements(self: &Arc<Self>, game: &GameInfo, hidden: &BTreeMap<String, Vec<String>>) -> Result<ModsChecked> {
        let Some(support) = crate::games::by_id(&game.id) else { return Ok(ModsChecked::default()) };
        let domain = support.nexus_domain().to_string();
        // (Nexus mod id, Vortex RS id, name) of enabled Nexus mods.
        let (installed, checked): (HashSet<u64>, Vec<(u64, String, String)>) = {
            let s = self.snapshot();
            let nexus: Vec<_> = s
                .game_state
                .mods
                .values()
                .filter(|m| m.enabled && m.mod_type != "collection")
                .filter(|m| crate::mod_meta::source_id(m) == Some("nexus"))
                .filter_map(|m| m.nexus.as_ref().map(|n| (n.mod_id, m)))
                .collect();
            let installed = nexus.iter().map(|(id, _)| *id).collect();
            let checked = nexus
                .iter()
                .filter(|(_, m)| m.collection.is_none())
                .map(|(id, m)| (*id, m.id.clone(), crate::mod_meta::display_name(m).to_string()))
                .collect();
            (installed, checked)
        };
        if installed.is_empty() {
            return Ok(ModsChecked { message: "No Nexus mods installed".into(), ..Default::default() });
        }
        let game_id = self.nexus_game_id().await?;
        let mut errors = Vec::new();

        // Requirements, from the cache or fetched.
        let wanted: Vec<u64> = {
            let cache = self.health.requirements.lock();
            let mut ids: Vec<u64> = checked
                .iter()
                .map(|(id, _, _)| *id)
                .filter(|id| cache.get(&(game_id, *id)).is_none_or(|(at, _)| at.elapsed() > CACHE_TTL))
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids
        };
        if !wanted.is_empty() {
            match self.nexus.mods_details(game_id, &wanted).await {
                Ok(details) => {
                    self.cache_requirements(game_id, &details);
                    // Hidden or deleted mods: nothing to check.
                    let mut cache = self.health.requirements.lock();
                    for id in &wanted {
                        cache.entry((game_id, *id)).or_insert_with(|| (Instant::now(), ModRequirements::default()));
                    }
                }
                Err(e) => errors.push(format!("Failed to fetch requirements: {e:#}")),
            }
        }
        let requirements: HashMap<u64, ModRequirements> = {
            let cache = self.health.requirements.lock();
            checked.iter().filter_map(|(id, _, _)| cache.get(&(game_id, *id)).map(|(_, r)| (*id, r.clone()))).collect()
        };
        let candidates = unsatisfied(game_id, &checked, &installed, &requirements, &domain);
        let dlc = dlc_needed(&checked, &requirements);
        if !dlc.is_empty() {
            tracing::info!("{}", dlc_details(&dlc));
        }

        // The required mods' main files: only a mod with exactly one is suggested.
        let targets: Vec<u64> = {
            let mut t: Vec<u64> = candidates.iter().filter_map(|c| c.node.mod_id.trim().parse().ok()).collect();
            t.sort_unstable();
            t.dedup();
            t
        };
        let files: HashMap<u64, Vec<MainFile>> = futures::stream::iter(targets.into_iter().map(|mod_id| {
            let (this, domain) = (self.clone(), domain.clone());
            async move { (mod_id, this.main_files(&domain, mod_id).await) }
        }))
        .buffer_unordered(4)
        .filter_map(|(id, r)| async move {
            match r {
                Ok(files) => Some((id, files)),
                Err(e) => {
                    tracing::warn!(mod_id = id, error = %format!("{e:#}"), "fetching a requirement's files");
                    None
                }
            }
        })
        .collect()
        .await;

        let missing: Vec<MissingRequirement> = candidates
            .iter()
            .filter_map(|c| {
                let mod_id: u64 = c.node.mod_id.trim().parse().ok()?;
                let mains = files.get(&mod_id)?;
                if mains.len() != 1 {
                    return None;
                }
                let url = c.node.url.trim();
                let mod_url = if url.is_empty() { format!("{WEBSITE}/{domain}/mods/{mod_id}") } else { url.to_string() };
                let notes = c.node.notes.clone().filter(|n| !n.trim().is_empty());
                let name = [c.node.mod_name.as_str(), mod_url.as_str(), notes.as_deref().unwrap_or("")]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap_or_default()
                    .to_string();
                Some(MissingRequirement {
                    id: c.node.id.clone(),
                    domain: domain.clone(),
                    mod_id,
                    mod_name: name,
                    notes,
                    mod_url,
                    main_file: mains[0].clone(),
                    required_by_mod_id: c.required_by_mod_id,
                    required_by: c.required_by.clone(),
                    required_by_name: c.required_by_name.clone(),
                    required_by_url: c.required_by_url.clone(),
                    hidden: hidden.get(&c.required_by_mod_id.to_string()).is_some_and(|l| l.contains(&c.node.id)),
                })
            })
            .collect();
        let with_issues = missing.iter().map(|m| m.required_by_mod_id).collect::<HashSet<_>>().len();
        let message = if !errors.is_empty() {
            format!(
                "Nexus mod requirements check incomplete: {} fetch error(s), {} issues found in {} mods checked",
                errors.len(),
                missing.len(),
                checked.len()
            )
        } else if missing.is_empty() {
            format!("All Nexus mod requirements satisfied (checked {} mods)", checked.len())
        } else {
            format!("Found {} requirement issues across {with_issues} mods", missing.len())
        };
        Ok(ModsChecked { missing, message, errors, dlc })
    }

    /// Keep requirements that came with mod details.
    pub(crate) fn cache_requirements(&self, game_id: u64, details: &[ModDetails]) {
        let mut cache = self.health.requirements.lock();
        for d in details {
            if let Some(r) = &d.mod_requirements {
                cache.insert((game_id, d.mod_id), (Instant::now(), r.clone()));
            }
        }
    }

    /// A mod's main files, newest first (cached four hours).
    async fn main_files(&self, domain: &str, mod_id: u64) -> Result<Vec<MainFile>> {
        let key = (domain.to_string(), mod_id);
        if let Some((at, files)) = self.health.main_files.lock().get(&key)
            && at.elapsed() < CACHE_TTL
        {
            return Ok(files.clone());
        }
        let files = self.nexus.mod_files(domain, mod_id).await?;
        let mut mains: Vec<&crate::nexus::FileInfo> = files.files.iter().filter(|f| f.category_id == Some(MAIN_FILE)).collect();
        mains.sort_by_key(|f| std::cmp::Reverse(f.uploaded_timestamp));
        let out: Vec<MainFile> =
            mains.into_iter().map(|f| MainFile { file_id: f.file_id, name: f.name.clone(), version: f.version.clone() }).collect();
        self.health.main_files.lock().insert(key, (Instant::now(), out.clone()));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nexus::community::{Requirement, RequirementPage};

    fn req(id: &str, game: &str, mod_id: &str, external: bool) -> Requirement {
        Requirement {
            id: id.into(),
            game_id: game.into(),
            mod_id: mod_id.into(),
            mod_name: format!("mod {mod_id}"),
            notes: None,
            url: String::new(),
            external_requirement: external,
        }
    }

    #[test]
    fn what_counts_as_missing() {
        let mut requirements = HashMap::new();
        requirements.insert(
            10,
            ModRequirements {
                nexus_requirements: RequirementPage {
                    nodes: vec![
                        req("a", "1704", "20", false), // installed
                        req("b", "1704", "30", false), // missing
                        req("c", "1704", "31", true),  // external: left out
                        req("d", "1100", "32", false), // another game
                        req("e", "", "33", false),     // no game: this one
                        req("f", "1704", "0", false),  // no mod id
                        req("g", "1704", "30", false), // the same mod again
                    ],
                    total_count: 7,
                },
                dlc_requirements: vec![],
            },
        );
        let checked = vec![(10, "ten".to_string(), "Ten".to_string()), (11, "eleven".to_string(), "Eleven".to_string())];
        let installed = HashSet::from([10, 11, 20]);
        let out = unsatisfied(1704, &checked, &installed, &requirements, "skyrimspecialedition");
        let ids: Vec<&str> = out.iter().map(|c| c.node.id.as_str()).collect();
        assert_eq!(ids, ["b", "e"]);
        assert_eq!(out[0].required_by_name, "Ten");
        assert_eq!(out[0].required_by_url, "https://www.nexusmods.com/skyrimspecialedition/mods/10");
    }

    #[test]
    fn the_dlc_text_is_upstreams() {
        let dlc = |mod_name: &str, name: &str, notes: Option<&str>| DlcNeeded { mod_name: mod_name.into(), name: name.into(), id: None, notes: notes.map(Into::into) };
        let needed = [dlc("A", "One", Some("why")), dlc("A", "Two", None), dlc("B", "One", None)];
        assert_eq!(dlc_details(&needed), "=== DLC Requirements (Please Verify) ===\nA:\n  • One (why)\n  • Two\nB:\n  • One");
    }
}
