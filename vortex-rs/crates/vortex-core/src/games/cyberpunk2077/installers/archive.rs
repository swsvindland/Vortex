//! Port of `installer.archive.ts`: `.archive` and ArchiveXL `.xl` mods in
//! `archive/pc/mod/`.

use anyhow::{Result, bail};

use super::super::filetree::{FILETREE_ROOT, FileTree, any};
use super::super::layouts::{
    ARCHIVE_MOD_CANONICAL_PREFIX, ARCHIVE_MOD_EXTENSIONS, ARCHIVE_MOD_FILE_EXTENSION,
    ARCHIVE_MOD_TRADITIONAL_WRONG_PREFIX, ARCHIVE_MOD_XL_EXTENSION, REDMOD_BASEDIR,
};
use super::super::paths;
use super::super::shared::{
    Env, InstallerType, Instructions, Maybe, copy_moved, copy_pairs, copy_same, destination_of,
    fallback_or_fail_on_unresolvable_layout, first_matching_layout, warning,
};
use crate::install::Instruction;

const ME: InstallerType = InstallerType::Archive;

const XL: &str = "ArchiveLayout.XL";
const CANON: &str = "ArchiveLayout.Canon";
const HERITAGE: &str = "ArchiveLayout.Heritage";
const OTHER: &str = "ArchiveLayout.Other";
const EXTRA_TOPLEVEL: &str = "ExtraArchiveLayout.Toplevel";
const NO_LAYOUT: &str = "NoLayout.Optional";

fn is_archive(file: &str) -> bool {
    paths::extname(file) == ARCHIVE_MOD_FILE_EXTENSION
}

fn is_xl(file: &str) -> bool {
    paths::extname(file) == ARCHIVE_MOD_XL_EXTENSION
}

fn is_archive_or_xl(file: &str) -> bool {
    ARCHIVE_MOD_EXTENSIONS.contains(&paths::extname(file))
}

/// Archives anywhere except under `mods` (upstream's case-insensitive
/// prefix test, so `modsFoo/` is skipped too).
fn non_redmod_archive_files(tree: &FileTree) -> Vec<String> {
    tree.files_under(FILETREE_ROOT, is_archive_or_xl)
        .into_iter()
        .filter(|f| !paths::path_starts_with(REDMOD_BASEDIR, f))
        .collect()
}

fn detect_canon_with_xl_layout(tree: &FileTree) -> bool {
    tree.dir_with_some_in(ARCHIVE_MOD_CANONICAL_PREFIX, is_xl)
}

fn detect_canon_layout(tree: &FileTree) -> bool {
    tree.dir_with_some_in(ARCHIVE_MOD_CANONICAL_PREFIX, is_archive)
}

fn detect_heritage_layout(tree: &FileTree) -> bool {
    tree.dir_with_some_in(ARCHIVE_MOD_TRADITIONAL_WRONG_PREFIX, is_archive)
}

/// `detectCanonArchiveLayoutsAllowedExternally`.
pub(super) fn detect_canon_layouts_allowed_externally(tree: &FileTree) -> bool {
    detect_canon_with_xl_layout(tree) || detect_canon_layout(tree) || detect_heritage_layout(tree)
}

/// `.xl` files (with any archives and other files) in the canonical folder.
fn canon_with_xl_layout(tree: &FileTree) -> Maybe {
    let xls = tree.files_in(ARCHIVE_MOD_CANONICAL_PREFIX, is_xl);
    if xls.is_empty() {
        return Maybe::NoMatch;
    }
    let archives = tree.files_in(ARCHIVE_MOD_CANONICAL_PREFIX, is_archive);
    let others = tree.files_in(ARCHIVE_MOD_CANONICAL_PREFIX, |f| !is_archive_or_xl(f));
    let mut instructions = copy_same(&xls);
    instructions.extend(copy_same(&archives));
    instructions.extend(copy_same(&others));
    // Upstream compares archive count to instruction count, other files included.
    if non_redmod_archive_files(tree).len() != instructions.len() {
        return Maybe::Conflict;
    }
    Maybe::found(XL, instructions)
}

