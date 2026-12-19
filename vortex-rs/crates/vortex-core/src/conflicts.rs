//! File conflicts between enabled mods, the rules that settle them, rule
//! cycles and file overrides. Ports upstream's `mod-dependency-manager`
//! extension: `util/conflicts.ts` (which mods deploy the same files, and the
//! rule their file times suggest), `util/blacklist.ts`, the unresolved check
//! (`unsolvedConflictsCheck.ts`, `isConflictResolved`), the cycle report of
//! `util/sort` (`alg.findCycles`) and the rule changes the conflict editor,
//! the override editor and the rule editor save.
//!
//! Conflicts are computed off the UI thread, a moment after the enabled mods
//! change, from each mod's staged file list. The lists are cached per mod and
//! only read again when a mod is (re)installed, so toggling mods in a
//! collection of thousands stays quick.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use rayon::prelude::*;

use crate::engine::Engine;
use crate::games::{self, GameSupport};
use crate::state::{ModEntry, ModRule, RuleKind};

/// A file more than one enabled mod deploys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFile {
    /// Where it goes, relative to the game folder (`/` separated).
    pub path: String,
    /// The mods that deploy it, with the file's path inside each mod's
    /// staging folder (what [`ModEntry::file_overrides`] lists).
    pub providers: Vec<(String, String)>,
}

/// One mod's conflict with another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// The other mod's id.
    pub other: String,
    /// The files both deploy: indexes into [`Conflicts::files`].
    pub files: Vec<u32>,
    /// The rule the file times suggest for this mod against the other:
    /// `Before` when this mod's copies are all older (the newer one should
    /// win), `After` when they are all newer, `None` when they disagree or
    /// are the same age (upstream `suggestion`).
    pub suggestion: Option<RuleKind>,
}

/// The file conflicts between the enabled mods.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conflicts {
    pub files: Vec<SharedFile>,
    /// Mod id → its conflicts, in the other mod's id order.
    pub by_mod: BTreeMap<String, Vec<Conflict>>,
}

impl Conflicts {
    pub fn of(&self, id: &str) -> &[Conflict] {
        self.by_mod.get(id).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The conflicts of `id` that no rule settles.
    pub fn unresolved_of<'a>(&'a self, id: &str, mods: &BTreeMap<String, ModEntry>) -> Vec<&'a Conflict> {
        let Some(m) = mods.get(id) else { return Vec::new() };
        self.of(id)
            .iter()
            .filter(|c| mods.get(&c.other).is_some_and(|o| !is_resolved(m, o)))
            .collect()
    }

    /// Mods with at least one conflict no rule settles, in id order.
    pub fn unresolved_mods(&self, mods: &BTreeMap<String, ModEntry>) -> Vec<String> {
        self.by_mod.keys().filter(|id| !self.unresolved_of(id, mods).is_empty()).cloned().collect()
    }

    /// Pairs of mods whose conflict no rule settles, each pair once.
    pub fn unresolved_pairs(&self, mods: &BTreeMap<String, ModEntry>) -> usize {
        self.by_mod
            .iter()
            .map(|(id, cs)| {
                let Some(m) = mods.get(id) else { return 0 };
                cs.iter().filter(|c| c.other.as_str() > id.as_str() && mods.get(&c.other).is_some_and(|o| !is_resolved(m, o))).count()
            })
            .sum()
    }

    /// The shared files a mod deploys, as indexes into [`Conflicts::files`].
    pub fn files_of(&self, id: &str) -> BTreeSet<u32> {
        self.of(id).iter().flat_map(|c| c.files.iter().copied()).collect()
    }
}

/// The before/after/conflicts rule `m` has on `other`, if any.
pub fn order_rule(m: &ModEntry, other: &str) -> Option<RuleKind> {
    m.rules
        .iter()
        .find(|r| r.target == other && matches!(r.kind, RuleKind::Before | RuleKind::After | RuleKind::Conflicts))
        .map(|r| r.kind)
}

/// Does a rule settle the conflict between `a` and `b`? Either one having a
/// before, after or conflicts rule on the other does (upstream
/// `isConflictResolved`).
pub fn is_resolved(a: &ModEntry, b: &ModEntry) -> bool {
    order_rule(a, &b.id).is_some() || order_rule(b, &a.id).is_some()
}

/// The opposite load order rule (what `a before b` means for `b`).
pub fn invert(kind: RuleKind) -> RuleKind {
    match kind {
        RuleKind::Before => RuleKind::After,
        RuleKind::After => RuleKind::Before,
        other => other,
    }
}

