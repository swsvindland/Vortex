//! Port of `installer.audioware.ts`: Audioware sound mods in `r6/audioware/`.

use anyhow::Result;

use super::super::filetree::FileTree;
use super::super::layouts::{
    AUDIOWARE_MOD_CANONICAL_EXTENSIONS, AUDIOWARE_MOD_CANONICAL_PATH_PREFIX,
};
use super::super::paths;
use super::super::shared::{
    Env, InstallerType, copy_same, fallback_or_fail_on_unresolvable_layout,
};
use crate::install::Instruction;

fn is_audioware_file(file: &str) -> bool {
    AUDIOWARE_MOD_CANONICAL_EXTENSIONS.contains(&paths::extname(file))
}

/// Anything in `r6/audioware/` is ours to deal with.
pub(super) fn detect_canon_layout(tree: &FileTree) -> bool {
    tree.path_in_tree(AUDIOWARE_MOD_CANONICAL_PATH_PREFIX)
}

/// `audiowareAllowedInMultiInstructions` (empty when nothing matches).
pub(super) fn canon_instructions(tree: &FileTree) -> Vec<Instruction> {
    copy_same(&tree.files_under(AUDIOWARE_MOD_CANONICAL_PATH_PREFIX, is_audioware_file))
}

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(detect_canon_layout(env.tree))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let instructions = canon_instructions(env.tree);
    if instructions.is_empty() {
        return fallback_or_fail_on_unresolvable_layout(InstallerType::Audioware, env.tree);
    }
    Ok(instructions)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree};
    use super::*;

    #[test]
    fn installs_audio_and_manifests() {
        let info = mod_info();
        let t = tree(&[
            "r6/audioware/Foo/Foo.yml",
            "r6/audioware/Foo/a.wav",
            "r6/audioware/Foo/notes.doc",
        ]);
        let e = env(&t, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![
                pair("r6/audioware/Foo/Foo.yml", "r6/audioware/Foo/Foo.yml"),
                pair("r6/audioware/Foo/a.wav", "r6/audioware/Foo/a.wav")
            ]
        );
    }
}
