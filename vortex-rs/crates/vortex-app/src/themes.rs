//! Themes (port of `extensions/theme-switcher`): the bundled themes
//! (`classic`, `compact`, `contrast`, `default`, read from upstream's own
//! `variables.scss` files), the user's themes in `<data>/themes/<name>/`,
//! cloning, removing and saving them in upstream's format, and turning a
//! theme's variables into the app's colours.
//!
//! Upstream themes are Sass variables over a stylesheet. Here the variables
//! upstream's editor offers map onto the palette: the brand colours, the
//! backgrounds, text and borders, `dark-theme` (off inverts the greys),
//! `font-family-base`, `font-size-base` and `dashlet-height`. Margins,
//! title bar rows and hand-written CSS (`style.scss`) have no equivalent.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow, bail};
use gpui_kit::{Hsla, Rgba, hsla};

use crate::theme::Palette;

/// The bundled themes, in upstream's order, with their variables files.
pub const BUILTIN: &[(&str, &str)] = &[
    ("classic", include_str!("../../../../extensions/theme-switcher/themes/classic/variables.scss")),
    ("compact", include_str!("../../../../extensions/theme-switcher/themes/compact/variables.scss")),
    ("contrast", include_str!("../../../../extensions/theme-switcher/themes/contrast/variables.scss")),
    ("default", ""),
];

/// The colours upstream's editor offers, with their defaults (`ThemeEditor.tsx`).
pub const COLOURS: &[(&str, &str)] = &[
    ("brand-primary", "#C87B28"),
    ("brand-highlight", "#1D4ED8"),
    ("brand-success", "#166534"),
    ("brand-info", "#1D4ED8"),
    ("brand-warning", "#FACC15"),
    ("brand-danger", "#991B1B"),
    ("brand-bg", "#18181B"),
    ("brand-menu", "#27272A"),
    ("brand-secondary", "#C87B28"),
    ("brand-clickable", "#C87B28"),
    ("text-color", "#F4F4F5"),
    ("text-color-disabled", "#898994"),
    ("link-color", "#C87B28"),
    ("border-color", "#ffffff1a"),
];

/// Upstream's font list (`ThemeEditor.tsx`).
pub const FONTS: &[&str] = &[
    "Inter",
    "Roboto",
    "Montserrat",
    "BebasNeue",
    "sans-serif",
    "serif",
    "Arial",
    "Courier New",
    "Georgia",
    "Impact",
    "Marlett",
    "Monaco",
    "Tahoma",
    "Times New Roman",
    "Verdana",
];

/// Upstream's editor defaults for the other settings.
pub const DEFAULT_FONT_SIZE: u32 = 12;
pub const DEFAULT_DASHLET_HEIGHT: u32 = 120;

/// A theme in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeInfo {
    pub name: String,
    /// The user's own: it can be edited and removed.
    pub custom: bool,
}

pub fn themes_dir(data_root: &Path) -> PathBuf {
    data_root.join("themes")
}

/// Bundled themes first, then the user's (upstream `themes` list).
pub fn list(data_root: &Path) -> Vec<ThemeInfo> {
    let mut out: Vec<ThemeInfo> = BUILTIN.iter().map(|(n, _)| ThemeInfo { name: n.to_string(), custom: false }).collect();
    let mut mine: Vec<String> = std::fs::read_dir(themes_dir(data_root))
        .map(|rd| rd.flatten().filter(|e| e.path().is_dir()).map(|e| e.file_name().to_string_lossy().to_string()).collect())
        .unwrap_or_default();
    mine.sort_by_key(|n| n.to_lowercase());
    out.extend(mine.into_iter().filter(|n| !BUILTIN.iter().any(|(b, _)| b == n)).map(|name| ThemeInfo { name, custom: true }));
    out
}

pub fn is_custom(data_root: &Path, name: &str) -> bool {
    !BUILTIN.iter().any(|(b, _)| *b == name) && themes_dir(data_root).join(name).is_dir()
}