/// Files conflicts never count for (upstream `util/blacklist.ts`): installer
/// and readme files, version control files, macOS metadata, and mod manager
/// metadata. `rel` is lowercase with `/` separators.
pub fn ignored(rel: &str) -> bool {
    let mut parts = rel.split('/');
    let name = parts.next_back().unwrap_or("");
    let dirs: Vec<&str> = rel.split('/').collect();
    let dirs = &dirs[..dirs.len().saturating_sub(1)];
    dirs.last() == Some(&"fomod")
        || dirs.contains(&".git")
        || dirs.contains(&"_macosx")
        || name.starts_with("readme")
        || matches!(name, ".hgignore" | ".gitignore" | ".gitattributes" | "meta.ini" | "mod.manifest")
}

/// One staged file: its path inside the mod's staging folder (`/`
/// separated, as on disk) and its modification time in seconds.
pub type StagedFile = (Box<str>, i64);

/// The files in a mod's staging folder.
pub fn list_staged(root: &Path) -> Vec<StagedFile> {
    walkdir::WalkDir::new(root)
        .min_depth(1)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| {
            let rel = e.path().strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
            let mtime = e
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            Some((rel.into_boxed_str(), mtime))
        })
        .collect()
}

/// A mod's files as conflict detection sees them.
pub struct ModFiles<'a> {
    pub id: &'a str,
    /// Where the mod's type deploys, relative to the game folder, with a
    /// trailing `/` (empty for the game folder itself).
    pub prefix: &'a str,
    pub files: &'a [StagedFile],
}

fn key_hash(prefix: &str, rel: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in prefix.chars().chain(rel.chars()) {
        for l in c.to_lowercase() {
            l.hash(&mut h);
        }
    }
    h.finish()
}

fn key(prefix: &str, rel: &str) -> String {
    format!("{prefix}{rel}").to_lowercase()
}

/// Which files several mods deploy (upstream `getConflictMap`). Paths are
/// compared without regard to letter case, the way the game's file system
/// does on Windows.
pub fn compute(mods: &[ModFiles]) -> Conflicts {
    // Group by a hash of the lowercased target first: no string is built for
    // the (vast majority of) files only one mod has.
    let mut by_hash: HashMap<u64, Vec<(u32, u32)>> = HashMap::new();
    for (mi, m) in mods.iter().enumerate() {
        for (fi, (rel, _)) in m.files.iter().enumerate() {
            by_hash.entry(key_hash(m.prefix, rel)).or_default().push((mi as u32, fi as u32));
        }
    }
    let mut groups: Vec<(String, Vec<(u32, u32)>)> = Vec::new();
    for entries in by_hash.into_values() {
        if entries.len() < 2 {
            continue;
        }
        let mut by_key: BTreeMap<String, Vec<(u32, u32)>> = BTreeMap::new();
        for (mi, fi) in entries {
            let m = &mods[mi as usize];
            by_key.entry(key(m.prefix, &m.files[fi as usize].0)).or_default().push((mi, fi));
        }
        for (k, mut entries) in by_key {
            entries.sort_unstable();
            entries.dedup_by_key(|e| e.0);
            if entries.len() >= 2 && !ignored(&k) {
                groups.push((k, entries));
            }
        }
    }
    groups.sort_by(|a, b| a.0.cmp(&b.0));

    #[derive(Default)]
    struct Pair {
        files: Vec<u32>,
        /// Votes of the file times for the lower-indexed mod: loads before / after.
        before: bool,
        after: bool,
    }
    let mut pairs: HashMap<(u32, u32), Pair> = HashMap::new();
    let mut out = Conflicts::default();
    for (_, entries) in &groups {
        let file_ix = out.files.len() as u32;
        let (m0, f0) = entries[0];
        let first = &mods[m0 as usize];
        out.files.push(SharedFile {
            path: format!("{}{}", first.prefix, first.files[f0 as usize].0),
            providers: entries.iter().map(|&(mi, fi)| (mods[mi as usize].id.to_string(), mods[mi as usize].files[fi as usize].0.to_string())).collect(),
        });
        for (i, &(ma, fa)) in entries.iter().enumerate() {
            for &(mb, fb) in &entries[i + 1..] {
                let pair = pairs.entry((ma, mb)).or_default();
                pair.files.push(file_ix);
                let (ta, tb) = (mods[ma as usize].files[fa as usize].1, mods[mb as usize].files[fb as usize].1);
                if ta < tb {
                    pair.before = true;
                } else if ta > tb {
                    pair.after = true;
                }
            }
        }
    }
    for ((a, b), pair) in pairs {
        let suggestion = match (pair.before, pair.after) {
            (true, false) => Some(RuleKind::Before),
            (false, true) => Some(RuleKind::After),
            _ => None,
        };
        let (ida, idb) = (mods[a as usize].id, mods[b as usize].id);
        out.by_mod.entry(ida.to_string()).or_default().push(Conflict {
            other: idb.to_string(),
            files: pair.files.clone(),
            suggestion,
        });
        out.by_mod.entry(idb.to_string()).or_default().push(Conflict {
            other: ida.to_string(),
            files: pair.files,
            suggestion: suggestion.map(invert),
        });
    }
    for list in out.by_mod.values_mut() {
        list.sort_by(|a, b| a.other.cmp(&b.other));
    }
    out
}

