//! Checks of Vortex RS's own setup (upstream `test-setup`): at startup, an
//! installed copy checks that its uninstall entry is there and points at
//! the folder it runs from ("uninstall-entry"). The updater relies on it.
//! Copies that weren't installed (no uninstaller next to the exe, as in
//! development) aren't checked, as upstream skips development builds.

use std::path::Path;
use std::sync::Arc;

use anyhow::Result;

use crate::engine::Engine;
use crate::test_runner::{Check, Event, Severity, TestResult};

pub const UNINSTALL_ENTRY: Check = Check { id: "uninstall-entry", events: &[Event::Startup], run: check };

/// Where the installer writes the entry (`installer/vortex-rs.nsi`, `UNINSTALL_KEY`, under HKCU).
pub const UNINSTALL_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\VortexRS";

/// The folder of the program an uninstall command line starts: its first
/// argument, quoted or not (upstream matches `\w+|"(?:\\"|[^"])+"`).
pub fn uninstaller_dir(command: &str) -> Option<String> {
    let t = command.trim_start();
    let first = if let Some(rest) = t.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        t.split_whitespace().next()?
    };
    let p = Path::new(first);
    p.parent().map(|d| d.to_string_lossy().into_owned())
}

/// The problem with an entry whose `UninstallString` is `value` (`None`:
/// the key or the value is missing) for a copy running from `expected`:
/// (short, extra detail).
pub fn entry_problem(value: Option<Option<String>>, expected: &Path) -> Option<(String, Option<String>)> {
    match value {
        None => Some(("No Vortex RS uninstall key".into(), None)),
        Some(None) => Some(("Vortex RS uninstall key is incomplete".into(), None)),
        Some(Some(command)) => {
            let dir = uninstaller_dir(&command)?;
            let want = expected.to_string_lossy();
            if dir.to_lowercase() == want.to_lowercase() {
                None
            } else {
                Some(("Vortex RS uninstall path doesn't match current executable".into(), Some(format!("\"{dir}\" vs \"{want}\""))))
            }
        }
    }
}

/// The result for a problem (upstream's text).
pub fn result_for(short: String, extra: Option<String>) -> TestResult {
    let mut long = format!(
        "The uninstall key for Vortex RS is missing or corrupted. This may lead to problems the next time Vortex RS gets updated. \
         Please reinstall Vortex RS.\n\n{short}"
    );
    if let Some(extra) = extra {
        long.push_str("\n\n");
        long.push_str(&extra);
    }
    TestResult::new(Severity::Warning, short, long)
}

#[cfg(windows)]
fn uninstall_string() -> Option<Option<String>> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(UNINSTALL_KEY).ok()?;
    Some(key.get_value::<String, _>("UninstallString").ok())
}

#[cfg(not(windows))]
fn uninstall_string() -> Option<Option<String>> {
    None
}

fn check(_engine: &Arc<Engine>) -> Result<Option<TestResult>> {
    if !cfg!(windows) {
        return Ok(None);
    }
    let Some(dir) = crate::updater::install_dir() else { return Ok(None) };
    Ok(entry_problem(uninstall_string(), &dir).map(|(short, extra)| result_for(short, extra)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_entry_must_point_here() {
        let here = Path::new(r"C:\Users\me\AppData\Local\Programs\Vortex RS");
        assert_eq!(uninstaller_dir(r#""C:\Users\me\AppData\Local\Programs\Vortex RS\Uninstall Vortex RS.exe""#).as_deref(), Some(here.to_str().unwrap()));
        assert!(entry_problem(Some(Some(r#""c:\users\me\appdata\local\programs\vortex rs\Uninstall Vortex RS.exe" /S"#.into())), here).is_none());
        let (short, extra) = entry_problem(Some(Some(r#""D:\Old\Uninstall Vortex RS.exe""#.into())), here).unwrap();
        assert_eq!(short, "Vortex RS uninstall path doesn't match current executable");
        assert_eq!(extra.unwrap(), format!("\"D:\\Old\" vs \"{}\"", here.display()));
        assert_eq!(entry_problem(None, here).unwrap().0, "No Vortex RS uninstall key");
        assert_eq!(entry_problem(Some(None), here).unwrap().0, "Vortex RS uninstall key is incomplete");
        let r = result_for("No Vortex RS uninstall key".into(), None);
        assert_eq!(r.severity, Severity::Warning);
        assert!(r.long.unwrap().ends_with("Please reinstall Vortex RS.\n\nNo Vortex RS uninstall key"));
    }
}