fn canon_layout(tree: &FileTree) -> Maybe {
    if !detect_canon_layout(tree) {
        return Maybe::NoMatch;
    }
    let canon_archives = tree.files_in(ARCHIVE_MOD_CANONICAL_PREFIX, is_archive);
    if non_redmod_archive_files(tree).len() != canon_archives.len() {
        return Maybe::Conflict;
    }
    Maybe::found(
        CANON,
        copy_same(&tree.files_under(ARCHIVE_MOD_CANONICAL_PREFIX, any)),
    )
}

/// The old `archive/pc/patch/` folder, moved to `archive/pc/mod/`.
fn heritage_layout(tree: &FileTree) -> Maybe {
    if !detect_heritage_layout(tree) {
        return Maybe::NoMatch;
    }
    let files = tree.files_under(ARCHIVE_MOD_TRADITIONAL_WRONG_PREFIX, any);
    let from = paths::normalize(ARCHIVE_MOD_TRADITIONAL_WRONG_PREFIX);
    let to = paths::normalize(ARCHIVE_MOD_CANONICAL_PREFIX);
    Maybe::found(
        HERITAGE,
        copy_pairs(files.into_iter().map(|f| {
            let destination = f.replacen(&from, &to, 1);
            (f, destination)
        })),
    )
}

/// Every folder holding archives goes into `archive/pc/mod/`.
fn other_dirs_to_canon_layout(tree: &FileTree) -> Maybe {
    let files: Vec<String> = tree
        .find_all_subdirs_with_some(FILETREE_ROOT, is_archive_or_xl)
        .iter()
        .flat_map(|dir| tree.files_under(dir, any))
        .collect();
    Maybe::found(
        OTHER,
        copy_pairs(files.into_iter().map(|f| {
            let destination = if f.starts_with(ARCHIVE_MOD_CANONICAL_PREFIX) {
                f.clone()
            } else {
                paths::join(&[ARCHIVE_MOD_CANONICAL_PREFIX, &f])
            };
            (f, destination)
        })),
    )
}

fn extra_toplevel_layout(tree: &FileTree) -> Maybe {
    let files = tree.files_in(FILETREE_ROOT, is_archive_or_xl);
    if files.is_empty() {
        return Maybe::NoMatch;
    }
    Maybe::found(
        EXTRA_TOPLEVEL,
        copy_moved(FILETREE_ROOT, ARCHIVE_MOD_CANONICAL_PREFIX, &files),
    )
}

/// `warnUserIfArchivesMightNeedManualReview`: the dialog becomes a warning.
fn manual_review_warning(chosen: &Instructions) -> Option<Instruction> {
    let destinations: Vec<&str> = chosen
        .instructions
        .iter()
        .filter_map(destination_of)
        .collect();
    let installed = FileTree::from_paths(&destinations);

    let subdirs = !installed
        .subdirs_in(ARCHIVE_MOD_CANONICAL_PREFIX)
        .is_empty();
    let multiple_toplevel = installed
        .files_in(ARCHIVE_MOD_CANONICAL_PREFIX, is_archive)
        .len()
        > 1;
    let toplevel = chosen.kind == OTHER && multiple_toplevel;
    let xls_in_subdirs = !installed
        .find_all_subdirs_with_some(ARCHIVE_MOD_CANONICAL_PREFIX, is_xl)
        .is_empty();

    if !(subdirs || toplevel || xls_in_subdirs) {
        return None;
    }
    let mut reasons = Vec::new();
    if xls_in_subdirs {
        reasons.push(format!(
            "there are *.xl files in subdirectories, they must be in {ARCHIVE_MOD_CANONICAL_PREFIX}"
        ));
    }
    if subdirs {
        reasons.push(format!("there are *.archive files in subdirectories, the game only reads {ARCHIVE_MOD_CANONICAL_PREFIX}"));
    }
    if toplevel {
        reasons.push(
            "there's more than one top-level *.archive, you might be expected to pick some"
                .to_string(),
        );
    }
    Some(warning(format!(
        "Mod Installed But May Need Manual Adjustment! {}",
        reasons.join("; ")
    )))
}

fn with_review_warning(chosen: Instructions) -> Vec<Instruction> {
    let warning = manual_review_warning(&chosen);
    let mut instructions = chosen.instructions;
    instructions.extend(warning);
    instructions
}

