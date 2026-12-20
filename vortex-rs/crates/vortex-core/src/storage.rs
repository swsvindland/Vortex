//! Where things are stored: the mod staging folder per game and the download
//! folder, with upstream's placeholders, moving them with progress, the
//! volume checks deployment needs, and the lock that keeps two programs from
//! writing the same data folder.
//!
//! Ports `mod_management/util/getInstallPath.ts` (patterns), the path checks
//! of `mod_management/views/Settings.tsx` and `download_management/views/Settings.tsx`,
//! `gamemode_management/util/discovery.ts::suggestStagingPath` and
//! `util/transferPath.ts` (the move).
//!
//! The folders are set in [`Settings`] as patterns (`{USERDATA}\{GAME}\mods`).
//! Every [`AppPaths`] for the same data folder sees the resolved folders
//! through a small registry, so `paths.staging(game)` stays the one place
//! code asks for them.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, Result, bail};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::state::{AppPaths, Settings};

/// Marks a folder as a staging folder (upstream `STAGING_DIR_TAG`).
pub const STAGING_DIR_TAG: &str = "__vortex_staging_folder";
/// Marks a folder as a download folder (upstream `DOWNLOADS_DIR_TAG`).
pub const DOWNLOADS_DIR_TAG: &str = "__vortex_downloads_folder";
/// Folder the "Suggest" button proposes on the game's drive (upstream
/// `suggestInstallPathDirectory`, "Vortex Mods"). Vortex RS uses its own
/// name so the two apps never share a staging folder.
pub const SUGGEST_DIRECTORY: &str = "Vortex RS Mods";
/// Upstream's instance id goes into the tags; Vortex RS writes this one.
const INSTANCE: &str = "vortex-rs";

fn sep() -> &'static str {
    std::path::MAIN_SEPARATOR_STR
}

/// `{USERDATA}\{GAME}\mods` (upstream `getInstallPathPattern`'s default).
pub fn default_staging_pattern() -> String {
    format!("{{USERDATA}}{s}{{GAME}}{s}mods", s = sep())
}

/// `{USERDATA}\downloads` (upstream `getDownloadPathPattern`'s default).
pub fn default_downloads_pattern() -> String {
    format!("{{USERDATA}}{}downloads", sep())
}

/// Replace `{game}`, `{userdata}` and `{username}` (any letter case, as
/// upstream's `makeCI`) and make the result absolute: a relative result, or
/// one rooted without a drive (`\foo`), is taken relative to the data folder.
pub fn resolve_pattern(pattern: &str, game: Option<&str>, userdata: &Path) -> PathBuf {
    let mut out = String::with_capacity(pattern.len() + 32);
    let mut rest = pattern;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let key = &after[..end];
        let value = match key.to_ascii_lowercase().as_str() {
            "userdata" => Some(userdata.display().to_string()),
            "game" => game.map(str::to_string),
            "username" => std::env::var("USERNAME").or_else(|_| std::env::var("USER")).ok(),
            _ => None,
        };
        match value {
            Some(v) => out.push_str(&v),
            None => {
                out.push('{');
                out.push_str(key);
                out.push('}');
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    let path = PathBuf::from(out.trim());
    let rooted_without_drive = cfg!(windows) && path.has_root() && !path.is_absolute() && !out.starts_with(r"\\");
    if !path.is_absolute() || rooted_without_drive {
        let rel: PathBuf = path.components().filter(|c| matches!(c, Component::Normal(_) | Component::ParentDir)).collect();
        return userdata.join(rel);
    }
    path
}

// ----- the registry ------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct Custom {
    staging: HashMap<String, PathBuf>,
    downloads: Option<PathBuf>,
}

/// Resolved custom folders by data folder.
static CUSTOM: LazyLock<RwLock<HashMap<PathBuf, Custom>>> = LazyLock::new(Default::default);

/// Make the folders set in `settings` the ones `paths` (and every clone of it) uses.
pub fn apply_settings(paths: &AppPaths, settings: &Settings) {
    let mut custom = Custom::default();
    for (game, pattern) in &settings.staging_folders {
        if !pattern.trim().is_empty() {
            custom.staging.insert(game.clone(), resolve_pattern(pattern, Some(game), &paths.root));
        }
    }
    custom.downloads = settings
        .download_folder
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .map(|p| resolve_pattern(p, None, &paths.root));
    CUSTOM.write().insert(paths.root.clone(), custom);
}

pub(crate) fn custom_staging(root: &Path, game: &str) -> Option<PathBuf> {
    CUSTOM.read().get(root).and_then(|c| c.staging.get(game).cloned())
}

pub(crate) fn custom_downloads(root: &Path) -> Option<PathBuf> {
    CUSTOM.read().get(root).and_then(|c| c.downloads.clone())
}

// ----- checks ------------------------------------------------------------------

/// How a typed folder fares (upstream `validateModPath` / `validateDownloadPath`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Validation {
    Ok,
    Warning(String),
    Error(String),
}

