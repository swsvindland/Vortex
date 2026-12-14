//! Vortex RS: the desktop app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
#[cfg(debug_assertions)]
mod demo;
mod fmt;
mod nxm_handler;
mod pages;
mod theme;
mod widgets;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::TitleBar;
use gpui_kit::*;
use vortex_core::engine::Engine;
use vortex_core::state::AppPaths;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let paths = AppPaths::default_location();
    let links: Vec<String> = args.iter().filter(|a| a.to_ascii_lowercase().starts_with("nxm://")).cloned().collect();
    // `--page mods|collections|downloads|dashboard|games|settings`
    let start_page = args
        .iter()
        .position(|a| a == "--page")
        .and_then(|i| args.get(i + 1))
        .and_then(|name| app::Page::from_name(name));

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
            std::process::exit(1);
        }
    };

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
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        theme::apply(cx);
        app::bind_keys(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let mut options = TitleBar::window_options();
        options.window_bounds = Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1360.), px(860.)), cx)));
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
            cx.new(|cx| app::MainView::new(engine, activate, start_page, window, cx))
        })
        .detach_and_log_err(cx);
    });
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
