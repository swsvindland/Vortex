//! Small filesystem helpers shared by install and deploy.

use std::fs;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Write JSON atomically (temp file + rename) so a crash never leaves a torn file.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // A name of its own per write: two threads saving the same file (the
    // settings) must not rename each other's half-written temp file.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!(
        "{}.{}-{n}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("json"),
        std::process::id()
    ));
    {
        let mut f = std::io::BufWriter::new(fs::File::create(&tmp)?);
        serde_json::to_writer_pretty(&mut f, value)?;
        f.flush()?;
        f.get_ref().sync_all()?;
    }
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    }).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => {
            // Files edited by hand on Windows often start with a UTF-8 BOM.
            let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
            Ok(Some(serde_json::from_slice(body).with_context(|| format!("parsing {}", path.display()))?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Hardlink `src` to `dst`, replacing `dst` if it exists.
pub fn hardlink(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::hard_link(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            fs::remove_file(dst)?;
            fs::hard_link(src, dst)
        }
        Err(e) => Err(e),
    }
}

/// Move a file, falling back to copy+delete across volumes.
pub fn move_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::copy(src, dst)?;
            fs::remove_file(src)
        }
    }
}

/// Can `a` and `b` be hardlinked together (same volume)? Probes by linking a temp file.
pub fn can_hardlink(staging: &Path, target: &Path) -> bool {
    let probe_src = staging.join(".vortex-link-probe");
    let probe_dst = target.join(".vortex-link-probe");
    let ok = fs::create_dir_all(staging).is_ok()
        && fs::write(&probe_src, b"probe").is_ok()
        && fs::hard_link(&probe_src, &probe_dst).is_ok();
    let _ = fs::remove_file(&probe_dst);
    let _ = fs::remove_file(&probe_src);
    ok
}

/// Remove `dir` and empty parents up to (not including) `stop`.
pub fn remove_empty_dirs_up_to(dir: &Path, stop: &Path) {
    let mut cur = Some(dir);
    while let Some(d) = cur {
        if d == stop || !d.starts_with(stop) {
            break;
        }
        if fs::remove_dir(d).is_err() {
            break; // not empty or gone
        }
        cur = d.parent();
    }
}

/// Rename `from` to `to`, failing with `AlreadyExists` rather than replacing
/// whatever is at `to` (std's `rename` replaces it). Used wherever the file at
/// `to` may belong to the user.
pub fn rename_no_clobber(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
        let (from, to) = (wide(from), wide(to));
        // No MOVEFILE_REPLACE_EXISTING: fails with ERROR_ALREADY_EXISTS instead.
        // SAFETY: both buffers are NUL-terminated and outlive the call.
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        match fs::symlink_metadata(to) {
            Ok(_) => Err(std::io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::rename(from, to),
            Err(e) => Err(e),
        }
    }
}

/// NUL-terminated UTF-16 path for Win32 calls. Long absolute paths get the
/// `\\?\` prefix, without which most calls stop at 260 characters.
#[cfg(windows)]
fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    let s = p.as_os_str();
    let mut out: Vec<u16> = Vec::with_capacity(s.len() + 8);
    let unc = s.encode_wide().take(2).eq([b'\\' as u16; 2]);
    if s.len() > 240 && p.is_absolute() && !unc {
        out.extend(r"\\?\".encode_utf16());
        out.extend(s.encode_wide().map(|c| if c == b'/' as u16 { b'\\' as u16 } else { c }));
    } else {
        out.extend(s.encode_wide());
    }
    out.push(0);
    out
}

/// Turn a relative path from an installer, a collection or a mod's metadata
/// into a native relative path that stays inside whatever folder it is joined
/// to. Both `/` and `\` separate. `.` and empty parts are dropped, `..` steps
/// back within the path. `None` when it would climb out, or when a part could
/// name something else on Windows: a drive (`C:`), an NTFS stream (`a:b`), or
/// a name Windows trims to nothing or to `..` (`...`, `.. `).
pub fn confined_rel(rel: &str) -> Option<std::path::PathBuf> {
    let mut parts: Vec<&str> = Vec::new();
    for part in rel.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p if p.contains(':') || p.trim_end_matches(['.', ' ']).is_empty() => return None,
            p => parts.push(p),
        }
    }
    Some(parts.iter().collect())
}

/// Make a string safe as a single path component on every platform.
pub fn sanitize_file_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_end_matches('.').to_string();
    if trimmed.is_empty() { "_".to_string() } else { trimmed }
}

