//! Port of `installer.redscript.ts`: Redscript mods in `r6/scripts/<name>/`,
//! plus their user hints and storages.

use anyhow::Result;

use super::super::filetree::{FILETREE_ROOT, FileTree, any};
use super::super::layouts::{
    REDS_MOD_CANONICAL_EXTENSION, REDS_MOD_CANONICAL_HINTS_PATH_PREFIX,
    REDS_MOD_CANONICAL_PATH_PREFIX, REDS_MOD_CANONICAL_STORAGES_PATH_PREFIX,
    REDS_MOD_CONFIG_EXTENSIONS,
};
use super::super::paths;
use super::super::shared::{
    Env, InstallerType, Maybe, copy_moved, copy_same, fallback_or_fail_on_unresolvable_layout,
    first_matching_layout,
};
use super::red4ext;
use crate::install::Instruction;

const BASEDIR: &str = "RedscriptLayout.Basedir";
const TOPLEVEL: &str = "RedscriptLayout.Toplevel";
const CONFIG_ONLY: &str = "RedscriptLayout.ConfigOnly";

fn is_reds(file: &str) -> bool {
    paths::path_eq(REDS_MOD_CANONICAL_EXTENSION, paths::extname(file))
}

fn is_config(file: &str) -> bool {
    paths::path_in(REDS_MOD_CONFIG_EXTENSIONS, paths::extname(file))
}

/// User hints and the runtime data under `r6/storages`, copied as-is
/// alongside every layout.
fn side_files(tree: &FileTree) -> Vec<String> {
    let mut files = tree.files_in(REDS_MOD_CANONICAL_HINTS_PATH_PREFIX, is_config);
    files.extend(tree.files_under(REDS_MOD_CANONICAL_STORAGES_PATH_PREFIX, any));
    files
}

fn detect_config_only_layout(tree: &FileTree) -> bool {
    !side_files(tree).is_empty()
}

fn canonical_dirs(tree: &FileTree) -> Vec<String> {
    tree.find_topmost_subdirs_with_some(REDS_MOD_CANONICAL_PATH_PREFIX, is_reds)
}

fn detect_basedir_layout(tree: &FileTree) -> bool {
    tree.dir_with_some_in(REDS_MOD_CANONICAL_PATH_PREFIX, is_reds)
}

fn detect_canon_only_layout(tree: &FileTree) -> bool {
    !detect_basedir_layout(tree) && !canonical_dirs(tree).is_empty()
}

fn detect_toplevel_layout(tree: &FileTree) -> bool {
    !detect_basedir_layout(tree)
        && !detect_canon_only_layout(tree)
        && tree.dir_with_some_in(FILETREE_ROOT, is_reds)
}

/// RED4ext plugins can ship scripts, so those are left to the RED4ext installer.
fn detect_layout(tree: &FileTree) -> bool {
    (detect_config_only_layout(tree) || tree.dir_with_some_under(FILETREE_ROOT, is_reds))
        && !red4ext::detect_canon_only_layout(tree)
}

/// `r6/scripts/*.reds` moves into `r6/scripts/<mod name>/`.
fn basedir_layout(mod_name: &str, tree: &FileTree) -> Maybe {
    if !detect_basedir_layout(tree) {
        return Maybe::NoMatch;
    }
    let files = tree.files_under(REDS_MOD_CANONICAL_PATH_PREFIX, any);
    let modnamed = paths::join(&[REDS_MOD_CANONICAL_PATH_PREFIX, mod_name]);
    let mut instructions = copy_moved(REDS_MOD_CANONICAL_PATH_PREFIX, &modnamed, &files);
    instructions.extend(copy_same(&side_files(tree)));
    Maybe::found(BASEDIR, instructions)
}

