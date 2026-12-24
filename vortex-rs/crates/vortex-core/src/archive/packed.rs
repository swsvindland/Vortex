//! Single compressed files (gzip, bzip2, xz, lzma, Zstandard), and tar
//! archives compressed as one of them. 7-Zip, and so upstream, leaves the
//! `.tar` of a `.tar.gz` in the mod; here its files come out right away.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use super::{COPY_BUFFER, CopyError, Extraction, Native, copy_entry, magic, open_error, read_error, safe_join, tar, unreadable, write_error};
use crate::install::Cancelled;

/// The most a decoder may use for its dictionary. xz's highest level needs 65 MiB.
const MAX_MEMORY_KB: u32 = 2 << 20;

/// How a file is compressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packing {
    Gzip,
    Bzip2,
    Xz,
    Lzma,
    Zstd,
}

impl Packing {
    const ALL: [Packing; 5] = [Packing::Gzip, Packing::Bzip2, Packing::Xz, Packing::Lzma, Packing::Zstd];

    /// The bytes such a file starts with; `.lzma` has none.
    fn signature(self) -> &'static [u8] {
        match self {
            Packing::Gzip => b"\x1f\x8b\x08",
            Packing::Bzip2 => b"BZh",
            Packing::Xz => b"\xfd7zXZ\0",
            Packing::Lzma => b"",
            Packing::Zstd => b"\x28\xb5\x2f\xfd",
        }
    }

    pub(super) fn by_magic(magic: &[u8]) -> Option<Self> {
        Self::ALL.into_iter().find(|p| !p.signature().is_empty() && magic.starts_with(p.signature()))
    }

    pub(super) fn by_extension(extension: &str) -> Option<Self> {
        Some(match extension {
            "gz" | "gzip" | "tgz" => Packing::Gzip,
            "bz2" | "bzip2" | "tbz2" => Packing::Bzip2,
            "xz" | "txz" => Packing::Xz,
            "lzma" => Packing::Lzma,
            "zst" | "zstd" => Packing::Zstd,
            _ => return None,
        })
    }

    /// 7-Zip's name for the format.
    fn name(self) -> &'static str {
        match self {
            Packing::Gzip => "gzip",
            Packing::Bzip2 => "bzip2",
            Packing::Xz => "xz",
            Packing::Lzma => "lzma",
            Packing::Zstd => "zstd",
        }
    }
}

/// An archive file, or all parts of one split as `name.001`, `name.002`…
pub(super) struct Volumes {
    /// Each part with where it starts.
    parts: Vec<(u64, File)>,
    length: u64,
    position: u64,
}

impl Volumes {
    pub fn open(archive: &Path) -> io::Result<Self> {
        let mut volumes = Volumes { parts: Vec::new(), length: 0, position: 0 };
        volumes.add(File::open(archive)?)?;
        if archive.extension().is_some_and(|e| e == "001") {
            for n in 2.. {
                match File::open(part(archive, n)) {
                    Ok(file) => volumes.add(file)?,
                    // The last one was the end; a missing part shows as a cut-off archive.
                    Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(volumes)
    }

    fn add(&mut self, file: File) -> io::Result<()> {
        let length = file.metadata()?.len();
        self.parts.push((self.length, file));
        self.length += length;
        Ok(())
    }
}

fn part(first: &Path, n: usize) -> PathBuf {
    first.with_extension(format!("{n:03}"))
}

/// Whether `archive` is the first of several parts.
pub(super) fn is_split(archive: &Path) -> bool {
    archive.extension().is_some_and(|e| e == "001") && part(archive, 2).is_file()
}

impl Read for Volumes {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let last = self.parts.partition_point(|(start, _)| *start <= self.position);
        // An empty part starts where the next does: the last one that starts here has the bytes.
        let Some((start, file)) = last.checked_sub(1).and_then(|i| self.parts.get_mut(i)) else { return Ok(0) };
        file.seek(SeekFrom::Start(self.position - *start))?;
        let read = file.read(buf)?;
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for Volumes {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.length.checked_add_signed(n),
            SeekFrom::Current(n) => self.position.checked_add_signed(n),
        };
        self.position = position.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.position)
    }
}

/// The file name in a gzip header: the original one, which the download's
/// name may not have any more.
fn gzip_name(head: &[u8]) -> Option<String> {
    let flags = *head.get(3)?;
    if flags & 8 == 0 {
        return None;
    }
    let mut rest = head.get(10..)?;
    if flags & 4 != 0 {
        let length = usize::from(u16::from_le_bytes([*rest.first()?, *rest.get(1)?]));
        rest = rest.get(2 + length..)?;
    }
    let name = &rest[..rest.iter().position(|b| *b == 0)?];
    // Only a name: folders in it would be the packer's own.
    let name = String::from_utf8_lossy(name).replace('\\', "/");
    name.rsplit('/').next().filter(|n| !matches!(*n, "" | "." | "..")).map(String::from)
}

/// What the file inside is called: the archive's name without its last extension.
fn inner_name(archive: &Path) -> String {
    let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_string(),
        _ => format!("{name}~"),
    }
}

