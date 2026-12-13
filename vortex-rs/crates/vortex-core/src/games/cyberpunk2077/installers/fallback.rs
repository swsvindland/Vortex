//! Port of `installer.fallback.ts`: the last sub-installer, which takes
//! anything and installs every file where it is. The shared fallback
//! helpers live in [`super::super::shared`].

use anyhow::Result;

use super::super::shared::{Env, InstallerType, install_or_cancel, use_fallback_or_fail};
use crate::install::Instruction;

const ME: InstallerType = InstallerType::Fallback;

pub(super) fn test(_env: &Env) -> Result<bool> {
    Ok(true)
}

pub(crate) fn install(env: &Env) -> Result<Vec<Instruction>> {
    // Upstream skips the question when the "install anyways" setting is on.
    // TODO(prompt): "You Have Reached The Fallback Installer!" (promptUserToInstallOrCancelOnReachingFallback)
    let decision = install_or_cancel(ME, "You Have Reached The Fallback Installer!");
    use_fallback_or_fail(ME, env.tree, decision)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{copies, env, mod_info, pair, tree};
    use super::*;

    #[test]
    fn installs_everything_as_is() {
        let info = mod_info();
        let t = tree(&["Docs/readme.txt", "weird/thing.bin"]);
        let e = env(&t, &info, std::path::Path::new("."));
        assert!(test(&e).unwrap());
        assert_eq!(
            copies(&install(&e).unwrap()),
            vec![
                pair("Docs/readme.txt", "Docs/readme.txt"),
                pair("weird/thing.bin", "weird/thing.bin")
            ]
        );
    }
}