impl Validation {
    pub fn is_error(&self) -> bool {
        matches!(self, Self::Error(_))
    }
    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Ok => None,
            Self::Warning(m) | Self::Error(m) => Some(m),
        }
    }
}

/// Case-insensitive on Windows and macOS, like the file systems.
fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/').to_string();
    if cfg!(windows) || cfg!(target_os = "macos") { s.to_lowercase() } else { s }
}

/// `child` is `parent` or inside it.
pub fn is_child_or_same(child: &Path, parent: &Path) -> bool {
    let (c, p) = (norm(child), norm(parent));
    c == p || c.starts_with(&format!("{p}/"))
}

/// Folders that must never become a staging or download folder, because
/// moving away from them would move everything in them (upstream
/// `isReservedDirectory`): a drive root, the user's home, the system folders.
pub fn is_reserved_directory(p: &Path) -> bool {
    let n = norm(p);
    if p.parent().is_none() || n.is_empty() || (n.len() == 2 && n.ends_with(':')) {
        return true;
    }
    let mut reserved: Vec<PathBuf> = Vec::new();
    reserved.extend(dirs::home_dir());
    reserved.extend(dirs::desktop_dir());
    reserved.extend(dirs::document_dir());
    reserved.extend(dirs::download_dir());
    reserved.extend(dirs::data_dir());
    reserved.extend(dirs::data_local_dir());
    for var in ["ProgramFiles", "ProgramFiles(x86)", "ProgramData", "SystemRoot", "windir", "TEMP"] {
        reserved.extend(std::env::var_os(var).map(PathBuf::from));
    }
    reserved.iter().any(|r| norm(r) == n)
}

