//! Archive extraction.
//!
//! Upstream Vortex shells out to 7-Zip for everything (`node-7z`'s
//! `extractFull`). Here zip, 7z, rar, tar and single files compressed with
//! gzip, bzip2, xz, lzma or Zstandard are extracted natively (no process
//! spawn, no console window), also when split into `.001`, `.002`… When a
//! native extractor can't read an archive's directory or one of its
//! compression methods, or the format is something else (.cab, .lzh, .arj,
//! .Z, zips split into .z01…, .exe self-extractors), we fall back to an
//! external 7-Zip binary when one can be found.
//!
//! Like 7-Zip, an extraction goes on past damaged entries and reports them
//! ([`Extraction::errors`]) in 7-Zip's wording, which the install pipeline's
//! checks go by as upstream's do. It asks for a password once, when it meets
//! the first encrypted entry (upstream `queryPassword`, which node-7z calls
//! when 7-Zip prompts for one); a wrong password shows up as errors.

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

use crate::install::Cancelled;

mod packed;
mod tar;

use packed::{Packing, Volumes};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    SevenZ,
    Rar,
    Tar,
    /// One compressed file, or a compressed tar.
    Packed(Packing),
    Other,
}

const ZIP_MAGIC: &[u8] = b"PK\x03\x04";
const ZIP_EMPTY_MAGIC: &[u8] = b"PK\x05\x06";
const SEVEN_Z_MAGIC: &[u8] = &[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];
const RAR_MAGIC: &[u8] = b"Rar!\x1A\x07";

fn first_bytes(path: &Path, count: usize) -> Vec<u8> {
    let mut out = Vec::new();
    // What can't be read is no archive we know.
    let _ = File::open(path).and_then(|f| f.take(count as u64).read_to_end(&mut out));
    out
}

fn magic(path: &Path) -> Vec<u8> {
    first_bytes(path, 8)
}

/// Sniff the archive type from its magic bytes (falls back to the extension).
pub fn detect(path: &Path) -> ArchiveKind {
    let magic = magic(path);
    if magic.starts_with(ZIP_MAGIC) || magic.starts_with(ZIP_EMPTY_MAGIC) {
        return ArchiveKind::Zip;
    }
    if magic.starts_with(SEVEN_Z_MAGIC) {
        return ArchiveKind::SevenZ;
    }
    if magic.starts_with(RAR_MAGIC) {
        return ArchiveKind::Rar;
    }
    if let Some(packing) = Packing::by_magic(&magic) {
        return ArchiveKind::Packed(packing);
    }
    if tar::is_header(&first_bytes(path, tar::BLOCK)) {
        return ArchiveKind::Tar;
    }
    let extension = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
    match extension.as_str() {
        "zip" => ArchiveKind::Zip,
        "7z" => ArchiveKind::SevenZ,
        "rar" => ArchiveKind::Rar,
        "tar" => ArchiveKind::Tar,
        other => Packing::by_extension(other).map_or(ArchiveKind::Other, ArchiveKind::Packed),
    }
}

/// Upstream's list (`util/archives.ts`): zip, 7z, rar and what is split or
/// packed otherwise, then the mod formats that are one of these.
const ARCHIVE_EXTENSIONS: &[&str] = &[
    "zip", "7z", "rar", "tar", "gz", "gzip", "tgz", "bz2", "bzip2", "tbz2", "xz", "txz", "lzma", "lzh", "z", "zst", "zstd", "cab", "arj",
    "z01", "r00", "001", "fomod", "dazip",
];

/// Whether a file of this name is taken for an archive (upstream `knownArchiveExt`).
pub fn is_archive_name(name: &str) -> bool {
    let extension = name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map(|(_, e)| e.to_ascii_lowercase());
    extension.is_some_and(|e| ARCHIVE_EXTENSIONS.contains(&e.as_str()))
}

/// A format only 7-Zip reads, and there is none. The archive isn't damaged.
#[derive(Debug, thiserror::Error)]
#[error("\"{0}\": unsupported archive format. With 7-Zip installed, Vortex RS can open it.")]
pub struct Needs7Zip(String);

