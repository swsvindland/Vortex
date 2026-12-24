//! Extract → pick installer → apply instructions → staging folder.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Map, Value};

use super::replicate::{self, FileListItem};
use super::{
    Cancelled, FallbackInstaller, FomodChoices, FomodPrompt, InstallContext, Installer, Instruction, Question, QuestionKind,
};
use crate::fsops::{DiskFull, discard_tree, remove_tree};
use crate::games::{self, GameSupport};
use crate::spelling::Spelling;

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
        super::nested_fomod::NestedFomodInstaller::new(),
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

/// The user chose "Delete" in the "Archive damaged" dialog (upstream
/// `queryContinue`): the install stops as [`Cancelled`] and the caller
/// deletes the download. A context type, found by `downcast_ref`.
#[derive(Debug, thiserror::Error)]
#[error("the damaged archive is to be deleted")]
pub struct DeleteArchive;

/// File types 7-Zip can open that aren't mods (upstream `FILETYPES_AVOID`).
const FILETYPES_AVOID: &[&str] = &["dll"];

#[cfg(test)]
pub(crate) const TEST_DISK_FULL: &str = ".test-disk-full";

impl InstallRequest<'_> {
    fn check_stopped(&self) -> Result<()> {
        if self.prompt.is_some_and(|p| p.stopped()) {
            bail!(Cancelled);
        }
        Ok(())
    }
}

/// What an installer made of an archive.
struct Installed {
    installer: String,
    instructions: Vec<Instruction>,
}

pub fn install(req: &InstallRequest) -> Result<InstallOutcome> {
    fs::create_dir_all(req.staging_root)?;
    let extract_dir = req.staging_root.join(format!("{}.extract", req.folder));
    let building = req.staging_root.join(format!("{}.installing", req.folder));
    // What an install that was cut off left must not mix in.
    for dir in [&extract_dir, &building] {
        remove_tree(dir).with_context(|| format!("removing old {}", dir.display()))?;
    }

    let result = (|| {
        let Installed { installer, mut instructions } =
            run_installer(req, req.archive, &extract_dir, req.file_list, true)?;
        req.check_stopped()?;
        // Upstream `install`: the override file is read, never installed.
        let overrides = super::overrides::take(&extract_dir, &mut instructions);
        if let Some(prompt) = req.prompt {
            confirm_mod_type(req.game, &instructions, prompt, req.mod_name)?;
        }
        // Upstream `determineModType` runs on the installer's instructions.
        let detected = games::detect_mod_type(req.game, &instructions);
        // Collection installs ignore the overrides (upstream: while `installing_dependencies`).
        if !req.unattended {
            instructions = super::overrides::merge(instructions, overrides, req.game);
        }

        let mut outcome = apply(&extract_dir, &building, &instructions, crate::runtime::ignores_case(req.game_dir))?;
        let nested_type = process_submodules(req, &extract_dir, &building, &instructions, &mut outcome)?;
        outcome.installer = installer;
        if let Some(port) = req.game.port(req.game_dir) {
            match port.fit(&list_files(&building)) {
                games::ModFit::Full => {}
                games::ModFit::Partly(what) => {
                    outcome.attributes.insert(super::PARTLY_USABLE.into(), what.into());
                }
                games::ModFit::Unusable(why) => return Err(super::NotForThisGame(why).into()),
            }
        }
        // The mod type is set in upstream's order: the detected one, a
        // nested archive's, then the outer installer's.
        outcome.mod_type = instructions
            .iter()
            .find_map(|i| match i {
                Instruction::SetModType(t) => Some(t.clone()),
                _ => None,
            })
            .or(nested_type)
            .unwrap_or(detected);
        req.check_stopped()?;
        Ok(outcome)
    })();

    // Extraction leftovers are removed whether or not the install worked.
    discard_tree(&extract_dir);
    let mut outcome = match result {
        Ok(o) => o,
        Err(e) => {
            discard_tree(&building);
            return Err(e);
        }
    };

    let final_dir = req.staging_root.join(req.folder);
    remove_tree(&final_dir).with_context(|| format!("removing old {}", final_dir.display()))?;
    fs::create_dir_all(&building)?;
    fs::rename(&building, &final_dir).with_context(|| format!("finalizing {}", final_dir.display()))?;
    outcome.folder = req.folder.to_string();
    Ok(outcome)
}

