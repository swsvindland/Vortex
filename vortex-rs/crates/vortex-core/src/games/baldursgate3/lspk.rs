//! Larian's LSPK packages (`.pak`), read natively. Upstream lists and
//! extracts them with LSLib's `divine.exe`, which it downloads from GitHub;
//! this reads the same format directly (LSLib `PackageReader.cs` /
//! `PackageFormat.cs`): the header, the LZ4 compressed file list, and a
//! file's data stored, zlib, LZ4 or zstd compressed.
//!
//! Versions 10, 13, 15, 16 and 18 are read (Baldur's Gate 3 writes 18).
//! Solid packages (one LZ4 frame for all files, a flag no mod tool sets)
//! and the old v7/v9 headers are not.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

/// `LSPK`, little endian.
const SIGNATURE: u32 = 0x4B50_534C;
const FLAG_SOLID: u8 = 0x04;
const NAME_LEN: usize = 256;

/// A file inside a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackagedFile {
    /// Path inside the package, `/`-separated.
    pub name: String,
    offset: u64,
    size_on_disk: u64,
    uncompressed_size: u64,
    part: u32,
    flags: u32,
}

impl PackagedFile {
    /// `Flags & 0x0F`: 0 stored, 1 zlib, 2 LZ4, 3 zstd.
    fn method(&self) -> u32 {
        self.flags & 0x0F
    }

    /// The file's size once read.
    pub fn size(&self) -> u64 {
        if self.method() == 0 { self.size_on_disk } else { self.uncompressed_size }
    }
}

/// An opened package: its file list, read from the header.
#[derive(Debug)]
pub struct Package {
    path: PathBuf,
    pub version: u32,
    pub flags: u8,
    pub files: Vec<PackagedFile>,
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().expect("4 bytes"))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().expect("8 bytes"))
}

fn read_at(f: &mut File, offset: u64, len: usize) -> Result<Vec<u8>> {
    f.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf).context("package is truncated")?;
    Ok(buf)
}

fn name_of(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).replace('\\', "/")
}

/// Which entry layout a version uses, and its size.
#[derive(Clone, Copy)]
enum EntryKind {
    /// FileEntry10 (v10, v13): u32 offset, size, uncompressed, part, flags, crc.
    V10,
    /// FileEntry15 (v15, v16): u64 offset, size, uncompressed; u32 part, flags, crc, unknown.
    V15,
    /// FileEntry18: u32 + u16 offset, u8 part, u8 flags, u32 size, uncompressed.
    V18,
}

impl EntryKind {
    fn size(self) -> usize {
        match self {
            EntryKind::V10 => NAME_LEN + 24,
            EntryKind::V15 => NAME_LEN + 40,
            EntryKind::V18 => NAME_LEN + 16,
        }
    }

    fn parse(self, raw: &[u8]) -> PackagedFile {
        let name = name_of(&raw[..NAME_LEN]);
        let r = &raw[NAME_LEN..];
        match self {
            EntryKind::V10 => PackagedFile {
                name,
                offset: u64::from(u32_at(r, 0)),
                size_on_disk: u64::from(u32_at(r, 4)),
                uncompressed_size: u64::from(u32_at(r, 8)),
                part: u32_at(r, 12),
                flags: u32_at(r, 16),
            },
            EntryKind::V15 => PackagedFile {
                name,
                offset: u64_at(r, 0),
                size_on_disk: u64_at(r, 8),
                uncompressed_size: u64_at(r, 16),
                part: u32_at(r, 24),
                flags: u32_at(r, 28),
            },
            EntryKind::V18 => PackagedFile {
                name,
                offset: u64::from(u32_at(r, 0)) | (u64::from(u16_at(r, 4)) << 32),
                part: u32::from(r[6]),
                flags: u32::from(r[7]),
                size_on_disk: u64::from(u32_at(r, 8)),
                uncompressed_size: u64::from(u32_at(r, 12)),
            },
        }
    }
}

