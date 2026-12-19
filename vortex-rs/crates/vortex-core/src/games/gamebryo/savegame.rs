//! Bethesda save games (`.ess`, `.fos`): the header, the screenshot and the
//! plugin list, read the way upstream's `gamebryo-savegame-management` reads
//! them (`savegame/GamebryoSaveGame.ts` and `BinaryReader.ts`, which replaced
//! the native `gamebryo-savegame` module): Oblivion (`TES4SAVEGAME`), Skyrim
//! and Skyrim SE / VR (`TESV_SAVEGAME`, SE's plugin list compressed with zlib
//! or LZ4), Fallout 3 and New Vegas (`FO3SAVEGAME`, fields between `|`) and
//! Fallout 4 (`FO4_SAVEGAME`). Morrowind and Starfield saves are not read
//! (upstream has no Saves page for them).
//!
//! A quick read stops after the header fields (the list); a full read goes
//! on to the screenshot and the plugins (the details). The file is read
//! only as far as needed, and of SE's compressed block only the start that
//! holds the plugin list is decompressed.

use std::io::{self, BufReader, Cursor, Read};
use std::path::Path;

use anyhow::{Result, anyhow, bail};

/// What a save says about itself.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SaveGame {
    pub save_number: u32,
    pub character_name: String,
    pub character_level: i64,
    pub location: String,
    pub play_time: String,
    /// Seconds since 1970; `None` when the save doesn't say (Fallout 3 and
    /// New Vegas: upstream takes the file's modification time instead).
    pub created: Option<i64>,
    /// Full reads only.
    pub screenshot: Option<Screenshot>,
    /// Full reads only: the plugins the save was made with, in load order
    /// (the light plugins last).
    pub plugins: Vec<String>,
}

/// A save's screenshot as RGBA pixels, row by row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Screenshot {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Screenshot {
    /// The screenshot as a PNG file's bytes.
    pub fn to_png(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, self.width.max(1), self.height.max(1));
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header()?;
            if self.width == 0 || self.height == 0 {
                writer.write_image_data(&[0, 0, 0, 0])?;
            } else {
                writer.write_image_data(&self.rgba)?;
            }
        }
        Ok(out)
    }
}

/// Read a save file; `full` reads the screenshot and the plugins too.
pub fn read(path: &Path, full: bool) -> Result<SaveGame> {
    let file = std::fs::File::open(path)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    parse(BufReader::with_capacity(64 * 1024, file), &name, full)
}

/// Reads one game's saves, after its magic.
type ReadFn = fn(&mut Reader, bool) -> Result<SaveGame>;

/// Read a save from `input`; `file_name` decides the text encoding as
/// upstream does (mostly Cyrillic names: Windows-1251).
pub fn parse(input: impl Read, file_name: &str, full: bool) -> Result<SaveGame> {
    let mut r = Reader::new(Box::new(input), cyrillic_name(file_name));
    let readers: [(&[u8], ReadFn); 4] =
        [(b"TES4SAVEGAME", read_oblivion), (b"TESV_SAVEGAME", read_skyrim), (b"FO3SAVEGAME", read_fo3), (b"FO4_SAVEGAME", read_fo4)];
    for (magic, read) in readers {
        if r.check_header(magic)? {
            return read(&mut r, full);
        }
    }
    bail!("invalid file header")
}

