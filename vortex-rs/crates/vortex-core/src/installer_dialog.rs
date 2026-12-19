//! The FOMOD installer dialog between an install and the UI (upstream keeps
//! it in `session.fomod.installer.dialog`). The install waits on its own
//! thread while the UI shows [`Snapshot::installer_dialog`] and calls the
//! methods here; one dialog shows at a time, others wait their turn.
//!
//! The questions installers ask on the way (upstream `api.showDialog`: the
//! "Unsafe Mod Detected" warning, the dll confirmation, Cyberpunk's
//! prompts) go the same way through [`Snapshot::install_question`] and
//! take turns with the FOMOD dialog.
//!
//! [`Snapshot::installer_dialog`]: crate::engine::Snapshot::installer_dialog
//! [`Snapshot::install_question`]: crate::engine::Snapshot::install_question

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc;

use crate::engine::Engine;
use crate::install::fomod::{Advance, FomodDialog, FomodView};
use crate::install::{FomodChoices, FomodPrompt, Question};

/// What the UI shows.
#[derive(Debug, Clone, PartialEq)]
pub struct InstallerDialog {
    /// The mod being installed.
    pub mod_name: String,
    pub view: FomodView,
}

/// A question waiting for the user.
#[derive(Debug, Clone, PartialEq)]
pub struct InstallQuestion {
    /// The mod being installed.
    pub mod_name: String,
    pub question: Question,
}

/// The dialog on screen and where its answer goes.
pub(crate) struct ActiveDialog {
    mod_name: String,
    dialog: FomodDialog,
    reply: mpsc::Sender<Option<FomodChoices>>,
}

/// The question on screen and where its answer goes.
pub(crate) struct ActiveQuestion {
    /// The button clicked and the text typed (empty without a text field).
    reply: mpsc::Sender<Option<(usize, String)>>,
}

struct Prompt {
    engine: Arc<Engine>,
    /// Runs before the FOMOD dialog shows (a collection's deploy).
    before_dialog: Option<Box<dyn Fn() + Send + Sync>>,
}

impl FomodPrompt for Prompt {
    fn ask(&self, mod_name: &str, dialog: FomodDialog) -> Option<FomodChoices> {
        let engine = &self.engine;
        let _turn = engine.dialog_turn.lock();
        let (reply, answer) = mpsc::channel();
        let active = ActiveDialog { mod_name: mod_name.to_string(), dialog, reply };
        engine.publish_dialog(Some(&active));
        *engine.dialog.lock() = Some(active);
        // A dropped sender (the dialog was replaced or the app is closing) cancels.
        answer.recv().ok().flatten()
    }

    fn question(&self, mod_name: &str, question: Question) -> Option<usize> {
        ask_question(&self.engine, mod_name, question).map(|(index, _)| index)
    }

    fn question_with_input(&self, mod_name: &str, question: Question) -> Option<(usize, String)> {
        ask_question(&self.engine, mod_name, question)
    }

    fn before_dialog(&self) {
        if let Some(hook) = &self.before_dialog {
            hook();
        }
    }

    fn flag(&self, key: &str) -> bool {
        self.engine.snapshot().settings.installer_flags.get(key).copied().unwrap_or(false)
    }

    fn set_flag(&self, key: &str, value: bool) {
        let key = key.to_string();
        if let Err(e) = self.engine.update_settings(|s| {
            s.installer_flags.insert(key, value);
        }) {
            tracing::warn!("could not save the setting: {e:#}");
        }
    }
}

fn ask_question(engine: &Engine, mod_name: &str, question: Question) -> Option<(usize, String)> {
    let _turn = engine.dialog_turn.lock();
    let (reply, answer) = mpsc::channel();
    let shown = InstallQuestion { mod_name: mod_name.to_string(), question };
    tracing::info!(mod_name, title = shown.question.title, "asking");
    *engine.question.lock() = Some(ActiveQuestion { reply });
    engine.mutate(|s| s.install_question = Some(shown));
    let answer = answer.recv().ok().flatten();
    // Only the button: the text may be a password.
    tracing::info!(mod_name, answer = ?answer.as_ref().map(|(index, _)| index), "answered");
    answer
}

impl Engine {
    /// For installs the user can answer: shows the FOMOD dialog when needed.
    pub(crate) fn fomod_prompt(self: &Arc<Self>) -> Arc<dyn FomodPrompt> {
        Arc::new(Prompt { engine: self.clone(), before_dialog: None })
    }

    /// The prompt for an install, or `None` when no window is there to
    /// answer (the CLI, tests): installers then take their unattended defaults.
    pub(crate) fn install_prompt(self: &Arc<Self>) -> Option<Arc<dyn FomodPrompt>> {
        self.interactive.load(Ordering::Relaxed).then(|| self.fomod_prompt())
    }

