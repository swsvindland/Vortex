//! The questions an install asks (`vortex_core::install::Question`), drawn
//! like upstream's `views/Dialog.tsx`: the type's icon before the title, the
//! text (plain or Markdown), the message in a box, and the buttons in order
//! at the bottom. Like upstream's, it has no close button: an answer is
//! needed. The install waits for it on its own thread.
//!
//! A question with a text field (the archive password, upstream
//! `queryPassword`) shows it under the text, focused and masked; Enter
//! clicks the last button (upstream's default).

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::install::{Question, QuestionInput, QuestionKind};
use vortex_core::installer_dialog::InstallQuestion;

use crate::app::MainView;
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::scrim;
use crate::theme::palette;
use crate::widgets::icon;

impl MainView {
    pub fn render_install_question(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let Some(InstallQuestion { question, .. }) = self.engine.snapshot().install_question.clone() else {
            return div().into_any_element();
        };
        let Question { kind, title, text, markdown, message, buttons, input } = question;
        if input.is_some() && !self.install_question_focused {
            self.install_question_focused = true;
            self.install_question_input.update(cx, |s, cx| {
                s.set_value("", window, cx);
                s.focus(window, cx);
            });
        }
        let (icon_name, color) = match kind {
            QuestionKind::Question => ("circle-question-mark", p.info),
            QuestionKind::Info => ("info", p.info),
            QuestionKind::Error => ("circle-alert", p.danger),
        };
        let has_text = !text.trim().is_empty();
        let body = if markdown {
            TextView::markdown("install-question-markdown", text).selectable(true).into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .children(text.lines().map(|line| div().min_h(px(8.)).child(line.to_string())).collect::<Vec<_>>())
                .into_any_element()
        };
        let actions: Vec<AnyElement> = buttons
            .into_iter()
            .enumerate()
            .map(|(i, label)| {
                nav::button(SharedString::from(format!("install-question-{i}")))
                    .label(label)
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.answer_install_question(i, window, cx);
                    }))
                    .into_any_element()
            })
            .collect();
        let dialog = div()
            .id("install-question")
            .w(px(if markdown { 760. } else { 600. }))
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
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_6()
                    .pt_5()
                    .pb_3()
                    .child(div().flex_none().text_color(color).child(icon(icon_name).with_size(px(20.))))
                    .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(title)),
            )
            .child(
                div()
                    .id("install-question-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll().nav_scroll()
                    .px_6()
                    .pb_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .text_size(px(14.))
                    .text_color(p.text_moderate)
                    .when(has_text, |d| d.child(body))
                    .when_some(input, |d, QuestionInput { label, .. }| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(label)
                                .child(nav::text_field(Input::new(&self.install_question_input).mask_toggle())),
                        )
                    })
                    .when_some(message, |d, message| {
                        d.child(
                            div()
                                .id("install-question-message")
                                .max_h(px(200.))
                                .overflow_y_scroll().nav_scroll()
                                .p_2()
                                .rounded(px(4.))
                                .bg(p.panel_dark)
                                .border_1()
                                .border_color(p.stroke_weak)
                                .text_size(px(13.))
                                .font_family("Consolas")
                                .children(message.lines().map(|line| div().child(line.to_string())).collect::<Vec<_>>()),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .px_6()
                    .py_4()
                    .border_t_1()
                    .border_color(p.stroke_weak)
                    .children(actions),
            );
        scrim("install-question-scrim", dialog).into_any_element()
    }

    /// Button `index` was clicked: the answer goes with the text typed, and
    /// the field is emptied (it may hold a password).
    pub fn answer_install_question(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.install_question_input.read(cx).value().to_string();
        self.install_question_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.install_question_focused = false;
        self.engine.answer_install_question_with(index, typed);
        cx.notify();
    }

    /// Enter in the text field: the last button, upstream's default.
    pub fn submit_install_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.engine.snapshot().install_question.clone() else { return };
        if shown.question.input.is_some() && !shown.question.buttons.is_empty() {
            self.answer_install_question(shown.question.buttons.len() - 1, window, cx);
        }
    }
}
