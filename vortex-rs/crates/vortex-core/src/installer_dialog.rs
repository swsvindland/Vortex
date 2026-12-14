//! The FOMOD installer dialog between an install and the UI (upstream keeps
//! it in `session.fomod.installer.dialog`). The install waits on its own
//! thread while the UI shows [`Snapshot::installer_dialog`] and calls the
//! methods here; one dialog shows at a time, others wait their turn.
//!
//! [`Snapshot::installer_dialog`]: crate::engine::Snapshot::installer_dialog

use std::sync::Arc;
use std::sync::mpsc;

use crate::engine::Engine;
use crate::install::fomod::{Advance, FomodDialog, FomodView};
use crate::install::{FomodChoices, FomodPrompt};

/// What the UI shows.
#[derive(Debug, Clone, PartialEq)]
pub struct InstallerDialog {
    /// The mod being installed.
    pub mod_name: String,
    pub view: FomodView,
}

/// The dialog on screen and where its answer goes.
pub(crate) struct ActiveDialog {
    mod_name: String,
    dialog: FomodDialog,
    reply: mpsc::Sender<Option<FomodChoices>>,
}

struct Prompt(Arc<Engine>);

impl FomodPrompt for Prompt {
    fn ask(&self, mod_name: &str, dialog: FomodDialog) -> Option<FomodChoices> {
        let engine = &self.0;
        let _turn = engine.dialog_turn.lock();
        let (reply, answer) = mpsc::channel();
        let active = ActiveDialog { mod_name: mod_name.to_string(), dialog, reply };
        engine.publish_dialog(Some(&active));
        *engine.dialog.lock() = Some(active);
        // A dropped sender (the dialog was replaced or the app is closing) cancels.
        answer.recv().ok().flatten()
    }
}

impl Engine {
    /// For installs the user can answer: shows the FOMOD dialog when needed.
    pub(crate) fn fomod_prompt(self: &Arc<Self>) -> Arc<dyn FomodPrompt> {
        Arc::new(Prompt(self.clone()))
    }

    /// A click on an option of the dialog's current step.
    pub fn dialog_select(&self, group: usize, option: usize) {
        self.with_dialog(|d| d.dialog.select(group, option));
    }

    /// The "None" option of a "select at most one" group.
    pub fn dialog_select_none(&self, group: usize) {
        self.with_dialog(|d| d.dialog.select_none(group));
    }

    pub fn dialog_back(&self) {
        self.with_dialog(|d| d.dialog.back());
    }

    /// Next, or Finish on the last step: the install continues with the choices.
    pub fn dialog_next(&self) {
        let mut slot = self.dialog.lock();
        let Some(active) = slot.as_mut() else { return };
        match active.dialog.advance() {
            Advance::Blocked => {}
            Advance::Moved => self.publish_dialog(Some(active)),
            Advance::Finished => {
                let active = slot.take().expect("checked");
                self.publish_dialog(None);
                let _ = active.reply.send(Some(active.dialog.choices()));
            }
        }
    }

    /// Cancel: the mod is not installed (upstream `UserCanceled`).
    pub fn dialog_cancel(&self) {
        if let Some(active) = self.dialog.lock().take() {
            self.publish_dialog(None);
            let _ = active.reply.send(None);
        }
    }

    fn with_dialog(&self, change: impl FnOnce(&mut ActiveDialog)) {
        let mut slot = self.dialog.lock();
        if let Some(active) = slot.as_mut() {
            change(active);
            self.publish_dialog(Some(active));
        }
    }

    fn publish_dialog(&self, active: Option<&ActiveDialog>) {
        let shown = active.map(|a| InstallerDialog { mod_name: a.mod_name.clone(), view: a.dialog.view() });
        self.mutate(|s| s.installer_dialog = shown);
    }
}
