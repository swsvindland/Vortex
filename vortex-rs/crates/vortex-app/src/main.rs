//! Vortex RS: the desktop app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
#[cfg(debug_assertions)]
mod demo;
#[cfg(any(target_os = "linux", test))]
mod desktop;
mod fmt;
mod full_speed;
mod gamepad;
mod i18n;
#[cfg(target_os = "macos")]
mod mac_menu;
mod nav;
mod nxm_handler;
mod pages;
mod theme;
mod themes;
mod tray;
mod widgets;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::TitleBar;
use gpui_kit::*;
use vortex_core::engine::Engine;
use vortex_core::state::AppPaths;

/// Gaming Mode on the Steam Deck states no scale, and GPUI's guess from the
/// screen's size (2) leaves too little room; 1.25 reads well there. A scale
/// the user set for GPUI stays.
#[cfg(target_os = "linux")]
fn gaming_mode_scale() {
    if std::env::var_os("GAMESCOPE_WAYLAND_DISPLAY").is_some() && std::env::var_os("GPUI_X11_SCALE_FACTOR").is_none() {
        // SAFETY: the first thing `main` does, before any other thread exists.
        unsafe { std::env::set_var("GPUI_X11_SCALE_FACTOR", "1.25") };
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    gaming_mode_scale();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let paths = AppPaths::default_location();
    // A panic anywhere leaves a crash report that the next start shows.
    vortex_core::crash::install_panic_hook(paths.log_dir(), "vortex-rs");
    let links: Vec<String> = args.iter().filter(|a| a.to_ascii_lowercase().starts_with("nxm://")).cloned().collect();
    // `--page mods|collections|downloads|dashboard|games|settings`
    let start_page = args
        .iter()
        .position(|a| a == "--page")
        .and_then(|i| args.get(i + 1))
        .and_then(|name| app::Page::from_name(name));
    // Upstream's "Starts Vortex in the task bar": hidden, in the tray.
    let start_minimized = args.iter().any(|a| a == "--start-minimized");

    // Already running? Hand over our links (or just a "show yourself") and exit.
    let forward_args = if links.is_empty() { vec!["--activate".to_string()] } else { links.clone() };
    if vortex_core::ipc::forward(&paths.root, &forward_args) {
        return;
    }

    let _log = init_logging(&paths.log_dir());
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "starting Vortex RS");
    let engine = match Engine::with_paths(paths) {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Vortex RS could not start: {e:#}");
            tracing::error!("startup failed: {e:#}");
            // Release builds have no console: say it where it is seen.
            show_error("Vortex RS could not start", &format!("{e:#}"));
            std::process::exit(1);
        }
    };
    // Someone is there to answer the external changes dialog and the
    // installers' questions (the CLI takes their defaults).
    engine.set_interactive(true);
    // The checks of the setup run from now on (`test_runner.rs`).
    engine.start_checks();

    let activate = Arc::new(AtomicBool::new(false));
    {
        let engine2 = engine.clone();
        let activate = activate.clone();
        if let Err(e) = vortex_core::ipc::listen(&engine, move |args| {
            for a in args {
                if a.to_ascii_lowercase().starts_with("nxm://") {
                    engine2.handle_nxm(&a);
                }
            }
            activate.store(true, Ordering::Release);
        }) {
            tracing::warn!("single-instance listener unavailable: {e}");
        }
    }
    for link in &links {
        engine.handle_nxm(link);
    }
    // Checks for an update at launch and every 4 hours (installed copies).
    engine.start_updater();
    // Debug builds: `--crash-test` panics on the UI thread once the window is
    // up, to see the crash report and the next start's dialog.
    #[cfg(debug_assertions)]
    let crash_test = args.iter().any(|a| a == "--crash-test");
    #[cfg(debug_assertions)]
    if let Some(kind) = args.iter().position(|a| a == "--demo").and_then(|i| args.get(i + 1)) {
        demo::show(&engine, kind);
    }
    // Debug builds: `--install <archive>` installs it like Install From File.
    #[cfg(debug_assertions)]
    if let Some(archive) = args.iter().position(|a| a == "--install").and_then(|i| args.get(i + 1)) {
        let (e, archive) = (engine.clone(), std::path::PathBuf::from(archive));
        engine.spawn(async move { e.install_archive(archive, None).await });
    }

    // AllAssets: the full Lucide set, so icons can match Vortex's (puzzle, library, …).
    // The chosen language and theme (upstream applies both before the first render).
    let interface = engine.snapshot().settings.interface.clone();
    i18n::set_language(&engine.paths.root, &interface.language);
    tray::start();

    let application = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    // The Mac hands links to the running app instead of starting it with them.
    #[cfg(target_os = "macos")]
    {
        let (engine, activate) = (engine.clone(), activate.clone());
        application.on_open_urls(move |urls| {
            for url in urls.iter().filter(|u| u.to_ascii_lowercase().starts_with("nxm://")) {
                engine.handle_nxm(url);
            }
            activate.store(true, Ordering::Release);
        });
    }
    application.run(move |cx| {
        gpui_kit::init(cx);
        theme::apply(cx);
        theme::select(cx, &engine.paths.root, &interface.theme);
        cx.bind_keys(app::key_bindings());
        #[cfg(target_os = "macos")]
        mac_menu::start(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.on_app_quit(|_| {
            tray::stop();
            async {}
        })
        .detach();

        let mut options = TitleBar::window_options();
        let wanted = size(px(1360.), px(860.));
        let screen = cx.primary_display().or_else(|| cx.displays().into_iter().next()).map(|d| d.visible_bounds().size);
        options.window_bounds = Some(match screen {
            // All of a small screen, such as the Steam Deck's.
            Some(s) if s.width < wanted.width || s.height < wanted.height => WindowBounds::Maximized(Bounds::centered(None, wanted.min(&s), cx)),
            _ => WindowBounds::Windowed(Bounds::centered(None, wanted, cx)),
        });
        options.window_min_size = Some(size(px(960.), px(600.)));
        if let Some(t) = options.titlebar.as_mut() {
            t.title = Some("Vortex RS".into());
        }
        options.app_id = Some("vortex-rs".into());

        let engine = engine.clone();
        let activate = activate.clone();
        gpui_kit::open_window(options, cx, move |window, cx| {
            window.on_window_should_close(cx, |_, cx| {
                cx.quit();
                true
            });
            tray::attach(window);
            if start_minimized {
                tray::hide_main();
            }
            cx.new(|cx| app::MainView::new(engine, activate, start_page, window, cx))
        })
        .detach_and_log_err(cx);
        #[cfg(debug_assertions)]
        if crash_test {
            cx.spawn(async |cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                panic!("crash test (--crash-test)");
            })
            .detach();
        }
    });
}

/// A blocking message box (before any window exists).
fn show_error(title: &str, text: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (title, text) = (wide(title), wide(text));
        // SAFETY: both strings are NUL-terminated and outlive the call.
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONERROR) };
    }
    #[cfg(not(windows))]
    let _ = (title, text);
}

fn init_logging(dir: &std::path::Path) -> Option<()> {
    use tracing_subscriber::EnvFilter;
    std::fs::create_dir_all(dir).ok()?;
    // Keep the previous run's log for bug reports.
    let current = dir.join("vortex-rs.log");
    let _ = std::fs::rename(&current, dir.join("vortex-rs.previous.log"));
    let file = std::fs::File::create(&current).ok()?;
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with_writer(std::sync::Mutex::new(file))
        .with_ansi(false)
        .init();
    Some(())
}
