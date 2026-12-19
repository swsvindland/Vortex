//! Bethesda's archives (upstream `gamebryo-archive-support`, which registers
//! the `bsa` and `ba2` archive types): the file lists of BSA archives
//! (Oblivion v103, Fallout 3, New Vegas and Skyrim v104, Skyrim SE v105) and
//! BA2 archives (Fallout 4 and Starfield, general and texture archives), and
//! writing a small uncompressed BSA.
//!
//! What upstream does with them: list a folder of `Skyrim - Interface.bsa`
//! (the font check, `gamebryo-test-settings`) and create the BSA redirection
//! archive (`gamebryo-archive-invalidation`). Upstream's conflict detection
//! doesn't look into archives, so neither does `conflicts.rs`. Only the
//! indexes are read here: nothing is extracted, so compressed data (zlib,
//! Skyrim SE's LZ4) is never touched.
//!
//! Also the archive version check of `gamebryo_plugin_management/archiveCheck.ts`
//! (the "incompatible-mod-archives" test): which games an archive's version
//! is for.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};

/// What kind of archive an index came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Bsa,
    /// A BA2 of loose files (`GNRL`).
    Ba2General,
    /// A BA2 of textures (`DX10`).
    Ba2Textures,
}

/// An archive's file list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveIndex {
    pub kind: ArchiveKind,
    /// The version in the header (0x67, 0x68, 0x69 for BSA; 1 to 8 for BA2).
    pub version: u32,
    /// Each file's path in the archive with `\` between folders, in the
    /// archive's order and case.
    pub files: Vec<String>,
}

const BSA_MAGIC: &[u8; 4] = b"BSA\0";
const BA2_MAGIC: &[u8; 4] = b"BTDX";
pub const BSA_OBLIVION: u32 = 0x67;
pub const BSA_FALLOUT3: u32 = 0x68;
pub const BSA_SKYRIMSE: u32 = 0x69;
const FLAG_DIR_NAMES: u32 = 0x1;
const FLAG_FILE_NAMES: u32 = 0x2;

/// Read the file list of a BSA or BA2 archive, told apart by their header.
pub fn read_index(path: &Path) -> Result<ArchiveIndex> {
    let file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
    let mut r = BufReader::new(file);
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic).with_context(|| format!("reading {}", path.display()))?;
    r.seek(SeekFrom::Start(0))?;
    let index = match &magic {
        BSA_MAGIC => read_bsa(&mut r, len),
        BA2_MAGIC => read_ba2(&mut r, len),
        _ => bail!("not a BSA or BA2 archive"),
    };
    index.with_context(|| format!("reading {}", path.display()))
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut x = [0u8; 8];
    x.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(x)
}

