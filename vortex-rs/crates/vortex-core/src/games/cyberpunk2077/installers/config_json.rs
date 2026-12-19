//! Port of `installer.config.json.ts`: replacement game JSON configs.

use anyhow::{Result, bail};

use super::super::filetree::{FILETREE_ROOT, FileTree};
use super::super::layouts::{
    CONFIG_JSON_MOD_EXTENSION, CONFIG_JSON_MOD_FIXABLE_FILENAMES_TO_PATHS,
    CONFIG_JSON_MOD_PROTECTED_DIRS, CONFIG_JSON_MOD_PROTECTED_FILENAMES,
    CONFIG_JSON_MOD_PROTECTED_FILES, CONFIG_JSON_MOD_UNFIXABLE_FILENAMES,
};
use super::super::paths;
use super::super::shared::{
    Env, InstallerType, Instructions, Maybe, confirm_protected_instructions, copy_pairs, copy_same,
    fallback_or_fail_on_unresolvable_layout, first_matching_layout,
};
use crate::install::Instruction;

const ME: InstallerType = InstallerType::ConfigJson;

const PROTECTED: &str = "ConfigJsonLayout.Protected";
const TOPLEVEL: &str = "ConfigJsonLayout.Toplevel";

fn is_json(file: &str) -> bool {
    paths::extname(file) == CONFIG_JSON_MOD_EXTENSION
}

fn protected_files(tree: &FileTree) -> Vec<&'static str> {
    CONFIG_JSON_MOD_PROTECTED_FILES
        .iter()
        .copied()
        .filter(|p| tree.path_in_tree(p))
        .collect()
}

/// `detectAllowedConfigJsonLayouts`.
pub(super) fn detect_protected_layout(tree: &FileTree) -> bool {
    !protected_files(tree).is_empty()
}

fn toplevel_files(tree: &FileTree) -> Vec<String> {
    tree.files_in(FILETREE_ROOT, is_json)
        .into_iter()
        .filter(|json| CONFIG_JSON_MOD_PROTECTED_FILENAMES.contains(&paths::basename(json)))
        .collect()
}

fn detect_json_in_protected_dirs(tree: &FileTree) -> bool {
    CONFIG_JSON_MOD_PROTECTED_DIRS
        .iter()
        .any(|dir| !tree.files_under(dir, is_json).is_empty())
}

fn protected_layout(tree: &FileTree) -> Maybe {
    let files = protected_files(tree);
    if files.is_empty() {
        return Maybe::NoMatch;
    }
    Maybe::found(PROTECTED, copy_same(&files))
}

/// Known top-level config names are moved to where the game reads them.
fn toplevel_layout(tree: &FileTree) -> Maybe {
    let names: Vec<String> = toplevel_files(tree)
        .iter()
        .map(|f| paths::basename(f).to_string())
        .collect();
    if names.is_empty() {
        return Maybe::NoMatch;
    }
    if names
        .iter()
        .any(|name| CONFIG_JSON_MOD_UNFIXABLE_FILENAMES.contains(&name.as_str()))
    {
        return Maybe::Conflict;
    }
    let pairs = names.into_iter().filter_map(|name| {
        let target = CONFIG_JSON_MOD_FIXABLE_FILENAMES_TO_PATHS
            .iter()
            .find(|(known, _)| *known == name)?
            .1;
        Some((name, target.to_string()))
    });
    Maybe::found(TOPLEVEL, copy_pairs(pairs))
}

pub(super) fn test(env: &Env) -> Result<bool> {
    let tree = env.tree;
    Ok(detect_protected_layout(tree)
        || !toplevel_files(tree).is_empty()
        || detect_json_in_protected_dirs(tree))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let tree = env.tree;
    let selected = first_matching_layout(&[&|| protected_layout(tree), &|| toplevel_layout(tree)]);
    // Also gets here if only `detect_json_in_protected_dirs` matched in test.
    let Maybe::Found(selected) = selected else {
        return fallback_or_fail_on_unresolvable_layout(env, ME);
    };
    match confirm_protected_instructions(env, ME, CONFIG_JSON_MOD_PROTECTED_FILES, selected) {
        Some(confirmed) => Ok(confirmed.instructions),
        None => bail!("{ME}: user chose to cancel installing to protected paths"),
    }
}

/// `configJsonAllowedInMultiInstructions`: `None` when the user cancels.
pub(super) fn allowed_in_multi_instructions(env: &Env) -> Option<Instructions> {
    let tree = env.tree;
    match protected_layout(tree) {
        Maybe::Found(found) => {
            confirm_protected_instructions(env, ME, CONFIG_JSON_MOD_PROTECTED_FILES, found)
        }
        Maybe::NoMatch | Maybe::Conflict => Some(Instructions {
            kind: "NoLayout.Optional",
            instructions: Vec::new(),
        }),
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
    fn protected_and_toplevel_layouts() {
        assert_eq!(
            install_files(&["r6/config/settings/platform/pc/options.json"]),
            vec![pair(
                "r6/config/settings/platform/pc/options.json",
                "r6/config/settings/platform/pc/options.json"
            )]
        );
        assert_eq!(
            install_files(&["giweights.json"]),
            vec![pair("giweights.json", "engine/config/giweights.json")]
        );
        // options.json could go two places: the fallback default copies it as-is.
        assert_eq!(
            install_files(&["options.json"]),
            vec![pair("options.json", "options.json")]
        );
    }

    #[test]
    fn other_json_is_not_a_config_mod() {
        let info = mod_info();
        let t = tree(&["foo.json"]);
        assert!(!test(&env(&t, &info, std::path::Path::new("."))).unwrap());
    }
}
