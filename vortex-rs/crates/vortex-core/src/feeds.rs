//! What the dashboard's "Latest News", "New Files" and "What's New"
//! dashlets show: Nexus Mods' public RSS feeds (port of
//! `news_dashlet/rss.ts`, `RSSDashlet.tsx`) and the release notes of this
//! app's releases (port of `extensions/changelog-dashlet` and
//! `util/github.ts`, reading this fork's `vortex-rs-v*` releases as the
//! updater does).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::engine::Engine;

/// Upstream's `MAX_SUMMARY_LENGTH`.
const MAX_SUMMARY: usize = 200;
/// The changelog dashlet shows this many versions.
pub const MAX_CHANGELOGS: usize = 10;

/// Which feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Feed {
    /// "Latest News": the game's news, or the site's without a game.
    News(Option<String>),
    /// "New Files": the game's files of the day.
    NewFiles(String),
    /// "What's New": release notes.
    Changelog,
}

impl Feed {
    /// The key the snapshot keeps its state under.
    pub fn key(&self) -> String {
        match self {
            Feed::News(Some(d)) => format!("news:{d}"),
            Feed::News(None) => "news".into(),
            Feed::NewFiles(d) => format!("newfiles:{d}"),
            Feed::Changelog => "changelog".into(),
        }
    }

    /// The RSS address (upstream's URLs, `__gameid__` replaced by the Nexus domain).
    pub fn url(&self) -> Option<String> {
        match self {
            Feed::News(Some(d)) => Some(format!("https://www.nexusmods.com/{d}/rss/news/")),
            Feed::News(None) => Some("https://www.nexusmods.com/rss/news/".into()),
            Feed::NewFiles(d) => Some(format!("https://www.nexusmods.com/{d}/rss/newtoday/")),
            Feed::Changelog => None,
        }
    }
}

/// One entry of a feed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FeedItem {
    pub title: String,
    pub link: String,
    pub summary: String,
    /// The image, downloaded to the cache.
    pub image: Option<PathBuf>,
    pub image_url: Option<String>,
    pub comments: Option<String>,
    pub endorsements: Option<String>,
    pub downloads: Option<String>,
}

/// A release's notes ("Version X" and its Markdown).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Changelog {
    pub version: String,
    pub text: String,
    pub prerelease: bool,
}

#[derive(Debug, Clone, Default)]
pub struct FeedState {
    pub loading: bool,
    pub error: Option<String>,
    pub items: Vec<FeedItem>,
    pub changelogs: Vec<Changelog>,
}

/// Remove BBCode tags (`[b]`, `[url=…]`, `[/size]`…), keeping their text
/// (upstream `stripBBCode`), and HTML tags and entities feeds put in.
pub fn strip_bbcode(text: &str) -> String {
    let re = regex::Regex::new(r"(?s)\[/?[a-zA-Z*][^\]]*\]|<[^>]+>").expect("valid regex");
    let plain = re.replace_all(text, "");
    plain
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The summary as upstream shows it: stripped, cut at 200 characters plus "...".
pub fn summary(text: &str) -> String {
    let plain = strip_bbcode(text);
    if plain.chars().count() > MAX_SUMMARY {
        format!("{}...", plain.chars().take(MAX_SUMMARY).collect::<String>())
    } else {
        plain
    }
}

/// The items of an RSS document. Items without an image are dropped, as
/// upstream drops them.
pub fn parse_rss(xml: &str) -> Result<Vec<FeedItem>> {
    let doc = roxmltree::Document::parse(xml).context("the feed could not be read")?;
    let mut items = Vec::new();
    for item in doc.descendants().filter(|n| n.has_tag_name("item")) {
        let child = |name: &str| item.children().find(|c| c.tag_name().name() == name).and_then(|c| c.text()).map(|t| t.trim().to_string());
        let image = item
            .children()
            .filter(|c| c.tag_name().name() == "enclosure")
            .find(|c| c.attribute("type").is_none_or(|t| t.is_empty() || t.starts_with("image/")) && c.attribute("url").is_some_and(|u| !u.is_empty()))
            .and_then(|c| c.attribute("url"))
            .map(str::to_string);
        let Some(image_url) = image else { continue };
        let text = child("summary").or_else(|| child("description")).unwrap_or_default();
        items.push(FeedItem {
            title: strip_bbcode(&child("title").unwrap_or_default()),
            link: child("link").unwrap_or_default(),
            summary: summary(&text),
            image: None,
            image_url: Some(image_url),
            comments: child("comments").filter(|c| c.chars().all(|ch| ch.is_ascii_digit())),
            endorsements: child("endorsements"),
            downloads: child("downloads"),
        });
    }
    Ok(items)
}

/// The changelogs to show: this app's releases up to the running version,
/// newest first, at most [`MAX_CHANGELOGS`] (upstream keeps those from
/// 0.12.7 on and shows the ones not newer than the app).
pub fn changelogs(releases: &[crate::updater::GithubRelease], current: &str) -> Vec<Changelog> {
    let current = semver::Version::parse(current).ok();
    let mut out: Vec<(semver::Version, Changelog)> = releases
        .iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let v = r.version()?;
            if current.as_ref().is_some_and(|c| &v > c) {
                return None;
            }
            Some((v.clone(), Changelog { version: v.to_string(), text: r.body.clone().unwrap_or_default(), prerelease: r.prerelease }))
        })
        .collect();
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().take(MAX_CHANGELOGS).map(|(_, c)| c).collect()
}

