//! The icon of a Windows executable as a PNG (port of `util/exeIcon.ts` and
//! `packages/icon-extract/src/peIcon.ts`): the first icon group's entry
//! nearest 32 px (more colours, then the bigger one, on a tie), passed
//! through when it is a PNG already, else decoded from its DIB.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

/// The size upstream asks for.
const TARGET: u32 = 32;

/// One entry of an icon group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    width: u32,
    bit_count: u16,
    id: u16,
}

/// Upstream's `selectBestIcon`.
fn best(entries: &[Entry]) -> Option<Entry> {
    let mut best: Option<Entry> = None;
    for &e in entries {
        let Some(b) = best else {
            best = Some(e);
            continue;
        };
        let (bd, ed) = (b.width.abs_diff(TARGET), e.width.abs_diff(TARGET));
        if ed < bd || (ed == bd && e.bit_count > b.bit_count) || (ed == bd && e.bit_count == b.bit_count && e.width > b.width) {
            best = Some(e);
        }
    }
    best
}

/// The executable's icon as PNG bytes.
pub fn extract_png(exe: &Path) -> Result<Vec<u8>> {
    let map = pelite::FileMap::open(exe).with_context(|| format!("reading {}", exe.display()))?;
    let bytes = map.as_ref();
    let resources = match pelite::pe64::PeFile::from_bytes(bytes) {
        Ok(file) => {
            use pelite::pe64::Pe;
            file.resources()
        }
        Err(_) => {
            use pelite::pe32::Pe;
            pelite::pe32::PeFile::from_bytes(bytes).map_err(|e| anyhow!("{e}"))?.resources()
        }
    }
    .map_err(|e| anyhow!("failed to extract icon from {}: {e}", exe.display()))?;
    let (_, group) = resources
        .icons()
        .find_map(Result::ok)
        .ok_or_else(|| anyhow!("failed to extract icon from {}", exe.display()))?;
    let entries: Vec<Entry> = group
        .entries()
        .iter()
        .map(|e| Entry { width: if e.bWidth == 0 { 256 } else { e.bWidth as u32 }, bit_count: e.wBitCount, id: e.nId })
        .collect();
    let pick = best(&entries).ok_or_else(|| anyhow!("failed to extract icon from {}", exe.display()))?;
    let data = group.image(pick.id).map_err(|e| anyhow!("failed to extract icon from {}: {e}", exe.display()))?;
    dib_to_png(data)
}

/// Extract the icon to `out` (a `.png`), creating its folder.
pub fn extract_to(exe: &Path, out: &Path) -> Result<()> {
    let png = extract_png(exe)?;
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = out.with_extension("png.tmp");
    std::fs::write(&tmp, png)?;
    std::fs::rename(&tmp, out)?;
    Ok(())
}

/// Where a tool's icon is kept (upstream `<userData>/<gameId>/icons/<toolId>.png`).
pub fn tool_icon_path(data_root: &Path, game: &str, tool: &str) -> PathBuf {
    let safe: String = tool.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
    data_root.join(game).join("icons").join(format!("{safe}.png"))
}

/// Where the game's own icon is kept (upstream `<userData>/<gameId>/icon.png`).
pub fn game_icon_path(data_root: &Path, game: &str) -> PathBuf {
    data_root.join(game).join("icon.png")
}

