//! The ordered list of sub-installers from `installers.ts` (`installers`
//! array). Upstream tags them with priorities from 31 up, in array order,
//! and the first whose test passes installs the mod.

mod amm;
mod archive;
mod asi;
mod audioware;
mod cet;
mod config_json;
mod config_xml;
mod core_cybercat;
mod core_cyberscript;
mod core_frameworks;
mod core_red4ext;
mod core_redscript;
mod deprecated;
pub(crate) mod extra_files;
pub(crate) mod fallback;
mod ini;
mod multitype;
mod preset;
mod red4ext;
mod redmod;
mod redscript;
mod tweak_xl;

use anyhow::Result;

use super::shared::{Env, InstallerType};
use crate::install::Instruction;

/// Upstream `PRIORITY_FOR_PIPELINE_INSTALLER`: "Fomod is 20. Leave a couple
/// slots if someone wants in before us".
pub(crate) const PRIORITY_FOR_PIPELINE_INSTALLER: i32 = 30;
/// Upstream `PRIORITY_STARTING_NUMBER`: the first sub-installer's priority.
pub(crate) const PRIORITY_STARTING_NUMBER: i32 = PRIORITY_FOR_PIPELINE_INSTALLER + 1;

/// One entry of the pipeline. An `Err` from either function is upstream's
/// promise rejection and cancels the whole install with that message.
pub(crate) struct SubInstaller {
    pub kind: InstallerType,
    pub test: fn(&Env) -> Result<bool>,
    pub install: fn(&Env) -> Result<Vec<Instruction>>,
}

/// `installers`, in upstream order (= priority order).
#[rustfmt::skip]
pub(crate) const PIPELINE: &[SubInstaller] = &[
    SubInstaller { kind: InstallerType::CoreCet, test: core_frameworks::test_cet, install: core_frameworks::install_copy_all },
    SubInstaller { kind: InstallerType::CoreRedscript, test: core_redscript::test, install: core_redscript::install },
    SubInstaller { kind: InstallerType::CoreRed4ext, test: core_red4ext::test, install: core_red4ext::install },
    SubInstaller { kind: InstallerType::CoreCsvMerge, test: deprecated::test_csvmerge, install: deprecated::not_installable },
    SubInstaller { kind: InstallerType::CoreWolvenKit, test: deprecated::test_wolvenkit_cli, install: deprecated::not_installable },
    SubInstaller { kind: InstallerType::CoreAudioware, test: core_frameworks::test_audioware, install: core_frameworks::install_audioware },
    SubInstaller { kind: InstallerType::CoreTweakXl, test: core_frameworks::test_tweak_xl, install: core_frameworks::install_tweak_xl },
    SubInstaller { kind: InstallerType::CoreArchiveXl, test: core_frameworks::test_archive_xl, install: core_frameworks::install_copy_all },
    SubInstaller { kind: InstallerType::CoreInputLoader, test: core_frameworks::test_input_loader, install: core_frameworks::install_input_loader },
    SubInstaller { kind: InstallerType::CoreModSettings, test: core_frameworks::test_mod_settings, install: core_frameworks::install_copy_all },
    SubInstaller { kind: InstallerType::CoreCyberCat, test: core_cybercat::test, install: core_cybercat::install },
    SubInstaller { kind: InstallerType::CoreAmm, test: core_frameworks::test_amm, install: core_frameworks::install_copy_all },
    SubInstaller { kind: InstallerType::CoreCyberScript, test: core_cyberscript::test, install: core_cyberscript::install },
    SubInstaller { kind: InstallerType::Asi, test: asi::test, install: asi::install },
    SubInstaller { kind: InstallerType::MultiType, test: multitype::test, install: multitype::install },
    SubInstaller { kind: InstallerType::Red4Ext, test: red4ext::test, install: red4ext::install },
    SubInstaller { kind: InstallerType::Redmod, test: redmod::test, install: redmod::install },
    SubInstaller { kind: InstallerType::Amm, test: amm::test, install: amm::install },
    SubInstaller { kind: InstallerType::Cet, test: cet::test, install: cet::install },
    SubInstaller { kind: InstallerType::Redscript, test: redscript::test, install: redscript::install },
    SubInstaller { kind: InstallerType::Audioware, test: audioware::test, install: audioware::install },
    SubInstaller { kind: InstallerType::TweakXl, test: tweak_xl::test, install: tweak_xl::install },
    SubInstaller { kind: InstallerType::Ini, test: ini::test, install: ini::install },
    SubInstaller { kind: InstallerType::ConfigJson, test: config_json::test, install: config_json::install },
    SubInstaller { kind: InstallerType::ConfigXml, test: config_xml::test, install: config_xml::install },
    SubInstaller { kind: InstallerType::Preset, test: preset::test, install: preset::install },
    SubInstaller { kind: InstallerType::Archive, test: archive::test, install: archive::install },
    SubInstaller { kind: InstallerType::Fallback, test: fallback::test, install: fallback::install },
];

/// Priority upstream gives a sub-installer (31 for the first).
pub(crate) fn priority_of(kind: InstallerType) -> Option<i32> {
    PIPELINE
        .iter()
        .position(|installer| installer.kind == kind)
        .map(|index| PRIORITY_STARTING_NUMBER + index as i32)
}

#[cfg(test)]
pub(crate) mod test_support {
    //! Builds an [`Env`] over a synthetic file list for the installer tests.

    use std::path::{Path, PathBuf};

    use super::super::filetree::FileTree;
    use super::super::shared::{Env, ModInfo};
    use crate::install::Instruction;

    pub(crate) fn mod_info() -> ModInfo {
        ModInfo {
            name: "Foo (V2077)".into(),
            id: "Foo (V2077)".into(),
            version: "0.0.1-V2077".into(),
        }
    }

    /// Every directory of `files` is added too, as Vortex lists them.
    pub(crate) fn tree(files: &[&str]) -> FileTree {
        let mut all: Vec<String> = Vec::new();
        for file in files {
            let mut prefix = String::new();
            let parts: Vec<&str> = file.split('/').collect();
            for part in &parts[..parts.len() - 1] {
                prefix.push_str(part);
                prefix.push('/');
                if !all.contains(&prefix) {
                    all.push(prefix.clone());
                }
            }
            all.push((*file).to_string());
        }
        FileTree::from_paths(&all)
    }

    pub(crate) fn env<'a>(tree: &'a FileTree, info: &'a ModInfo, dir: &Path) -> Env<'a> {
        Env {
            tree,
            mod_info: info,
            source_dir: PathBuf::from(dir),
            prompt: None,
        }
    }

    /// Writes `files` (path, content) under `dir`.
    pub(crate) fn write_files(dir: &Path, files: &[(&str, &str)]) {
        for (path, content) in files {
            let on_disk = dir.join(path);
            std::fs::create_dir_all(on_disk.parent().unwrap()).unwrap();
            std::fs::write(on_disk, content).unwrap();
        }
    }

    /// `(source, destination)` of every copy.
    pub(crate) fn copies(instructions: &[Instruction]) -> Vec<(String, String)> {
        instructions
            .iter()
            .filter_map(|i| match i {
                Instruction::Copy {
                    source,
                    destination,
                } => Some((source.clone(), destination.clone())),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn pair(source: &str, destination: &str) -> (String, String) {
        (source.to_string(), destination.to_string())
    }
}