/// What an extraction did (upstream node-7z's `{ code, errors }`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Extraction {
    /// Files written.
    pub files: usize,
    /// What went wrong, one problem a line, in 7-Zip's wording
    /// (`ERROR: CRC Failed : a.txt`, `Unexpected end of archive`…). Empty
    /// when everything was extracted.
    pub errors: Vec<String>,
    /// The disk filled up on the way: the errors say nothing about the archive.
    pub disk_full: bool,
}

impl Extraction {
    /// An entry couldn't be written; `line` is from [`write_error`].
    fn write_failed(&mut self, line: String) {
        self.disk_full |= line.starts_with(DISK_FULL);
        self.errors.push(line);
    }
}

/// Extract `archive` into `dest` (created if missing). Returns the number of
/// files written. Any problem fails the extraction, and an archive that needs
/// a password can't be extracted (installs use [`extract_with`]).
pub fn extract(archive: &Path, dest: &Path) -> Result<usize> {
    let out = extract_with(archive, dest, &mut || Err(anyhow!("Password protected")), &|| false)?;
    if out.disk_full {
        return Err(crate::fsops::DiskFull::at(dest)).with_context(|| format!("extracting {}", archive.display()));
    }
    if !out.errors.is_empty() {
        bail!("extracting {}: {}", archive.display(), out.errors.join("; "));
    }
    Ok(out.files)
}

/// Extract `archive` into `dest`, going on past damaged entries. `password`
/// is called at most once, when the archive turns out to need a password;
/// its error (the user cancelled) stops the extraction. `Err` otherwise
/// means nothing could be extracted at all (an unsupported format, a
/// destination that can't be created). It ends as [`Cancelled`] soon after
/// `stop` says so.
pub fn extract_with(
    archive: &Path,
    dest: &Path,
    password: &mut dyn FnMut() -> Result<String>,
    stop: &dyn Fn() -> bool,
) -> Result<Extraction> {
    extract_using(archive, dest, password, stop, find_external_7z().as_deref())
}

/// The password, asked for the first time it is needed.
struct Passwords<'p> {
    prompt: &'p mut dyn FnMut() -> Result<String>,
    value: Option<String>,
    /// The user cancelled meanwhile.
    stop: &'p dyn Fn() -> bool,
}

impl Passwords<'_> {
    fn get(&mut self) -> Result<String> {
        if let Some(value) = &self.value {
            return Ok(value.clone());
        }
        let value = (self.prompt)()?;
        self.value = Some(value.clone());
        Ok(value)
    }

    fn known(&self) -> Option<&str> {
        self.value.as_deref()
    }
}

/// What a native extractor did.
struct Native {
    extraction: Extraction,
    /// It couldn't read the archive or one of its methods: 7-Zip may.
    try_seven_zip: bool,
}

impl Native {
    fn failed(errors: Vec<String>, try_seven_zip: bool) -> Self {
        Native { extraction: Extraction { errors, ..Default::default() }, try_seven_zip }
    }
}