/// Upstream `installInner`: extract `archive` into `extract_dir`, check for
/// C# scripts and run the installer that fits (or replicate a collection's
/// file list). `top_level` is the archive the user installs, not one
/// nested in it.
fn run_installer(
    req: &InstallRequest,
    archive: &Path,
    extract_dir: &Path,
    file_list: Option<&[FileListItem]>,
    top_level: bool,
) -> Result<Installed> {
    // Tests fill the disk with a file of this name in the staging folder.
    #[cfg(test)]
    if req.staging_root.join(TEST_DISK_FULL).exists() {
        return Err(anyhow::Error::from(std::io::Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 })));
    }
    if archive.is_dir() {
        // Already-unpacked content (collection "bundled" folders): link it in.
        link_tree(archive, extract_dir)?;
    } else {
        extract_archive(req, archive, extract_dir, top_level)?;
    }
    let files = list_files(extract_dir);
    if files.iter().all(|f| f.ends_with('/')) {
        bail!("the archive is empty");
    }

    let archive_name = archive.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    // Upstream names the mod in its warning by the archive, without extension.
    let shown_name = match archive.is_dir() {
        true => archive_name.clone(),
        false => archive.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
    };
    super::csharp::confirm(&files, req.game.id(), req.nexus_mod_id, &shown_name, req.prompt)?;
    let ctx = InstallContext {
        game_id: req.game.id(),
        game_dir: req.game_dir,
        extracted: extract_dir,
        archive_name: &archive_name,
        mod_name: req.mod_name,
        choices: req.choices,
        unattended: req.unattended,
        prompt: req.prompt,
    };

    let (installer, mut instructions) = match file_list.filter(|l| !l.is_empty()) {
        Some(list) => ("replicate".to_string(), replicate::instructions(extract_dir, &files, list)?),
        None => {
            let mut chosen = None;
            for installer in installers_for(req.game) {
                let supported =
                    installer.test(&files, &ctx).with_context(|| format!("installer {} test", installer.id()))?;
                if supported.supported {
                    chosen = Some(installer);
                    break;
                }
            }
            let installer = chosen.ok_or_else(|| anyhow!("no installer supports this archive"))?;
            let instr = installer.install(&files, &ctx).with_context(|| format!("installer {}", installer.id()))?;
            (installer.id().to_string(), instr)
        }
    };
    super::overrides::ensure_copied(&files, &mut instructions);
    Ok(Installed { installer, instructions })
}

/// Upstream `processSubmodule`: each nested archive is installed into the
/// mod with its own installer, the same choices and no overrides. Returns
/// the mod type a nested installer set.
fn process_submodules(
    req: &InstallRequest,
    extract_dir: &Path,
    dest: &Path,
    instructions: &[Instruction],
    outcome: &mut InstallOutcome,
) -> Result<Option<String>> {
    let mut mod_type = None;
    for instruction in instructions {
        let Instruction::Submodule { key, path } = instruction else { continue };
        let archive = source_path(extract_dir, path)?;
        // Upstream `destinationPath + "." + shortid() + ".installing"`.
        let temp = req.staging_root.join(format!("{}.{}.installing", req.folder, uuid::Uuid::new_v4().simple()));
        tracing::debug!(nested = key, temp = %temp.display(), "install submodule");
        let installed = (|| {
            let Installed { instructions: inner, .. } = run_installer(req, &archive, &temp, None, false)?;
            let mut inner_outcome = apply(&temp, dest, &inner, crate::runtime::ignores_case(req.game_dir))?;
            let nested = process_submodules(req, &temp, dest, &inner, &mut inner_outcome)?;
            Ok::<_, anyhow::Error>((inner_outcome, nested))
        })();
        discard_tree(&temp);
        let (inner, nested) = installed?;
        // The outer installer's attributes are set after, so they win.
        for (key, value) in inner.attributes {
            outcome.attributes.entry(key).or_insert(value);
        }
        outcome.warnings.extend(inner.warnings);
        outcome.file_count += inner.file_count;
        if let Some(t) = Some(inner.mod_type).filter(|t| !t.is_empty()).or(nested) {
            mod_type = Some(t);
        }
    }
    Ok(mod_type)
}

