//! Deployment (port of `mod_management` deployment + the hardlink activator).
//!
//! Enabled mods are ordered by their before/after rules, every staged file is
//! mapped to a target path (later mods win conflicts, file overrides win
//! outright), and the result is diffed against the previous manifest so a
//! redeploy only touches what changed. Links are created in parallel.
//!
//! Files that already exist in the game folder and are not ours are renamed to
//! `<name>.vortex_backup` and restored on purge, like upstream.
//!
//! Nothing that isn't ours is ever deleted or overwritten. A deployed file
//! counts as ours only while it is still the one we placed: a hard link to the
//! staged file, or a file with the size and modification time we recorded.
//! Anything the game, the user or another tool replaced or edited is left
//! where it is (or, when a mod needs its place, moved aside under a backup
//! name) and reported in the warnings. Backups are only ever renamed onto
//! paths that are free.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufRead};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::fsops::{confined_rel, read_json, rename_no_clobber, write_json_atomic};
use crate::games::{self, GameSupport};
use crate::state::{ModEntry, RuleKind};

pub const BACKUP_SUFFIX: &str = ".vortex_backup";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestFile {
    pub mod_id: String,
    pub source: PathBuf,
    pub size: u64,
    /// Modification time of the deployed file when we placed it, in
    /// nanoseconds since 1970. Manifests from before it was recorded lack it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime: Option<u64>,
}

impl ManifestFile {
    /// Does `md` still describe exactly the file we placed?
    fn matches(&self, md: &fs::Metadata) -> bool {
        self.mtime.is_some() && md.len() == self.size && mtime_ns(md) == self.mtime
    }
}

fn mtime_ns(md: &fs::Metadata) -> Option<u64> {
    let since = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(since.as_nanos()).ok()
}

/// The file at a target path, and whether it is the same file as `source`
/// (a hard link to it). Follows symlinks; `NotFound` when nothing is there.
struct Probe {
    md: fs::Metadata,
    linked: bool,
}

fn probe(target: &Path, source: &Path) -> io::Result<Probe> {
    let t = same_file::Handle::from_path(target)?;
    let md = t.as_file().metadata()?;
    let linked = md.is_file() && same_file::Handle::from_path(source).is_ok_and(|s| s == t);
    Ok(Probe { md, linked })
}

/// Byte-for-byte comparison; only used for manifests without recorded times.
fn same_content(a: &Path, b: &Path) -> bool {
    let (Ok(fa), Ok(fb)) = (fs::File::open(a), fs::File::open(b)) else { return false };
    let mut ra = io::BufReader::with_capacity(1 << 16, fa);
    let mut rb = io::BufReader::with_capacity(1 << 16, fb);
    loop {
        let (Ok(ba), Ok(bb)) = (ra.fill_buf(), rb.fill_buf()) else { return false };
        if ba.is_empty() || bb.is_empty() {
            return ba.is_empty() && bb.is_empty();
        }
        let n = ba.len().min(bb.len());
        if ba[..n] != bb[..n] {
            return false;
        }
        ra.consume(n);
        rb.consume(n);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OnDisk {
    Missing,
    /// Still the file we placed (or a link to the staged file, edited or not:
    /// the staged file holds the same data, so removing the link loses nothing).
    Ours,
    /// Replaced or edited outside Vortex RS, or we can't tell.
    Changed,
}

fn on_disk(target: &Path, f: &ManifestFile) -> OnDisk {
    match probe(target, &f.source) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => OnDisk::Missing,
        Err(_) => OnDisk::Changed,
        Ok(p) if !p.md.is_file() => OnDisk::Changed,
        Ok(p) if p.linked || f.matches(&p.md) => OnDisk::Ours,
        Ok(p) if f.mtime.is_none() && p.md.len() == f.size && same_content(target, &f.source) => OnDisk::Ours,
        Ok(_) => OnDisk::Changed,
    }
}

enum Removal {
    Removed,
    Gone,
    Changed,
    Failed(io::Error),
}

/// Remove a file we deployed, but only while it is still ours.
fn remove_if_ours(target: &Path, f: &ManifestFile) -> Removal {
    match on_disk(target, f) {
        OnDisk::Missing => Removal::Gone,
        OnDisk::Changed => Removal::Changed,
        OnDisk::Ours => match fs::remove_file(target) {
            Ok(()) => Removal::Removed,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Removal::Gone,
            Err(e) => Removal::Failed(e),
        },
    }
}

/// Manifest backup keys by [`key`], so lookups match the way the file system does.
fn backup_index(manifest: &Manifest) -> HashMap<String, PathBuf> {
    manifest.backups.keys().map(|t| (key(t), t.clone())).collect()
}

/// Where the original of `target` is kept, for messages.
fn original_note(manifest: &Manifest, index: &HashMap<String, PathBuf>, target: &Path) -> String {
    index
        .get(&key(target))
        .and_then(|t| manifest.backups.get(t))
        .map(|b| format!("; the original is in {}", b.display()))
        .unwrap_or_default()
}

/// Put the backup of `target` back, if it has one. Never replaces a file: if
/// something is at `target` the backup stays where it is, still tracked.
fn restore_backup(manifest: &mut Manifest, index: &mut HashMap<String, PathBuf>, target: &Path) -> Option<String> {
    let k = key(target);
    let tracked = index.get(&k)?.clone();
    let backup = manifest.backups.get(&tracked)?.clone();
    let warning = match rename_no_clobber(&backup, &tracked) {
        Ok(()) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Some(format!("{}: its backup {} is gone, nothing to restore", tracked.display(), backup.display()))
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            return Some(format!(
                "{}: another file is there now, so the original stays in {}",
                tracked.display(),
                backup.display()
            ));
        }
        Err(e) => return Some(format!("{}: could not restore it from {}: {e}", tracked.display(), backup.display())),
    };
    manifest.backups.remove(&tracked);
    index.remove(&k);
    warning
}