fn valid_chars(p: &Path) -> bool {
    if !cfg!(windows) {
        return true;
    }
    p.components().all(|c| match c {
        Component::Normal(part) => {
            let s = part.to_string_lossy();
            let stem = s.split('.').next().unwrap_or("").trim().to_ascii_uppercase();
            let reserved_name = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || ((stem.starts_with("COM") || stem.starts_with("LPT")) && stem.len() == 4 && stem.as_bytes()[3].is_ascii_digit());
            !reserved_name && !s.chars().any(|ch| matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*') || ch.is_control())
        }
        _ => true,
    })
}

/// Check a resolved staging folder as it is typed (upstream `validateModPath`).
pub fn validate_staging(path: &Path, downloads: &Path) -> Validation {
    let downloads_root = downloads.parent().unwrap_or(downloads);
    if is_child_or_same(path, downloads_root) || is_child_or_same(path, downloads) {
        return Validation::Error("Staging folder can't be a subdirectory of the Vortex downloads folder.".into());
    }
    validate_common(path, "Staging", "Staging folder needs to be an absolute path.")
}

/// Check a resolved download folder as it is typed (upstream `validateDownloadPath`).
pub fn validate_downloads(path: &Path) -> Validation {
    validate_common(path, "Download", "Download folder needs to be an absolute path.")
}

fn validate_common(path: &Path, what: &str, absolute: &str) -> Validation {
    if is_reserved_directory(path) {
        return Validation::Error(format!("Invalid {} folder, please choose a different directory", what.to_lowercase()));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(app_dir) = exe.parent()
        && is_child_or_same(path, app_dir)
    {
        return Validation::Error(format!("{what} folder can't be a subdirectory of the Vortex RS application folder."));
    }
    let len = path.as_os_str().len();
    if len > 100 {
        let text = format!("{what} path shouldn't be too long, otherwise mod installers may fail.");
        return if len > 200 { Validation::Error(text) } else { Validation::Warning(text) };
    }
    if !path.is_absolute() {
        return Validation::Error(absolute.into());
    }
    if !valid_chars(path) {
        return Validation::Error("Path cannot contain illegal characters or reserved names".into());
    }
    Validation::Ok
}

/// The checks upstream's Apply makes before moving a staging folder.
pub fn check_staging_move(old: &Path, new: &Path, game_dir: Option<&Path>, downloads: &Path) -> Result<(), String> {
    if let Validation::Error(e) = validate_staging(new, downloads) {
        return Err(e);
    }
    if same_existing_dir(old, new) {
        return Err("The path you selected refers to the same directory on disk as the existing one.".into());
    }
    if game_dir.is_some_and(|g| is_child_or_same(new, g)) {
        return Err("You can not put mods into the game directory. This directory is under the control of the game \
                    (and potentially Steam or similar) so your mods might be deleted or moved or otherwise damaged by \
                    foreign software.\nPlease choose a separate folder for staging folder, one that no other application uses."
            .into());
    }
    if is_child_or_same(old, new) {
        return Err("You can't change the staging folder to be the parent of the old folder. This is because the new \
                    staging folder has to be empty and it isn't empty if it contains the current staging folder."
            .into());
    }
    if is_child_or_same(new, old) {
        return Err("The new staging folder can't be inside the current one.".into());
    }
    Ok(())
}

/// The checks upstream's Apply makes before moving the download folder.
pub fn check_downloads_move(old: &Path, new: &Path) -> Result<(), String> {
    if let Validation::Error(e) = validate_downloads(new) {
        return Err(e);
    }
    if same_existing_dir(old, new) {
        return Err("The path you selected refers to the same directory on disk as the existing one.".into());
    }
    if is_child_or_same(old, new) {
        return Err("You can't change the download folder to be the parent of the old folder. This is because the new \
                    download folder has to be empty and it isn't empty if it contains the old download folder."
            .into());
    }
    if is_child_or_same(new, old) {
        return Err("The new download folder can't be inside the current one.".into());
    }
    Ok(())
}

fn same_existing_dir(a: &Path, b: &Path) -> bool {
    match (same_file::Handle::from_path(a), same_file::Handle::from_path(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// The tag a staging or download folder carries: which app and game own it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderTag {
    pub instance: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game: Option<String>,
}

pub fn write_tag(dir: &Path, tag_name: &str, game: Option<&str>) -> Result<()> {
    fs::create_dir_all(dir)?;
    let tag = FolderTag { instance: INSTANCE.into(), game: game.map(str::to_string) };
    fs::write(dir.join(tag_name), serde_json::to_vec(&tag)?).with_context(|| format!("tagging {}", dir.display()))
}

/// The destination of a move must be empty, apart from our own tag (upstream
/// `checkTargetEmpty`: "The destination folder has to be empty"). A tag of
/// another program (upstream Vortex) is refused as well.
pub fn check_target_empty(dir: &Path, tag_name: &str) -> Result<(), String> {
    let Ok(rd) = fs::read_dir(dir) else { return Ok(()) };
    let mut foreign_tag = false;
    let mut files = 0;
    for e in rd.flatten() {
        if e.file_name().to_string_lossy() == tag_name {
            let ours = fs::read(e.path())
                .ok()
                .and_then(|b| serde_json::from_slice::<FolderTag>(&b).ok())
                .is_some_and(|t| t.instance == INSTANCE);
            foreign_tag |= !ours;
            continue;
        }
        files += 1;
    }
    if foreign_tag {
        return Err("This is an existing staging or download folder of another program (Vortex). \
                    Vortex RS keeps its own folders; please choose an empty one."
            .into());
    }
    if files > 0 {
        return Err("The destination folder has to be empty".into());
    }
    Ok(())
}

// ----- volumes -----------------------------------------------------------------

/// `p`, or the nearest of its parents that exists.
pub fn nearest_existing(p: &Path) -> Option<PathBuf> {
    let mut cur = Some(p);
    while let Some(c) = cur {
        if fs::symlink_metadata(c).is_ok() {
            return Some(c.to_path_buf());
        }
        cur = c.parent();
    }
    None
}

/// The root of the volume `p` is on (`D:\`, or a mount point), as upstream's
/// `getVolumePath`. Works for folders that don't exist yet.
pub fn volume_root(p: &Path) -> Option<PathBuf> {
    let existing = nearest_existing(p)?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
        let wide: Vec<u16> = existing.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let mut buf = vec![0u16; 1024];
        // SAFETY: `wide` is NUL-terminated, `buf` holds `buf.len()` u16s.
        if unsafe { GetVolumePathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } == 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = fs::metadata(&existing).ok()?.dev();
        let mut root = existing.clone();
        while let Some(parent) = root.parent() {
            if fs::metadata(parent).map(|m| m.dev()).ok() != Some(dev) {
                break;
            }
            root = parent.to_path_buf();
        }
        Some(root)
    }
}

/// Are `a` and `b` (or their nearest existing parents) on the same volume?
/// Hard links and move deployment need it.
pub fn same_volume(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &Path| nearest_existing(p).and_then(|e| fs::metadata(e).ok()).map(|m| m.dev());
        dev(a).is_some() && dev(a) == dev(b)
    }
    #[cfg(not(unix))]
    {
        match (volume_root(a), volume_root(b)) {
            (Some(x), Some(y)) => norm(&x) == norm(&y),
            _ => false,
        }
    }
}

/// Where the "Suggest" button puts a game's staging folder (upstream
/// `suggestPath`): under the data folder when that is on the game's drive,
/// else `<game drive>\Vortex RS Mods\{game}`.
pub fn suggest_staging(game_dir: &Path, userdata: &Path) -> String {
    if same_volume(game_dir, userdata) {
        return default_staging_pattern();
    }
    match volume_root(game_dir) {
        Some(root) => root.join(SUGGEST_DIRECTORY).join("{game}").display().to_string(),
        None => default_staging_pattern(),
    }
}

/// A file's identity on disk (volume and file index, and on Linux when it was
/// made), which survives renames and edits in place but not a replacement by
/// another file.
pub fn file_id(p: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
        let f = fs::File::open(p).ok()?;
        // SAFETY: an all-zero BY_HANDLE_FILE_INFORMATION is valid; the handle is open for the call.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut info) } == 0 {
            return None;
        }
        Some(format!("{:08x}-{:08x}{:08x}", info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let md = fs::metadata(p).ok()?;
        // A new file can get the number of one just deleted.
        let born = md.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        Some(match born {
            Some(b) => format!("{:x}-{:x}-{:x}", md.dev(), md.ino(), b.as_nanos()),
            None => format!("{:x}-{:x}", md.dev(), md.ino()),
        })
    }
}

// ----- moving a folder ---------------------------------------------------------

/// How a move ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transferred {
    /// Everything is in the new place and the old folder is gone.
    Done,
    /// Copied, but the old folder could not be removed (upstream "Cleanup failed").
    CleanupFailed(String),
    /// There was nothing to move: the old folder does not exist.
    SourceMissing,
}

/// Move the folder `from` to `to` (upstream `transferPath`). On the same
/// volume this is one rename. Otherwise every file is copied first, with
/// `progress(done_bytes, total_bytes, file)`, and the old folder removed only
/// once all copies succeeded; when a copy fails, what was copied is removed
/// again and the old folder stays as it was. `to` must not exist or be empty
/// (see [`check_target_empty`]).
pub fn transfer_dir(from: &Path, to: &Path, progress: &dyn Fn(u64, u64, &Path)) -> Result<Transferred> {
    if !from.is_dir() {
        return Ok(Transferred::SourceMissing);
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    }
    // Only an empty folder (or one holding just a tag) may be in the way.
    let existed = to.exists();
    if existed {
        clear_tags(to);
        if fs::remove_dir(to).is_err() {
            bail!("The destination folder has to be empty");
        }
    }
    if fs::rename(from, to).is_ok() {
        progress(1, 1, to);
        return Ok(Transferred::Done);
    }
    // Another volume (or a rename refused): copy, then remove.
    let mut files: Vec<(PathBuf, u64)> = Vec::new();
    for e in walkdir::WalkDir::new(from).min_depth(1) {
        let e = e.with_context(|| format!("reading {}", from.display()))?;
        if e.file_type().is_file() {
            files.push((e.path().to_path_buf(), e.metadata().map(|m| m.len()).unwrap_or(0)));
        }
    }
    let total: u64 = files.iter().map(|(_, n)| n).sum::<u64>().max(1);
    let copy_all = || -> Result<()> {
        fs::create_dir_all(to)?;
        for e in walkdir::WalkDir::new(from).min_depth(1) {
            let e = e?;
            if e.file_type().is_dir() {
                fs::create_dir_all(to.join(e.path().strip_prefix(from)?))?;
            }
        }
        let mut done = 0u64;
        for (src, size) in &files {
            let dst = to.join(src.strip_prefix(from)?);
            progress(done, total, src);
            fs::copy(src, &dst).with_context(|| format!("copying {}", src.display()))?;
            #[cfg(not(windows))]
            if let Ok(t) = fs::metadata(src).and_then(|m| m.modified()) {
                let _ = fs::File::options().write(true).open(&dst).and_then(|f| f.set_modified(t));
            }
            done += size;
        }
        progress(total, total, to);
        Ok(())
    };
    if let Err(e) = copy_all() {
        // Upstream `cleanFailedTransfer`: the destination was empty, so all of it is ours.
        let _ = fs::remove_dir_all(to);
        if existed {
            let _ = fs::create_dir_all(to);
        }
        return Err(e);
    }
    match fs::remove_dir_all(from) {
        Ok(()) => Ok(Transferred::Done),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Transferred::Done),
        Err(e) => Ok(Transferred::CleanupFailed(e.to_string())),
    }
}

