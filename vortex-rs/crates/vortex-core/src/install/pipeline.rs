//! Extract → pick installer → apply instructions → staging folder.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value};

use super::replicate::{self, FileListItem};
use super::{FallbackInstaller, FomodChoices, InstallContext, Installer, Instruction};
use crate::games::{self, GameSupport};

pub struct InstallRequest<'a> {
    pub archive: &'a Path,
    pub game: &'a dyn GameSupport,
    pub game_dir: &'a Path,
    /// `<data>/<game>/mods`; the mod ends up in `<staging_root>/<folder>`.
    pub staging_root: &'a Path,
    pub folder: &'a str,
    pub mod_name: &'a str,
    pub choices: Option<&'a FomodChoices>,
    pub file_list: Option<&'a [FileListItem]>,
    pub unattended: bool,
}

#[derive(Debug, Clone, Default)]
pub struct InstallOutcome {
    pub folder: String,
    pub mod_type: String,
    pub installer: String,
    pub attributes: Map<String, Value>,
    pub warnings: Vec<String>,
    pub file_count: usize,
}

/// All installers for a game, sorted by priority (lowest first).
pub fn installers_for(game: &dyn GameSupport) -> Vec<Arc<dyn Installer>> {
    let mut all: Vec<Arc<dyn Installer>> = vec![super::fomod::FomodInstaller::new(), Arc::new(FallbackInstaller)];
    all.extend(game.installers());
    all.sort_by_key(|i| i.priority());
    all
}

/// List an extracted folder as installer input: relative `/` paths, dirs end in `/`.
pub fn list_files(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for entry in walkdir::WalkDir::new(root).min_depth(1).into_iter().filter_map(|e| e.ok()) {
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let mut s = rel.to_string_lossy().replace('\\', "/");
        if entry.file_type().is_dir() {
            s.push('/');
        }
        out.push(s);
    }
    out.sort();
    out
}

pub fn install(req: &InstallRequest) -> Result<InstallOutcome> {
    fs::create_dir_all(req.staging_root)?;
    let extract_dir = req.staging_root.join(format!("{}.extract", req.folder));
    let building = req.staging_root.join(format!("{}.installing", req.folder));
    let _ = fs::remove_dir_all(&extract_dir);
    let _ = fs::remove_dir_all(&building);

    let result = (|| {
        if req.archive.is_dir() {
            // Already-unpacked content (collection "bundled" folders): link it in.
            link_tree(req.archive, &extract_dir)?;
        } else {
            crate::archive::extract(req.archive, &extract_dir)?;
            unwrap_nested_archive(&extract_dir)?;
        }
        let files = list_files(&extract_dir);
        if files.iter().all(|f| f.ends_with('/')) {
            bail!("the archive is empty");
        }

        let archive_name = req.archive.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let ctx = InstallContext {
            game_id: req.game.id(),
            game_dir: req.game_dir,
            extracted: &extract_dir,
            archive_name: &archive_name,
            mod_name: req.mod_name,
            choices: req.choices,
            unattended: req.unattended,
        };

        let (installer_id, instructions) = match req.file_list.filter(|l| !l.is_empty()) {
            Some(list) => ("replicate".to_string(), replicate::instructions(&extract_dir, &files, list)?),
            None => {
                let mut chosen = None;
                for installer in installers_for(req.game) {
                    let supported = installer
                        .test(&files, &ctx)
                        .with_context(|| format!("installer {} test", installer.id()))?;
                    if supported.supported {
                        chosen = Some(installer);
                        break;
                    }
                }
                let installer = chosen.ok_or_else(|| anyhow!("no installer supports this archive"))?;
                let instr = installer
                    .install(&files, &ctx)
                    .with_context(|| format!("installer {}", installer.id()))?;
                (installer.id().to_string(), instr)
            }
        };

        let mut outcome = apply(&extract_dir, &building, &instructions)?;
        outcome.installer = installer_id;
        outcome.mod_type = games::detect_mod_type(req.game, &instructions);
        Ok(outcome)
    })();

    // Extraction leftovers are removed whether or not the install worked.
    let _ = fs::remove_dir_all(&extract_dir);
    let mut outcome = match result {
        Ok(o) => o,
        Err(e) => {
            let _ = fs::remove_dir_all(&building);
            return Err(e);
        }
    };

    let final_dir = req.staging_root.join(req.folder);
    if final_dir.exists() {
        fs::remove_dir_all(&final_dir).with_context(|| format!("removing old {}", final_dir.display()))?;
    }
    fs::create_dir_all(&building)?;
    fs::rename(&building, &final_dir).with_context(|| format!("finalizing {}", final_dir.display()))?;
    outcome.folder = req.folder.to_string();
    Ok(outcome)
}

