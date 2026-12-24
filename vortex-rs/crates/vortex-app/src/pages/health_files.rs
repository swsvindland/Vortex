//! The Health Check page's "Warnings": files that enabled files need
//! (upstream `components/file_requirement`). A row opens in place to the
//! single files; upstream shows them on a page of their own.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::Sizable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::health_check::file_requirements::{Category, FileIssue, FileRef, Fix, Place};
use vortex_core::state::{DownloadSource, QueueState};

use crate::app::{MainView, Page};
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::theme::palette;
use crate::widgets::{icon, panel, pill};

/// (summary of the row, heading of the opened row).
fn texts(category: Category) -> (&'static str, &'static str) {
    match category {
        Category::Download => ("shared::requires_files", "detail::item::install_required"),
        Category::Replace => ("shared::wrong_version_installed", "detail::item::different_version_required"),
        Category::InstallDownloaded => ("shared::correct_version_uninstalled", "detail::item::install_required"),
        Category::Switch => ("shared::wrong_version_enabled", "detail::item::enable_required"),
        Category::PickOne => ("shared::requires_pick", "detail::item::pick_one"),
    }
}

/// The mods a row names: the first requirement's and how many more there are.
fn names_line(issue: &FileIssue) -> String {
    let or = format!(" {} ", t("listing::item::or_join"));
    let names: Vec<String> = issue
        .requirements
        .iter()
        .map(|r| r.options.iter().map(|o| shown_name(&o.file)).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(&or))
        .filter(|n| !n.is_empty())
        .collect();
    match &names[..] {
        [] => String::new(),
        [one] => one.clone(),
        [first, rest @ ..] => format!("{first} {}", tr("listing::item::more_count", &[("count", rest.len().to_string())])),
    }
}

/// The mod's name, or the file's while the mod's isn't known.
fn shown_name(f: &FileRef) -> &str {
    if f.mod_name.is_empty() { &f.file_name } else { &f.mod_name }
}

/// What "1-click install all" installs: everything to download or only to
/// install, each file once (upstream `collectInstallAll`).
pub fn install_all(issues: &[FileIssue]) -> Vec<Fix> {
    let mut out: Vec<Fix> = Vec::new();
    for fix in issues.iter().filter(|i| i.category != Category::Switch).flat_map(FileIssue::fixes) {
        if !out.iter().any(|f| f.file.uid == fix.file.uid) {
            out.push(fix);
        }
    }
    out
}

/// The label of the button that applies `fix`.
fn fix_label(fix: &Fix, premium: bool) -> &'static str {
    match &fix.file.place {
        Place::Nexus if premium => "detail::item::install_one_click",
        Place::Nexus => "detail::item::install_via_mod_page",
        // Installing it also turns the wrong version off.
        Place::Downloaded(_) if fix.replaces.is_none() => "detail::item::install_uninstalled",
        Place::Downloaded(_) | Place::Installed { .. } => "detail::item::enable_this_version",
    }
}

fn fix_icon(fix: &Fix) -> &'static str {
    match fix.file.place {
        Place::Nexus => "download",
        Place::Downloaded(_) => "check",
        Place::Installed { .. } => "arrow-left-right",
    }
}

fn line() -> Div {
    div().flex().flex_row().flex_wrap().items_center().gap_2()
}