/// Groups of mods whose load order rules form a cycle ("A after B" and "B
/// after A"), each in id order (upstream `alg.findCycles`: the strongly
/// connected components with more than one mod).
pub fn find_cycles(mods: &[&ModEntry]) -> Vec<Vec<String>> {
    let index: HashMap<&str, usize> = mods.iter().enumerate().map(|(i, m)| (m.id.as_str(), i)).collect();
    let mut succ: Vec<Vec<usize>> = vec![Vec::new(); mods.len()];
    for (i, m) in mods.iter().enumerate() {
        for rule in &m.rules {
            let Some(&j) = index.get(rule.target.as_str()) else { continue };
            match rule.kind {
                RuleKind::After if i != j => succ[j].push(i),
                RuleKind::Before if i != j => succ[i].push(j),
                _ => {}
            }
        }
    }
    // Tarjan, iteratively (collections nest deep enough to blow the stack).
    let n = mods.len();
    let (mut ix, mut low, mut on_stack) = (vec![usize::MAX; n], vec![0usize; n], vec![false; n]);
    let mut stack: Vec<usize> = Vec::new();
    let mut next = 0usize;
    let mut cycles: Vec<Vec<String>> = Vec::new();
    for root in 0..n {
        if ix[root] != usize::MAX {
            continue;
        }
        let mut work: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some(&mut (v, ref mut edge)) = work.last_mut() {
            if *edge == 0 && ix[v] == usize::MAX {
                ix[v] = next;
                low[v] = next;
                next += 1;
                stack.push(v);
                on_stack[v] = true;
            }
            if let Some(&w) = succ[v].get(*edge) {
                *edge += 1;
                if ix[w] == usize::MAX {
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(ix[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == ix[v] {
                let mut component = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    component.push(mods[w].id.clone());
                    if w == v {
                        break;
                    }
                }
                if component.len() > 1 {
                    component.sort();
                    cycles.push(component);
                }
            }
        }
    }
    cycles.sort();
    cycles
}

/// Which provider deploys a shared file: the last one in deployment order
/// that doesn't skip it with a file override; when they all skip it, the
/// last one (upstream deploys the file override winner the same way).
/// `order` maps mod ids to their deployment position.
pub fn provider<'a>(file: &'a SharedFile, mods: &BTreeMap<String, ModEntry>, order: &HashMap<&str, usize>) -> Option<&'a str> {
    let pos = |id: &str| order.get(id).copied().unwrap_or(0);
    let skips = |id: &str, rel: &str| mods.get(id).is_some_and(|m| overrides(m, rel));
    file.providers
        .iter()
        .filter(|(id, rel)| !skips(id, rel))
        .max_by_key(|(id, _)| pos(id))
        .or_else(|| file.providers.iter().max_by_key(|(id, _)| pos(id)))
        .map(|(id, _)| id.as_str())
}

/// The provider the load order alone picks (the "Default" of the override editor).
pub fn default_provider<'a>(file: &'a SharedFile, order: &HashMap<&str, usize>) -> Option<&'a str> {
    file.providers.iter().max_by_key(|(id, _)| order.get(id.as_str()).copied().unwrap_or(0)).map(|(id, _)| id.as_str())
}

fn norm(rel: &str) -> String {
    rel.replace('\\', "/").trim_start_matches('/').to_lowercase()
}

