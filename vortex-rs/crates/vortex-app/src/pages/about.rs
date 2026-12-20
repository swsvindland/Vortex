//! "About" (upstream `about_dialog/views/AboutPage.tsx`, opened from the
//! Help menu): the version and its release date, the license (GPL-3, shown
//! on a click), and the third-party libraries with their licenses.
//!
//! Upstream lists the npm packages from a CycloneDX bill of materials made
//! at build time. Here the list is the Rust crates Vortex RS is built from on
//! Windows and Linux, both together: `assets/third-party-licenses.json`, made
//! from `cargo metadata` and checked in. The `third_party_list_is_current`
//! test fails when `Cargo.lock` changes without it (and needs the crates of
//! both systems downloaded: `cargo fetch`); to make it again:
//!
//! ```text
//! VORTEX_RS_UPDATE_LICENSES=1 cargo test -p vortex-app third_party_list_is_current
//! ```

use std::ops::Range;
use std::sync::LazyLock;

use gpui_kit::*;

use crate::app::MainView;
use crate::i18n::t;
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::{footer, modal, scrim};
use crate::theme::palette;

const THIRD_PARTY_JSON: &str = include_str!("../../assets/third-party-licenses.json");
const OWN_LICENSE: &str = include_str!("../../../../../LICENSE.md");

/// A library and its license, as listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    pub name: String,
    pub version: String,
    /// An SPDX expression; empty when the crate only ships a license file.
    pub license: String,
}

impl Library {
    /// Upstream links a single SPDX id to spdx.org; an expression has no link.
    pub fn license_url(&self) -> Option<String> {
        let id = self.license.trim();
        let single = !id.is_empty() && !id.contains([' ', '/', '(', ')']);
        single.then(|| format!("https://spdx.org/licenses/{id}.html"))
    }
}

