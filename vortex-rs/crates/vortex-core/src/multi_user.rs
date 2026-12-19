//! "Multi-User Mode" (upstream `settings_application`, and the start-up
//! side in `Application.setupPersistence`): "Per-User" keeps the data in
//! the user's own folder (`%APPDATA%\vortex-rs`), "Shared" in one folder
//! for every user of the PC (`%ProgramData%\vortex-rs`, upstream's
//! `%ProgramData%\vortex`). The choice takes effect at the next start.
//!
//! The flag is `multi-user.json` in the data folder in use. The per-user
//! folder's flag says where to start; when it says "shared" but the shared
//! folder's says "per-user" (switched back while shared), the per-user
//! folder is used again and both flags are settled, as upstream does. A
//! data folder given with `VORTEX_RS_DATA` wins over both (upstream's
//! `--user-data`).

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::engine::Engine;

const FLAG_FILE: &str = "multi-user.json";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Flag {
    #[serde(rename = "multiUser")]
    multi_user: bool,
}

/// The shared data folder (Windows only, as upstream).
pub fn shared_root() -> Option<PathBuf> {
    if cfg!(windows) { std::env::var_os("ProgramData").map(|d| PathBuf::from(d).join("vortex-rs")) } else { None }
}

/// What the data folder's flag says, if it has one.
fn read(root: &Path) -> Option<bool> {
    crate::fsops::read_json::<Flag>(&root.join(FLAG_FILE)).ok().flatten().map(|f| f.multi_user)
}

fn write(root: &Path, value: Option<bool>) -> Result<()> {
    let path = root.join(FLAG_FILE);
    match value {
        Some(multi_user) => crate::fsops::write_json_atomic(&path, &Flag { multi_user }),
        None => match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        },
    }
}

/// The data folder to start with. `on_created` runs on a shared folder made
/// just now (to let every user write there).
pub fn resolve(per_user: &Path, shared: Option<&Path>, on_created: impl FnOnce(&Path)) -> PathBuf {
    if read(per_user) != Some(true) {
        return per_user.to_path_buf();
    }
    let Some(shared) = shared else {
        // Upstream: "Multi-User mode not implemented outside windows".
        return per_user.to_path_buf();
    };
    if read(shared) == Some(false) {
        // Switched back to "Per-User" while shared.
        let _ = write(per_user, Some(false));
        let _ = write(shared, None);
        return per_user.to_path_buf();
    }
    let created = !shared.exists();
    if let Err(e) = std::fs::create_dir_all(shared) {
        eprintln!("Vortex RS: can't use the shared data folder {}: {e}", shared.display());
        return per_user.to_path_buf();
    }
    if created {
        on_created(shared);
    }
    // First start in shared mode: the shared folder says so too, for the settings page.
    if read(shared).is_none() {
        let _ = write(shared, Some(true));
    }
    shared.to_path_buf()
}

/// Let the local "Users" group change everything in a shared folder made
/// just now (upstream `permissions.allow(dataPath, "group", "rwx")`).
pub fn grant_users(dir: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // S-1-5-32-545 is "Users", whatever the system's language.
        let result = std::process::Command::new("icacls")
            .arg(dir)
            .args(["/grant", "*S-1-5-32-545:(OI)(CI)M"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        if !result.is_ok_and(|o| o.status.success()) {
            eprintln!("Vortex RS: failed to set permissions on {}", dir.display());
        }
    }
    #[cfg(not(windows))]
    let _ = dir;
}

impl Engine {
    /// The mode picked for the next start ("Shared" when true).
    pub fn multi_user(&self) -> bool {
        read(&self.paths.root) == Some(true)
    }

    /// Pick the mode for the next start.
    pub fn set_multi_user(&self, shared: bool) -> Result<()> {
        write(&self.paths.root, Some(shared))
    }

    /// Whether this run uses the shared folder.
    pub fn running_shared(&self) -> bool {
        shared_root().is_some_and(|s| same_file::is_same_file(&s, &self.paths.root).unwrap_or(false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_user_shared_and_back() {
        let tmp = tempfile::tempdir().unwrap();
        let (user, shared) = (tmp.path().join("user"), tmp.path().join("shared"));
        std::fs::create_dir_all(&user).unwrap();
        let resolve = |granted: &mut Vec<PathBuf>| resolve(&user, Some(&shared), |d| granted.push(d.to_path_buf()));
        let mut granted = Vec::new();

        // Nothing picked: per user.
        assert_eq!(resolve(&mut granted), user);
        assert!(!shared.exists());

        // "Shared" picked: the shared folder is made, opened to every user
        // once, and says "shared" too.
        write(&user, Some(true)).unwrap();
        assert_eq!(resolve(&mut granted), shared);
        assert_eq!(granted, std::slice::from_ref(&shared));
        assert_eq!(read(&shared), Some(true));
        assert_eq!(resolve(&mut granted), shared);
        assert_eq!(granted.len(), 1);

        // "Per-User" picked while shared: back, and both flags settle.
        write(&shared, Some(false)).unwrap();
        assert_eq!(resolve(&mut granted), user);
        assert_eq!((read(&user), read(&shared)), (Some(false), None));
        assert_eq!(resolve(&mut granted), user);

        // No shared folder on this system.
        write(&user, Some(true)).unwrap();
        assert_eq!(super::resolve(&user, None, |_| panic!("nothing to make")), user);
    }
}