/// `$name: value;` lines, comments dropped, `!default` removed (upstream
/// `readThemeVariables`).
pub fn parse_variables(text: &str) -> BTreeMap<String, String> {
    let block = regex::Regex::new(r"(?s)/\*.*?\*/").expect("valid regex");
    let text = block.replace_all(text, "");
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or("").trim();
        let Some(rest) = line.strip_prefix('$') else { continue };
        let Some((name, value)) = rest.split_once(':') else { continue };
        let value = value.trim().trim_end_matches(';').trim().trim_end_matches("!default").trim();
        if !name.trim().is_empty() && !value.is_empty() {
            out.insert(name.trim().to_string(), value.to_string());
        }
    }
    out
}

/// The variables file upstream writes.
pub fn write_variables(vars: &BTreeMap<String, String>) -> String {
    let lines: Vec<String> = vars.iter().map(|(k, v)| format!("${k}: {v};")).collect();
    format!("// Automatically generated. Changes to this file will be overwritten.\r\n{}", lines.join("\r\n"))
}

/// A theme's variables: a bundled one's, or the user's file.
pub fn variables(data_root: &Path, name: &str) -> BTreeMap<String, String> {
    if let Some((_, text)) = BUILTIN.iter().find(|(b, _)| *b == name) {
        return parse_variables(text);
    }
    std::fs::read_to_string(themes_dir(data_root).join(name).join("variables.scss")).map(|t| parse_variables(&t)).unwrap_or_default()
}

/// Upstream's `isFilenameValid`: no reserved characters or names.
pub fn valid_name(name: &str) -> bool {
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "LPT1", "LPT2", "LPT3"];
    !name.trim().is_empty()
        && !name.chars().any(|c| "<>:\"/\\|?*".contains(c) || c.is_control())
        && !name.ends_with(['.', ' '])
        && !reserved.iter().any(|r| r.eq_ignore_ascii_case(name))
}

/// Why `name` can't be a new theme's name: "Name already used" or
/// "Invalid symbols in name" (upstream's clone dialog).
pub fn name_problem(data_root: &Path, name: &str) -> Option<&'static str> {
    if list(data_root).iter().any(|t| t.name.eq_ignore_ascii_case(name)) {
        Some("Name already used")
    } else if !valid_name(name) {
        Some("Invalid symbols in name")
    } else {
        None
    }
}

/// "Clone": a user theme named `to` with `from`'s variables and files.
pub fn clone_theme(data_root: &Path, from: &str, to: &str) -> Result<()> {
    if let Some(problem) = name_problem(data_root, to) {
        bail!("{problem}");
    }
    let target = themes_dir(data_root).join(to);
    std::fs::create_dir_all(&target)?;
    if is_custom(data_root, from) {
        for entry in std::fs::read_dir(themes_dir(data_root).join(from))?.flatten() {
            if entry.path().is_file() {
                std::fs::copy(entry.path(), target.join(entry.file_name()))?;
            }
        }
    }
    std::fs::write(target.join("variables.scss"), write_variables(&variables(data_root, from)))?;
    Ok(())
}

pub fn remove_theme(data_root: &Path, name: &str) -> Result<()> {
    if !is_custom(data_root, name) {
        bail!("invalid theme");
    }
    std::fs::remove_dir_all(themes_dir(data_root).join(name))?;
    Ok(())
}

pub fn save_theme(data_root: &Path, name: &str, vars: &BTreeMap<String, String>) -> Result<()> {
    if !is_custom(data_root, name) {
        bail!("Please clone this theme to modify it.");
    }
    std::fs::write(themes_dir(data_root).join(name).join("variables.scss"), write_variables(vars)).map_err(|e| anyhow!("Unable to save theme: {e}"))
}

/// `#rgb`, `#rrggbb` or `#rrggbbaa`.
pub fn parse_colour(value: &str) -> Option<Hsla> {
    let hex = value.trim().strip_prefix('#')?;
    let expand = |s: &str| -> Option<u32> { u32::from_str_radix(s, 16).ok() };
    let (rgb, alpha) = match hex.len() {
        3 => {
            let full: String = hex.chars().flat_map(|c| [c, c]).collect();
            (expand(&full)?, 255)
        }
        6 => (expand(hex)?, 255),
        8 => (expand(&hex[..6])?, expand(&hex[6..])?),
        _ => return None,
    };
    let rgba = Rgba { r: ((rgb >> 16) & 0xff) as f32 / 255., g: ((rgb >> 8) & 0xff) as f32 / 255., b: (rgb & 0xff) as f32 / 255., a: alpha as f32 / 255. };
    Some(rgba.into())
}

