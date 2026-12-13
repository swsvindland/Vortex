//! Port of `installer.core.cyberscript.ts`: the CyberScript framework.

use anyhow::{Result, bail};

use super::super::filetree::any;
use super::super::layouts::{
    CYBERSCRIPT_CORE_ASI, CYBERSCRIPT_CORE_CETBASEDIR, CYBERSCRIPT_CORE_CPSTYLING_PLUGINDIR,
    CYBERSCRIPT_CORE_REQUIRED_FILES,
};
use super::super::shared::{Env, copy_same};
use crate::install::Instruction;

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(CYBERSCRIPT_CORE_REQUIRED_FILES
        .iter()
        .any(|file| env.tree.path_in_tree(file)))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let mut files = vec![CYBERSCRIPT_CORE_ASI.to_string()];
    files.extend(env.tree.files_under(CYBERSCRIPT_CORE_CETBASEDIR, any));
    files.extend(
        env.tree
            .files_under(CYBERSCRIPT_CORE_CPSTYLING_PLUGINDIR, any),
    );

    if !CYBERSCRIPT_CORE_REQUIRED_FILES
        .iter()
        .all(|file| env.tree.path_in_tree(file))
    {
        bail!("Didn't find all required CyberScript files!");
    }
    if files.len() != env.tree.file_count() {
        bail!("Found files outside known CyberScript directories!");
    }
    Ok(copy_same(&files))
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, tree};
    use super::*;

    #[test]
    fn installs_only_known_cyberscript_dirs() {
        let info = mod_info();
        let good = tree(&[
            "bin/x64/plugins/ImmersiveRoleplayFramework.asi",
            "bin/x64/plugins/cyber_engine_tweaks/mods/quest_mod/init.lua",
            "bin/x64/plugins/cyber_engine_tweaks/mods/quest_mod/data/x.json",
            "bin/x64/plugins/cyber_engine_tweaks/mods/CPStyling/init.lua",
        ]);
        let e = env(&good, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(copies(&install(&e).unwrap()).len(), 4);

        let extra = tree(&[
            "bin/x64/plugins/ImmersiveRoleplayFramework.asi",
            "bin/x64/plugins/cyber_engine_tweaks/mods/quest_mod/init.lua",
            "readme.md",
        ]);
        let e = env(&extra, &info, std::path::Path::new("."));
        assert_eq!(
            install(&e).unwrap_err().to_string(),
            "Found files outside known CyberScript directories!"
        );

        let missing = tree(&["bin/x64/plugins/cyber_engine_tweaks/mods/quest_mod/init.lua"]);
        let e = env(&missing, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(
            install(&e).unwrap_err().to_string(),
            "Didn't find all required CyberScript files!"
        );
    }
}
