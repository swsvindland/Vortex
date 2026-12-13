//! Port of `installer.cet.ts`: Cyber Engine Tweaks mods in
//! `bin/x64/plugins/cyber_engine_tweaks/mods/<name>/init.lua`.

use anyhow::{Result, bail};

use super::super::filetree::{FileTree, any};
use super::super::layouts::{CET_MOD_CANONICAL_INIT_FILE, CET_MOD_CANONICAL_PATH_PREFIX};
use super::super::paths;
use super::super::shared::{Env, Maybe, copy_same};
use crate::install::Instruction;

pub(super) const CANON: &str = "CetLayout.Canon";

fn is_init_lua(file: &str) -> bool {
    paths::basename(file) == CET_MOD_CANONICAL_INIT_FILE
}

/// `detectCetCanonLayout`: one mod folder with an `init.lua` is enough.
pub(super) fn detect_canon_layout(tree: &FileTree) -> bool {
    !tree
        .find_direct_subdirs_with_some(CET_MOD_CANONICAL_PATH_PREFIX, is_init_lua)
        .is_empty()
}

/// `cetLazyLayout`: everything under the CET mods folder.
pub(super) fn lazy_layout(tree: &FileTree) -> Maybe {
    let files = tree.files_under(CET_MOD_CANONICAL_PATH_PREFIX, any);
    if files.is_empty() {
        return Maybe::NoMatch;
    }
    Maybe::found(CANON, copy_same(&files))
}

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(detect_canon_layout(env.tree))
}

/// Upstream `allCanonicalCetFiles`, which amounts to every file under the CET mods folder.
pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let files = env.tree.files_under(CET_MOD_CANONICAL_PATH_PREFIX, any);
    if files.is_empty() {
        bail!("CET install but no CET files, should never get here");
    }
    Ok(copy_same(&files))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, tree};
    use super::*;

    #[test]
    fn installs_cet_mod_folders() {
        let info = mod_info();
        let files = tree(&[
            "bin/x64/plugins/cyber_engine_tweaks/mods/Foo/init.lua",
            "bin/x64/plugins/cyber_engine_tweaks/mods/Foo/modules/util.lua",
        ]);
        let e = env(&files, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(copies(&install(&e).unwrap()).len(), 2);

        let no_init = tree(&["bin/x64/plugins/cyber_engine_tweaks/mods/Foo/main.lua"]);
        assert!(!test(&env(&no_init, &info, std::path::Path::new("."))).unwrap());
    }
}