fn image_cache(root: &Path, url: &str) -> PathBuf {
    use sha2::Digest;
    let hash = hex::encode(&sha2::Sha256::digest(url.as_bytes())[..12]);
    let ext = url.rsplit('.').next().filter(|e| e.len() <= 4 && e.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or("img");
    root.join("cache").join("feeds").join(format!("{hash}.{ext}"))
}

impl Engine {
    /// Fetch a feed in the background (upstream refreshes on mount, on
    /// "Refresh" and when the game changes).
    pub fn refresh_feed(self: &Arc<Self>, feed: Feed) {
        let key = feed.key();
        if self.snapshot().feeds.get(&key).is_some_and(|f| f.loading) {
            return;
        }
        self.mutate(|s| s.feeds.entry(key.clone()).or_default().loading = true);
        let this = self.clone();
        self.spawn(async move {
            let result = match &feed {
                Feed::Changelog => this.fetch_changelogs().await.map(|c| (Vec::new(), c)),
                _ => this.fetch_rss(&feed).await.map(|i| (i, Vec::new())),
            };
            this.mutate(|s| {
                let state = s.feeds.entry(key).or_default();
                state.loading = false;
                match result {
                    Ok((items, changelogs)) => {
                        state.error = None;
                        state.items = items;
                        state.changelogs = changelogs;
                    }
                    Err(e) => {
                        tracing::info!("feed: {e:#}");
                        state.error = Some(format!("{e:#}"));
                    }
                }
            });
            Ok(())
        });
    }

    async fn fetch_rss(&self, feed: &Feed) -> Result<Vec<FeedItem>> {
        let url = feed.url().context("not an RSS feed")?;
        let http = reqwest::Client::builder()
            .user_agent(crate::nexus::APP_NAME)
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(60))
            .build()?;
        let resp = http.get(&url).header("Cookie", "rd=true").send().await?;
        if !resp.status().is_success() {
            bail!("Request Failed. Status Code: {}", resp.status().as_u16());
        }
        let text = resp.text().await?;
        let mut items = parse_rss(&text)?;
        // The images, cached by address (the page shows files, not URLs).
        let root = self.paths.root.clone();
        for item in items.iter_mut().take(20) {
            let Some(url) = item.image_url.clone() else { continue };
            let path = image_cache(&root, &url);
            if !path.is_file() {
                let Ok(resp) = http.get(&url).send().await else { continue };
                let Ok(bytes) = resp.bytes().await else { continue };
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                if std::fs::write(&path, &bytes).is_err() {
                    continue;
                }
            }
            item.image = Some(path);
        }
        Ok(items)
    }

    /// The release notes, kept in `changelogs.json` so they show offline
    /// too (upstream `persistent.changelogs`).
    async fn fetch_changelogs(&self) -> Result<Vec<Changelog>> {
        let saved = self.paths.root.join("changelogs.json");
        let fetched = async {
            let client = crate::updater::UpdateClient::new()?;
            let releases = client.releases().await?;
            Ok::<_, anyhow::Error>(changelogs(&releases, crate::updater::CURRENT_VERSION))
        }
        .await;
        match fetched {
            Ok(list) => {
                let _ = std::fs::write(&saved, serde_json::to_vec_pretty(&list)?);
                Ok(list)
            }
            Err(e) => match std::fs::read(&saved).ok().and_then(|b| serde_json::from_slice::<Vec<Changelog>>(&b).ok()) {
                Some(list) => Ok(list),
                None => Err(e),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RSS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:nexusmods="https://www.nexusmods.com/">
<channel><title>News</title>
<item>
  <title>Site update &amp; more</title>
  <link>https://www.nexusmods.com/news/1</link>
  <description><![CDATA[[b]Bold[/b] text <br/> with [url=https://x]a link[/url]]]></description>
  <enclosure url="https://staticdelivery.nexusmods.com/images/1.jpg" type="image/jpeg" length="1"/>
  <nexusmods:comments>12</nexusmods:comments>
</item>
<item>
  <title>No picture</title>
  <link>https://www.nexusmods.com/news/2</link>
  <description>dropped</description>
</item>
<item>
  <title>A mod</title>
  <link>https://www.nexusmods.com/skyrimspecialedition/mods/3</link>
  <description>long</description>
  <nexusmods:summary>Summary wins</nexusmods:summary>
  <enclosure url="https://x/3.png"/>
  <nexusmods:endorsements>5</nexusmods:endorsements>
  <nexusmods:downloads>40</nexusmods:downloads>
</item>
</channel></rss>"#;

    #[test]
    fn reads_nexus_feeds_like_upstream() {
        let items = parse_rss(RSS).unwrap();
        assert_eq!(items.len(), 2, "items without an image are dropped");
        assert_eq!(items[0].title, "Site update & more");
        assert_eq!(items[0].summary, "Bold text with a link");
        assert_eq!(items[0].comments.as_deref(), Some("12"));
        assert_eq!(items[1].summary, "Summary wins");
        assert_eq!((items[1].endorsements.as_deref(), items[1].downloads.as_deref()), (Some("5"), Some("40")));
        let long = "word ".repeat(100);
        let s = summary(&long);
        assert!(s.ends_with("...") && s.chars().count() == MAX_SUMMARY + 3);
        assert!(parse_rss("not xml").is_err());
    }

    #[test]
    fn feed_addresses() {
        assert_eq!(Feed::News(Some("skyrimspecialedition".into())).url().unwrap(), "https://www.nexusmods.com/skyrimspecialedition/rss/news/");
        assert_eq!(Feed::News(None).url().unwrap(), "https://www.nexusmods.com/rss/news/");
        assert_eq!(Feed::NewFiles("cyberpunk2077".into()).url().unwrap(), "https://www.nexusmods.com/cyberpunk2077/rss/newtoday/");
        assert_eq!(Feed::Changelog.url(), None);
    }

    #[test]
    fn changelogs_up_to_the_running_version() {
        let release = |tag: &str, body: &str| crate::updater::GithubRelease {
            tag_name: tag.into(),
            name: None,
            draft: false,
            prerelease: false,
            published_at: None,
            body: Some(body.into()),
            html_url: None,
            assets: Vec::new(),
        };
        let releases = vec![release("vortex-rs-v0.3.0", "future"), release("v1.9.0", "upstream"), release("vortex-rs-v0.1.0", "first"), release("vortex-rs-v0.2.0", "second")];
        let list = changelogs(&releases, "0.2.0");
        let versions: Vec<&str> = list.iter().map(|c| c.version.as_str()).collect();
        assert_eq!(versions, ["0.2.0", "0.1.0"]);
        assert_eq!(list[1].text, "first");
    }
}
