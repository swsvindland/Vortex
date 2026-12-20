//! Settings → Theme (port of `theme-switcher/src/SettingsTheme.tsx` and
//! `ThemeEditor.tsx`): pick a theme, "Clone" and "Remove" it, and edit a
//! cloned theme's colours, fonts and sizes.

use std::collections::BTreeMap;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerState};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::Level;

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::page_body;
use crate::pages::settings::section;
use crate::theme::palette;
use crate::themes;

/// The editor of a user theme (upstream `ThemeEditor`).
pub struct ThemeEditor {
    pub theme: String,
    /// The file's variables, the ones the editor doesn't show included.
    vars: BTreeMap<String, String>,
    pickers: Vec<(&'static str, Entity<ColorPickerState>)>,
    font_size: u32,
    dashlet_height: u32,
    font: String,
    font_headings: String,
    dark: bool,
    /// Which font list is open: base (`false`) or headings (`true`).
    font_menu: Option<bool>,
}

#[derive(Default)]
pub struct ThemeUi {
    pub editor: Option<ThemeEditor>,
    /// "Enter a name": the theme to clone and the name field.
    pub clone: Option<(String, Entity<InputState>)>,
    /// "Confirm removal" for this theme.
    pub confirm_remove: Option<String>,
    /// Redraws the clone dialog as the name is typed.
    clone_sub: Option<Subscription>,
}

fn px_value(vars: &BTreeMap<String, String>, name: &str, default: u32) -> u32 {
    vars.get(name).and_then(|v| v.trim().trim_end_matches("px").trim().parse::<f32>().ok()).map(|v| v.round() as u32).unwrap_or(default)
}

fn font_value(vars: &BTreeMap<String, String>, name: &str) -> String {
    vars.get(name).map(|f| f.trim().trim_matches(['"', '\'']).to_string()).filter(|f| !f.is_empty()).unwrap_or_else(|| "Inter".into())
}

impl MainView {
    fn current_theme(&self) -> String {
        self.engine.snapshot().settings.interface.theme.clone()
    }

    /// Switch to `name` and keep it (upstream `selectTheme`).
    pub fn select_theme(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.to_string();
        let _ = self.engine.update_settings(|s| s.interface.theme = name.clone());
        crate::theme::select(cx, &self.engine.paths.root, &name);
        self.shell.theme.editor = None;
        cx.notify();
    }

    /// The editor for the current theme, read from its file.
    fn ensure_theme_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let theme = self.current_theme();
        let root = self.engine.paths.root.clone();
        if !themes::is_custom(&root, &theme) || self.shell.theme.editor.as_ref().is_some_and(|e| e.theme == theme) {
            if !themes::is_custom(&root, &theme) {
                self.shell.theme.editor = None;
            }
            return;
        }
        let vars = themes::variables(&root, &theme);
        let pickers = themes::COLOURS
            .iter()
            .map(|(name, default)| {
                let value = vars.get(*name).and_then(|v| themes::parse_colour(v)).or_else(|| themes::parse_colour(default)).unwrap_or_default();
                (*name, cx.new(|cx| ColorPickerState::new(window, cx).default_value(value)))
            })
            .collect();
        self.shell.theme.editor = Some(ThemeEditor {
            theme,
            font_size: px_value(&vars, "font-size-base", themes::DEFAULT_FONT_SIZE),
            dashlet_height: px_value(&vars, "dashlet-height", themes::DEFAULT_DASHLET_HEIGHT),
            font: font_value(&vars, "font-family-base"),
            font_headings: font_value(&vars, "font-family-headings"),
            dark: vars.get("dark-theme").is_none_or(|v| v.trim() != "false"),
            font_menu: None,
            vars,
            pickers,
        });
    }

