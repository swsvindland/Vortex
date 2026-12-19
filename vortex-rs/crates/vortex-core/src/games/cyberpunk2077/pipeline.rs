//! Port of `installers.ts`: the one installer the extension registers with
//! Vortex ("V2077 Installer Pipeline", priority 30), which
//!
//! 1. unwraps a "giftwrapped" mod (a single top-level folder around the
//!    game's own folders),
//! 2. runs the first sub-installer whose test passes (see [`super::installers`]),
//! 3. moves extra files (readmes, images) aside when the sub-installer left
//!    files out, and falls back to installing everything as-is when files
//!    are still unaccounted for,
//! 4. puts the wrapper folder back in front of every source path.
//!
//! A sub-installer's rejection becomes a fatal [`Instruction::Error`] carrying
//! upstream's message.

use std::path::PathBuf;

use anyhow::{Result, anyhow};

use super::GAME_ID;
use super::filetree::{FILETREE_ROOT, FileTree};
use super::installers::{
    PIPELINE, PRIORITY_FOR_PIPELINE_INSTALLER, extra_files, fallback, priority_of,
};
use super::layouts::KNOWN_TOPLEVEL_DIRS;
use super::paths;
use super::shared::{
    Env, InstallerType, install_name_from_archive, is_warning, mod_info_from_install_name,
    with_source_prefix,
};
use crate::install::{InstallContext, Installer, Instruction, Supported};

/// `internalPipelineInstaller`.
pub struct PipelineInstaller;

impl Installer for PipelineInstaller {
    fn id(&self) -> &str {
        InstallerType::Pipeline.as_str()
    }

    fn priority(&self) -> i32 {
        PRIORITY_FOR_PIPELINE_INSTALLER
    }

    /// Takes every Cyberpunk mod: the real test happens per sub-installer.
    fn test(&self, _files: &[String], ctx: &InstallContext) -> Result<Supported> {
        Ok(if ctx.game_id == GAME_ID {
            Supported::yes()
        } else {
            Supported::no()
        })
    }

    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        match plan(files, ctx) {
            Ok(plan) => {
                let priority =
                    priority_of(plan.installer).unwrap_or(PRIORITY_FOR_PIPELINE_INSTALLER);
                tracing::info!(
                    "{}: installed with {} (priority {priority})",
                    InstallerType::Pipeline,
                    plan.installer
                );
                Ok(plan.instructions)
            }
            Err(err) => {
                tracing::error!("{}: {err:#}", InstallerType::Pipeline);
                Ok(vec![Instruction::Error {
                    message: format!("{err:#}"),
                    fatal: true,
                }])
            }
        }
    }
}

/// What the pipeline decided for a mod.
#[derive(Debug)]
pub(crate) struct Plan {
    /// The sub-installer whose instructions are used.
    pub installer: InstallerType,
    pub instructions: Vec<Instruction>,
}

/// `detectGiftwrapLayout`: exactly one top-level folder, holding at least one
/// of the game's top-level folders. Returns that folder's name.
fn giftwrap_dir(tree: &FileTree) -> Option<String> {
    let toplevel = tree.subdir_names_in(FILETREE_ROOT);
    let [wrapper] = toplevel.as_slice() else {
        return None;
    };
    let wraps_game_dirs = tree
        .subdir_names_in(wrapper)
        .iter()
        .any(|name| paths::path_in(KNOWN_TOPLEVEL_DIRS, name));
    wraps_game_dirs.then(|| wrapper.clone())
}