/// Move a file that isn't ours out of a mod's way. The first file moved from a
/// target is the game's original: it is tracked and restored on purge. A file
/// we deployed that was changed since (`was_ours`), or anything there while an
/// original is already tracked, is kept under the next free name, untracked,
/// and the returned warning says where.
fn back_up(
    manifest: &mut Manifest,
    index: &mut HashMap<String, PathBuf>,
    target: &Path,
    was_ours: bool,
) -> io::Result<Option<String>> {
    let tracked = was_ours || index.contains_key(&key(target));
    let mut base = OsString::from(target.as_os_str());
    base.push(BACKUP_SUFFIX);
    for n in 0..1000 {
        let mut name = base.clone();
        if n > 0 {
            name.push(format!(".{n}"));
        }
        let candidate = PathBuf::from(name);
        match rename_no_clobber(target, &candidate) {
            Ok(()) if tracked => {
                return Ok(Some(format!(
                    "{}: changed outside Vortex RS; that version was moved to {}",
                    target.display(),
                    candidate.display()
                )));
            }
            Ok(()) => {
                manifest.backups.insert(target.to_path_buf(), candidate);
                index.insert(key(target), target.to_path_buf());
                return Ok(None);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no free backup name"))
}

/// What to do with one planned file.
enum Decision {
    /// Deployed and current. `Some` carries a refreshed size and time.
    Unchanged(Option<(u64, Option<u64>)>),
    /// Place it: nothing is there, or only our own file.
    Place,
    /// A file that isn't ours (any more) is in the way: move it aside first.
    BackUp { was_ours: bool },
    /// The file we placed was changed outside Vortex RS: leave it.
    KeepChanged,
    /// Can't deploy here.
    Blocked(String),
}

/// `current`: what the manifest says we deployed at this target, if anything.
fn decide(p: &Planned, current: Option<&ManifestFile>) -> Decision {
    let Some(f) = current else {
        return match fs::symlink_metadata(&p.target) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Decision::Place,
            Err(e) => Decision::Blocked(e.to_string()),
            Ok(md) if md.is_dir() => Decision::Blocked("a folder is in the way".into()),
            Ok(_) => Decision::BackUp { was_ours: false },
        };
    };
    if f.source != p.source {
        // Another mod's file that step 3 left (changed, or removing it failed):
        // replace it only while it is still ours.
        return match on_disk(&p.target, f) {
            OnDisk::Missing | OnDisk::Ours => Decision::Place,
            OnDisk::Changed => Decision::BackUp { was_ours: true },
        };
    }
    match probe(&p.target, &p.source) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Decision::Place,
        Err(e) => Decision::Blocked(e.to_string()),
        Ok(pr) if pr.md.is_dir() => Decision::Blocked("a folder is in the way".into()),
        // A link to the staged file: current (if it was edited in place, the
        // staged file was too).
        Ok(pr) if pr.linked => Decision::Unchanged((!f.matches(&pr.md)).then(|| (pr.md.len(), mtime_ns(&pr.md)))),
        // Our copy, or a link whose staged file was replaced since (reinstall):
        // current only while the staged file is the one we placed.
        Ok(pr) if f.matches(&pr.md) => {
            if fs::metadata(&p.source).is_ok_and(|s| f.matches(&s)) {
                Decision::Unchanged(None)
            } else {
                Decision::Place
            }
        }
        Ok(pr) if f.mtime.is_none() && pr.md.len() == f.size && same_content(&p.target, &p.source) => {
            Decision::Unchanged(Some((pr.md.len(), mtime_ns(&pr.md))))
        }
        Ok(_) => Decision::KeepChanged,
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Manifest {
    pub game_dir: PathBuf,
    /// Target path → what was deployed there.
    pub files: BTreeMap<PathBuf, ManifestFile>,
    /// Target path → backup of the file that was there before.
    pub backups: BTreeMap<PathBuf, PathBuf>,
    /// Folders that did not exist before we deployed (only these are ever removed).
    pub created_dirs: BTreeSet<PathBuf>,
    pub deployed_at: Option<DateTime<Utc>>,
}

/// Remove folders we created that are now empty, deepest first.
fn remove_created_empty_dirs(manifest: &mut Manifest) {
    let mut dirs: Vec<PathBuf> = manifest.created_dirs.iter().cloned().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in dirs {
        let empty = fs::read_dir(&d).map(|mut it| it.next().is_none()).unwrap_or(false);
        if (empty && fs::remove_dir(&d).is_ok()) || !d.exists() {
            manifest.created_dirs.remove(&d);
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DeployReport {
    pub linked: usize,
    pub removed: usize,
    pub unchanged: usize,
    /// Files provided by more than one mod.
    pub conflicts: usize,
    pub copied_instead_of_linked: usize,
    pub warnings: Vec<String>,
}

fn key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if cfg!(windows) || cfg!(target_os = "macos") { s.to_lowercase() } else { s }
}

/// Order mods so that every mod comes after the mods it must load after.
/// Base order (no rules): install time, then id. Cycles are broken in base order.
pub fn deployment_order<'a>(mods: &[&'a ModEntry], warnings: &mut Vec<String>) -> Vec<&'a ModEntry> {
    let index: HashMap<&str, usize> = mods.iter().enumerate().map(|(i, m)| (m.id.as_str(), i)).collect();
    let mut succ: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); mods.len()];
    let mut indeg = vec![0usize; mods.len()];
    let add_edge = |from: usize, to: usize, succ: &mut Vec<BTreeSet<usize>>, indeg: &mut Vec<usize>| {
        if from != to && succ[from].insert(to) {
            indeg[to] += 1;
        }
    };
    for (i, m) in mods.iter().enumerate() {
        for rule in &m.rules {
            let Some(&j) = index.get(rule.target.as_str()) else { continue };
            match rule.kind {
                RuleKind::After => add_edge(j, i, &mut succ, &mut indeg),
                RuleKind::Before => add_edge(i, j, &mut succ, &mut indeg),
                _ => {}
            }
        }
    }
    let rank = |i: usize| (mods[i].installed_at, mods[i].id.clone(), i);
    let mut ready: BTreeSet<(DateTime<Utc>, String, usize)> =
        (0..mods.len()).filter(|&i| indeg[i] == 0).map(rank).collect();
    let mut out = Vec::with_capacity(mods.len());
    let mut done = vec![false; mods.len()];
    while out.len() < mods.len() {
        let next = match ready.pop_first() {
            Some((_, _, i)) => i,
            None => {
                // cycle: take the earliest remaining mod
                let i = (0..mods.len()).filter(|&i| !done[i]).min_by_key(|&i| rank(i)).expect("remaining");
                warnings.push(format!("mod rules form a cycle around \"{}\"; order is a best guess", mods[i].name));
                i
            }
        };
        if done[next] {
            continue;
        }
        done[next] = true;
        out.push(mods[next]);
        for &s in &succ[next] {
            indeg[s] = indeg[s].saturating_sub(1);
            if indeg[s] == 0 && !done[s] {
                ready.insert(rank(s));
            }
        }
    }
    out
}