fn extract_using(
    archive: &Path,
    dest: &Path,
    password: &mut dyn FnMut() -> Result<String>,
    stop: &dyn Fn() -> bool,
    seven_zip: Option<&Path>,
) -> Result<Extraction> {
    fs::create_dir_all(dest).with_context(|| format!("creating {}", dest.display()))?;
    let mut passwords = Passwords { prompt: password, value: None, stop };
    let native = match detect(archive) {
        ArchiveKind::Zip => extract_zip(archive, dest, &mut passwords)?,
        ArchiveKind::SevenZ => extract_7z(archive, dest, &mut passwords)?,
        // UnRAR reads RAR's own volumes, not a file cut into pieces.
        ArchiveKind::Rar if packed::is_split(archive) => Native::failed(Vec::new(), true),
        ArchiveKind::Rar => extract_rar(archive, dest, &mut passwords)?,
        ArchiveKind::Tar => extract_tar(archive, dest, stop)?,
        ArchiveKind::Packed(packing) => packed::extract(archive, dest, packing, stop)?,
        ArchiveKind::Other => Native::failed(Vec::new(), true),
    };
    if !native.try_seven_zip || native.extraction.disk_full {
        return Ok(native.extraction);
    }
    let Some(seven_zip) = seven_zip else {
        if native.extraction.errors.is_empty() {
            bail!(Needs7Zip(archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
        }
        return Ok(native.extraction);
    };
    tracing::warn!(
        archive = %archive.display(),
        errors = native.extraction.errors.join("; "),
        "native extraction failed, falling back to 7-Zip"
    );
    // Start from a clean folder so partial native output can't mix in.
    let _ = crate::fsops::remove_tree(dest);
    fs::create_dir_all(dest)?;
    match extract_with_7z_exe(seven_zip, archive, dest, &mut passwords)? {
        Some(extraction) => Ok(extraction),
        None if native.extraction.errors.is_empty() => {
            bail!("extracting {}: unsupported archive format, and 7-Zip could not be run", archive.display())
        }
        None => Ok(native.extraction),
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

const COPY_BUFFER: usize = 1 << 20;

/// Which side of a copy failed: the archive (damage) or the disk.
enum CopyError {
    Read(io::Error),
    Write(io::Error),
    /// The user cancelled.
    Stopped,
}

fn copy_entry(target: &Path, reader: &mut dyn Read, buf: &mut [u8], stop: &dyn Fn() -> bool) -> Result<(), CopyError> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(CopyError::Write)?;
    }
    let mut out = File::create(target).map_err(CopyError::Write)?;
    loop {
        if stop() {
            return Err(CopyError::Stopped);
        }
        let n = match reader.read(buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(CopyError::Read(e)),
        };
        out.write_all(&buf[..n]).map_err(CopyError::Write)?;
    }
    Ok(())
}

/// How 7-Zip starts its line about a full disk (upstream `isDiskFull` looks
/// for "not enough space").
const DISK_FULL: &str = "ERROR: There is not enough space on the disk.";

/// 7-Zip's line for an entry it couldn't write.
fn write_error(error: &io::Error, name: &str) -> String {
    write_error_line(crate::fsops::is_disk_full(error), error, name)
}

fn write_error_line(disk_full: bool, error: &dyn std::fmt::Display, name: &str) -> String {
    if disk_full {
        format!("{DISK_FULL} : {name}")
    } else {
        format!("ERROR: Cannot open output file : {error} : {name}")
    }
}

/// UnRAR only says "Could not create file", whatever the reason: with less
/// than the entry's `size` (and a little for the file system) `free`, it is
/// the full disk.
fn is_out_of_room(size: u64, free: Option<u64>) -> bool {
    const MARGIN: u64 = 16 << 20;
    free.is_some_and(|free| free < size.saturating_add(MARGIN))
}

/// 7-Zip's line for an entry it couldn't read.
fn read_error(error: &io::Error, name: &str, encrypted: bool) -> String {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        return "Unexpected end of archive".to_string();
    }
    let checksum = error.to_string().to_ascii_lowercase().contains("checksum");
    match (checksum, encrypted) {
        (true, false) => format!("ERROR: CRC Failed : {name}"),
        (true, true) => format!("ERROR: CRC Failed in encrypted file. Wrong password? : {name}"),
        (false, false) => format!("ERROR: Data Error : {name}"),
        (false, true) => format!("ERROR: Data Error in encrypted file. Wrong password? : {name}"),
    }
}

/// The archive file itself can't be opened (in use, gone).
fn open_error(archive: &Path, error: &io::Error) -> String {
    format!("ERROR: {error} : {}", archive.display())
}

/// 7-Zip's lines for an archive whose directory can't be read: cut short
/// when it starts like one, else not an archive of this kind at all.
fn unreadable(kind: &str, archive: &Path, signature: &[u8]) -> Vec<String> {
    if magic(archive).starts_with(signature) {
        vec!["Unexpected end of archive".to_string()]
    } else {
        vec![format!("Cannot open the file as [{kind}] archive"), "Is not archive".to_string()]
    }
}

fn extract_tar(archive: &Path, dest: &Path, stop: &dyn Fn() -> bool) -> Result<Native> {
    let mut reader = match Volumes::open(archive) {
        Ok(volumes) => BufReader::with_capacity(COPY_BUFFER, volumes),
        Err(e) => return Ok(Native::failed(vec![open_error(archive, &e)], false)),
    };
    let first = first_bytes(archive, tar::BLOCK);
    if !tar::is_header(&first) && first.iter().any(|b| *b != 0) {
        return Ok(Native::failed(vec!["Cannot open the file as [tar] archive".to_string(), "Is not archive".to_string()], true));
    }
    tar::extract(&mut reader, dest, stop)
}

/// What 7-Zip says when the password opens no header.
const WRONG_PASSWORD_HEADERS: &str = "Cannot open encrypted archive. Wrong password?";

fn extract_zip(archive: &Path, dest: &Path, passwords: &mut Passwords) -> Result<Native> {
    let file = match Volumes::open(archive) {
        Ok(f) => f,
        Err(e) => return Ok(Native::failed(vec![open_error(archive, &e)], false)),
    };
    let mut zip = match zip::ZipArchive::new(BufReader::with_capacity(COPY_BUFFER, file)) {
        Ok(zip) => zip,
        Err(e) => {
            tracing::debug!(archive = %archive.display(), error = %e, "can't read the zip directory");
            return Ok(Native::failed(unreadable("zip", archive, ZIP_MAGIC), true));
        }
    };
    let mut out = Extraction::default();
    let mut try_seven_zip = false;
    let mut buf = vec![0u8; COPY_BUFFER];
    let stop = passwords.stop;
    for i in 0..zip.len() {
        let header = zip.by_index_data(i).and_then(|e| Ok((e.name()?.to_string(), e.encrypted(), e.is_dir())));
        let (name, encrypted, is_dir) = match header {
            Ok(header) => header,
            Err(e) => {
                tracing::debug!(entry = i, error = %e, "bad zip entry header");
                out.errors.push("Headers Error".to_string());
                try_seven_zip = true;
                continue;
            }
        };
        let Some(target) = safe_join(dest, &name) else {
            tracing::warn!(entry = name, "skipping unsafe zip entry");
            continue;
        };
        if is_dir {
            if let Err(e) = fs::create_dir_all(&target) {
                out.write_failed(write_error(&e, &name));
            }
            continue;
        }
        let opened = if encrypted {
            let password = passwords.get()?;
            zip.by_index_decrypt(i, password.as_bytes())
        } else {
            zip.by_index(i)
        };
        let mut entry = match opened {
            Ok(entry) => entry,
            Err(e) => {
                let line = match &e {
                    zip::result::ZipError::InvalidPassword => format!("ERROR: Wrong password : {name}"),
                    zip::result::ZipError::UnsupportedArchive(_)
                    | zip::result::ZipError::CompressionMethodNotSupported(_) => {
                        try_seven_zip = true;
                        format!("ERROR: Unsupported Method : {name}")
                    }
                    zip::result::ZipError::Io(io) => read_error(io, &name, encrypted),
                    _ => {
                        try_seven_zip = true;
                        format!("ERROR: Headers Error : {name}")
                    }
                };
                tracing::debug!(entry = name, error = %e, "zip entry");
                out.errors.push(line);
                continue;
            }
        };
        match copy_entry(&target, &mut entry, &mut buf, stop) {
            Ok(()) => out.files += 1,
            Err(CopyError::Read(e)) => out.errors.push(read_error(&e, &name, encrypted)),
            Err(CopyError::Write(e)) => out.write_failed(write_error(&e, &name)),
            Err(CopyError::Stopped) => bail!(Cancelled),
        }
        if out.disk_full {
            break;
        }
    }
    Ok(Native { extraction: out, try_seven_zip })
}

/// 7-Zip's line for a failed 7z block, and whether 7-Zip may read it.
fn sevenz_error(error: &sevenz_rust2::Error, name: &str, encrypted: bool) -> (String, bool) {
    use sevenz_rust2::Error as E;
    match error {
        E::UnsupportedCompressionMethod(_) | E::Unsupported(_) | E::ExternalUnsupported => {
            (format!("ERROR: Unsupported Method : {name}"), true)
        }
        E::MaybeBadPassword(_) | E::PasswordRequired => {
            (format!("ERROR: Data Error in encrypted file. Wrong password? : {name}"), false)
        }
        E::ChecksumVerificationFailed if encrypted => {
            (format!("ERROR: CRC Failed in encrypted file. Wrong password? : {name}"), false)
        }
        E::ChecksumVerificationFailed => (format!("ERROR: CRC Failed : {name}"), false),
        E::Io(io, _) | E::FileOpen(io, _) => (read_error(io, name, encrypted), false),
        _ if encrypted => (format!("ERROR: Data Error in encrypted file. Wrong password? : {name}"), false),
        _ => (format!("ERROR: Data Error : {name}"), false),
    }
}

fn extract_7z(archive: &Path, dest: &Path, passwords: &mut Passwords) -> Result<Native> {
    // A second round runs with the password the first one found it needs.
    loop {
        let encrypted = passwords.known().is_some();
        let password = passwords.known().map(sevenz_rust2::Password::from).unwrap_or_else(sevenz_rust2::Password::empty);
        let mut source = match Volumes::open(archive) {
            Ok(f) => BufReader::with_capacity(COPY_BUFFER, f),
            Err(e) => return Ok(Native::failed(vec![open_error(archive, &e)], false)),
        };
        let meta = match sevenz_rust2::Archive::read(&mut source, &password) {
            Ok(meta) => meta,
            Err(sevenz_rust2::Error::PasswordRequired) if !encrypted => {
                passwords.get()?;
                continue;
            }
            Err(e) if encrypted => {
                tracing::debug!(archive = %archive.display(), error = %e, "can't read the 7z header with the password");
                return Ok(Native::failed(vec![WRONG_PASSWORD_HEADERS.to_string()], false));
            }
            Err(
                e @ (sevenz_rust2::Error::UnsupportedCompressionMethod(_)
                | sevenz_rust2::Error::Unsupported(_)
                | sevenz_rust2::Error::ExternalUnsupported),
            ) => {
                tracing::debug!(archive = %archive.display(), error = %e, "7z header");
                return Ok(Native::failed(vec!["Unsupported Method".to_string()], true));
            }
            Err(e) => {
                tracing::debug!(archive = %archive.display(), error = %e, "can't read the 7z header");
                return Ok(Native::failed(unreadable("7z", archive, SEVEN_Z_MAGIC), true));
            }
        };

        let mut out = Extraction::default();
        let mut try_seven_zip = false;
        let mut needs_password = false;
        let mut stopped = false;
        let stop = passwords.stop;
        let mut buf = vec![0u8; COPY_BUFFER];
        // As `ArchiveReader` does (LZMA2 can decode in parallel).
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
        // Block by block, so a damaged block doesn't stop the others (as 7-Zip).
        for block in 0..meta.blocks.len() {
            let first = meta.stream_map.block_first_file_index.get(block).copied().unwrap_or(0);
            let mut current = meta.files.get(first).map(|f| f.name().to_string()).unwrap_or_default();
            let decoder = sevenz_rust2::BlockDecoder::new(threads, block, &meta, &password, &mut source);
            let decoded = decoder.for_each_entries(&mut |entry, reader| {
                current = entry.name().to_string();
                let Some(target) = safe_join(dest, entry.name()) else {
                    tracing::warn!(entry = entry.name(), "skipping unsafe 7z entry");
                    return Ok(true);
                };
                if entry.is_directory() {
                    if let Err(e) = fs::create_dir_all(&target) {
                        out.write_failed(write_error(&e, entry.name()));
                    }
                    return Ok(true);
                }
                match copy_entry(&target, reader, &mut buf, stop) {
                    Ok(()) => out.files += 1,
                    Err(CopyError::Stopped) => {
                        stopped = true;
                        return Ok(false);
                    }
                    // The decoder reads (and checks) the rest of the entry.
                    Err(CopyError::Write(e)) => {
                        out.write_failed(write_error(&e, entry.name()));
                        if out.disk_full {
                            return Ok(false);
                        }
                    }
                    Err(CopyError::Read(e)) => return Err(sevenz_rust2::Error::from(e)),
                }
                Ok(true)
            });
            if stopped {
                bail!(Cancelled);
            }
            if out.disk_full {
                return Ok(Native { extraction: out, try_seven_zip: false });
            }
            match decoded {
                Ok(_) => {}
                Err(sevenz_rust2::Error::PasswordRequired) if !encrypted => {
                    needs_password = true;
                    break;
                }
                Err(e) => {
                    tracing::debug!(archive = %archive.display(), entry = current, error = %e, "7z block");
                    let (line, unsupported) = sevenz_error(&e, &current, encrypted);
                    try_seven_zip |= unsupported;
                    out.errors.push(line);
                }
            }
        }
        if needs_password {
            passwords.get()?;
            continue;
        }
        // Empty files and folders have no data in any block.
        for (index, file) in meta.files.iter().enumerate() {
            if meta.stream_map.file_block_index.get(index).copied().flatten().is_some() {
                continue;
            }
            let Some(target) = safe_join(dest, file.name()) else { continue };
            let made = if file.is_directory() {
                fs::create_dir_all(&target)
            } else {
                target.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| File::create(&target).map(|_| out.files += 1))
            };
            if let Err(e) = made {
                out.write_failed(write_error(&e, file.name()));
            }
        }
        return Ok(Native { extraction: out, try_seven_zip });
    }
}

