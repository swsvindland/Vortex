//! Port of `installer.special.extrafiles.ts`: readmes, images and the like
//! outside the folders the game uses go to `V2077/mod-extra-files/<mod>/`.

use super::super::filetree::{FILETREE_ROOT, FileTree};
use super::super::layouts::{
    MODS_EXTRA_BASEDIR, MODS_EXTRA_FILETYPES_ALLOWED_IN_ANY_MOD, is_known_toplevel_dir,
};
use super::super::paths;
use super::super::shared::copy_moved;
use crate::install::Instruction;

fn is_extra_file(file: &str) -> bool {
    MODS_EXTRA_FILETYPES_ALLOWED_IN_ANY_MOD.contains(&paths::extname(file))
}

/// `extraFilesAllowedInOtherModTypesInstructions` (empty when there are none).
pub(crate) fn instructions(mod_name: &str, tree: &FileTree) -> Vec<Instruction> {
    let extra = tree
        .pruned_tree_from(is_known_toplevel_dir)
        .files_under(FILETREE_ROOT, is_extra_file);
    if extra.is_empty() {
        return Vec::new();
    }
    let dir_for_mod = paths::join(&[MODS_EXTRA_BASEDIR, mod_name]);
    copy_moved(FILETREE_ROOT, &dir_for_mod, &extra)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, pair, tree};
    use super::*;

    #[test]
    fn moves_docs_outside_game_folders() {
        let t = tree(&[
            "readme.md",
            "Docs/shot.png",
            "r6/scripts/Foo/notes.txt",
            "Foo.archive",
        ]);
        assert_eq!(
            copies(&instructions("Foo", &t)),
            vec![
                pair("readme.md", "V2077/mod-extra-files/Foo/readme.md"),
                pair("Docs/shot.png", "V2077/mod-extra-files/Foo/Docs/shot.png"),
            ]
        );
    }
}