/// Upstream `extractWithRetry` and the checks after it: extract `archive`,
/// asking for a password once if it needs one, retrying while it's in use;
/// then decide on what went wrong as upstream does. A cut-short or corrupt
/// archive is [`ArchiveBroken`]; other problems are shown ("Archive
/// damaged") and the user picks Cancel, Delete or Continue.
fn extract_archive(req: &InstallRequest, archive: &Path, extract_dir: &Path, top_level: bool) -> Result<()> {
    let ext = archive.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if FILETYPES_AVOID.contains(&ext.as_str()) {
        return Err(anyhow!("file type on avoidlist").context(ArchiveBroken));
    }
    let archive_name = archive.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    // Asked once, also across retries.
    let mut password: Option<String> = None;
    let mut retries = EXTRACT_RETRIES;
    let stop = || req.prompt.is_some_and(|p| p.stopped());
    let errors = loop {
        remove_tree(extract_dir).with_context(|| format!("removing old {}", extract_dir.display()))?;
        let mut ask = || match &password {
            Some(known) => Ok(known.clone()),
            None => {
                let typed = ask_password(req.prompt, req.mod_name)?;
                password = Some(typed.clone());
                Ok(typed)
            }
        };
        let extraction = match crate::archive::extract_with(archive, extract_dir, &mut ask, &stop) {
            Ok(extraction) => extraction,
            Err(e) if DiskFull::caused(&e) => return Err(e.context(DiskFull::at(extract_dir))),
            Err(e) if Cancelled::caused(&e) || e.is::<NoPassword>() || e.is::<crate::archive::Needs7Zip>() => return Err(e),
            Err(e) => return Err(e.context(ArchiveBroken)),
        };
        if extraction.errors.is_empty() {
            return Ok(());
        }
        // Nothing is wrong with the archive: never ask whether to install
        // what came out of it.
        if extraction.disk_full {
            tracing::warn!(archive = archive_name, errors = extraction.errors.first(), "the disk is full");
            return Err(DiskFull::at(extract_dir).into());
        }
        if retries > 0 && extraction.errors.iter().any(|e| is_file_in_use(e)) {
            tracing::info!(archive = archive_name, retries, "archive file in use, retrying extraction");
            retries -= 1;
            std::thread::sleep(EXTRACT_RETRY_DELAY);
            continue;
        }
        break extraction.errors;
    };
    tracing::warn!(archive = archive_name, errors = errors.join("; "), "extraction reported error");
    if let Some(critical) = errors.iter().find(|e| is_critical(e)) {
        return Err(anyhow!("{critical}").context(ArchiveBroken));
    }
    query_continue(req, &archive_name, &errors, top_level)
}

const EXTRACT_RETRIES: usize = 3;
const EXTRACT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// The archive needs a password and no one is there to type it.
#[derive(Debug, thiserror::Error)]
#[error("Password protected")]
struct NoPassword;

/// Upstream `queryPassword`.
fn ask_password(prompt: Option<&dyn FomodPrompt>, mod_name: &str) -> Result<String> {
    let Some(prompt) = prompt else { return Err(NoPassword.into()) };
    let question = Question::new(QuestionKind::Info, "Password Protected", "", &["Cancel", "Continue"])
        .password_input("A password is required to extract this archive");
    match question.ask_input(prompt, mod_name) {
        Some((button, typed)) if button == "Continue" => Ok(typed),
        _ => Err(Cancelled.into()),
    }
}

/// 7-Zip messages saying the archive can't be read at all, which waiting
/// won't change (upstream counts them as "file in use" by their "cannot open").
fn cannot_open_archive(lowered: &str) -> bool {
    ["cannot open the file as", "can not open the file as", "cannot open encrypted archive"]
        .iter()
        .any(|p| lowered.contains(p))
}

/// Upstream `isFileInUse`.
fn is_file_in_use(error: &str) -> bool {
    let lowered = error.to_lowercase();
    !cannot_open_archive(&lowered)
        && ["being used by another process", "locked by another process", "denied", "cannot open", "can not open"]
            .iter()
            .any(|p| lowered.contains(p))
}