fn extract_rar(archive: &Path, dest: &Path, passwords: &mut Passwords) -> Result<Native> {
    use unrar::error::Code;
    // A second round runs with the password the first one found it needs.
    'attempt: loop {
        let known = passwords.known().map(str::to_string);
        let encrypted = known.is_some();
        let opened = match &known {
            Some(password) => unrar::Archive::with_password(archive, password.as_bytes()).open_for_processing(),
            None => unrar::Archive::new(archive).open_for_processing(),
        };
        let mut open = match opened {
            Ok(open) => open,
            Err(e) => {
                tracing::debug!(archive = %archive.display(), error = %e, "opening rar");
                return Ok(match e.code {
                    Code::MissingPassword if !encrypted => {
                        passwords.get()?;
                        continue 'attempt;
                    }
                    Code::MissingPassword | Code::BadPassword => Native::failed(vec![WRONG_PASSWORD_HEADERS.to_string()], false),
                    Code::EOpen => Native::failed(vec![format!("ERROR: {e} : {}", archive.display())], false),
                    _ => Native::failed(unreadable("rar", archive, RAR_MAGIC), true),
                });
            }
        };
        let mut out = Extraction::default();
        let mut try_seven_zip = false;
        loop {
            if (passwords.stop)() {
                bail!(Cancelled);
            }
            let header = match open.read_header() {
                Ok(Some(header)) => header,
                Ok(None) => break,
                Err(e) => {
                    tracing::debug!(archive = %archive.display(), error = %e, "rar header");
                    match e.code {
                        Code::MissingPassword if !encrypted => {
                            passwords.get()?;
                            continue 'attempt;
                        }
                        Code::MissingPassword | Code::BadPassword => out.errors.push(WRONG_PASSWORD_HEADERS.to_string()),
                        _ => out.errors.push("Unexpected end of archive".to_string()),
                    }
                    break;
                }
            };
            let name = header.entry().filename.to_string_lossy().replace('\\', "/");
            let entry_encrypted = header.entry().is_encrypted();
            let size = header.entry().unpacked_size;
            let wanted = header.entry().is_file() && safe_join(dest, &name).is_some();
            if header.entry().is_file() && !wanted {
                tracing::warn!(entry = name, "skipping unsafe rar entry");
            }
            let next = if wanted { header.extract_with_base(dest) } else { header.skip() };
            match next {
                Ok(next) => {
                    out.files += usize::from(wanted);
                    open = next;
                }
                Err(e) => {
                    tracing::debug!(archive = %archive.display(), entry = name, error = %e, "rar entry");
                    let line = match e.code {
                        Code::MissingPassword if !encrypted => {
                            passwords.get()?;
                            continue 'attempt;
                        }
                        Code::MissingPassword | Code::BadPassword => format!("ERROR: Wrong password : {name}"),
                        Code::BadData if entry_encrypted => format!("ERROR: CRC Failed in encrypted file. Wrong password? : {name}"),
                        Code::BadData => format!("ERROR: CRC Failed : {name}"),
                        Code::ERead | Code::EOpen | Code::EndArchive => "Unexpected end of archive".to_string(),
                        Code::ECreate | Code::EWrite | Code::EClose => {
                            let full = is_out_of_room(size, crate::interface::free_space(dest));
                            out.disk_full |= full;
                            write_error_line(full, &e, &name)
                        }
                        Code::UnknownFormat | Code::Unknown => {
                            try_seven_zip = true;
                            format!("ERROR: Unsupported Method : {name}")
                        }
                        _ => format!("ERROR: Data Error : {name}"),
                    };
                    out.errors.push(line);
                    // The archive is closed with the error.
                    break;
                }
            }
        }
        return Ok(Native { extraction: out, try_seven_zip });
    }
}

