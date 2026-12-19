//! Crash reports.
//!
//! Upstream writes `crashinfo.json` when it hits an unrecoverable error and
//! picks it up on the next start (`src/main/src/errorHandling.ts`,
//! `errorReporting.ts` `sendPendingCrashReport`), then sends it to Nexus Mods.
//! Vortex RS sends nothing: a panic writes a plain-text report (message,
//! where, backtrace, version, OS) into the logs folder, and the next start
//! shows it with "Open folder", so the user can attach it to a bug report.
//! Native crashes (no panic) are not caught; upstream has minidumps for those.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use chrono::{DateTime, Local, Utc};

/// Lists the reports the next start hasn't shown yet, one file name a line.
pub const PENDING_FILE: &str = "crash-pending.txt";
/// Older reports are deleted beyond this many.
const KEEP: usize = 20;

/// "Windows 11 Pro 24H2 (build 26100.2605), x86_64" and the like.
pub fn os_description() -> String {
    format!("{}, {}", os_name(), std::env::consts::ARCH)
}

#[cfg(windows)]
fn os_name() -> String {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion") else {
        return "Windows".into();
    };
    let text = |name: &str| key.get_value::<String, _>(name).ok().filter(|s| !s.is_empty());
    let build = text("CurrentBuildNumber").unwrap_or_default();
    let mut product = text("ProductName").unwrap_or_else(|| "Windows".into());
    // ProductName still says "Windows 10" on Windows 11.
    if build.parse::<u32>().is_ok_and(|b| b >= 22000) {
        product = product.replace("Windows 10", "Windows 11");
    }
    let release = text("DisplayVersion").or_else(|| text("ReleaseId")).map(|r| format!(" {r}")).unwrap_or_default();
    let ubr = key.get_value::<u32, _>("UBR").map(|u| format!(".{u}")).unwrap_or_default();
    format!("{product}{release} (build {build}{ubr})")
}

#[cfg(target_os = "linux")]
fn os_name() -> String {
    std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("PRETTY_NAME=").map(|v| v.trim_matches('"').to_string())))
        .unwrap_or_else(|| "Linux".into())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn os_name() -> String {
    std::env::consts::OS.into()
}

/// What a panic left to know.
#[derive(Debug, Clone)]
pub struct PanicReport {
    pub program: String,
    pub version: String,
    pub os: String,
    pub time: DateTime<Utc>,
    pub thread: String,
    pub message: String,
    pub location: Option<String>,
    pub backtrace: String,
}

impl PanicReport {
    pub fn capture(program: &str, info: &std::panic::PanicHookInfo<'_>) -> Self {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(no message)".into());
        Self {
            program: program.to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            os: os_description(),
            time: Utc::now(),
            thread: std::thread::current().name().unwrap_or("(unnamed)").to_string(),
            message,
            location: info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column())),
            backtrace: backtrace(),
        }
    }

    pub fn render(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "Vortex RS crash report");
        let _ = writeln!(s);
        let _ = writeln!(s, "Program:  {} {}", self.program, self.version);
        let _ = writeln!(s, "Time:     {} ({})", self.time.to_rfc3339(), self.time.with_timezone(&Local).format("%Y-%m-%d %H:%M:%S %z"));
        let _ = writeln!(s, "OS:       {}", self.os);
        let _ = writeln!(s, "Thread:   {}", self.thread);
        let _ = writeln!(s, "Location: {}", self.location.as_deref().unwrap_or("unknown"));
        let _ = writeln!(s);
        let _ = writeln!(s, "Message:");
        let _ = writeln!(s, "{}", self.message);
        let _ = writeln!(s);
        let _ = writeln!(s, "Backtrace:");
        let _ = write!(s, "{}", self.backtrace);
        s
    }
}

