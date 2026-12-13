//! Port of `installer.special.deprecated.ts`: tools that used to be
//! installable and are now refused outright (by their *test*, which rejects).

use anyhow::{Result, bail};

use super::super::shared::Env;
use crate::install::Instruction;

const CSVMERGE_UNIQUE_FILE: &str = "csvmerge/CSVMerge.cmd";
const WOLVENKIT_UNIQUE_FILE: &str = "WolvenKit CLI/WolvenKit.CLI.exe";

pub(super) fn test_csvmerge(env: &Env) -> Result<bool> {
    if !env
        .tree
        .source_paths()
        .iter()
        .any(|p| p == CSVMERGE_UNIQUE_FILE)
    {
        return Ok(false);
    }
    bail!("CSVMerge has been deprecated.")
}

pub(super) fn test_wolvenkit_cli(env: &Env) -> Result<bool> {
    let files = env.tree.source_paths();
    if files
        .iter()
        .any(|f| f.to_lowercase().starts_with("wolvenkit desktop"))
    {
        bail!("WolvenKit Desktop is not able to be installed with Vortex.");
    }
    if !files.iter().any(|p| p == WOLVENKIT_UNIQUE_FILE) {
        return Ok(false);
    }
    bail!("WolvenKit installation has been deprecated.")
}

/// `notInstallableMod`: the tests above never pass.
pub(super) fn not_installable(_env: &Env) -> Result<Vec<Instruction>> {
    bail!("Should never get here")
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{env, mod_info, tree};
    use super::*;

    #[test]
    fn refuses_deprecated_tools() {
        let info = mod_info();
        let csv = tree(&["csvmerge/CSVMerge.cmd"]);
        let err = test_csvmerge(&env(&csv, &info, std::path::Path::new("."))).unwrap_err();
        assert_eq!(err.to_string(), "CSVMerge has been deprecated.");

        let desktop = tree(&["WolvenKit Desktop/WolvenKit.exe"]);
        let err = test_wolvenkit_cli(&env(&desktop, &info, std::path::Path::new("."))).unwrap_err();
        assert_eq!(
            err.to_string(),
            "WolvenKit Desktop is not able to be installed with Vortex."
        );

        let cli = tree(&["WolvenKit CLI/WolvenKit.CLI.exe"]);
        let err = test_wolvenkit_cli(&env(&cli, &info, std::path::Path::new("."))).unwrap_err();
        assert_eq!(
            err.to_string(),
            "WolvenKit installation has been deprecated."
        );

        let other = tree(&["archive/pc/mod/a.archive"]);
        assert!(!test_csvmerge(&env(&other, &info, std::path::Path::new("."))).unwrap());
        assert!(!test_wolvenkit_cli(&env(&other, &info, std::path::Path::new("."))).unwrap());
    }
}