impl Package {
    /// Read a package's header and file list.
    pub fn open(path: &Path) -> Result<Package> {
        let mut f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let len = f.metadata()?.len();
        if len < 8 {
            bail!("{} is not a package", path.display());
        }
        // v13 keeps its header at the end, behind its size and the signature.
        let tail = read_at(&mut f, len - 8, 8)?;
        if u32_at(&tail, 4) == SIGNATURE {
            let header_size = u64::from(u32_at(&tail, 0));
            let at = len.checked_sub(header_size).ok_or_else(|| anyhow!("bad v13 header size"))?;
            let h = read_at(&mut f, at, 32)?;
            let (version, list_offset, list_size, flags) = (u32_at(&h, 0), u64::from(u32_at(&h, 4)), u32_at(&h, 8), h[14]);
            let files = Self::compressed_list(&mut f, version, list_offset, list_size, EntryKind::V10)?;
            return Self::finish(path, version, flags, files);
        }
        let head = read_at(&mut f, 0, 8)?;
        if u32_at(&head, 0) != SIGNATURE {
            bail!("{} is not a package (no LSPK signature)", path.display());
        }
        let version = u32_at(&head, 4);
        match version {
            10 => {
                // u32 version, data offset, list size; u16 parts; u8 flags, priority; u32 files.
                let h = read_at(&mut f, 4, 20)?;
                let (data_offset, num_files, flags) = (u64::from(u32_at(&h, 4)), u32_at(&h, 16) as usize, h[14]);
                let raw = read_at(&mut f, 24, num_files * EntryKind::V10.size())?;
                let files = raw
                    .chunks_exact(EntryKind::V10.size())
                    .map(|c| {
                        let mut file = EntryKind::V10.parse(c);
                        if file.part == 0 {
                            file.offset += data_offset;
                        }
                        file
                    })
                    .collect();
                Self::finish(path, version, flags, files)
            }
            15 | 16 | 18 => {
                // u32 version; u64 list offset; u32 list size; u8 flags, priority; md5; (u16 parts).
                let h = read_at(&mut f, 4, 18)?;
                let (list_offset, list_size, flags) = (u64_at(&h, 4), u32_at(&h, 12), h[16]);
                let kind = if version == 18 { EntryKind::V18 } else { EntryKind::V15 };
                let files = Self::compressed_list(&mut f, version, list_offset, list_size, kind)?;
                Self::finish(path, version, flags, files)
            }
            v => bail!("package version {v} is not supported"),
        }
    }

    fn compressed_list(f: &mut File, version: u32, offset: u64, list_size: u32, kind: EntryKind) -> Result<Vec<PackagedFile>> {
        let head = read_at(f, offset, 8)?;
        let num_files = usize::try_from(u32_at(&head, 0)).unwrap_or(0);
        let (start, compressed_size) = if version > 13 {
            (offset + 8, u32_at(&head, 4) as usize)
        } else {
            (offset + 4, (list_size as usize).saturating_sub(4))
        };
        if num_files > 1_000_000 {
            bail!("package file list is damaged ({num_files} files)");
        }
        let compressed = read_at(f, start, compressed_size)?;
        let raw = lz4_block_decompress(&compressed, num_files * kind.size()).context("reading the package's file list")?;
        Ok(raw.chunks_exact(kind.size()).map(|c| kind.parse(c)).collect())
    }

    fn finish(path: &Path, version: u32, flags: u8, files: Vec<PackagedFile>) -> Result<Package> {
        Ok(Package { path: path.to_path_buf(), version, flags, files })
    }