/// Upstream `determineEncoding`: more than half of the name's letters are
/// Cyrillic (digits, dots, dashes and spaces don't count).
fn cyrillic_name(file_name: &str) -> bool {
    let stem = Path::new(file_name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let relevant: Vec<char> = stem.chars().filter(|c| !c.is_ascii_digit() && !matches!(c, '.' | '-' | ' ')).collect();
    if relevant.is_empty() {
        return false;
    }
    let cyrillic = relevant.iter().filter(|c| ('\u{400}'..='\u{52f}').contains(*c)).count();
    cyrillic * 100 / relevant.len() > 50
}

/// FILETIME (100 ns since 1601) to seconds since 1970.
fn filetime_to_unix(ticks: i64) -> i64 {
    ticks / 10_000_000 - 11_644_473_600
}

/// A SYSTEMTIME in local time (Oblivion), as C's `mktime` reads it.
fn systemtime_to_unix(year: u16, month: u16, day: u16, hour: u16, minute: u16, second: u16) -> Option<i64> {
    use chrono::TimeZone;
    let date = chrono::NaiveDate::from_ymd_opt(i32::from(year), u32::from(month), u32::from(day))?;
    let time = date.and_hms_opt(u32::from(hour), u32::from(minute), u32::from(second))?;
    chrono::Local.from_local_datetime(&time).earliest().map(|t| t.timestamp())
}

fn read_oblivion(r: &mut Reader, full: bool) -> Result<SaveGame> {
    r.bz_strings = true;
    r.skip(1)?; // major version
    r.skip(1)?; // minor version
    r.skip(16)?; // the exe's modification time
    r.skip(4)?; // header version
    r.skip(4)?; // header size
    let save_number = r.u32()?;
    let character_name = r.string()?;
    let character_level = i64::from(r.u16()?);
    let location = r.string()?;
    let game_days = r.f32()?;
    let play_time = format!("{} days, {} hours", game_days.floor() as i64, ((game_days * 24.0).floor() as i64) % 24);
    r.skip(4)?; // game ticks
    let mut st = [0u16; 8];
    for v in &mut st {
        *v = r.u16()?;
    }
    let created = systemtime_to_unix(st[0], st[1], st[3], st[4], st[5], st[6]);
    let mut save =
        SaveGame { save_number, character_name, character_level, location, play_time, created, ..Default::default() };
    if full {
        r.skip(4)?; // screenshot size
        save.screenshot = Some(r.image(None, false)?);
        save.plugins = r.plugins(true)?;
    }
    Ok(save)
}

fn read_skyrim(r: &mut Reader, full: bool) -> Result<SaveGame> {
    r.skip(4)?; // header size
    let version = r.u32()?;
    let save_number = r.u32()?;
    let character_name = r.string()?;
    let character_level = i64::from(r.u32()?);
    let location = r.string()?;
    let play_time = r.string()?;
    r.string()?; // race
    r.skip(2)?; // gender
    r.skip(4)?; // experience gathered
    r.skip(4)?; // experience required
    let created = Some(filetime_to_unix(r.i64()?));
    let mut save =
        SaveGame { save_number, character_name, character_level, location, play_time, created, ..Default::default() };
    if !full {
        return Ok(save);
    }
    if version < 0x0c {
        // The original Skyrim.
        save.screenshot = Some(r.image(None, false)?);
    } else {
        // Skyrim SE: RGBA, and the rest of the file compressed.
        let width = r.u32()?;
        let height = r.u32()?;
        let compression = r.u16()?;
        save.screenshot = Some(r.image(Some((width, height)), true)?);
        if compression != 0 {
            let uncompressed = r.u32()?;
            let compressed = r.u32()?;
            r.decompress(compression, compressed, uncompressed)?;
        }
    }
    let form_version = r.u8()?;
    r.skip(4)?; // plugin info size
    save.plugins = r.plugins(false)?;
    if form_version >= 0x4e {
        save.plugins.extend(r.light_plugins()?);
    }
    Ok(save)
}

fn read_fo3(r: &mut Reader, full: bool) -> Result<SaveGame> {
    r.skip(4)?; // header size
    r.skip(4)?; // file version
    r.skip(1)?; // delimiter
    // New Vegas has one more field here: count the bytes up to the next
    // separator (upstream's heuristic: four means Fallout 3, whose field
    // this already is).
    let start = r.pos;
    let mut field = 0usize;
    while r.u8()? != b'|' {
        field += 1;
    }
    if field == 4 {
        r.pos = start;
    }
    r.markers = true;
    let width = r.u32()?;
    let height = r.u32()?;
    let save_number = r.u32()?;
    let character_name = r.string()?;
    r.string()?; // unknown
    let character_level = i64::from(r.i32()?);
    let location = r.string()?;
    let play_time = r.string()?;
    let mut save =
        SaveGame { save_number, character_name, character_level, location, play_time, created: None, ..Default::default() };
    if full {
        save.screenshot = Some(r.image(Some((width, height)), false)?);
        r.skip(5)?; // unknown byte, plugin data size
        save.plugins = r.plugins(false)?;
    }
    Ok(save)
}

fn read_fo4(r: &mut Reader, full: bool) -> Result<SaveGame> {
    r.skip(4)?; // header size
    r.skip(4)?; // header version
    let save_number = r.u32()?;
    let character_name = r.string()?;
    let character_level = i64::from(r.u32()?);
    let location = r.string()?;
    let play_time = r.string()?;
    r.string()?; // race
    r.skip(2)?; // gender
    r.skip(4)?; // experience gathered
    r.skip(4)?; // experience required
    let created = Some(filetime_to_unix(r.i64()?));
    let mut save =
        SaveGame { save_number, character_name, character_level, location, play_time, created, ..Default::default() };
    if full {
        save.screenshot = Some(r.image(None, true)?);
        let form_version = r.u8()?;
        r.string()?; // game version
        r.skip(4)?; // plugin info size
        save.plugins = r.plugins(false)?;
        if form_version >= 0x44 {
            save.plugins.extend(r.light_plugins()?);
        }
    }
    Ok(save)
}

/// Upstream's `BinaryReader`: little-endian fields read from a stream as
/// far as needed, optional `|` separators after each field (Fallout 3 and
/// New Vegas), two string kinds, and a switch to decompressed data midway.
struct Reader<'a> {
    data: Vec<u8>,
    pos: usize,
    src: Box<dyn Read + 'a>,
    /// Fields are followed by a `|`.
    markers: bool,
    /// Strings have a one-byte length that counts a closing NUL (Oblivion).
    bz_strings: bool,
    cyrillic: bool,
}

