//! Port of `installers.shared.ts` and the shared bits of `installers.types.ts`
//! and `installer.fallback.ts`: mod info parsing, source-to-destination
//! helpers, layout results, install decisions and the fallback layout.

use std::path::PathBuf;
use std::sync::LazyLock;

use anyhow::{Context, Result};
use regex::Regex;
use serde_json::Value;

use super::filetree::{FILETREE_ROOT, FileTree, any};
use super::paths;
use crate::install::Instruction;

/// `V2077_GENERATED_MOD_NAME_TAG`.
const GENERATED_MOD_NAME_TAG: &str = " (V2077)";
/// `V2077_GENERATED_MOD_VERSION_PRERELEASE`.
const GENERATED_MOD_VERSION_PRERELEASE: &str = "V2077";

/// Upstream `InstallerType`; the display string doubles as the installer id
/// and as the prefix of user-facing messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallerType {
    Pipeline,
    CoreCet,
    CoreRedscript,
    CoreRed4ext,
    CoreCsvMerge,
    CoreWolvenKit,
    CoreAudioware,
    CoreTweakXl,
    CoreArchiveXl,
    CoreInputLoader,
    CoreModSettings,
    CoreCyberCat,
    CoreAmm,
    CoreCyberScript,
    Asi,
    MultiType,
    Red4Ext,
    Redmod,
    Amm,
    Cet,
    Redscript,
    Audioware,
    TweakXl,
    Ini,
    ConfigJson,
    ConfigXml,
    Preset,
    Archive,
    Fallback,
    SpecialExtraFiles,
}

impl InstallerType {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Pipeline => "V2077 Installer Pipeline",
            Self::CoreCet => "Core CET Installer",
            Self::CoreRedscript => "Core Redscript Installer",
            Self::CoreRed4ext => "Core RED4ext Installer",
            Self::CoreCsvMerge => "(DEPRECATED - use TweakXL/ArchiveXL) Core CSVMerge Installer",
            Self::CoreWolvenKit => "Core WolvenKitCLI Installer",
            Self::CoreAudioware => "Core Audioware Installer",
            Self::CoreTweakXl => "Core TweakXL Installer",
            Self::CoreArchiveXl => "Core ArchiveXL Installer",
            Self::CoreInputLoader => "Core Input Loader Installer (special case of Red4Ext)",
            Self::CoreModSettings => "Core Mod Settings Installer (special case of Red4Ext)",
            Self::CoreCyberCat => "CyberCAT Save Editor Installer",
            Self::CoreAmm => "Core Appearance Menu Mod Installer (special case of CET)",
            Self::CoreCyberScript => "Core CyberScript Installer",
            Self::Asi => "ASI Mod Installer",
            Self::MultiType => "MultiType Mod Installer",
            Self::Red4Ext => "RED4ext Mod Installer",
            Self::Redmod => "REDmod Installer",
            Self::Amm => "AMM Mod Installer",
            Self::Cet => "CET Mod Installer",
            Self::Redscript => "Redscript Mod Installer",
            Self::Audioware => "Audioware Mod Installer",
            Self::TweakXl => "TweakXL Mod Installer",
            Self::Ini => "INI Mod Installer",
            Self::ConfigJson => "JSON Config Mod Installer",
            Self::ConfigXml => "XML Config Mod Installer",
            Self::Preset => "Character Preset Installer",
            Self::Archive => "Archive + ArchiveXL Mod Installer",
            Self::Fallback => "Fallback Installer",
            Self::SpecialExtraFiles => "(Special) Extra Files Installer",
        }
    }
}

impl std::fmt::Display for InstallerType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

//
// Mod info
//

/// The parts of upstream `ModInfo` the installers use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModInfo {
    pub name: String,
    pub id: String,
    /// `version.v`: `major[.minor][.patch][-prerelease][+build]`.
    pub version: String,
}

/// `makeSemanticVersion(...).v`; empty parts are skipped like JS falsy strings.
fn semantic_version(major: &str, minor: &str, patch: &str, prerelease: &str) -> String {
    let mut v = major.to_string();
    for (sep, part) in [(".", minor), (".", patch), ("-", prerelease)] {
        if !part.is_empty() {
            v.push_str(sep);
            v.push_str(part);
        }
    }
    v
}

