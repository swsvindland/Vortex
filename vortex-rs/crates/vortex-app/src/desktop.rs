//! Linux: the app's desktop entry. The application menu, `nxm://` links,
//! starting with the computer and Steam's library all go through it.

use std::path::Path;

/// The entry's file name. It is the window's app id too, which is how a
/// desktop finds the icon.
#[cfg(target_os = "linux")]
pub const FILE: &str = "vortex-rs.desktop";

/// A program's path in an `Exec` line.
fn quoted(exe: &Path) -> String {
    let mut s = String::from("\"");
    for c in exe.to_string_lossy().chars() {
        match c {
            // Escaped for the quotes, and the backslash once more for the file.
            '"' | '`' | '$' => s.extend(["\\\\", c.encode_utf8(&mut [0; 4])]),
            '\\' => s.push_str("\\\\\\\\"),
            '%' => s.push_str("%%"),
            _ => s.push(c),
        }
    }
    s.push('"');
    s
}

/// The entry of the application menu, which nxm links open as well.
fn menu_entry(exe: &Path, icon: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Vortex RS\nComment=Mod manager for Nexus Mods\nExec={} %u\nIcon={}\nTerminal=false\nCategories=Game;\nMimeType=x-scheme-handler/nxm;\nStartupWMClass=vortex-rs\n",
        quoted(exe),
        icon.display()
    )
}

/// The entry that starts the app with the desktop.
fn autostart_entry(exe: &Path) -> String {
    format!("[Desktop Entry]\nType=Application\nName=Vortex RS\nExec={}\nTerminal=false\n", quoted(exe))
}

#[cfg(target_os = "linux")]
pub use files::{add_to_steam, install, set_autostart};

#[cfg(target_os = "linux")]
mod files {
    use std::path::PathBuf;

    use anyhow::{Context as _, Result};

    const ICON: &[u8] = include_bytes!("../../../assets/vortex-rs-256.png");

    /// Put the app into the application menu.
    pub fn install() -> Result<PathBuf> {
        let exe = std::env::current_exe()?;
        let data = dirs::data_dir().context("no data folder")?;
        let icons = data.join("icons/hicolor/256x256/apps");
        std::fs::create_dir_all(&icons)?;
        let icon = icons.join("vortex-rs.png");
        std::fs::write(&icon, ICON)?;
        let apps = data.join("applications");
        std::fs::create_dir_all(&apps)?;
        let file = apps.join(super::FILE);
        std::fs::write(&file, super::menu_entry(&exe, &icon))?;
        Ok(file)
    }

    /// Add the app to Steam's library, which Gaming Mode shows. The same two
    /// steps as SteamOS's "Add to Steam": Steam wants to see that file.
    pub fn add_to_steam() -> Result<()> {
        let file = install()?;
        std::fs::write("/tmp/addnonsteamgamefile", "")?;
        let path = percent_encoding::utf8_percent_encode(&file.to_string_lossy(), percent_encoding::NON_ALPHANUMERIC).to_string();
        vortex_core::ipc::open_url(&format!("steam://addnonsteamgame/{path}")).context("Steam could not be started")?;
        Ok(())
    }

    /// Start with the desktop or not.
    pub fn set_autostart(enabled: bool) -> Result<()> {
        let dir = dirs::config_dir().context("no settings folder")?.join("autostart");
        let file = dir.join(super::FILE);
        if enabled {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&file, super::autostart_entry(&std::env::current_exe()?))?;
        } else if file.exists() {
            std::fs::remove_file(&file)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{autostart_entry, menu_entry, quoted};

    #[test]
    fn paths_are_quoted() {
        assert_eq!(quoted(Path::new("/home/deck/My Apps/vortex-rs")), "\"/home/deck/My Apps/vortex-rs\"");
        assert_eq!(quoted(Path::new("/a/100%/$x/vortex-rs")), "\"/a/100%%/\\\\$x/vortex-rs\"");
    }

    #[test]
    fn the_menu_entry_takes_links() {
        let entry = menu_entry(Path::new("/opt/vortex-rs"), Path::new("/icons/vortex-rs.png"));
        assert!(entry.starts_with("[Desktop Entry]\n"));
        assert!(entry.contains("\nExec=\"/opt/vortex-rs\" %u\n"));
        assert!(entry.contains("\nMimeType=x-scheme-handler/nxm;\n"));
        assert!(entry.contains("\nIcon=/icons/vortex-rs.png\n"));
        assert!(!autostart_entry(Path::new("/opt/vortex-rs")).contains("%u"));
    }
}
