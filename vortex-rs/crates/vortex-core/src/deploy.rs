//! Deployment (port of `mod_management` deployment + the hardlink activator).
//!
//! Enabled mods are ordered by their before/after rules, every staged file is
//! mapped to a target path (later mods win conflicts, file overrides win
//! outright), and the result is diffed against the previous manifest so a
//! redeploy only touches what changed. Links are created in parallel.
//!
//! Files that already exist in the game folder and are not ours are renamed to
//! `<name>.vortex_backup` and restored on purge, like upstream.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::fsops::{read_json, write_json_atomic};
use crate::games::{self, GameSupport};
use crate::state::{ModEntry, RuleKind};

pub const BACKUP_SUFFIX: &str = ".vortex_backup";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestFile {
    pub mod_id: String,
    pub source: PathBuf,
    pub size: u64,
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
    size: u64,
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
                    Some(Planned {
                        target: target_root.join(&rel),
                        source: e.path().to_path_buf(),
                        mod_id: m.id.clone(),
                        size: e.metadata().map(|md| md.len()).unwrap_or(0),
                    })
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
            let target = target_root.join(rel.replace('\\', "/"));
            let rel_path = target.strip_prefix(&target_root).unwrap_or(&target).to_path_buf();
            let source = staging_root.join(&m.id).join(&rel_path);
            if let Ok(md) = fs::metadata(&source) {
                plan.insert(
                    key(&target),
                    Planned { target, source, mod_id: m.id.clone(), size: md.len() },
                );
            }
        }
    }

    // 2. Diff against the previous deployment.
    let mut manifest: Manifest = read_json(manifest_path)?.unwrap_or_default();
    manifest.game_dir = game_dir.to_path_buf();
    let old: HashMap<String, (PathBuf, ManifestFile)> =
        manifest.files.iter().map(|(t, f)| (key(t), (t.clone(), f.clone()))).collect();

    let to_remove: Vec<(PathBuf, ManifestFile)> = old
        .iter()
        .filter(|(k, (_, f))| plan.get(*k).is_none_or(|p| p.source != f.source))
        .map(|(_, v)| v.clone())
        .collect();

    // 3. Remove stale files (only if they still look like ours).
    let removed: Vec<PathBuf> = to_remove
        .par_iter()
        .filter_map(|(target, f)| {
            let still_ours = fs::metadata(target).map(|m| m.len() == f.size).unwrap_or(false);
            if still_ours && fs::remove_file(target).is_ok() {
                Some(target.clone())
            } else {
                None
            }
        })
        .collect();
    for (target, _) in &to_remove {
        manifest.files.remove(target);
        if let Some(backup) = manifest.backups.remove(target) {
            if !target.exists() {
                let _ = fs::rename(&backup, target);
            }
        }
    }
    report.removed = removed.len();

    // 4. Link new / changed / missing files.
    let mut work: Vec<&Planned> = Vec::new();
    for (k, p) in &plan {
        match old.get(k) {
            Some((t, f)) if f.source == p.source && t.exists() => report.unchanged += 1,
            _ => work.push(p),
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
    let mut ordered_dirs: Vec<&PathBuf> = new_dirs.iter().collect();
    ordered_dirs.sort_by_key(|d| d.components().count());
    for d in ordered_dirs {
        fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
    }
    manifest.created_dirs.extend(new_dirs);

    // Back up foreign files first (sequential: renames are cheap and rare).
    for p in &work {
        let ours = manifest.files.contains_key(&p.target);
        if !ours && p.target.is_file() {
            let backup = PathBuf::from(format!("{}{BACKUP_SUFFIX}", p.target.display()));
            if !backup.exists() {
                fs::rename(&p.target, &backup)
                    .with_context(|| format!("backing up {}", p.target.display()))?;
            } else {
                fs::remove_file(&p.target)?;
            }
            manifest.backups.insert(p.target.clone(), backup);
        }
    }
    let results: Vec<(usize, Result<bool>)> = work
        .par_iter()
        .enumerate()
        .map(|(i, p)| (i, link_or_copy(&p.source, &p.target)))
        .collect();
    for (i, r) in results {
        let p = work[i];
        match r {
            Ok(copied) => {
                report.linked += 1;
                if copied {
                    report.copied_instead_of_linked += 1;
                }
                manifest.files.insert(
                    p.target.clone(),
                    ManifestFile { mod_id: p.mod_id.clone(), source: p.source.clone(), size: p.size },
                );
            }
            Err(e) => report.warnings.push(format!("{}: {e:#}", p.target.display())),
        }
    }

    // 5. Clean up folders we created that removals left empty.
    if !removed.is_empty() {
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
    if target.symlink_metadata().is_ok() {
        fs::remove_file(target)?;
    }
    match fs::hard_link(source, target) {
        Ok(()) => Ok(false),
        Err(_) => {
            fs::copy(source, target).with_context(|| format!("copying {}", source.display()))?;
            Ok(true)
        }
    }
}

/// Remove everything we deployed and restore backups. Returns files removed.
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

pub fn purge(manifest_path: &Path) -> Result<usize> {
    let Some(mut manifest): Option<Manifest> = read_json(manifest_path)? else {
        return Ok(0);
    };
    let removed: Vec<PathBuf> = manifest
        .files
        .par_iter()
        .filter_map(|(target, f)| {
            let ours = fs::metadata(target).map(|m| m.len() == f.size).unwrap_or(false);
            (ours && fs::remove_file(target).is_ok()).then(|| target.clone())
        })
        .collect();
    for (target, backup) in std::mem::take(&mut manifest.backups) {
        if !target.exists() {
            let _ = fs::rename(&backup, &target);
        }
    }
    remove_created_empty_dirs(&mut manifest);
    manifest.files.clear();
    manifest.deployed_at = None;
    write_json_atomic(manifest_path, &manifest)?;
    Ok(removed.len())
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

        let n = purge(&manifest).unwrap();
        assert_eq!(n, 2);
        assert!(!game_dir.join("archive/pc/mod/shared.archive").exists());
        assert_eq!(fs::read_to_string(game_dir.join("vanilla.ini")).unwrap(), "original");
        // the vanilla archive/pc/mod folder existed before and must survive
        assert!(game_dir.join("archive/pc/mod").is_dir());
    }
}