/// Names in these archives are bytes in the game's code page; ASCII in
/// practice. Bytes past ASCII are kept as Latin-1.
fn name_of(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

/// A count read from a header, refused when it can't fit in the file.
fn bounded(count: u32, each: u64, len: u64, what: &str) -> Result<usize> {
    if u64::from(count).saturating_mul(each) > len {
        bail!("damaged archive: {count} {what}");
    }
    Ok(count as usize)
}

/// A BSA: the header, the folder records, then each folder's name and file
/// records in the same order, then the file names (upstream `loadBSA`).
fn read_bsa<R: Read + Seek>(r: &mut R, len: u64) -> Result<ArchiveIndex> {
    let mut header = [0u8; 36];
    r.read_exact(&mut header).context("the archive is too short")?;
    let version = u32_at(&header, 4);
    if ![BSA_OBLIVION, BSA_FALLOUT3, BSA_SKYRIMSE].contains(&version) {
        bail!("Unsupported BSA version: 0x{version:x}");
    }
    let header_size = u32_at(&header, 8);
    let flags = u32_at(&header, 12);
    let folder_count = bounded(u32_at(&header, 16), 16, len, "folders")?;
    let file_count = bounded(u32_at(&header, 20), 16, len, "files")?;
    let names_len = u32_at(&header, 28);
    if u64::from(names_len) > len {
        bail!("damaged archive: file names past its end");
    }
    if flags & FLAG_FILE_NAMES == 0 {
        bail!("the archive doesn't store its file names");
    }
    r.seek(SeekFrom::Start(u64::from(header_size.max(36))))?;
    let record = if version == BSA_SKYRIMSE { 24 } else { 16 };
    let mut records = vec![0u8; folder_count * record];
    r.read_exact(&mut records).context("damaged archive: folder records")?;
    // Folder (name, number of files), in the order of their file records.
    let mut folders: Vec<(String, usize)> = Vec::with_capacity(folder_count);
    let mut total = 0usize;
    for i in 0..folder_count {
        let count = u32_at(&records, i * record + 8) as usize;
        let name = if flags & FLAG_DIR_NAMES != 0 {
            let mut n = [0u8; 1];
            r.read_exact(&mut n).context("damaged archive: folder name")?;
            let mut bytes = vec![0u8; n[0] as usize];
            r.read_exact(&mut bytes).context("damaged archive: folder name")?;
            let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            name_of(&bytes[..end])
        } else {
            String::new()
        };
        total = total.saturating_add(count);
        if total > file_count {
            bail!("damaged archive: more files in its folders than in its header");
        }
        // The file records (hash, size, offset) aren't needed for a list.
        r.seek(SeekFrom::Current((count * 16) as i64))?;
        folders.push((name, count));
    }
    let mut names = vec![0u8; names_len as usize];
    r.read_exact(&mut names).context("damaged archive: file names")?;
    let mut names = names.split(|&b| b == 0).map(name_of);
    let mut files = Vec::with_capacity(total);
    for (folder, count) in folders {
        for _ in 0..count {
            let name = names.next().context("damaged archive: fewer file names than files")?;
            files.push(if folder.is_empty() { name } else { format!("{folder}\\{name}") });
        }
    }
    Ok(ArchiveIndex { kind: ArchiveKind::Bsa, version, files })
}

/// A BA2: the header points at the name table at its end, each name a
/// length and that many bytes (upstream `loadBA2`).
fn read_ba2<R: Read + Seek>(r: &mut R, len: u64) -> Result<ArchiveIndex> {
    let mut header = [0u8; 24];
    r.read_exact(&mut header).context("the archive is too short")?;
    let version = u32_at(&header, 4);
    let kind = match &header[8..12] {
        b"GNRL" => ArchiveKind::Ba2General,
        b"DX10" => ArchiveKind::Ba2Textures,
        other => bail!("Unknown BA2 type: \"{}\"", name_of(other)),
    };
    let count = bounded(u32_at(&header, 12), 2, len, "files")?;
    let table = u64_at(&header, 16);
    if table > len {
        bail!("damaged archive: name table past its end");
    }
    r.seek(SeekFrom::Start(table))?;
    let mut rest = Vec::new();
    r.read_to_end(&mut rest)?;
    let mut files = Vec::with_capacity(count);
    let mut at = 0usize;
    while files.len() < count && at + 2 <= rest.len() {
        let n = u16::from_le_bytes([rest[at], rest[at + 1]]) as usize;
        at += 2;
        if at + n > rest.len() {
            break;
        }
        files.push(name_of(&rest[at..at + n]));
        at += n;
    }
    if files.len() < count {
        bail!("damaged archive: {} file names for {count} files", files.len());
    }
    Ok(ArchiveIndex { kind, version, files })
}

impl ArchiveIndex {
    /// The entries of a folder in the archive (upstream `readDir`): its
    /// sub-folders (lowercase) first, then its files' names. `dir` is
    /// matched without regard to case; `""` is the archive's top.
    pub fn read_dir(&self, dir: &str) -> Vec<String> {
        let mut query = dir.replace('/', "\\").trim_matches('\\').to_lowercase();
        if !query.is_empty() {
            query.push('\\');
        }
        let mut sub: Vec<String> = Vec::new();
        let mut files = Vec::new();
        for f in &self.files {
            let lower = f.to_lowercase();
            if !lower.starts_with(&query) {
                continue;
            }
            match lower[query.len()..].find('\\') {
                None => files.push(f[query.len()..].to_string()),
                Some(at) => {
                    let name = lower[query.len()..query.len() + at].to_string();
                    if !sub.contains(&name) {
                        sub.push(name);
                    }
                }
            }
        }
        sub.extend(files);
        sub
    }
}

/// The archive version as upstream's `streamArchiveVersion` reads it: the
/// sum of the header's bytes 4 to 7 (the version for every real archive);
/// 0 when it can't be read.
pub fn header_version(path: &Path) -> u32 {
    let mut b = [0u8; 8];
    match File::open(path).and_then(|mut f| f.read_exact(&mut b)) {
        Ok(()) => b[4..8].iter().map(|&x| u32::from(x)).sum(),
        Err(_) => 0,
    }
}

/// The archive formats each game loads (upstream `archiveData`).
pub struct ArchiveGame {
    pub game_id: &'static str,
    /// The name upstream's message uses.
    pub name: &'static str,
    pub versions: &'static [u32],
    /// "BSA" or "BA2".
    pub kind: &'static str,
}

pub const ARCHIVE_GAMES: &[ArchiveGame] = &[
    ArchiveGame { game_id: "skyrim", name: "Skyrim (2011)", versions: &[104, 103], kind: "BSA" },
    ArchiveGame { game_id: "skyrimse", name: "Skyrim Special Edition", versions: &[105], kind: "BSA" },
    ArchiveGame { game_id: "skyrimvr", name: "Skyrim VR", versions: &[105], kind: "BSA" },
    ArchiveGame { game_id: "oblivion", name: "Oblivion", versions: &[103], kind: "BSA" },
    ArchiveGame { game_id: "fallout3", name: "Fallout 3", versions: &[104], kind: "BSA" },
    // Upstream writes `newvegas`, which no game is, so it never checks New Vegas.
    ArchiveGame { game_id: "falloutnv", name: "Fallout New Vegas", versions: &[104], kind: "BSA" },
    ArchiveGame { game_id: "fallout4", name: "Fallout 4", versions: &[8, 7, 1], kind: "BA2" },
    ArchiveGame { game_id: "fallout4vr", name: "Fallout 4 VR", versions: &[1], kind: "BA2" },
    ArchiveGame { game_id: "fallout76", name: "Fallout 76", versions: &[1], kind: "BA2" },
    ArchiveGame { game_id: "starfield", name: "Starfield", versions: &[3, 2, 1], kind: "BA2" },
];

/// The row for a game; `None` for games whose archives aren't checked.
pub fn archive_game(game_id: &str) -> Option<&'static ArchiveGame> {
    ARCHIVE_GAMES.iter().find(|g| g.game_id == game_id)
}