impl<'a> Reader<'a> {
    fn new(src: Box<dyn Read + 'a>, cyrillic: bool) -> Self {
        Reader { data: Vec::new(), pos: 0, src, markers: false, bz_strings: false, cyrillic }
    }

    /// Have `n` bytes from `pos` on in `data`, or fail at the end of the file.
    fn need(&mut self, n: usize) -> Result<()> {
        if self.fill(n)? < n {
            bail!("Unexpected end of file at {} (read of {n} bytes)", self.pos);
        }
        Ok(())
    }

    /// Read until `n` bytes are available from `pos` (fewer at the end).
    fn fill(&mut self, n: usize) -> Result<usize> {
        while self.data.len() < self.pos + n {
            let want = (self.pos + n - self.data.len()).max(16 * 1024);
            let start = self.data.len();
            self.data.resize(start + want, 0);
            let got = loop {
                match self.src.read(&mut self.data[start..]) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    other => break other,
                }
            };
            let got = match got {
                Ok(g) => g,
                Err(e) => {
                    self.data.truncate(start);
                    return Err(e.into());
                }
            };
            self.data.truncate(start + got);
            if got == 0 {
                break;
            }
        }
        Ok(self.data.len().saturating_sub(self.pos).min(n))
    }

    fn check_header(&mut self, magic: &[u8]) -> Result<bool> {
        let have = self.fill(magic.len())?;
        if have == magic.len() && &self.data[..magic.len()] == magic {
            self.pos = magic.len();
            return Ok(true);
        }
        Ok(false)
    }

    fn skip(&mut self, n: usize) -> Result<()> {
        self.need(n)?;
        self.pos += n;
        Ok(())
    }

    fn take(&mut self, n: usize) -> Result<&[u8]> {
        self.need(n)?;
        let start = self.pos;
        self.pos += n;
        Ok(&self.data[start..start + n])
    }

    /// The `|` after a field; nothing at the end of the file.
    fn marker(&mut self) -> Result<()> {
        if !self.markers || self.fill(1)? == 0 {
            return Ok(());
        }
        match self.data[self.pos] {
            b'|' => {
                self.pos += 1;
                Ok(())
            }
            other => bail!("Expected field separator '|' at offset {}, got 0x{other:x}", self.pos),
        }
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let bytes: [u8; N] = self.take(N)?.try_into().expect("N bytes");
        self.marker()?;
        Ok(bytes)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_le_bytes(self.array()?))
    }
    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.array()?))
    }
    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_le_bytes(self.array()?))
    }

    fn decode(&self, raw: &[u8]) -> String {
        let text = if self.cyrillic {
            encoding_rs::WINDOWS_1251.decode_without_bom_handling(raw).0.into_owned()
        } else {
            match std::str::from_utf8(raw) {
                Ok(s) => s.to_string(),
                // Upstream falls back to Latin-1.
                Err(_) => raw.iter().map(|&b| char::from(b)).collect(),
            }
        };
        // Some saves pad names with a NUL and leftovers after it.
        match text.find('\0') {
            Some(end) => text[..end].to_string(),
            None => text,
        }
    }

    /// A length-prefixed string: two bytes, or one counting a closing NUL
    /// in Oblivion's saves. Separators follow both the length and the text.
    fn string(&mut self) -> Result<String> {
        let len = if self.bz_strings { usize::from(self.u8()?) } else { usize::from(self.u16()?) };
        if len == 0 {
            return Ok(String::new());
        }
        let raw = self.take(len)?.to_vec();
        let raw = if self.bz_strings { &raw[..len - 1] } else { &raw[..] };
        let text = self.decode(raw);
        self.marker()?;
        Ok(text)
    }

    /// One byte of length, then the text (Oblivion's plugin names).
    fn bstring(&mut self) -> Result<String> {
        let len = usize::from(self.take(1)?[0]);
        let raw = self.take(len)?.to_vec();
        Ok(self.decode(&raw))
    }

    /// The screenshot: its size from the stream unless given, then RGB (or
    /// RGBA with `alpha`) pixels.
    fn image(&mut self, size: Option<(u32, u32)>, alpha: bool) -> Result<Screenshot> {
        let (width, height) = match size {
            Some(s) => s,
            None => (self.u32()?, self.u32()?),
        };
        if width >= 2000 {
            bail!("Invalid screenshot width: {width}");
        }
        if height >= 2000 {
            bail!("Invalid screenshot height: {height}");
        }
        let pixels = (width * height) as usize;
        let raw = self.take(pixels * if alpha { 4 } else { 3 })?;
        let rgba = if alpha {
            raw.to_vec()
        } else {
            let mut out = Vec::with_capacity(pixels * 4);
            for [r, g, b] in raw.as_chunks::<3>().0 {
                out.extend_from_slice(&[*r, *g, *b, 0xff]);
            }
            out
        };
        Ok(Screenshot { width, height, rgba })
    }

    /// One byte of count, then the names.
    fn plugins(&mut self, bstrings: bool) -> Result<Vec<String>> {
        let count = self.u8()?;
        let mut out = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            let name = if bstrings { self.bstring()? } else { self.string()? };
            if name.len() > 256 {
                bail!("Invalid plugin name at offset {}", self.pos);
            }
            out.push(name);
        }
        Ok(out)
    }

    /// Two bytes of count, then the names.
    fn light_plugins(&mut self) -> Result<Vec<String>> {
        let count = self.u16()?;
        let mut out = Vec::with_capacity(usize::from(count));
        for _ in 0..count {
            let name = self.string()?;
            if name.len() > 256 {
                bail!("Invalid light plugin name at offset {}", self.pos);
            }
            out.push(name);
        }
        Ok(out)
    }

    /// The rest is `compressed` bytes of zlib (1) or LZ4 (2) data: read on
    /// from the decompressed bytes. Only what is read gets decompressed.
    fn decompress(&mut self, format: u16, compressed: u32, uncompressed: u32) -> Result<()> {
        let rest = self.data.split_off(self.pos);
        let src = std::mem::replace(&mut self.src, Box::new(io::empty()));
        let block = Cursor::new(rest).chain(src).take(u64::from(compressed));
        self.src = match format {
            // zlib with its header and checksum, as upstream's `inflateSync`.
            1 => Box::new(flate2::read::ZlibDecoder::new(block)),
            2 => Box::new(Lz4Block::new(block, uncompressed as usize)),
            other => bail!("Unknown compression format: {other}"),
        };
        self.data = Vec::new();
        self.pos = 0;
        Ok(())
    }
}

