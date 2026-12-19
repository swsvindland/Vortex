//! Port of `installer.config.xml.ts`: input and UI XML configs in
//! `r6/config/`, and mergeable ones in `r6/input/`.

use anyhow::{Result, bail};

use super::super::filetree::{FILETREE_ROOT, FileTree};
use super::super::layouts::{
    CONFIG_XML_MOD_BASEDIR, CONFIG_XML_MOD_EXTENSION, CONFIG_XML_MOD_MERGEABLE_BASEDIR,
    CONFIG_XML_MOD_PROTECTED_FILENAMES, CONFIG_XML_MOD_PROTECTED_FILES,
};
use super::super::paths;
use super::super::shared::{
    Env, InstallerType, Instructions, Maybe, confirm_protected_instructions, copy_moved, copy_same,
    fallback_or_fail_on_unresolvable_layout, first_matching_layout,
};
use crate::install::Instruction;

const ME: InstallerType = InstallerType::ConfigXml;

const PROTECTED: &str = "ConfigXmlLayout.Protected";
const CANON: &str = "ConfigXmlLayout.Canon";
const MERGEABLE: &str = "ConfigXmlLayout.Mergeable";
const TOPLEVEL: &str = "ConfigXmlLayout.Toplevel";

fn is_xml(file: &str) -> bool {
    paths::extname(file) == CONFIG_XML_MOD_EXTENSION
}

fn has_protected_name(file: &str) -> bool {
    CONFIG_XML_MOD_PROTECTED_FILENAMES.contains(&paths::basename(file))
}

fn protected_files(tree: &FileTree) -> Vec<String> {
    tree.files_in(CONFIG_XML_MOD_BASEDIR, is_xml)
        .into_iter()
        .filter(|f| has_protected_name(f))
        .collect()
}

fn canon_files(tree: &FileTree) -> Vec<String> {
    tree.files_in(CONFIG_XML_MOD_BASEDIR, is_xml)
        .into_iter()
        .filter(|f| !CONFIG_XML_MOD_PROTECTED_FILES.contains(&f.as_str()))
        .collect()
}

fn mergeable_files(tree: &FileTree) -> Vec<String> {
    tree.files_in(CONFIG_XML_MOD_MERGEABLE_BASEDIR, is_xml)
}

fn toplevel_files(tree: &FileTree) -> Vec<String> {
    tree.files_in(FILETREE_ROOT, is_xml)
        .into_iter()
        .filter(|f| has_protected_name(f))
        .collect()
}

/// `detectAllowedConfigXmlLayouts`.
pub(super) fn detect_allowed_layouts(tree: &FileTree) -> bool {
    !protected_files(tree).is_empty()
        || !canon_files(tree).is_empty()
        || !mergeable_files(tree).is_empty()
}

fn protected_layout(tree: &FileTree) -> Maybe {
    let protected = protected_files(tree);
    if protected.is_empty() {
        return Maybe::NoMatch;
    }
    let mut instructions = copy_same(&protected);
    instructions.extend(copy_same(&canon_files(tree)));
    Maybe::found(PROTECTED, instructions)
}

fn canon_layout(tree: &FileTree) -> Maybe {
    let files = canon_files(tree);
    if files.is_empty() {
        return Maybe::NoMatch;
    }
    Maybe::found(CANON, copy_same(&files))
}

fn mergeable_layout(tree: &FileTree) -> Maybe {
    let files = mergeable_files(tree);
    if files.is_empty() {
        return Maybe::NoMatch;
    }
    Maybe::found(MERGEABLE, copy_same(&files))
}

fn toplevel_layout(tree: &FileTree) -> Maybe {
    let files = toplevel_files(tree);
    if files.is_empty() {
        return Maybe::NoMatch;
    }
    Maybe::found(
        TOPLEVEL,
        copy_moved(FILETREE_ROOT, CONFIG_XML_MOD_BASEDIR, &files),
    )
}

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(detect_allowed_layouts(env.tree) || !toplevel_files(env.tree).is_empty())
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let tree = env.tree;
    let selected = first_matching_layout(&[
        &|| protected_layout(tree),
        &|| canon_layout(tree),
        &|| mergeable_layout(tree),
        &|| toplevel_layout(tree),
    ]);
    let Maybe::Found(selected) = selected else {
        return fallback_or_fail_on_unresolvable_layout(env, ME);
    };
    if selected.kind != PROTECTED && selected.kind != TOPLEVEL {
        return Ok(selected.instructions);
    }
    match confirm_protected_instructions(env, ME, CONFIG_XML_MOD_PROTECTED_FILES, selected) {
        Some(confirmed) => Ok(confirmed.instructions),
        None => bail!("{ME}: user chose to cancel installing to protected paths"),
    }
}

/// `configXmlAllowedInMultiInstructions`: `None` when the user cancels.
pub(super) fn allowed_in_multi_instructions(env: &Env) -> Option<Instructions> {
    let tree = env.tree;
    let selected =
        first_matching_layout(&[&|| protected_layout(tree), &|| canon_layout(tree), &|| {
            mergeable_layout(tree)
        }]);
    match selected {
        Maybe::NoMatch | Maybe::Conflict => Some(Instructions {
            kind: "NoLayout.Optional",
            instructions: Vec::new(),
        }),
        Maybe::Found(found) if found.kind != PROTECTED => Some(found),
        Maybe::Found(found) => {
            confirm_protected_instructions(env, ME, CONFIG_XML_MOD_PROTECTED_FILES, found)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree};
    use super::*;

    fn install_files(files: &[&str]) -> Vec<(String, String)> {
        let info = mod_info();
        let t = tree(files);
        let e = env(&t, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        copies(&install(&e).unwrap())
    }

    #[test]
    fn layouts() {
        assert_eq!(
            install_files(&["r6/config/inputUserMappings.xml", "r6/config/myMod.xml"]),
            vec![
                pair(
                    "r6/config/inputUserMappings.xml",
                    "r6/config/inputUserMappings.xml"
                ),
                pair("r6/config/myMod.xml", "r6/config/myMod.xml"),
            ]
        );
        assert_eq!(
            install_files(&["r6/input/Foo.xml"]),
            vec![pair("r6/input/Foo.xml", "r6/input/Foo.xml")]
        );
        assert_eq!(
            install_files(&["uiInputActions.xml"]),
            vec![pair("uiInputActions.xml", "r6/config/uiInputActions.xml")]
        );
    }
}