/// `wrapInstall` + `installUsingPipelineOfInstallers`.
pub(crate) fn plan(files: &[String], ctx: &InstallContext) -> Result<Plan> {
    let full = FileTree::from_paths(files);
    let wrapper = giftwrap_dir(&full);
    let tree = match &wrapper {
        Some(dir) => {
            tracing::info!("Mod was giftwrapped, unwrapped it for install.");
            full.subtree_from(dir)
        }
        None => full,
    };

    let install_name = if ctx.archive_name.is_empty() {
        ctx.mod_name.to_string()
    } else {
        install_name_from_archive(ctx.archive_name)
    };
    let mod_info = mod_info_from_install_name(&install_name);
    let source_dir: PathBuf = match &wrapper {
        Some(dir) => ctx.extracted.join(dir),
        None => ctx.extracted.to_path_buf(),
    };
    let env = Env {
        tree: &tree,
        mod_info: &mod_info,
        source_dir,
        prompt: ctx.prompt,
    };

    let mut selected = None;
    for candidate in PIPELINE {
        if (candidate.test)(&env)? {
            selected = Some(candidate);
            break;
        }
    }
    let selected = selected.ok_or_else(|| {
        anyhow!(
            "{}: no installer matched this mod (this should never happen!)",
            InstallerType::Pipeline
        )
    })?;
    tracing::info!("{}: using {}", InstallerType::Pipeline, selected.kind);

    // Warnings stand for upstream's dialogs, so they don't count as files.
    let (warnings, mut instructions): (Vec<Instruction>, Vec<Instruction>) =
        (selected.install)(&env)?.into_iter().partition(is_warning);
    let mut installer = selected.kind;

    let file_count = tree.file_count();
    if instructions.len() < file_count {
        let extra = extra_files::instructions(&mod_info.name, &tree);
        if !extra.is_empty() {
            tracing::info!(
                "{}: moved extra files to the mod's extra files folder",
                InstallerType::SpecialExtraFiles
            );
        }
        instructions.extend(extra);
    }
    if instructions.len() < file_count {
        tracing::error!(
            "There are fewer instructions than source files, meaning we're missing files. Reverting to Fallback!"
        );
        instructions = fallback::install(&env)?;
        installer = InstallerType::Fallback;
    }
    instructions.extend(warnings);

    if let Some(dir) = &wrapper {
        instructions = instructions
            .into_iter()
            .map(|i| with_source_prefix(i, dir))
            .collect();
    }
    Ok(Plan {
        installer,
        instructions,
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::installers::test_support::write_files;
    use super::*;

    fn context<'a>(extracted: &'a Path, archive_name: &'a str) -> InstallContext<'a> {
        InstallContext {
            game_id: GAME_ID,
            game_dir: Path::new("C:/Games/Cyberpunk 2077"),
            extracted,
            archive_name,
            mod_name: "Foo",
            choices: None,
            unattended: true,
            prompt: None,
        }
    }

    /// File list as Vortex builds it: every directory too.
    fn listing(files: &[&str]) -> Vec<String> {
        let mut all: Vec<String> = Vec::new();
        for file in files {
            let parts: Vec<&str> = file.split('/').collect();
            for depth in 1..parts.len() {
                let dir = format!("{}/", parts[..depth].join("/"));
                if !all.contains(&dir) {
                    all.push(dir);
                }
            }
            all.push((*file).to_string());
        }
        all
    }

    fn selected(files: &[&str]) -> InstallerType {
        let dir = tempfile::tempdir().unwrap();
        plan(
            &listing(files),
            &context(dir.path(), "Foo-123-1-0-1700000000.zip"),
        )
        .unwrap()
        .installer
    }

    fn copies(instructions: &[Instruction]) -> Vec<(String, String)> {
        super::super::installers::test_support::copies(instructions)
    }

    #[test]
    fn picks_the_right_installer_for_typical_layouts() {
        use InstallerType::*;
        assert_eq!(selected(&["archive/pc/mod/Foo.archive"]), Archive);
        assert_eq!(
            selected(&["bin/x64/plugins/cyber_engine_tweaks/mods/Foo/init.lua"]),
            Cet
        );
        assert_eq!(selected(&["r6/scripts/Foo/foo.reds"]), Redscript);
        assert_eq!(selected(&["red4ext/plugins/Foo/Foo.dll"]), Red4Ext);
        assert_eq!(selected(&["r6/tweaks/Foo.yaml"]), TweakXl);
        assert_eq!(selected(&["Foo.archive"]), Archive);
        assert_eq!(selected(&["Foo.archive.xl"]), Fallback);
        assert_eq!(selected(&["Foo/archive/pc/mod/Foo.archive"]), Archive);
        assert_eq!(
            selected(&[
                "bin/x64/plugins/cyber_engine_tweaks.asi",
                "bin/x64/version.dll"
            ]),
            CoreCet
        );
        assert_eq!(
            selected(&[
                "bin/x64/plugins/cyber_engine_tweaks/mods/Foo/init.lua",
                "archive/pc/mod/Foo.archive"
            ]),
            MultiType
        );
    }

    #[test]
    fn picks_redmod_and_installs_it() {
        let dir = tempfile::tempdir().unwrap();
        write_files(
            dir.path(),
            &[(
                "mods/FooRedmod/info.json",
                r#"{"name":"FooRedmod","version":"1.0"}"#,
            )],
        );
        let files = listing(&[
            "mods/FooRedmod/info.json",
            "mods/FooRedmod/archives/Foo.archive",
        ]);
        let planned = plan(
            &files,
            &context(dir.path(), "FooRedmod-1-1-0-1700000000.7z"),
        )
        .unwrap();
        assert_eq!(planned.installer, InstallerType::Redmod);
        assert!(planned.instructions.contains(&Instruction::Copy {
            source: "mods/FooRedmod/archives/Foo.archive".into(),
            destination: "mods/FooRedmod/archives/Foo.archive".into(),
        }));
    }

    #[test]
    fn giftwrapped_sources_keep_their_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        let files = listing(&["Foo/archive/pc/mod/Foo.archive", "Foo/readme.md"]);
        let planned = plan(&files, &context(dir.path(), "Foo-123-1-0-1700000000.zip")).unwrap();
        assert_eq!(planned.installer, InstallerType::Archive);
        assert_eq!(
            copies(&planned.instructions),
            vec![
                (
                    "Foo/archive/pc/mod/Foo.archive".to_string(),
                    "archive/pc/mod/Foo.archive".to_string()
                ),
                (
                    "Foo/readme.md".to_string(),
                    "V2077/mod-extra-files/Foo/readme.md".to_string()
                ),
            ]
        );
    }

    #[test]
    fn extra_files_and_fallback_fill_gaps() {
        let dir = tempfile::tempdir().unwrap();
        // The canon archive layout leaves `notes.txt` out: extra files pick it up.
        let files = listing(&["archive/pc/mod/Foo.archive", "notes.txt"]);
        let planned = plan(&files, &context(dir.path(), "Foo.zip")).unwrap();
        assert!(copies(&planned.instructions).contains(&(
            "notes.txt".into(),
            "V2077/mod-extra-files/Foo (V2077)/notes.txt".into()
        )));

        // An archive mod with an unknown file nobody claims: fallback copies everything as-is.
        let files = listing(&["archive/pc/mod/Foo.archive", "Foo.bin"]);
        let planned = plan(&files, &context(dir.path(), "Foo.zip")).unwrap();
        assert_eq!(planned.installer, InstallerType::Fallback);
        assert!(copies(&planned.instructions).contains(&("Foo.bin".into(), "Foo.bin".into())));
    }

    #[test]
    fn rejections_become_fatal_errors() {
        let dir = tempfile::tempdir().unwrap();
        let files = listing(&["bin/x64/winmm.dll", "bin/x64/version.dll"]);
        let instructions = PipelineInstaller
            .install(&files, &context(dir.path(), "x.zip"))
            .unwrap();
        assert_eq!(
            instructions,
            vec![Instruction::Error {
                message: "Red4Ext Mod Installation Canceled, Dangerous DLL paths!".into(),
                fatal: true
            }]
        );
    }

    #[test]
    fn only_for_cyberpunk_and_ahead_of_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = context(dir.path(), "x.zip");
        assert!(PipelineInstaller.test(&[], &ctx).unwrap().supported);
        ctx.game_id = "skyrimse";
        assert!(!PipelineInstaller.test(&[], &ctx).unwrap().supported);
        assert_eq!(PipelineInstaller.priority(), 30);
        assert_eq!(priority_of(InstallerType::CoreCet), Some(31));
        assert_eq!(priority_of(InstallerType::Archive), Some(57));
        assert_eq!(priority_of(InstallerType::Fallback), Some(58));
    }
}