impl crate::engine::Engine {
    /// Extract the icons of the active game's found tools and of the game
    /// that aren't cached yet (upstream `autoGenIcon` on discovery), off the
    /// UI thread, then list the cached ones in the snapshot.
    pub fn refresh_tool_icons(self: &std::sync::Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let Some(game) = this.game() else { return Ok(()) };
            let id = game.id().to_string();
            let root = this.paths.root.clone();
            let game_exe = this.game_dir().map(|d| d.join(game.executable()));
            let tools: Vec<(String, PathBuf)> = this.snapshot().tools.iter().filter_map(|t| Some((t.id.clone(), t.path.clone()?))).collect();
            let (icons, game_icon) = tokio::task::spawn_blocking(move || {
                let mut icons = std::collections::BTreeMap::new();
                for (tool, exe) in tools {
                    let out = tool_icon_path(&root, &id, &tool);
                    if !out.is_file()
                        && exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                        && let Err(e) = extract_to(&exe, &out)
                    {
                        tracing::debug!("no icon for {tool}: {e:#}");
                    }
                    if out.is_file() {
                        icons.insert(tool, out);
                    }
                }
                let game_out = game_icon_path(&root, &id);
                if let Some(exe) = game_exe.filter(|e| e.is_file())
                    && !game_out.is_file()
                    && let Err(e) = extract_to(&exe, &game_out)
                {
                    tracing::debug!("no icon for the game: {e:#}");
                }
                (icons, game_out.is_file().then_some(game_out))
            })
            .await?;
            this.mutate(|s| {
                s.tool_icons = icons;
                s.game_icon = game_icon;
            });
            Ok(())
        });
    }

    /// Forget a tool's cached icon (its program changed); the next refresh
    /// extracts it again.
    pub fn forget_tool_icon(&self, tool: &str) {
        if let Some(game) = self.game() {
            let _ = std::fs::remove_file(tool_icon_path(&self.paths.root, game.id(), tool));
        }
    }
}