/// `#rrggbb` (or `#rrggbbaa` when not opaque).
pub fn colour_hex(c: Hsla) -> String {
    let rgba: Rgba = c.into();
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    if rgba.a >= 0.999 {
        format!("#{:02x}{:02x}{:02x}", byte(rgba.r), byte(rgba.g), byte(rgba.b))
    } else {
        format!("#{:02x}{:02x}{:02x}{:02x}", byte(rgba.r), byte(rgba.g), byte(rgba.b), byte(rgba.a))
    }
}

fn shade(c: Hsla, dl: f32) -> Hsla {
    hsla(c.h, c.s, (c.l + dl).clamp(0., 1.), c.a)
}

/// Light themes: greys (and white tints) turn around, colours stay.
fn invert(c: Hsla) -> Hsla {
    if c.s < 0.15 { hsla(c.h, c.s, 1. - c.l, c.a) } else { c }
}

/// What a theme sets besides colours.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeLook {
    pub palette: Palette,
    pub font_family: Option<String>,
    /// Upstream's base font size (12 px by default).
    pub font_size: u32,
    pub dashlet_height: u32,
    pub dark: bool,
}

/// The app's look for these variables, on top of the default palette.
pub fn look(vars: &BTreeMap<String, String>) -> ThemeLook {
    let mut p = crate::theme::default_palette();
    let colour = |name: &str| vars.get(name).and_then(|v| parse_colour(v));
    if let Some(c) = colour("brand-primary") {
        p.primary = shade(c, 0.12);
        p.primary_hover = shade(c, 0.2);
        p.legacy_orange = c;
    }
    if let Some(c) = colour("brand-highlight") {
        p.info = shade(c, 0.15);
    }
    if let Some(c) = colour("brand-success") {
        p.success_weak = c;
        p.success = shade(c, 0.2);
    }
    if let Some(c) = colour("brand-info") {
        p.info_weak = c;
        p.info_strong = shade(c, 0.3);
    }
    if let Some(c) = colour("brand-warning") {
        p.warning_subdued = c;
        p.warning = shade(c, 0.08);
    }
    if let Some(c) = colour("brand-danger") {
        p.danger_weak = c;
        p.danger = shade(c, 0.2);
        p.danger_subdued = shade(c, 0.12);
    }
    if let Some(c) = colour("brand-bg") {
        p.panel_dark = c;
        p.surface_base = shade(c, -0.03);
        p.surface_low = shade(c, 0.02);
    }
    if let Some(c) = colour("brand-menu") {
        p.panel = c;
        p.surface_mid = shade(c, 0.01);
        p.surface_high = shade(c, 0.08);
    }
    if let Some(c) = colour("text-color") {
        p.text_strong = c;
        p.text_moderate = shade(c, -0.08);
    }
    if let Some(c) = colour("text-color-disabled") {
        p.text_disabled = c;
        p.text_subdued = shade(c, 0.1);
    }
    if let Some(c) = colour("border-color") {
        p.stroke_weak = c;
        p.stroke_subdued = hsla(c.h, c.s, c.l, (c.a * 2.).min(1.));
    }
    let dark = vars.get("dark-theme").is_none_or(|v| v.trim() != "false");
    if !dark {
        let fields: [&mut Hsla; 17] = [
            &mut p.surface_base,
            &mut p.surface_low,
            &mut p.surface_mid,
            &mut p.surface_high,
            &mut p.panel,
            &mut p.panel_dark,
            &mut p.tint_low,
            &mut p.tint_mid,
            &mut p.tint_high,
            &mut p.stroke_weak,
            &mut p.stroke_subdued,
            &mut p.text_strong,
            &mut p.text_moderate,
            &mut p.text_subdued,
            &mut p.text_weak,
            &mut p.text_inverted,
            &mut p.status_disabled,
        ];
        for f in fields {
            *f = invert(*f);
        }
    }
    let px = |name: &str| vars.get(name).and_then(|v| v.trim().trim_end_matches("px").trim().parse::<f32>().ok()).map(|v| v.round() as u32);
    let font_family = vars.get("font-family-base").map(|f| f.trim().trim_matches(['"', '\'']).to_string()).filter(|f| !f.is_empty() && f != "Inter");
    ThemeLook {
        palette: p,
        font_family,
        font_size: px("font-size-base").unwrap_or(DEFAULT_FONT_SIZE).clamp(8, 24),
        dashlet_height: px("dashlet-height").unwrap_or(DEFAULT_DASHLET_HEIGHT).clamp(50, 1000),
        dark,
    }
}