pub(super) fn test(env: &Env) -> Result<bool> {
    let tree = env.tree;
    if detect_canon_with_xl_layout(tree) {
        return Ok(true);
    }
    let files = tree.source_paths();
    let archives: Vec<&String> = files
        .iter()
        .filter(|f| paths::extname(f).to_lowercase() == ARCHIVE_MOD_FILE_EXTENSION)
        .collect();
    if archives.is_empty() {
        return Ok(false);
    }
    // Anything in a folder other mod types own means the archives are part of one.
    let important_base_dirs = ["bin", "r6", "red4ext"];
    let has_non_archive = files
        .iter()
        .filter(|f| !archives.contains(f))
        .any(|f| important_base_dirs.contains(&paths::first_segment(&paths::dirname(f))));
    Ok(!has_non_archive)
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let tree = env.tree;
    let chosen = first_matching_layout(&[
        &|| canon_with_xl_layout(tree),
        &|| canon_layout(tree),
        &|| heritage_layout(tree),
        &|| other_dirs_to_canon_layout(tree),
    ]);
    match chosen {
        Maybe::NoMatch => bail!("{ME} installer failed to generate any instructions!"),
        Maybe::Conflict => fallback_or_fail_on_unresolvable_layout(ME, tree),
        Maybe::Found(found) => Ok(with_review_warning(found)),
    }
}

//
// For other installers
//

fn canonical_allowed_in_multitype(tree: &FileTree) -> Instructions {
    match first_matching_layout(&[
        &|| canon_with_xl_layout(tree),
        &|| canon_layout(tree),
        &|| heritage_layout(tree),
    ]) {
        Maybe::Found(found) => found,
        Maybe::NoMatch | Maybe::Conflict => Instructions {
            kind: NO_LAYOUT,
            instructions: Vec::new(),
        },
    }
}

/// `archiveCanonInstructionsAllowedForMultiType` (= `extraCanonArchiveInstructions`).
pub(super) fn canon_instructions_allowed_in_other_types(tree: &FileTree) -> Vec<Instruction> {
    with_review_warning(canonical_allowed_in_multitype(tree))
}

/// `extraToplevelArchiveInstructions`.
pub(super) fn extra_toplevel_instructions(tree: &FileTree) -> Vec<Instruction> {
    match extra_toplevel_layout(tree) {
        Maybe::Found(found) => with_review_warning(found),
        Maybe::NoMatch | Maybe::Conflict => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree};
    use super::*;
    use crate::games::cyberpunk2077::shared::is_warning;

    fn install_files(files: &[&str]) -> Vec<Instruction> {
        let info = mod_info();
        let t = tree(files);
        let e = env(&t, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap(), "{files:?}");
        install(&e).unwrap()
    }

    #[test]
    fn canon_heritage_and_loose_archives() {
        assert_eq!(
            copies(&install_files(&["archive/pc/mod/Foo.archive"])),
            vec![pair(
                "archive/pc/mod/Foo.archive",
                "archive/pc/mod/Foo.archive"
            )]
        );
        assert_eq!(
            copies(&install_files(&["archive/pc/patch/Foo.archive"])),
            vec![pair(
                "archive/pc/patch/Foo.archive",
                "archive/pc/mod/Foo.archive"
            )]
        );
        assert_eq!(
            copies(&install_files(&["Foo.archive"])),
            vec![pair("Foo.archive", "archive/pc/mod/Foo.archive")]
        );
        assert_eq!(
            copies(&install_files(&["Foo/Foo.archive", "Foo/Foo.archive.xl"])),
            vec![
                pair("Foo/Foo.archive", "archive/pc/mod/Foo/Foo.archive"),
                pair("Foo/Foo.archive.xl", "archive/pc/mod/Foo/Foo.archive.xl")
            ]
        );
    }

    #[test]
    fn xl_layout_and_review_warning() {
        let instructions = install_files(&[
            "archive/pc/mod/Foo.archive",
            "archive/pc/mod/Foo.archive.xl",
        ]);
        assert_eq!(copies(&instructions).len(), 2);
        assert!(!instructions.iter().any(is_warning));

        let in_subdirs = install_files(&["Variants/A/a.archive", "Variants/B/b.archive"]);
        assert!(in_subdirs.iter().any(is_warning));
    }

    #[test]
    fn archives_beside_other_mod_types_are_not_ours() {
        let info = mod_info();
        let t = tree(&["Foo.archive", "r6/scripts/Foo/foo.reds"]);
        assert!(!test(&env(&t, &info, std::path::Path::new("."))).unwrap());
    }
}