/// One LZ4 block (no frame), decoded as it is read.
struct Lz4Block<R: Read> {
    input: BufReader<R>,
    out: Vec<u8>,
    served: usize,
    /// The block's size when decoded.
    limit: usize,
    done: bool,
}

impl<R: Read> Lz4Block<R> {
    fn new(input: R, limit: usize) -> Self {
        Lz4Block { input: BufReader::new(input), out: Vec::new(), served: 0, limit, done: false }
    }

    fn byte(&mut self) -> io::Result<Option<u8>> {
        let mut b = [0u8; 1];
        loop {
            match self.input.read(&mut b) {
                Ok(0) => return Ok(None),
                Ok(_) => return Ok(Some(b[0])),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    fn length(&mut self, mut len: usize) -> io::Result<usize> {
        loop {
            let b = self.byte()?.ok_or_else(damaged)?;
            len += usize::from(b);
            if b != 255 {
                return Ok(len);
            }
        }
    }

    /// Decode one sequence: literals, then a match (the last one has none).
    fn sequence(&mut self) -> io::Result<()> {
        let Some(token) = self.byte()? else {
            self.done = true;
            return Ok(());
        };
        let mut literals = usize::from(token >> 4);
        if literals == 15 {
            literals = self.length(literals)?;
        }
        if self.out.len() + literals > self.limit {
            return Err(damaged());
        }
        let start = self.out.len();
        self.out.resize(start + literals, 0);
        self.input.read_exact(&mut self.out[start..])?;
        let Some(lo) = self.byte()? else {
            self.done = true;
            return Ok(());
        };
        let hi = self.byte()?.ok_or_else(damaged)?;
        let offset = usize::from(u16::from_le_bytes([lo, hi]));
        if offset == 0 || offset > self.out.len() {
            return Err(damaged());
        }
        let mut length = usize::from(token & 0x0f);
        if length == 15 {
            length = self.length(length)?;
        }
        length += 4;
        if self.out.len() + length > self.limit {
            return Err(damaged());
        }
        let from = self.out.len() - offset;
        if offset >= length {
            self.out.extend_from_within(from..from + length);
        } else {
            for k in 0..length {
                let b = self.out[from + k];
                self.out.push(b);
            }
        }
        Ok(())
    }
}

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, anyhow!("LZ4 data is damaged"))
}

impl<R: Read> Read for Lz4Block<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.out.len() - self.served < buf.len() && !self.done {
            self.sequence()?;
        }
        let n = buf.len().min(self.out.len() - self.served);
        buf[..n].copy_from_slice(&self.out[self.served..self.served + n]);
        self.served += n;
        Ok(n)
    }
}