/// The games an archive of `version` is for, as upstream names them.
pub fn games_for_version(version: u32) -> Vec<&'static str> {
    ARCHIVE_GAMES.iter().filter(|g| g.versions.contains(&version)).map(|g| g.name).collect()
}

// ----- the incompatible archives check ---------------------------------------

/// "incompatible-mod-archives" (upstream `testIncompatibleArchives`), run
/// when the plugins change.
pub const INCOMPATIBLE_ARCHIVES: crate::test_runner::Check = crate::test_runner::Check {
    id: "incompatible-mod-archives",
    events: &[crate::test_runner::Event::PluginsChanged],
    run: incompatible_archives,
};

/// An archive an enabled plugin loads that is made for another game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncompatibleArchive {
    pub name: String,
    pub version: u32,
    pub plugin: String,
    /// The mod the plugin comes from; `None` when not managed here.
    pub mod_name: Option<String>,
}

/// The archives in `data` that the plugins load (an archive whose name
/// starts with the plugin's name, without extensions) and whose version
/// isn't `game`'s. `plugins` are the enabled plugins that aren't the
/// game's own, in load order, with the mod each comes from.
pub fn find_incompatible(data: &Path, game: &ArchiveGame, plugins: &[(String, Option<String>)]) -> Result<Vec<IncompatibleArchive>> {
    let stem = |name: &str| -> String {
        let n = name.rsplit_once('.').map_or(name, |(s, _)| s);
        n.to_lowercase()
    };
    let mut archives: Vec<String> = std::fs::read_dir(data)
        .with_context(|| format!("reading {}", data.display()))?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| {
            let ext = n.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
            ext == "bsa" || ext == "ba2"
        })
        .collect();
    archives.sort();
    let mut out = Vec::new();
    for (plugin, mod_name) in plugins {
        let p = stem(plugin);
        for a in archives.iter().filter(|a| stem(a).starts_with(&p)) {
            let version = header_version(&data.join(a));
            if !game.versions.contains(&version) {
                out.push(IncompatibleArchive { name: a.clone(), version, plugin: plugin.clone(), mod_name: mod_name.clone() });
            }
        }
    }
    Ok(out)
}