/// The editor's Apply: the edited values plus the greys upstream writes
/// with them (`gray-lighter` … `gray-darker`, reversed for dark themes).
pub fn editor_variables(mut vars: BTreeMap<String, String>, dark: bool) -> BTreeMap<String, String> {
    let greys = ["#D4D4D8", "#A1A1AA", "#3F3F46", "#27272A", "#18181B"];
    let names = ["gray-lighter", "gray-light", "gray", "gray-dark", "gray-darker"];
    for (i, name) in names.iter().enumerate() {
        let value = if dark { greys[greys.len() - 1 - i] } else { greys[i] };
        vars.insert(name.to_string(), value.to_string());
    }
    vars.insert("dark-theme".into(), dark.to_string());
    vars
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_upstreams_theme_files() {
        let classic = parse_variables(BUILTIN[0].1);
        assert_eq!(classic.get("brand-primary").map(String::as_str), Some("#d78f46"));
        let compact = parse_variables(BUILTIN[1].1);
        assert_eq!(compact.get("gutter-width").map(String::as_str), Some("16px"));
        assert_eq!(compact.get("titlebar-rows").map(String::as_str), Some("1"), "!default dropped");
        assert!(!compact.contains_key("brand-primary"), "commented out");
        let contrast = parse_variables(BUILTIN[2].1);
        assert!(!contrast.contains_key("font-family-base"), "line comment");
        assert_eq!(look(&contrast).font_size, 13);
        assert!(variables(Path::new("nowhere"), "default").is_empty());
    }

    #[test]
    fn colours_and_light_themes() {
        assert_eq!(colour_hex(parse_colour("#C87B28").unwrap()), "#c87b28");
        assert_eq!(colour_hex(parse_colour("#fff").unwrap()), "#ffffff");
        assert_eq!(colour_hex(parse_colour("#ffffff1a").unwrap()), "#ffffff1a");
        assert!(parse_colour("red").is_none());
        let default = look(&BTreeMap::new());
        assert_eq!(default.palette, crate::theme::default_palette(), "default changes nothing");
        assert!(default.dark);
        let mut vars = BTreeMap::new();
        vars.insert("dark-theme".to_string(), "false".to_string());
        let light = look(&vars);
        assert!(!light.dark);
        assert!(light.palette.surface_base.l > 0.8 && light.palette.text_strong.l < 0.2);
        assert_eq!(light.palette.primary, default.palette.primary, "colours stay");
    }

    #[test]
    fn clone_save_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        assert_eq!(name_problem(root, "Classic"), Some("Name already used"));
        assert_eq!(name_problem(root, "a/b"), Some("Invalid symbols in name"));
        clone_theme(root, "contrast", "Mine").unwrap();
        assert!(list(root).contains(&ThemeInfo { name: "Mine".into(), custom: true }));
        let text = std::fs::read_to_string(themes_dir(root).join("Mine").join("variables.scss")).unwrap();
        assert!(text.starts_with("// Automatically generated."));
        let mut vars = variables(root, "Mine");
        assert_eq!(vars.get("brand-bg").map(String::as_str), Some("#060807"));
        vars.insert("brand-bg".into(), "#101010".into());
        save_theme(root, "Mine", &editor_variables(vars, true)).unwrap();
        let saved = variables(root, "Mine");
        assert_eq!(saved.get("brand-bg").map(String::as_str), Some("#101010"));
        assert_eq!(saved.get("gray-lighter").map(String::as_str), Some("#18181B"), "dark: reversed greys");
        assert!(save_theme(root, "classic", &saved).is_err(), "bundled themes are read-only");
        remove_theme(root, "Mine").unwrap();
        assert_eq!(list(root).len(), BUILTIN.len());
        assert!(remove_theme(root, "default").is_err());
    }
}
