//! The bits of Node's `path` (win32 flavour) the extension relies on, with `/`
//! as the separator, plus the case-insensitive path comparisons from
//! `filetree.ts` (`pathEq`, `pathIn`, `pathStartsWith`).
//!
//! Upstream builds every path with `path.join` / `path.normalize`, so the
//! helpers here mirror those semantics (dropping `.` segments, resolving `..`,
//! keeping a trailing separator) rather than plain string concatenation.

/// `path.normalize`: `\` and `/` both separate, `.` segments vanish, `..` pops,
/// a trailing separator survives, and an empty result is `.`.
pub(crate) fn normalize(p: &str) -> String {
    if p.is_empty() {
        return ".".to_string();
    }
    let p = p.replace('\\', "/");
    let trailing = p.ends_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in p.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                if matches!(segments.last(), Some(last) if *last != "..") {
                    segments.pop();
                } else {
                    segments.push("..");
                }
            }
            s => segments.push(s),
        }
    }
    let mut out = segments.join("/");
    if out.is_empty() {
        out.push('.');
    }
    if trailing {
        out.push('/');
    }
    out
}

/// `path.join`: empty parts are skipped, the rest joined and normalized.
pub(crate) fn join(parts: &[&str]) -> String {
    let parts: Vec<&str> = parts.iter().copied().filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return ".".to_string();
    }
    normalize(&parts.join("/"))
}

/// `stripTrailingSeparator` from `filetree.ts`: removes exactly one trailing `/`.
pub(crate) fn strip_trailing_sep(p: &str) -> &str {
    p.strip_suffix('/').unwrap_or(p)
}

/// `path.dirname`: the parent, ignoring a trailing separator; `.` at the top.
pub(crate) fn dirname(p: &str) -> String {
    let trimmed = p.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(0) => "/".to_string(),
        Some(i) => trimmed[..i].to_string(),
        None => ".".to_string(),
    }
}

/// `path.basename`: the last component, ignoring a trailing separator.
pub(crate) fn basename(p: &str) -> &str {
    let trimmed = p.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed)
}

/// `path.extname`: `.ext` of the last component, keeping its case. Dotfiles
/// (`.gitignore`) and names without a dot have none.
pub(crate) fn extname(p: &str) -> &str {
    let base = basename(p);
    if base.chars().all(|c| c == '.') {
        return "";
    }
    match base.rfind('.') {
        Some(0) | None => "",
        Some(i) => &base[i..],
    }
}

/// First path component (`filePath.split(path.sep)[0]`).
pub(crate) fn first_segment(p: &str) -> &str {
    p.split('/').next().unwrap_or(p)
}

/// `safeNormalizePath`: normalized and lowercased for comparisons.
pub(crate) fn safe_normalize(p: &str) -> String {
    normalize(p).to_lowercase()
}

/// `pathEq`: case-insensitive comparison of normalized paths.
pub(crate) fn path_eq(a: &str, b: &str) -> bool {
    safe_normalize(a) == safe_normalize(b)
}

/// `pathIn`: case-insensitive membership.
pub(crate) fn path_in(list: &[&str], p: &str) -> bool {
    list.iter().any(|candidate| path_eq(candidate, p))
}

/// `pathStartsWith`: case-insensitive prefix test on normalized paths.
pub(crate) fn path_starts_with(prefix: &str, p: &str) -> bool {
    safe_normalize(p).starts_with(&safe_normalize(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_and_normalize_follow_node() {
        assert_eq!(
            join(&["red4ext/plugins/", "Foo", "/"]),
            "red4ext/plugins/Foo/"
        );
        assert_eq!(join(&["", "a"]), "a");
        assert_eq!(join(&[".", "a"]), "a");
        assert_eq!(join(&[]), ".");
        assert_eq!(
            normalize("./V2077\\mod-extra-files\\/Foo"),
            "V2077/mod-extra-files/Foo"
        );
        assert_eq!(normalize("a/../b"), "b");
        assert_eq!(normalize(""), ".");
    }

    #[test]
    fn dirname_basename_extname() {
        assert_eq!(dirname("a/b/c.txt"), "a/b");
        assert_eq!(dirname("c.txt"), ".");
        assert_eq!(dirname("r6/scripts/"), "r6");
        assert_eq!(basename("a/b/"), "b");
        assert_eq!(extname("Foo.archive.xl"), ".xl");
        assert_eq!(extname(".gitignore"), "");
        assert_eq!(extname("dir/"), "");
        assert_eq!(extname("Foo.ARCHIVE"), ".ARCHIVE");
    }

    #[test]
    fn comparisons_ignore_case() {
        assert!(path_eq("Mods/Foo/", "mods\\foo\\"));
        assert!(path_in(&[".archive", ".xl"], ".XL"));
        assert!(path_starts_with("mods", "Mods/x.archive"));
    }
}