/// Upstream's description of the problem.
pub fn incompatible_description(game: &ArchiveGame, issues: &[IncompatibleArchive]) -> String {
    // By mod, those not managed here first (upstream's `noMod` group).
    let mut groups: Vec<(Option<&str>, Vec<&IncompatibleArchive>)> = vec![(None, Vec::new())];
    for i in issues {
        match groups.iter_mut().find(|(m, _)| *m == i.mod_name.as_deref()) {
            Some((_, list)) => list.push(i),
            None => groups.push((i.mod_name.as_deref(), vec![i])),
        }
    }
    let mut text = format!(
        "Some of the archives in your load order are incompatible with {}. Using incompatible archives may cause your game to crash on load.",
        game.name
    );
    for (m, list) in groups.iter().filter(|(_, l)| !l.is_empty()) {
        text.push_str(&format!("\n\nIncompatible Archives {}:", m.unwrap_or("not managed by Vortex RS")));
        for a in list {
            let games = games_for_version(a.version);
            let games = if games.is_empty() { "an unknown game".to_string() } else { games.join("/") };
            text.push_str(&format!("\n- {} - Is loaded by {}, but is intended for use in {games}.", a.name, a.plugin));
        }
    }
    let versions: Vec<String> = game.versions.iter().map(u32::to_string).collect();
    text.push_str(&format!(
        "\n\nYou can fix this problem yourself by removing any mods that are not intended to be used with {}. \
         If you downloaded these mods from the correct game site at Nexus Mods, you should inform the mod author of this issue. \
         Archives for this game must be {} files (v{}).",
        game.name,
        game.kind,
        versions.join("/")
    ));
    text
}

fn incompatible_archives(engine: &std::sync::Arc<crate::engine::Engine>) -> Result<Option<crate::test_runner::TestResult>> {
    let Some(game) = engine.game() else { return Ok(None) };
    let Some(row) = archive_game(game.id()) else { return Ok(None) };
    let Some(game_dir) = engine.game_dir() else { return Ok(None) };
    let plugins: Vec<(String, Option<String>)> = {
        let s = engine.snapshot();
        let Some(rows) = s.plugins.as_ref() else { return Ok(None) };
        rows.iter().filter(|r| r.enabled && !r.native).map(|r| (r.name.clone(), r.mod_name.clone())).collect()
    };
    if plugins.is_empty() {
        return Ok(None);
    }
    match find_incompatible(&game.mod_dir(&game_dir), row, &plugins) {
        Ok(issues) if issues.is_empty() => Ok(None),
        Ok(issues) => Ok(Some(crate::test_runner::TestResult::new(
            crate::test_runner::Severity::Error,
            "Incompatible mod archive(s)",
            incompatible_description(row, &issues),
        ))),
        Err(e) => {
            engine.send_note(
                crate::notifications::Note::new(crate::engine::Level::Error, format!("{e:#}")).title("Error checking for archive errors"),
            );
            Ok(None)
        }
    }
}

// ----- writing ---------------------------------------------------------------

/// The hash a BSA stores for a file or folder name (upstream
/// `calculateBSAHash`, after BSAs' own `GenHash`).
pub fn bsa_hash(name: &str) -> u64 {
    let lower: Vec<u8> = name
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' => b + 0x20,
            b'/' => b'\\',
            b => b,
        })
        .collect();
    let ext_at = lower.iter().rposition(|&b| b == b'.').unwrap_or(lower.len());
    let stem = &lower[..ext_at];
    let ext = &lower[ext_at..];
    let rolling = |bytes: &[u8]| bytes.iter().fold(0u32, |h, &b| h.wrapping_mul(0x1003f).wrapping_add(u32::from(b)));
    let mut hash1: u32 = 0;
    if !stem.is_empty() {
        let n = stem.len();
        hash1 = u32::from(stem[n - 1])
            | (if n > 2 { u32::from(stem[n - 2]) } else { 0 } << 8)
            | ((n as u32) << 16)
            | (u32::from(stem[0]) << 24);
    }
    if ext.is_empty() {
        return u64::from(hash1);
    }
    match &ext[1..] {
        b"kf" => hash1 |= 0x80,
        b"nif" => hash1 |= 0x8000,
        b"dds" => hash1 |= 0x8080,
        b"wav" => hash1 |= 0x8000_0000,
        _ => {}
    }
    // The middle of the name (from its second character to two before the
    // extension), then the extension with its dot.
    let middle = if ext_at >= 3 { rolling(&lower[1..ext_at - 2]) } else { 0 };
    let hash2 = middle.wrapping_add(rolling(ext));
    u64::from(hash1) | (u64::from(hash2) << 32)
}

/// A file to write: its name and content.
type Entry<'a> = (&'a str, &'a [u8]);

