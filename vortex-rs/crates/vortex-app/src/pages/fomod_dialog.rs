//! The FOMOD installer dialog, ported from upstream's
//! `installer_fomod_shared/views/InstallerDialog.tsx`: the module name and
//! step in the header, the step's groups as radio buttons or checkboxes on
//! the left, the image and description of the option under the pointer on the
//! right, and Previous / progress / Next (or Finish) at the bottom. The engine
//! holds the dialog's state (`vortex_core::installer_dialog`); this draws it.

use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::radio::Radio;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::install::fomod::{FomodView, GroupView, OptionView};
use vortex_core::installer_dialog::InstallerDialog;

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::scrim;
use crate::theme::palette;

/// The option under the pointer, for the description panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hovered {
    mod_name: String,
    step: usize,
    group: usize,
    option: usize,
}

/// Upstream's `.zoom-backdrop` with the `.zoomed-image` (at most 90% of the
/// window); a click closes it (upstream: on the image only).
fn render_zoomed(image: std::path::PathBuf, cx: &mut Context<MainView>) -> impl IntoElement {
    div()
        .id("fomod-image-zoomed")
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(hsla(0., 0., 0., 0.5))
        .occlude()
        .cursor_pointer()
        .nav_layer()
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.fomod_zoomed = None;
            cx.notify();
        }))
        .child(img(image).w(relative(0.9)).h(relative(0.9)).object_fit(ObjectFit::Contain))
}