// Nexus download names: `Name 28390 4.9.3 2026-09-28T20-02Z 9ka2kytex`, plus Vortex's
// copy (`(2)`, `.1`) and `+variant` suffixes. JS `\d`/`\w` are ASCII, hence the classes.
static NEXUS_FILENAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?P<name>.+?) (?P<id>[0-9]+) (?P<major>[^.\s]+)(?:\.(?P<minor>[^.\s]+)(?:\.(?P<patch>\S+))?)? (?P<createTime>[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}-[0-9]{2}Z) [A-Za-z0-9]+(?P<copy>\.[0-9]+|\([0-9]+\))?(?:\+(?P<variant>.+))?$",
    )
    .expect("valid regex")
});

// Older downloads: `Name-28390-4-9-3-1664414660`.
static LEGACY_NEXUS_FILENAME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?P<name>.+?)-(?P<id>[0-9]+)-(?P<major>[A-Za-z0-9_]+)(?:-(?P<minor>[A-Za-z0-9_]+)(?:-(?P<patch>[A-Za-z0-9_]+))?)?-(?P<createTime>[0-9]+)(?P<copy>\.[0-9]+|\([0-9]+\))?(?:\+(?P<variant>.+))?$",
    )
    .expect("valid regex")
});

/// `modInfoFromArchiveNameOrSynthetic`, given the install folder name
/// (upstream parses `basename(<staging>/<installName>.installing, ".installing")`).
pub(crate) fn mod_info_from_install_name(install_name: &str) -> ModInfo {
    let captures = NEXUS_FILENAME
        .captures(install_name)
        .or_else(|| LEGACY_NEXUS_FILENAME.captures(install_name));
    match captures {
        Some(c) => {
            let group = |name: &str| c.name(name).map_or("", |m| m.as_str());
            ModInfo {
                name: group("name").to_string(),
                id: group("id").to_string(),
                version: semantic_version(group("major"), group("minor"), group("patch"), ""),
            }
        }
        None => {
            let synthetic = format!("{install_name}{GENERATED_MOD_NAME_TAG}");
            ModInfo {
                name: synthetic.clone(),
                id: synthetic,
                version: semantic_version("0", "0", "1", GENERATED_MOD_VERSION_PRERELEASE),
            }
        }
    }
}

/// Upstream Vortex `deriveModInstallName`: the archive name without its
/// extension, trimmed, with characters Windows forbids in names masked.
pub(crate) fn install_name_from_archive(archive_name: &str) -> String {
    let extension = paths::extname(archive_name);
    let base = paths::basename(archive_name);
    let base = base.strip_suffix(extension).unwrap_or(base).trim();
    if base.is_empty() {
        return "EMPTY_NAME".to_string();
    }
    base.chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => format!("_{}_", c as u32),
            c => c.to_string(),
        })
        .collect()
}

//
// What the sub-installers work with
//

/// Everything a sub-installer sees: the (possibly unwrapped) tree, the mod
/// info, and where the tree's files are on disk for the few that read them.
pub(crate) struct Env<'a> {
    pub tree: &'a FileTree,
    pub mod_info: &'a ModInfo,
    /// Folder the tree's paths are relative to. Upstream reads from the
    /// extraction folder even for unwrapped mods; this includes the wrapper.
    pub source_dir: PathBuf,
}

impl Env<'_> {
    /// `fileFromDisk`: a file's content as UTF-8 (a BOM is kept, as in Node).
    pub(crate) fn read_to_string(&self, relative: &str) -> Result<String> {
        let on_disk = self.source_dir.join(relative);
        std::fs::read_to_string(&on_disk).with_context(|| {
            format!(
                "Failed to read file {relative} (on disk {})",
                on_disk.display()
            )
        })
    }
}

//
// Layout results
//

/// `Instructions`: a matched layout and what it produces.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Instructions {
    pub kind: &'static str,
    pub instructions: Vec<Instruction>,
}

/// `MaybeInstructions`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Maybe {
    /// `NoInstructions.NoMatch`.
    NoMatch,
    /// `InvalidLayout.Conflict`.
    Conflict,
    Found(Instructions),
}

impl Maybe {
    pub(crate) fn found(kind: &'static str, instructions: Vec<Instruction>) -> Self {
        Self::Found(Instructions { kind, instructions })
    }
}