/// Each frame with its symbol where one is known, and always its module and
/// offset, so a release build's report can be matched with its symbols
/// (published with the release) later.
fn backtrace() -> String {
    // (module+offset, [(symbol, "at file:line")]) per frame; inlined
    // functions share their frame.
    let mut frames: Vec<(String, Vec<(String, String)>)> = Vec::new();
    backtrace::trace(|frame| {
        let ip = frame.ip() as usize;
        let base = frame.module_base_address().map(|b| b as usize);
        let place = match base {
            Some(b) => format!("{}+0x{:x}", module_name(b).unwrap_or_else(|| "module".into()), ip.wrapping_sub(b)),
            None => format!("0x{ip:x}"),
        };
        let mut symbols = Vec::new();
        backtrace::resolve_frame(frame, |symbol| {
            let name = symbol.name().map(|n| n.to_string()).unwrap_or_default();
            if name.is_empty() {
                return;
            }
            let at = match (symbol.filename(), symbol.lineno()) {
                (Some(f), Some(l)) => format!("\n             at {}:{l}", f.display()),
                _ => String::new(),
            };
            symbols.push((name, at));
        });
        frames.push((place, symbols));
        frames.len() < 200
    });
    // Start at the code that panicked: drop this hook and the panic machinery
    // above it (when there are symbols to tell them by).
    let machinery = |name: &str| {
        [
            "core::panicking::",
            "std::panicking::",
            "std::sys::backtrace::",
            "rust_begin_unwind",
            "backtrace::",
            "vortex_core::crash::backtrace",
            "vortex_core::crash::PanicReport::capture",
            "vortex_core::crash::install_panic_hook",
        ]
        .iter()
        .any(|p| name.starts_with(p))
    };
    let skip = frames.iter().take_while(|(_, symbols)| !symbols.is_empty() && symbols.iter().all(|(name, _)| machinery(name))).count();
    let mut out = String::new();
    for (index, (place, symbols)) in frames.iter().skip(skip).enumerate() {
        if symbols.is_empty() {
            let _ = writeln!(out, "{index:>4}: {place}");
        }
        for (name, at) in symbols {
            let _ = writeln!(out, "{index:>4}: {place} {name}{at}");
        }
    }
    out
}

/// The file name of the module loaded at `base` (the exe or a dll).
#[cfg(windows)]
fn module_name(base: usize) -> Option<String> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
    let mut buf = [0u16; 520];
    // SAFETY: `base` is a module base address reported by the unwinder, which
    // is the module's HMODULE; the buffer length is passed along.
    let n = unsafe { GetModuleFileNameW(base as _, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 {
        return None;
    }
    let path = String::from_utf16_lossy(&buf[..n]);
    Path::new(&path).file_name().map(|f| f.to_string_lossy().into_owned())
}

#[cfg(not(windows))]
fn module_name(_base: usize) -> Option<String> {
    None
}

static SEQ: AtomicU32 = AtomicU32::new(0);

/// Write `report` into `dir` and list it for the next start.
pub fn write_report(dir: &Path, report: &PanicReport) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let name = format!(
        "crash-{}-{}-{}.txt",
        report.time.with_timezone(&Local).format("%Y%m%d-%H%M%S"),
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let path = dir.join(&name);
    std::fs::write(&path, report.render())?;
    let mut pending = std::fs::OpenOptions::new().create(true).append(true).open(dir.join(PENDING_FILE))?;
    writeln!(pending, "{name}")?;
    prune(dir);
    Ok(path)
}

/// Record every panic, from any thread, in `log_dir`. Call once, early. The
/// previous hook still runs (it prints to stderr).
pub fn install_panic_hook(log_dir: PathBuf, program: &'static str) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let report = PanicReport::capture(program, info);
        match write_report(&log_dir, &report) {
            Ok(path) => tracing::error!(report = %path.display(), "panic: {}", report.message),
            Err(e) => tracing::error!("panic: {} (the crash report could not be written: {e})", report.message),
        }
        previous(info);
    }));
}

/// A report from an earlier run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashReport {
    pub path: PathBuf,
    /// The panic message's first line.
    pub message: String,
    /// When, as written in the report.
    pub time: Option<String>,
}