fn clear_tags(dir: &Path) {
    for tag in [STAGING_DIR_TAG, DOWNLOADS_DIR_TAG] {
        let _ = fs::remove_file(dir.join(tag));
    }
}

// ----- one writer per data folder -------------------------------------------

/// Held while a program may change the data folder. Released when dropped
/// or when the process ends (the OS drops file locks with the process).
#[derive(Debug)]
pub struct DataLock {
    _file: fs::File,
    info: PathBuf,
}

impl Drop for DataLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.info);
    }
}

/// Take the data folder for `holder` ("Vortex RS", "vortex-cli"). Fails with
/// a message naming the program that holds it.
pub fn lock_data_folder(root: &Path, holder: &str) -> Result<DataLock> {
    fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
    let path = root.join("vortex-rs.lock");
    let info = root.join("vortex-rs.lock.owner");
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .with_context(|| format!("opening {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {
            let _ = fs::write(&info, format!("{holder} (process {})", std::process::id()));
            Ok(DataLock { _file: file, info })
        }
        Err(fs::TryLockError::WouldBlock) => {
            let owner = fs::read_to_string(&info).unwrap_or_else(|_| "another Vortex RS program".into());
            bail!(
                "{} is using the data folder {} right now. Only one program can change your mods at a time: \
                 close it, or wait until it is done, and try again.",
                owner.trim(),
                root.display()
            )
        }
        Err(fs::TryLockError::Error(e)) => Err(e).with_context(|| format!("locking {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_resolve_placeholders_in_any_case() {
        let data = PathBuf::from(if cfg!(windows) { r"C:\data\vortex-rs" } else { "/data/vortex-rs" });
        let p = resolve_pattern(&default_staging_pattern(), Some("skyrimse"), &data);
        assert_eq!(p, data.join("skyrimse").join("mods"));
        let custom = if cfg!(windows) { r"D:\mods\{game}" } else { "/mnt/d/mods/{game}" };
        assert_eq!(resolve_pattern(custom, Some("cyberpunk2077"), &data), PathBuf::from(custom.replace("{game}", "cyberpunk2077")));
        assert_eq!(resolve_pattern("{userdata}/x/{Game}", Some("g"), &data), data.join("x").join("g"));
        // Relative and drive-less paths land in the data folder.
        assert_eq!(resolve_pattern("staging/{GAME}", Some("g"), &data), data.join("staging").join("g"));
        if cfg!(windows) {
            assert_eq!(resolve_pattern(r"\staging", Some("g"), &data), data.join("staging"));
        }
        // Unknown placeholders stay as typed.
        assert!(resolve_pattern("{USERDATA}/{nope}", None, &data).to_string_lossy().contains("{nope}"));
    }

    #[test]
    fn settings_change_what_paths_return() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths { root: dir.path().to_path_buf() };
        assert_eq!(paths.staging("g"), dir.path().join("g").join("mods"));
        assert_eq!(paths.downloads("g"), dir.path().join("downloads").join("g"));
        let mut s = Settings::default();
        let elsewhere = dir.path().join("elsewhere");
        s.staging_folders.insert("g".into(), format!("{}{}{{game}}", elsewhere.display(), sep()));
        s.download_folder = Some(format!("{{USERDATA}}{}dl", sep()));
        apply_settings(&paths, &s);
        let clone = paths.clone();
        assert_eq!(clone.staging("g"), elsewhere.join("g"));
        assert_eq!(clone.staging("other"), dir.path().join("other").join("mods"));
        assert_eq!(clone.downloads("g"), dir.path().join("dl").join("g"));
        apply_settings(&paths, &Settings::default());
        assert_eq!(paths.staging("g"), dir.path().join("g").join("mods"));
    }

    #[test]
    fn staging_checks() {
        let base = if cfg!(windows) { PathBuf::from(r"C:\vrs-test") } else { PathBuf::from("/vrs-test") };
        let downloads = base.join("downloads").join("g");
        let old = base.join("g").join("mods");
        assert!(validate_staging(&base.join("downloads").join("x"), &downloads).is_error());
        assert_eq!(validate_staging(&base.join("ok"), &downloads), Validation::Ok);
        assert!(validate_staging(Path::new("relative"), &downloads).is_error());
        let long = base.join("a".repeat(120));
        assert!(matches!(validate_staging(&long, &downloads), Validation::Warning(_)));
        assert!(validate_staging(&base.join("a".repeat(220)), &downloads).is_error());
        if cfg!(windows) {
            assert!(validate_staging(Path::new(r"D:\"), &downloads).is_error(), "a drive root");
            assert!(validate_staging(&base.join("con"), &downloads).is_error());
            assert!(validate_staging(&base.join("a|b"), &downloads).is_error());
        }
        let game = base.join("game");
        assert!(check_staging_move(&old, &game.join("mods"), Some(&game), &downloads).unwrap_err().contains("game directory"));
        assert!(check_staging_move(&old, &base.join("g"), Some(&game), &downloads).unwrap_err().contains("parent"));
        assert!(check_staging_move(&old, &old.join("inner"), Some(&game), &downloads).is_err());
        assert!(check_staging_move(&old, &base.join("new"), Some(&game), &downloads).is_ok());
    }

    #[test]
    fn targets_must_be_empty_or_ours() {
        let dir = tempfile::tempdir().unwrap();
        let t = dir.path().join("t");
        assert!(check_target_empty(&t, STAGING_DIR_TAG).is_ok(), "missing is fine");
        fs::create_dir_all(&t).unwrap();
        write_tag(&t, STAGING_DIR_TAG, Some("g")).unwrap();
        assert!(check_target_empty(&t, STAGING_DIR_TAG).is_ok(), "our own tag");
        fs::write(t.join(STAGING_DIR_TAG), r#"{"instance":"abc123","game":"g"}"#).unwrap();
        assert!(check_target_empty(&t, STAGING_DIR_TAG).unwrap_err().contains("another program"));
        fs::remove_file(t.join(STAGING_DIR_TAG)).unwrap();
        fs::write(t.join("x.txt"), "x").unwrap();
        assert_eq!(check_target_empty(&t, STAGING_DIR_TAG).unwrap_err(), "The destination folder has to be empty");
    }

    fn tree(root: &Path) {
        fs::create_dir_all(root.join("mod a/sub")).unwrap();
        fs::write(root.join("mod a/sub/file.txt"), "aaa").unwrap();
        fs::write(root.join("mod a/top.txt"), "t").unwrap();
        fs::create_dir_all(root.join("empty mod")).unwrap();
    }

    #[test]
    fn transfer_renames_on_one_volume() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("old"), dir.path().join("deep/new"));
        tree(&from);
        let calls = std::sync::Mutex::new(0);
        let r = transfer_dir(&from, &to, &|_, _, _| *calls.lock().unwrap() += 1).unwrap();
        assert_eq!(r, Transferred::Done);
        assert!(!from.exists());
        assert_eq!(fs::read_to_string(to.join("mod a/sub/file.txt")).unwrap(), "aaa");
        assert!(to.join("empty mod").is_dir());
        assert!(*calls.lock().unwrap() >= 1);
        // An empty (tagged) destination is fine too.
        let back = dir.path().join("back");
        write_tag(&back, STAGING_DIR_TAG, None).unwrap();
        assert_eq!(transfer_dir(&to, &back, &|_, _, _| {}).unwrap(), Transferred::Done);
        assert!(back.join("mod a/top.txt").is_file());
        assert_eq!(transfer_dir(&dir.path().join("gone"), &to, &|_, _, _| {}).unwrap(), Transferred::SourceMissing);
    }

    #[test]
    fn transfer_refuses_a_full_destination() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("old"), dir.path().join("new"));
        tree(&from);
        fs::create_dir_all(&to).unwrap();
        fs::write(to.join("someone else's.txt"), "keep").unwrap();
        assert!(transfer_dir(&from, &to, &|_, _, _| {}).is_err());
        assert_eq!(fs::read_to_string(to.join("someone else's.txt")).unwrap(), "keep");
        assert!(from.join("mod a/top.txt").is_file(), "nothing moved");
    }

    #[test]
    fn volumes() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a/not/yet");
        assert_eq!(nearest_existing(&a).unwrap(), dir.path());
        assert!(same_volume(&a, dir.path()));
        assert!(volume_root(&a).is_some());
        let data = dir.path().join("data");
        assert_eq!(suggest_staging(&dir.path().join("game"), &data), default_staging_pattern());
        let f = dir.path().join("f.txt");
        fs::write(&f, "x").unwrap();
        let id = file_id(&f).unwrap();
        fs::write(&f, "edited in place").unwrap();
        assert_eq!(file_id(&f).unwrap(), id, "an edit keeps the identity");
        let g = dir.path().join("g.txt");
        fs::rename(&f, &g).unwrap();
        assert_eq!(file_id(&g).unwrap(), id, "a rename keeps it");
        fs::remove_file(&g).unwrap();
        fs::write(&g, "replaced").unwrap();
        // NTFS ids carry a sequence number, so a new file never takes an old id
        // (Unix may hand out a freed inode again).
        if cfg!(windows) {
            assert_ne!(file_id(&g).unwrap(), id, "a replacement is another file");
        }
    }

    #[test]
    fn one_writer_per_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let lock = lock_data_folder(dir.path(), "Vortex RS").unwrap();
        let err = lock_data_folder(dir.path(), "vortex-cli").unwrap_err().to_string();
        assert!(err.contains("Vortex RS (process"), "{err}");
        assert!(err.contains("Only one program"), "{err}");
        drop(lock);
        let again = lock_data_folder(dir.path(), "vortex-cli").unwrap();
        drop(again);
    }
}