/// The longest mod name a staging folder name starts with. Windows refuses
/// a file name over 255 characters, and collections have mods named with
/// several hundred (a list of every mod a patch covers).
pub const MAX_FOLDER_NAME: usize = 100;

/// `name` cut to `max` characters, without a dangling separator at the end.
pub fn shorten_name(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        return name.to_string();
    }
    let cut: String = name.chars().take(max).collect();
    let cut = cut.trim_end_matches([' ', '.', '-', '_']).to_string();
    if cut.is_empty() { "_".to_string() } else { cut }
}

/// What a file's path alone tells (Windows `GetFileInformationByName`): no
/// handle is opened, so no virus scanner looks at the file. Deploys check
/// every deployed file this way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathStat {
    pub volume: u64,
    pub file_id: [u8; 16],
    pub size: u64,
    /// Last write, in nanoseconds since 1970 (as `Metadata::modified`).
    pub mtime_ns: Option<u64>,
    /// A plain file: not a folder, not a link or other reparse point.
    pub plain_file: bool,
}

impl PathStat {
    /// The same file: one of its hard links, or the path itself.
    pub fn same_file(&self, other: &PathStat) -> bool {
        self.volume == other.volume && self.file_id == other.file_id
    }
}

/// [`PathStat`] for `path`. `None` when this Windows can't tell without
/// opening the file (before Windows 11 24H2, and on other systems): use
/// `fs::metadata` then.
#[cfg(windows)]
pub fn stat_by_name(path: &Path) -> Option<std::io::Result<PathStat>> {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};

    // FILE_STAT_BASIC_INFORMATION.
    #[repr(C)]
    #[allow(dead_code)]
    struct Info {
        file_id: i64,
        creation_time: i64,
        last_access_time: i64,
        last_write_time: i64,
        change_time: i64,
        allocation_size: i64,
        end_of_file: i64,
        file_attributes: u32,
        reparse_tag: u32,
        number_of_links: u32,
        device_type: u32,
        device_characteristics: u32,
        reserved: u32,
        volume_serial_number: i64,
        file_id_128: [u8; 16],
    }
    const FILE_STAT_BASIC_BY_NAME_INFO: i32 = 3;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    type GetInfo = unsafe extern "system" fn(*const u16, i32, *mut core::ffi::c_void, u32) -> i32;

    static API: OnceLock<Option<GetInfo>> = OnceLock::new();
    let api = (*API.get_or_init(|| {
        let names: [&[u8]; 2] = [b"kernelbase.dll\0", b"kernel32.dll\0"];
        names.iter().find_map(|dll| {
            let wide_dll: Vec<u16> = dll.iter().map(|&b| b as u16).collect();
            // SAFETY: both are loaded in every process; the name is NUL-terminated.
            let module = unsafe { GetModuleHandleW(wide_dll.as_ptr()) };
            if module.is_null() {
                return None;
            }
            // SAFETY: a NUL-terminated name; the signature is the documented one.
            let f = unsafe { GetProcAddress(module, b"GetFileInformationByName\0".as_ptr()) }?;
            Some(unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, GetInfo>(f) })
        })
    }))?;
    let name = wide(path);
    let mut info = std::mem::MaybeUninit::<Info>::zeroed();
    // SAFETY: `name` is NUL-terminated and `info` is as large as we say.
    let ok = unsafe {
        api(name.as_ptr(), FILE_STAT_BASIC_BY_NAME_INFO, info.as_mut_ptr().cast(), std::mem::size_of::<Info>() as u32)
    };
    if ok == 0 {
        let e = std::io::Error::last_os_error();
        // ERROR_INVALID_PARAMETER / ERROR_NOT_SUPPORTED / ERROR_INVALID_FUNCTION:
        // a file system that can't answer this way.
        return match e.raw_os_error() {
            Some(87 | 50 | 1) => None,
            _ => Some(Err(e)),
        };
    }
    // SAFETY: the call succeeded, so it filled the struct.
    let info = unsafe { info.assume_init() };
    // FILETIME (100 ns since 1601) to nanoseconds since 1970.
    const EPOCH_DIFF: i64 = 116_444_736_000_000_000;
    let mtime_ns = info
        .last_write_time
        .checked_sub(EPOCH_DIFF)
        .filter(|t| *t >= 0)
        .and_then(|t| u64::try_from(t).ok())
        .and_then(|t| t.checked_mul(100));
    Some(Ok(PathStat {
        volume: info.volume_serial_number as u64,
        file_id: info.file_id_128,
        size: info.end_of_file as u64,
        mtime_ns,
        plain_file: info.file_attributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == 0,
    }))
}