    /// The first file whose name (last path segment) is `name`, any case.
    pub fn find_file_named(&self, name: &str) -> Option<&PackagedFile> {
        self.files.iter().find(|f| f.name.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(name)))
    }

    /// Where archive part `part` is (`<name>_<part>.pak` beside the first).
    fn part_path(&self, part: u32) -> PathBuf {
        if part == 0 {
            return self.path.clone();
        }
        let stem = self.path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let ext = self.path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        self.path.with_file_name(format!("{stem}_{part}{ext}"))
    }

    /// A file's content.
    pub fn read(&self, file: &PackagedFile) -> Result<Vec<u8>> {
        if self.flags & FLAG_SOLID != 0 {
            bail!("solid packages are not supported");
        }
        if file.size_on_disk == 0 {
            return Ok(Vec::new());
        }
        let size = usize::try_from(file.size_on_disk)?;
        let mut f = File::open(self.part_path(file.part))?;
        let raw = read_at(&mut f, file.offset, size)?;
        let out_len = usize::try_from(file.uncompressed_size)?;
        match file.method() {
            0 => Ok(raw),
            1 => {
                let mut out = Vec::with_capacity(out_len);
                flate2::read::ZlibDecoder::new(&raw[..]).read_to_end(&mut out).context("zlib data is damaged")?;
                Ok(out)
            }
            2 => lz4_block_decompress(&raw, out_len),
            3 => zstd::stream::decode_all(&raw[..]).context("zstd data is damaged"),
            m => bail!("unknown compression method {m}"),
        }
    }
}

/// Decode one LZ4 block (no frame), as `LZ4Codec.Decode` does.
pub fn lz4_block_decompress(src: &[u8], out_len: usize) -> Result<Vec<u8>> {
    let bad = || anyhow!("LZ4 data is damaged");
    let mut out: Vec<u8> = Vec::with_capacity(out_len);
    let mut i = 0usize;
    let read_len = |i: &mut usize, mut len: usize| -> Result<usize> {
        loop {
            let b = *src.get(*i).ok_or_else(bad)?;
            *i += 1;
            len += usize::from(b);
            if b != 255 {
                return Ok(len);
            }
        }
    };
    while i < src.len() {
        let token = src[i];
        i += 1;
        let mut literals = usize::from(token >> 4);
        if literals == 15 {
            literals = read_len(&mut i, literals)?;
        }
        let lit = src.get(i..i + literals).ok_or_else(bad)?;
        out.extend_from_slice(lit);
        i += literals;
        if i >= src.len() {
            // The last sequence has literals only.
            break;
        }
        let offset = usize::from(u16::from_le_bytes([src[i], *src.get(i + 1).ok_or_else(bad)?]));
        i += 2;
        if offset == 0 || offset > out.len() {
            return Err(bad());
        }
        let mut length = usize::from(token & 0x0F);
        if length == 15 {
            length = read_len(&mut i, length)?;
        }
        length += 4;
        if out.len() + length > out_len {
            return Err(bad());
        }
        let start = out.len() - offset;
        if offset >= length {
            out.extend_from_within(start..start + length);
        } else {
            // Overlapping copy: repeats the last `offset` bytes.
            for k in 0..length {
                let b = out[start + k];
                out.push(b);
            }
        }
    }
    if out.len() != out_len {
        bail!("LZ4 data decoded to {} bytes, {out_len} expected", out.len());
    }
    Ok(out)
}

/// Writing packages, for tests: the same layouts the game and LSLib write.
#[cfg(test)]
pub(crate) mod testing {
    use std::io::Write;
    use std::path::Path;

    /// How a file's data is stored.
    #[derive(Clone, Copy)]
    pub enum Method {
        Stored,
        Zlib,
        Lz4,
        Zstd,
    }

    /// A small greedy LZ4 block compressor following the format's end rules
    /// (the last five bytes are literals, no match starts in the last twelve).
    pub fn lz4_compress(src: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut table: std::collections::HashMap<[u8; 4], usize> = std::collections::HashMap::new();
        let mut anchor = 0;
        let mut i = 0;
        let limit = src.len().saturating_sub(12);
        let put_len = |out: &mut Vec<u8>, mut n: usize| {
            while n >= 255 {
                out.push(255);
                n -= 255;
            }
            out.push(n as u8);
        };
        while i < limit {
            let key: [u8; 4] = src[i..i + 4].try_into().unwrap();
            let candidate = table.insert(key, i);
            if let Some(c) = candidate.filter(|&c| i - c <= 0xFFFF) {
                let mut len = 4;
                while i + len < src.len() - 5 && src[c + len] == src[i + len] {
                    len += 1;
                }
                let literals = i - anchor;
                let ml = len - 4;
                let token = ((literals.min(15) as u8) << 4) | ml.min(15) as u8;
                out.push(token);
                if literals >= 15 {
                    put_len(&mut out, literals - 15);
                }
                out.extend_from_slice(&src[anchor..i]);
                out.extend_from_slice(&((i - c) as u16).to_le_bytes());
                if ml >= 15 {
                    put_len(&mut out, ml - 15);
                }
                i += len;
                anchor = i;
            } else {
                i += 1;
            }
        }
        let literals = src.len() - anchor;
        out.push((literals.min(15) as u8) << 4);
        if literals >= 15 {
            put_len(&mut out, literals - 15);
        }
        out.extend_from_slice(&src[anchor..]);
        out
    }

