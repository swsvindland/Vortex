//! Archive extraction.
//!
//! Upstream Vortex shells out to 7-Zip for everything. Here zip, 7z and rar are
//! extracted natively (no process spawn, no console window); if a native
//! extractor fails, or the format is something else (e.g. .tar.gz, .exe
//! self-extractors), we fall back to an external 7-Zip binary when one can be
//! found.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    SevenZ,
    Rar,
    Other,
}

/// Sniff the archive type from its magic bytes (falls back to the extension).
pub fn detect(path: &Path) -> ArchiveKind {
    let mut magic = [0u8; 8];
    let read = File::open(path).and_then(|mut f| f.read(&mut magic)).unwrap_or(0);
    let magic = &magic[..read];
    if magic.starts_with(b"PK\x03\x04") || magic.starts_with(b"PK\x05\x06") {
        return ArchiveKind::Zip;
    }
    if magic.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return ArchiveKind::SevenZ;
    }
    if magic.starts_with(b"Rar!\x1A\x07") {
        return ArchiveKind::Rar;
    }
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("zip") => ArchiveKind::Zip,
        Some("7z") => ArchiveKind::SevenZ,
        Some("rar") => ArchiveKind::Rar,
        _ => ArchiveKind::Other,
    }
}

/// Is this file name something we would try to extract (used for nested archives)?
pub fn is_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".zip", ".7z", ".rar"].iter().any(|ext| lower.ends_with(ext))
}

/// Extract `archive` into `dest` (created if missing). Returns the number of files written.
pub fn extract(archive: &Path, dest: &Path) -> Result<usize> {
    fs::create_dir_all(dest).with_context(|| format!("creating {}", dest.display()))?;
    let kind = detect(archive);
    let native = match kind {
        ArchiveKind::Zip => extract_zip(archive, dest),
        ArchiveKind::SevenZ => extract_7z(archive, dest),
        ArchiveKind::Rar => extract_rar(archive, dest),
        ArchiveKind::Other => Err(anyhow!("unsupported archive format")),
    };
    match native {
        Ok(count) => Ok(count),
        Err(native_err) => {
            let Some(seven_zip) = find_external_7z() else {
                return Err(native_err.context(format!("extracting {}", archive.display())));
            };
            tracing::warn!(
                archive = %archive.display(),
                error = %native_err,
                "native extraction failed, falling back to 7-Zip"
            );
            // Start from a clean folder so partial native output can't mix in.
            let _ = fs::remove_dir_all(dest);
            fs::create_dir_all(dest)?;
            extract_with_7z_exe(&seven_zip, archive, dest).with_context(|| {
                format!("extracting {} (native error: {native_err:#})", archive.display())
            })
        }
    }
}

/// Join an archive entry path onto `dest`, refusing anything that would escape it.
fn safe_join(dest: &Path, entry: &str) -> Option<PathBuf> {
    let normalized = entry.replace('\\', "/");
    let mut out = dest.to_path_buf();
    let mut any = false;
    for part in Path::new(&normalized).components() {
        match part {
            Component::Normal(p) => {
                out.push(p);
                any = true;
            }
            Component::CurDir => {}
            // `..`, absolute paths and drive prefixes are all rejected.
            _ => return None,
        }
    }
    any.then_some(out)
}

fn write_entry(target: &Path, reader: &mut dyn Read) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = BufWriter::with_capacity(1 << 20, File::create(target)?);
    io::copy(reader, &mut out)?;
    Ok(())
}

fn extract_zip(archive: &Path, dest: &Path) -> Result<usize> {
    let file = BufReader::with_capacity(1 << 20, File::open(archive)?);
    let mut zip = zip::ZipArchive::new(file)?;
    let mut count = 0;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        let name = entry.name()?.to_string();
        let Some(target) = safe_join(dest, &name) else {
            tracing::warn!(entry = name, "skipping unsafe zip entry");
            continue;
        };
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            write_entry(&target, &mut entry)?;
            count += 1;
        }
    }
    Ok(count)
}