/// `useFirstMatchingLayoutForInstructions`: the first result that isn't `NoMatch`.
pub(crate) fn first_matching_layout(layouts: &[&dyn Fn() -> Maybe]) -> Maybe {
    layouts
        .iter()
        .map(|layout| layout())
        .find(|m| *m != Maybe::NoMatch)
        .unwrap_or(Maybe::NoMatch)
}

//
// Instruction helpers
//

/// `moveFromTo`: the destination for `file` when moving `from` to `to`.
/// Upstream replaces the first (case-sensitive) occurrence of `from`.
pub(crate) fn move_from_to(from: &str, to: &str, file: &str) -> String {
    if from == FILETREE_ROOT {
        return paths::join(&[to, file]);
    }
    paths::normalize(file).replacen(&paths::normalize(from), &paths::normalize(to), 1)
}

/// `instructionsForSourceToDestPairs`: copies, skipping directory entries.
pub(crate) fn copy_pairs(pairs: impl IntoIterator<Item = (String, String)>) -> Vec<Instruction> {
    pairs
        .into_iter()
        .filter(|(source, _)| !source.ends_with('/'))
        .map(|(source, destination)| Instruction::Copy {
            source,
            destination,
        })
        .collect()
}

/// `instructionsForSameSourceAndDestPaths`.
pub(crate) fn copy_same<S: AsRef<str>>(files: &[S]) -> Vec<Instruction> {
    copy_pairs(
        files
            .iter()
            .map(|f| (f.as_ref().to_string(), f.as_ref().to_string())),
    )
}

/// Copies `files`, moving them from `from` to `to` (see [`move_from_to`]).
pub(crate) fn copy_moved<S: AsRef<str>>(from: &str, to: &str, files: &[S]) -> Vec<Instruction> {
    copy_pairs(
        files
            .iter()
            .map(|f| (f.as_ref().to_string(), move_from_to(from, to, f.as_ref()))),
    )
}

/// `instructionsToGenerateDirs`.
pub(crate) fn mkdirs(dirs: &[&str]) -> Vec<Instruction> {
    dirs.iter()
        .map(|dir| Instruction::MkDir {
            destination: (*dir).to_string(),
        })
        .collect()
}

/// `instructionToGenerateMetadataAttribute(makeAttr(key, data))`.
pub(crate) fn attribute(key: &str, data: Value) -> Instruction {
    Instruction::Attribute {
        key: key.to_string(),
        value: serde_json::json!({ "data": data }),
    }
}

/// Something upstream shows in an informational dialog after installing.
/// Carried as a non-fatal error, which the install pipeline reports as a
/// warning; the V2077 pipeline keeps these out of its file count.
pub(crate) fn warning(message: String) -> Instruction {
    tracing::warn!("{message}");
    Instruction::Error {
        message,
        fatal: false,
    }
}

pub(crate) fn is_warning(instruction: &Instruction) -> bool {
    matches!(instruction, Instruction::Error { fatal: false, .. })
}

/// Destination of an instruction, if it has one.
pub(crate) fn destination_of(instruction: &Instruction) -> Option<&str> {
    match instruction {
        Instruction::Copy { destination, .. }
        | Instruction::MkDir { destination }
        | Instruction::GenerateFile { destination, .. } => Some(destination),
        _ => None,
    }
}

/// An instruction with its `source` moved under `prefix`.
pub(crate) fn with_source_prefix(instruction: Instruction, prefix: &str) -> Instruction {
    match instruction {
        Instruction::Copy {
            source,
            destination,
        } => Instruction::Copy {
            source: paths::join(&[prefix, &source]),
            destination,
        },
        other => other,
    }
}

//
// Decisions (`ui.dialogs.ts`)
//

/// `InstallDecision`, reduced to what callers branch on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstallDecision {
    Proceed,
    /// Only a user can choose this, and no dialog exists yet.
    #[allow(dead_code)]
    Cancel,
}

/// `promptUserToInstallOrCancel` and the dialogs built on it. No dialog
/// exists in the port, so every install takes upstream's default answer
/// ("Yes, Install To Staging Anyway"), attended or not.
pub(crate) fn install_or_cancel(installer: InstallerType, dialog_title: &str) -> InstallDecision {
    tracing::info!("{installer}: \"{dialog_title}\" - proceeding with the default answer");
    InstallDecision::Proceed
}