/// Does `m` skip the file at `rel` (relative to its staging folder)?
pub fn overrides(m: &ModEntry, rel: &str) -> bool {
    let rel = norm(rel);
    m.file_overrides.iter().any(|o| norm(o) == rel)
}

/// A change to the before/after/conflicts rule a mod has on another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleEdit {
    pub mod_id: String,
    pub other: String,
    /// `None` removes the rule.
    pub kind: Option<RuleKind>,
}

/// The file a shared file should come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderChoice {
    pub file: SharedFile,
    pub chosen: String,
}

/// Apply rule edits to the mods (upstream ConflictEditor's save: the old
/// before/after/conflicts rule on the other mod goes, the new one comes).
/// Returns whether anything changed.
pub fn apply_rule_edits(mods: &mut BTreeMap<String, ModEntry>, edits: &[RuleEdit]) -> bool {
    let mut changed = false;
    for e in edits {
        if e.mod_id == e.other || !mods.contains_key(&e.other) {
            continue;
        }
        let Some(m) = mods.get_mut(&e.mod_id) else { continue };
        let before = m.rules.len();
        let had = order_rule(m, &e.other);
        if had == e.kind {
            continue;
        }
        m.rules.retain(|r| !(r.target == e.other && matches!(r.kind, RuleKind::Before | RuleKind::After | RuleKind::Conflicts)));
        if let Some(kind) = e.kind {
            m.rules.push(ModRule { kind, target: e.other.clone() });
        }
        changed |= m.rules.len() != before || e.kind.is_some();
    }
    changed
}

/// Make `chosen` provide each file (upstream OverrideEditor's save): when
/// the load order already picks it, nobody overrides the file; otherwise
/// every other provider skips it. Returns the mods whose overrides changed.
pub fn apply_provider_choices(
    mods: &mut BTreeMap<String, ModEntry>,
    choices: &[ProviderChoice],
    order: &HashMap<&str, usize>,
) -> BTreeSet<String> {
    let mut changed = BTreeSet::new();
    for c in choices {
        let natural = default_provider(&c.file, order).map(str::to_string);
        for (id, rel) in &c.file.providers {
            let Some(m) = mods.get_mut(id) else { continue };
            let skip = natural.as_deref() != Some(c.chosen.as_str()) && *id != c.chosen;
            let has = overrides(m, rel);
            if skip && !has {
                m.file_overrides.push(rel.clone());
                changed.insert(id.clone());
            } else if !skip && has {
                let n = norm(rel);
                m.file_overrides.retain(|o| norm(o) != n);
                changed.insert(id.clone());
            }
        }
    }
    changed
}

/// What conflict detection was last run on: the enabled mods, their types
/// and install times, and the game folder.
fn input_signature(game: &str, game_dir: &Path, mods: &BTreeMap<String, ModEntry>) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    game.hash(&mut h);
    game_dir.hash(&mut h);
    for m in mods.values().filter(|m| m.enabled && m.mod_type != "collection") {
        m.id.hash(&mut h);
        m.mod_type.hash(&mut h);
        m.installed_at.hash(&mut h);
    }
    h.finish()
}

fn rules_signature(mods: &BTreeMap<String, ModEntry>) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for m in mods.values().filter(|m| m.enabled && m.mod_type != "collection") {
        m.id.hash(&mut h);
        for r in &m.rules {
            if matches!(r.kind, RuleKind::Before | RuleKind::After) {
                (r.kind as u8).hash(&mut h);
                r.target.hash(&mut h);
            }
        }
    }
    h.finish()
}

/// The enabled mods in deployment order: id → position.
pub fn order_index(mods: &BTreeMap<String, ModEntry>) -> HashMap<&str, usize> {
    let enabled: Vec<&ModEntry> = mods.values().filter(|m| m.enabled && m.mod_type != "collection").collect();
    let mut warnings = Vec::new();
    crate::deploy::deployment_order(&enabled, &mut warnings)
        .into_iter()
        .enumerate()
        .map(|(i, m)| (m.id.as_str(), i))
        .collect()
}

/// The engine's bookkeeping for conflict detection.
#[derive(Default)]
pub(crate) struct ConflictCheck {
    /// The input the shown (or running) result is for.
    computed: Option<u64>,
    running: bool,
    rules: Option<u64>,
    /// Staged file lists by mod id, with the install time they were read for.
    cache: HashMap<String, (DateTime<Utc>, Arc<Vec<StagedFile>>)>,
}

