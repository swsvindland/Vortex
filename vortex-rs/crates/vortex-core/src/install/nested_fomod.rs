//! Port of `installer_nested_fomod`: a mod packed as a `.fomod` archive
//! inside another archive. The installer only asks for the nested archive
//! to be installed in the mod's place ([`Instruction::Submodule`]); the
//! pipeline extracts it and runs the installer that fits it (usually the
//! FOMOD one), with the same choices.

use std::sync::Arc;

use anyhow::{Context, Result};

use super::{InstallContext, Installer, Instruction, Supported, paths};

/// Upstream `nested_fomod`, priority 0: before every other installer, so an
/// archive with a `.fomod` anywhere in it installs only that.
pub struct NestedFomodInstaller;

impl NestedFomodInstaller {
    #[allow(clippy::new_ret_no_self)]
    pub fn new() -> Arc<dyn Installer> {
        Arc::new(NestedFomodInstaller)
    }
}

/// The first file with the extension `.fomod`, matched as upstream's
/// `path.extname(file) === ".fomod"` (case-sensitive).
fn nested(files: &[String]) -> Option<&String> {
    files.iter().find(|f| !paths::is_dir(f) && f.ends_with(".fomod") && paths::file_name(f) != ".fomod")
}

impl Installer for NestedFomodInstaller {
    fn id(&self) -> &str {
        "nested_fomod"
    }

    fn priority(&self) -> i32 {
        0
    }

    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(match nested(files) {
            Some(fomod) => Supported { supported: true, required_files: vec![fomod.clone()] },
            None => Supported::no(),
        })
    }

    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let fomod = nested(files).context("the archive has no .fomod")?;
        tracing::debug!(mod_name = ctx.mod_name, nested = fomod, "install nested");
        Ok(vec![Instruction::Submodule { key: fomod.clone(), path: fomod.clone() }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_nested_fomod() {
        let files = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(nested(&files(&["readme.txt", "inner/My Mod.fomod"])).map(String::as_str), Some("inner/My Mod.fomod"));
        // Upstream compares the extension as it is.
        assert_eq!(nested(&files(&["My Mod.FOMOD", "fomod/", "fomod/ModuleConfig.xml"])), None);
        // A folder named like one isn't an archive.
        assert_eq!(nested(&files(&["x.fomod/", "x.fomod/a.esp"])), None);
    }
}
