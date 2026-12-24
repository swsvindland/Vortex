//! Small filesystem helpers shared by install and deploy.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Write JSON atomically (temp file + rename) so a crash never leaves a torn file.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    write_json(path, value, false)
}

/// [`write_json_atomic`] for a file that holds secrets: on Unix only the user
/// can read it, and its temp file, from the moment they exist.
pub fn write_json_private<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    write_json(path, value, true)
}

fn write_json<T: Serialize>(path: &Path, value: &T, private: bool) -> Result<()> {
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
    let written = (|| -> Result<()> {
        let mut f = std::io::BufWriter::new(create_temp(&tmp, private)?);
        serde_json::to_writer_pretty(&mut f, value)?;
        f.flush()?;
        f.get_ref().sync_all()?;
        drop(f);
        fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
    })();
    // A full disk stops it halfway: the half-written file would stay.
    written.inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

fn create_temp(tmp: &Path, private: bool) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        // Always a new file: one a killed program left may be open to others.
        let _ = fs::remove_file(tmp);
        std::os::unix::fs::OpenOptionsExt::mode(options.create_new(true), 0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    options.open(tmp)
}

/// Take a file or folder that holds secrets away from the other users of the
/// computer (Unix only). None is fine; a failure is only logged.
pub fn make_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let close = || {
            let meta = fs::metadata(path)?;
            let mode = meta.permissions().mode() & 0o777;
            let wanted = mode & if meta.is_dir() { 0o700 } else { 0o600 };
            if mode == wanted { Ok(()) } else { fs::set_permissions(path, fs::Permissions::from_mode(wanted)) }
        };
        match close() {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!("other users of this computer may be able to read {}: {e}", path.display());
            }
            _ => {}
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Is `name` a file [`write_json_atomic`] was writing when it was stopped
/// (the app was killed), and not one of this run's?
pub fn is_stale_temp(name: &str) -> bool {
    let Some((stem, id)) = name.strip_suffix(".tmp").and_then(|n| n.rsplit_once('.')) else { return false };
    let Some((pid, n)) = id.split_once('-') else { return false };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    stem.ends_with(".json") && digits(pid) && digits(n) && pid != std::process::id().to_string()
}

/// There is no room left on a drive.
#[derive(Debug, Clone, thiserror::Error)]
#[error("The partition \"{volume}\" has insufficient space.")]
pub struct DiskFull {
    /// The drive, as Windows names it (`C:\`).
    pub volume: String,
}

impl DiskFull {
    /// The drive `path` is on has no room left.
    pub fn at(path: &Path) -> Self {
        Self { volume: crate::interface::volume_of(path).unwrap_or_else(|| path.display().to_string()) }
    }

    /// Does `error` come from a full disk?
    pub fn caused(error: &anyhow::Error) -> bool {
        // `downcast_ref` also finds it as a context; `chain` the causes.
        error.downcast_ref::<DiskFull>().is_some()
            || error.chain().any(|c| c.is::<DiskFull>() || c.downcast_ref::<std::io::Error>().is_some_and(is_disk_full))
    }
}

/// The operating system says the disk is full.
pub fn is_disk_full(error: &std::io::Error) -> bool {
    // ENOSPC; ERROR_HANDLE_DISK_FULL, ERROR_DISK_FULL
    let codes: &[i32] = if cfg!(windows) { &[39, 112] } else { &[28] };
    error.kind() == std::io::ErrorKind::StorageFull || error.raw_os_error().is_some_and(|c| codes.contains(&c))
}

/// Delete a folder with everything in it. Virus scanners and the search
/// index open files that were just written, and Windows then refuses to
/// delete them for a moment: tried again a few times. No folder is fine.
pub fn remove_tree(dir: &Path) -> std::io::Result<()> {
    let mut wait = Duration::from_millis(50);
    loop {
        match fs::remove_dir_all(dir) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if wait > Duration::from_millis(1600) => return Err(e),
            Err(_) => std::thread::sleep(wait),
        }
        wait *= 2;
    }
}

/// [`remove_tree`] for a folder that isn't needed any more: a failure is only
/// logged. What stays is cleaned up the next time the game is opened.
pub fn discard_tree(dir: &Path) {
    if let Err(e) = remove_tree(dir) {
        tracing::warn!("removing {}: {e}", dir.display());
    }
}

/// The end of the name of a folder that is on its way out.
pub const LEFTOVER: &str = ".leftover";

