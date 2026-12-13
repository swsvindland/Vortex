//! Bytes → text for `ModuleConfig.xml`.
//!
//! Real-world files are UTF-8 or UTF-16 (LE far more often than BE), with or
//! without byte-order mark, and the `encoding` named in the XML declaration
//! is frequently wrong. The bytes are therefore trusted over the declaration,
//! which is only consulted for legacy single-byte files.

use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE, WINDOWS_1252};

/// Decode `ModuleConfig.xml`. Evidence is weighed in this order: byte-order
/// mark, the zero-byte pattern of BOM-less UTF-16, valid UTF-8, the declared
/// encoding, and finally Windows-1252 (never fails).
pub(super) fn decode(bytes: &[u8]) -> String {
    if let Some((encoding, bom_len)) = Encoding::for_bom(bytes) {
        return encoding.decode_without_bom_handling(&bytes[bom_len..]).0.into_owned();
    }
    if let Some(encoding) = sniff_utf16(bytes) {
        return encoding.decode_without_bom_handling(bytes).0.into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    // Not Unicode, whatever the declaration claims: believe it only when it
    // names a legacy encoding.
    let encoding =
        declared_encoding(bytes).filter(|e| ![UTF_8, UTF_16LE, UTF_16BE].contains(e)).unwrap_or(WINDOWS_1252);
    encoding.decode_without_bom_handling(bytes).0.into_owned()
}

/// BOM-less UTF-16: XML starts with ASCII (`<`, whitespace, letters), so in
/// the first characters every other byte is zero.
fn sniff_utf16(bytes: &[u8]) -> Option<&'static Encoding> {
    let (pairs, _) = bytes[..bytes.len().min(64)].as_chunks::<2>();
    if pairs.len() < 2 {
        return None;
    }
    let little = pairs.iter().filter(|[low, high]| *low != 0 && *high == 0).count();
    let big = pairs.iter().filter(|[high, low]| *high == 0 && *low != 0).count();
    if little * 4 >= pairs.len() * 3 {
        Some(UTF_16LE)
    } else if big * 4 >= pairs.len() * 3 {
        Some(UTF_16BE)
    } else {
        None
    }
}

/// The `encoding="…"` of an ASCII-compatible XML declaration, if any.
fn declared_encoding(bytes: &[u8]) -> Option<&'static Encoding> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(256)]);
    let declaration = &head[..head.find("?>")?];
    let after = &declaration[declaration.find("encoding")? + "encoding".len()..];
    let value = after.trim_start().strip_prefix('=')?.trim_start();
    let quote = value.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let value = &value[1..];
    let label = &value[..value.find(quote)?];
    Encoding::for_label(label.trim().as_bytes())
}

/// Drop what roxmltree would reject in front of the root element: stray BOM
/// characters, whitespace before the declaration, and the XML declaration
/// itself (its `encoding` no longer describes the decoded text).
pub(super) fn strip_prolog(text: &str) -> &str {
    let text = text.trim_start_matches(|c: char| c == '\u{feff}' || c.is_whitespace());
    if text.get(..5).is_some_and(|s| s.eq_ignore_ascii_case("<?xml"))
        && let Some(end) = text.find("?>")
    {
        return &text[end + 2..];
    }
    text
}

/// Escape `&` that does not start a character or predefined entity
/// reference: "Armor & Weapons" in a description is the most common reason
/// real-world ModuleConfig.xml files are not well-formed.
pub(super) fn escape_stray_ampersands(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos + 1..];
        out.push_str(if starts_with_reference(rest) { "&" } else { "&amp;" });
    }
    out.push_str(rest);
    out
}

fn starts_with_reference(s: &str) -> bool {
    let Some(end) = s.char_indices().take(12).find(|(_, c)| *c == ';').map(|(i, _)| i) else {
        return false;
    };
    let name = &s[..end];
    match name.strip_prefix('#') {
        Some(number) => match number.strip_prefix(['x', 'X']) {
            Some(hex) => !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()),
            None => !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()),
        },
        None => matches!(name, "amp" | "lt" | "gt" | "quot" | "apos"),
    }
}