/// How long the enabled mods must stay unchanged before conflicts are
/// computed (upstream waits 2 seconds after the last change).
const SETTLE: Duration = Duration::from_millis(800);

impl Engine {
    /// Bring the conflicts and rule cycles in the snapshot up to date with
    /// the enabled mods. Cheap when nothing changed; the file walk runs in
    /// the background once the mods have settled, and not while a collection
    /// installs or a deployment runs (upstream suppresses it then too).
    pub fn check_conflicts(self: &Arc<Self>) {
        let (sig, rules_sig, busy, cycles) = {
            let s = self.snapshot();
            let Some(game) = s.game.as_ref() else { return };
            let Some(dir) = game.dir.as_ref() else { return };
            let mods = &s.game_state.mods;
            let sig = input_signature(&game.id, dir, mods);
            let rules_sig = rules_signature(mods);
            let busy = s.deploying || s.installs.iter().any(|i| i.stage.is_running());
            let cycles = if self.conflict_check.lock().rules != Some(rules_sig) {
                let enabled: Vec<&ModEntry> = mods.values().filter(|m| m.enabled && m.mod_type != "collection").collect();
                Some(find_cycles(&enabled))
            } else {
                None
            };
            (sig, rules_sig, busy, cycles)
        };
        if let Some(cycles) = cycles {
            self.conflict_check.lock().rules = Some(rules_sig);
            if self.snapshot().rule_cycles != cycles {
                self.mutate(|s| s.rule_cycles = cycles);
            }
        }
        {
            let mut check = self.conflict_check.lock();
            if busy || check.running || check.computed == Some(sig) {
                return;
            }
            check.running = true;
            check.computed = Some(sig);
        }
        let this = self.clone();
        self.spawn(async move {
            let result = this.compute_conflicts(sig).await;
            this.conflict_check.lock().running = false;
            if let Err(e) = &result {
                // Try again on the next change.
                this.conflict_check.lock().computed = None;
                tracing::warn!("conflict detection: {e:#}");
            }
            // Something may have changed meanwhile.
            this.check_conflicts();
            result
        });
    }

    async fn compute_conflicts(self: &Arc<Self>, mut sig: u64) -> anyhow::Result<()> {
        // Wait for the mods to settle.
        loop {
            tokio::time::sleep(SETTLE).await;
            let now = {
                let s = self.snapshot();
                let Some(game) = s.game.as_ref() else { return Ok(()) };
                let Some(dir) = game.dir.as_ref() else { return Ok(()) };
                input_signature(&game.id, dir, &s.game_state.mods)
            };
            if now == sig {
                break;
            }
            sig = now;
            self.conflict_check.lock().computed = Some(sig);
        }
        let Some(game) = self.game() else { return Ok(()) };
        let Some(game_dir) = self.game_dir() else { return Ok(()) };
        let staging = self.paths.staging(game.id());
        let mods: Vec<(String, String, DateTime<Utc>)> = self
            .snapshot()
            .game_state
            .mods
            .values()
            .filter(|m| m.enabled && m.mod_type != "collection")
            .map(|m| (m.id.clone(), m.mod_type.clone(), m.installed_at))
            .collect();
        let cache = std::mem::take(&mut self.conflict_check.lock().cache);
        let (conflicts, cache) =
            tokio::task::spawn_blocking(move || detect(game.as_ref(), &game_dir, &staging, &mods, cache)).await?;
        {
            let mut check = self.conflict_check.lock();
            check.cache = cache;
            if check.computed != Some(sig) {
                // Changed while computing: the next check runs again.
                return Ok(());
            }
        }
        self.mutate(|s| s.conflicts = Some(Arc::new(conflicts)));
        Ok(())
    }

    /// Forget the staged file lists of mods whose files changed (an
    /// external change was imported into staging).
    pub(crate) fn forget_staged_lists(&self, ids: &BTreeSet<String>) {
        let mut check = self.conflict_check.lock();
        for id in ids {
            check.cache.remove(id);
        }
        check.computed = None;
    }

    /// Save the conflict editor's rules.
    pub fn set_conflict_rules(&self, edits: Vec<RuleEdit>) {
        self.mutate_persisted(|s| {
            if apply_rule_edits(&mut s.game_state.mods, &edits) {
                s.needs_deploy = true;
            }
        });
    }

