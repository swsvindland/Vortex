//! The notification-area icon (port of `src/main/src/TrayIcon.ts`): a click
//! shows or hides the main window, its menu has "Quit". Also hiding the
//! window for `--start-minimized` and the tools' "Hide Vortex RS", and the
//! "Run Vortex RS when my computer starts" entry (Electron's
//! `setLoginItemSettings`, the `HKCU\…\Run` value).
//!
//! Windows only; elsewhere these do nothing yet.

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicIsize, Ordering};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    /// The main window (0 until it is open).
    static MAIN: AtomicIsize = AtomicIsize::new(0);
    /// The tray's own hidden window.
    static TRAY: AtomicIsize = AtomicIsize::new(0);
    static TASKBAR_CREATED: AtomicIsize = AtomicIsize::new(0);

    const CALLBACK: u32 = WM_APP + 1;
    const QUIT: usize = 1;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn main_hwnd() -> Option<HWND> {
        let h = MAIN.load(Ordering::Acquire);
        (h != 0).then_some(h as HWND)
    }

    pub fn set_main_window(hwnd: isize) {
        MAIN.store(hwnd, Ordering::Release);
    }

    pub fn hide_main() {
        if let Some(h) = main_hwnd() {
            // SAFETY: a window handle; async, so no cross-thread wait.
            unsafe { ShowWindowAsync(h, SW_HIDE) };
        }
    }

    /// Show or restore the window without bringing it to the front: the
    /// request is posted, so nothing reaches the window before it returns.
    pub fn unhide_main() {
        if let Some(h) = main_hwnd() {
            // SAFETY: as above.
            unsafe { ShowWindowAsync(h, if IsIconic(h) != 0 { SW_RESTORE } else { SW_SHOW }) };
        }
    }

    /// From the tray's own thread only: see [`super::restore`].
    fn show_main() {
        if let Some(h) = main_hwnd() {
            unhide_main();
            // SAFETY: as above.
            unsafe { SetForegroundWindow(h) };
        }
    }

    pub fn main_visible() -> bool {
        // SAFETY: a window handle.
        main_hwnd().is_some_and(|h| unsafe { IsWindowVisible(h) != 0 && IsIconic(h) == 0 })
    }

    fn toggle() {
        if main_visible() { hide_main() } else { show_main() }
    }

    unsafe fn add_icon(hwnd: HWND) {
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = CALLBACK;
        // SAFETY: icon resource 1 of this exe (build.rs), else the stock icon.
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let (cx, cy) = (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
            let mut icon = LoadImageW(module, 1 as _, IMAGE_ICON, cx, cy, LR_DEFAULTCOLOR) as HICON;
            if icon.is_null() {
                icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            }
            data.hIcon = icon;
        }
        let tip = wide("Vortex RS");
        data.szTip[..tip.len()].copy_from_slice(&tip);
        // SAFETY: a filled-in, correctly sized structure.
        unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
    }

    unsafe fn remove_icon(hwnd: HWND) {
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = hwnd;
        data.uID = 1;
        // SAFETY: as above.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
    }

    unsafe fn menu(hwnd: HWND) {
        // SAFETY: plain Win32 menu calls on our own window.
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let quit = wide(&crate::i18n::t("Quit"));
            AppendMenuW(menu, MF_STRING, QUIT, quit.as_ptr());
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            // Without this the menu stays open when clicking elsewhere.
            SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, std::ptr::null());
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
            // Upstream closes every window, which quits.
            if cmd as usize == QUIT
                && let Some(main) = main_hwnd()
            {
                PostMessageW(main, WM_CLOSE, 0, 0);
            }
        }
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == CALLBACK {
            match lparam as u32 {
                WM_LBUTTONUP => toggle(),
                // SAFETY: our window.
                WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { menu(hwnd) },
                _ => {}
            }
            return 0;
        }
        // Explorer restarted: the icon is gone, add it again.
        if msg != 0 && msg as isize == TASKBAR_CREATED.load(Ordering::Relaxed) {
            // SAFETY: our window.
            unsafe { add_icon(hwnd) };
            return 0;
        }
        // SAFETY: default handling.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// Add the icon, on a thread of its own with its own message loop.
    pub fn start() {
        if TRAY.load(Ordering::Acquire) != 0 {
            return;
        }
        let spawned = std::thread::Builder::new().name("tray".into()).spawn(|| {
            let class = wide("VortexRsTray");
            // SAFETY: registering and running a hidden window on this thread.
            unsafe {
                let module = GetModuleHandleW(std::ptr::null());
                let mut wc: WNDCLASSW = std::mem::zeroed();
                wc.lpfnWndProc = Some(wndproc);
                wc.hInstance = module;
                wc.lpszClassName = class.as_ptr();
                RegisterClassW(&wc);
                TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) as isize, Ordering::Relaxed);
                let title = wide("Vortex RS tray");
                let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut(), module, std::ptr::null());
                if hwnd.is_null() {
                    tracing::warn!("tray icon unavailable");
                    return;
                }
                TRAY.store(hwnd as isize, Ordering::Release);
                add_icon(hwnd);
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                remove_icon(hwnd);
                DestroyWindow(hwnd);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!("tray icon: {e}");
        }
    }

    /// Remove the icon (on quit; Windows leaves a dead one behind otherwise).
    pub fn stop() {
        let h = TRAY.swap(0, Ordering::AcqRel);
        if h != 0 {
            // SAFETY: our window; the loop ends and removes the icon. The
            // icon is removed here too, as the process may exit first.
            unsafe {
                remove_icon(h as HWND);
                PostMessageW(h as HWND, WM_QUIT, 0, 0);
            }
        }
    }
}