fn extract_7z(archive: &Path, dest: &Path) -> Result<usize> {
    let mut count = 0usize;
    let mut reader =
        sevenz_rust2::ArchiveReader::open(archive, sevenz_rust2::Password::empty())?;
    reader.for_each_entries(|entry, data| {
        let Some(target) = safe_join(dest, entry.name()) else {
            tracing::warn!(entry = entry.name(), "skipping unsafe 7z entry");
            return Ok(true);
        };
        if entry.is_directory() {
            fs::create_dir_all(&target)?;
        } else {
            write_entry(&target, data)?;
            count += 1;
        }
        Ok(true)
    })?;
    Ok(count)
}

fn extract_rar(archive: &Path, dest: &Path) -> Result<usize> {
    let mut count = 0usize;
    let mut open = unrar::Archive::new(archive)
        .open_for_processing()
        .map_err(|e| anyhow!("opening rar: {e}"))?;
    while let Some(header) = open.read_header().map_err(|e| anyhow!("reading rar header: {e}"))? {
        let name = header.entry().filename.to_string_lossy().to_string();
        open = if header.entry().is_file() {
            if safe_join(dest, &name).is_none() {
                tracing::warn!(entry = name, "skipping unsafe rar entry");
                header.skip().map_err(|e| anyhow!("skipping rar entry: {e}"))?
            } else {
                count += 1;
                header
                    .extract_with_base(dest)
                    .map_err(|e| anyhow!("extracting rar entry {name}: {e}"))?
            }
        } else {
            header.skip().map_err(|e| anyhow!("skipping rar entry: {e}"))?
        };
    }
    Ok(count)
}

/// Locate a 7-Zip executable: next to our binary, on PATH, a 7-Zip install,
/// or the copy bundled with an upstream Vortex install.
pub fn find_external_7z() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["7z.exe", "7zz.exe", "7za.exe"] } else { &["7zz", "7z", "7za"] };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for n in names {
                candidates.push(dir.join(n));
                candidates.push(dir.join("7zip").join(n));
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            for n in names {
                candidates.push(dir.join(n));
            }
        }
    }
    if cfg!(windows) {
        for base in [std::env::var_os("ProgramFiles"), std::env::var_os("ProgramFiles(x86)")]
            .into_iter()
            .flatten()
        {
            let base = PathBuf::from(base);
            candidates.push(base.join("7-Zip").join("7z.exe"));
            candidates.push(
                base.join("Vortex")
                    .join("resources/app.asar.unpacked/node_modules/7z-bin/win32/7z.exe"),
            );
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn extract_with_7z_exe(seven_zip: &Path, archive: &Path, dest: &Path) -> Result<usize> {
    let mut cmd = Command::new(seven_zip);
    cmd.arg("x")
        .arg("-y")
        .arg("-bso0")
        .arg("-bsp0")
        .arg(format!("-o{}", dest.display()))
        .arg(archive);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().context("running 7-Zip")?;
    if !output.status.success() {
        bail!(
            "7-Zip exited with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(walkdir::WalkDir::new(dest)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .count())
}

/// Streaming MD5 of a file, hex encoded (what Nexus uses to identify archives).
pub fn md5_file(path: &Path) -> Result<String> {
    use md5::{Digest, Md5};
    let mut file = File::open(path)?;
    let mut hasher = Md5::new();
    let mut buf = vec![0u8; 4 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Size of a file without following it if missing.
pub fn file_size(path: &Path) -> Option<u64> {
    fs::metadata(path).ok().map(|m| m.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_join_rejects_escapes() {
        let d = Path::new("/tmp/x");
        assert!(safe_join(d, "../evil").is_none());
        assert!(safe_join(d, "a/../../evil").is_none());
        assert!(safe_join(d, "/abs").is_none());
        assert_eq!(safe_join(d, "a\\b.txt").unwrap(), d.join("a").join("b.txt"));
        assert_eq!(safe_join(d, "./a/b").unwrap(), d.join("a").join("b"));
    }

    #[test]
    fn zip_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("t.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut w = zip::ZipWriter::new(f);
            let opts: zip::write::SimpleFileOptions = Default::default();
            w.start_file("archive/pc/mod/test.archive", opts).unwrap();
            std::io::Write::write_all(&mut w, b"hello").unwrap();
            w.finish().unwrap();
        }
        assert_eq!(detect(&zip_path), ArchiveKind::Zip);
        let out = dir.path().join("out");
        assert_eq!(extract(&zip_path, &out).unwrap(), 1);
        assert_eq!(fs::read(out.join("archive/pc/mod/test.archive")).unwrap(), b"hello");
    }
}