    /// Add a rule from the rule editor (upstream `Editor.tsx`), replacing a
    /// load order rule `mod_id` already has on `target`.
    pub fn add_mod_rule(&self, mod_id: &str, kind: RuleKind, target: &str) {
        if mod_id == target {
            return;
        }
        self.mutate_persisted(|s| {
            let mods = &mut s.game_state.mods;
            if !mods.contains_key(target) {
                return;
            }
            let Some(m) = mods.get_mut(mod_id) else { return };
            let load_order = matches!(kind, RuleKind::Before | RuleKind::After | RuleKind::Conflicts);
            m.rules.retain(|r| {
                !(r.target == target
                    && (r.kind == kind || (load_order && matches!(r.kind, RuleKind::Before | RuleKind::After | RuleKind::Conflicts))))
            });
            m.rules.push(ModRule { kind, target: target.to_string() });
            s.needs_deploy = true;
        });
    }

    /// Remove one rule (the rules popover's remove button).
    pub fn remove_mod_rule(&self, mod_id: &str, kind: RuleKind, target: &str) {
        self.mutate_persisted(|s| {
            if let Some(m) = s.game_state.mods.get_mut(mod_id) {
                let before = m.rules.len();
                m.rules.retain(|r| !(r.kind == kind && r.target == target));
                if m.rules.len() != before {
                    s.needs_deploy = true;
                }
            }
        });
    }

    /// Save the override editor: which mod provides each file.
    pub fn set_file_providers(&self, choices: Vec<ProviderChoice>) {
        self.mutate_persisted(|s| {
            let order: HashMap<String, usize> =
                order_index(&s.game_state.mods).into_iter().map(|(k, v)| (k.to_string(), v)).collect();
            let order: HashMap<&str, usize> = order.iter().map(|(k, v)| (k.as_str(), *v)).collect();
            if !apply_provider_choices(&mut s.game_state.mods, &choices, &order).is_empty() {
                s.needs_deploy = true;
            }
        });
    }

    /// "Clear Rules" in the conflict editor, saved: the listed mods lose
    /// their file overrides (their rules go through [`Self::set_conflict_rules`]).
    pub fn clear_file_overrides(&self, ids: &[String]) {
        let ids: HashSet<&str> = ids.iter().map(String::as_str).collect();
        self.mutate_persisted(|s| {
            let mut changed = false;
            for m in s.game_state.mods.values_mut().filter(|m| ids.contains(m.id.as_str())) {
                changed |= !m.file_overrides.is_empty();
                m.file_overrides.clear();
            }
            s.needs_deploy |= changed;
        });
    }
}

/// Read the staged file lists (from the cache when the mod wasn't
/// reinstalled) and compute the conflicts.
#[allow(clippy::type_complexity)]
fn detect(
    game: &dyn GameSupport,
    game_dir: &Path,
    staging: &Path,
    mods: &[(String, String, DateTime<Utc>)],
    mut cache: HashMap<String, (DateTime<Utc>, Arc<Vec<StagedFile>>)>,
) -> (Conflicts, HashMap<String, (DateTime<Utc>, Arc<Vec<StagedFile>>)>) {
    let fresh: Vec<(String, DateTime<Utc>, Arc<Vec<StagedFile>>)> = mods
        .par_iter()
        .filter(|(id, _, at)| cache.get(id).is_none_or(|(t, _)| t != at))
        .map(|(id, _, at)| (id.clone(), *at, Arc::new(list_staged(&staging.join(id)))))
        .collect();
    for (id, at, files) in fresh {
        cache.insert(id, (at, files));
    }
    let wanted: HashSet<&str> = mods.iter().map(|(id, _, _)| id.as_str()).collect();
    cache.retain(|id, _| wanted.contains(id.as_str()));
    let prefixes: Vec<String> = mods.iter().map(|(_, ty, _)| target_prefix(game, ty, game_dir)).collect();
    let lists: Vec<ModFiles> = mods
        .iter()
        .zip(prefixes.iter())
        .map(|((id, _, _), prefix)| ModFiles { id, prefix, files: cache.get(id).map(|(_, f)| f.as_slice()).unwrap_or(&[]) })
        .collect();
    let conflicts = compute(&lists);
    (conflicts, cache)
}