/// Writing saves, for tests: the same layouts upstream reads.
#[cfg(test)]
pub(crate) mod testing {
    use std::io::Write;

    /// A field list written the way a game writes it.
    #[derive(Default)]
    pub struct Writer {
        pub out: Vec<u8>,
        /// Fallout 3 / New Vegas: `|` after fields.
        pub markers: bool,
    }

    impl Writer {
        pub fn raw(&mut self, b: &[u8]) -> &mut Self {
            self.out.extend_from_slice(b);
            self
        }
        fn mark(&mut self) {
            if self.markers {
                self.out.push(b'|');
            }
        }
        pub fn u8(&mut self, v: u8) -> &mut Self {
            self.out.push(v);
            self.mark();
            self
        }
        pub fn u16(&mut self, v: u16) -> &mut Self {
            self.out.extend_from_slice(&v.to_le_bytes());
            self.mark();
            self
        }
        pub fn u32(&mut self, v: u32) -> &mut Self {
            self.out.extend_from_slice(&v.to_le_bytes());
            self.mark();
            self
        }
        pub fn i64(&mut self, v: i64) -> &mut Self {
            self.out.extend_from_slice(&v.to_le_bytes());
            self.mark();
            self
        }
        pub fn f32(&mut self, v: f32) -> &mut Self {
            self.out.extend_from_slice(&v.to_le_bytes());
            self.mark();
            self
        }
        /// A string with a two-byte length (an empty one has a single `|`).
        pub fn wstring(&mut self, s: &str) -> &mut Self {
            self.u16(s.len() as u16);
            if s.is_empty() {
                return self;
            }
            self.out.extend_from_slice(s.as_bytes());
            self.mark();
            self
        }
        /// Oblivion's: one byte of length counting the NUL.
        pub fn bzstring(&mut self, s: &str) -> &mut Self {
            self.u8(s.len() as u8 + 1);
            self.out.extend_from_slice(s.as_bytes());
            self.out.push(0);
            self
        }
        pub fn bstring(&mut self, s: &str) -> &mut Self {
            self.out.push(s.len() as u8);
            self.out.extend_from_slice(s.as_bytes());
            self
        }
    }