    /// "Apply": the edited values into the theme's file, and in use.
    fn apply_theme_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.shell.theme.editor.as_ref() else { return };
        let mut vars = editor.vars.clone();
        for (name, picker) in &editor.pickers {
            if let Some(c) = picker.read(cx).value() {
                vars.insert(name.to_string(), themes::colour_hex(c));
            }
        }
        vars.insert("font-size-base".into(), format!("{}px", editor.font_size));
        vars.insert("dashlet-height".into(), format!("{}px", editor.dashlet_height));
        vars.insert("font-family-base".into(), format!("\"{}\"", editor.font));
        vars.insert("font-family-headings".into(), format!("\"{}\"", editor.font_headings));
        let vars = themes::editor_variables(vars, editor.dark);
        let theme = editor.theme.clone();
        match themes::save_theme(&self.engine.paths.root, &theme, &vars) {
            Ok(()) => {
                crate::theme::select(cx, &self.engine.paths.root, &theme);
                self.shell.theme.editor = None;
            }
            Err(e) => self.engine.notify(Level::Error, format!("{e:#}")),
        }
        cx.notify();
    }

    pub fn render_theme_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = palette();
        let root = self.engine.paths.root.clone();
        let current = self.current_theme();
        let list = themes::list(&root);
        let custom = themes::is_custom(&root, &current);
        self.ensure_theme_editor(window, cx);

        let picker = section("Theme", "").child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap_6()
                .child(div().flex().flex_col().gap_2().children(list.iter().map(|theme| {
                    let name = theme.name.clone();
                    nav::control(Radio::new(SharedString::from(format!("theme-{}", theme.name))).label(theme.name.clone()).checked(theme.name == current).on_click(cx.listener(
                        move |this, _: &bool, _, cx| this.select_theme(&name, cx),
                    )))
                })))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(nav::button("theme-clone").small().outline().label(t("Clone")).on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                            let from = this.current_theme();
                            let initial = if from == "default" { String::new() } else { from.clone() };
                            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t("Theme Name")).default_value(initial));
                            this.shell.theme.clone_sub = Some(cx.subscribe_in(&input, window, |_, _, ev: &InputEvent, _, cx| {
                                if let InputEvent::Change = ev {
                                    cx.notify();
                                }
                            }));
                            this.shell.theme.clone = Some((from, input));
                            cx.notify();
                        })))
                        .when(custom, |d| {
                            d.child(nav::button("theme-remove").small().outline().label(t("Remove")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.shell.theme.confirm_remove = Some(this.current_theme());
                                cx.notify();
                            })))
                        })
                        .child(
                            nav::icon_button("theme-reload", 24.)
                                .small()
                                .ghost()
                                .icon(crate::widgets::icon("refresh-cw"))
                                .tooltip(t("Reload"))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    let theme = this.current_theme();
                                    crate::theme::select(cx, &this.engine.paths.root, &theme);
                                    this.shell.theme.editor = None;
                                    cx.notify();
                                })),
                        ),
                ),
        );

        let editor = if custom { self.render_theme_editor(cx) } else { div().child(div().p_3().rounded(px(4.)).bg(p.info_weak.opacity(0.3)).text_size(px(13.)).child(t("Please clone this theme to modify it."))) };
        page_body("theme-body").child(picker).child(editor)
    }

    fn render_theme_editor(&mut self, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let Some(editor) = self.shell.theme.editor.as_ref() else { return div() };
        let stepper = |id: &'static str, label: String, value: u32, step: u32, min: u32, max: u32, set: fn(&mut ThemeEditor, u32)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_size(px(13.))
                .child(div().w(px(220.)).child(label))
                .child(nav::button(SharedString::from(format!("{id}-less"))).xsmall().outline().label("\u{2212}").disabled(value <= min).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if let Some(e) = this.shell.theme.editor.as_mut() {
                            set(e, value.saturating_sub(step).max(min));
                        }
                        cx.notify();
                    },
                )))
                .child(nav::button(SharedString::from(format!("{id}-more"))).xsmall().outline().label("+").disabled(value >= max).on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if let Some(e) = this.shell.theme.editor.as_mut() {
                            set(e, (value + step).min(max));
                        }
                        cx.notify();
                    },
                )))
        };
        let font_row = |headings: bool, label: String, value: String, open: bool| {
            div()
                .relative()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_size(px(13.))
                .child(div().w(px(220.)).child(label))
                .child(nav::button(SharedString::from(format!("font-{headings}"))).small().outline().label(value).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    if let Some(e) = this.shell.theme.editor.as_mut() {
                        e.font_menu = if e.font_menu == Some(headings) { None } else { Some(headings) };
                    }
                    cx.notify();
                })))
                .when(open, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("font-list-{headings}")))
                            .absolute()
                            .top(px(30.))
                            .left(px(228.))
                            .w(px(220.))
                            .max_h(px(260.))
                            .overflow_y_scroll().nav_scroll()
                            .flex()
                            .flex_col()
                            .p_1()
                            .rounded(px(4.))
                            .bg(p.surface_high)
                            .shadow_lg()
                            .children(themes::FONTS.iter().map(|font| {
                                let font = *font;
                                div()
                                    .id(SharedString::from(format!("font-{headings}-{font}")))
                                    .px_2()
                                    .py_1()
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.tint_mid))
                                    .font_family(font)
                                    .child(font)
                                    .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if let Some(e) = this.shell.theme.editor.as_mut() {
                                            if headings {
                                                e.font_headings = font.to_string();
                                            } else {
                                                e.font = font.to_string();
                                            }
                                            e.font_menu = None;
                                        }
                                        cx.notify();
                                    }))
                            })),
                    )
                })
        };

        let theme_dir = themes::themes_dir(&self.engine.paths.root).join(&editor.theme);
        let colours = div().flex().flex_row().flex_wrap().gap_3().children(editor.pickers.iter().map(|(name, state)| {
            div()
                .w(px(250.))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .text_size(px(12.))
                .child(div().text_color(p.text_moderate).child(*name))
                .child(nav::control(ColorPicker::new(state).small()))
        }));
        let sample = |font: &str| div().text_size(px(12.)).text_color(p.text_subdued).font_family(font.to_string()).child(t("The quick brown fox jumps over the lazy dog"));

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(stepper("font-size", tr("Font Size: {{ size }}", &[("size", editor.font_size.to_string())]), editor.font_size, 1, 8, 24, |e, v| e.font_size = v))
            .child(font_row(false, t("Font Family:"), editor.font.clone(), editor.font_menu == Some(false)))
            .child(sample(&editor.font))
            .child(font_row(true, t("Font Family (Headings):"), editor.font_headings.clone(), editor.font_menu == Some(true)))
            .child(sample(&editor.font_headings))
            .child(stepper(
                "dashlet-height",
                tr("Dashlet Height: {{ height }}px", &[("height", editor.dashlet_height.to_string())]),
                editor.dashlet_height,
                10,
                50,
                1000,
                |e, v| e.dashlet_height = v,
            ))
            .child(colours)
            .child(nav::control(Switch::new("theme-dark").label(t("Dark Theme")).checked(editor.dark).on_click(cx.listener(|this, checked: &bool, _, cx| {
                if let Some(e) = this.shell.theme.editor.as_mut() {
                    e.dark = *checked;
                }
                cx.notify();
            }))))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(nav::button("theme-css").ghost().small().label(t("Edit CSS manually...")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_path(&theme_dir, cx)
                    })))
                    .child(div().flex_1())
                    .child(nav::button("theme-revert").outline().small().label(t("Revert")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.shell.theme.editor = None;
                        cx.notify();
                    })))
                    .child(nav::button("theme-apply").primary().small().label(t("Apply")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.apply_theme_editor(cx)))),
            )
    }

    /// "Enter a name" and "Confirm removal".
    pub fn render_theme_dialogs(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let root = self.engine.paths.root.clone();
        let modal = |title: String| {
            div()
                .flex()
                .flex_col()
                .gap_4()
                .p_6()
                .w(px(480.))
                .rounded(px(8.))
                .bg(p.panel)
                .border_1()
                .border_color(p.stroke_weak)
                .shadow_xl()
                .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(title))
        };
        if let Some((from, input)) = self.shell.theme.clone.clone() {
            let name = input.read(cx).value().trim().to_string();
            let problem = (!name.is_empty()).then(|| themes::name_problem(&root, &name)).flatten();
            let ok = !name.is_empty() && problem.is_none();
            let dialog = modal(t("Enter a name"))
                .child(nav::text_field(Input::new(&input)))
                .when_some(problem, |d, e| d.child(div().text_size(px(12.)).text_color(p.danger).child(t(e))))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(div().flex_1())
                        .child(nav::button("clone-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.shell.theme.clone = None;
                            cx.notify();
                        })))
                        .child(nav::button("clone-ok").primary().label(t("Clone")).disabled(!ok).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            let root = this.engine.paths.root.clone();
                            match themes::clone_theme(&root, &from, &name) {
                                Ok(()) => {
                                    this.shell.theme.clone = None;
                                    this.select_theme(&name, cx);
                                }
                                Err(e) => this.engine.notify(Level::Error, format!("{}: {e:#}", t("Failed to read theme directory"))),
                            }
                            cx.notify();
                        }))),
                );
            return Some(crate::pages::settings::scrim(dialog.into_any_element()));
        }
        if let Some(theme) = self.shell.theme.confirm_remove.clone() {
            let dialog = modal(t("Confirm removal"))
                .child(div().text_size(px(14.)).text_color(p.text_subdued).child(tr("Are you sure you want to remove the theme \"{{theme}}\"", &[("theme", theme.clone())])))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(div().flex_1())
                        .child(nav::button("remove-theme-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.shell.theme.confirm_remove = None;
                            cx.notify();
                        })))
                        .child(nav::button("remove-theme-ok").danger().label(t("Confirm")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.shell.theme.confirm_remove = None;
                            match themes::remove_theme(&this.engine.paths.root, &theme) {
                                Ok(()) => this.select_theme("default", cx),
                                Err(e) => this.engine.notify(Level::Error, format!("{}: {e:#}", t("Failed to remove theme"))),
                            }
                            cx.notify();
                        }))),
                );
            return Some(crate::pages::settings::scrim(dialog.into_any_element()));
        }
        None
    }
}
