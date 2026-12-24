//! `vortex-cli`: drive the vortex-rs engine without a UI.

use std::io::Write;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use vortex_core::engine::{Engine, InstallStage, MemberStatus};

#[derive(Parser)]
#[command(name = "vortex-cli", version, about = "Rust Vortex, headless")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the managed game, login and mod counts.
    Status,
    /// Log in with a Nexus Mods personal API key (prompts for it).
    Login,
    /// List installed mods.
    Mods,
    /// Install a collection from its website URL or nxm:// link.
    Install {
        url: String,
        /// Also install the collection's optional mods.
        #[arg(long)]
        optional: bool,
        /// Which profile: auto (the collection's own profile, else a new one
        /// if the curator recommends it, else the active one), current or new.
        #[arg(long, default_value = "auto")]
        profile: String,
    },
    /// List the game's profiles.
    Profiles,
    /// Switch to a profile (by name or id) and deploy its mods.
    SwitchProfile { profile: String },
    /// Download a collection's manifest (no mods) and list what it needs and
    /// what Vortex RS doesn't handle. A later install reuses the download.
    Inspect { url: String },
    /// Install a collection from its exported archive (.7z) or its unpacked
    /// folder (the one holding collection.json) without Nexus Mods: nothing is
    /// downloaded, so its archives must already be in the download folder.
    InstallLocal {
        /// The archive or folder.
        folder: std::path::PathBuf,
        /// Also install the collection's optional mods.
        #[arg(long)]
        optional: bool,
        /// Which profile: auto, current or new (as for install).
        #[arg(long, default_value = "auto")]
        profile: String,
    },
    /// List the collections made here (the app's Workshop).
    Workshop,
    /// Make a collection of the mods enabled in a profile, or bring the one
    /// made from it up to date. Its settings are edited in the app.
    MakeCollection {
        /// 3 to 36 characters. An existing collection keeps its name.
        name: String,
        /// The profile, by name or id; the active one if not given.
        #[arg(long)]
        profile: Option<String>,
    },
    /// Write a collection from the Workshop to a .7z file that Vortex and
    /// `install-local` install. Nothing is sent anywhere.
    ExportCollection {
        /// Its name or id.
        collection: String,
        file: std::path::PathBuf,
        /// Leave out what can't be packed instead of stopping.
        #[arg(long)]
        ignore_problems: bool,
    },
    /// Try a collection without touching the game: download its mods into the
    /// game's download folder (a later install reuses them), run every
    /// installer into a scratch folder phase by phase, and report.
    Rehearse {
        url: String,
        /// Scratch folder for the stand-in game folder and the report.
        #[arg(long)]
        work: std::path::PathBuf,
        /// Include the optional mods.
        #[arg(long)]
        optional: bool,
        /// Only download, don't run installers.
        #[arg(long)]
        download_only: bool,
        /// Don't download: rehearse with the archives already here.
        #[arg(long)]
        no_download: bool,
        /// Only the first n members.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Deploy enabled mods into the game folder.
    Deploy,
    /// Remove everything this app deployed.
    Purge,
    /// Write a support bundle (logs, crash reports, settings without secrets,
    /// state summaries) to attach to a bug report. Nothing is sent.
    SupportBundle,
    /// Look for a newer Vortex RS release on GitHub (nothing is downloaded).
    CheckUpdate {
        /// Include pre-releases (the Beta channel).
        #[arg(long)]
        beta: bool,
    },
    /// What "Import from Vortex" would bring over: the games Vortex manages,
    /// with their mods, profiles, downloads and deployed files. Vortex's
    /// database is read from a copy; nothing is imported or changed.
    ImportScan {
        /// Vortex's data folder (default: %APPDATA%\Vortex).
        #[arg(long)]
        from: Option<std::path::PathBuf>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let paths = vortex_core::state::AppPaths::default_location();
    vortex_core::crash::install_panic_hook(paths.log_dir(), "vortex-cli");
    let engine = match Engine::with_paths(paths) {
        Ok(e) => e,
        Err(e) => {
            // Most likely the app holds the data folder (one writer at a time).
            eprintln!("{e:#}");
            std::process::exit(2);
        }
    };
    // No game was ever chosen in the app, and there is no way to choose one here.
    if engine.snapshot().game.is_none() {
        engine.select_game("cyberpunk2077");
    }
    let _guard = init_logging(&engine.paths.log_dir());
    // Done when the folder was opened; what failed then fails again, now with a log.
    engine.paths.protect_secrets();
    match cli.command {
        Command::Status => status(&engine),
        Command::Login => {
            print!("Nexus Mods API key (from https://www.nexusmods.com/settings/api-keys): ");
            std::io::stdout().flush()?;
            let mut key = String::new();
            std::io::stdin().read_line(&mut key)?;
            engine.login(key);
            wait_until(&engine, |s| !s.logging_in, Duration::from_secs(30));
            let s = engine.snapshot();
            match (&s.user, &s.login_error) {
                (Some(u), _) => println!("Logged in as {} ({})", u.name, if u.is_premium { "Premium" } else { "free account" }),
                (None, Some(e)) => bail!("login failed: {e}"),
                _ => bail!("login timed out"),
            }
            Ok(())
        }
        Command::Mods => {
            let s = engine.snapshot();
            for m in s.game_state.mods.values() {
                println!(
                    "{} {:<60} {:<12} {}",
                    if m.enabled { "[x]" } else { "[ ]" },
                    m.name,
                    m.version.clone().unwrap_or_default(),
                    m.mod_type
                );
            }
            println!("{} mods", s.game_state.mods.len());
            Ok(())
        }
        Command::Profiles => {
            let s = engine.snapshot();
            let gs = &s.game_state;
            for p in gs.profiles_sorted() {
                let collection = p
                    .collection
                    .as_ref()
                    .map(|c| format!("  [{}]", gs.collections.get(c).map(|e| e.name.as_str()).unwrap_or(c)))
                    .unwrap_or_default();
                println!(
                    "{} {:<40} {:>5} of {} mods enabled  id {}{collection}",
                    if p.id == gs.active_profile { "*" } else { " " },
                    p.name,
                    gs.enabled_in(&p.id).len(),
                    gs.mods.len(),
                    p.id
                );
            }
            Ok(())
        }
        Command::SwitchProfile { profile } => {
            let id = engine.find_profile(&profile).ok_or_else(|| anyhow::anyhow!("no profile called \"{profile}\""))?;
            engine.block_on(engine.switch_profile_async(&id))?;
            engine.flush();
            for n in &engine.snapshot().notifications {
                println!("{}", n.text);
            }
            Ok(())
        }
        Command::Install { url, optional, profile } => {
            let target = vortex_core::profiles::ProfileTarget::parse(&profile)
                .ok_or_else(|| anyhow::anyhow!("--profile must be auto, current or new"))?;
            let started = Instant::now();
            let engine2 = engine.clone();
            let handle =
                std::thread::spawn(move || engine2.block_on(engine2.install_collection_async(url, optional, target)));
            let mut last = String::new();
            while !handle.is_finished() {
                std::thread::sleep(Duration::from_millis(500));
                let line = progress_line(&engine);
                if line != last {
                    println!("[{:>5}s] {line}", started.elapsed().as_secs());
                    last = line;
                }
            }
            let result = handle.join().expect("install thread");
            engine.flush();
            print_failures(&engine);
            result
        }
        Command::InstallLocal { folder, optional, profile } => {
            let target = vortex_core::profiles::ProfileTarget::parse(&profile)
                .ok_or_else(|| anyhow::anyhow!("--profile must be auto, current or new"))?;
            let started = Instant::now();
            let engine2 = engine.clone();
            let handle = std::thread::spawn(move || {
                engine2.block_on(engine2.install_collection_from_folder(folder, optional, target))
            });
            let mut last = String::new();
            while !handle.is_finished() {
                std::thread::sleep(Duration::from_millis(500));
                let line = progress_line(&engine);
                if line != last {
                    println!("[{:>5}s] {line}", started.elapsed().as_secs());
                    last = line;
                }
            }
            let result = handle.join().expect("install thread");
            engine.flush();
            print_failures(&engine);
            result
        }
        Command::Workshop => {
            for c in engine.snapshot().workshop.collections.values() {
                let uploaded = c.uploaded.as_ref().map(|u| format!("  {} revision {}", u.slug, u.revision)).unwrap_or_default();
                println!("{:<38} {:>5} mods  id {}{uploaded}", c.name, c.members.len(), c.id);
            }
            Ok(())
        }
        Command::MakeCollection { name, profile } => {
            let profile = match profile {
                Some(p) => engine.find_profile(&p).ok_or_else(|| anyhow::anyhow!("no profile called \"{p}\""))?,
                None => engine.snapshot().game_state.active_profile.clone(),
            };
            let made = engine.create_collection_from_profile(&profile, &name)?;
            let mods = engine.snapshot().workshop.collections[&made.id].members.len();
            println!("{} \"{}\": {mods} mods, id {}", if made.updated { "Updated" } else { "Made" }, made.name, made.id);
            Ok(())
        }
        Command::ExportCollection { collection, file, ignore_problems } => {
            let id = {
                let s = engine.snapshot();
                let all = &s.workshop.collections;
                let found = all.values().find(|c| c.id == collection || c.name.eq_ignore_ascii_case(&collection));
                found.map(|c| c.id.clone()).ok_or_else(|| anyhow::anyhow!("no collection called \"{collection}\""))?
            };
            let done = engine.block_on(engine.export_collection_now(&id, &file, ignore_problems))?;
            for p in &done.problems {
                println!("Left out: {p}");
            }
            println!("Exported to {}", done.path.display());
            Ok(())
        }
        Command::Inspect { url } => {
            let report = engine.block_on(engine.inspect_collection(&url))?;
            engine.flush();
            print!("{report}");
            Ok(())
        }
        Command::Rehearse { url, work, optional, download_only, no_download, limit } => {
            let opts = vortex_core::collections::rehearse::RehearseOptions {
                include_optional: optional,
                download: !no_download,
                install: !download_only,
                work: work.clone(),
                limit,
            };
            let log: std::sync::Arc<dyn Fn(String) + Send + Sync> = std::sync::Arc::new(|line| println!("{line}"));
            let report = engine.block_on(engine.rehearse_collection(&url, opts, log))?;
            engine.flush();
            print!("{report}");
            println!("Report: {}", work.join("rehearsal.json").display());
            Ok(())
        }
        Command::Deploy => {
            let s = engine.block_on(engine.deploy_now())?;
            let r = &s.report;
            println!(
                "Deployed in {:.1}s: {} linked, {} removed, {} unchanged, {} conflicts",
                s.took.as_secs_f32(),
                r.linked,
                r.removed,
                r.unchanged,
                r.conflicts
            );
            for w in &r.warnings {
                println!("  ! {w}");
            }
            Ok(())
        }
        Command::Purge => {
            engine.purge();
            std::thread::sleep(Duration::from_millis(200));
            wait_until(&engine, |s| s.activity.is_none(), Duration::from_secs(600));
            for n in &engine.snapshot().notifications {
                println!("{}", n.text);
            }
            Ok(())
        }
        Command::SupportBundle => {
            engine.flush();
            let path = vortex_core::support::create_bundle(&engine.paths, &[])?;
            println!("Support bundle saved: {}", path.display());
            Ok(())
        }
        Command::ImportScan { from } => {
            use vortex_core::import::vortex::{VortexData, VortexLocation, summarize};
            let Some(location) = from.map(|userdata| VortexLocation { userdata }).or_else(VortexLocation::default_location) else {
                bail!("Vortex's data folder can't be found");
            };
            if !location.exists() {
                bail!("Vortex's data wasn't found at {}", location.db().display());
            }
            let data = VortexData::load(&location, &engine.paths.root.join("tmp"))?;
            let games = summarize(&data);
            for g in &games {
                println!(
                    "{:<28} {:<16} mods {:>5}  collections {:>3}  profiles {:>3}  downloads {:>5}  deployed {:>6}{}",
                    g.name,
                    g.id,
                    g.mods,
                    g.collections,
                    g.profiles,
                    g.downloads,
                    g.deployed,
                    if g.supported { "" } else { "  (not supported yet)" }
                );
            }
            println!("{} games", games.len());
            Ok(())
        }
        Command::CheckUpdate { beta } => {
            use vortex_core::updater::{CURRENT_VERSION, UpdateChannel, UpdateClient};
            let channel = if beta { UpdateChannel::Beta } else { UpdateChannel::Stable };
            let client = UpdateClient::new()?;
            match engine.block_on(client.check(channel, CURRENT_VERSION))? {
                Some(offer) => {
                    println!("Vortex RS {} is available (running {CURRENT_VERSION}): {}", offer.version, offer.page);
                    println!();
                    println!("{}", offer.notes_markdown());
                }
                None => println!("Vortex RS {CURRENT_VERSION} is up to date ({} has no newer release)", client.repo()),
            }
            Ok(())
        }
    }
}

fn status(engine: &Engine) -> Result<()> {
    std::thread::sleep(Duration::from_millis(100));
    wait_until(engine, |s| !s.logging_in, Duration::from_secs(15));
    let s = engine.snapshot();
    println!("Data folder: {}", engine.paths.root.display());
    match &s.game {
        Some(g) => println!(
            "Game: {} at {}",
            g.name,
            g.dir.as_ref().map(|d| d.display().to_string()).unwrap_or_else(|| "(not found)".into())
        ),
        None => println!("Game: none"),
    }
    match (&s.user, &s.login_error) {
        (Some(u), _) => println!("Nexus: {} ({})", u.name, if u.is_premium { "Premium" } else { "free account" }),
        (None, Some(e)) => println!("Nexus: login error: {e}"),
        (None, None) => println!("Nexus: not logged in"),
    }
    let enabled = s.game_state.mods.values().filter(|m| m.enabled).count();
    println!("Mods: {} installed, {} enabled", s.game_state.mods.len(), enabled);
    println!("Collections: {}", s.game_state.collections.len());
    println!("Downloads: {}", s.downloads.files.len());
    if let Some(g) = &s.game {
        println!("Staging folder: {}", engine.paths.staging(&g.id).display());
        let method = s.settings.deploy_methods.get(&g.id).and_then(|m| vortex_core::deploy::DeployMethod::from_id(m));
        println!("Deployment method: {}", method.map(|m| m.name()).unwrap_or("not chosen yet"));
    }
    for p in &s.state_problems {
        println!("Problem: {} could not be read ({}); deploy and purge refuse until it is restored", match p {
            vortex_core::storage_ops::StateProblem::Settings(_) => "the settings".to_string(),
            vortex_core::storage_ops::StateProblem::Game { game, .. } => format!("{game}'s mod list"),
        }, p.error());
    }
    Ok(())
}

fn progress_line(engine: &Engine) -> String {
    let s = engine.snapshot();
    let Some(i) = s.installs.last() else { return "starting…".into() };
    let mut bytes = 0u64;
    let mut total = 0u64;
    for d in &s.active_downloads {
        bytes += d.progress.received.load(Ordering::Relaxed);
        total += d.progress.total.load(Ordering::Relaxed);
    }
    let dl = if s.active_downloads.is_empty() {
        String::new()
    } else {
        format!(" | {} downloading {:.0}/{:.0} MB", s.active_downloads.len(), bytes as f64 / 1e6, total as f64 / 1e6)
    };
    format!(
        "{} r{} — {}{} | installed {}/{} | failed {} | skipped {} | not usable {} | phase {}{}{}",
        i.name,
        i.revision,
        i.stage.label(),
        if i.stage == InstallStage::Failed { format!(": {}", i.error.clone().unwrap_or_default()) } else { String::new() },
        i.count(MemberStatus::Installed),
        i.members.len(),
        i.count(MemberStatus::Failed) + i.count(MemberStatus::Manual),
        i.count(MemberStatus::Skipped),
        i.count(MemberStatus::Unusable),
        i.current_phase.map(|p| p.to_string()).unwrap_or_else(|| "-".into()),
        dl,
        s.activity.as_ref().map(|a| format!(" | {a}")).unwrap_or_default(),
    )
}

fn print_failures(engine: &Engine) {
    let s = engine.snapshot();
    if let Some(i) = s.installs.last() {
        for m in i.members.iter().filter(|m| matches!(m.status, MemberStatus::Failed | MemberStatus::Manual)) {
            println!("  ! {} {}: {}", m.name, m.version, m.message.clone().unwrap_or_default());
        }
        for m in i.members.iter().filter(|m| m.status == MemberStatus::Unusable) {
            println!("  - {} {} ({}): {}", m.name, m.version, m.status.label(), m.message.clone().unwrap_or_default());
        }
        if let Some(e) = &i.elapsed {
            println!("Took {:.1}s", e.as_secs_f32());
        }
    }
}

fn wait_until(engine: &Engine, f: impl Fn(&vortex_core::engine::Snapshot) -> bool, max: Duration) {
    let start = Instant::now();
    while start.elapsed() < max {
        if f(&engine.snapshot()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn init_logging(dir: &std::path::Path) -> Option<()> {
    use tracing_subscriber::EnvFilter;
    std::fs::create_dir_all(dir).ok()?;
    let file = std::fs::File::create(dir.join("vortex-cli.log")).ok()?;
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with_writer(std::sync::Mutex::new(file))
        .with_ansi(false)
        .init();
    Some(())
}