#[cfg(windows)]
pub use imp::{hide_main, set_main_window, start, stop, unhide_main};

#[cfg(not(windows))]
mod fallback {
    pub fn set_main_window(_: isize) {}
    pub fn hide_main() {}
    pub fn unhide_main() {}
    pub fn start() {}
    pub fn stop() {}
}
#[cfg(not(windows))]
pub use fallback::*;

/// Hide the window to the tray (Windows), else minimize it.
pub fn hide_or_minimize(window: &mut gpui_kit::Window) {
    if cfg!(windows) {
        attach(window);
        hide_main();
    } else {
        window.minimize_window();
    }
}

/// Bring the window back from the tray or behind other windows.
///
/// Called while GPUI updates the window, so it must not raise it here:
/// `SetForegroundWindow` makes Windows deliver "activated" at once, GPUI then
/// reports the modifier keys to a window that is already being updated, and
/// that event is lost. `activate_window` raises it after the update.
pub fn restore(window: &mut gpui_kit::Window) {
    unhide_main();
    window.activate_window();
}

/// Remember the main window for the tray.
pub fn attach(window: &gpui_kit::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // The trait's method: `Window` has an inherent `window_handle` too.
    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::Win32(h) = handle.as_raw()
    {
        set_main_window(h.hwnd.get());
    }
}

/// The Run key's value: the exe, and `--start-minimized` when chosen.
#[cfg(any(windows, test))]
pub fn autostart_command(exe: &std::path::Path, minimized: bool) -> String {
    let mut cmd = format!("\"{}\"", exe.display());
    if minimized {
        cmd.push_str(" --start-minimized");
    }
    cmd
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "Vortex RS";

/// Start with Windows or not (upstream `setLoginItemSettings`).
pub fn set_autostart(enabled: bool, minimized: bool) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        let (key, _) = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
        if enabled {
            let exe = std::env::current_exe()?;
            key.set_value(RUN_VALUE, &autostart_command(&exe, minimized))?;
        } else if key.get_raw_value(RUN_VALUE).is_ok() {
            key.delete_value(RUN_VALUE)?;
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        // Without a tray icon there is nothing to bring a hidden window back.
        let _ = (minimized, RUN_KEY, RUN_VALUE);
        crate::desktop::set_autostart(enabled)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (enabled, minimized, RUN_KEY, RUN_VALUE);
        anyhow::bail!("not supported on this system yet")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn autostart_command_line() {
        let exe = std::path::Path::new(r"C:\Apps\Vortex RS\vortex-rs.exe");
        assert_eq!(super::autostart_command(exe, false), r#""C:\Apps\Vortex RS\vortex-rs.exe""#);
        assert_eq!(super::autostart_command(exe, true), r#""C:\Apps\Vortex RS\vortex-rs.exe" --start-minimized"#);
    }
}