    fn encode(data: &[u8], method: Method) -> (Vec<u8>, u8) {
        match method {
            Method::Stored => (data.to_vec(), 0),
            Method::Zlib => {
                let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                e.write_all(data).unwrap();
                (e.finish().unwrap(), 0x21)
            }
            Method::Lz4 => (lz4_compress(data), 0x22),
            Method::Zstd => (zstd::stream::encode_all(data, 3).unwrap(), 0x23),
        }
    }

    fn name_bytes(name: &str) -> [u8; 256] {
        let mut raw = [0u8; 256];
        raw[..name.len()].copy_from_slice(name.as_bytes());
        raw
    }

    /// A v18 package, as Baldur's Gate 3 and LSLib write them.
    pub fn write_v18(path: &Path, files: &[(&str, &[u8], Method)]) {
        let mut data = Vec::new();
        let mut entries = Vec::new();
        let header_len = 4 + 36;
        for (name, content, method) in files {
            let (stored, flags) = encode(content, *method);
            let offset = (header_len + data.len()) as u64;
            let mut e = name_bytes(name).to_vec();
            e.extend_from_slice(&(offset as u32).to_le_bytes());
            e.extend_from_slice(&((offset >> 32) as u16).to_le_bytes());
            e.push(0);
            e.push(flags);
            e.extend_from_slice(&(stored.len() as u32).to_le_bytes());
            let uncompressed = if flags == 0 { 0 } else { content.len() as u32 };
            e.extend_from_slice(&uncompressed.to_le_bytes());
            entries.extend_from_slice(&e);
            data.extend_from_slice(&stored);
        }
        let list = lz4_compress(&entries);
        let list_offset = (header_len + data.len()) as u64;
        let mut out = b"LSPK".to_vec();
        out.extend_from_slice(&18u32.to_le_bytes());
        out.extend_from_slice(&list_offset.to_le_bytes());
        out.extend_from_slice(&((list.len() + 8) as u32).to_le_bytes());
        out.push(0); // flags
        out.push(0); // priority
        out.extend_from_slice(&[0u8; 16]); // md5
        out.extend_from_slice(&1u16.to_le_bytes()); // parts
        assert_eq!(out.len(), header_len);
        out.extend_from_slice(&data);
        out.extend_from_slice(&(files.len() as u32).to_le_bytes());
        out.extend_from_slice(&(list.len() as u32).to_le_bytes());
        out.extend_from_slice(&list);
        std::fs::write(path, out).unwrap();
    }

    /// A v15/v16 package (Baldur's Gate 3 early access).
    pub fn write_v16(path: &Path, files: &[(&str, &[u8], Method)]) {
        let mut data = Vec::new();
        let mut entries = Vec::new();
        let header_len = 4 + 36;
        for (name, content, method) in files {
            let (stored, flags) = encode(content, *method);
            let offset = (header_len + data.len()) as u64;
            let mut e = name_bytes(name).to_vec();
            e.extend_from_slice(&offset.to_le_bytes());
            e.extend_from_slice(&(stored.len() as u64).to_le_bytes());
            let uncompressed = if flags == 0 { 0 } else { content.len() as u64 };
            e.extend_from_slice(&uncompressed.to_le_bytes());
            e.extend_from_slice(&0u32.to_le_bytes()); // part
            e.extend_from_slice(&u32::from(flags).to_le_bytes());
            e.extend_from_slice(&0u32.to_le_bytes()); // crc
            e.extend_from_slice(&0u32.to_le_bytes());
            entries.extend_from_slice(&e);
            data.extend_from_slice(&stored);
        }
        let list = lz4_compress(&entries);
        let list_offset = (header_len + data.len()) as u64;
        let mut out = b"LSPK".to_vec();
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&list_offset.to_le_bytes());
        out.extend_from_slice(&((list.len() + 8) as u32).to_le_bytes());
        out.push(0);
        out.push(0);
        out.extend_from_slice(&[0u8; 16]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&data);
        out.extend_from_slice(&(files.len() as u32).to_le_bytes());
        out.extend_from_slice(&(list.len() as u32).to_le_bytes());
        out.extend_from_slice(&list);
        std::fs::write(path, out).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::testing::{Method, lz4_compress, write_v16, write_v18};
    use super::*;