impl CrashReport {
    fn read(path: PathBuf) -> Option<Self> {
        let text = std::fs::read_to_string(&path).ok()?;
        let time = text.lines().find_map(|l| l.strip_prefix("Time:")).map(|t| {
            let t = t.trim();
            t.split_once(" (").map_or(t, |(_, local)| local.trim_end_matches(')')).to_string()
        });
        let message = text
            .lines()
            .skip_while(|l| *l != "Message:")
            .nth(1)
            .unwrap_or("")
            .to_string();
        Some(Self { path, message, time })
    }
}

/// The reports written since the last call (the previous runs' crashes), and
/// forget them, so each is shown once. Missing files are skipped.
pub fn take_pending(dir: &Path) -> Vec<CrashReport> {
    let list = dir.join(PENDING_FILE);
    let Ok(text) = std::fs::read_to_string(&list) else { return Vec::new() };
    let _ = std::fs::remove_file(&list);
    text.lines()
        .map(str::trim)
        .filter(|n| n.starts_with("crash-") && n.ends_with(".txt") && !n.contains(['/', '\\']))
        .filter_map(|n| CrashReport::read(dir.join(n)))
        .collect()
}

/// Every crash report in `dir`, newest first.
pub fn list(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("crash-") && n.ends_with(".txt") && n != PENDING_FILE
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    files.into_iter().map(|(_, p)| p).collect()
}

fn prune(dir: &Path) {
    for old in list(dir).into_iter().skip(KEEP) {
        let _ = std::fs::remove_file(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(message: &str) -> PanicReport {
        PanicReport {
            program: "vortex-rs".into(),
            version: "0.1.0".into(),
            os: os_description(),
            time: Utc::now(),
            thread: "main".into(),
            message: message.into(),
            location: Some("crates/vortex-app/src/app.rs:1:1".into()),
            backtrace: backtrace(),
        }
    }

    #[test]
    fn a_report_names_version_os_place_and_frames() {
        let text = report("index out of bounds").render();
        assert!(text.contains("Program:  vortex-rs 0.1.0"), "{text}");
        assert!(text.contains(&format!("OS:       {}", os_description())));
        assert!(text.contains("Location: crates/vortex-app/src/app.rs:1:1"));
        assert!(text.contains("Message:\nindex out of bounds\n"));
        let frames = text.split("Backtrace:\n").nth(1).unwrap();
        assert!(frames.lines().count() > 3, "{frames}");
        // This test's own frame resolves to a name (debug info in test builds).
        assert!(frames.contains("a_report_names_version_os_place_and_frames"), "{frames}");
        #[cfg(windows)]
        assert!(frames.contains(".exe+0x"), "module and offset: {frames}");
    }

    #[test]
    fn os_description_is_specific() {
        let os = os_description();
        assert!(os.ends_with(std::env::consts::ARCH), "{os}");
        #[cfg(windows)]
        assert!(os.starts_with("Windows") && os.contains("(build "), "{os}");
    }

    #[test]
    fn pending_reports_are_shown_once() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_report(dir.path(), &report("first")).unwrap();
        let b = write_report(dir.path(), &report("second\nmore")).unwrap();
        assert_ne!(a, b);
        let pending = take_pending(dir.path());
        assert_eq!(pending.iter().map(|r| r.message.as_str()).collect::<Vec<_>>(), ["first", "second"]);
        assert_eq!(pending[0].path, a);
        assert!(pending[0].time.as_deref().is_some_and(|t| t.len() >= 19), "{:?}", pending[0].time);
        assert!(take_pending(dir.path()).is_empty());
        // The reports stay for the support bundle.
        assert_eq!(list(dir.path()).len(), 2);
    }

    #[test]
    fn old_reports_are_pruned() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..KEEP + 3 {
            write_report(dir.path(), &report(&format!("panic {i}"))).unwrap();
        }
        assert_eq!(list(dir.path()).len(), KEEP);
        // A listed report that was pruned is skipped, not an error.
        assert_eq!(take_pending(dir.path()).len(), KEEP);
    }

    #[test]
    fn the_pending_list_cant_point_outside_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PENDING_FILE), "..\\crash-x.txt\n../crash-y.txt\nnotes.txt\n").unwrap();
        assert!(take_pending(dir.path()).is_empty());
    }
}
