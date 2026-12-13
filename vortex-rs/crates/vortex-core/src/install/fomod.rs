//! FOMOD (XmlScript ModuleConfig.xml) installer with collection choice replay.
//! PLACEHOLDER: replaced by the full implementation.

use std::sync::Arc;

use anyhow::{Result, bail};

use super::{InstallContext, Installer, Instruction, Supported};

pub struct FomodInstaller;

impl FomodInstaller {
    pub fn new() -> Arc<dyn Installer> {
        Arc::new(FomodInstaller)
    }
}

impl Installer for FomodInstaller {
    fn id(&self) -> &str {
        "fomod"
    }
    fn priority(&self) -> i32 {
        10
    }
    fn test(&self, _files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(Supported::no())
    }
    fn install(&self, _files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        bail!("FOMOD installer not implemented yet")
    }
}
