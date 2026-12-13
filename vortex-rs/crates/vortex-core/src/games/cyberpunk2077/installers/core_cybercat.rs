//! Port of `installer.core.cybercat.ts`: the CyberCAT save editor, moved
//! into its own `CyberCAT` folder.

use anyhow::{Result, bail};

use super::super::filetree::FILETREE_ROOT;
use super::super::layouts::{CYBERCAT_CORE_BASEDIR, CYBERCAT_CORE_REQUIRED_FILES};
use super::super::shared::{Env, copy_moved};
use crate::install::Instruction;

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(CYBERCAT_CORE_REQUIRED_FILES
        .iter()
        .any(|file| env.tree.path_in_tree(file)))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    if !CYBERCAT_CORE_REQUIRED_FILES
        .iter()
        .all(|file| env.tree.path_in_tree(file))
    {
        bail!("CyberCAT archive seems to be missing required files!");
    }
    // Upstream also tells the user the tool needs a manual step (or a
    // restart, with auto-deploy); there is no notification system yet.
    tracing::info!("CyberCAT installed; it has to be started separately from the game");
    Ok(copy_moved(
        FILETREE_ROOT,
        CYBERCAT_CORE_BASEDIR,
        env.tree.source_paths(),
    ))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree};
    use super::*;

    #[test]
    fn moves_everything_into_cybercat() {
        let info = mod_info();
        let mut files: Vec<&str> = CYBERCAT_CORE_REQUIRED_FILES.to_vec();
        files.push("Resources/strings.json");
        let full = tree(&files);
        let e = env(&full, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        let instructions = copies(&install(&e).unwrap());
        assert_eq!(instructions.len(), 9);
        assert!(instructions.contains(&pair(
            "Resources/strings.json",
            "CyberCAT/Resources/strings.json"
        )));

        let partial = tree(&["CP2077SaveEditor.exe"]);
        let e = env(&partial, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(
            install(&e).unwrap_err().to_string(),
            "CyberCAT archive seems to be missing required files!"
        );
    }
}
