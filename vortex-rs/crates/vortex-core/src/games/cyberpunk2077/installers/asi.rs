//! Port of `installer.asi.ts`: ASI plugins in `bin/x64/plugins`.

use anyhow::{Result, bail};

use super::super::filetree::{FileTree, any};
use super::super::layouts::{ASI_MOD_EXT, ASI_MOD_PATH};
use super::super::paths;
use super::super::shared::{Env, copy_same};
use crate::install::Instruction;

fn is_asi(file: &str) -> bool {
    paths::extname(file) == ASI_MOD_EXT
}

fn detect_canon_layout(tree: &FileTree) -> bool {
    tree.dir_with_some_in(ASI_MOD_PATH, is_asi)
}

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(detect_canon_layout(env.tree))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let files = env.tree.files_under(ASI_MOD_PATH, any);
    if !detect_canon_layout(env.tree) || files.is_empty() {
        bail!("ASI installer failed to generate instructions");
    }
    let instructions = copy_same(&files);
    if instructions.len() != env.tree.file_count() {
        bail!("Too many files in ASI Mod! {}", instructions.len());
    }
    Ok(instructions)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree};
    use super::*;

    #[test]
    fn installs_asi_plugins_and_rejects_extra_files() {
        let info = mod_info();
        let files = tree(&["bin/x64/plugins/Foo.asi", "bin/x64/plugins/Foo/config.ini"]);
        let e = env(&files, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![
                pair("bin/x64/plugins/Foo.asi", "bin/x64/plugins/Foo.asi"),
                pair(
                    "bin/x64/plugins/Foo/config.ini",
                    "bin/x64/plugins/Foo/config.ini"
                )
            ]
        );

        let extra = tree(&["bin/x64/plugins/Foo.asi", "archive/pc/mod/Foo.archive"]);
        let e = env(&extra, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(
            install(&e).unwrap_err().to_string(),
            "Too many files in ASI Mod! 1"
        );
    }
}