fn decoder(packing: Packing, source: BufReader<Volumes>) -> io::Result<Box<dyn Read>> {
    Ok(match packing {
        Packing::Gzip => Box::new(flate2::bufread::MultiGzDecoder::new(source)),
        Packing::Bzip2 => Box::new(bzip2::bufread::MultiBzDecoder::new(source)),
        Packing::Xz => Box::new(lzma_rust2::XzReader::new_mem_limit(source, true, MAX_MEMORY_KB)),
        Packing::Lzma => Box::new(lzma_rust2::LzmaReader::new_mem_limit(source, MAX_MEMORY_KB, None)?),
        Packing::Zstd => Box::new(zstd::stream::read::Decoder::with_buffer(source)?),
    })
}

pub(super) fn extract(archive: &Path, dest: &Path, packing: Packing, stop: &dyn Fn() -> bool) -> Result<Native> {
    let mut source = match Volumes::open(archive) {
        Ok(volumes) => BufReader::with_capacity(COPY_BUFFER, volumes),
        Err(e) => return Ok(Native::failed(vec![open_error(archive, &e)], false)),
    };
    if !magic(archive).starts_with(packing.signature()) {
        return Ok(Native::failed(unreadable(packing.name(), archive, packing.signature()), true));
    }
    let original = if packing == Packing::Gzip { source.fill_buf().ok().and_then(gzip_name) } else { None };
    let name = original.unwrap_or_else(|| inner_name(archive));
    // Nothing usable came out of it yet, so 7-Zip may have a go.
    let failed = |e: io::Error| {
        tracing::debug!(archive = %archive.display(), error = %e, "{}", packing.name());
        let too_large = e.kind() == io::ErrorKind::OutOfMemory || e.to_string().contains("too much memory");
        let unsupported = too_large || e.kind() == io::ErrorKind::Unsupported;
        let line = match packing {
            _ if unsupported => format!("ERROR: Unsupported Method : {name}"),
            // Its header is all there is to tell the format by.
            Packing::Lzma if e.kind() == io::ErrorKind::InvalidInput => {
                return Native::failed(vec!["Cannot open the file as [lzma] archive".to_string(), "Is not archive".to_string()], true);
            }
            _ => read_error(&e, &name, false),
        };
        Native::failed(vec![line], unsupported)
    };
    let mut reader = match decoder(packing, source) {
        Ok(reader) => reader,
        Err(e) => return Ok(failed(e)),
    };
    let mut head = Vec::new();
    if let Err(e) = (&mut reader).take(tar::BLOCK as u64).read_to_end(&mut head) {
        return Ok(failed(e));
    }
    let is_tar = tar::is_header(&head);
    let mut reader = Cursor::new(head).chain(reader);
    let mut buf = vec![0u8; COPY_BUFFER];
    if is_tar {
        let mut native = tar::extract(&mut reader, dest, stop)?;
        // The checksum comes after the last entry.
        if native.extraction.errors.is_empty() {
            match rest(&mut reader, &mut buf, stop) {
                Ok(()) => {}
                Err(CopyError::Stopped) => bail!(Cancelled),
                Err(CopyError::Read(e) | CopyError::Write(e)) => native.extraction.errors.push(read_error(&e, &name, false)),
            }
        }
        return Ok(native);
    }
    let mut out = Extraction::default();
    let Some(target) = safe_join(dest, &name) else { return Ok(Native::failed(vec!["Headers Error".to_string()], true)) };
    match copy_entry(&target, &mut reader, &mut buf, stop) {
        Ok(()) => out.files += 1,
        Err(CopyError::Stopped) => bail!(Cancelled),
        Err(CopyError::Write(e)) => out.write_failed(write_error(&e, &name)),
        Err(CopyError::Read(e)) => return Ok(failed(e)),
    }
    Ok(Native { extraction: out, try_seven_zip: false })
}

/// Read what is left.
fn rest(reader: &mut dyn Read, buf: &mut [u8], stop: &dyn Fn() -> bool) -> Result<(), CopyError> {
    loop {
        if stop() {
            return Err(CopyError::Stopped);
        }
        match reader.read(buf) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(CopyError::Read(e)),
        }
    }
}
