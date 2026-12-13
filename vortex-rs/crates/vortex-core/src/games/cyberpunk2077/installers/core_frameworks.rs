//! Core frameworks recognised by one identifying file and installed as-is.
//! Ports `installer.core.ts` (CET), `installer.core-audioware.ts`,
//! `installer.core-tweak-xl.ts`, `installer.core-archive-xl.ts`,
//! `installer.core.inputloader.ts`, `installer.core.modsettings.ts` and
//! `installer.core.amm.ts`.

use anyhow::Result;

use super::super::layouts::{
    AMM_CORE_IDENTIFIER, ARCHIVE_XL_CORE_IDENTIFIER, AUDIOWARE_CORE_IDENTIFIER,
    AUDIOWARE_MOD_CANONICAL_PATH_PREFIX, CONFIG_XML_MOD_MERGEABLE_BASEDIR,
    INPUT_LOADER_CORE_IDENTIFIER, MOD_SETTINGS_CORE_IDENTIFIER, TWEAK_XL_CORE_IDENTIFIER,
    TWEAK_XL_MOD_CANONICAL_PATH_PREFIX,
};
use super::super::shared::{Env, copy_same, mkdirs};
use crate::install::Instruction;

/// `CET_CORE_IDENTIFIERS`; upstream checks the raw source list (exact case).
const CET_CORE_IDENTIFIER: &str = "bin/x64/plugins/cyber_engine_tweaks.asi";

pub(super) fn test_cet(env: &Env) -> Result<bool> {
    Ok(env
        .tree
        .source_paths()
        .iter()
        .any(|p| p == CET_CORE_IDENTIFIER))
}

pub(super) fn test_audioware(env: &Env) -> Result<bool> {
    Ok(env.tree.path_in_tree(AUDIOWARE_CORE_IDENTIFIER))
}

pub(super) fn test_tweak_xl(env: &Env) -> Result<bool> {
    Ok(env.tree.path_in_tree(TWEAK_XL_CORE_IDENTIFIER))
}

pub(super) fn test_archive_xl(env: &Env) -> Result<bool> {
    Ok(env.tree.path_in_tree(ARCHIVE_XL_CORE_IDENTIFIER))
}

pub(super) fn test_input_loader(env: &Env) -> Result<bool> {
    Ok(env.tree.path_in_tree(INPUT_LOADER_CORE_IDENTIFIER))
}

pub(super) fn test_mod_settings(env: &Env) -> Result<bool> {
    Ok(env.tree.path_in_tree(MOD_SETTINGS_CORE_IDENTIFIER))
}

pub(super) fn test_amm(env: &Env) -> Result<bool> {
    Ok(env.tree.path_in_tree(AMM_CORE_IDENTIFIER))
}

/// Every source file where it is (CET, ArchiveXL, Mod Settings, AMM).
pub(super) fn install_copy_all(env: &Env) -> Result<Vec<Instruction>> {
    Ok(copy_same(env.tree.source_paths()))
}

/// Everything, plus the folder Audioware mods go to.
pub(super) fn install_audioware(env: &Env) -> Result<Vec<Instruction>> {
    with_dir(env, AUDIOWARE_MOD_CANONICAL_PATH_PREFIX)
}

/// Everything, plus the folder TweakXL mods go to.
pub(super) fn install_tweak_xl(env: &Env) -> Result<Vec<Instruction>> {
    with_dir(env, TWEAK_XL_MOD_CANONICAL_PATH_PREFIX)
}

/// Everything, plus the folder Input Loader mods go to.
pub(super) fn install_input_loader(env: &Env) -> Result<Vec<Instruction>> {
    with_dir(env, CONFIG_XML_MOD_MERGEABLE_BASEDIR)
}

fn with_dir(env: &Env, dir: &str) -> Result<Vec<Instruction>> {
    let mut instructions = copy_same(env.tree.source_paths());
    instructions.extend(mkdirs(&[dir]));
    Ok(instructions)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree};
    use super::*;

    #[test]
    fn cet_core_needs_the_exact_asi_path() {
        let info = mod_info();
        let files = tree(&[
            "bin/x64/plugins/cyber_engine_tweaks.asi",
            "bin/x64/plugins/cyber_engine_tweaks/fonts/a.ttf",
        ]);
        let e = env(&files, &info, std::path::Path::new("."));
        assert!(test_cet(&e).unwrap());
        assert_eq!(copies(&install_copy_all(&e).unwrap()).len(), 2);

        let lowercase = tree(&["BIN/x64/plugins/cyber_engine_tweaks.asi"]);
        assert!(!test_cet(&env(&lowercase, &info, std::path::Path::new("."))).unwrap());
    }

    #[test]
    fn tweak_xl_core_adds_the_tweaks_dir() {
        let info = mod_info();
        let files = tree(&[
            "red4ext/plugins/TweakXL/TweakXL.dll",
            "r6/scripts/TweakXL/TweakXL.reds",
        ]);
        let e = env(&files, &info, std::path::Path::new("."));
        assert!(test_tweak_xl(&e).unwrap());
        assert!(!test_archive_xl(&e).unwrap());
        let instructions = install_tweak_xl(&e).unwrap();
        assert_eq!(
            copies(&instructions),
            vec![
                pair(
                    "red4ext/plugins/TweakXL/TweakXL.dll",
                    "red4ext/plugins/TweakXL/TweakXL.dll"
                ),
                pair(
                    "r6/scripts/TweakXL/TweakXL.reds",
                    "r6/scripts/TweakXL/TweakXL.reds"
                ),
            ]
        );
        assert_eq!(
            instructions.last(),
            Some(&Instruction::MkDir {
                destination: "r6/tweaks/".into()
            })
        );
    }

    #[test]
    fn other_single_file_cores() {
        let info = mod_info();
        type Test = fn(&Env) -> Result<bool>;
        let cases: [(&str, Test); 5] = [
            ("red4ext/plugins/audioware/audioware.dll", test_audioware),
            ("red4ext/plugins/ArchiveXL/ArchiveXL.dll", test_archive_xl),
            (
                "red4ext/plugins/input_loader/input_loader.dll",
                test_input_loader,
            ),
            (
                "red4ext/plugins/mod_settings/mod_settings.dll",
                test_mod_settings,
            ),
            (
                "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/init.lua",
                test_amm,
            ),
        ];
        for (identifier, test) in cases {
            let files = tree(&[identifier]);
            assert!(
                test(&env(&files, &info, std::path::Path::new("."))).unwrap(),
                "{identifier}"
            );
        }
        let files = tree(&["red4ext/plugins/input_loader/input_loader.dll"]);
        let instructions =
            install_input_loader(&env(&files, &info, std::path::Path::new("."))).unwrap();
        assert_eq!(
            instructions.last(),
            Some(&Instruction::MkDir {
                destination: "r6/input/".into()
            })
        );
    }
}