impl MainView {
    /// Show a mod on the Mods page.
    fn show_mod(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.select_single_mod(id.clone());
        self.go(Page::Mods, window, cx);
        self.refresh_mods_table(cx);
        if let Some(row) = self.mods_ui.rows.line_of(&id) {
            self.mods_scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
    }

    pub(super) fn render_file_issue(&mut self, k: usize, issue: &FileIssue, premium: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let count = issue.requirements.len();
        let key = (issue.source.uid.clone(), issue.category);
        let open = self.mods_ui.health_open.contains(&key);
        let (summary, heading) = texts(issue.category);
        let toggle = move |this: &mut Self, cx: &mut Context<Self>| {
            if !this.mods_ui.health_open.remove(&key) {
                this.mods_ui.health_open.insert(key.clone());
            }
            cx.notify();
        };
        let expand = toggle.clone();
        let (hide, hidden) = (issue.clone(), issue.hidden);
        let row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(icon("triangle-alert").with_size(px(16.)).text_color(p.warning))
            .child(
                div()
                    .id(("health-file-row", k))
                    .flex_1()
                    .min_w(px(260.))
                    .cursor_pointer()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(tr("listing::item::missing_for", &[("count", count.to_string()), ("modName", shown_name(&issue.source).to_string())])),
                    )
                    .child(div().text_size(px(12.)).text_color(p.text_moderate).child(tr(summary, &[("count", count.to_string())])))
                    .child(div().text_size(px(12.)).text_color(p.text_subdued).child(names_line(issue)))
                    .nav()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| toggle(this, cx))),
            )
            .when(!hidden, |d| d.children(self.issue_button(k, issue, premium, expand.clone(), cx)))
            .child(nav::button(("health-file-hide", k)).small().ghost().label(t(if hidden { "Unhide" } else { "Hide" })).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.engine.set_file_issues_hidden(std::slice::from_ref(&hide), !hidden);
                    cx.notify();
                },
            )))
            .child(
                nav::icon_button(("health-file-open", k), 24.)
                    .ghost()
                    .icon(icon(if open { "chevron-down" } else { "chevron-right" }))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| expand(this, cx))),
            );
        let mut out = panel().p_4().flex().flex_col().gap_3().child(row);
        if open {
            out = out.child(div().text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text_subdued).child(t(heading)));
            let between = |key: &str| div().text_size(px(11.)).text_color(p.text_weak).child(t(key));
            for (i, r) in issue.requirements.iter().enumerate() {
                if i > 0 {
                    out = out.child(between("divider::and"));
                }
                for (j, fix) in r.options.iter().enumerate() {
                    if j > 0 {
                        out = out.child(between("divider::or"));
                    }
                    out = out.child(self.render_fix(&format!("{k}-{i}-{j}"), fix, issue.category, premium, cx));
                }
            }
        }
        out.into_any_element()
    }

    /// The row's button: do all of it, or open the row when the user has to choose.
    fn issue_button(
        &self,
        k: usize,
        issue: &FileIssue,
        premium: bool,
        expand: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Option<Button> {
        let button = nav::button(("health-file-fix", k)).small();
        let fixes = issue.fixes();
        let Some(first) = fixes.first() else {
            let label = t("listing::pick_mod_install");
            return Some(button.label(label).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| expand(this, cx))));
        };
        let label = match issue.category {
            Category::Download | Category::Replace if premium && fixes.len() > 1 => tr("listing::install_one_click", &[("count", fixes.len().to_string())]),
            Category::InstallDownloaded => t("listing::install_uninstalled"),
            _ => t(fix_label(first, premium)),
        };
        // Several web pages at once are no help: each file has its own button.
        let one_by_one = !premium && fixes.len() > 1 && first.file.place == Place::Nexus;
        let button = button.icon(icon(fix_icon(first))).label(label).loading(fixes.iter().all(|f| self.is_coming(&f.file)));
        Some(button.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if one_by_one {
                expand(this, cx);
            } else {
                this.engine.apply_fixes(fixes.clone());
            }
        })))
    }

    /// Whether the file is being downloaded.
    fn is_coming(&self, file: &FileRef) -> bool {
        let Some((domain, mod_id, file_id)) = file.nexus() else { return false };
        let s = self.engine.snapshot();
        s.downloads.queue.values().filter(|q| matches!(q.state, QueueState::Pending | QueueState::Downloading)).any(|q| {
            matches!(&q.source, DownloadSource::Nexus { domain: d, mod_id: m, file_id: f } if d.eq_ignore_ascii_case(domain) && (*m, *f) == (mod_id, file_id))
        })
    }

    /// One file to get or enable and, below it, the version it replaces.
    fn render_fix(&self, id: &str, fix: &Fix, category: Category, premium: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let mut buttons = Vec::new();
        if fix.file.place == Place::Nexus && premium
            && let Some(page) = fix.file.mod_page()
        {
            buttons.push(
                nav::button(SharedString::from(format!("health-page-{id}")))
                    .small()
                    .ghost()
                    .icon(icon("external-link"))
                    .label(t("detail::item::view_mod_page"))
                    .on_click(move |_, _, cx| cx.open_url(&page)),
            );
        }
        buttons.extend(self.view_in_mods(&format!("{id}-new"), &fix.file, cx));
        let (coming, apply) = (self.is_coming(&fix.file), fix.clone());
        buttons.push(
            nav::button(SharedString::from(format!("health-fix-{id}")))
                .small()
                .primary()
                .icon(icon(fix_icon(fix)))
                .label(t(if coming { "detail::item::downloading" } else { fix_label(fix, premium) }))
                .loading(coming)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, _| this.engine.apply_fixes(vec![apply.clone()]))),
        );
        let card = self.render_file(&format!("{id}-new"), &fix.file, true, buttons);
        // Upstream shows both versions side by side for these two.
        let Some(old) = fix.replaces.as_ref().filter(|_| matches!(category, Category::Replace | Category::Switch)) else { return card };
        let caption = |key: &str| div().text_size(px(12.)).text_color(p.text_subdued).child(t(key));
        let old_buttons = self.view_in_mods(&format!("{id}-old"), old, cx).into_iter().collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(caption("detail::item::required_version"))
            .child(card)
            .child(caption("detail::item::current_version"))
            .child(self.render_file(&format!("{id}-old"), old, false, old_buttons))
            .into_any_element()
    }

    fn view_in_mods(&self, id: &str, file: &FileRef, cx: &mut Context<Self>) -> Option<Button> {
        let Place::Installed { id: mod_id, .. } = &file.place else { return None };
        let mod_id = mod_id.clone();
        let button = nav::button(SharedString::from(format!("health-view-{id}"))).small().ghost().icon(icon("puzzle")).label(t("detail::item::view_in_mods"));
        Some(button.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.show_mod(mod_id.clone(), window, cx))))
    }

    fn render_file(&self, id: &str, file: &FileRef, with_mod: bool, buttons: Vec<Button>) -> AnyElement {
        let p = palette();
        let link = |part: &str, text: String, url: Option<String>| {
            let text = div().id(SharedString::from(format!("health-{part}-{id}"))).child(text);
            match url {
                Some(url) => text.text_color(p.info).cursor_pointer().nav().on_click(move |_, _, cx| cx.open_url(&url)),
                None => text,
            }
        };
        let state = match &file.place {
            Place::Installed { enabled: true, .. } => Some(pill(t("detail::item::enabled"), p.success_weak, p.text_strong)),
            Place::Installed { enabled: false, .. } => Some(pill(t("detail::item::disabled"), p.status_disabled, p.text_strong)),
            Place::Downloaded(_) | Place::Nexus => None,
        };
        let version = Some(&file.version).filter(|v| !v.is_empty()).map(|v| div().text_color(p.text_subdued).child(format!("· {v}")));
        div()
            .p_3()
            .rounded(px(6.))
            .border_1()
            .border_color(p.stroke_weak)
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex_1()
                    .min_w(px(260.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(with_mod && !file.mod_name.is_empty(), |d| {
                        let name = link("mod", file.mod_name.clone(), file.mod_page()).text_size(px(13.)).font_weight(FontWeight::MEDIUM);
                        d.child(line().child(name).when(file.adult, |d| d.child(pill(t("detail::item::adult"), p.danger_weak, p.text_strong))))
                    })
                    .when_some(file.summary.clone().filter(|_| with_mod), |d, text| {
                        d.child(div().text_size(px(12.)).text_color(p.text_subdued).line_clamp(2).child(text))
                    })
                    .child(line().text_size(px(12.)).child(link("file", file.file_name.clone(), file.file_page())).children(version).children(state)),
            )
            .child(line().children(buttons))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use vortex_core::health_check::file_requirements::FileRequirement;

    // Not `super::*`: gpui has a `test` attribute of its own.
    use super::{Category, FileIssue, FileRef, Fix, Place, fix_label, install_all, names_line, t, texts, tr};

    fn file(uid: &str, place: Place) -> FileRef {
        FileRef {
            uid: uid.into(),
            mod_uid: "1".into(),
            mod_name: format!("Mod {uid}"),
            summary: None,
            file_name: format!("{uid}.zip"),
            version: "1".into(),
            adult: false,
            domain: None,
            place,
        }
    }

    fn issue(category: Category, options: &[&[(&str, Place)]]) -> FileIssue {
        let requirements = options
            .iter()
            .enumerate()
            .map(|(i, files)| FileRequirement {
                id: i.to_string(),
                any_of: files.len() > 1,
                options: files.iter().map(|(uid, place)| Fix { file: file(uid, place.clone()), replaces: None }).collect(),
            })
            .collect();
        FileIssue { source: file("src", Place::Nexus), category, requirements, hidden: false }
    }

    #[test]
    fn rows_name_their_mods() {
        let one = issue(Category::PickOne, &[&[("a", Place::Nexus), ("b", Place::Nexus)]]);
        assert_eq!(names_line(&one), "Mod a or Mod b");
        let more = issue(Category::Download, &[&[("a", Place::Nexus)], &[("b", Place::Nexus)], &[("c", Place::Nexus)]]);
        assert_eq!(names_line(&more), "Mod a +2 more");
    }

    /// The texts are upstream's, looked up in its English file.
    #[test]
    fn every_text_is_there() {
        for c in [Category::Download, Category::Replace, Category::InstallDownloaded, Category::Switch, Category::PickOne] {
            let (summary, heading) = texts(c);
            for key in [summary, heading] {
                assert_ne!(t(key), key);
                assert!(!t(key).contains("::"), "{key}");
            }
            assert!(tr(summary, &[("count", "3".into())]).contains('3'), "{summary}");
        }
        assert_eq!(tr("listing::item::missing_for", &[("count", "2".into()), ("modName", "X".into())]), "Missing required mods for: X");
        for place in [Place::Nexus, Place::Downloaded("d".into()), Place::Installed { id: "i".into(), enabled: false }] {
            for premium in [false, true] {
                let key = fix_label(&Fix { file: file("a", place.clone()), replaces: None }, premium);
                assert_ne!(t(key), key);
            }
        }
    }

    #[test]
    fn install_all_takes_each_file_once_and_leaves_choices() {
        let on = Place::Installed { id: "m".into(), enabled: false };
        let issues = [
            issue(Category::Download, &[&[("a", Place::Nexus)], &[("b", Place::Nexus)]]),
            issue(Category::InstallDownloaded, &[&[("c", Place::Downloaded("d".into()))], &[("a", Place::Nexus)]]),
            issue(Category::PickOne, &[&[("x", Place::Nexus), ("y", Place::Nexus)]]),
            issue(Category::Switch, &[&[("z", on)]]),
        ];
        let uids: Vec<String> = install_all(&issues).into_iter().map(|f| f.file.uid).collect();
        assert_eq!(uids, ["a", "b", "c"]);
    }
}
