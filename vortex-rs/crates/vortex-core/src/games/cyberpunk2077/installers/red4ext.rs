//! Port of `installer.red4ext.ts`: RED4ext plugins (DLLs) in
//! `red4ext/plugins/<name>/`.

use anyhow::{Result, bail};

use super::super::filetree::{FILETREE_ROOT, FileTree, any};
use super::super::layouts::{
    RED4EXT_CORE_RED4EXT_DLL, RED4EXT_KNOWN_NONOVERRIDABLE_DLL_DIRS,
    RED4EXT_KNOWN_NONOVERRIDABLE_DLLS, RED4EXT_MOD_CANONICAL_BASEDIR,
    RED4EXT_MOD_CANONICAL_EXTENSION,
};
use super::super::paths;
use super::super::shared::{
    Env, InstallerType, Maybe, copy_moved, copy_same, fallback_or_fail_on_unresolvable_layout,
    first_matching_layout,
};
use crate::install::Instruction;

const BASEDIR: &str = "Red4ExtLayout.Basedir";
const CANON: &str = "Red4ExtLayout.Canon";
const TOPLEVEL: &str = "Red4ExtLayout.Toplevel";
const MODNAMED: &str = "Red4ExtLayout.Modnamed";

fn is_dll(file: &str) -> bool {
    paths::extname(file) == RED4EXT_MOD_CANONICAL_EXTENSION
}

fn is_reserved_dll_dir(dir: &str) -> bool {
    RED4EXT_KNOWN_NONOVERRIDABLE_DLL_DIRS.contains(&paths::join(&[dir, "/"]).as_str())
}

fn is_reserved_dll_name(file: &str) -> bool {
    RED4EXT_KNOWN_NONOVERRIDABLE_DLLS.contains(&paths::normalize(file).as_str())
}

/// `detectRed4ExtBasedirLayout`: DLLs directly in `red4ext/plugins`.
pub(super) fn detect_basedir_layout(tree: &FileTree) -> bool {
    tree.dir_with_some_in(RED4EXT_MOD_CANONICAL_BASEDIR, is_dll)
}

/// `detectRed4ExtCanonOnlyLayout`: DLLs only in `red4ext/plugins/<name>`.
pub(super) fn detect_canon_only_layout(tree: &FileTree) -> bool {
    !detect_basedir_layout(tree)
        && !tree
            .find_direct_subdirs_with_some(RED4EXT_MOD_CANONICAL_BASEDIR, is_dll)
            .is_empty()
}

/// `red4extBasedirLayout`: moves the base folder's files into one named after the mod.
pub(super) fn basedir_layout(mod_name: &str, tree: &FileTree) -> Maybe {
    if !detect_basedir_layout(tree) {
        return Maybe::NoMatch;
    }
    let files = tree.files_under(RED4EXT_MOD_CANONICAL_BASEDIR, any);
    let modnamed = paths::join(&[RED4EXT_MOD_CANONICAL_BASEDIR, mod_name, "/"]);
    Maybe::found(
        BASEDIR,
        copy_moved(RED4EXT_MOD_CANONICAL_BASEDIR, &modnamed, &files),
    )
}

/// `red4extCanonLayout`.
pub(super) fn canon_layout(tree: &FileTree) -> Maybe {
    if !detect_canon_only_layout(tree) {
        return Maybe::NoMatch;
    }
    Maybe::found(
        CANON,
        copy_same(&tree.files_under(RED4EXT_MOD_CANONICAL_BASEDIR, any)),
    )
}

/// A DLL at the top means the whole archive is one plugin.
fn toplevel_layout(mod_name: &str, tree: &FileTree) -> Maybe {
    if !tree.dir_with_some_in(FILETREE_ROOT, is_dll) {
        return Maybe::NoMatch;
    }
    let modnamed = paths::join(&[RED4EXT_MOD_CANONICAL_BASEDIR, mod_name]);
    Maybe::found(
        TOPLEVEL,
        copy_moved(
            FILETREE_ROOT,
            &modnamed,
            &tree.files_under(FILETREE_ROOT, any),
        ),
    )
}

