//! Taking over an existing setup: import from Vortex, Mod Organizer and
//! Nexus Mod Manager.
//!
//! Each tool is a wizard as upstream's import dialogs are: Start (what will
//! happen), Setup (what to import), Working (progress) and Review (what was
//! done, with a log). [`ImportView`] is the dialog's state in the snapshot;
//! the engine side is in `session.rs`, the tools' own logic in their modules.

pub mod mo2;
pub mod nmm;
pub mod vortex;
pub mod vortex_db;
mod session;

pub(crate) use session::Session;

use std::path::{Path, PathBuf};

/// Which import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportTool {
    #[default]
    Vortex,
    ModOrganizer,
    Nmm,
}

impl ImportTool {
    pub fn title(self) -> &'static str {
        match self {
            Self::Vortex => "Import from Vortex",
            Self::ModOrganizer => "Mod Organizer (MO) Migration Tool",
            Self::Nmm => "Nexus Mod Manager (NMM) Import Tool",
        }
    }
    /// For file names (the import log).
    pub fn slug(self) -> &'static str {
        match self {
            Self::Vortex => "vortex",
            Self::ModOrganizer => "mo",
            Self::Nmm => "nmm",
        }
    }
}

/// The wizard's steps (upstream: Start, Setup, Import, Review).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportStep {
    #[default]
    Start,
    Setup,
    Working,
    Review,
}

impl ImportStep {
    pub const ALL: [ImportStep; 4] = [Self::Start, Self::Setup, Self::Working, Self::Review];
    pub fn title(self) -> &'static str {
        match self {
            Self::Start => "Start",
            Self::Setup => "Setup",
            Self::Working => "Import",
            Self::Review => "Review",
        }
    }
    pub fn description(self) -> &'static str {
        match self {
            Self::Start => "Introduction",
            Self::Setup => "Select what to import",
            Self::Working => "Copying and linking",
            Self::Review => "Import result",
        }
    }
}

/// One thing that can be imported: a game (Vortex), a mod (MO) or an
/// archive (NMM).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImportRow {
    pub id: String,
    /// One per column of [`ImportView::columns`].
    pub cells: Vec<String>,
    pub selected: bool,
    /// It can be imported at all.
    pub selectable: bool,
    /// Why not, or what to know (shown beside the row).
    pub note: Option<String>,
}

/// A switch in the dialog.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImportOption {
    pub id: String,
    pub label: String,
    pub hint: Option<String>,
    pub value: bool,
    /// Shown on the Review step (NMM's "Install imported mods").
    pub on_review: bool,
}

/// Where to import from: an MO2 instance or an NMM setup.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImportSource {
    pub id: String,
    pub label: String,
    pub detail: String,
}

/// Disk space for the import (NMM: the archives are copied).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImportSpace {
    pub needed: u64,
    pub free: u64,
    pub drive: String,
}

impl ImportSpace {
    pub fn enough(&self) -> bool {
        self.needed <= self.free
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ImportProgress {
    pub done: usize,
    pub total: usize,
    pub text: String,
}

impl ImportProgress {
    pub fn fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { (self.done as f32 / self.total as f32).min(1.0) }
    }
}

/// The import dialog.
#[derive(Debug, Clone, Default)]
pub struct ImportView {
    pub tool: ImportTool,
    pub step: ImportStep,
    /// What the Start step says: paragraphs, then the points in `bullets`.
    pub intro: Vec<String>,
    pub bullets: Vec<String>,
    /// Instances to pick from, and the picked one.
    pub sources: Vec<ImportSource>,
    pub source: Option<String>,
    pub sources_label: String,
    /// "Browse…" for an install that isn't listed (MO1, portable MO2).
    pub browse: Option<String>,
    pub columns: Vec<String>,
    pub rows: Vec<ImportRow>,
    pub options: Vec<ImportOption>,
    /// Shown above the list on Setup.
    pub setup_text: Option<String>,
    /// Reading what there is.
    pub busy: Option<String>,
    pub error: Option<String>,
    /// What has to change before the import can start ("Please close NMM").
    pub blockers: Vec<String>,
    pub space: Option<ImportSpace>,
    pub progress: Option<ImportProgress>,
    /// The import was asked to stop.
    pub cancelling: bool,
    pub summary: Vec<String>,
    pub failed: Vec<String>,
    pub log: Option<PathBuf>,
}

impl ImportView {
    pub fn selected(&self) -> usize {
        self.rows.iter().filter(|r| r.selected && r.selectable).count()
    }
    pub fn option(&self, id: &str) -> bool {
        self.options.iter().any(|o| o.id == id && o.value)
    }
    /// Whether the primary button goes on.
    pub fn can_next(&self) -> bool {
        match self.step {
            ImportStep::Start => self.busy.is_none(),
            ImportStep::Setup => {
                self.busy.is_none()
                    && self.error.is_none()
                    && self.blockers.is_empty()
                    && self.selected() > 0
                    && self.space.as_ref().is_none_or(ImportSpace::enough)
            }
            ImportStep::Working => false,
            ImportStep::Review => true,
        }
    }
    /// The primary button (upstream: Setup, Start Import, Finish).
    pub fn next_label(&self) -> &'static str {
        match self.step {
            ImportStep::Start => "Setup",
            ImportStep::Setup => "Start Import",
            ImportStep::Working => "Importing…",
            ImportStep::Review => "Finish",
        }
    }
}

// ----- small helpers ---------------------------------------------------------------

/// An INI file as Qt (Mod Organizer) and the Windows profile API write it.
/// Sections and keys are looked up without case.
#[derive(Debug, Clone, Default)]
pub struct Ini {
    sections: Vec<(String, Vec<(String, String)>)>,
}

