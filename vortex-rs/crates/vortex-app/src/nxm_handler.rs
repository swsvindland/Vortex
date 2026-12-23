//! Registering this app as the handler for `nxm://` links (what the website's
//! "Vortex" / "Mod manager download" buttons open). Only done when the user asks.

use anyhow::Result;
use gpui_kit::{App, Task};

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
        linux::current()
    }
    #[cfg(target_os = "macos")]
    {
        mac::current()
    }
}

/// True when nxm links already open this executable.
pub fn is_ours() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = exe.to_string_lossy().to_lowercase();
    // An app's program is inside the app: `Vortex RS.app/Contents/MacOS/vortex-rs`.
    if cfg!(target_os = "macos") {
        return current().is_some_and(|app| exe.starts_with(&format!("{}/", app.trim_end_matches('/').to_lowercase())));
    }
    current().is_some_and(|c| {
        let c = c.to_lowercase();
        c.contains(&exe) || c.contains("vortex-rs")
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
mod linux {
    use std::process::Command;
    use std::time::{Duration, Instant};

    use parking_lot::Mutex;

    const LINKS: &str = "x-scheme-handler/nxm";

    /// The last answer and when it came. Asking takes a program that is too
    /// slow to run each time the settings are drawn.
    static KNOWN: Mutex<Option<(Option<String>, Instant)>> = Mutex::new(None);

    fn ask() -> Option<String> {
        let out = Command::new("xdg-mime").args(["query", "default", LINKS]).output().ok()?;
        let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let s = (!s.is_empty()).then_some(s);
        *KNOWN.lock() = Some((s.clone(), Instant::now()));
        s
    }

    pub fn current() -> Option<String> {
        let mut known = KNOWN.lock();
        let Some((value, at)) = known.as_mut() else {
            drop(known);
            return ask();
        };
        let value = value.clone();
        if at.elapsed() > Duration::from_secs(5) {
            *at = Instant::now();
            std::thread::spawn(ask);
        }
        value
    }

    pub fn register() -> anyhow::Result<()> {
        let status = Command::new("xdg-mime").args(["default", crate::desktop::FILE, LINKS]).status()?;
        anyhow::ensure!(status.success(), "xdg-mime failed");
        ask();
        Ok(())
    }
}

/// The Mac opens links with apps, not with programs: only the packaged app
/// (`scripts/package-mac.mjs`) can take them.
#[cfg(target_os = "macos")]
mod mac {
    use std::time::{Duration, Instant};

    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};
    use parking_lot::Mutex;

    /// The last answer and when it came: the settings ask each time they are drawn.
    static KNOWN: Mutex<Option<(Option<String>, Instant)>> = Mutex::new(None);

    pub fn current() -> Option<String> {
        let mut known = KNOWN.lock();
        if let Some((value, at)) = known.as_ref()
            && at.elapsed() < Duration::from_secs(2)
        {
            return value.clone();
        }
        let link = NSURL::URLWithString(&NSString::from_str("nxm://"))?;
        let app = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&link);
        let value = app.and_then(|app| app.path()).map(|path| path.to_string());
        *known = Some((value.clone(), Instant::now()));
        value
    }
}

/// Make this app the handler. On the Mac the system may ask the user first,
/// so it can take a while.
pub fn register(cx: &App) -> Task<Result<()>> {
    #[cfg(target_os = "macos")]
    {
        cx.register_url_scheme("nxm")
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = cx;
        Task::ready(register_now())
    }
}

#[cfg(not(target_os = "macos"))]
fn register_now() -> Result<()> {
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
        let _ = exe;
        crate::desktop::install()?;
        linux::register()
    }
}