#[cfg(not(windows))]
pub fn stat_by_name(_path: &Path) -> Option<std::io::Result<PathStat>> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_by_name_agrees_with_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        fs::write(&a, b"hello").unwrap();
        let Some(sa) = stat_by_name(&a) else { return };
        let sa = sa.unwrap();
        let md = fs::metadata(&a).unwrap();
        let mtime = md.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64;
        assert_eq!((sa.size, sa.mtime_ns, sa.plain_file), (5, Some(mtime), true));

        let link = dir.path().join("link.txt");
        fs::hard_link(&a, &link).unwrap();
        let other = dir.path().join("other.txt");
        fs::write(&other, b"hello").unwrap();
        assert!(stat_by_name(&link).unwrap().unwrap().same_file(&sa));
        assert!(!stat_by_name(&other).unwrap().unwrap().same_file(&sa));
        assert!(!stat_by_name(dir.path()).unwrap().unwrap().plain_file);
        let missing = stat_by_name(&dir.path().join("missing.txt")).unwrap().unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
        let long = dir.path().join("x".repeat(120)).join("y".repeat(120)).join("z.txt");
        fs::create_dir_all(long.parent().unwrap()).unwrap();
        fs::write(&long, b"far").unwrap();
        assert_eq!(stat_by_name(&long).unwrap().unwrap().size, 3);
    }

    #[test]
    fn long_names_are_shortened_for_folders() {
        assert_eq!(shorten_name("Short", 10), "Short");
        assert_eq!(shorten_name("Patches - Wintersun Lakeview", 10), "Patches");
        assert_eq!(shorten_name("ééééé", 3), "ééé");
        let long = "Daedric Shrines - All in One - My Patches by Xtudo - ".repeat(6);
        let short = shorten_name(&long, MAX_FOLDER_NAME);
        assert!(short.chars().count() <= MAX_FOLDER_NAME);
        // Room for the "-<mod id>-<version> (n)" suffix within Windows' 255.
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(format!("{short}-78809-{} (99)", "9".repeat(40)))).unwrap();
    }

    #[test]
    fn read_json_accepts_a_utf8_bom() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.json");
        fs::write(&p, b"\xEF\xBB\xBF{\"a\": 1}").unwrap();
        let v: serde_json::Value = read_json(&p).unwrap().unwrap();
        assert_eq!(v["a"], 1);
        assert!(read_json::<serde_json::Value>(&dir.path().join("missing.json")).unwrap().is_none());
    }

    #[test]
    fn confined_rel_stays_inside() {
        use std::path::PathBuf;
        let p = |s: &str| confined_rel(s);
        assert_eq!(p("a/b.txt"), Some(PathBuf::from("a").join("b.txt")));
        assert_eq!(p("a\\b.txt"), Some(PathBuf::from("a").join("b.txt")));
        assert_eq!(p("./a//b/"), Some(PathBuf::from("a").join("b")));
        assert_eq!(p("/a/b"), Some(PathBuf::from("a").join("b")));
        assert_eq!(p("a/x/../b"), Some(PathBuf::from("a").join("b")));
        assert_eq!(p(""), Some(PathBuf::new()));
        assert_eq!(p("../evil"), None);
        assert_eq!(p("a/../../evil"), None);
        assert_eq!(p("a\\..\\..\\evil"), None);
        assert_eq!(p("C:\\Windows\\x.dll"), None);
        assert_eq!(p("C:x"), None);
        assert_eq!(p("a/file.txt:stream"), None);
        assert_eq!(p("a/.../b"), None);
        assert_eq!(p("a/.. /b"), None);
        // Leading separators (UNC or rooted paths) are kept inside too.
        assert_eq!(p("\\\\server\\share\\x"), Some(["server", "share", "x"].iter().collect()));
    }

    #[test]
    fn rename_no_clobber_never_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        let err = rename_no_clobber(&a, &b).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");
        let c = dir.path().join("c");
        rename_no_clobber(&a, &c).unwrap();
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(&c).unwrap(), "a");
        let missing = rename_no_clobber(&dir.path().join("nope"), &dir.path().join("d")).unwrap_err();
        assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    }
}
