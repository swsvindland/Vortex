//! Port of `installer.core.red4ext.ts`: the RED4ext loader itself.

use anyhow::{Result, bail};

use super::super::dialogs::on_deprecated_core_mod;
use super::super::filetree::FileTree;
use super::super::layouts::{
    CORE_RED4EXT_GENERATED_DIRS, DEPRECATED_RED4EXT_CORE_REQUIRED_FILES,
    RED4EXT_CORE_ONE_NINE_REQUIRED_FILES, RED4EXT_CORE_ONE_SEVEN_REQUIRED_FILES,
};
use super::super::shared::{
    Env, InstallDecision, InstallerType, Maybe, all_files, copy_same, destination_of,
    first_matching_layout, mkdirs,
};
use crate::install::Instruction;

const ME: InstallerType = InstallerType::CoreRed4ext;

const ONE_NINE: &str = "CoreRed4extLayout.OneNine";
const ONE_SEVEN: &str = "CoreRed4extLayout.OneSeven";
const DEPRECATED: &str = "CoreRed4extLayout.Deprecated";

fn has_all(tree: &FileTree, required: &[&str]) -> bool {
    required.iter().all(|file| tree.path_in_tree(file))
}

pub(super) fn test(env: &Env) -> Result<bool> {
    Ok(has_all(env.tree, RED4EXT_CORE_ONE_NINE_REQUIRED_FILES)
        || has_all(env.tree, RED4EXT_CORE_ONE_SEVEN_REQUIRED_FILES)
        || has_all(env.tree, DEPRECATED_RED4EXT_CORE_REQUIRED_FILES))
}

fn layout(tree: &FileTree, kind: &'static str, required: &[&str]) -> Maybe {
    if !has_all(tree, required) {
        return Maybe::NoMatch;
    }
    let mut instructions = copy_same(&all_files(tree));
    instructions.extend(mkdirs(CORE_RED4EXT_GENERATED_DIRS));
    Maybe::found(kind, instructions)
}

pub(super) fn install(env: &Env) -> Result<Vec<Instruction>> {
    let selected = first_matching_layout(&[
        &|| layout(env.tree, ONE_NINE, RED4EXT_CORE_ONE_NINE_REQUIRED_FILES),
        &|| layout(env.tree, ONE_SEVEN, RED4EXT_CORE_ONE_SEVEN_REQUIRED_FILES),
        &|| layout(env.tree, DEPRECATED, DEPRECATED_RED4EXT_CORE_REQUIRED_FILES),
    ]);
    let Maybe::Found(selected) = selected else {
        // Upstream resolves with no instructions here; the pipeline's
        // file count check then hands the mod to the fallback installer.
        tracing::error!("{ME}: Didn't Find Expected Core RED4ext Installation!");
        return Ok(Vec::new());
    };
    if selected.kind == DEPRECATED {
        // Upstream re-checks the destinations, which always hold the deprecated files here.
        let destinations: Vec<String> =
            selected.instructions.iter().filter_map(destination_of).map(String::from).collect();
        if on_deprecated_core_mod(env, ME, &destinations) == InstallDecision::Cancel {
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
    fn installs_red4ext_and_makes_the_plugin_dir() {
        let info = mod_info();
        let files = tree(&[
            "bin/x64/winmm.dll",
            "red4ext/LICENSE.txt",
            "red4ext/THIRD_PARTY_LICENSES.txt",
            "red4ext/RED4ext.dll",
        ]);
        let e = env(&files, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        let instructions = install(&e).unwrap();
        assert_eq!(copies(&instructions).len(), 4);
        assert_eq!(
            instructions.last(),
            Some(&Instruction::MkDir {
                destination: "red4ext/plugins".into()
            })
        );

        let deprecated = tree(&[
            "bin/x64/powrprof.dll",
            "red4ext/LICENSE.txt",
            "red4ext/RED4ext.dll",
        ]);
        let e = env(&deprecated, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(copies(&install(&e).unwrap()).len(), 3);

        let none = tree(&["red4ext/RED4ext.dll"]);
        let e = env(&none, &info, std::path::Path::new("."));
        assert!(!test(&e).unwrap());
        assert!(install(&e).unwrap().is_empty());
    }
}