/// Write an uncompressed BSA holding `files` (path in the archive, content),
/// as upstream's `BSAWriter` does for BSA redirection.
pub fn write_bsa(path: &Path, version: u32, files: &[(String, Vec<u8>)]) -> Result<()> {
    if ![BSA_OBLIVION, BSA_FALLOUT3].contains(&version) {
        bail!("can't write a BSA of version 0x{version:x}");
    }
    // Files by folder, in the order first seen.
    let mut folders: Vec<(String, Vec<Entry<'_>>)> = Vec::new();
    for (p, data) in files {
        let p = p.as_str();
        let (folder, name) = match p.rfind(['\\', '/']) {
            Some(at) => (p[..at].replace('/', "\\"), &p[at + 1..]),
            None => (String::new(), p),
        };
        match folders.iter_mut().find(|(f, _)| f.eq_ignore_ascii_case(&folder)) {
            Some((_, list)) => list.push((name, data)),
            None => folders.push((folder, vec![(name, data)])),
        }
    }
    let folder_names_len: usize = folders.iter().map(|(f, _)| f.len()).sum();
    let file_names_len: usize = folders.iter().flat_map(|(_, l)| l.iter()).map(|(n, _)| n.len() + 1).sum();
    let mut file_flags = 0u32;
    for (_, list) in &folders {
        for (name, _) in list {
            let ext = name.rsplit_once('.').map(|(_, e)| e.to_lowercase()).unwrap_or_default();
            let bit = ["nif", "dds", "xml", "wav", "mp3", "txt", "spt", "tex", "ctl"].iter().position(|e| *e == ext);
            if let Some(bit) = bit {
                file_flags |= 1 << bit;
            }
        }
    }
    let folder_records = 36 + folders.len() * 16;
    let folder_data: usize = folders.iter().map(|(f, l)| 1 + f.len() + 1 + l.len() * 16).sum();
    let names_at = folder_records + folder_data;
    let mut data_at = names_at + file_names_len;

    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(BSA_MAGIC);
    for v in [
        version,
        36,
        FLAG_DIR_NAMES | FLAG_FILE_NAMES,
        folders.len() as u32,
        files.len() as u32,
        folder_names_len as u32,
        file_names_len as u32,
        file_flags,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    let mut block_at = folder_records;
    for (folder, list) in &folders {
        out.extend_from_slice(&bsa_hash(folder).to_le_bytes());
        out.extend_from_slice(&(list.len() as u32).to_le_bytes());
        // Points at the folder's name, counting the file names block in (as the games do).
        out.extend_from_slice(&((block_at + file_names_len) as u32).to_le_bytes());
        block_at += 1 + folder.len() + 1 + list.len() * 16;
    }
    for (folder, list) in &folders {
        out.push((folder.len() + 1) as u8);
        out.extend_from_slice(folder.as_bytes());
        out.push(0);
        for (name, data) in list {
            out.extend_from_slice(&bsa_hash(name).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data_at as u32).to_le_bytes());
            data_at += data.len();
        }
    }
    for (_, list) in &folders {
        for (name, _) in list {
            out.extend_from_slice(name.as_bytes());
            out.push(0);
        }
    }
    for (_, list) in &folders {
        for (_, data) in list {
            out.extend_from_slice(data);
        }
    }
    let mut f = File::create(path).with_context(|| format!("creating {}", path.display()))?;
    f.write_all(&out).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A BSA as the games write them: `files` are (folder, name, data). The
    /// Skyrim SE layout has 24-byte folder records; data may be "compressed"
    /// (the default-compressed flag), which the list doesn't care about.
    pub(crate) fn bsa_bytes(version: u32, compressed: bool, files: &[(&str, &str, &[u8])]) -> Vec<u8> {
        let mut folders: Vec<(&str, Vec<Entry<'_>>)> = Vec::new();
        for (folder, name, data) in files {
            match folders.iter_mut().find(|(f, _)| f == folder) {
                Some((_, l)) => l.push((name, data)),
                None => folders.push((folder, vec![(name, data)])),
            }
        }
        let record = if version == BSA_SKYRIMSE { 24 } else { 16 };
        let names_len: usize = files.iter().map(|(_, n, _)| n.len() + 1).sum();
        let mut out = Vec::new();
        out.extend_from_slice(b"BSA\0");
        let flags = 0x3 | if compressed { 0x4 } else { 0 };
        for v in [version, 36, flags, folders.len() as u32, files.len() as u32, folders.iter().map(|(f, _)| f.len() as u32).sum(), names_len as u32, 0] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let mut at = 36 + folders.len() * record;
        for (folder, list) in &folders {
            out.extend_from_slice(&bsa_hash(folder).to_le_bytes());
            out.extend_from_slice(&(list.len() as u32).to_le_bytes());
            if version == BSA_SKYRIMSE {
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&((at + names_len) as u64).to_le_bytes());
            } else {
                out.extend_from_slice(&((at + names_len) as u32).to_le_bytes());
            }
            at += 2 + folder.len() + list.len() * 16;
        }
        let mut data_at = at + names_len;
        for (folder, list) in &folders {
            out.push((folder.len() + 1) as u8);
            out.extend_from_slice(folder.as_bytes());
            out.push(0);
            for (name, data) in list {
                out.extend_from_slice(&bsa_hash(name).to_le_bytes());
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(&(data_at as u32).to_le_bytes());
                data_at += data.len();
            }
        }
        for (_, list) in &folders {
            for (name, _) in list {
                out.extend_from_slice(name.as_bytes());
                out.push(0);
            }
        }
        for (_, list) in &folders {
            for (_, data) in list {
                out.extend_from_slice(data);
            }
        }
        out
    }

    /// A BA2 with `names` (general, or texture records when `textures`).
    pub(crate) fn ba2_bytes(version: u32, textures: bool, names: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"BTDX");
        out.extend_from_slice(&version.to_le_bytes());
        out.extend_from_slice(if textures { b"DX10" } else { b"GNRL" });
        out.extend_from_slice(&(names.len() as u32).to_le_bytes());
        let table_at = out.len() + 8;
        out.extend_from_slice(&0u64.to_le_bytes());
        // Starfield's headers are longer.
        if version >= 2 {
            out.extend_from_slice(&[0u8; 8]);
        }
        if version == 3 {
            out.extend_from_slice(&[0u8; 4]);
        }
        for _ in names {
            if textures {
                // 24 bytes of texture header and one 24-byte chunk.
                let mut rec = vec![0u8; 24];
                rec[0x0d] = 1;
                out.extend_from_slice(&rec);
                out.extend_from_slice(&[0u8; 24]);
            } else {
                out.extend_from_slice(&[0u8; 36]);
            }
        }
        out.extend_from_slice(b"some data");
        let at = out.len() as u64;
        out[table_at - 8..table_at].copy_from_slice(&at.to_le_bytes());
        for n in names {
            out.extend_from_slice(&(n.len() as u16).to_le_bytes());
            out.extend_from_slice(n.as_bytes());
        }
        out
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// Upstream's own test archives (`extensions/gamebryo-archive-support/test-data`).
    fn upstream_test_data(name: &str) -> Option<std::path::PathBuf> {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../extensions/gamebryo-archive-support/test-data").join(name);
        p.is_file().then_some(p)
    }

    /// The (folder, file) hashes a BSA stores, in order.
    fn stored_hashes(b: &[u8]) -> (Vec<u64>, Vec<u64>) {
        let version = u32_at(b, 4);
        let folders = u32_at(b, 16) as usize;
        let record = if version == BSA_SKYRIMSE { 24 } else { 16 };
        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        let mut at = 36 + folders * record;
        for i in 0..folders {
            dirs.push(u64_at(b, 36 + i * record));
            let count = u32_at(b, 36 + i * record + 8) as usize;
            at += 1 + b[at] as usize;
            for j in 0..count {
                files.push(u64_at(b, at + j * 16));
            }
            at += count * 16;
        }
        (dirs, files)
    }

    #[test]
    fn reads_upstreams_test_archives() {
        let expected = [
            "meshes\\weapons\\sword.nif",
            "meshes\\weapons\\shield.nif",
            "textures\\armor\\iron.dds",
            "scripts\\quest\\main.pex",
        ];
        for (name, version) in [("test-v103.bsa", 103), ("test-v104.bsa", 104), ("test-v105.bsa", 105)] {
            let Some(p) = upstream_test_data(name) else {
                eprintln!("upstream's {name} isn't there; skipped");
                continue;
            };
            let index = read_index(&p).unwrap();
            assert_eq!(index.version, version);
            let mut files = index.files.clone();
            files.sort();
            let mut want = expected.to_vec();
            want.sort();
            assert_eq!(files, want, "{name}");
            // The hashes upstream's writer stored are the ones computed here.
            let bytes = std::fs::read(&p).unwrap();
            let (dirs, hashes) = stored_hashes(&bytes);
            let folders: Vec<&str> = index.files.iter().map(|f| f.rsplit_once('\\').unwrap().0).collect::<Vec<_>>();
            let mut unique = folders.clone();
            unique.dedup();
            assert_eq!(dirs, unique.iter().map(|f| bsa_hash(f)).collect::<Vec<_>>(), "{name}: folder hashes");
            let names: Vec<u64> = index.files.iter().map(|f| bsa_hash(f.rsplit_once('\\').unwrap().1)).collect();
            assert_eq!(hashes, names, "{name}: file hashes");
        }
        let lists = [
            ("test-gnrl.ba2", ArchiveKind::Ba2General, vec!["meshes\\weapon\\gun.nif", "scripts\\myscript.pex", "materials\\test.bgsm"]),
            ("test-dx10.ba2", ArchiveKind::Ba2Textures, vec!["textures\\weapons\\gun_d.dds", "textures\\weapons\\gun_n.dds"]),
        ];
        for (name, kind, want) in lists {
            let Some(p) = upstream_test_data(name) else { continue };
            let index = read_index(&p).unwrap();
            assert_eq!((index.kind, index.version), (kind, 1));
            assert_eq!(index.files, want);
        }
    }

    #[test]
    fn hashes_ignore_case_and_slashes() {
        assert_eq!(bsa_hash("Interface\\Fonts_EN.swf"), bsa_hash("interface/fonts_en.swf"));
        // "a.dds": the last and first letters, the length, the dds bits; then
        // the extension's own hash above.
        let ext = ".dds".bytes().fold(0u32, |h, b| h.wrapping_mul(0x1003f).wrapping_add(u32::from(b)));
        assert_eq!(bsa_hash("a.dds"), 0x6101_80e1 | (u64::from(ext) << 32));
        assert_eq!(bsa_hash("ab"), u64::from(0x6102_0062u32));
    }

    #[test]
    fn lists_every_bsa_version() {
        let dir = tempfile::tempdir().unwrap();
        for (version, compressed) in [(BSA_OBLIVION, false), (BSA_FALLOUT3, true), (BSA_SKYRIMSE, true)] {
            let files: &[(&str, &str, &[u8])] = &[
                ("interface", "fonts_en.swf", b"x"),
                ("interface", "fontconfig.txt", b"yy"),
                ("interface\\controls", "gamepad.txt", b""),
                ("meshes", "Thing.NIF", b"zzz"),
            ];
            let p = write(dir.path(), &format!("v{version}.bsa"), &bsa_bytes(version, compressed, files));
            let index = read_index(&p).unwrap();
            assert_eq!(index.kind, ArchiveKind::Bsa);
            assert_eq!(index.version, version);
            assert_eq!(
                index.files,
                ["interface\\fonts_en.swf", "interface\\fontconfig.txt", "interface\\controls\\gamepad.txt", "meshes\\Thing.NIF"]
            );
            assert_eq!(index.read_dir("interface"), ["controls", "fonts_en.swf", "fontconfig.txt"]);
            assert_eq!(index.read_dir("Interface\\"), ["controls", "fonts_en.swf", "fontconfig.txt"]);
            assert_eq!(index.read_dir(""), ["interface", "meshes"]);
            assert_eq!(index.read_dir("meshes"), ["Thing.NIF"]);
            assert_eq!(header_version(&p), version);
        }
    }

    #[test]
    fn lists_ba2_archives() {
        let dir = tempfile::tempdir().unwrap();
        for version in [1, 7, 8, 2, 3] {
            let p = write(dir.path(), "gnrl.ba2", &ba2_bytes(version, false, &["Meshes\\a.nif", "Scripts\\b.pex"]));
            let index = read_index(&p).unwrap();
            assert_eq!((index.kind, index.version), (ArchiveKind::Ba2General, version));
            assert_eq!(index.files, ["Meshes\\a.nif", "Scripts\\b.pex"]);
            assert_eq!(index.read_dir("meshes"), ["a.nif"]);
            assert_eq!(header_version(&p), version);
        }
        let p = write(dir.path(), "dx10.ba2", &ba2_bytes(1, true, &["Textures\\c.dds"]));
        let index = read_index(&p).unwrap();
        assert_eq!(index.kind, ArchiveKind::Ba2Textures);
        assert_eq!(index.files, ["Textures\\c.dds"]);
    }

    #[test]
    fn damaged_archives_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let good = bsa_bytes(BSA_FALLOUT3, false, &[("a", "b.txt", b"c")]);
        let cut = write(dir.path(), "cut.bsa", &good[..50]);
        assert!(read_index(&cut).is_err());
        let mut huge = good.clone();
        huge[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(read_index(&write(dir.path(), "huge.bsa", &huge)).is_err());
        let mut odd = good;
        odd[4] = 0x70;
        assert!(read_index(&write(dir.path(), "odd.bsa", &odd)).unwrap_err().to_string().contains("reading"));
        assert!(read_index(&write(dir.path(), "zip.bsa", b"PK\x03\x04 not a bsa")).is_err());
        let mut ba2 = ba2_bytes(1, false, &["a.txt"]);
        ba2[8..12].copy_from_slice(b"GNMF");
        assert!(read_index(&write(dir.path(), "ps4.ba2", &ba2)).is_err());
        assert_eq!(header_version(&dir.path().join("missing.bsa")), 0);
    }

    #[test]
    fn written_bsas_read_back() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("Vortex - BSA Redirection.bsa");
        write_bsa(&p, BSA_FALLOUT3, &[("dummy\\dummy.dds".into(), Vec::new()), ("dummy/other.txt".into(), b"hi".to_vec())]).unwrap();
        let index = read_index(&p).unwrap();
        assert_eq!(index.version, BSA_FALLOUT3);
        assert_eq!(index.files, ["dummy\\dummy.dds", "dummy\\other.txt"]);
        // The same bytes the games' own layout gives, with the kinds of file in it flagged (.dds, .txt).
        let mut expected = bsa_bytes(BSA_FALLOUT3, false, &[("dummy", "dummy.dds", b""), ("dummy", "other.txt", b"hi")]);
        expected[32..36].copy_from_slice(&(2u32 | 32).to_le_bytes());
        assert_eq!(std::fs::read(&p).unwrap(), expected);
        assert!(write_bsa(&p, BSA_SKYRIMSE, &[]).is_err());
    }

    #[test]
    fn archives_of_other_games_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let se = bsa_bytes(BSA_SKYRIMSE, false, &[("a", "b.nif", b"")]);
        let le = bsa_bytes(BSA_FALLOUT3, false, &[("a", "b.nif", b"")]);
        write(data, "Good.bsa", &se);
        write(data, "Good - Textures.bsa", &se);
        write(data, "Old.bsa", &le);
        write(data, "Old - Textures.BSA", &le);
        write(data, "Fo4.ba2", &ba2_bytes(8, false, &["x.nif"]));
        write(data, "Unloaded.bsa", &le);
        let game = archive_game("skyrimse").unwrap();
        let plugins = vec![
            ("Good.esp".to_string(), Some("Good Mod".to_string())),
            ("Old.esp".to_string(), Some("Old Mod".to_string())),
            ("Fo4.esp".to_string(), None),
        ];
        let issues = find_incompatible(data, game, &plugins).unwrap();
        let names: Vec<(&str, u32)> = issues.iter().map(|i| (i.name.as_str(), i.version)).collect();
        assert_eq!(names, [("Old - Textures.BSA", 104), ("Old.bsa", 104), ("Fo4.ba2", 8)]);
        let text = incompatible_description(game, &issues);
        assert!(text.starts_with("Some of the archives in your load order are incompatible with Skyrim Special Edition."));
        let unmanaged = text.find("Incompatible Archives not managed by Vortex RS:\n- Fo4.ba2 - Is loaded by Fo4.esp, but is intended for use in Fallout 4.").unwrap();
        let old = text.find("Incompatible Archives Old Mod:\n- Old - Textures.BSA - Is loaded by Old.esp, but is intended for use in Skyrim (2011)/Fallout 3/Fallout New Vegas.").unwrap();
        assert!(unmanaged < old, "unmanaged first");
        assert!(text.ends_with("Archives for this game must be BSA files (v105)."));
        assert!(find_incompatible(&data.join("missing"), game, &plugins).is_err());
    }

    #[test]
    fn archive_games_follow_upstream() {
        assert_eq!(games_for_version(105), ["Skyrim Special Edition", "Skyrim VR"]);
        assert_eq!(games_for_version(1), ["Fallout 4", "Fallout 4 VR", "Fallout 76", "Starfield"]);
        assert!(games_for_version(0).is_empty());
        assert_eq!(archive_game("fallout4").map(|g| g.kind), Some("BA2"));
        assert!(archive_game("morrowind").is_none());
    }
}