/// Upstream `isCritical`: the archive is cut short or corrupt. A wrong
/// password isn't (7-Zip says "Data Error in encrypted file. Wrong
/// password?"): it goes to the dialog, so the archive isn't called damaged.
fn is_critical(error: &str) -> bool {
    let lowered = error.to_lowercase();
    !is_file_in_use(error)
        && !lowered.contains("wrong password")
        && ["unexpected end of archive", "error: data error"].iter().any(|p| lowered.contains(p))
}

/// Upstream `queryContinue`: "Archive damaged", with the errors, and
/// Cancel, Delete and (unless the archive couldn't be opened at all)
/// Continue, which installs what came out. Without anyone to ask, the
/// archive counts as damaged.
fn query_continue(req: &InstallRequest, archive_name: &str, errors: &[String], top_level: bool) -> Result<()> {
    let Some(prompt) = req.prompt else {
        return Err(anyhow!("{}", errors.join("\n")).context(ArchiveBroken));
    };
    // Upstream's check is for 7-Zip's older wording.
    let terminal = errors.iter().any(|e| cannot_open_archive(&e.to_lowercase()));
    let mut buttons = vec!["Cancel", "Delete"];
    if !terminal {
        buttons.push("Continue");
    }
    let question = Question::new(
        QuestionKind::Error,
        format!("Archive damaged \"{archive_name}\""),
        "Encountered errors extracting this archive. Please verify this file was downloaded correctly.",
        &buttons,
    )
    .with_message(errors.join("\n"));
    match question.ask(prompt, req.mod_name).as_deref() {
        Some("Continue") => Ok(()),
        // An archive inside the mod's is only removed with its temporary folder.
        Some("Delete") if top_level => Err(anyhow::Error::from(Cancelled).context(DeleteArchive)),
        _ => Err(Cancelled.into()),
    }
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


/// Installer paths come from archives and collections, so a malicious one
/// could aim them anywhere: every source must stay in the extraction folder
/// and every destination in the mod folder, or the install stops.
fn source_path(extract_dir: &Path, rel: &str) -> Result<PathBuf> {
    crate::fsops::confined_rel(rel)
        .map(|r| crate::spelling::on_disk(extract_dir, &r.to_string_lossy()))
        .ok_or_else(|| anyhow!("the installer refers to \"{rel}\", which is outside the archive; install stopped"))
}

fn dest_path(dest: &Path, rel: &str, spelling: &mut Option<Spelling>) -> Result<PathBuf> {
    crate::fsops::confined_rel(rel)
        .map(|r| dest.join(r))
        .map(|p| spelling.as_mut().map(|s| s.of(&p)).unwrap_or(p))
        .ok_or_else(|| anyhow!("the installer tried to write \"{rel}\", which is outside the mod folder; install stopped"))
}

/// Programs and scripts for a native Linux game can be run, whether or not
/// the archive says so.
fn mark_programs(dest: &Path) {
    use std::io::Read;
    for entry in walkdir::WalkDir::new(dest).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
        let mut start = [0u8; 4];
        let read = fs::File::open(entry.path()).and_then(|mut f| f.read_exact(&mut start));
        if read.is_ok()
            && (start == *b"\x7fELF" || start.starts_with(b"#!"))
            && let Err(e) = crate::runtime::make_executable(entry.path())
        {
            tracing::warn!("{}: {e}", entry.path().display());
        }
    }
}