/// Where a mod type deploys, relative to the game folder, as a key prefix.
fn target_prefix(game: &dyn GameSupport, mod_type: &str, game_dir: &Path) -> String {
    let target: PathBuf = games::mod_type_target(game, mod_type, game_dir);
    let rel = match target.strip_prefix(game_dir) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        // Outside the game folder (a type deploying to a documents folder):
        // the absolute path keeps it apart from everything else.
        Err(_) => target.to_string_lossy().replace('\\', "/"),
    };
    if rel.is_empty() || rel.ends_with('/') { rel } else { format!("{rel}/") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(list: &[(&str, i64)]) -> Vec<StagedFile> {
        list.iter().map(|(p, t)| (Box::from(*p), *t)).collect()
    }

    fn m(id: &str, rules: Vec<(RuleKind, &str)>) -> ModEntry {
        let mut m = ModEntry::new_for_test(id);
        m.enabled = true;
        m.rules = rules.into_iter().map(|(kind, t)| ModRule { kind, target: t.into() }).collect();
        m
    }

    #[test]
    fn finds_files_several_mods_deploy() {
        let a = files(&[("Data/Textures/Rock.dds", 100), ("data/a.esp", 1), ("fomod/ModuleConfig.xml", 1)]);
        let b = files(&[("data/textures/rock.dds", 200), ("data/b.esp", 1), ("fomod/ModuleConfig.xml", 1)]);
        let c = files(&[("Textures/rock.dds", 50)]);
        let conflicts = compute(&[
            ModFiles { id: "a", prefix: "", files: &a },
            ModFiles { id: "b", prefix: "", files: &b },
            // Another mod type deploying into Data: the same target.
            ModFiles { id: "c", prefix: "Data/", files: &c },
        ]);
        assert_eq!(conflicts.files.len(), 1, "{conflicts:?}");
        let shared = &conflicts.files[0];
        assert_eq!(shared.path, "Data/Textures/Rock.dds");
        assert_eq!(shared.providers.len(), 3);
        assert!(shared.providers.contains(&("c".to_string(), "Textures/rock.dds".to_string())));
        // a's copy is older than b's: a should load before b.
        let ab = conflicts.of("a").iter().find(|c| c.other == "b").unwrap();
        assert_eq!(ab.suggestion, Some(RuleKind::Before));
        let ba = conflicts.of("b").iter().find(|c| c.other == "a").unwrap();
        assert_eq!(ba.suggestion, Some(RuleKind::After));
        let ca = conflicts.of("c").iter().find(|c| c.other == "a").unwrap();
        assert_eq!(ca.suggestion, Some(RuleKind::Before));
        assert_eq!(conflicts.of("a").len(), 2);
    }

    #[test]
    fn mixed_file_times_suggest_nothing() {
        let a = files(&[("x.txt", 1), ("y.txt", 5)]);
        let b = files(&[("x.txt", 2), ("y.txt", 4)]);
        let c = files(&[("z.txt", 1)]);
        let conflicts = compute(&[
            ModFiles { id: "a", prefix: "", files: &a },
            ModFiles { id: "b", prefix: "", files: &b },
            ModFiles { id: "c", prefix: "", files: &c },
        ]);
        assert_eq!(conflicts.of("a")[0].suggestion, None);
        assert_eq!(conflicts.of("a")[0].files.len(), 2);
        assert!(conflicts.of("c").is_empty());
    }

    #[test]
    fn ignores_installer_and_readme_files() {
        for f in ["fomod/info.xml", "a/fomod/script.cs", "readme.txt", "docs/readme-mod.md", ".git/head", "meta.ini", "_macosx/a/b"] {
            assert!(ignored(f), "{f}");
        }
        for f in ["data/fomodlike.esp", "data/textures/rock.dds", "fomod.txt"] {
            assert!(!ignored(f), "{f}");
        }
    }

    #[test]
    fn rules_resolve_conflicts() {
        let a = files(&[("x.txt", 1)]);
        let b = files(&[("x.txt", 2)]);
        let conflicts = compute(&[ModFiles { id: "a", prefix: "", files: &a }, ModFiles { id: "b", prefix: "", files: &b }]);
        let mut mods: BTreeMap<String, ModEntry> = [("a", m("a", vec![])), ("b", m("b", vec![]))].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        assert_eq!(conflicts.unresolved_mods(&mods), vec!["a", "b"]);
        assert_eq!(conflicts.unresolved_pairs(&mods), 1);
        // A rule on either side settles it for both.
        assert!(apply_rule_edits(&mut mods, &[RuleEdit { mod_id: "b".into(), other: "a".into(), kind: Some(RuleKind::After) }]));
        assert!(conflicts.unresolved_mods(&mods).is_empty());
        assert_eq!(conflicts.unresolved_pairs(&mods), 0);
        // A new choice replaces the old rule rather than adding a second one.
        apply_rule_edits(&mut mods, &[RuleEdit { mod_id: "b".into(), other: "a".into(), kind: Some(RuleKind::Conflicts) }]);
        assert_eq!(mods["b"].rules.len(), 1);
        assert_eq!(order_rule(&mods["b"], "a"), Some(RuleKind::Conflicts));
        apply_rule_edits(&mut mods, &[RuleEdit { mod_id: "b".into(), other: "a".into(), kind: None }]);
        assert!(mods["b"].rules.is_empty());
        assert_eq!(conflicts.unresolved_pairs(&mods), 1);
    }

    #[test]
    fn finds_rule_cycles() {
        let a = m("a", vec![(RuleKind::After, "b")]);
        let b = m("b", vec![(RuleKind::After, "c")]);
        let c = m("c", vec![(RuleKind::After, "a")]);
        let d = m("d", vec![(RuleKind::Before, "e")]);
        let e = m("e", vec![(RuleKind::Before, "d"), (RuleKind::After, "a")]);
        let f = m("f", vec![(RuleKind::After, "a"), (RuleKind::Requires, "a")]);
        let cycles = find_cycles(&[&a, &b, &c, &d, &e, &f]);
        assert_eq!(cycles, vec![vec!["a".to_string(), "b".into(), "c".into()], vec!["d".to_string(), "e".into()]]);
        // Break one rule of each: no cycles left.
        let c = m("c", vec![]);
        let e = m("e", vec![(RuleKind::After, "a")]);
        assert!(find_cycles(&[&a, &b, &c, &d, &e, &f]).is_empty());
    }

    #[test]
    fn deep_rule_chains_dont_overflow() {
        let mods: Vec<ModEntry> = (0..20_000)
            .map(|i| {
                let mut e = m(&format!("m{i:05}"), vec![]);
                if i > 0 {
                    e.rules.push(ModRule { kind: RuleKind::After, target: format!("m{:05}", i - 1) });
                }
                e
            })
            .collect();
        let refs: Vec<&ModEntry> = mods.iter().collect();
        assert!(find_cycles(&refs).is_empty());
        let mut closed = mods.clone();
        closed[0].rules.push(ModRule { kind: RuleKind::After, target: "m19999".into() });
        let refs: Vec<&ModEntry> = closed.iter().collect();
        assert_eq!(find_cycles(&refs)[0].len(), 20_000);
    }

    #[test]
    fn file_overrides_pick_the_provider() {
        let file = SharedFile {
            path: "data/x.txt".into(),
            providers: vec![("a".into(), "Data/X.txt".into()), ("b".into(), "data/x.txt".into()), ("c".into(), "x.txt".into())],
        };
        let mut mods: BTreeMap<String, ModEntry> =
            ["a", "b", "c"].into_iter().map(|k| (k.to_string(), m(k, vec![]))).collect();
        let order: HashMap<&str, usize> = [("a", 0), ("b", 1), ("c", 2)].into_iter().collect();
        assert_eq!(provider(&file, &mods, &order), Some("c"));
        assert_eq!(default_provider(&file, &order), Some("c"));

        // Choose a: b and c skip the file.
        let changed = apply_provider_choices(&mut mods, &[ProviderChoice { file: file.clone(), chosen: "a".into() }], &order);
        assert_eq!(changed.into_iter().collect::<Vec<_>>(), vec!["b", "c"]);
        assert_eq!(mods["c"].file_overrides, vec!["x.txt".to_string()]);
        assert!(mods["a"].file_overrides.is_empty());
        assert_eq!(provider(&file, &mods, &order), Some("a"));

        // Back to the default: no overrides left.
        apply_provider_choices(&mut mods, &[ProviderChoice { file: file.clone(), chosen: "c".into() }], &order);
        assert!(mods.values().all(|m| m.file_overrides.is_empty()));
        assert_eq!(provider(&file, &mods, &order), Some("c"));

        // Everyone skipping it: the last one still deploys it.
        for id in ["a", "b", "c"] {
            let rel = file.providers.iter().find(|(p, _)| p == id).unwrap().1.clone();
            mods.get_mut(id).unwrap().file_overrides.push(rel);
        }
        assert_eq!(provider(&file, &mods, &order), Some("c"));
    }
}
