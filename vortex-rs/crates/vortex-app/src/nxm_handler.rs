//! Registering this app as the handler for `nxm://` links (what the website's
//! "Vortex" / "Mod manager download" buttons open). Only done when the user asks.

use anyhow::Result;

/// The command currently registered for nxm links, if any.
pub fn current() -> Option<String> {
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::{HKEY_CLASSES_ROOT, HKEY_CURRENT_USER};
        let read = |root| -> Option<String> {
            RegKey::predef(root).open_subkey("Software\\Classes\\nxm\\shell\\open\\command").ok()?.get_value::<String, _>("").ok()
        };
        read(HKEY_CURRENT_USER).or_else(|| {
            RegKey::predef(HKEY_CLASSES_ROOT).open_subkey("nxm\\shell\\open\\command").ok()?.get_value::<String, _>("").ok()
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let out = std::process::Command::new("xdg-mime").args(["query", "default", "x-scheme-handler/nxm"]).output().ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
    #[cfg(target_os = "macos")]
    {
        None
    }
}

/// True when nxm links already open this executable.
pub fn is_ours() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = exe.to_string_lossy().to_lowercase();
    current().is_some_and(|c| {
        let c = c.to_lowercase();
        c.contains(&exe) || c.contains("vortex-rs")
    })
}

pub fn register() -> Result<()> {
    let exe = std::env::current_exe()?;
    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu.create_subkey("Software\\Classes\\nxm")?;
        key.set_value("", &"URL:NXM Protocol")?;
        key.set_value("URL Protocol", &"")?;
        let (icon, _) = key.create_subkey("DefaultIcon")?;
        icon.set_value("", &format!("\"{}\",0", exe.display()))?;
        let (cmd, _) = key.create_subkey("shell\\open\\command")?;
        cmd.set_value("", &format!("\"{}\" \"%1\"", exe.display()))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let apps = dirs::data_dir().ok_or_else(|| anyhow::anyhow!("no data dir"))?.join("applications");
        std::fs::create_dir_all(&apps)?;
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName=Vortex RS\nExec=\"{}\" %u\nNoDisplay=true\nMimeType=x-scheme-handler/nxm;\n",
            exe.display()
        );
        std::fs::write(apps.join("vortex-rs-nxm.desktop"), desktop)?;
        let status = std::process::Command::new("xdg-mime")
            .args(["default", "vortex-rs-nxm.desktop", "x-scheme-handler/nxm"])
            .status()?;
        anyhow::ensure!(status.success(), "xdg-mime failed");
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let _ = exe;
        anyhow::bail!("On macOS, link handling needs the packaged .app bundle")
    }
}
