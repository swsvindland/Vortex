//! The Browse page (upstream `browse_nexus`): the game's mods and collections
//! on Nexus Mods, searched, sorted and filtered, to add or install from here.
//! What it shows and does is in `vortex_core::browse`.

use std::ops::Range;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::browse::{Categories, Have, ModView, collection_added, have};
use vortex_core::nexus::browse::{Adult, CollectionSort, ListedCollection, ListedMod, MIN_QUERY, ModSort, TIME_RANGES};

use crate::app::{MainView, Page};
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collections::tile_art;
use crate::pages::mod_details::plain_description;
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{empty_state, icon, panel, pill};

const TILE_W: f32 = 440.;
const TILE_H: f32 = 232.;
const CARD_H: f32 = 112.;
/// Of the mods' width, the list's part.
const LIST_PART: f32 = 0.42;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BrowseTab {
    #[default]
    Mods,
    Collections,
}

pub struct BrowseUi {
    pub tab: BrowseTab,
    collection_search: Entity<InputState>,
    mod_search: Entity<InputState>,
    /// "Go to:" a page of the collections.
    go_to: Entity<InputState>,
    /// The mods' search text is too short to look for.
    short: bool,
    /// The gallery's picture, and the mod it is of.
    picture: (String, usize),
    list: UniformListScrollHandle,
    _subs: Vec<Subscription>,
}

impl BrowseUi {
    pub fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let input = |placeholder: String, window: &mut Window, cx: &mut Context<MainView>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let collection_search = input(t("browse::searchPlaceholder"), window, cx);
        let mod_search = input(t("Search mods..."), window, cx);
        let go_to = input(t("pagination::pageNumber"), window, cx);
        let subs = vec![
            cx.subscribe_in(&collection_search, window, |this, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.search_collections(cx);
                }
            }),
            cx.subscribe_in(&mod_search, window, |this, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::PressEnter { .. } => this.search_mods(cx),
                // Emptying the box ends the search, as upstream.
                InputEvent::Change => {
                    this.browse.short = false;
                    if this.browse.mod_search.read(cx).value().is_empty() {
                        this.search_mods(cx);
                    }
                }
                _ => {}
            }),
            cx.subscribe_in(&go_to, window, |this, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.go_to_collections_page(window, cx);
                }
            }),
        ];
        Self {
            tab: BrowseTab::default(),
            collection_search,
            mod_search,
            go_to,
            short: false,
            picture: Default::default(),
            list: UniformListScrollHandle::new(),
            _subs: subs,
        }
    }
}

/// 1234567 as "1,234,567".
fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 1234567 as "1m" (upstream's `numeral` format `0a`).
fn short(n: u64) -> String {
    let (mut value, mut unit) = (n as f64, 0);
    while value.round() >= 1000. && unit < 4 {
        value /= 1000.;
        unit += 1;
    }
    format!("{value:.0}{}", ["", "k", "m", "b", "t"][unit])
}

/// Page numbers around `page`, the first and the last; `None` for a gap.
fn page_numbers(page: u32, pages: u32) -> Vec<Option<u32>> {
    let shown: Vec<u32> = (1..=pages).filter(|n| *n == 1 || *n == pages || n.abs_diff(page) <= 2).collect();
    let mut out = Vec::new();
    for (i, n) in shown.iter().enumerate() {
        if i > 0 && shown[i - 1] + 1 < *n {
            out.push(None);
        }
        out.push(Some(*n));
    }
    out
}

/// An icon with a number, explained by a tooltip.
fn stat(id: impl Into<ElementId>, ic: &str, value: String, tip: Option<String>) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .child(icon(ic).with_size(px(12.)))
        .child(value)
        .when_some(tip, |d, tip| d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx)))
}

impl MainView {
    fn search_collections(&mut self, cx: &mut Context<Self>) {
        let text = self.browse.collection_search.read(cx).value().to_string();
        self.engine.search_collections(&text);
        cx.notify();
    }