/// Mirror `src` into `dst` with hardlinks (copies when linking fails).
fn link_tree(src: &Path, dst: &Path) -> Result<()> {
    for entry in walkdir::WalkDir::new(src).min_depth(1).into_iter().filter_map(|e| e.ok()) {
        let rel = entry.path().strip_prefix(src)?;
        let target = dst.join(rel);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(p) = target.parent() {
                fs::create_dir_all(p)?;
            }
            if fs::hard_link(entry.path(), &target).is_err() {
                fs::copy(entry.path(), &target)?;
            }
        }
    }
    Ok(())
}

/// If an archive contains nothing but one inner archive, extract that instead
/// (upstream "nested archive" handling).
fn unwrap_nested_archive(dir: &Path) -> Result<()> {
    let entries: Vec<_> = fs::read_dir(dir)?.filter_map(|e| e.ok()).collect();
    if entries.len() != 1 {
        return Ok(());
    }
    let only = entries[0].path();
    if !only.is_file() || !crate::archive::is_archive_name(&only.to_string_lossy()) {
        return Ok(());
    }
    let inner = dir.with_extension("inner");
    let _ = fs::remove_dir_all(&inner);
    crate::archive::extract(&only, &inner)?;
    fs::remove_file(&only)?;
    for e in fs::read_dir(&inner)?.filter_map(|e| e.ok()) {
        fs::rename(e.path(), dir.join(e.file_name()))?;
    }
    let _ = fs::remove_dir_all(&inner);
    Ok(())
}

fn to_native(rel: &str) -> PathBuf {
    rel.split('/').filter(|p| !p.is_empty()).collect()
}

/// Apply instructions: move/copy files from the extraction folder into `dest`.
pub fn apply(extract_dir: &Path, dest: &Path, instructions: &[Instruction]) -> Result<InstallOutcome> {
    fs::create_dir_all(dest)?;
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for i in instructions {
        if let Instruction::Copy { source, .. } = i {
            *uses.entry(source.as_str()).or_default() += 1;
        }
    }
    let mut outcome = InstallOutcome::default();
    for i in instructions {
        match i {
            Instruction::Copy { source, destination } => {
                let src = extract_dir.join(to_native(source));
                let dst = dest.join(to_native(destination));
                if src.is_dir() {
                    fs::create_dir_all(&dst)?;
                    continue;
                }
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                let remaining = uses.get_mut(source.as_str()).expect("counted");
                *remaining -= 1;
                // Last use of a source can be moved (same volume: instant).
                let moved = *remaining == 0 && fs::rename(&src, &dst).is_ok();
                if !moved {
                    fs::copy(&src, &dst).with_context(|| format!("copying {source} -> {destination}"))?;
                }
                outcome.file_count += 1;
            }
            Instruction::MkDir { destination } => {
                fs::create_dir_all(dest.join(to_native(destination)))?;
            }
            Instruction::GenerateFile { destination, data } => {
                let dst = dest.join(to_native(destination));
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&dst, data)?;
                outcome.file_count += 1;
            }
            Instruction::SetModType(t) => outcome.mod_type = t.clone(),
            Instruction::Attribute { key, value } => {
                outcome.attributes.insert(key.clone(), value.clone());
            }
            Instruction::Error { message, fatal } => {
                if *fatal {
                    bail!("{message}");
                }
                outcome.warnings.push(message.clone());
            }
        }
    }
    Ok(outcome)
}
