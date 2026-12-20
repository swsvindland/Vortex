//! The engine's questions ([`vortex_core::question::Question`]) as upstream's
//! `Dialog`: title, text, bold message lines, radio choices with their
//! descriptions, checkboxes, a text field and buttons, the last one the
//! default. Escape answers with the first button (upstream's Cancel).

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::radio::Radio;
use gpui_kit::component::Disableable as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::question::Question;

use crate::app::MainView;
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::scrim;
use crate::theme::palette;

impl MainView {
    pub(crate) fn render_question(&mut self, q: Question, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        // A new question with a text field: start from its default value.
        if let Some((_, value)) = &q.input
            && self.question_input_for != Some(q.id)
        {
            self.question_input_for = Some(q.id);
            let value = value.clone();
            self.question_input.update(cx, |s, cx| s.set_value(value, window, cx));
        }
        let id = q.id;
        let paragraphs: Vec<String> = q.text.split("\n\n").filter(|t| !t.trim().is_empty()).map(String::from).collect();
        let after: Vec<String> = q.after.split("\n\n").filter(|t| !t.trim().is_empty()).map(String::from).collect();
        let last = q.buttons.len().saturating_sub(1);

        let dialog = div()
            .id("question-dialog")
            .w(px(600.))
            .max_h(relative(0.9))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .bg(p.panel)
            .border_1()
            .border_color(p.stroke_weak)
            .shadow_xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px_6()
                    .pt_6()
                    .pb_3()
                    .text_size(px(18.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(q.title.clone()),
            )
            .child(
                div()
                    .id("question-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll().nav_scroll()
                    .px_6()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .text_size(px(14.))
                    .children(paragraphs.into_iter().map(|t| div().text_color(p.text_moderate).child(t)))
                    .when(!q.message.is_empty(), |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .p_3()
                                .rounded(px(4.))
                                .bg(p.surface_low)
                                .children(q.message.iter().map(|l| div().font_weight(FontWeight::SEMIBOLD).child(l.clone()))),
                        )
                    })
                    .children(after.into_iter().map(|t| div().text_color(p.text_moderate).child(t)))
                    .children(q.choices.iter().map(|c| {
                        let choice = c.id.clone();
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                nav::control(Radio::new(SharedString::from(format!("question-{id}-{}", c.id)))
                                    .label(c.text.clone())
                                    .checked(q.selected.as_deref() == Some(c.id.as_str()))
                                    .on_click(cx.listener(move |this, _: &bool, _, cx| {
                                        this.engine.question_select(id, &choice);
                                        cx.notify();
                                    }))),
                            )
                            .when_some(c.sub_text.clone(), |d, t| d.child(div().pl_6().text_size(px(12.)).text_color(p.text_subdued).child(t)))
                    }))
                    .children(q.checkboxes.iter().map(|c| {
                        let checkbox = c.id.clone();
                        nav::control(Checkbox::new(SharedString::from(format!("question-{id}-{}", c.id)))
                            .label(c.text.clone())
                            .checked(c.value)
                            .on_click(cx.listener(move |this, _: &bool, _, cx| {
                                this.engine.question_toggle(id, &checkbox);
                                cx.notify();
                            })))
                    }))
                    .when_some(q.input.clone(), |d, (label, _)| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(div().text_size(px(12.)).text_color(p.text_subdued).child(label))
                                .child(nav::text_field(Input::new(&self.question_input))),
                        )
                    }),
            )
            .child(
                div().flex().flex_row().justify_end().gap_2().px_6().pt_4().pb_6().children(q.buttons.iter().enumerate().map(|(i, b)| {
                    let button = b.clone();
                    nav::button(SharedString::from(format!("question-{id}-button-{i}")))
                        .label(b.clone())
                        .map(|btn| if i == last { btn.primary() } else { btn.ghost() })
                        .disabled(!q.enabled(b))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.answer_question(id, &button);
                            cx.notify();
                        }))
                })),
            );
        scrim("question-scrim", dialog)
    }
}