const PNG_SIGNATURE: [u8; 8] =[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// An icon image as PNG: PNG entries as they are, DIBs (32, 24, 8, 4 and 1
/// bit, uncompressed, with the AND mask below) decoded.
fn dib_to_png(data: &[u8]) -> Result<Vec<u8>> {
    if data.starts_with(&PNG_SIGNATURE) {
        return Ok(data.to_vec());
    }
    let (width, height, rgba) = decode_dib(data)?;
    encode_png(width, height, &rgba)
}

fn u16_at(d: &[u8], at: usize) -> Result<u16> {
    d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or_else(|| anyhow!("truncated icon"))
}
fn i32_at(d: &[u8], at: usize) -> Result<i32> {
    d.get(at..at + 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| anyhow!("truncated icon"))
}
fn byte(d: &[u8], at: usize) -> Result<u8> {
    d.get(at).copied().ok_or_else(|| anyhow!("truncated icon"))
}

fn decode_dib(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    if data.len() < 40 {
        bail!("icon data too small for BITMAPINFOHEADER");
    }
    let header = i32_at(data, 0)? as usize;
    let width = i32_at(data, 4)?;
    let height = i32_at(data, 8)?.abs() / 2;
    let bits = u16_at(data, 14)?;
    let compression = i32_at(data, 16)?;
    if width <= 0 || height <= 0 || width > 1024 || height > 1024 {
        bail!("invalid icon dimensions: {width}x{height}");
    }
    if compression != 0 {
        bail!("unsupported DIB compression: {compression}");
    }
    let (w, h) = (width as usize, height as usize);
    let mut rgba = vec![0u8; w * h * 4];
    let colours = if bits <= 8 { 1usize << bits } else { 0 };
    let palette = header;
    let pixels = header + colours * 4;
    let row = (w * bits as usize).div_ceil(32) * 4;
    let and_offset = pixels + row * h;
    let and_row = w.div_ceil(32) * 4;
    for y in 0..h {
        let src = pixels + (h - 1 - y) * row;
        let mask = and_offset + (h - 1 - y) * and_row;
        for x in 0..w {
            let out = (y * w + x) * 4;
            let (r, g, b, a) = match bits {
                32 => {
                    let i = src + x * 4;
                    (byte(data, i + 2)?, byte(data, i + 1)?, byte(data, i)?, byte(data, i + 3)?)
                }
                24 | 8 | 4 | 1 => {
                    let (r, g, b) = if bits == 24 {
                        let i = src + x * 3;
                        (byte(data, i + 2)?, byte(data, i + 1)?, byte(data, i)?)
                    } else {
                        let per_byte = 8 / bits as usize;
                        let v = byte(data, src + x / per_byte)?;
                        let shift = (per_byte - 1 - x % per_byte) * bits as usize;
                        let index = ((v >> shift) as usize) & (colours - 1);
                        let p = palette + index * 4;
                        (byte(data, p + 2)?, byte(data, p + 1)?, byte(data, p)?)
                    };
                    // AND mask: 1 is transparent.
                    let a = match data.get(mask + x / 8) {
                        Some(m) if (m >> (7 - (x % 8))) & 1 == 1 => 0,
                        _ => 255,
                    };
                    (r, g, b, a)
                }
                other => bail!("unsupported bit depth: {other}"),
            };
            rgba[out..out + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    Ok((width as u32, height as u32, rgba))
}

fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(rgba)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_entry_nearest_32() {
        let e = |width, bit_count, id| Entry { width, bit_count, id };
        assert_eq!(best(&[e(16, 32, 1), e(48, 32, 2), e(256, 32, 3)]).unwrap().id, 2);
        assert_eq!(best(&[e(32, 8, 1), e(32, 32, 2)]).unwrap().id, 2, "more colours");
        assert_eq!(best(&[e(24, 32, 1), e(40, 32, 2)]).unwrap().id, 2, "bigger on a tie");
        assert!(best(&[]).is_none());
    }

    /// A 2x2 32-bit DIB: bottom-up rows of BGRA.
    fn dib32() -> Vec<u8> {
        let mut d = vec![0u8; 40];
        d[0..4].copy_from_slice(&40i32.to_le_bytes());
        d[4..8].copy_from_slice(&2i32.to_le_bytes());
        d[8..12].copy_from_slice(&4i32.to_le_bytes()); // XOR + AND
        d[14..16].copy_from_slice(&32u16.to_le_bytes());
        // bottom row: blue, green; top row: red, transparent white
        d.extend_from_slice(&[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 0]);
        d
    }

    #[test]
    fn decodes_dibs() {
        let (w, h, rgba) = decode_dib(&dib32()).unwrap();
        assert_eq!((w, h), (2, 2));
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255], "top left red");
        assert_eq!(&rgba[4..8], &[255, 255, 255, 0]);
        assert_eq!(&rgba[8..12], &[0, 0, 255, 255], "bottom left blue");
        let png = dib_to_png(&dib32()).unwrap();
        assert!(png.starts_with(&PNG_SIGNATURE));
        assert_eq!(dib_to_png(&png).unwrap(), png, "PNG entries pass through");

        // 1 bit with a palette (black, white) and the AND mask.
        let mut d = vec![0u8; 40];
        d[0..4].copy_from_slice(&40i32.to_le_bytes());
        d[4..8].copy_from_slice(&2i32.to_le_bytes());
        d[8..12].copy_from_slice(&4i32.to_le_bytes());
        d[14..16].copy_from_slice(&1u16.to_le_bytes());
        d.extend_from_slice(&[0, 0, 0, 0, 255, 255, 255, 0]); // palette
        d.extend_from_slice(&[0b0100_0000, 0, 0, 0, 0b1000_0000, 0, 0, 0]); // pixels, bottom row first
        d.extend_from_slice(&[0, 0, 0, 0, 0b0100_0000, 0, 0, 0]); // AND mask
        let (_, _, rgba) = decode_dib(&d).unwrap();
        assert_eq!(&rgba[0..4], &[255, 255, 255, 255], "top left white");
        assert_eq!(rgba[7], 0, "top right masked");
        assert_eq!(&rgba[12..16], &[255, 255, 255, 255], "bottom right white");
    }

    #[test]
    fn rejects_what_it_cant_read() {
        assert!(decode_dib(&[0; 10]).is_err());
        let mut d = dib32();
        d[16..20].copy_from_slice(&3i32.to_le_bytes());
        assert!(decode_dib(&d).is_err(), "compressed");
        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake.exe");
        std::fs::write(&fake, b"MZ not really").unwrap();
        assert!(extract_png(&fake).is_err());
    }

    /// A real executable's icon (read-only).
    #[cfg(windows)]
    #[test]
    fn extracts_from_a_windows_executable() {
        let Some(root) = std::env::var_os("SystemRoot") else { return };
        let exe = Path::new(&root).join("explorer.exe");
        if !exe.is_file() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let out = tool_icon_path(tmp.path(), "skyrimse", "SSE Edit");
        extract_to(&exe, &out).unwrap();
        assert!(out.ends_with("skyrimse/icons/SSE_Edit.png"));
        assert!(std::fs::read(&out).unwrap().starts_with(&PNG_SIGNATURE));
    }
}