    fn search_mods(&mut self, cx: &mut Context<Self>) {
        let text = self.browse.mod_search.read(cx).value().to_string();
        self.browse.short = !self.engine.search_mods(&text);
        self.browse.list.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn go_to_collections_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(page) = self.browse.go_to.read(cx).value().trim().parse() {
            self.engine.show_collections_page(page);
        }
        self.browse.go_to.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    /// Change the mods' search, back at the top of the list.
    fn change_mods(&mut self, f: impl FnOnce(&mut vortex_core::nexus::browse::ModQuery), cx: &mut Context<Self>) {
        self.engine.change_mods(f);
        self.browse.list.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// The search shortcut, on this page.
    pub fn focus_browse_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = match self.browse.tab {
            BrowseTab::Mods => &self.browse.mod_search,
            BrowseTab::Collections => &self.browse.collection_search,
        };
        field.clone().update(cx, |s, cx| s.focus(window, cx));
    }

    pub fn render_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.engine.open_browse() {
            // Another game: nothing is searched for there yet.
            for input in [self.browse.collection_search.clone(), self.browse.mod_search.clone(), self.browse.go_to.clone()] {
                input.update(cx, |s, cx| s.set_value("", window, cx));
            }
            self.browse.short = false;
            // Fetched ahead: the filter's menu opens with the first click.
            self.engine.load_browse_categories();
        }
        let p = palette();
        let (mods, collections, game) = {
            let s = self.engine.snapshot();
            (s.browse.mods.all, s.browse.collections.all, s.game.as_ref().map(|g| g.name.clone()).unwrap_or_default())
        };
        let tabs = [("browse::tabs::mods", BrowseTab::Mods, mods), ("browse::tabs::collections", BrowseTab::Collections, collections)].map(|(label, tab, count)| {
            let active = self.browse.tab == tab;
            div()
                .id(label)
                .py_3()
                .cursor_pointer()
                .text_size(px(14.))
                .border_b_2()
                .border_color(if active { p.primary } else { transparent_black() })
                .text_color(if active { p.text_strong } else { p.text_subdued })
                .hover(|s| s.text_color(p.text_strong))
                .child(match count {
                    Some(n) => format!("{} ({})", t(label), grouped(n)),
                    None => t(label),
                })
                .nav()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.browse.tab = tab;
                    cx.notify();
                }))
        });
        let tab = self.browse.tab;
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(page_header("compass", "Browse", game, div()))
            .child(div().flex().flex_row().gap_4().px_6().border_b_1().border_color(p.stroke_weak).children(tabs))
            .child(match tab {
                BrowseTab::Mods => self.render_browse_mods(cx),
                BrowseTab::Collections => self.render_browse_collections(cx),
            })
            .into_any_element()
    }

    // ----- collections -------------------------------------------------------

    fn render_browse_collections(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let view = cx.entity().downgrade();
        let (list, logged_in, added) = {
            let s = self.engine.snapshot();
            let list = s.browse.collections.clone();
            let added: Vec<bool> = list.items.iter().map(|c| collection_added(&s, &c.slug)).collect();
            (list, s.has_api_key, added)
        };
        let count = [("count", list.total.to_string()), ("total", grouped(list.total))];
        let bar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(div().w(px(260.)).child(nav::text_field(Input::new(&self.browse.collection_search).small())))
            .child(
                nav::button("browse-search")
                    .small()
                    .icon(icon("search"))
                    .tooltip(t("Search"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.search_collections(cx))),
            )
            .child(
                nav::button("browse-refresh")
                    .small()
                    .icon(icon("refresh-cw"))
                    .tooltip(t("browse::refresh"))
                    .loading(list.loading)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.engine.refresh_collections();
                        cx.notify();
                    })),
            )
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(tr("browse::resultsCount", &count)))
            .child(div().flex_1())
            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t("browse::sortBy")))
            .child(nav::button("browse-sort").small().icon(icon("chevron-down")).label(t(list.sort.label())).dropdown_menu(move |mut menu, _, _| {
                for sort in CollectionSort::ALL {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(t(sort.label())).checked(sort == list.sort).on_click(move |_, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.engine.sort_collections(sort);
                            cx.notify();
                        });
                    }));
                }
                menu
            }));
        let body = page_body("browse-collections")
            .child(bar)
            .when(list.too_short, |d| d.child(div().text_size(px(12.)).text_color(p.danger).child(t("browse::searchTooShort"))));
        if let Some(error) = &list.error {
            return body.child(self.browse_failed("collections", error, cx)).into_any_element();
        }
        if list.items.is_empty() {
            return body
                .child(match list.loading {
                    true => loading_line(),
                    false => div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .child(empty_state("library", t("browse::noCollections::title"), t("browse::noCollections::message")))
                        .child(self.website_button("browse-website", t("browse::modsComingSoon::openWebsite")))
                        .into_any_element(),
                })
                .into_any_element();
        }
        let tiles: Vec<AnyElement> = list.items.iter().zip(added).map(|(c, added)| self.collection_tile(c, added, logged_in, cx)).collect();
        body.child(div().flex().flex_row().flex_wrap().gap_4().when(list.loading, |d| d.opacity(0.6)).children(tiles))
            .when(list.pages() > 1, |d| d.child(self.collection_pages(list.page, list.pages(), cx)))
            .into_any_element()
    }

    fn website_button(&self, id: &'static str, label: String) -> impl IntoElement {
        let domain = self.engine.game().map(|g| g.nexus_domain().to_string()).unwrap_or_default();
        nav::button(id)
            .small()
            .icon(icon("external-link"))
            .label(label)
            .on_click(move |_, _, cx| cx.open_url(&format!("https://www.nexusmods.com/games/{domain}/mods")))
    }

    /// The site didn't answer: why, and "Retry".
    fn browse_failed(&self, list: &'static str, error: &str, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(empty_state("triangle-alert", t("Something went wrong"), error.to_string()))
            .child(nav::button("browse-retry").small().icon(icon("refresh-cw")).label(t("Retry")).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    if list == "mods" { this.engine.retry_mods() } else { this.engine.refresh_collections() }
                    cx.notify();
                },
            )))
            .into_any_element()
    }

    /// Upstream's `CollectionTile`.
    fn collection_tile(&self, c: &ListedCollection, added: bool, logged_in: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let id = |part: &str| SharedString::from(format!("{part}-{}", c.slug));
        let art = match c.picture.as_deref().and_then(|url| self.engine.web_picture(url)) {
            Some(file) => div().size_full().child(img(file).size_full().object_fit(ObjectFit::Cover)),
            None => tile_art(&c.slug, "", "", 0, 0, None).size_full(),
        };
        let (slug, page) = (c.slug.clone(), c.page_url());
        let add = nav::button(id("add")).small();
        let add = match (added, logged_in) {
            (true, _) => add.icon(icon("check")).label(t("Added")).disabled(true),
            (false, false) => add.label(t("Log in to add")).tooltip(t("Log in to add collections")).disabled(true),
            (false, true) => add.primary().label(t("Add collection")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.engine.add_browsed_collection(&slug);
                cx.notify();
            })),
        };
        panel()
            .w(px(TILE_W))
            .h(px(TILE_H))
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(div().relative().w(px(150.)).h_full().flex_none().overflow_hidden().child(art).when_some(c.easy_install.clone(), |d, why| {
                d.child(
                    div()
                        .id(id("easy"))
                        .absolute()
                        .top_2()
                        .left_2()
                        .child(pill(t("Easy install"), p.success_weak, p.text_strong))
                        .tooltip(move |window, cx| Tooltip::new(why.clone()).build(window, cx)),
                )
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(12.))
                    .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).line_clamp(2).child(c.name.clone()))
                    .children(c.author.clone().map(|a| div().truncate().text_color(p.text_subdued).child(a)))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .children(c.category.clone().map(|c| div().truncate().text_color(p.info).child(c)))
                            .when(c.adult, |d| d.child(div().text_color(p.danger).child(t("Adult")))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_3()
                            .text_color(p.text_subdued)
                            .child(stat(id("endorsed"), "thumbs-up", short(c.endorsements), Some(tr("Endorsements: {{total}}", &[("total", grouped(c.endorsements))]))))
                            .child(stat(id("size"), "hard-drive", crate::fmt::bytes(c.size), None))
                            .child(stat(id("mods"), "puzzle", grouped(c.mods), None)),
                    )
                    .child(div().flex_1().min_h_0().overflow_hidden().text_color(p.text_subdued).line_clamp(4).child(c.summary.clone()))
                    .child(
                        div().flex().flex_row().gap_2().child(add).child(
                            nav::button(id("page")).ghost().small().icon(icon("external-link")).label(t("View page")).on_click(move |_, _, cx| cx.open_url(&page)),
                        ),
                    ),
            )
            .into_any_element()
    }

    /// Page numbers, "previous", "next" and "Go to:" (upstream `Pagination`).
    fn collection_pages(&self, page: u32, pages: u32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = palette();
        let go = |to: u32| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                this.engine.show_collections_page(to);
                cx.notify();
            })
        };
        let numbers = page_numbers(page, pages).into_iter().enumerate().map(|(i, n)| match n {
            Some(n) => nav::button(("browse-page", i)).ghost().small().label(n.to_string()).selected(n == page).on_click(go(n)).into_any_element(),
            None => div().text_color(p.text_subdued).child("…").into_any_element(),
        });
        let numbers: Vec<AnyElement> = numbers.collect();
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_1()
            .child(nav::button("browse-back").ghost().small().icon(icon("chevron-left")).disabled(page <= 1).on_click(go(page.saturating_sub(1))))
            .children(numbers)
            .child(nav::button("browse-next").ghost().small().icon(icon("chevron-right")).disabled(page >= pages).on_click(go(page + 1)))
            .child(div().pl_4().text_size(px(12.)).text_color(p.text_subdued).child(t("pagination::goTo")))
            .child(div().w(px(120.)).child(nav::text_field(Input::new(&self.browse.go_to).small())))
            .child(
                nav::button("browse-go")
                    .small()
                    .label(t("pagination::go"))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.go_to_collections_page(window, cx))),
            )
    }

    // ----- mods --------------------------------------------------------------

    fn render_browse_mods(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let bar = self.mods_bar(cx);
        let (empty, loading, error) = {
            let s = self.engine.snapshot();
            let l = &s.browse.mods;
            (l.items.is_empty(), l.loading, l.error.clone())
        };
        let list = match (empty, error) {
            (true, Some(error)) => self.browse_failed("mods", &error, cx),
            (true, None) if loading => loading_line(),
            (true, None) => self.no_mods(cx),
            (false, _) => self.mods_list(cx),
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(div().w(relative(LIST_PART)).h_full().flex_none().when(loading, |d| d.opacity(0.6)).child(list))
                    .child(div().flex_1().min_w_0().h_full().border_l_1().border_color(p.stroke_weak).child(self.mod_pane(cx))),
            )
            .into_any_element()
    }

    /// The views, the count, the filters, the sort and the search.
    fn mods_bar(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let p = palette();
        let (current, q, total, changed, categories, logged_in) = {
            let s = self.engine.snapshot();
            let l = &s.browse.mods;
            (l.view, l.query.clone(), l.total, l.changed(), s.browse.categories.clone(), s.has_api_key)
        };
        let menu_item = |view: &WeakEntity<Self>, label: String, checked: bool, change: std::rc::Rc<dyn Fn(&mut vortex_core::nexus::browse::ModQuery)>| {
            let view = view.clone();
            PopupMenuItem::new(label).checked(checked).on_click(move |_, _, cx| {
                let change = change.clone();
                let _ = view.update(cx, |this, cx| this.change_mods(|q| change(q), cx));
            })
        };
        let views = ModView::ALL.map(|v| {
            nav::button(v.label()).ghost().small().label(t(v.label())).selected(v == current).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.engine.pick_mod_view(v);
                this.browse.list.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }))
        });

        let view = cx.entity().downgrade();
        let range = TIME_RANGES.iter().find(|(d, _, _)| *d == q.days).map_or("", |(_, _, short)| short);
        let days = q.days;
        let dates = nav::button("browse-dates")
            .small()
            .icon(icon("calendar"))
            .label(t(range))
            .tooltip(t("Dates"))
            .selected(days.is_some())
            .dropdown_menu(move |mut menu, _, _| {
                for (range, label, _) in TIME_RANGES {
                    menu = menu.item(menu_item(&view, t(label), range == days, std::rc::Rc::new(move |q| q.days = range)));
                }
                menu
            });
        let view = cx.entity().downgrade();
        let shown = q.adult;
        let adult = nav::button("browse-adult").small().icon(icon("eye-off")).label(t(shown.short())).selected(shown != Adult::Include);
        // Without a login the site leaves adult mods out.
        let adult = match logged_in {
            true => adult
                .tooltip(t("Adult content"))
                .dropdown_menu(move |mut menu, _, _| {
                    for a in Adult::ALL {
                        menu = menu.item(menu_item(&view, t(a.label()), a == shown, std::rc::Rc::new(move |q| q.adult = a)));
                    }
                    menu
                })
                .into_any_element(),
            false => adult.label(t(Adult::Exclude.short())).tooltip(t("Log in to view adult content")).disabled(true).into_any_element(),
        };
        let view = cx.entity().downgrade();
        let ticked = q.categories.clone();
        let label = match ticked.as_slice() {
            [] => t("Category"),
            [one] => one.clone(),
            many => tr("{{count}} category", &[("count", many.len().to_string())]),
        };
        let category = nav::button("browse-category").small().icon(icon("tag")).label(label).selected(!ticked.is_empty());
        let category = match categories {
            Categories::Loaded(list) => category
                .dropdown_menu(move |mut menu, _, _| {
                    menu = menu.scrollable(true).max_h(px(420.));
                    if !ticked.is_empty() {
                        menu = menu.item(menu_item(&view, t("Remove category filter"), false, std::rc::Rc::new(|q| q.categories.clear()))).separator();
                    }
                    for (name, depth) in list.clone() {
                        let label = format!("{}{name}", "    ".repeat(depth));
                        let on = ticked.contains(&name);
                        let change = std::rc::Rc::new(move |q: &mut vortex_core::nexus::browse::ModQuery| match on {
                            true => q.categories.retain(|c| *c != name),
                            false => q.categories.push(name.clone()),
                        });
                        menu = menu.item(menu_item(&view, label, on, change));
                    }
                    menu
                })
                .into_any_element(),
            // On their way, or a click asks again.
            state => category
                .loading(state == Categories::Loading)
                .when(state == Categories::Failed, |b| b.tooltip(t("The categories couldn't be loaded. Try again.")))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.engine.load_browse_categories();
                    cx.notify();
                }))
                .into_any_element(),
        };
        let view = cx.entity().downgrade();
        let (sorted, descending) = (q.sort, q.descending);
        let sort = nav::button("browse-mod-sort").small().icon(icon("chevron-down")).label(t(sorted.label())).tooltip(t("Sort by")).dropdown_menu(
            move |mut menu, _, _| {
                for s in ModSort::ALL {
                    menu = menu.item(menu_item(&view, t(s.label()), s == sorted, std::rc::Rc::new(move |q| q.sort = s)));
                }
                menu
            },
        );
        let direction = nav::button("browse-direction")
            .small()
            .icon(icon(if descending { "arrow-down-wide-narrow" } else { "arrow-up-narrow-wide" }))
            .tooltip(t(sorted.order_label(descending)))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.change_mods(|q| q.descending = !q.descending, cx)));
        let count = [("count", total.to_string()), ("total", grouped(total))];

        div()
            .px_6()
            .py_3()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .children(views)
                    .child(div().px_2().text_size(px(12.)).text_color(p.text_subdued).child(tr("{{total}} result", &count)))
                    .child(div().flex_1())
                    .child(dates)
                    .child(adult)
                    .child(category)
                    .child(sort)
                    .child(direction)
                    .when(changed, |d| {
                        d.child(nav::button("browse-reset").ghost().small().icon(icon("rotate-ccw")).tooltip(t("Reset")).on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.engine.reset_mod_view();
                                cx.notify();
                            },
                        )))
                    })
                    .child(div().w(px(220.)).child(nav::text_field(Input::new(&self.browse.mod_search).small().cleanable(true)))),
            )
            .when(self.browse.short, |d| {
                let text = tr("Enter at least {{count}} characters to search.", &[("count", MIN_QUERY.to_string())]);
                d.child(div().flex().flex_row().justify_end().text_size(px(12.)).text_color(p.danger).child(text))
            })
    }

    /// The mods loaded so far; the last row loads more, or says that this was all.
    fn mods_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.engine.snapshot().browse.mods.items.len() + 1;
        nav::list(
            uniform_list(
                "browse-mods",
                count,
                cx.processor(|this, range: Range<usize>, _, cx| {
                    let (mods, count, selected, loads) = {
                        let s = this.engine.snapshot();
                        let l = &s.browse.mods;
                        let mods: Vec<(ListedMod, Have)> =
                            l.items.iter().skip(range.start).take(range.len()).map(|m| (m.clone(), have(&s, m))).collect();
                        (mods, l.items.len(), s.browse.open.clone(), l.loads_by_itself())
                    };
                    if range.end > count && loads {
                        this.engine.more_mods();
                    }
                    let mut rows: Vec<AnyElement> =
                        mods.iter().enumerate().map(|(i, (m, have))| this.mod_card(range.start + i, m, have, selected.as_deref(), cx)).collect();
                    if range.end > count {
                        rows.push(this.mods_end(cx));
                    }
                    rows
                }),
            )
            .track_scroll(&self.browse.list)
            .size_full(),
        )
        .size_full()
        .into_any_element()
    }

    /// Upstream's `ModCard`.
    fn mod_card(&self, ix: usize, m: &ListedMod, have: &Have, selected: Option<&str>, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let active = selected == Some(m.uid.as_str());
        let uid = m.uid.clone();
        let picture = m.picture.as_deref().and_then(|url| self.engine.web_picture(url));
        let badge = match have {
            Have::Installed { update: true, .. } => Some((t("Update available"), p.info)),
            Have::Installed { .. } => Some((t("Installed"), p.success_weak)),
            Have::Downloaded(_) => Some((t("Downloaded"), p.status_disabled)),
            Have::Installing => Some((t("Installing"), p.info)),
            Have::Nothing => None,
        };
        div()
            .id(("browse-mod", ix))
            .h(px(CARD_H))
            .w_full()
            .px_3()
            .py_1()
            .child(
                div()
                    .size_full()
                    .p_2()
                    .rounded(px(6.))
                    .flex()
                    .flex_row()
                    .gap_3()
                    .cursor_pointer()
                    .border_1()
                    .border_color(if active { p.stroke_subdued } else { transparent_black() })
                    .when(active, |d| d.bg(p.surface_high))
                    .hover(|s| s.bg(p.surface_high))
                    .child(
                        div()
                            .relative()
                            .w(px(150.))
                            .h_full()
                            .flex_none()
                            .rounded(px(4.))
                            .overflow_hidden()
                            .bg(p.surface_high)
                            .children(picture.map(|file| img(file).size_full().object_fit(ObjectFit::Cover)))
                            .children(badge.map(|(text, color)| div().absolute().top_1().left_1().child(pill(text, color, p.text_strong)))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .text_size(px(12.))
                            .child(div().truncate().text_size(px(14.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(m.name.clone()))
                            .child(div().flex_1().min_h_0().overflow_hidden().text_color(p.text_subdued).line_clamp(2).child(m.summary.clone()))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_3()
                                    .text_color(p.text_subdued)
                                    .child(div().min_w_0().truncate().child(tr("by {{author}}", &[("author", m.author.clone())])))
                                    .child(stat(("browse-dl", ix), "download", short(m.downloads), Some(tr("Downloads: {{total}}", &[("total", grouped(m.downloads))]))))
                                    .child(stat(
                                        ("browse-endorsed", ix),
                                        "thumbs-up",
                                        short(m.endorsements),
                                        Some(tr("Endorsements: {{total}}", &[("total", grouped(m.endorsements))])),
                                    ))
                                    .children(m.updated.map(|at| {
                                        let date = at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string();
                                        stat(("browse-updated", ix), "clock", crate::fmt::ago(at), Some(tr("Updated {{date}}", &[("date", date)])))
                                    }))
                                    .when(m.adult, |d| d.child(div().text_color(p.danger).child(t("Adult")))),
                            ),
                    ),
            )
            .nav()
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.engine.open_browsed_mod(&uid);
                cx.notify();
            }))
            .into_any_element()
    }

    /// Under the last card: loading, what went wrong, "Load more", or the end.
    fn mods_end(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (shown, total, loading, more, error) = {
            let s = self.engine.snapshot();
            let l = &s.browse.mods;
            (l.items.len() as u64, l.total, l.loading_more, l.has_more(), l.error.is_some())
        };
        let row = div().h(px(CARD_H)).w_full().flex().flex_col().items_center().justify_center().gap_2().text_size(px(12.)).text_color(p.text_subdued);
        if loading {
            return row.child(t("Loading…")).into_any_element();
        }
        let button = |label: String| {
            nav::button("browse-more").small().label(label).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.engine.retry_mods();
                cx.notify();
            }))
        };
        if error {
            return row.child(t("More mods couldn't be loaded. Try again.")).child(button(t("Retry"))).into_any_element();
        }
        if more {
            let showing = tr("Showing {{loaded}} of {{total}} mods", &[("loaded", grouped(shown)), ("total", grouped(total))]);
            return row.child(button(t("Load more mods"))).child(showing).into_any_element();
        }
        row.child(div().text_color(p.text_strong).child(t("You've reached the end")))
            .child(t("Mods without mod manager support or using legacy requirements aren’t included."))
            .into_any_element()
    }

    /// Why the list is empty, and the ways out (upstream `ModListEmptyState`).
    fn no_mods(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (q, game) = {
            let s = self.engine.snapshot();
            (s.browse.mods.query.clone(), s.game.as_ref().map(|g| g.name.clone()).unwrap_or_default())
        };
        let filters = q.active_filters();
        let searching = tr("No mods match \"{{search}}\"", &[("search", q.text.clone())]);
        let (title, text) = match (q.text.is_empty(), filters) {
            (false, 0) => (searching, t("Try a different search.")),
            (false, _) => (searching, t("Try a different search or remove filters.")),
            (true, 0) => (
                tr("No mods to show for {{game}}", &[("game", game)]),
                t("None have been added yet, or the ones that exist can't be shown in Vortex."),
            ),
            (true, _) => (t("No mods match your filters"), t("Try removing some filters.")),
        };
        let website = self.engine.game().map(|g| q.website(g.nexus_domain()));
        let remove = if filters == 1 { t("Remove 1 filter") } else { tr("Remove {{count}} filters", &[("count", filters.to_string())]) };
        div()
            .p_4()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(empty_state("search-x", title, text))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .justify_center()
                    .gap_2()
                    .when(filters > 0, |d| {
                        d.child(nav::button("browse-no-filters").small().icon(icon("x")).label(remove).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.change_mods(|q| *q = q.clone().without_filters(), cx);
                        })))
                    })
                    .when(!q.text.is_empty(), |d| {
                        d.child(nav::button("browse-no-search").small().icon(icon("x")).label(t("Clear search")).on_click(cx.listener(
                            |this, _: &ClickEvent, window, cx| {
                                this.browse.mod_search.update(cx, |s, cx| s.set_value("", window, cx));
                                this.search_mods(cx);
                            },
                        )))
                    })
                    .children(website.map(|url| {
                        nav::button("browse-on-site").small().icon(icon("external-link")).label(t("Search on website")).on_click(move |_, _, cx| cx.open_url(&url))
                    })),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.text_subdued)
                    .child(t("Mods without mod manager support or using legacy requirements aren’t included.")),
            )
            .into_any_element()
    }

    /// The open mod (upstream `ModDetails`).
    fn mod_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (m, page, failed, have) = {
            let s = self.engine.snapshot();
            let Some(m) = s.browse.open_mod().cloned() else {
                return div().p_6().child(empty_state("puzzle", t("No mod to show"), t("Pick a mod from the list to see its details."))).into_any_element();
            };
            let have = have(&s, &m);
            let page = s.browse.page_of(&m.uid).cloned();
            (m, page, s.browse.page_error.clone(), have)
        };
        if self.browse.picture.0 != m.uid {
            self.browse.picture = (m.uid.clone(), 0);
        }
        let pictures = page.as_ref().map(|p| p.pictures.clone()).unwrap_or_default();
        let at = self.browse.picture.1.min(pictures.len().saturating_sub(1));
        let large = pictures.get(at).and_then(|pic| self.engine.web_picture(&pic.url));
        // The list's small picture until the large one is there.
        let shown = large.or_else(|| m.picture.as_deref().filter(|_| at == 0).and_then(|url| self.engine.web_picture(url)));
        let step = |id: &'static str, ic: &str, to: usize| {
            nav::button(id).small().icon(icon(ic)).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.browse.picture.1 = to;
                cx.notify();
            }))
        };
        let n = pictures.len();
        let gallery = div()
            .relative()
            .w_full()
            .h(px(320.))
            .flex_none()
            .rounded(px(6.))
            .overflow_hidden()
            .bg(p.surface_high)
            .children(shown.map(|file| img(file).size_full().object_fit(ObjectFit::Contain)))
            .when(n > 1, |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom_2()
                        .right_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(pill(format!("{} / {n}", at + 1), p.surface_base, p.text_strong))
                        .child(step("browse-picture-back", "chevron-left", (at + n - 1) % n))
                        .child(step("browse-picture-next", "chevron-right", (at + 1) % n)),
                )
            });
        let ago = |at: Option<chrono::DateTime<chrono::Utc>>| at.map(crate::fmt::ago).unwrap_or_default();
        let stats = [
            ("Endorsements", short(m.endorsements)),
            ("Unique DLs", short(m.unique_downloads)),
            ("Total DLs", short(m.downloads)),
            ("Updated", ago(m.updated)),
            ("Created", ago(m.created)),
            ("File size", crate::fmt::bytes(m.size)),
        ]
        .map(|(label, value)| {
            div()
                .flex()
                .flex_col()
                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(t(label)))
                .child(div().text_size(px(13.)).text_color(p.text_strong).child(value))
        });
        let status = match &have {
            Have::Installed { update: true, .. } => Some((t("Update available"), p.info)),
            Have::Installed { .. } => Some((t("Installed"), p.success_weak)),
            Have::Downloaded(_) => Some((t("Downloaded"), p.status_disabled)),
            _ => None,
        };
        let tags = page.as_ref().map(|p| p.tags.clone()).unwrap_or_default();
        let description = match (&page, failed) {
            (Some(page), _) => plain_description(&page.description),
            (None, Some(_)) => t("The mod's description couldn't be loaded."),
            (None, None) => t("Loading…"),
        };
        let url = m.page_url();
        div()
            .id("browse-details")
            .size_full()
            .overflow_y_scroll()
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).text_color(p.text_strong).child(m.name.clone()))
                            .child(div().text_size(px(12.)).text_color(p.text_subdued).child(tr("by {{author}}", &[("author", m.author.clone())]))),
                    )
                    .child(nav::button("browse-mod-page").small().icon(icon("external-link")).tooltip(t("Open mod page")).on_click(move |_, _, cx| cx.open_url(&url)))
                    .child(self.mod_button(&m, &have, page.as_ref().is_some_and(|p| p.main_file.is_none()), cx)),
            )
            .child(gallery)
            .child(div().flex().flex_row().flex_wrap().gap_6().children(stats))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .children(status.map(|(text, color)| pill(text, color, p.text_strong)))
                    .children(m.category.clone().map(|c| pill(c, p.surface_high, p.text_strong)))
                    .when(m.adult, |d| d.child(pill(t("Adult"), p.danger, p.text_strong)))
                    .children(tags.into_iter().map(|tag| pill(tag, p.surface_high, p.text_subdued))),
            )
            .child(div().text_size(px(13.)).text_color(p.text_moderate).child(description))
            .into_any_element()
    }

    /// Install, update or show the mod (upstream `ModInstallButton`).
    fn mod_button(&self, m: &ListedMod, have: &Have, unavailable: bool, cx: &mut Context<Self>) -> AnyElement {
        let (logged_in, premium) = {
            let s = self.engine.snapshot();
            (s.has_api_key, s.user.as_ref().is_some_and(|u| u.is_premium))
        };
        let button = nav::button("browse-install").small();
        let uid = m.uid.clone();
        let install = cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.engine.install_browsed_mod(&uid);
            cx.notify();
        });
        match have {
            Have::Installing => button.loading(true).label(t("Install")).disabled(true),
            Have::Installed { mod_id, update: true } => {
                let id = mod_id.clone();
                button.primary().icon(icon("download")).label(t("Update")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.engine.update_mods(vec![id.clone()]);
                    cx.notify();
                }))
            }
            Have::Installed { mod_id, .. } => {
                let id = mod_id.clone();
                button.icon(icon("puzzle")).label(t("Manage mod")).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.selected_mod = Some(id.clone());
                    this.go(Page::Mods, window, cx);
                }))
            }
            Have::Downloaded(_) => button.primary().icon(icon("plus")).label(t("Install")).on_click(install),
            Have::Nothing if unavailable => button
                .label(t("1-click install"))
                .tooltip(t("This mod isn't available through Vortex. Download it from Nexus Mods instead."))
                .disabled(true),
            Have::Nothing if !logged_in => {
                button.label(t("1-click install")).tooltip(t("You are not logged in to Nexus Mods!")).disabled(true)
            }
            Have::Nothing if premium => button.primary().icon(icon("download")).label(t("1-click install")).on_click(install),
            // The file's page opens; "Slow download" there comes back here.
            Have::Nothing => button.icon(icon("external-link")).label(t("Install via mod page (free)")).on_click(install),
        }
        .into_any_element()
    }
}

fn loading_line() -> AnyElement {
    let p = palette();
    div()
        .p_6()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_2()
        .text_size(px(13.))
        .text_color(p.text_subdued)
        .child(icon("loader-circle").with_size(px(16.)))
        .child(t("Loading…"))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{grouped, page_numbers, short};

    #[test]
    fn numbers_as_upstream_writes_them() {
        assert_eq!([0, 999, 1000, 25376382].map(grouped), ["0", "999", "1,000", "25,376,382"]);
        assert_eq!([0, 999, 5023, 999_999, 25376382].map(short), ["0", "999", "5k", "1m", "25m"]);
    }

    #[test]
    fn page_numbers_leave_gaps_out() {
        let n = |v: &[u32]| v.iter().map(|n| Some(*n).filter(|n| *n > 0)).collect::<Vec<_>>();
        assert_eq!(page_numbers(1, 1), n(&[1]));
        assert_eq!(page_numbers(1, 9), n(&[1, 2, 3, 0, 9]));
        assert_eq!(page_numbers(5, 9), n(&[1, 0, 3, 4, 5, 6, 7, 0, 9]));
        assert_eq!(page_numbers(4, 5), n(&[1, 2, 3, 4, 5]));
    }
}
