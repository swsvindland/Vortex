//! Questions for the user (upstream `api.showDialog`): a title, text, radio
//! choices, checkboxes, a text field and buttons. The asking task waits for
//! the answer while the UI shows [`Snapshot::question`]; questions asked at
//! the same time show one after the other.
//!
//! [`Snapshot::question`]: crate::engine::Snapshot::question

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::engine::Engine;

/// One radio choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub text: String,
    pub sub_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkbox {
    pub id: String,
    pub text: String,
    pub value: bool,
}

/// What the UI shows. Changes (choice, checkboxes, input) go back through
/// the engine so the dialog survives a redraw.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Question {
    pub id: u64,
    pub title: String,
    pub text: String,
    /// Lines shown under the text in bold (names of mods or archives).
    pub message: Vec<String>,
    /// Text under the message lines.
    pub after: String,
    pub choices: Vec<Choice>,
    /// Id of the selected choice.
    pub selected: Option<String>,
    pub checkboxes: Vec<Checkbox>,
    /// A text field: (label, value).
    pub input: Option<(String, String)>,
    /// Buttons, left to right. The last one is the default.
    pub buttons: Vec<String>,
    /// Buttons that stay disabled until a checkbox is on: (checkbox, buttons).
    pub require_checked: Option<(String, Vec<String>)>,
    /// Buttons that need a non-empty text field.
    pub require_input: Vec<String>,
}

impl Question {
    pub fn new(title: impl Into<String>, text: impl Into<String>, buttons: &[&str]) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            buttons: buttons.iter().map(|b| b.to_string()).collect(),
            ..Default::default()
        }
    }
    pub fn message(mut self, lines: Vec<String>) -> Self {
        self.message = lines;
        self
    }
    pub fn after(mut self, text: impl Into<String>) -> Self {
        self.after = text.into();
        self
    }
    pub fn choice(mut self, id: &str, text: &str, sub_text: Option<&str>) -> Self {
        if self.selected.is_none() {
            self.selected = Some(id.to_string());
        }
        self.choices.push(Choice { id: id.into(), text: text.into(), sub_text: sub_text.map(String::from) });
        self
    }
    pub fn checkbox(mut self, id: &str, text: &str, value: bool) -> Self {
        self.checkboxes.push(Checkbox { id: id.into(), text: text.into(), value });
        self
    }
    pub fn input(mut self, label: &str, value: &str) -> Self {
        self.input = Some((label.into(), value.into()));
        self
    }
    pub fn require_checked(mut self, id: &str, buttons: &[&str]) -> Self {
        self.require_checked = Some((id.into(), buttons.iter().map(|b| b.to_string()).collect()));
        self
    }
    pub fn require_input(mut self, button: &str) -> Self {
        self.require_input.push(button.into());
        self
    }
    /// Whether `button` can be clicked now.
    pub fn enabled(&self, button: &str) -> bool {
        let checked = match &self.require_checked {
            Some((id, buttons)) if buttons.iter().any(|b| b == button) => {
                self.checkboxes.iter().any(|c| &c.id == id && c.value)
            }
            _ => true,
        };
        let typed = !self.require_input.iter().any(|b| b == button)
            || self.input.as_ref().is_some_and(|(_, v)| !v.trim().is_empty());
        checked && typed
    }
}

/// The answer: the button clicked (the first one, usually "Cancel", when the
/// dialog is closed) and the state of everything in it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Answer {
    pub button: String,
    pub choice: Option<String>,
    pub checked: BTreeMap<String, bool>,
    pub input: Option<String>,
}

impl Answer {
    pub fn is(&self, button: &str) -> bool {
        self.button == button
    }
    pub fn checked(&self, id: &str) -> bool {
        self.checked.get(id).copied().unwrap_or(false)
    }
}

pub(crate) struct Pending {
    question: Question,
    reply: tokio::sync::oneshot::Sender<Answer>,
}

/// The question on screen and those waiting.
#[derive(Default)]
pub(crate) struct Questions {
    queue: VecDeque<Pending>,
    next_id: u64,
}

impl Engine {
    /// Ask and wait for the answer. A question nobody answers (the app is
    /// closing) answers with its first button.
    pub async fn ask(self: &Arc<Self>, mut question: Question) -> Answer {
        let cancel = question.buttons.first().cloned().unwrap_or_default();
        let (reply, answer) = tokio::sync::oneshot::channel();
        {
            let mut q = self.questions.lock();
            q.next_id += 1;
            question.id = q.next_id;
            q.queue.push_back(Pending { question, reply });
        }
        self.publish_question();
        answer.await.unwrap_or(Answer { button: cancel, ..Default::default() })
    }

    /// A click on a button of the question on screen.
    pub fn answer_question(&self, id: u64, button: &str) {
        let done = {
            let mut q = self.questions.lock();
            match q.queue.front() {
                Some(p) if p.question.id == id && p.question.enabled(button) => q.queue.pop_front(),
                _ => None,
            }
        };
        if let Some(p) = done {
            let qn = p.question;
            let _ = p.reply.send(Answer {
                button: button.to_string(),
                choice: qn.selected.clone(),
                checked: qn.checkboxes.iter().map(|c| (c.id.clone(), c.value)).collect(),
                input: qn.input.map(|(_, v)| v),
            });
        }
        self.publish_question();
    }

    /// Closing the dialog answers with its first button (upstream: Cancel).
    pub fn dismiss_question(&self, id: u64) {
        let first = self.snapshot().question.as_ref().filter(|q| q.id == id).and_then(|q| q.buttons.first().cloned());
        if let Some(b) = first {
            self.answer_question(id, &b);
        }
    }

    pub fn question_select(&self, id: u64, choice: &str) {
        self.with_question(id, |q| q.selected = Some(choice.to_string()));
    }

    pub fn question_toggle(&self, id: u64, checkbox: &str) {
        self.with_question(id, |q| {
            if let Some(c) = q.checkboxes.iter_mut().find(|c| c.id == checkbox) {
                c.value = !c.value;
            }
        });
    }

    pub fn question_input(&self, id: u64, value: &str) {
        self.with_question(id, |q| {
            if let Some((_, v)) = q.input.as_mut() {
                *v = value.to_string();
            }
        });
    }

    fn with_question(&self, id: u64, change: impl FnOnce(&mut Question)) {
        {
            let mut q = self.questions.lock();
            match q.queue.front_mut() {
                Some(p) if p.question.id == id => change(&mut p.question),
                _ => return,
            }
        }
        self.publish_question();
    }

    fn publish_question(&self) {
        let shown = {
            let mut q = self.questions.lock();
            // A question whose asker is gone (its task ended) is skipped.
            while q.queue.front().is_some_and(|p| p.reply.is_closed()) {
                q.queue.pop_front();
            }
            q.queue.front().map(|p| p.question.clone())
        };
        self.mutate(|s| s.question = shown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_wait_for_their_conditions() {
        let mut q = Question::new("Update this mod?", "…", &["Cancel", "Update anyway"])
            .checkbox("ack", "I understand", false)
            .require_checked("ack", &["Update anyway"]);
        assert!(q.enabled("Cancel"));
        assert!(!q.enabled("Update anyway"));
        q.checkboxes[0].value = true;
        assert!(q.enabled("Update anyway"));

        let mut q = Question::new("Enter download URL", "", &["Cancel", "Download"]).input("URL", "").require_input("Download");
        assert!(!q.enabled("Download"));
        q.input.as_mut().unwrap().1 = "https://example.com/a.zip".into();
        assert!(q.enabled("Download"));
    }
}
