//! Port of `installer.core.redscript.ts`: the Redscript compiler itself.

use anyhow::{Result, bail};

use super::super::filetree::FileTree;
use super::super::layouts::{
    DEPRECATED_REDSCRIPT_CORE_REQUIRED_FILES, REDSCRIPT_CORE_REQUIRED_FILES,
};
use super::super::shared::{
    Env, InstallDecision, InstallerType, Maybe, all_files, copy_same, first_matching_layout,
    install_or_cancel,
};
use crate::install::Instruction;

const ME: InstallerType = InstallerType::CoreRedscript;

const ONLY_VALID: &str = "CoreRedscriptLayout.OnlyValid";
const DEPRECATED: &str = "CoreRedscriptLayout.Deprecated";

fn has_all(tree: &FileTree, required: &[&str]) -> bool {
    required.iter().all(|file| tree.path_in_tree(file))
}

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(has_all(env.tree, REDSCRIPT_CORE_REQUIRED_FILES)
        || has_all(env.tree, DEPRECATED_REDSCRIPT_CORE_REQUIRED_FILES))
}

fn layout(tree: &FileTree, kind: &'static str, required: &[&str]) -> Maybe {
    if !has_all(tree, required) {
        return Maybe::NoMatch;
    }
    Maybe::found(kind, copy_same(&all_files(tree)))
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let selected = first_matching_layout(&[
        &|| layout(env.tree, ONLY_VALID, REDSCRIPT_CORE_REQUIRED_FILES),
        &|| {
            layout(
                env.tree,
                DEPRECATED,
                DEPRECATED_REDSCRIPT_CORE_REQUIRED_FILES,
            )
        },
    ]);
    let Maybe::Found(selected) = selected else {
        bail!("Didn't Find Expected Core Redscript Installation!");
    };
    if selected.kind == DEPRECATED {
        // TODO(prompt): "This looks like an old version of Core Redscript !" (promptUserToInstallOrCancelOnDeprecatedCoreMod)
        if install_or_cancel(ME, "This looks like an old version of Core Redscript !")
            == InstallDecision::Cancel
        {
            bail!("{ME}: user chose to cancel installing deprecated version");
        }
    }
    Ok(selected.instructions)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, tree};
    use super::*;

    #[test]
    fn installs_current_and_deprecated_layouts() {
        let info = mod_info();
        let current = tree(&[
            "engine/config/base/scripts.ini",
            "engine/tools/scc.exe",
            "r6/config/cybercmd/scc.toml",
            "r6/scripts/.keep.txt",
        ]);
        let e = env(&current, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(copies(&install(&e).unwrap()).len(), 4);

        let old = tree(&[
            "engine/config/base/scripts.ini",
            "engine/tools/scc.exe",
            "r6/scripts/redscript.toml",
        ]);
        let e = env(&old, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(copies(&install(&e).unwrap()).len(), 3);

        let partial = tree(&["engine/tools/scc.exe"]);
        let e = env(&partial, &info, std::path::Path::new("."));
        assert!(!test(&e).unwrap());
        assert_eq!(
            install(&e).unwrap_err().to_string(),
            "Didn't Find Expected Core Redscript Installation!"
        );
    }
}