/// One top-level folder with DLLs is taken to be the plugin folder.
fn modnamed_toplevel_layout(tree: &FileTree) -> Maybe {
    let dirs = tree.find_direct_subdirs_with_some(FILETREE_ROOT, is_dll);
    match dirs.as_slice() {
        [] => Maybe::NoMatch,
        [dir] => Maybe::found(
            MODNAMED,
            copy_moved(
                FILETREE_ROOT,
                RED4EXT_MOD_CANONICAL_BASEDIR,
                &tree.files_under(dir, any),
            ),
        ),
        _ => Maybe::Conflict,
    }
}

pub(super) fn test(env: &Env) -> Result<bool> {
    let tree = env.tree;
    let dll_dirs = tree.find_all_subdirs_with_some(FILETREE_ROOT, is_dll);
    let toplevel_dlls = tree.files_in(FILETREE_ROOT, is_dll);

    // RED4ext itself is handled elsewhere
    if tree.path_in_tree(RED4EXT_CORE_RED4EXT_DLL) {
        return Ok(false);
    }
    if dll_dirs.is_empty() && toplevel_dlls.is_empty() {
        return Ok(false);
    }
    let dangerous = dll_dirs.iter().any(|d| is_reserved_dll_dir(d))
        || toplevel_dlls.iter().any(|f| is_reserved_dll_name(f));
    if dangerous {
        bail!("Red4Ext Mod Installation Canceled, Dangerous DLL paths!");
    }
    Ok(true)
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let (tree, name) = (env.tree, env.mod_info.name.as_str());
    let chosen = first_matching_layout(&[
        &|| basedir_layout(name, tree),
        &|| canon_layout(tree),
        &|| toplevel_layout(name, tree),
        &|| modnamed_toplevel_layout(tree),
    ]);
    match chosen {
        Maybe::NoMatch => bail!("Red4Ext installer failed to generate any instructions!"),
        Maybe::Conflict => fallback_or_fail_on_unresolvable_layout(InstallerType::Red4Ext, tree),
        Maybe::Found(found) => Ok(found.instructions),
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
            install_files(&["red4ext/plugins/Foo/Foo.dll"]),
            vec![pair(
                "red4ext/plugins/Foo/Foo.dll",
                "red4ext/plugins/Foo/Foo.dll"
            )]
        );
        assert_eq!(
            install_files(&["red4ext/plugins/Foo.dll"]),
            vec![pair(
                "red4ext/plugins/Foo.dll",
                "red4ext/plugins/Foo (V2077)/Foo.dll"
            )]
        );
        assert_eq!(
            install_files(&["Foo.dll", "Foo.toml"]),
            vec![
                pair("Foo.dll", "red4ext/plugins/Foo (V2077)/Foo.dll"),
                pair("Foo.toml", "red4ext/plugins/Foo (V2077)/Foo.toml")
            ]
        );
        assert_eq!(
            install_files(&["Bar/Bar.dll"]),
            vec![pair("Bar/Bar.dll", "red4ext/plugins/Bar/Bar.dll")]
        );
    }

    #[test]
    fn refuses_reserved_dlls_and_red4ext_itself() {
        let info = mod_info();
        let reserved = tree(&["bin/x64/version.dll"]);
        let err = test(&env(&reserved, &info, std::path::Path::new("."))).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Red4Ext Mod Installation Canceled, Dangerous DLL paths!"
        );

        let reserved_name = tree(&["coreclr.dll"]);
        assert!(test(&env(&reserved_name, &info, std::path::Path::new("."))).is_err());

        let core = tree(&["red4ext/RED4ext.dll", "red4ext/plugins/x/x.dll"]);
        assert!(!test(&env(&core, &info, std::path::Path::new("."))).unwrap());
    }
}