struct Planned {
    target: PathBuf,
    source: PathBuf,
    mod_id: String,
}

/// Deploy all enabled mods. `mods` is every mod of the game.
pub fn deploy(
    game: &dyn GameSupport,
    game_dir: &Path,
    staging_root: &Path,
    mods: &BTreeMap<String, ModEntry>,
    manifest_path: &Path,
) -> Result<DeployReport> {
    let mut report = DeployReport::default();
    let enabled: Vec<&ModEntry> = mods.values().filter(|m| m.enabled && m.mod_type != "collection").collect();
    let ordered = deployment_order(&enabled, &mut report.warnings);

    // 1. Plan: target key → winning file.
    let per_mod: Vec<Vec<Planned>> = ordered
        .par_iter()
        .map(|m| {
            let root = staging_root.join(&m.id);
            let target_root = games::mod_type_target(game, &m.mod_type, game_dir);
            walkdir::WalkDir::new(&root)
                .min_depth(1)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
                .filter_map(|e| {
                    let rel = e.path().strip_prefix(&root).ok()?.to_path_buf();
                    Some(Planned { target: target_root.join(&rel), source: e.path().to_path_buf(), mod_id: m.id.clone() })
                })
                .collect()
        })
        .collect();

    let mut plan: HashMap<String, Planned> = HashMap::new();
    for files in per_mod {
        for f in files {
            if plan.insert(key(&f.target), f).is_some() {
                report.conflicts += 1;
            }
        }
    }
    // File overrides: the overriding mod wins those files no matter the order.
    for m in &ordered {
        if m.file_overrides.is_empty() {
            continue;
        }
        let target_root = games::mod_type_target(game, &m.mod_type, game_dir);
        for rel in &m.file_overrides {
            // Overrides come from collections: never let one point outside the mod.
            let Some(rel_path) = confined_rel(rel).filter(|r| !r.as_os_str().is_empty()) else {
                report.warnings.push(format!("{}: file override \"{rel}\" ignored, it points outside the mod", m.name));
                continue;
            };
            let source = staging_root.join(&m.id).join(&rel_path);
            if source.is_file() {
                let target = target_root.join(&rel_path);
                plan.insert(key(&target), Planned { target, source, mod_id: m.id.clone() });
            }
        }
    }

    // 2. Diff against the previous deployment.
    let mut manifest: Manifest = read_json(manifest_path)?.unwrap_or_default();
    manifest.game_dir = game_dir.to_path_buf();
    let mut backups = backup_index(&manifest);
    let to_remove: Vec<(PathBuf, ManifestFile)> = manifest
        .files
        .iter()
        .filter(|(t, f)| plan.get(&key(t)).is_none_or(|p| p.source != f.source))
        .map(|(t, f)| (t.clone(), f.clone()))
        .collect();

    // 3. Remove files we no longer deploy, as long as they are still ours.
    let removals: Vec<(PathBuf, Removal)> =
        to_remove.par_iter().map(|(t, f)| (t.clone(), remove_if_ours(t, f))).collect();
    for (target, removal) in removals {
        // When another mod takes this place, the original stays backed up.
        let replanned = plan.contains_key(&key(&target));
        match removal {
            Removal::Failed(e) => {
                // Still deployed: it stays in the manifest so the next run retries.
                report.warnings.push(format!("{}: could not remove it: {e}", target.display()));
                continue;
            }
            Removal::Changed if !replanned => {
                let note = original_note(&manifest, &backups, &target);
                report.warnings.push(format!("{}: changed outside Vortex RS, left in place{note}", target.display()));
                manifest.files.remove(&target);
                continue;
            }
            // Another mod provides this file now: the entry stays so step 4
            // knows it was ours, and moves it aside rather than treating it
            // as the game's original.
            Removal::Changed => continue,
            Removal::Removed => report.removed += 1,
            Removal::Gone => {}
        }
        manifest.files.remove(&target);
        if !replanned {
            report.warnings.extend(restore_backup(&mut manifest, &mut backups, &target));
        }
    }

    // 4. Decide for every planned file, then link what needs it.
    let current: HashMap<String, PathBuf> = manifest.files.keys().map(|t| (key(t), t.clone())).collect();
    let decisions: Vec<(&Planned, Decision)> = plan
        .par_iter()
        .map(|(k, p)| (p, decide(p, current.get(k).and_then(|t| manifest.files.get(t)))))
        .collect();
    let mut work: Vec<&Planned> = Vec::new();
    let mut in_the_way: Vec<(&Planned, bool)> = Vec::new();
    for (p, decision) in decisions {
        match decision {
            Decision::Unchanged(refresh) => {
                report.unchanged += 1;
                let entry = current.get(&key(&p.target)).and_then(|t| manifest.files.get_mut(t));
                if let (Some((size, mtime)), Some(e)) = (refresh, entry) {
                    e.size = size;
                    e.mtime = mtime;
                }
            }
            Decision::Place => work.push(p),
            Decision::BackUp { was_ours } => in_the_way.push((p, was_ours)),
            Decision::KeepChanged => report
                .warnings
                .push(format!("{}: changed outside Vortex RS, left as it is", p.target.display())),
            Decision::Blocked(why) => report.warnings.push(format!("{}: not deployed, {why}", p.target.display())),
        }
    }
    // Back up foreign files (sequential: renames are cheap and rare).
    for (p, was_ours) in in_the_way {
        match back_up(&mut manifest, &mut backups, &p.target, was_ours) {
            Ok(note) => {
                report.warnings.extend(note);
                work.push(p);
            }
            Err(e) => report.warnings.push(format!(
                "{}: not deployed, could not move the existing file aside: {e}",
                p.target.display()
            )),
        }
    }
    // Create missing folders up front, remembering which ones are ours.
    let mut new_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for p in &work {
        let mut cur = p.target.parent();
        while let Some(d) = cur {
            if d == game_dir || d.exists() || !d.starts_with(game_dir) || !new_dirs.insert(d.to_path_buf()) {
                break;
            }
            cur = d.parent();
        }
    }
    let mut ordered_dirs: Vec<PathBuf> = new_dirs.into_iter().collect();
    ordered_dirs.sort_by_key(|d| d.components().count());
    for d in ordered_dirs {
        // Not fatal: files have been moved already, so the manifest must still
        // be written. Linking into a missing folder fails with a warning.
        match fs::create_dir(&d) {
            Ok(()) => {
                manifest.created_dirs.insert(d);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => report.warnings.push(format!("creating {}: {e}", d.display())),
        }
    }

    let results: Vec<Result<(bool, fs::Metadata)>> = work
        .par_iter()
        .map(|p| {
            let copied = link_or_copy(&p.source, &p.target)?;
            Ok((copied, fs::metadata(&p.target)?))
        })
        .collect();
    for (p, r) in work.iter().zip(results) {
        match r {
            Ok((copied, md)) => {
                report.linked += 1;
                if copied {
                    report.copied_instead_of_linked += 1;
                }
                // The same target may be recorded under different letter case.
                if let Some(old) = current.get(&key(&p.target)).filter(|t| **t != p.target) {
                    manifest.files.remove(old);
                }
                manifest.files.insert(
                    p.target.clone(),
                    ManifestFile {
                        mod_id: p.mod_id.clone(),
                        source: p.source.clone(),
                        size: md.len(),
                        mtime: mtime_ns(&md),
                    },
                );
            }
            Err(e) => report.warnings.push(format!("{}: {e:#}", p.target.display())),
        }
    }

    // 5. Clean up folders we created that removals left empty.
    if report.removed > 0 {
        remove_created_empty_dirs(&mut manifest);
    }

    manifest.deployed_at = Some(Utc::now());
    write_json_atomic(manifest_path, &manifest)?;
    Ok(report)
}

/// Hardlink, or copy when linking is impossible (different volume). Returns true if copied.
fn link_or_copy(source: &Path, target: &Path) -> Result<bool> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    // Only ever our own file by now (callers decide, and move foreign files aside).
    if target.symlink_metadata().is_ok() {
        fs::remove_file(target)?;
    }
    match fs::hard_link(source, target) {
        Ok(()) => Ok(false),
        Err(_) => {
            fs::copy(source, target).with_context(|| format!("copying {}", source.display()))?;
            // Windows keeps the modification time on copy; elsewhere set it,
            // so the copy and its staged file can be compared later.
            #[cfg(not(windows))]
            if let Ok(t) = fs::metadata(source).and_then(|m| m.modified()) {
                let _ = fs::File::options().write(true).open(target).and_then(|f| f.set_modified(t));
            }
            Ok(true)
        }
    }
}

