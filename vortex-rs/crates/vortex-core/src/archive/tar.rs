//! Reading tar archives: ustar with GNU's long names and large numbers and
//! pax headers. Paths stay inside the destination as for the other formats,
//! and no link is ever created: a link to a file of the archive becomes a
//! copy of it, any other is reported.

use std::fs;
use std::io::{self, Read};
use std::path::Path;

use anyhow::{Result, bail};

use super::{COPY_BUFFER, CopyError, Extraction, Native, copy_entry, read_error, safe_join, write_error};
use crate::install::Cancelled;

pub(super) const BLOCK: usize = 512;
/// Long names and pax headers are small; more is damage.
const MAX_EXTRA: u64 = 1 << 20;

/// An entry's header block.
struct Header {
    name: String,
    link: String,
    size: u64,
    kind: u8,
}

fn text(field: &[u8]) -> String {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// Octal text, or GNU's big-endian number for what doesn't fit.
fn number(field: &[u8]) -> Option<u64> {
    let (first, rest) = field.split_first()?;
    if first & 0x80 != 0 {
        // Without the mark; what is negative or too large ends as `None`.
        return rest.iter().try_fold(u64::from(first & 0x7f), |n, b| n.checked_mul(256)?.checked_add(u64::from(*b)));
    }
    let digits = text(field);
    let digits = digits.trim();
    if digits.is_empty() { Some(0) } else { u64::from_str_radix(digits, 8).ok() }
}

/// Whether a block is an entry's header: its checksum says so.
pub(super) fn is_header(block: &[u8]) -> bool {
    if block.len() < BLOCK || block[0] == 0 {
        return false;
    }
    let sum = |signed: bool| -> i64 {
        let value = |b: u8| if signed { i64::from(b as i8) } else { i64::from(b) };
        block[..BLOCK].iter().enumerate().map(|(i, b)| if (148..156).contains(&i) { 32 } else { value(*b) }).sum()
    };
    let Some(wanted) = number(&block[148..156]).and_then(|n| i64::try_from(n).ok()) else { return false };
    // Some old programs added signed bytes.
    wanted == sum(false) || wanted == sum(true)
}

impl Header {
    fn parse(block: &[u8; BLOCK]) -> Option<Self> {
        if !is_header(block) {
            return None;
        }
        let mut name = text(&block[..100]);
        // GNU's own format has other things where ustar has the prefix.
        let prefix = if &block[257..263] == b"ustar\0" { text(&block[345..500]) } else { String::new() };
        if !prefix.is_empty() {
            name = format!("{prefix}/{name}");
        }
        Some(Header { name, link: text(&block[157..257]), size: number(&block[124..136])?, kind: block[156] })
    }
}

/// What extra headers say about the next entry, or (pax `g`) about all.
#[derive(Clone, Default)]
struct Extra {
    name: Option<String>,
    link: Option<String>,
    size: Option<u64>,
    /// Stored with its holes left out: not read here.
    sparse: bool,
}

impl Extra {
    /// The records of a pax header: `<length> <key>=<value>\n`.
    fn pax(&mut self, mut data: &[u8]) -> Option<()> {
        while !data.is_empty() && data[0] != 0 {
            let space = data.iter().position(|b| *b == b' ')?;
            let length: usize = std::str::from_utf8(&data[..space]).ok()?.parse().ok()?;
            let record = data.get(space + 1..length)?.strip_suffix(b"\n")?;
            let equals = record.iter().position(|b| *b == b'=')?;
            let value = String::from_utf8_lossy(&record[equals + 1..]).into_owned();
            match &record[..equals] {
                b"path" => self.name = Some(value),
                b"linkpath" => self.link = Some(value),
                b"size" => self.size = Some(value.parse().ok()?),
                key => self.sparse |= key.starts_with(b"GNU.sparse."),
            }
            data = &data[length..];
        }
        Some(())
    }
}

/// Fill `block`; `false` at the end of the archive.
fn read_block(reader: &mut dyn Read, block: &mut [u8; BLOCK]) -> io::Result<bool> {
    let mut filled = 0;
    while filled < BLOCK {
        match reader.read(&mut block[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// Read over `length` bytes; what is missing at the end is an error.
pub(super) fn skip(reader: &mut dyn Read, length: u64, buf: &mut [u8], stop: &dyn Fn() -> bool) -> Result<(), CopyError> {
    let mut left = length;
    while left > 0 {
        if stop() {
            return Err(CopyError::Stopped);
        }
        let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        match reader.read(&mut buf[..want]) {
            Ok(0) => return Err(CopyError::Read(io::ErrorKind::UnexpectedEof.into())),
            Ok(n) => left -= n as u64,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(CopyError::Read(e)),
        }
    }
    Ok(())
}

/// The bytes after an entry's data, up to the next block.
fn padding(size: u64) -> u64 {
    // The size can be anything in a broken header.
    (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64
}

/// A link's target as a path in the archive: symbolic links count from
/// their own folder, hard links from the top. `None` when it leaves the archive.
fn link_target(name: &str, link: &str, symbolic: bool) -> Option<String> {
    let (name, link) = (name.replace('\\', "/"), link.replace('\\', "/"));
    if link.starts_with('/') {
        return None;
    }
    let folder = name.trim_end_matches('/').rsplit_once('/').map(|(folder, _)| folder).filter(|_| symbolic);
    let mut parts: Vec<&str> = folder.into_iter().flat_map(|f| f.split('/')).filter(|p| !matches!(*p, "" | ".")).collect();
    for part in link.split('/') {
        match part {
            "" | "." => {}
            ".." => _ = parts.pop()?,
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Extract the tar archive `reader` gives into `dest`.
pub(super) fn extract(reader: &mut dyn Read, dest: &Path, stop: &dyn Fn() -> bool) -> Result<Native> {
    let mut out = Extraction::default();
    let mut buf = vec![0u8; COPY_BUFFER];
    let (mut every, mut next) = (Extra::default(), None::<Extra>);
    // (name, target, symbolic), made when every file is there.
    let mut links: Vec<(String, String, bool)> = Vec::new();
    let mut try_seven_zip = false;
    loop {
        if stop() {
            bail!(Cancelled);
        }
        let mut block = [0u8; BLOCK];
        match read_block(reader, &mut block) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                out.errors.push(read_error(&e, "", false));
                break;
            }
        }
        if block.iter().all(|b| *b == 0) {
            break;
        }
        let Some(header) = Header::parse(&block) else {
            out.errors.push("Headers Error".to_string());
            break;
        };
        // Headers about the next entry.
        if matches!(header.kind, b'L' | b'K' | b'x' | b'X' | b'g') {
            if header.size > MAX_EXTRA {
                out.errors.push("Headers Error".to_string());
                break;
            }
            let mut data = Vec::new();
            let read = (&mut *reader).take(header.size).read_to_end(&mut data).map_err(CopyError::Read);
            // Data cut short leaves no padding either, so that is noticed here.
            match read.and_then(|_| skip(reader, header.size - data.len() as u64 + padding(header.size), &mut buf, stop)) {
                Ok(()) => {}
                Err(CopyError::Stopped) => bail!(Cancelled),
                Err(CopyError::Read(e) | CopyError::Write(e)) => {
                    out.errors.push(read_error(&e, "", false));
                    break;
                }
            }
            let about = if header.kind == b'g' { &mut every } else { next.get_or_insert_with(|| every.clone()) };
            match header.kind {
                b'L' => about.name = Some(text(&data)),
                b'K' => about.link = Some(text(&data)),
                _ => {
                    if about.pax(&data).is_none() {
                        out.errors.push("Headers Error".to_string());
                        break;
                    }
                }
            }
            continue;
        }

        let extra = next.take().unwrap_or_else(|| every.clone());
        let name = extra.name.unwrap_or(header.name);
        let link = extra.link.unwrap_or(header.link);
        let size = extra.size.unwrap_or(header.size);
        if extra.sparse || header.kind == b'S' {
            out.errors.push(format!("ERROR: Unsupported Method : {name}"));
            try_seven_zip = true;
            // What follows a sparse header isn't only data.
            break;
        }
        let is_file = matches!(header.kind, b'0' | 0 | b'7');
        let target = safe_join(dest, &name);
        if target.is_none() && !matches!(name.trim_end_matches('/'), "" | ".") {
            tracing::warn!(entry = name, "skipping unsafe tar entry");
        }
        // How much of the entry's data is still to be read.
        let mut left = size;
        match target {
            Some(target) if header.kind == b'5' || (is_file && name.ends_with('/')) => {
                if let Err(e) = fs::create_dir_all(&target) {
                    out.write_failed(write_error(&e, &name));
                }
            }
            Some(target) if is_file => {
                let mut data = (&mut *reader).take(size);
                let copied = copy_entry(&target, &mut data, &mut buf, stop);
                left = data.limit();
                match copied {
                    Ok(()) if left == 0 => out.files += 1,
                    Ok(()) => {
                        out.errors.push("Unexpected end of archive".to_string());
                        break;
                    }
                    Err(CopyError::Write(e)) => out.write_failed(write_error(&e, &name)),
                    Err(CopyError::Stopped) => bail!(Cancelled),
                    Err(CopyError::Read(e)) => {
                        out.errors.push(read_error(&e, &name, false));
                        break;
                    }
                }
            }
            Some(_) if matches!(header.kind, b'1' | b'2') => links.push((name.clone(), link, header.kind == b'2')),
            // Devices and pipes, and what would end up elsewhere.
            _ => {}
        }
        if out.disk_full {
            break;
        }
        match skip(reader, left.saturating_add(padding(size)), &mut buf, stop) {
            Ok(()) => {}
            Err(CopyError::Stopped) => bail!(Cancelled),
            Err(CopyError::Read(e) | CopyError::Write(e)) => {
                out.errors.push(read_error(&e, &name, false));
                break;
            }
        }
    }
    for (name, link, symbolic) in links {
        if out.disk_full {
            break;
        }
        let from = link_target(&name, &link, symbolic).and_then(|t| safe_join(dest, &t)).filter(|p| p.is_file());
        let (Some(from), Some(to)) = (from, safe_join(dest, &name)) else {
            let kind = if symbolic { "symbolic" } else { "hard" };
            out.errors.push(format!("ERROR: Cannot create {kind} link : {name}"));
            continue;
        };
        if from == to {
            continue;
        }
        let copied = fs::File::open(&from).map_err(CopyError::Read).and_then(|mut f| copy_entry(&to, &mut f, &mut buf, stop));
        match copied {
            Ok(()) => out.files += 1,
            Err(CopyError::Stopped) => bail!(Cancelled),
            Err(CopyError::Read(e) | CopyError::Write(e)) => out.write_failed(write_error(&e, &name)),
        }
    }
    Ok(Native { extraction: out, try_seven_zip })
}