/// `promptToFallbackOrFailOnUnresolvableLayout` + `useFallbackOrFail`.
pub(crate) fn fallback_or_fail_on_unresolvable_layout(
    installer: InstallerType,
    tree: &FileTree,
) -> Result<Vec<Instruction>> {
    tracing::error!("{installer}: unresolvable layout, can't install automatically");
    // TODO(prompt): "Can't Figure Out How To Install This Mod!" (promptUserOnUnresolvableLayout)
    let decision = install_or_cancel(installer, "Can't Figure Out How To Install This Mod!");
    use_fallback_or_fail(installer, tree, decision)
}

/// `useFallbackOrFail`: cancel rejects, anything else installs every file as-is.
pub(crate) fn use_fallback_or_fail(
    installer: InstallerType,
    tree: &FileTree,
    decision: InstallDecision,
) -> Result<Vec<Instruction>> {
    match decision {
        InstallDecision::Cancel => anyhow::bail!("{installer}: user chose to cancel installation"),
        InstallDecision::Proceed => {
            tracing::info!("{installer}: using fallback layout to install everything");
            Ok(fallback_layout(tree))
        }
    }
}

/// `fallbackLayout`: every file, where it is.
pub(crate) fn fallback_layout(tree: &FileTree) -> Vec<Instruction> {
    copy_same(&tree.files_under(FILETREE_ROOT, any))
}

/// `promptBeforeContinuingWithProtectedInstructions`: `None` when canceled.
pub(crate) fn confirm_protected_instructions(
    installer: InstallerType,
    protected_paths: &[&str],
    instructions: Instructions,
) -> Option<Instructions> {
    let affected: Vec<&str> = instructions
        .instructions
        .iter()
        .filter_map(destination_of)
        .filter(|d| protected_paths.contains(d))
        .collect();
    tracing::info!("{installer}: mod writes to protected paths: {affected:?}");
    // TODO(prompt): "Mod Contains Protected Paths" (promptUserOnProtectedPaths)
    match install_or_cancel(installer, "Mod Contains Protected Paths") {
        InstallDecision::Cancel => None,
        InstallDecision::Proceed => Some(instructions),
    }
}

/// Every file the tree holds, as upstream's dialogs list them.
pub(crate) fn all_files(tree: &FileTree) -> Vec<String> {
    tree.files_under(FILETREE_ROOT, any)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nexus_download_names() {
        let info = mod_info_from_install_name(
            "Cyber Engine Tweaks 107 1.32.1 2024-05-01T12-30Z 9ka2kytex",
        );
        assert_eq!(info.name, "Cyber Engine Tweaks");
        assert_eq!(info.id, "107");
        assert_eq!(info.version, "1.32.1");

        let copy = mod_info_from_install_name("Foo 28390 4.9.3.5 2026-09-28T20-02Z abc(2)+blue");
        assert_eq!(
            (copy.name.as_str(), copy.version.as_str()),
            ("Foo", "4.9.3.5")
        );
    }

    #[test]
    fn parses_legacy_names_and_synthesizes_the_rest() {
        let legacy = mod_info_from_install_name("Better Lights-28390-4-9-3-1664414660");
        assert_eq!(
            (
                legacy.name.as_str(),
                legacy.id.as_str(),
                legacy.version.as_str()
            ),
            ("Better Lights", "28390", "4.9.3")
        );

        let synthetic = mod_info_from_install_name("my-mod");
        assert_eq!(synthetic.name, "my-mod (V2077)");
        assert_eq!(synthetic.id, "my-mod (V2077)");
        assert_eq!(synthetic.version, "0.0.1-V2077");
    }

    #[test]
    fn install_names_follow_vortex() {
        assert_eq!(
            install_name_from_archive("Foo Bar-1-2-3.zip"),
            "Foo Bar-1-2-3"
        );
        assert_eq!(install_name_from_archive(" .7z"), "EMPTY_NAME");
        assert_eq!(install_name_from_archive("a:b.rar"), "a_58_b");
    }

    #[test]
    fn moves_replace_the_first_occurrence() {
        assert_eq!(
            move_from_to("", "red4ext/plugins/Foo", "Foo.dll"),
            "red4ext/plugins/Foo/Foo.dll"
        );
        assert_eq!(
            move_from_to(
                "archive/pc/patch/",
                "archive/pc/mod/",
                "archive/pc/patch/x.archive"
            ),
            "archive/pc/mod/x.archive"
        );
    }
}