/// Files upstream Vortex currently has deployed in `dir`, from its
/// `vortex.deployment*.json` manifests (`files: []` after a purge there).
/// Deploying over them would make the two managers fight over the folder.
pub fn vortex_deployed_files(dir: &Path) -> usize {
    #[derive(Deserialize)]
    struct VortexManifest {
        #[serde(default)]
        files: Vec<serde_json::Value>,
    }
    let Ok(rd) = fs::read_dir(dir) else { return 0 };
    rd.flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.starts_with("vortex.deployment") && n.ends_with(".json")
        })
        .filter_map(|e| read_json::<VortexManifest>(&e.path()).ok().flatten())
        .map(|m| m.files.len())
        .sum()
}

#[derive(Debug, Clone, Default)]
pub struct PurgeReport {
    pub removed: usize,
    /// Files left in place (changed outside Vortex RS, or in use) and backups
    /// that could not be restored.
    pub warnings: Vec<String>,
}

/// Remove everything we deployed that is still ours, and restore backups.
pub fn purge(manifest_path: &Path) -> Result<PurgeReport> {
    let mut report = PurgeReport::default();
    let Some(mut manifest): Option<Manifest> = read_json(manifest_path)? else {
        return Ok(report);
    };
    let mut backups = backup_index(&manifest);
    let removals: Vec<(PathBuf, Removal)> =
        manifest.files.par_iter().map(|(t, f)| (t.clone(), remove_if_ours(t, f))).collect();
    let mut handled: BTreeSet<String> = BTreeSet::new();
    for (target, removal) in removals {
        handled.insert(key(&target));
        match removal {
            Removal::Failed(e) => {
                // Still deployed: kept in the manifest so the next purge retries.
                report.warnings.push(format!("{}: could not remove it: {e}", target.display()));
                continue;
            }
            Removal::Changed => {
                let note = original_note(&manifest, &backups, &target);
                report.warnings.push(format!("{}: changed outside Vortex RS, left in place{note}", target.display()));
                manifest.files.remove(&target);
                continue;
            }
            Removal::Removed => report.removed += 1,
            Removal::Gone => {}
        }
        manifest.files.remove(&target);
        report.warnings.extend(restore_backup(&mut manifest, &mut backups, &target));
    }
    // Backups left from earlier runs (their target was changed then).
    let leftover: Vec<PathBuf> = manifest.backups.keys().filter(|t| !handled.contains(&key(t))).cloned().collect();
    for target in leftover {
        report.warnings.extend(restore_backup(&mut manifest, &mut backups, &target));
    }
    remove_created_empty_dirs(&mut manifest);
    if manifest.files.is_empty() {
        manifest.deployed_at = None;
    }
    write_json_atomic(manifest_path, &manifest)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ModRule;

    fn m(id: &str, secs: i64, rules: Vec<ModRule>) -> ModEntry {
        ModEntry {
            id: id.into(),
            name: id.into(),
            version: None,
            mod_type: String::new(),
            enabled: true,
            installed_at: DateTime::from_timestamp(secs, 0).unwrap(),
            archive_name: None,
            archive_md5: None,
            archive_size: None,
            nexus: None,
            collection: None,
            tag: None,
            author: None,
            category: None,
            installer: String::new(),
            installer_choices: None,
            patches: None,
            file_list_hash: None,
            file_overrides: vec![],
            rules,
            attributes: Default::default(),
        }
    }

    #[test]
    fn detects_files_vortex_deployed() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(vortex_deployed_files(dir.path()), 0);
        fs::write(dir.path().join("vortex.deployment.json"), r#"{"version":1,"files":[{"relPath":"a"},{"relPath":"b"}]}"#).unwrap();
        fs::write(dir.path().join("vortex.deployment.dinput.json"), r#"{"version":1,"files":[{"relPath":"c"}]}"#).unwrap();
        assert_eq!(vortex_deployed_files(dir.path()), 3);
        // After a purge in Vortex the manifest stays, with no files.
        fs::write(dir.path().join("vortex.deployment.json"), r#"{"version":1,"files":[]}"#).unwrap();
        fs::write(dir.path().join("vortex.deployment.dinput.json"), r#"{"version":1,"files":[]}"#).unwrap();
        assert_eq!(vortex_deployed_files(dir.path()), 0);
    }

    #[test]
    fn rules_order_mods() {
        // a installed first, but a must load after b
        let a = m("a", 1, vec![ModRule { kind: RuleKind::After, target: "b".into() }]);
        let b = m("b", 2, vec![]);
        let c = m("c", 3, vec![ModRule { kind: RuleKind::Before, target: "b".into() }]);
        let mut w = vec![];
        let order: Vec<_> = deployment_order(&[&a, &b, &c], &mut w).iter().map(|m| m.id.clone()).collect();
        assert_eq!(order, vec!["c", "b", "a"]);
        assert!(w.is_empty());
    }

    #[test]
    fn deploy_redeploy_purge() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let game_dir = dir.path().join("game");
        fs::create_dir_all(game_dir.join("archive/pc/mod")).unwrap();
        fs::write(game_dir.join("vanilla.ini"), b"original").unwrap();
        for (id, content) in [("m1", "one"), ("m2", "two")] {
            let p = staging.join(id).join("archive/pc/mod");
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("shared.archive"), content).unwrap();
        }
        fs::write(staging.join("m2").join("vanilla.ini"), b"modded").unwrap();
        let mut mods = BTreeMap::new();
        mods.insert("m1".to_string(), m("m1", 1, vec![]));
        mods.insert("m2".to_string(), m("m2", 2, vec![]));
        let game = crate::games::cyberpunk2077::Cyberpunk2077;
        let manifest = dir.path().join("deployment.json");

        let r = deploy(&game, &game_dir, &staging, &mods, &manifest).unwrap();
        assert_eq!(r.conflicts, 1);
        assert_eq!(fs::read_to_string(game_dir.join("archive/pc/mod/shared.archive")).unwrap(), "two");
        assert_eq!(fs::read_to_string(game_dir.join("vanilla.ini")).unwrap(), "modded");
        assert!(game_dir.join("vanilla.ini.vortex_backup").exists());

        // m1 must now win
        mods.get_mut("m1").unwrap().rules.push(ModRule { kind: RuleKind::After, target: "m2".into() });
        let r = deploy(&game, &game_dir, &staging, &mods, &manifest).unwrap();
        assert_eq!(r.linked, 1);
        assert_eq!(fs::read_to_string(game_dir.join("archive/pc/mod/shared.archive")).unwrap(), "one");

        let r = purge(&manifest).unwrap();
        assert_eq!(r.removed, 2);
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert!(!game_dir.join("archive/pc/mod/shared.archive").exists());
        assert_eq!(fs::read_to_string(game_dir.join("vanilla.ini")).unwrap(), "original");
        // the vanilla archive/pc/mod folder existed before and must survive
        assert!(game_dir.join("archive/pc/mod").is_dir());
    }

    struct Setup {
        _dir: tempfile::TempDir,
        staging: PathBuf,
        game_dir: PathBuf,
        manifest: PathBuf,
        mods: BTreeMap<String, ModEntry>,
    }

    /// Mods `(id, relative file, content)`, all enabled.
    fn setup(files: &[(&str, &str, &str)]) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let game_dir = dir.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();
        let mut mods = BTreeMap::new();
        for (i, (id, rel, content)) in files.iter().enumerate() {
            let p = staging.join(id).join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, content).unwrap();
            mods.entry(id.to_string()).or_insert_with(|| m(id, i as i64, vec![]));
        }
        let manifest = dir.path().join("deployment.json");
        Setup { _dir: dir, staging, game_dir, manifest, mods }
    }

    impl Setup {
        fn deploy(&self) -> DeployReport {
            let game = crate::games::cyberpunk2077::Cyberpunk2077;
            deploy(&game, &self.game_dir, &self.staging, &self.mods, &self.manifest).unwrap()
        }
        fn read(&self, rel: &str) -> Option<String> {
            fs::read_to_string(self.game_dir.join(rel)).ok()
        }
        fn enable(&mut self, id: &str, on: bool) {
            self.mods.get_mut(id).unwrap().enabled = on;
        }
    }

    /// Replace a file with a new one, the way games and editors save
    /// (a different file, not an edit of the hard link).
    fn replace(path: &Path, content: &str) {
        fs::remove_file(path).unwrap();
        fs::write(path, content).unwrap();
    }

    fn set_mtime(path: &Path, secs: u64) {
        let t = UNIX_EPOCH + std::time::Duration::from_secs(secs);
        fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn changed_files_are_never_deleted() {
        let mut s = setup(&[("m1", "cfg/user.ini", "from m1"), ("m2", "cfg/user.ini", "from m2")]);
        fs::create_dir_all(s.game_dir.join("cfg")).unwrap();
        fs::write(s.game_dir.join("cfg/user.ini"), "original").unwrap();
        s.enable("m2", false);
        s.deploy();
        assert_eq!(s.read("cfg/user.ini").unwrap(), "from m1");
        assert_eq!(s.read("cfg/user.ini.vortex_backup").unwrap(), "original");

        // The game saves its own version over the deployed file.
        replace(&s.game_dir.join("cfg/user.ini"), "edited in game");

        // Disabling the mod leaves the changed file and says so.
        s.enable("m1", false);
        let r = s.deploy();
        assert_eq!(r.removed, 0);
        assert!(r.warnings.iter().any(|w| w.contains("changed outside Vortex RS")), "{:?}", r.warnings);
        assert_eq!(s.read("cfg/user.ini").unwrap(), "edited in game");
        assert_eq!(s.read("cfg/user.ini.vortex_backup").unwrap(), "original");

        // Another mod needs the place: the changed file is moved aside, never
        // deleted, and the game's original stays the tracked backup.
        s.enable("m2", true);
        let r = s.deploy();
        assert_eq!(s.read("cfg/user.ini").unwrap(), "from m2");
        assert_eq!(s.read("cfg/user.ini.vortex_backup.1").unwrap(), "edited in game");
        assert!(r.warnings.iter().any(|w| w.contains("user.ini.vortex_backup.1")), "{:?}", r.warnings);

        let p = purge(&s.manifest).unwrap();
        assert_eq!(p.removed, 1);
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        assert_eq!(s.read("cfg/user.ini").unwrap(), "original");
        assert!(s.read("cfg/user.ini.vortex_backup").is_none());
        assert_eq!(s.read("cfg/user.ini.vortex_backup.1").unwrap(), "edited in game");
    }

    #[test]
    fn a_same_size_replacement_is_not_ours() {
        let mut s = setup(&[("m1", "data.txt", "aaaa")]);
        set_mtime(&s.staging.join("m1/data.txt"), 1_600_000_000);
        s.deploy();
        replace(&s.game_dir.join("data.txt"), "bbbb");

        // Size alone said "ours" and deleted it; now it stays.
        s.enable("m1", false);
        let r = s.deploy();
        assert_eq!(r.removed, 0);
        assert_eq!(s.read("data.txt").unwrap(), "bbbb");
        assert_eq!(purge(&s.manifest).unwrap().removed, 0);
        assert_eq!(s.read("data.txt").unwrap(), "bbbb");
    }

    #[test]
    fn a_changed_file_of_an_enabled_mod_is_left_alone() {
        let s = setup(&[("m1", "data.txt", "mod")]);
        s.deploy();
        replace(&s.game_dir.join("data.txt"), "the user's");
        let r = s.deploy();
        assert_eq!(r.linked, 0);
        assert!(r.warnings.iter().any(|w| w.contains("left as it is")), "{:?}", r.warnings);
        assert_eq!(s.read("data.txt").unwrap(), "the user's");
    }

    #[test]
    fn an_in_place_edit_of_a_link_is_still_ours() {
        let mut s = setup(&[("m1", "data.txt", "mod")]);
        s.deploy();
        // Writing through the hard link edits the staged file too.
        fs::write(s.game_dir.join("data.txt"), "edited through the link").unwrap();
        let r = s.deploy();
        assert_eq!((r.unchanged, r.linked), (1, 0));
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        s.enable("m1", false);
        assert_eq!(s.deploy().removed, 1);
        assert!(s.read("data.txt").is_none());
        assert_eq!(fs::read_to_string(s.staging.join("m1/data.txt")).unwrap(), "edited through the link");
    }

    #[test]
    fn a_reinstalled_mod_is_redeployed() {
        let s = setup(&[("m1", "data.txt", "version 1")]);
        s.deploy();
        let staged = s.staging.join("m1/data.txt");
        replace(&staged, "version 2");
        set_mtime(&staged, 1_700_000_000);
        let r = s.deploy();
        assert_eq!(r.linked, 1);
        assert_eq!(s.read("data.txt").unwrap(), "version 2");
    }

    #[test]
    fn manifests_without_times_still_work() {
        let mut s = setup(&[("m1", "data.txt", "mod"), ("m2", "other.txt", "other")]);
        s.deploy();
        let mut manifest: Manifest = read_json(&s.manifest).unwrap().unwrap();
        for f in manifest.files.values_mut() {
            f.mtime = None;
        }
        write_json_atomic(&s.manifest, &manifest).unwrap();
        // m2's file was replaced while the manifest had no times.
        replace(&s.game_dir.join("other.txt"), "users");

        let r = s.deploy();
        assert_eq!(r.unchanged, 1);
        let manifest: Manifest = read_json(&s.manifest).unwrap().unwrap();
        assert!(manifest.files.values().filter(|f| f.mod_id == "m1").all(|f| f.mtime.is_some()));

        s.enable("m1", false);
        s.enable("m2", false);
        let r = s.deploy();
        assert_eq!(r.removed, 1);
        assert!(s.read("data.txt").is_none());
        assert_eq!(s.read("other.txt").unwrap(), "users");
    }

    #[test]
    fn a_stray_backup_file_is_not_taken_for_ours() {
        // A `.vortex_backup` the manifest doesn't know (left by Vortex, or a crash).
        let s = setup(&[("m1", "data.txt", "mod")]);
        fs::write(s.game_dir.join("data.txt"), "original").unwrap();
        fs::write(s.game_dir.join("data.txt.vortex_backup"), "stray").unwrap();
        s.deploy();
        assert_eq!(s.read("data.txt").unwrap(), "mod");
        assert_eq!(s.read("data.txt.vortex_backup").unwrap(), "stray");
        assert_eq!(s.read("data.txt.vortex_backup.1").unwrap(), "original");
        purge(&s.manifest).unwrap();
        assert_eq!(s.read("data.txt").unwrap(), "original");
        assert_eq!(s.read("data.txt.vortex_backup").unwrap(), "stray");
    }

    #[test]
    fn file_overrides_cannot_leave_the_game_folder() {
        let mut s = setup(&[("m1", "data.txt", "mod")]);
        s.mods.get_mut("m1").unwrap().file_overrides = vec!["../../outside.txt".into(), "C:\\evil.txt".into()];
        let r = s.deploy();
        assert_eq!(r.warnings.iter().filter(|w| w.contains("points outside the mod")).count(), 2);
        assert!(!s.game_dir.parent().unwrap().join("outside.txt").exists());
        assert_eq!(s.read("data.txt").unwrap(), "mod");
    }
}