/// Give a leftover folder another name, to delete it in the background: an
/// install that starts meanwhile may use the old one.
pub fn set_aside(dir: &Path) -> Option<PathBuf> {
    let name = dir.file_name()?.to_string_lossy().to_string();
    if name.ends_with(LEFTOVER) {
        return Some(dir.to_path_buf());
    }
    let aside = dir.with_file_name(format!("{name}.{}{LEFTOVER}", uuid::Uuid::new_v4().simple()));
    match fs::rename(dir, &aside) {
        Ok(()) => Some(aside),
        Err(e) => {
            tracing::warn!("setting {} aside: {e}", dir.display());
            None
        }
    }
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

/// Tests: who may read and write `path`.
#[cfg(all(test, unix))]
pub(crate) fn mode_of(path: &Path) -> u32 {
    std::os::unix::fs::PermissionsExt::mode(&fs::metadata(path).unwrap().permissions()) & 0o777
}

#[cfg(all(test, unix))]
pub(crate) fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A value that can't be written to the end, as on a full disk.
    struct Unwritable;
    impl Serialize for Unwritable {
        fn serialize<S: serde::Serializer>(&self, _: S) -> std::result::Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("no room"))
        }
    }

    #[test]
    fn a_failed_write_keeps_the_old_file_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        write_json_atomic(&path, &1).unwrap();
        write_json_atomic(&path, &Unwritable).unwrap_err();
        assert_eq!(read_json::<i32>(&path).unwrap(), Some(1));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "the half-written file is gone");
    }

    /// Notes who can open the temp files in a folder while it is written.
    #[cfg(unix)]
    struct Spy<'a>(&'a Path, std::cell::RefCell<Vec<u32>>);
    #[cfg(unix)]
    impl Serialize for Spy<'_> {
        fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
            let temps = fs::read_dir(self.0).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "tmp"));
            self.1.borrow_mut().extend(temps.map(|p| mode_of(&p)));
            s.serialize_bool(true)
        }
    }

    #[cfg(unix)]
    #[test]
    fn private_files_are_the_users_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let spy = Spy(dir.path(), Default::default());
        write_json_private(&path, &spy).unwrap();
        assert_eq!(spy.1.take(), [0o600], "the temp file, while it is written");
        assert_eq!(mode_of(&path), 0o600);

        // One an older version left open to everyone.
        set_mode(&path, 0o644);
        write_json_private(&path, &spy).unwrap();
        assert_eq!(spy.1.take(), [0o600]);
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(read_json::<bool>(&path).unwrap(), Some(true));

        // Other files are made as before.
        let (state, plain) = (dir.path().join("state.json"), dir.path().join("plain"));
        write_json_atomic(&state, &1).unwrap();
        fs::write(&plain, b"x").unwrap();
        assert_eq!(mode_of(&state), mode_of(&plain));
    }

    /// A killed program of the same process id left it, open to everyone.
    #[cfg(unix)]
    #[test]
    fn a_stale_temp_file_is_not_written_into() {
        let dir = tempfile::tempdir().unwrap();
        let tmp = dir.path().join("credentials.json.1-0.tmp");
        fs::write(&tmp, b"old").unwrap();
        set_mode(&tmp, 0o666);
        let reader = fs::File::open(&tmp).unwrap();
        create_temp(&tmp, true).unwrap().write_all(b"key").unwrap();
        assert_eq!(mode_of(&tmp), 0o600);
        assert_eq!(std::io::read_to_string(reader).unwrap(), "old", "who had it open doesn't see the new text");
    }

    #[cfg(unix)]
    #[test]
    fn make_private_only_takes_access_away() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f");
        fs::write(&file, b"x").unwrap();
        for (before, after) in [(0o644, 0o600), (0o666, 0o600), (0o755, 0o600), (0o444, 0o400), (0o600, 0o600)] {
            set_mode(&file, before);
            make_private(&file);
            assert_eq!(mode_of(&file), after, "{before:o}");
        }
        set_mode(dir.path(), 0o755);
        make_private(dir.path());
        assert_eq!(mode_of(dir.path()), 0o700, "a folder can still be opened");
        make_private(&dir.path().join("missing"));
    }

    #[test]
    fn stale_temp_files() {
        let mine = std::process::id();
        assert!(is_stale_temp("state.json.0-12.tmp"));
        assert!(!is_stale_temp(&format!("state.json.{mine}-12.tmp")), "being written");
        for other in ["state.json", "state.json.tmp", "notes.tmp", "a.json.x-1.tmp", "a.txt.0-1.tmp", "a.json.0-.tmp"] {
            assert!(!is_stale_temp(other), "{other}");
        }
    }

    #[test]
    fn full_disks_are_recognised() {
        let full = || std::io::Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 });
        assert!(DiskFull::caused(&anyhow::Error::from(full()).context("writing a.esp").context("m1")));
        assert!(DiskFull::caused(&anyhow::anyhow!("unrar").context(DiskFull { volume: "C:\\".into() }).context("m1")));
        assert!(!DiskFull::caused(&anyhow::Error::from(std::io::Error::from_raw_os_error(5)).context("m1")));
    }

    /// A virus scanner has a new file open for a moment.
    #[cfg(windows)]
    #[test]
    fn folders_are_removed_once_their_files_are_free() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("m.extract");
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/a.esp"), b"a").unwrap();
        let held = fs::OpenOptions::new().read(true).share_mode(0).open(dir.join("sub/a.esp")).unwrap();
        let free = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        remove_tree(&dir).unwrap();
        free.join().unwrap();
        assert!(!dir.exists());
        remove_tree(&dir).unwrap();
    }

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