/// Apply instructions: move/copy files from the extraction folder into `dest`.
/// With `ignore_case` (a Windows game), files that only differ in case are
/// one file on Linux too: the later instruction replaces the earlier file.
pub fn apply(extract_dir: &Path, dest: &Path, instructions: &[Instruction], ignore_case: bool) -> Result<InstallOutcome> {
    fs::create_dir_all(dest)?;
    let mut spelling = (ignore_case && cfg!(target_os = "linux")).then(Spelling::default);
    // Check every path before touching anything.
    for i in instructions {
        match i {
            Instruction::Copy { source, destination } => {
                source_path(extract_dir, source)?;
                dest_path(dest, destination, &mut spelling)?;
            }
            Instruction::MkDir { destination } | Instruction::GenerateFile { destination, .. } => {
                dest_path(dest, destination, &mut spelling)?;
            }
            Instruction::Submodule { path, .. } => {
                source_path(extract_dir, path)?;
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
                let dst = dest_path(dest, destination, &mut spelling)?;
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
                fs::create_dir_all(dest_path(dest, destination, &mut spelling)?)?;
            }
            Instruction::GenerateFile { destination, data } => {
                let dst = dest_path(dest, destination, &mut spelling)?;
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
            // After the rest: `process_submodules`.
            Instruction::Submodule { .. } => {}
        }
    }
    if cfg!(target_os = "linux") && !ignore_case {
        mark_programs(dest);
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
            let err = apply(&extract, &dest, &instructions, true).unwrap_err().to_string();
            assert!(err.contains("outside"), "{err}");
        }
        assert_eq!(fs::read_to_string(&outside).unwrap(), "precious");
        assert!(!tmp.path().join("escaped.txt").exists() && !tmp.path().join("work/escaped.txt").exists());
        assert!(!tmp.path().join("escaped").exists() && !tmp.path().join("work/escaped").exists());
        assert!(!dest.join("ok.txt").exists());
        assert!(extract.join("data/a.txt").exists());

        // Ordinary paths, including `.`, `\` and an inner `..`, still work.
        let good = [copy("./data/a.txt", "x/../archive\\pc/a.txt")];
        let out = apply(&extract, &dest, &good, true).unwrap();
        assert_eq!(out.file_count, 1);
        assert_eq!(fs::read_to_string(dest.join("archive/pc/a.txt")).unwrap(), "a");
    }

    /// Installers made on Windows mix the case of folders and files freely.
    #[test]
    fn files_that_only_differ_in_case_are_one_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (extract, dest) = (tmp.path().join("extract"), tmp.path().join("dest"));
        fs::create_dir_all(extract.join("Optional/Textures")).unwrap();
        fs::write(extract.join("Optional/Textures/Rock.dds"), "optional").unwrap();
        fs::write(extract.join("rock.dds"), "base").unwrap();
        let instructions = [
            copy("rock.dds", "textures/rock.dds"),
            copy("optional/textures/ROCK.dds", "Textures/Rock.dds"),
            Instruction::GenerateFile { destination: "TEXTURES/new.txt".into(), data: b"x".to_vec() },
        ];
        apply(&extract, &dest, &instructions, true).unwrap();
        let mut files: Vec<String> = list_files(&dest).into_iter().filter(|f| !f.ends_with('/')).map(|f| f.to_lowercase()).collect();
        files.sort();
        assert_eq!(files, ["textures/new.txt", "textures/rock.dds"]);
        assert_eq!(fs::read_to_string(dest.join("textures/rock.dds")).unwrap(), "optional", "the later one wins");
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

    /// Answers questions in turn (the button and the text typed) and
    /// remembers their titles; no answer left is no answer.
    #[derive(Default)]
    struct Answers(std::sync::Mutex<Vec<(&'static str, &'static str)>>, std::sync::Mutex<Vec<String>>);

    impl Answers {
        fn new(answers: &[(&'static str, &'static str)]) -> Self {
            Answers(std::sync::Mutex::new(answers.to_vec()), Default::default())
        }
        fn titles(&self) -> Vec<String> {
            self.1.lock().unwrap().clone()
        }
    }

    impl FomodPrompt for Answers {
        fn ask(&self, _: &str, _: super::super::fomod::FomodDialog) -> Option<super::super::FomodChoices> {
            None
        }
        fn question(&self, mod_name: &str, question: Question) -> Option<usize> {
            self.question_with_input(mod_name, question).map(|(i, _)| i)
        }
        fn question_with_input(&self, _: &str, question: Question) -> Option<(usize, String)> {
            self.1.lock().unwrap().push(question.title.clone());
            let mut queue = self.0.lock().unwrap();
            if queue.is_empty() {
                return None;
            }
            let (button, text) = queue.remove(0);
            question.buttons.iter().position(|b| b == button).map(|i| (i, text.to_string()))
        }
    }

    /// Install the archive `archive` (in `tmp`) for Skyrim SE: the outcome
    /// and the files of the mod.
    fn install_archive(
        tmp: &Path,
        archive: &Path,
        prompt: Option<&dyn FomodPrompt>,
        unattended: bool,
    ) -> Result<(InstallOutcome, Vec<String>)> {
        let game = crate::games::by_id("skyrimse").unwrap();
        let game_dir = tmp.join("game");
        fs::create_dir_all(&game_dir).unwrap();
        let staging = tmp.join("staging");
        let _ = fs::remove_dir_all(&staging);
        let req = InstallRequest {
            archive,
            game: game.as_ref(),
            game_dir: &game_dir,
            staging_root: &staging,
            folder: "m",
            mod_name: "My Mod",
            choices: None,
            file_list: None,
            unattended,
            prompt,
            nexus_mod_id: None,
        };
        let outcome = install(&req)?;
        let files = list_files(&staging.join("m")).into_iter().filter(|f| !f.ends_with('/')).collect();
        // Nothing is left beside the mod.
        let left: Vec<String> =
            fs::read_dir(&staging).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        assert_eq!(left, ["m"]);
        Ok((outcome, files))
    }

    fn folder_archive(tmp: &Path, files: &[(&str, &[u8])]) -> PathBuf {
        let src = tmp.join("My Mod-123-1-0");
        for (f, data) in files {
            let p = src.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, data).unwrap();
        }
        src
    }

    use crate::archive::tests::{write_7z, write_zip};

    #[test]
    fn nested_fomods_install_the_inner_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let inner = tmp.path().join("inner.7z");
        write_7z(&inner, &[("My Mod/Data/a.esp", b"a"), ("My Mod/Data/textures/x.dds", b"x")], None, false);
        let outer = tmp.path().join("outer.zip");
        write_zip(
            &outer,
            &[("readme.txt", b"r"), ("installer/My Mod.fomod", &fs::read(&inner).unwrap())],
            None,
            false,
        );
        let (outcome, files) = install_archive(tmp.path(), &outer, None, false).unwrap();
        assert_eq!(outcome.installer, "nested_fomod");
        // Only what the inner archive's installer picked; the readme beside it isn't installed.
        assert_eq!(files, ["a.esp", "textures/x.dds"]);
        assert_eq!(outcome.file_count, 2);
    }

    #[test]
    fn override_instructions_replace_the_installers() {
        let tmp = tempfile::tempdir().unwrap();
        let overrides = br#"[
            {"type": "copy", "source": "MyMod\\Data\\b.esp", "destination": "b-renamed.esp"},
            {"type": "copy", "source": "MyMod/other.txt", "destination": "MyMod/Data/a.esp"},
            {"type": "generatefile", "destination": "evil.bat", "data": "x"},
            {"type": "setmodtype", "value": "dinput"}
        ]"#;
        let archive = folder_archive(
            tmp.path(),
            &[
                ("MyMod/Data/a.esp", b"a"),
                ("MyMod/Data/b.esp", b"b"),
                ("MyMod/extra.txt", b"e"),
                ("vortex_override_instructions.json", overrides),
            ],
        );
        let (outcome, files) = install_archive(tmp.path(), &archive, None, false).unwrap();
        // Laid out as in the archive (no `Data/` taken off), with the overrides.
        assert_eq!(files, ["MyMod/Data/a.esp", "MyMod/extra.txt", "b-renamed.esp"]);
        assert_eq!(outcome.mod_type, "dinput");

        // Collection installs ignore them, and the file still isn't installed.
        let (outcome, files) = install_archive(tmp.path(), &archive, None, true).unwrap();
        assert_eq!(files, ["MyMod/Data/a.esp", "MyMod/Data/b.esp", "MyMod/extra.txt"]);
        assert_eq!(outcome.mod_type, "");
    }

    #[test]
    fn password_protected_archives_ask_once() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = tmp.path().join("locked.zip");
        write_zip(&zip, &[("Data/a.esp", b"a"), ("Data/b.esp", b"b")], Some("SECRET"), false);
        let sz = tmp.path().join("locked.7z");
        write_7z(&sz, &[("Data/a.esp", b"a"), ("Data/b.esp", b"b")], Some("SECRET"), true);
        for archive in [&zip, &sz] {
            let answers = Answers::new(&[("Continue", "SECRET")]);
            let (_, files) = install_archive(tmp.path(), archive, Some(&answers), false).unwrap();
            assert_eq!(files, ["a.esp", "b.esp"]);
            assert_eq!(answers.titles(), ["Password Protected"]);

            let cancel = Answers::new(&[("Cancel", "")]);
            let err = install_archive(tmp.path(), archive, Some(&cancel), false).unwrap_err();
            assert!(super::super::Cancelled::caused(&err), "{err:#}");

            // No one to ask: not a damaged archive.
            let err = install_archive(tmp.path(), archive, None, false).unwrap_err();
            assert!(err.downcast_ref::<ArchiveBroken>().is_none(), "{err:#}");
            assert!(format!("{err:#}").contains("Password protected"), "{err:#}");
        }

        // A wrong password is shown, not called damaged; Continue installs nothing.
        let answers = Answers::new(&[("Continue", "nope"), ("Continue", "")]);
        let err = install_archive(tmp.path(), &zip, Some(&answers), false).unwrap_err();
        assert_eq!(answers.titles(), ["Password Protected", "Archive damaged \"locked.zip\""]);
        assert!(err.downcast_ref::<ArchiveBroken>().is_none(), "{err:#}");
        assert!(err.to_string().contains("empty"), "{err:#}");
    }

    #[test]
    fn damaged_archives() {
        let tmp = tempfile::tempdir().unwrap();
        // Stored, so `a.esp`'s bytes are in the file as they are; then one is changed.
        let crc = tmp.path().join("crc.zip");
        write_zip(&crc, &[("Data/a.esp", b"aaaaaaaaaaaaaaaa"), ("Data/b.esp", b"bbbbbbbbbbbbbbbb")], None, true);
        let mut bytes = fs::read(&crc).unwrap();
        let at = bytes.windows(16).position(|w| w == b"aaaaaaaaaaaaaaaa").unwrap();
        bytes[at] = b'z';
        fs::write(&crc, &bytes).unwrap();

        // Continue installs what came out (as 7-Zip, the damaged file too).
        let answers = Answers::new(&[("Continue", "")]);
        let (_, files) = install_archive(tmp.path(), &crc, Some(&answers), false).unwrap();
        assert_eq!(files, ["a.esp", "b.esp"]);
        assert_eq!(answers.titles(), ["Archive damaged \"crc.zip\""]);
        // Delete: cancelled, and the caller deletes the download.
        let answers = Answers::new(&[("Delete", "")]);
        let err = install_archive(tmp.path(), &crc, Some(&answers), false).unwrap_err();
        assert!(super::super::Cancelled::caused(&err) && err.downcast_ref::<DeleteArchive>().is_some(), "{err:#}");
        assert!(crc.exists());
        // Without anyone to ask, it's damaged.
        let err = install_archive(tmp.path(), &crc, None, false).unwrap_err();
        assert!(err.downcast_ref::<ArchiveBroken>().is_some(), "{err:#}");

        // Cut short: damaged, nothing asked.
        let full = fs::read(&crc).unwrap();
        let cut = tmp.path().join("cut.zip");
        fs::write(&cut, &full[..full.len() / 2]).unwrap();
        let answers = Answers::default();
        let err = install_archive(tmp.path(), &cut, Some(&answers), false).unwrap_err();
        assert!(err.downcast_ref::<ArchiveBroken>().is_some(), "{err:#}");
        assert!(format!("{err:#}").contains("Unexpected end of archive"), "{err:#}");
        assert!(answers.titles().is_empty());

        // Not damaged, only not for us: it isn't to be deleted or downloaded again.
        if crate::archive::find_external_7z().is_none() {
            let cab = tmp.path().join("old.cab");
            fs::write(&cab, b"MSCF\0\0\0\0 a cabinet").unwrap();
            let answers = Answers::default();
            let err = install_archive(tmp.path(), &cab, Some(&answers), false).unwrap_err();
            assert!(err.downcast_ref::<ArchiveBroken>().is_none(), "{err:#}");
            assert!(format!("{err:#}").contains("With 7-Zip installed"), "{err:#}");
            assert!(answers.titles().is_empty());
        }

        // Upstream's avoid list.
        let dll = tmp.path().join("x.dll");
        fs::write(&dll, b"MZ").unwrap();
        let err = install_archive(tmp.path(), &dll, None, false).unwrap_err();
        assert!(err.downcast_ref::<ArchiveBroken>().is_some(), "{err:#}");
    }

    #[test]
    fn extraction_errors_are_sorted_as_upstream() {
        // Real 7-Zip lines.
        let in_use = "ERROR: The process cannot access the file because it is being used by another process. : a.esp";
        assert!(is_file_in_use(in_use) && !is_critical(in_use));
        assert!(is_file_in_use("ERROR: Cannot open output file : Access is denied. : C:\\x\\a.esp"));
        for critical in ["Unexpected end of archive", "ERROR: Data Error : a.esp"] {
            assert!(is_critical(critical) && !is_file_in_use(critical), "{critical}");
        }
        for neither in [
            "ERROR: CRC Failed : a.esp",
            "ERROR: Wrong password : a.esp",
            "ERROR: Data Error in encrypted file. Wrong password? : a.esp",
            "Cannot open the file as [zip] archive",
            "Cannot open encrypted archive. Wrong password?",
        ] {
            assert!(!is_critical(neither) && !is_file_in_use(neither), "{neither}");
        }
        assert!(cannot_open_archive(&"Open ERROR: Can not open the file as archive".to_lowercase()));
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
        // New Vegas would run the script, which Vortex RS can't (it isn't C#).
        let err = install_files("falloutnv", &files, Some(&anyway)).unwrap_err();
        assert!(format!("{err:#}").contains("C# script"), "{err:#}");
    }

    #[test]
    fn csharp_scripts_are_acted_out() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("Glow-7-1-0");
        for (file, text) in [
            ("Glow/fomod/script.cs", concat!(
                "using System;\nusing fomm.Scripting;\nclass Script : FalloutNewVegasBaseScript {\n",
                "  static bool OnActivate() {\n",
                "    CopyDataFile(\"core/Glow.esp\", \"Glow.esp\");\n",
                "    if (MessageBox(\"Brighter?\", \"Glow\", MessageBoxButtons.YesNo) == DialogResult.Yes)\n",
                "      CopyDataFile(\"bright\\\\glow.DDS\", \"Data\\\\textures\\\\glow.dds\");\n",
                "    return true;\n  }\n}\n",
            )),
            ("Glow/core/Glow.esp", "esp"),
            ("Glow/bright/Glow.dds", "bright"),
            ("Glow/unused.txt", "x"),
        ] {
            let path = src.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let game = crate::games::by_id("falloutnv").unwrap();
        let (game_dir, staging) = (tmp.path().join("game"), tmp.path().join("staging"));
        fs::create_dir_all(&game_dir).unwrap();
        let run = |prompt: &dyn FomodPrompt| {
            install(&InstallRequest {
                archive: &src,
                game: game.as_ref(),
                game_dir: &game_dir,
                staging_root: &staging,
                folder: "m",
                mod_name: "Glow",
                choices: None,
                file_list: None,
                unattended: false,
                prompt: Some(prompt),
                nexus_mod_id: None,
            })
        };
        let user = Answers::new(&[(super::super::csharp::INSTALL_ANYWAY, ""), ("Yes", "")]);
        let out = run(&user).unwrap();
        assert_eq!((out.installer.as_str(), out.file_count), ("fomod-csharp", 2));
        assert_eq!(user.titles(), ["Unsafe Mod Detected", "Glow"]);
        assert_eq!(fs::read_to_string(staging.join("m/textures/glow.dds")).unwrap(), "bright");
        assert_eq!(list_files(&staging.join("m")), ["Glow.esp", "textures/", "textures/glow.dds"]);

        // The question goes unanswered: cancelled, and nothing is left behind.
        fs::remove_dir_all(staging.join("m")).unwrap();
        let err = run(&Answers::new(&[(super::super::csharp::INSTALL_ANYWAY, "")])).unwrap_err();
        assert!(super::super::Cancelled::caused(&err), "{err:#}");
        assert_eq!(list_files(&staging), Vec::<String>::new());
    }
}