    /// 2x1 pixels: red, green.
    pub fn pixels(alpha: bool) -> Vec<u8> {
        if alpha { vec![255, 0, 0, 255, 0, 255, 0, 255] } else { vec![255, 0, 0, 0, 255, 0] }
    }

    pub const FILETIME_2020: i64 = (1_577_836_800 + 11_644_473_600) * 10_000_000;

    /// A Skyrim SE save; `compression` 0 (none), 1 (zlib) or 2 (LZ4).
    pub fn skyrim_se(compression: u16, plugins: &[&str], light: &[&str]) -> Vec<u8> {
        let mut w = Writer::default();
        w.raw(b"TESV_SAVEGAME").u32(0).u32(12).u32(42).wstring("Prisoner").u32(7).wstring("Whiterun").wstring("001.02.03");
        w.wstring("NordRace").u16(0).f32(0.0).f32(0.0).i64(FILETIME_2020).u32(2).u32(1).u16(compression);
        w.raw(&pixels(true));
        let mut body = Writer::default();
        body.u8(0x4e).u32(0).u8(plugins.len() as u8);
        for p in plugins {
            body.wstring(p);
        }
        body.u16(light.len() as u16);
        for p in light {
            body.wstring(p);
        }
        // What follows in a real save: the change forms.
        body.raw(&[0x55u8; 300]);
        let compressed = match compression {
            0 => return [w.out, body.out].concat(),
            1 => {
                let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                z.write_all(&body.out).unwrap();
                z.finish().unwrap()
            }
            _ => crate::games::baldursgate3::lspk::testing::lz4_compress(&body.out),
        };
        w.u32(body.out.len() as u32).u32(compressed.len() as u32).raw(&compressed);
        w.out
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    fn read_bytes(bytes: &[u8], full: bool) -> Result<SaveGame> {
        parse(Cursor::new(bytes.to_vec()), "Save 1 - Prisoner.ess", full)
    }

    #[test]
    fn skyrim_se_with_each_compression() {
        for compression in [0, 1, 2] {
            let bytes = skyrim_se(compression, &["Skyrim.esm", "Update.esm", "Mine.esp"], &["Light.esl"]);
            let quick = read_bytes(&bytes, false).unwrap();
            assert_eq!(quick.save_number, 42);
            assert_eq!(quick.character_name, "Prisoner");
            assert_eq!(quick.character_level, 7);
            assert_eq!(quick.location, "Whiterun");
            assert_eq!(quick.play_time, "001.02.03");
            assert_eq!(quick.created, Some(1_577_836_800));
            assert!(quick.screenshot.is_none() && quick.plugins.is_empty());
            let full = read_bytes(&bytes, true).unwrap();
            assert_eq!(full.plugins, ["Skyrim.esm", "Update.esm", "Mine.esp", "Light.esl"], "compression {compression}");
            let shot = full.screenshot.unwrap();
            assert_eq!((shot.width, shot.height), (2, 1));
            assert_eq!(shot.rgba, pixels(true));
            assert!(shot.to_png().unwrap().starts_with(b"\x89PNG"));
        }
    }

    #[test]
    fn original_skyrim_has_an_rgb_screenshot() {
        let mut w = Writer::default();
        w.raw(b"TESV_SAVEGAME").u32(0).u32(9).u32(3).wstring("Dovahkiin").u32(10).wstring("Riverwood").wstring("000.01.00");
        w.wstring("NordRace").u16(1).f32(0.0).f32(0.0).i64(FILETIME_2020).u32(2).u32(1).raw(&pixels(false));
        w.u8(0x4a).u32(0).u8(2).wstring("Skyrim.esm").wstring("Update.esm");
        let full = read_bytes(&w.out, true).unwrap();
        assert_eq!(full.plugins, ["Skyrim.esm", "Update.esm"]);
        assert_eq!(full.screenshot.unwrap().rgba, pixels(true), "RGB becomes RGBA");
    }

    #[test]
    fn fallout_3_and_new_vegas_have_separators() {
        for new_vegas in [false, true] {
            let mut w = Writer::default();
            w.raw(b"FO3SAVEGAME").raw(&[0; 4]).raw(&[0x30, 0, 0, 0]).raw(&[0x7c]);
            if new_vegas {
                // New Vegas' extra field: five bytes, then a separator.
                w.raw(b"\x05\x00abc|");
            }
            w.markers = true;
            w.u32(2).u32(1).u32(2928).wstring("Athena").wstring("").u32(5).wstring("Vault 101").wstring("001.33.29");
            w.raw(&pixels(false));
            w.raw(&[0u8; 5]).u8(2).wstring("Fallout3.esm").wstring("Anchorage.esm");
            let quick = read_bytes(&w.out, false).unwrap();
            assert_eq!((quick.save_number, quick.character_level), (2928, 5), "new vegas: {new_vegas}");
            assert_eq!((quick.character_name.as_str(), quick.location.as_str()), ("Athena", "Vault 101"));
            assert_eq!(quick.created, None, "the file's time is used");
            let full = read_bytes(&w.out, true).unwrap();
            assert_eq!(full.plugins, ["Fallout3.esm", "Anchorage.esm"]);
            assert_eq!(full.screenshot.unwrap().width, 2);
        }
    }

    #[test]
    fn fallout_4() {
        let mut w = Writer::default();
        w.raw(b"FO4_SAVEGAME").u32(0).u32(11).u32(77).wstring("Nora").u32(12).wstring("Sanctuary").wstring("0d.2h.1m");
        w.wstring("HumanRace").u16(1).f32(0.0).f32(0.0).i64(FILETIME_2020).u32(2).u32(1).raw(&pixels(true));
        w.u8(0x44).wstring("1.10.163.0").u32(0).u8(1).wstring("Fallout4.esm").u16(1).wstring("ccbgsfo4001-pipboy(black).esl");
        let full = read_bytes(&w.out, true).unwrap();
        assert_eq!(full.character_name, "Nora");
        assert_eq!(full.plugins, ["Fallout4.esm", "ccbgsfo4001-pipboy(black).esl"]);
    }

    #[test]
    fn oblivion() {
        let mut w = Writer::default();
        w.raw(b"TES4SAVEGAME").raw(&[0, 125]).raw(&[0; 16]).u32(0).u32(0).u32(9);
        w.bzstring("WoodElf").u16(1).bzstring("Imperial Prison").f32(1.05).u32(0);
        for v in [2010u16, 11, 6, 13, 19, 2, 18, 0] {
            w.u16(v);
        }
        w.u32(0).u32(2).u32(1).raw(&pixels(false)).u8(1).bstring("Oblivion.esm");
        let full = read_bytes(&w.out, true).unwrap();
        assert_eq!(full.character_name, "WoodElf");
        assert_eq!(full.location, "Imperial Prison");
        assert_eq!(full.play_time, "1 days, 1 hours");
        assert_eq!(full.plugins, ["Oblivion.esm"]);
        assert!(full.created.is_some());
    }

    #[test]
    fn damaged_saves_fail() {
        assert!(read_bytes(b"NOT A SAVE", false).is_err());
        let bytes = skyrim_se(2, &["Skyrim.esm"], &[]);
        // Cut anywhere before the plugin list.
        for cut in [20, 40, 80, 100] {
            assert!(read_bytes(&bytes[..cut], true).is_err(), "cut at {cut}");
        }
        assert!(read_bytes(&bytes[..30], false).is_err());
        // An LZ4 match reaching before the start of the data.
        let mut lz4 = Lz4Block::new(Cursor::new(vec![0x00, 0x10, 0x00]), 100);
        assert!(lz4.read(&mut [0u8; 8]).is_err());
        // A screenshot too big to be one.
        let mut w = Writer::default();
        w.raw(b"FO4_SAVEGAME").u32(0).u32(11).u32(1).wstring("A").u32(1).wstring("B").wstring("C").wstring("D");
        w.u16(0).f32(0.0).f32(0.0).i64(FILETIME_2020).u32(5000).u32(1);
        assert!(read_bytes(&w.out, false).is_ok());
        assert!(read_bytes(&w.out, true).unwrap_err().to_string().contains("width"));
    }

    #[test]
    fn names_decide_the_encoding() {
        assert!(cyrillic_name("Сохранение 12 - Довакин.ess"));
        assert!(!cyrillic_name("Save 12 - Dovahkiin.ess"));
        assert!(!cyrillic_name("12.ess"));
        let r = Reader::new(Box::new(io::empty()), true);
        assert_eq!(r.decode(&[0xc4, 0xee, 0xe2]), "Дов");
        let r = Reader::new(Box::new(io::empty()), false);
        assert_eq!(r.decode(b"Caf\xe9"), "Café", "Latin-1 when it isn't UTF-8");
        assert_eq!(r.decode("Ч\0junk".as_bytes()), "Ч");
    }

    /// Upstream's own test saves and what its parser reads from them
    /// (`extensions/gamebryo-savegame-management/test`), when the repository
    /// has them.
    #[test]
    fn upstream_test_saves() {
        use sha2::Digest;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../extensions/gamebryo-savegame-management/test");
        let Ok(games) = std::fs::read_dir(root.join("saves")) else { return };
        let mut checked = 0;
        for game in games.flatten() {
            for save in std::fs::read_dir(game.path()).unwrap().flatten() {
                let path = save.path();
                let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
                let expected = root.join("expected").join(game.file_name()).join(format!("{stem}.json"));
                let Ok(text) = std::fs::read_to_string(&expected) else { continue };
                let want: serde_json::Value = serde_json::from_str(&text).unwrap();
                if want.get("error").is_some() {
                    continue;
                }
                let trim = |v: &serde_json::Value| v.as_str().unwrap_or("").split('\0').next().unwrap().to_string();
                for (key, full) in [("quick", false), ("full", true)] {
                    let w = &want[key];
                    let got = read(&path, full).unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
                    let at = format!("{} ({key})", path.display());
                    assert_eq!(got.character_name, trim(&w["characterName"]), "{at}");
                    assert_eq!(got.character_level, w["characterLevel"].as_i64().unwrap(), "{at}");
                    assert_eq!(got.location, trim(&w["location"]), "{at}");
                    assert_eq!(i64::from(got.save_number), w["saveNumber"].as_i64().unwrap(), "{at}");
                    assert_eq!(got.play_time, trim(&w["playTime"]), "{at}");
                    if full {
                        let plugins: Vec<String> =
                            w["plugins"].as_array().unwrap().iter().map(|p| p.as_str().unwrap().to_string()).collect();
                        assert_eq!(got.plugins, plugins, "{at}");
                        let shot = got.screenshot.unwrap();
                        if let Some(size) = w.get("screenshotSize") {
                            assert_eq!(i64::from(shot.width), size["width"].as_i64().unwrap(), "{at}");
                            assert_eq!(i64::from(shot.height), size["height"].as_i64().unwrap(), "{at}");
                        }
                        if let Some(hash) = w.get("screenshotHash").and_then(|h| h.as_str()) {
                            assert_eq!(hex::encode(sha2::Sha256::digest(&shot.rgba)), hash, "{at}");
                        }
                    }
                    if !full && w.get("creationTime").is_some() && !matches!(game.file_name().to_str(), Some("oblivion" | "fallout3" | "falloutnv")) {
                        assert_eq!(got.created, w["creationTime"].as_i64(), "{at}");
                    }
                }
                checked += 1;
            }
        }
        assert!(checked >= 18, "{checked} saves checked");
    }
}
