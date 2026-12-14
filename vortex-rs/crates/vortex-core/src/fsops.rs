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
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("json")
    ));
    {
        let mut f = std::io::BufWriter::new(fs::File::create(&tmp)?);
        serde_json::to_writer_pretty(&mut f, value)?;
        f.flush()?;
        f.get_ref().sync_all()?;
    }
    fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
