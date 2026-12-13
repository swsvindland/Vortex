//! `nxm://` link parsing (port of `nexus_integration/NXMUrl.ts`).

use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NxmKind {
    Mod { mod_id: u64, file_id: u64 },
    /// `revision == None` means "latest".
    Collection { slug: String, revision: Option<u32> },
    OAuth { code: String, state: Option<String> },
    Premium,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NxmUrl {
    /// Nexus game domain, e.g. `cyberpunk2077`.
    pub game_domain: String,
    pub kind: NxmKind,
    /// Download key issued by the website (free users).
    pub key: Option<String>,
    pub expires: Option<i64>,
    pub user_id: Option<u64>,
    pub extra: BTreeMap<String, String>,
}

impl NxmUrl {
    pub fn parse(input: &str) -> Result<Self> {
        let url = Url::parse(input.trim()).map_err(|e| anyhow!("invalid URL: {e}"))?;
        if url.scheme() != "nxm" {
            bail!("not an nxm:// link");
        }
        let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
        let mut query: BTreeMap<String, String> = url.query_pairs().into_owned().collect();
        let key = query.remove("key").filter(|k| !k.is_empty());
        let expires = query.remove("expires").and_then(|v| v.parse().ok());
        let user_id = query.remove("user_id").and_then(|v| v.parse().ok());

        let kind = if host == "oauth" {
            NxmKind::OAuth {
                code: query.remove("code").ok_or_else(|| anyhow!("oauth link without code"))?,
                state: query.remove("state"),
            }
        } else if host == "premium" {
            NxmKind::Premium
        } else {
            parse_path(url.path())?
        };
        Ok(NxmUrl { game_domain: host, kind, key, expires, user_id, extra: query })
    }

    pub fn mod_file(game_domain: &str, mod_id: u64, file_id: u64) -> String {
        format!("nxm://{game_domain}/mods/{mod_id}/files/{file_id}")
    }

    pub fn collection(game_domain: &str, slug: &str, revision: Option<u32>) -> String {
        match revision {
            Some(r) => format!("nxm://{game_domain}/collections/{slug}/revisions/{r}"),
            None => format!("nxm://{game_domain}/collections/{slug}/revisions/latest"),
        }
    }
}

fn parse_path(path: &str) -> Result<NxmKind> {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    // match anywhere in the path, case-insensitively, like the upstream regexes
    for w in parts.windows(4) {
        let [a, id, b, id2] = [w[0], w[1], w[2], w[3]];
        if a.eq_ignore_ascii_case("mods") && b.eq_ignore_ascii_case("files") {
            if let (Ok(mod_id), Ok(file_id)) = (id.parse(), id2.parse()) {
                return Ok(NxmKind::Mod { mod_id, file_id });
            }
        }
        if a.eq_ignore_ascii_case("collections") && b.eq_ignore_ascii_case("revisions") {
            let revision = if id2.eq_ignore_ascii_case("latest") {
                None
            } else {
                Some(id2.parse().map_err(|_| anyhow!("invalid revision {id2}"))?)
            };
            return Ok(NxmKind::Collection { slug: id.to_string(), revision });
        }
    }
    bail!("unrecognized nxm link")
}

/// Accepts a website collection URL too, e.g.
/// `https://www.nexusmods.com/games/cyberpunk2077/collections/abc123` or
/// `https://next.nexusmods.com/cyberpunk2077/collections/abc123?tab=...` or
/// `.../collections/abc123/revisions/12`.
pub fn parse_collection_reference(input: &str) -> Result<(String, String, Option<u32>)> {
    let input = input.trim();
    if input.starts_with("nxm://") {
        let nxm = NxmUrl::parse(input)?;
        if let NxmKind::Collection { slug, revision } = nxm.kind {
            return Ok((nxm.game_domain, slug, revision));
        }
        bail!("that nxm link is not a collection");
    }
    let url = Url::parse(input).map_err(|_| anyhow!("paste a collection URL or nxm:// link"))?;
    let parts: Vec<&str> = url.path_segments().map(|s| s.filter(|p| !p.is_empty()).collect()).unwrap_or_default();
    let idx = parts
        .iter()
        .position(|p| p.eq_ignore_ascii_case("collections"))
        .ok_or_else(|| anyhow!("URL does not point at a collection"))?;
    let slug = parts.get(idx + 1).ok_or_else(|| anyhow!("URL has no collection id"))?.to_string();
    let game = parts
        .get(idx.wrapping_sub(1))
        .filter(|_| idx > 0)
        .map(|g| g.to_ascii_lowercase())
        .ok_or_else(|| anyhow!("URL has no game"))?;
    let revision = match (parts.get(idx + 2), parts.get(idx + 3)) {
        (Some(r), Some(n)) if r.eq_ignore_ascii_case("revisions") => n.parse().ok(),
        _ => None,
    };
    Ok((game, slug, revision))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collection_urls_from_the_website() {
        let cases = [
            ("https://www.nexusmods.com/games/cyberpunk2077/collections/yc9y0o", None),
            ("https://next.nexusmods.com/cyberpunk2077/collections/yc9y0o", None),
            ("https://www.nexusmods.com/games/cyberpunk2077/collections/yc9y0o/revisions/40", Some(40)),
            ("  nxm://cyberpunk2077/collections/yc9y0o/revisions/40 ", Some(40)),
        ];
        for (input, rev) in cases {
            let (game, slug, revision) = parse_collection_reference(input).unwrap();
            assert_eq!((game.as_str(), slug.as_str(), revision), ("cyberpunk2077", "yc9y0o", rev), "{input}");
        }
        assert!(parse_collection_reference("https://www.nexusmods.com/cyberpunk2077/mods/107").is_err());
    }

    #[test]
    fn mod_link() {
        let u = NxmUrl::parse("nxm://cyberpunk2077/mods/107/files/12345?key=abc&expires=1765650000&user_id=42").unwrap();
        assert_eq!(u.game_domain, "cyberpunk2077");
        assert_eq!(u.kind, NxmKind::Mod { mod_id: 107, file_id: 12345 });
        assert_eq!(u.key.as_deref(), Some("abc"));
        assert_eq!(u.expires, Some(1765650000));
        assert_eq!(u.user_id, Some(42));
    }

    #[test]
    fn collection_links() {
        let u = NxmUrl::parse("nxm://cyberpunk2077/collections/iszwwe/revisions/12").unwrap();
        assert_eq!(u.kind, NxmKind::Collection { slug: "iszwwe".into(), revision: Some(12) });
        let u = NxmUrl::parse("nxm://cyberpunk2077/collections/iszwwe/revisions/latest").unwrap();
        assert_eq!(u.kind, NxmKind::Collection { slug: "iszwwe".into(), revision: None });
    }

    #[test]
    fn website_collection_urls() {
        assert_eq!(
            parse_collection_reference("https://www.nexusmods.com/games/cyberpunk2077/collections/iszwwe").unwrap(),
            ("cyberpunk2077".into(), "iszwwe".into(), None)
        );
        assert_eq!(
            parse_collection_reference("https://next.nexusmods.com/cyberpunk2077/collections/iszwwe/revisions/7?tab=mods").unwrap(),
            ("cyberpunk2077".into(), "iszwwe".into(), Some(7))
        );
    }
}