/// Top-level `.reds` files: everything but the side files goes to `r6/scripts/<mod name>/`.
fn toplevel_layout(mod_name: &str, tree: &FileTree) -> Maybe {
    if !detect_toplevel_layout(tree) {
        return Maybe::NoMatch;
    }
    let side = side_files(tree);
    let files: Vec<String> = tree
        .files_under(FILETREE_ROOT, any)
        .into_iter()
        .filter(|f| !side.contains(f))
        .collect();
    let modnamed = paths::join(&[REDS_MOD_CANONICAL_PATH_PREFIX, mod_name]);
    let mut instructions = copy_moved(FILETREE_ROOT, &modnamed, &files);
    instructions.extend(copy_same(&side));
    Maybe::found(TOPLEVEL, instructions)
}

/// `r6/scripts/<name>/` as-is.
fn canon_layout(tree: &FileTree) -> Maybe {
    let files: Vec<String> = canonical_dirs(tree)
        .iter()
        .flat_map(|dir| tree.files_under(dir, any))
        .collect();
    if files.is_empty() {
        return Maybe::NoMatch;
    }
    let mut instructions = copy_same(&files);
    instructions.extend(copy_same(&side_files(tree)));
    // Upstream tags this one `Basedir` too.
    Maybe::found(BASEDIR, instructions)
}

fn config_only_layout(tree: &FileTree) -> Maybe {
    if !detect_config_only_layout(tree) {
        return Maybe::NoMatch;
    }
    Maybe::found(CONFIG_ONLY, copy_same(&side_files(tree)))
}

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(detect_layout(env.tree))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let (tree, name) = (env.tree, env.mod_info.name.as_str());
    // Order is significant here.
    let selected = first_matching_layout(&[
        &|| basedir_layout(name, tree),
        &|| canon_layout(tree),
        &|| toplevel_layout(name, tree),
        &|| config_only_layout(tree),
    ]);
    match selected {
        Maybe::Found(found) => Ok(found.instructions),
        Maybe::NoMatch | Maybe::Conflict => {
            fallback_or_fail_on_unresolvable_layout(InstallerType::Redscript, tree)
        }
    }
}

//
// MultiType
//

/// `detectAllowedRedscriptLayouts`.
pub(super) fn detect_allowed_layouts(tree: &FileTree) -> bool {
    detect_basedir_layout(tree) || detect_canon_only_layout(tree) || detect_config_only_layout(tree)
}

/// `redscriptAllowedInMultiInstructions`: no top-level layout in a multi-type mod.
pub(super) fn allowed_in_multi_instructions(mod_name: &str, tree: &FileTree) -> Vec<Instruction> {
    let selected = first_matching_layout(&[
        &|| basedir_layout(mod_name, tree),
        &|| canon_layout(tree),
        &|| config_only_layout(tree),
    ]);
    match selected {
        Maybe::Found(found) => found.instructions,
        Maybe::NoMatch | Maybe::Conflict => Vec::new(),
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
            install_files(&["r6/scripts/Foo/foo.reds"]),
            vec![pair("r6/scripts/Foo/foo.reds", "r6/scripts/Foo/foo.reds")]
        );
        assert_eq!(
            install_files(&["r6/scripts/foo.reds"]),
            vec![pair(
                "r6/scripts/foo.reds",
                "r6/scripts/Foo (V2077)/foo.reds"
            )]
        );
        assert_eq!(
            install_files(&["foo.REDS", "r6/config/redsUserHints/foo.toml"]),
            vec![
                pair("foo.REDS", "r6/scripts/Foo (V2077)/foo.REDS"),
                pair(
                    "r6/config/redsUserHints/foo.toml",
                    "r6/config/redsUserHints/foo.toml"
                ),
            ]
        );
        assert_eq!(
            install_files(&["r6/storages/Foo/state.json"]),
            vec![pair(
                "r6/storages/Foo/state.json",
                "r6/storages/Foo/state.json"
            )]
        );
    }

    #[test]
    fn leaves_red4ext_plugins_with_scripts_alone() {
        let info = mod_info();
        let t = tree(&["red4ext/plugins/Foo/Foo.dll", "r6/scripts/Foo/foo.reds"]);
        assert!(!test(&env(&t, &info, std::path::Path::new("."))).unwrap());
    }
}