    #[test]
    fn lz4_round_trips_and_handles_overlapping_matches() {
        // A hand-made block: literals "ab", a match of 10 at offset 2 (it
        // overlaps what it copies), then the literal "!".
        let block = [0x26, b'a', b'b', 2, 0, 0x10, b'!'];
        assert_eq!(lz4_block_decompress(&block, 13).unwrap(), b"abababababab!");
        assert!(lz4_block_decompress(&block[..4], 13).is_err());
        let text: Vec<u8> = (0..5000).map(|i| b"the quick brown fox "[i % 20] ^ (i / 997) as u8).collect();
        let packed = lz4_compress(&text);
        assert!(packed.len() < text.len());
        assert_eq!(lz4_block_decompress(&packed, text.len()).unwrap(), text);
        // Damaged data is an error, not a panic.
        assert!(lz4_block_decompress(&packed[..packed.len() / 2], text.len()).is_err());
        assert!(lz4_block_decompress(&[0xF0], 100).is_err());
    }

    #[test]
    fn reads_v18_packages_with_every_compression() {
        let tmp = tempfile::tempdir().unwrap();
        let pak = tmp.path().join("Test.pak");
        let meta = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><save/>".repeat(20);
        write_v18(
            &pak,
            &[
                ("Mods/Test/meta.lsx", &meta, Method::Lz4),
                ("Public/Test/a.txt", b"stored file", Method::Stored),
                ("Public/Test/b.txt", &meta, Method::Zlib),
                ("Public/Test/c.txt", &meta, Method::Zstd),
            ],
        );
        let p = Package::open(&pak).unwrap();
        assert_eq!(p.version, 18);
        assert_eq!(p.files.len(), 4);
        let m = p.find_file_named("META.LSX").unwrap();
        assert_eq!(m.name, "Mods/Test/meta.lsx");
        assert_eq!(p.read(m).unwrap(), meta);
        assert_eq!(p.read(&p.files[1]).unwrap(), b"stored file");
        assert_eq!(p.read(&p.files[2]).unwrap(), meta);
        assert_eq!(p.read(&p.files[3]).unwrap(), meta);
    }

    #[test]
    fn reads_v16_packages() {
        let tmp = tempfile::tempdir().unwrap();
        let pak = tmp.path().join("Old.pak");
        write_v16(&pak, &[("Mods/Old/meta.lsx", b"<save/>", Method::Zlib)]);
        let p = Package::open(&pak).unwrap();
        assert_eq!(p.version, 16);
        assert_eq!(p.read(&p.files[0]).unwrap(), b"<save/>");
    }

    #[test]
    fn rejects_what_is_not_a_package() {
        let tmp = tempfile::tempdir().unwrap();
        let bad = tmp.path().join("bad.pak");
        std::fs::write(&bad, b"definitely not a package").unwrap();
        assert!(Package::open(&bad).is_err());
        std::fs::write(&bad, b"LSPK").unwrap();
        assert!(Package::open(&bad).is_err());
        // A header pointing past the end.
        let mut h = b"LSPK".to_vec();
        h.extend_from_slice(&18u32.to_le_bytes());
        h.extend_from_slice(&9999u64.to_le_bytes());
        h.extend_from_slice(&[0u8; 30]);
        std::fs::write(&bad, h).unwrap();
        assert!(Package::open(&bad).is_err());
    }
}
