//! Extract → pick installer → apply instructions → staging folder.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value};

use super::replicate::{self, FileListItem};
use super::{FallbackInstaller, FomodChoices, FomodPrompt, InstallContext, Installer, Instruction};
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
    /// The FOMOD installer dialog, for installs a user can answer.
    pub prompt: Option<&'a dyn FomodPrompt>,
    /// The mod's id on Nexus Mods, when known (upstream `modReference.repo.modId`:
    /// the C# script allow list goes by it).
    pub nexus_mod_id: Option<u64>,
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
    let mut all: Vec<Arc<dyn Installer>> = vec![
        super::fomod::FomodInstaller::new(),
        Arc::new(super::csharp::CSharpScriptInstaller),
        Arc::new(FallbackInstaller),
    ];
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

/// The archive could not be unpacked (upstream `ArchiveBrokenError`).
#[derive(Debug, thiserror::Error)]
#[error("the archive is damaged")]
pub struct ArchiveBroken;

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
            crate::archive::extract(req.archive, &extract_dir).context(ArchiveBroken)?;
            unwrap_nested_archive(&extract_dir)?;
        }
        let files = list_files(&extract_dir);
        if files.iter().all(|f| f.ends_with('/')) {
            bail!("the archive is empty");
        }

        let archive_name = req.archive.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        // Upstream names the mod in its warning by the archive, without extension.
        let shown_name = match req.archive.is_dir() {
            true => archive_name.clone(),
            false => req.archive.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        };
        super::csharp::confirm(&files, req.game.id(), req.nexus_mod_id, &shown_name, req.prompt)?;
        let ctx = InstallContext {
            game_id: req.game.id(),
            game_dir: req.game_dir,
            extracted: &extract_dir,
            archive_name: &archive_name,
            mod_name: req.mod_name,
            choices: req.choices,
            unattended: req.unattended,
            prompt: req.prompt,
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
        if let Some(prompt) = req.prompt {
            confirm_mod_type(req.game, &instructions, prompt, req.mod_name)?;
        }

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

/// Upstream's `determineModType` runs the game's mod type tests on the
/// instructions, and the "Engine Injector" test (`modtype-dinput`) asks
/// before a mod puts `dinput8.dll` next to the game: "Confirm mod
/// installation". Cancel stops the install. (Upstream means to: since its
/// tests became `async`, `determineModType` swallows the rejection and
/// installs the mod with the default type.)
fn confirm_mod_type(
    game: &dyn GameSupport,
    instructions: &[Instruction],
    prompt: &dyn FomodPrompt,
    mod_name: &str,
) -> Result<()> {
    // A failing install is not asked about. Upstream runs the tests even
    // when the installer sets a type (which wins afterwards).
    if instructions.iter().any(|i| matches!(i, Instruction::Error { fatal: true, .. })) {
        return Ok(());
    }
    let mut types = game.mod_types();
    types.sort_by_key(|t| t.priority);
    let tested = types.into_iter().find(|t| t.test.is_some_and(|test| test(instructions)));
    if tested.is_some_and(|t| t.id == games::gamebryo::ENGINE_INJECTOR) {
        games::gamebryo::confirm_dll_mod(prompt, mod_name)?;
    }
    Ok(())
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

/// Installer paths come from archives and collections, so a malicious one
/// could aim them anywhere: every source must stay in the extraction folder
/// and every destination in the mod folder, or the install stops.
fn source_path(extract_dir: &Path, rel: &str) -> Result<PathBuf> {
    crate::fsops::confined_rel(rel)
        .map(|r| extract_dir.join(r))
        .ok_or_else(|| anyhow!("the installer refers to \"{rel}\", which is outside the archive; install stopped"))
}

fn dest_path(dest: &Path, rel: &str) -> Result<PathBuf> {
    crate::fsops::confined_rel(rel)
        .map(|r| dest.join(r))
        .ok_or_else(|| anyhow!("the installer tried to write \"{rel}\", which is outside the mod folder; install stopped"))
}

/// Apply instructions: move/copy files from the extraction folder into `dest`.
pub fn apply(extract_dir: &Path, dest: &Path, instructions: &[Instruction]) -> Result<InstallOutcome> {
    fs::create_dir_all(dest)?;
    // Check every path before touching anything.
    for i in instructions {
        match i {
            Instruction::Copy { source, destination } => {
                source_path(extract_dir, source)?;
                dest_path(dest, destination)?;
            }
            Instruction::MkDir { destination } | Instruction::GenerateFile { destination, .. } => {
                dest_path(dest, destination)?;
            }
            _ => {}
        }
    }
    let mut uses: HashMap<&str, usize> = HashMap::new();
    for i in instructions {
        if let Instruction::Copy { source, .. } = i {
            *uses.entry(source.as_str()).or_default() += 1;
        }
    }
    let mut outcome = InstallOutcome::default();
    let mut ini_edits = Vec::new();
    for i in instructions {
        match i {
            Instruction::Copy { source, destination } => {
                let src = source_path(extract_dir, source)?;
                let dst = dest_path(dest, destination)?;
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
                fs::create_dir_all(dest_path(dest, destination)?)?;
            }
            Instruction::GenerateFile { destination, data } => {
                let dst = dest_path(dest, destination)?;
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
            Instruction::IniEdit { destination, section, key, value } => ini_edits.push(crate::ini_tweaks::IniEdit {
                destination: destination.clone(),
                section: section.clone(),
                key: key.clone(),
                value: value.clone(),
            }),
        }
    }
    // Upstream `processIniEdits`: the edits become tweaks of the mod, on.
    for tweak in crate::ini_tweaks::write_installer_tweaks(dest, &ini_edits)? {
        crate::ini_tweaks::set_enabled(&mut outcome.attributes, &tweak, true);
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(source: &str, destination: &str) -> Instruction {
        Instruction::Copy { source: source.into(), destination: destination.into() }
    }

    #[test]
    fn apply_keeps_everything_inside() {
        let tmp = tempfile::tempdir().unwrap();
        let extract = tmp.path().join("work/mod.extract");
        let dest = tmp.path().join("work/mod.installing");
        fs::create_dir_all(extract.join("data")).unwrap();
        fs::write(extract.join("data/a.txt"), "a").unwrap();
        let outside = tmp.path().join("precious.txt");
        fs::write(&outside, "precious").unwrap();

        let bad: Vec<Vec<Instruction>> = vec![
            vec![copy("data/a.txt", "../../escaped.txt")],
            vec![copy("data/a.txt", "data\\..\\..\\..\\escaped.txt")],
            vec![copy("data/a.txt", "C:\\escaped.txt")],
            // A source outside the archive: would be moved out of its place.
            vec![copy("../../precious.txt", "stolen.txt")],
            vec![Instruction::GenerateFile { destination: "../escaped.txt".into(), data: b"x".to_vec() }],
            vec![Instruction::MkDir { destination: "../escaped".into() }],
            // A good instruction before a bad one must not run either.
            vec![copy("data/a.txt", "ok.txt"), copy("data/a.txt", "../escaped.txt")],
        ];
        for instructions in bad {
            let err = apply(&extract, &dest, &instructions).unwrap_err().to_string();
            assert!(err.contains("outside"), "{err}");
        }
        assert_eq!(fs::read_to_string(&outside).unwrap(), "precious");
        assert!(!tmp.path().join("escaped.txt").exists() && !tmp.path().join("work/escaped.txt").exists());
        assert!(!tmp.path().join("escaped").exists() && !tmp.path().join("work/escaped").exists());
        assert!(!dest.join("ok.txt").exists());
        assert!(extract.join("data/a.txt").exists());

        // Ordinary paths, including `.`, `\` and an inner `..`, still work.
        let good = [copy("./data/a.txt", "x/../archive\\pc/a.txt")];
        let out = apply(&extract, &dest, &good).unwrap();
        assert_eq!(out.file_count, 1);
        assert_eq!(fs::read_to_string(dest.join("archive/pc/a.txt")).unwrap(), "a");
    }

    /// Clicks one button on every question and remembers the titles.
    struct Click(&'static str, std::sync::Mutex<Vec<String>>);

    impl FomodPrompt for Click {
        fn ask(&self, _: &str, _: super::super::fomod::FomodDialog) -> Option<super::super::FomodChoices> {
            None
        }
        fn question(&self, _: &str, question: super::super::Question) -> Option<usize> {
            self.1.lock().unwrap().push(question.title.clone());
            question.buttons.iter().position(|b| b == self.0)
        }
    }

    /// Install a folder holding `files` for `game_id`, answering with `prompt`.
    fn install_files(game_id: &str, files: &[&str], prompt: Option<&dyn FomodPrompt>) -> Result<InstallOutcome> {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("My Mod-123-1-0");
        for f in files {
            let p = src.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, f).unwrap();
        }
        let game = crate::games::by_id(game_id).unwrap();
        let game_dir = tmp.path().join("game");
        fs::create_dir_all(&game_dir).unwrap();
        let req = InstallRequest {
            archive: &src,
            game: game.as_ref(),
            game_dir: &game_dir,
            staging_root: &tmp.path().join("staging"),
            folder: "m",
            mod_name: "My Mod",
            choices: None,
            file_list: None,
            unattended: false,
            prompt,
            nexus_mod_id: None,
        };
        install(&req)
    }

    #[test]
    fn dll_mods_ask_first() {
        let files = ["dinput8.dll", "Data/a.esp"];
        let cancel = Click("Cancel", Default::default());
        let err = install_files("skyrimse", &files, Some(&cancel)).unwrap_err();
        assert!(super::super::Cancelled::caused(&err), "{err:#}");
        assert_eq!(*cancel.1.lock().unwrap(), ["Confirm mod installation"]);

        let ok = Click("Continue", Default::default());
        assert_eq!(install_files("skyrimse", &files, Some(&ok)).unwrap().mod_type, "dinput");
        assert_eq!(install_files("skyrimse", &files, None).unwrap().mod_type, "dinput");
        // Ordinary mods ask nothing.
        install_files("skyrimse", &["a.esp"], Some(&ok)).unwrap();
        assert_eq!(ok.1.lock().unwrap().len(), 1);
    }

    #[test]
    fn csharp_scripts_ask_first() {
        let files = ["fomod/script.cs", "a.esp"];
        let cancel = Click(super::super::csharp::CANCEL, Default::default());
        let err = install_files("skyrimse", &files, Some(&cancel)).unwrap_err();
        assert!(super::super::Cancelled::caused(&err), "{err:#}");
        assert_eq!(*cancel.1.lock().unwrap(), ["Unsafe Mod Detected"]);

        // Other games install it like any archive.
        let anyway = Click(super::super::csharp::INSTALL_ANYWAY, Default::default());
        let out = install_files("skyrimse", &files, Some(&anyway)).unwrap();
        assert_eq!(out.installer, "gamebryo-basic");
        // New Vegas would run the script, which Vortex RS can't.
        let err = install_files("falloutnv", &files, Some(&anyway)).unwrap_err();
        assert!(format!("{err:#}").contains("C# script"), "{err:#}");
    }
}