impl Ini {
    pub fn parse(text: &str) -> Self {
        let mut ini = Ini::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
                ini.sections.push((name.trim().to_string(), Vec::new()));
                continue;
            }
            let Some((key, value)) = line.split_once('=') else { continue };
            if ini.sections.is_empty() {
                ini.sections.push((String::new(), Vec::new()));
            }
            let section = ini.sections.last_mut().expect("a section");
            section.1.push((key.trim().to_string(), qt_value(value)));
        }
        ini
    }

    pub fn get(&self, section: &str, key: &str) -> Option<String> {
        self.sections
            .iter()
            .filter(|(s, _)| s.eq_ignore_ascii_case(section))
            .flat_map(|(_, entries)| entries.iter())
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.clone())
    }

    pub fn is_empty(&self) -> bool {
        self.sections.iter().all(|(_, e)| e.is_empty())
    }
}

/// A value as Qt writes it: maybe quoted, `\\` and `\"` escaped, paths as
/// `@ByteArray(...)`.
fn qt_value(raw: &str) -> String {
    let raw = raw.trim();
    let raw = raw.strip_prefix('"').and_then(|r| r.strip_suffix('"')).unwrap_or(raw);
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('\\', Some('\\')) | ('\\', Some('"')) => out.push(chars.next().expect("peeked")),
            _ => out.push(c),
        }
    }
    match out.strip_prefix("@ByteArray(").and_then(|r| r.strip_suffix(')')) {
        Some(inner) => inner.to_string(),
        None => out,
    }
}

pub fn read_ini_file(path: &Path) -> anyhow::Result<Ini> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(Ini::parse(text.trim_start_matches('\u{feff}')))
}

/// Two paths name the same place (no case, either separator, no trailing one).
pub fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").trim_end_matches('\\').to_lowercase();
    norm(a) == norm(b)
}

/// "1.4 GB".
pub fn size_text(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 { format!("{n} B") } else { format!("{v:.1} {}", UNITS[unit]) }
}

/// Free space on the drive holding `path` (or its nearest existing parent).
pub fn free_space(path: &Path) -> Option<u64> {
    let existing = crate::storage::nearest_existing(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = existing.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut free: u64 = 0;
        // SAFETY: a NUL-terminated path and a valid out pointer; the other
        // outputs are optional.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 { Some(free) } else { None }
    }
    #[cfg(not(windows))]
    {
        let _ = existing;
        None
    }
}

/// Is a program with one of these executable names (no case) running?
pub fn running(exe_names: &[&str]) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
        };
        let mut found = false;
        // SAFETY: plain Win32 calls on an owned, zeroed buffer; the snapshot
        // handle is closed.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot, &mut entry) != 0;
            while more && !found {
                let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                found = exe_names.iter().any(|n| n.eq_ignore_ascii_case(&name));
                more = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        found
    }
    #[cfg(not(windows))]
    {
        let _ = exe_names;
        false
    }
}

/// The import's log (upstream `TraceImport`), kept in Vortex RS's log
/// folder rather than next to what was imported from.
pub(crate) struct TraceLog {
    pub path: PathBuf,
    lines: Vec<String>,
}

impl TraceLog {
    pub fn new(log_dir: &Path, tool: ImportTool) -> Self {
        let name = format!("import-{}-{}.log", tool.slug(), chrono::Local::now().format("%Y%m%d-%H%M%S"));
        Self { path: log_dir.join(name), lines: Vec::new() }
    }
    pub fn log(&mut self, level: &str, text: impl AsRef<str>) {
        self.lines.push(format!("{} [{level}] {}", chrono::Local::now().format("%H:%M:%S"), text.as_ref()));
    }
    pub fn finish(&self) -> Option<PathBuf> {
        std::fs::create_dir_all(self.path.parent()?).ok()?;
        std::fs::write(&self.path, self.lines.join("\n") + "\n").ok()?;
        Some(self.path.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_qt_ini_files() {
        let ini = Ini::parse(
            "[General]\ngameName=Skyrim Special Edition\ngamePath=@ByteArray(C:\\\\Games\\\\Skyrim)\ncategory=\"42,\"\n\n[installedFiles]\n1\\fileid=5\n",
        );
        assert_eq!(ini.get("general", "GAMENAME").as_deref(), Some("Skyrim Special Edition"));
        assert_eq!(ini.get("General", "gamePath").as_deref(), Some("C:\\Games\\Skyrim"));
        assert_eq!(ini.get("General", "category").as_deref(), Some("42,"));
        assert_eq!(ini.get("installedFiles", "1\\fileid").as_deref(), Some("5"));
        assert_eq!(ini.get("Settings", "x"), None);
        assert!(Ini::parse("; nothing\n[Empty]\n").is_empty());
    }

    #[test]
    fn helpers() {
        assert!(same_path(Path::new("C:/Games/Skyrim/"), Path::new("c:\\games\\skyrim")));
        assert_eq!(size_text(512), "512 B");
        assert_eq!(size_text(1536 * 1024 * 1024), "1.5 GB");
        assert!(free_space(&std::env::temp_dir()).is_some() || !cfg!(windows));
        assert!(!running(&["surely-not-running-anywhere.exe"]));
        let view = ImportView {
            step: ImportStep::Setup,
            rows: vec![ImportRow { id: "a".into(), selected: true, selectable: true, ..Default::default() }],
            ..Default::default()
        };
        assert!(view.can_next());
        let blocked = ImportView { blockers: vec!["Please close NMM".into()], ..view.clone() };
        assert!(!blocked.can_next());
        let full = ImportView { space: Some(ImportSpace { needed: 2, free: 1, drive: "C:".into() }), ..view };
        assert!(!full.can_next());
    }
}