impl MainView {
    pub fn render_installer_dialog(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let Some(InstallerDialog { mod_name, view }) = self.engine.snapshot().installer_dialog.clone() else {
            return div().into_any_element();
        };
        let title = if view.module_name.is_empty() { t("FOMOD Installer") } else { view.module_name.clone() };
        let shown = self.described(&mod_name, &view);
        let (image, description) = match shown {
            Some(option) => (option.image.clone(), option.description.clone()),
            None => (view.module_image.clone(), String::new()),
        };

        let groups: Vec<AnyElement> =
            view.groups.iter().enumerate().map(|(g, group)| self.render_group(&mod_name, view.step, g, group, cx)).collect();
        let dialog = div()
            .id("fomod-installer-dialog")
            .w(px(980.))
            .h(px(680.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(p.panel)
            .border_1()
            .border_color(p.stroke_weak)
            .shadow_xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            // Header: module name, step, close (cancels like upstream's).
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_3()
                    .px_6()
                    .pt_5()
                    .pb_3()
                    .border_b_1()
                    .border_color(p.stroke_weak)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(title))
                            .child(div().text_size(px(13.)).text_color(p.text_subdued).child(view.step_name.clone())),
                    )
                    .child(
                        nav::icon_button("fomod-cancel", 24.)
                            .ghost()
                            .small()
                            .icon(IconName::Close)
                            .tooltip(t("Cancel"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.engine.dialog_cancel();
                                cx.notify();
                            })),
                    ),
            )
            // Body: options left, image and description right.
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(
                        div()
                            .id("fomod-groups")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll().nav_scroll()
                            .nav_start()
                            .px_6()
                            .py_4()
                            .flex()
                            .flex_col()
                            .gap_5()
                            .children(groups),
                    )
                    .child(
                        div()
                            .w(px(420.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_4()
                            .border_l_1()
                            .border_color(p.stroke_weak)
                            .bg(p.panel_dark)
                            .when_some(image.clone(), |d, image| {
                                // Click to enlarge, like upstream's `ZoomableImage`.
                                let zoom = image.clone();
                                d.child(
                                    div()
                                        .id("fomod-image")
                                        .h(px(280.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                            this.fomod_zoomed = Some(zoom.clone());
                                            cx.notify();
                                        }))
                                        .child(img(image).max_w_full().max_h_full()),
                                )
                            })
                            .child(
                                div()
                                    .id("fomod-description")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll().nav_scroll()
                                    .text_size(px(13.))
                                    .text_color(p.text_moderate)
                                    .children(description.lines().map(|line| div().min_h(px(8.)).child(line.to_string())).collect::<Vec<_>>()),
                            ),
                    ),
            )
            .child(self.render_dialog_footer(&view, cx));
        // The enlarged image, while it is still the one shown.
        if self.fomod_zoomed.is_some() && self.fomod_zoomed != image {
            self.fomod_zoomed = None;
        }
        div()
            .absolute()
            .inset_0()
            .child(scrim("fomod-installer-scrim", dialog))
            .when_some(self.fomod_zoomed.clone(), |d, zoomed| d.child(render_zoomed(zoomed, cx)))
            .into_any_element()
    }

    /// The option whose description shows: the one under the pointer, else
    /// (like upstream) the first selected option of the first group.
    fn described<'v>(&self, mod_name: &str, view: &'v FomodView) -> Option<&'v OptionView> {
        let hovered = self
            .fomod_hovered
            .as_ref()
            .filter(|h| h.mod_name == mod_name && h.step == view.step)
            .and_then(|h| view.groups.get(h.group)?.options.get(h.option));
        hovered.or_else(|| view.groups.first()?.options.iter().find(|o| o.selected))
    }

    fn render_group(&self, mod_name: &str, step: usize, g: usize, group: &GroupView, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let radio = group.pick.is_radio();
        let mut rows: Vec<AnyElement> = Vec::new();
        if group.pick == vortex_core::install::fomod::Pick::AtMostOne {
            let none = group.options.iter().all(|o| !o.selected);
            let locked = group.options.iter().any(|o| o.locked && o.selected);
            rows.push(
                nav::control(Radio::new(SharedString::from(format!("fomod-{step}-{g}-none")))
                    .label(t("None"))
                    .checked(none)
                    .disabled(locked)
                    .on_click(cx.listener(move |this, _: &bool, _, cx| {
                        this.engine.dialog_select_none(g);
                        cx.notify();
                    })))
                    .into_any_element(),
            );
        }
        for (o, option) in group.options.iter().enumerate() {
            let label = if option.preset { tr("{{name}} (Preset)", &[("name", option.name.to_string())]) } else { option.name.clone() };
            let id = SharedString::from(format!("fomod-{step}-{g}-{o}"));
            let click = cx.listener(move |this, _: &bool, _, cx| {
                this.engine.dialog_select(g, o);
                cx.notify();
            });
            let control = if radio {
                nav::control(Radio::new(id.clone()).label(label).checked(option.selected).disabled(option.locked).on_click(click)).into_any_element()
            } else {
                nav::control(Checkbox::new(id.clone()).label(label).checked(option.selected).disabled(option.locked).on_click(click)).into_any_element()
            };
            let hovered = Hovered { mod_name: mod_name.to_string(), step, group: g, option: o };
            rows.push(
                div()
                    .id(SharedString::from(format!("{id}-row")))
                    .on_hover(cx.listener(move |this, inside: &bool, _, cx| {
                        if *inside && this.fomod_hovered.as_ref() != Some(&hovered) {
                            this.fomod_hovered = Some(hovered.clone());
                            cx.notify();
                        }
                    }))
                    .when(option.unusable, |d| d.opacity(0.6))
                    .child(control)
                    .into_any_element(),
            );
        }
        let name = if group.name.is_empty() { t("<Missing group name>") } else { group.name.clone() };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_size(px(14.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(name)
                    .when_some(group.problem, |d, problem| d.child(div().text_color(p.danger).child(format!("({problem})")))),
            )
            .child(div().flex().flex_col().gap_2().pl_1().children(rows))
            .into_any_element()
    }

    fn render_dialog_footer(&self, view: &FomodView, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let progress = if view.last == 0 { 1.0 } else { view.step as f32 / view.last as f32 };
        let next_label = match &view.next {
            Some(name) if !name.is_empty() => name.clone(),
            Some(_) => t("Next"),
            None => t("Finish"),
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_4()
            .px_6()
            .py_4()
            .border_t_1()
            .border_color(p.stroke_weak)
            .child(div().w(px(220.)).flex().flex_row().when_some(view.previous.clone(), |d, previous| {
                let label = if previous.is_empty() { t("Previous") } else { previous };
                d.child(nav::button("fomod-previous").ghost().label(label).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.engine.dialog_back();
                        cx.notify();
                    },
                )))
            }))
            .child(
                div().flex_1().h(px(6.)).rounded(px(3.)).bg(p.surface_high).child(
                    div().h_full().rounded(px(3.)).bg(p.legacy_orange).w(relative(progress)),
                ),
            )
            .child(
                div().w(px(220.)).flex().flex_row().justify_end().child(
                    nav::button("fomod-next")
                        .primary()
                        .label(next_label)
                        .disabled(!view.can_continue())
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.engine.dialog_next();
                            cx.notify();
                        })),
                ),
            )
    }
}