/// The app icon (upstream shows `vortex.png`).
static LOGO: LazyLock<std::sync::Arc<Image>> =
    LazyLock::new(|| std::sync::Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../../../../assets/vortex-rs-256.png").to_vec())));

static LIBRARIES: LazyLock<Vec<Library>> = LazyLock::new(|| parse_libraries(THIRD_PARTY_JSON));

fn parse_libraries(json: &str) -> Vec<Library> {
    let value: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    value
        .as_array()
        .map(|list| {
            list.iter()
                .map(|c| Library {
                    name: c["name"].as_str().unwrap_or_default().to_string(),
                    version: c["version"].as_str().unwrap_or_default().to_string(),
                    license: c["license"].as_str().unwrap_or_default().to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub struct AboutDialog {
    /// The GPL-3 text instead of the library list.
    pub own_license: bool,
    pub libraries: UniformListScrollHandle,
}

/// This version's release date from GitHub: `None` until known, `Some(None)` when there is none.
static RELEASE_DATE: parking_lot::Mutex<Option<Option<String>>> = parking_lot::Mutex::new(None);

impl MainView {
    pub fn open_about_dialog(&mut self, cx: &mut Context<Self>) {
        self.extras.about = Some(AboutDialog { own_license: false, libraries: UniformListScrollHandle::new() });
        if RELEASE_DATE.lock().is_some() {
            return;
        }
        *RELEASE_DATE.lock() = Some(None);
        // Upstream looks the version up in the GitHub releases (public, unauthenticated).
        let engine = self.engine.clone();
        let task = cx.background_executor().spawn(async move {
            let tag = format!("{}{}", vortex_core::updater::TAG_PREFIX, env!("CARGO_PKG_VERSION"));
            let releases = engine.block_on(async { vortex_core::updater::UpdateClient::new()?.releases().await });
            match releases {
                Ok(list) => list.into_iter().find(|r| r.tag_name == tag).and_then(|r| r.published_at),
                Err(e) => {
                    tracing::warn!("Failed to look up current Vortex releases: {e:#}");
                    None
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let published = task.await;
            let date = published
                .and_then(|p| chrono::DateTime::parse_from_rfc3339(&p).ok())
                .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string());
            *RELEASE_DATE.lock() = Some(date);
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    fn render_library_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = palette();
        LIBRARIES[range.start.min(LIBRARIES.len())..range.end.min(LIBRARIES.len())]
            .iter()
            .enumerate()
            .map(|(i, lib)| {
                let label = format!("{} {}", lib.license, t("License"));
                let url = lib.license_url();
                div()
                    .h(px(24.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(format!("{} ({})", lib.name, lib.version)))
                    .child(match url {
                        Some(url) => div()
                            .id(("library-license", range.start + i))
                            .text_size(px(11.))
                            .text_color(p.primary)
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(label)
                            .nav().on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.open_url(&url)))
                            .into_any_element(),
                        None => div().text_size(px(11.)).text_color(p.text_subdued).child(label).into_any_element(),
                    })
                    .into_any_element()
            })
            .collect()
    }

    pub(crate) fn render_about_dialog(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let Some(about) = self.extras.about.as_ref() else { return div().into_any_element() };
        let own = about.own_license;
        let release = RELEASE_DATE.lock().clone().flatten();
        let title = match release {
            Some(date) => format!("Vortex RS {} ({date})", env!("CARGO_PKG_VERSION")),
            None => format!("Vortex RS {}", env!("CARGO_PKG_VERSION")),
        };
        let gpui_kit_version = LIBRARIES.iter().find(|l| l.name == "gpui-kit").map(|l| l.version.clone()).unwrap_or_default();
        let fact = |label: &str, value: String| {
            div().flex().flex_row().gap_2().text_size(px(13.)).child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.text_strong).child(label.to_string())).child(div().text_color(p.text_moderate).child(value))
        };
        let heading = div()
            .flex()
            .flex_row()
            .gap_4()
            .items_center()
            .child(img(LOGO.clone()).size(px(72.)).flex_none())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(px(20.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(title))
                    .child(div().text_size(px(13.)).text_color(p.text_moderate).child(t("A Rust port of Vortex")))
                    // Upstream's line, for the Vortex this is ported from.
                    .child(div().text_size(px(13.)).text_color(p.text_moderate).child("©2026 Black Tree Gaming Ltd."))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .text_size(px(13.))
                            .text_color(p.text_moderate)
                            .child(t("Released under"))
                            .child(
                                div()
                                    .id("about-own-license")
                                    .text_color(p.primary)
                                    .cursor_pointer()
                                    .hover(|s| s.underline())
                                    .child("GPL-3")
                                    .nav().on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                        if let Some(a) = this.extras.about.as_mut() {
                                            a.own_license = !a.own_license;
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(t("License")),
                    ),
            );
        let facts = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(fact("Ported from upstream", include_str!("../../../../UPSTREAM_BASE").trim().chars().take(12).collect()))
            .child(fact("GPUI Kit", gpui_kit_version))
            .child(fact("Platform", format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)));
        let license_box: AnyElement = if own {
            div()
                .id("about-license-text")
                .h(px(360.))
                .overflow_y_scroll().nav_scroll()
                .p_3()
                .rounded(px(4.))
                .bg(p.surface_low)
                .flex()
                .flex_col()
                .gap_2()
                .text_size(px(12.))
                .text_color(p.text_moderate)
                .children(OWN_LICENSE.split("\n\n").map(|para| div().child(para.trim_start_matches('#').trim().replace('\n', " "))))
                .into_any_element()
        } else {
            let count = LIBRARIES.len();
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_size(px(15.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(t("Third-party libraries")))
                .child(
                    div().h(px(320.)).p_2().rounded(px(4.)).bg(p.surface_low).child(
                        nav::list(uniform_list("about-libraries", count, cx.processor(|this, range: Range<usize>, _window, cx| this.render_library_rows(range, cx)))
                            .track_scroll(&about.libraries)
                            .size_full()),
                    ),
                )
                .into_any_element()
        };
        let dialog = modal("about-dialog", 760., t("About")).child(heading).child(facts).child(license_box).child(footer().child(
            nav::button("about-close").label(t("Close")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.extras.about = None;
                cx.notify();
            })),
        ));
        scrim("about-scrim", dialog).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet, VecDeque};

    // Not `super::*`: GPUI's glob brings its own `test` attribute.
    use super::{LIBRARIES, Library, OWN_LICENSE, THIRD_PARTY_JSON};

    /// The crates Vortex RS is built from on Windows and Linux, from `cargo metadata`:
    /// normal dependencies of `vortex-app`, followed through, without the
    /// workspace's own crates.
    fn from_cargo_metadata() -> String {
        // One system at a time: together, a crate only Linux uses would bring
        // in what it uses on Windows.
        let list: BTreeSet<(String, String, String)> =
            ["x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"].into_iter().flat_map(crates_for).collect();
        let lines: Vec<String> = list
            .iter()
            .map(|(name, version, license)| format!("  {}", serde_json::json!({ "name": name, "version": version, "license": license })))
            .collect();
        format!("[\n{}\n]\n", lines.join(",\n"))
    }

    /// Name, version and license of each crate in the build for `target`.
    fn crates_for(target: &str) -> Vec<(String, String, String)> {
        let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let out = std::process::Command::new(cargo)
            .args(["metadata", "--format-version", "1", "--offline", "--filter-platform", target, "--manifest-path", manifest])
            .output()
            .expect("running cargo metadata");
        assert!(out.status.success(), "cargo metadata failed: {}", String::from_utf8_lossy(&out.stderr));
        let meta: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let packages: BTreeMap<&str, &serde_json::Value> = meta["packages"].as_array().unwrap().iter().map(|p| (p["id"].as_str().unwrap(), p)).collect();
        let nodes: BTreeMap<&str, &serde_json::Value> = meta["resolve"]["nodes"].as_array().unwrap().iter().map(|n| (n["id"].as_str().unwrap(), n)).collect();
        let root = packages.values().find(|p| p["name"] == "vortex-app" && p["source"].is_null()).map(|p| p["id"].as_str().unwrap()).unwrap();
        let mut seen = BTreeSet::new();
        let mut queue = VecDeque::from([root]);
        while let Some(id) = queue.pop_front() {
            if !seen.insert(id) {
                continue;
            }
            for dep in nodes[id]["deps"].as_array().into_iter().flatten() {
                let normal = dep["dep_kinds"].as_array().into_iter().flatten().any(|k| k["kind"].is_null());
                if normal {
                    queue.push_back(dep["pkg"].as_str().unwrap());
                }
            }
        }
        seen
            .iter()
            .map(|id| packages[id])
            .filter(|p| !p["source"].is_null())
            .map(|p| {
                let license = p["license"].as_str().unwrap_or_default().to_string();
                (p["name"].as_str().unwrap().to_string(), p["version"].as_str().unwrap().to_string(), license)
            })
            .collect()
    }

    #[test]
    fn third_party_list_is_current() {
        let fresh = from_cargo_metadata();
        if std::env::var_os("VORTEX_RS_UPDATE_LICENSES").is_some() {
            std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/third-party-licenses.json"), &fresh).unwrap();
            return;
        }
        assert!(
            fresh == THIRD_PARTY_JSON.replace("\r\n", "\n"),
            "assets/third-party-licenses.json is out of date: run `VORTEX_RS_UPDATE_LICENSES=1 cargo test -p vortex-app third_party_list_is_current`"
        );
    }

    #[test]
    fn libraries_and_their_links() {
        assert!(LIBRARIES.len() > 100, "the list is there");
        assert!(LIBRARIES.iter().any(|l| l.name == "gpui-kit"));
        assert!(!LIBRARIES.iter().any(|l| l.name.starts_with("vortex-")), "not our own crates");
        let lib = |license: &str| Library { name: "x".into(), version: "1".into(), license: license.into() };
        assert_eq!(lib("MIT").license_url().as_deref(), Some("https://spdx.org/licenses/MIT.html"));
        assert_eq!(lib("MIT OR Apache-2.0").license_url(), None);
        assert_eq!(lib("MIT/Apache-2.0").license_url(), None);
        assert_eq!(lib("").license_url(), None);
        assert!(OWN_LICENSE.contains("GNU GENERAL PUBLIC LICENSE"));
    }
}
