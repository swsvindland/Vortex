//! Reading Vortex RS's own logs for "View Logs" (upstream
//! `diagnostics_files/util/loadVortexLogs.ts`).
//!
//! The app logs to `<data>/logs/vortex-rs.log` and keeps the previous run's
//! as `vortex-rs.previous.log`, so each file is one session. Lines are
//! `tracing`'s: `2026-12-18T10:00:00.123456Z  INFO target: message`; a
//! message over several lines continues without that prefix (upstream drops
//! such lines; here they stay with the entry they belong to).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};

/// Upstream `LogLevel` (trace counts as debug).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LogLevel {
    Debug,
    Info,
    Warn,
    Error,
}

impl LogLevel {
    pub const ALL: [LogLevel; 4] = [LogLevel::Debug, LogLevel::Info, LogLevel::Warn, LogLevel::Error];

    /// Upstream's name for it (`line.type`).
    pub fn name(self) -> &'static str {
        match self {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        }
    }

    /// The filter checkbox's label.
    pub fn label(self) -> &'static str {
        match self {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "TRACE" | "DEBUG" => LogLevel::Debug,
            "INFO" => LogLevel::Info,
            "WARN" => LogLevel::Warn,
            "ERROR" => LogLevel::Error,
            _ => return None,
        })
    }
}

/// Upstream `ILog`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub lineno: usize,
    pub time: String,
    pub level: LogLevel,
    pub text: String,
}

/// Upstream `ISession`: one run of the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    pub logs: Vec<LogLine>,
    pub file: PathBuf,
}

impl Session {
    pub fn errors(&self) -> usize {
        self.logs.iter().filter(|l| l.level == LogLevel::Error).count()
    }
}

/// Without terminal colour codes.
fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// `time`, `level`, `rest` of a line that starts an entry.
fn split_line(line: &str) -> Option<(&str, LogLevel, &str)> {
    let (time, rest) = line.split_once(' ')?;
    // An RFC 3339 time, as `tracing` writes it.
    if time.len() < 20 || !time.as_bytes()[0].is_ascii_digit() || time.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let rest = rest.trim_start();
    let (level, text) = rest.split_once(' ').unwrap_or((rest, ""));
    Some((time, LogLevel::parse(level)?, text))
}

/// The entries of a log file's text.
pub fn parse(text: &str) -> Vec<LogLine> {
    let mut out: Vec<LogLine> = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line = strip_ansi(raw.trim_end_matches('\r'));
        match split_line(&line) {
            Some((time, level, rest)) => out.push(LogLine { lineno: idx, time: time.to_string(), level, text: rest.to_string() }),
            None => {
                if let Some(last) = out.last_mut()
                    && !line.is_empty()
                {
                    last.text.push('\n');
                    last.text.push_str(&line);
                }
            }
        }
    }
    out
}

/// The sessions in the logs folder, newest first (sessions of one line or
/// none are left out, as upstream does).
pub fn load(dir: &Path) -> Result<Vec<Session>> {
    let mut sessions = Vec::new();
    let entries = std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if !(name.starts_with("vortex-rs") && name.ends_with(".log")) {
            continue;
        }
        let path = entry.path();
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        let logs = parse(&String::from_utf8_lossy(&bytes));
        if logs.len() < 2 {
            continue;
        }
        let time = |l: &LogLine| DateTime::parse_from_rfc3339(&l.time).ok().map(|t| t.with_timezone(&Utc));
        let (Some(from), Some(to)) = (time(&logs[0]), logs.iter().rev().find_map(time)) else { continue };
        sessions.push(Session { from, to, logs, file: path });
    }
    sessions.sort_by_key(|s| std::cmp::Reverse(s.from));
    Ok(sessions)
}

/// "Copy to Clipboard": the lines shown, as upstream copies them.
pub fn clipboard_text<'a>(lines: impl IntoIterator<Item = &'a LogLine>) -> String {
    let eol = if cfg!(windows) { "\r\n" } else { "\n" };
    lines.into_iter().map(|l| format!("{} - {}: {}", l.time, l.level.name(), l.text)).collect::<Vec<_>>().join(eol)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "2026-12-18T10:00:00.000001Z  INFO vortex_rs: starting Vortex RS version=\"0.1.0\"\n\
2026-12-18T10:00:01.5Z DEBUG vortex_core::engine: loaded\n\
2026-12-18T10:00:02Z  WARN vortex_core::deploy: \x1b[1mslow\x1b[0m disk\n\
2026-12-18T10:00:03Z ERROR vortex_core::install: failed: archive damaged\n\
caused by: CRC mismatch\n\
\n\
2026-12-18T10:05:00Z TRACE vortex_core::ipc: bye\n";

    #[test]
    fn lines_levels_and_continuations() {
        let lines = parse(LOG);
        assert_eq!(lines.iter().map(|l| l.level).collect::<Vec<_>>(), [
            LogLevel::Info,
            LogLevel::Debug,
            LogLevel::Warn,
            LogLevel::Error,
            LogLevel::Debug
        ]);
        assert_eq!(lines[0].text, "vortex_rs: starting Vortex RS version=\"0.1.0\"");
        assert_eq!(lines[2].text, "vortex_core::deploy: slow disk");
        assert_eq!(lines[3].text, "vortex_core::install: failed: archive damaged\ncaused by: CRC mismatch");
        assert_eq!(lines[3].time, "2026-12-18T10:00:03Z");
        let copied = clipboard_text(lines.iter().filter(|l| l.level == LogLevel::Error));
        assert_eq!(copied.replace("\r\n", "\n"), "2026-12-18T10:00:03Z - error: vortex_core::install: failed: archive damaged\ncaused by: CRC mismatch");
    }

    #[test]
    fn one_session_per_file_newest_first() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("vortex-rs.log"), LOG).unwrap();
        std::fs::write(
            tmp.path().join("vortex-rs.previous.log"),
            "2026-12-17T09:00:00Z  INFO a: one\r\n2026-12-17T09:30:00Z ERROR a: two\r\n",
        )
        .unwrap();
        std::fs::write(tmp.path().join("vortex-cli.log"), LOG).unwrap();
        std::fs::write(tmp.path().join("vortex-rs.crash.log"), "2026-12-18T10:00:00Z  INFO only one line\n").unwrap();
        let sessions = load(tmp.path()).unwrap();
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].from.to_rfc3339(), "2026-12-18T10:00:00.000001+00:00");
        assert_eq!(sessions[0].to.to_rfc3339(), "2026-12-18T10:05:00+00:00");
        assert_eq!((sessions[0].errors(), sessions[1].errors()), (1, 1));
        assert!(sessions[1].file.ends_with("vortex-rs.previous.log"));
        assert!(load(&tmp.path().join("missing")).is_err());
    }
}