/// Locate a 7-Zip executable: next to our binary, on PATH, a 7-Zip install,
/// or the copy bundled with an upstream Vortex install.
pub fn find_external_7z() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["7z.exe", "7zz.exe", "7za.exe"] } else { &["7zz", "7z", "7za"] };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for n in names {
            candidates.push(dir.join(n));
            candidates.push(dir.join("7zip").join(n));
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

/// 7-Zip's error lines from its stderr: the headers and the lines naming
/// the archive itself left out.
fn seven_zip_errors(stderr: &str, archive: &Path) -> Vec<String> {
    let name = archive.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let full = archive.display().to_string();
    stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !matches!(*l, "ERRORS:" | "WARNINGS:"))
        .filter(|l| *l != name && *l != full)
        .map(String::from)
        .collect()
}

/// Run 7-Zip on `archive`. Without a known password its input is closed, so
/// a prompt for one ends it at once ("Break signaled"); the password is
/// then asked for and 7-Zip runs again with it on its input, as node-7z
/// answers the prompt. `None` when 7-Zip couldn't be run.
fn extract_with_7z_exe(seven_zip: &Path, archive: &Path, dest: &Path, passwords: &mut Passwords) -> Result<Option<Extraction>> {
    loop {
        let known = passwords.known().map(str::to_string);
        let mut cmd = Command::new(seven_zip);
        cmd.arg("x")
            .arg("-y")
            .arg("-bso0")
            .arg("-bsp0")
            .arg(format!("-o{}", dest.display()))
            .arg(archive)
            .stdin(if known.is_some() { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                tracing::warn!(seven_zip = %seven_zip.display(), "running 7-Zip: {e}");
                return Ok(None);
            }
        };
        if let (Some(password), Some(mut stdin)) = (&known, child.stdin.take()) {
            // 7-Zip may not ask (the archive isn't encrypted) and close its input first.
            let _ = writeln!(stdin, "{password}");
        }
        // Read on the side, so a full pipe can't hold 7-Zip up.
        let mut pipe = child.stderr.take();
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(pipe) = &mut pipe {
                let _ = pipe.read_to_end(&mut out);
            }
            out
        });
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if (passwords.stop)() => {
                    let _ = child.kill();
                    let _ = child.wait();
                    bail!(Cancelled);
                }
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
                Err(e) => {
                    tracing::warn!(seven_zip = %seven_zip.display(), "running 7-Zip: {e}");
                    return Ok(None);
                }
            }
        };
        let stderr = reader.join().unwrap_or_default();
        let stderr = String::from_utf8_lossy(&stderr);
        if known.is_none()
            && !status.success()
            && (stderr.contains("Break signaled") || stderr.to_ascii_lowercase().contains("password"))
        {
            passwords.get()?;
            let _ = fs::remove_dir_all(dest);
            fs::create_dir_all(dest)?;
            continue;
        }
        let files = walkdir::WalkDir::new(dest).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()).count();
        let errors = match status.code() {
            Some(0) => Vec::new(),
            code => {
                let lines = seven_zip_errors(&stderr, archive);
                if lines.is_empty() { vec![format!("7-Zip exited with code {}", code.unwrap_or(-1))] } else { lines }
            }
        };
        let disk_full = errors.iter().any(|e| e.to_lowercase().contains("not enough space"));
        return Ok(Some(Extraction { files, errors, disk_full }));
    }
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
pub(crate) mod tests;
