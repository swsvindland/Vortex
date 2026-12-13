//! Port of `installer.tweak-xl.ts`: TweakXL tweaks in `r6/tweaks/`.

use anyhow::Result;

use super::super::filetree::FileTree;
use super::super::layouts::{
    TWEAK_XL_MOD_CANONICAL_EXTENSIONS, TWEAK_XL_MOD_CANONICAL_PATH_PREFIX,
};
use super::super::paths;
use super::super::shared::{
    Env, InstallerType, copy_same, fallback_or_fail_on_unresolvable_layout,
};
use crate::install::Instruction;

fn is_tweak(file: &str) -> bool {
    TWEAK_XL_MOD_CANONICAL_EXTENSIONS.contains(&paths::extname(file))
}

/// Anything in `r6/tweaks/` is ours to deal with.
pub(super) fn detect_canon_layout(tree: &FileTree) -> bool {
    tree.path_in_tree(TWEAK_XL_MOD_CANONICAL_PATH_PREFIX)
}

/// `tweakXLAllowedInMultiInstructions` (empty when nothing matches).
pub(super) fn canon_instructions(tree: &FileTree) -> Vec<Instruction> {
    copy_same(&tree.files_under(TWEAK_XL_MOD_CANONICAL_PATH_PREFIX, is_tweak))
}

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(detect_canon_layout(env.tree))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let instructions = canon_instructions(env.tree);
    if instructions.is_empty() {
        return fallback_or_fail_on_unresolvable_layout(InstallerType::TweakXl, env.tree);
    }
    Ok(instructions)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree};
    use super::*;

    #[test]
    fn installs_yaml_tweaks() {
        let info = mod_info();
        let t = tree(&["r6/tweaks/Foo.yaml", "r6/tweaks/Foo/more.yml"]);
        let e = env(&t, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![
                pair("r6/tweaks/Foo.yaml", "r6/tweaks/Foo.yaml"),
                pair("r6/tweaks/Foo/more.yml", "r6/tweaks/Foo/more.yml")
            ]
        );

        // Nothing usable: the fallback default installs everything as-is.
        let odd = tree(&["r6/tweaks/Foo.txt"]);
        let e = env(&odd, &info, std::path::Path::new("."));
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![pair("r6/tweaks/Foo.txt", "r6/tweaks/Foo.txt")]
        );
    }
}