    /// [`Engine::install_prompt`] that runs `before_dialog` before a FOMOD
    /// dialog shows (a collection install's `awaitNextPhaseDeployment`).
    pub(crate) fn install_prompt_with(
        self: &Arc<Self>,
        before_dialog: impl Fn() + Send + Sync + 'static,
    ) -> Option<Arc<dyn FomodPrompt>> {
        let prompt: Arc<dyn FomodPrompt> = Arc::new(Prompt { engine: self.clone(), before_dialog: Some(Box::new(before_dialog)) });
        self.interactive.load(Ordering::Relaxed).then_some(prompt)
    }

    /// A window is there to answer installers' questions and the external
    /// changes dialog (the app sets this; the CLI doesn't, so it never waits
    /// for an answer).
    pub fn set_interactive(&self, interactive: bool) {
        self.interactive.store(interactive, Ordering::Relaxed);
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

    /// The question's button `index` was clicked.
    pub fn answer_install_question(&self, index: usize) {
        self.answer_install_question_with(index, String::new());
    }

    /// The question's button `index` was clicked with `text` in its text
    /// field ([`Question::input`]: a password, so never logged).
    pub fn answer_install_question_with(&self, index: usize, text: String) {
        if let Some(active) = self.question.lock().take() {
            self.mutate(|s| s.install_question = None);
            let _ = active.reply.send(Some((index, text)));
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

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::install::QuestionKind;

    /// An engine on a scratch data folder and a fake game folder.
    fn engine() -> (tempfile::TempDir, Arc<Engine>) {
        let tmp = tempfile::tempdir().unwrap();
        let (root, game_dir) = (tmp.path().join("data"), tmp.path().join("game"));
        std::fs::create_dir_all(game_dir.join("bin/x64")).unwrap();
        std::fs::write(game_dir.join("bin/x64/Cyberpunk2077.exe"), b"").unwrap();
        let paths = crate::state::AppPaths { root: root.clone() };
        let mut settings =
            crate::state::Settings { active_game: Some("cyberpunk2077".into()), ..Default::default() };
        settings.game_paths.insert("cyberpunk2077".into(), game_dir);
        std::fs::create_dir_all(&root).unwrap();
        settings.save(&paths).unwrap();
        (tmp, Engine::with_paths(paths).unwrap())
    }

    fn wait_for(engine: &Engine, shown: impl Fn(&crate::engine::Snapshot) -> bool) {
        let start = Instant::now();
        while !shown(&engine.snapshot()) {
            assert!(start.elapsed() < Duration::from_secs(10), "the dialog never showed");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn headless_engines_ask_nothing() {
        let (_tmp, engine) = engine();
        assert!(engine.install_prompt().is_none());
        engine.set_interactive(true);
        assert!(engine.install_prompt().is_some());
    }

    #[test]
    fn questions_wait_for_the_answer() {
        let (_tmp, engine) = engine();
        let prompt = engine.fomod_prompt();
        let asking = std::thread::spawn(move || {
            Question::new(QuestionKind::Question, "Confirm", "Sure?", &["Cancel", "Continue"]).ask(prompt.as_ref(), "Mod")
        });
        wait_for(&engine, |s| s.install_question.is_some());
        let shown = engine.snapshot().install_question.clone().unwrap();
        assert_eq!((shown.mod_name.as_str(), shown.question.title.as_str()), ("Mod", "Confirm"));
        engine.answer_install_question(1);
        assert_eq!(asking.join().unwrap().as_deref(), Some("Continue"));
        assert!(engine.snapshot().install_question.is_none());
    }

    #[test]
    fn questions_return_the_text_typed() {
        let (_tmp, engine) = engine();
        let prompt = engine.fomod_prompt();
        let asking = std::thread::spawn(move || {
            Question::new(QuestionKind::Info, "Password Protected", "", &["Cancel", "Continue"])
                .password_input("A password is required to extract this archive")
                .ask_input(prompt.as_ref(), "Mod")
        });
        wait_for(&engine, |s| s.install_question.is_some());
        let shown = engine.snapshot().install_question.clone().unwrap();
        assert!(shown.question.input.as_ref().is_some_and(|i| i.password));
        engine.answer_install_question_with(1, "SECRET".into());
        assert_eq!(asking.join().unwrap(), Some(("Continue".to_string(), "SECRET".to_string())));
    }

    #[test]
    fn flags_are_settings() {
        let (_tmp, engine) = engine();
        let prompt = engine.fomod_prompt();
        assert!(!prompt.flag("v2077_feature_redmod_fallback_install_anyways"));
        prompt.set_flag("v2077_feature_redmod_fallback_install_anyways", true);
        assert!(prompt.flag("v2077_feature_redmod_fallback_install_anyways"));
    }
}
