//! Mod installation (port of `mod_management/InstallManager.ts` + installer API).
//!
//! An installer looks at the list of files in an extracted archive and returns
//! [`Instruction`]s describing how to build the mod's staging folder. The
//! pipeline then applies those instructions.
//!
//! Path conventions used everywhere in this module:
//! * relative paths use `/` separators on every platform;
//! * the `files` list passed to installers contains every file AND every
//!   directory of the archive; directories end with `/`;
//! * paths keep the archive's original casing.

pub mod csharp;
pub mod fomod;
pub mod nested_fomod;
pub mod overrides;
pub mod pipeline;
pub mod replicate;

use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// One step of building a mod's staging folder (upstream `IInstruction`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Instruction {
    /// Copy `source` (relative to the extraction folder) to `destination`
    /// (relative to the mod's staging folder). Upstream `type: "copy"`.
    Copy { source: String, destination: String },
    /// Create an (empty) directory in staging. Upstream `type: "mkdir"`.
    MkDir { destination: String },
    /// Write a file with the given contents into staging. Upstream `type: "generatefile"`.
    GenerateFile { destination: String, data: Vec<u8> },
    /// Set the mod type (decides the deployment target). Upstream `type: "setmodtype"`.
    SetModType(String),
    /// Store an attribute on the mod. Upstream `type: "attribute"`.
    Attribute { key: String, value: serde_json::Value },
    /// Upstream `type: "error"`; `fatal` maps to `value: "fatal"`.
    Error { message: String, fatal: bool },
    /// An INI setting (upstream `type: "iniedit"`): written into a
    /// `From Installer [<ini>].ini` tweak of the mod, turned on.
    IniEdit { destination: String, section: String, key: String, value: String },
    /// Install the archive at `path` (relative to the extraction folder)
    /// into the same mod, with its own installer (upstream `type:
    /// "submodule"`, from `installer_nested_fomod`). `key` names it.
    Submodule { key: String, path: String },
}

/// FOMOD choices recorded in a collection (upstream `IChoiceType`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FomodChoices {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub options: Vec<FomodStepChoice>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FomodStepChoice {
    pub name: String,
    #[serde(default)]
    pub groups: Vec<FomodGroupChoice>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FomodGroupChoice {
    pub name: String,
    #[serde(default)]
    pub choices: Vec<FomodPluginChoice>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FomodPluginChoice {
    pub name: String,
    #[serde(default)]
    pub idx: i64,
}

/// Everything an installer may need besides the file list.
pub struct InstallContext<'a> {
    /// Vortex game id, e.g. `cyberpunk2077`.
    pub game_id: &'a str,
    /// Root of the game installation.
    pub game_dir: &'a Path,
    /// Folder the archive was extracted into (`files` are relative to it).
    pub extracted: &'a Path,
    /// Archive file name (no directory), useful for naming / heuristics.
    pub archive_name: &'a str,
    /// Display name of the mod being installed.
    pub mod_name: &'a str,
    /// Preset FOMOD choices (collection installs).
    pub choices: Option<&'a FomodChoices>,
    /// No user is available to answer questions: installers must pick their
    /// documented default instead of prompting. Collection installs are unattended.
    pub unattended: bool,
    /// Shows the FOMOD installer dialog. Without one, FOMODs install with the
    /// recorded choices or the defaults.
    pub prompt: Option<&'a dyn FomodPrompt>,
}

/// Asks the user through the FOMOD installer dialog, and the questions
/// installers ask on the way (upstream `api.showDialog`).
pub trait FomodPrompt: Send + Sync {
    /// Show `dialog` for `mod_name` and wait for the answer: the choices made,
    /// or `None` when the user cancelled.
    fn ask(&self, mod_name: &str, dialog: fomod::FomodDialog) -> Option<FomodChoices>;

    /// Show `question` for `mod_name` and wait: the index of the button
    /// clicked, or `None` when the dialog went away unanswered (the app
    /// closing), which callers treat as their cancel.
    fn question(&self, _mod_name: &str, _question: Question) -> Option<usize> {
        None
    }

    /// [`FomodPrompt::question`] for a question with a text field
    /// ([`Question::input`]): the button clicked and the text typed.
    fn question_with_input(&self, mod_name: &str, question: Question) -> Option<(usize, String)> {
        self.question(mod_name, question).map(|i| (i, String::new()))
    }

    /// Called before the FOMOD dialog shows (upstream `awaitNextPhaseDeployment`):
    /// a collection install deploys what it installed so far, so the
    /// installer's conditions see those files.
    fn before_dialog(&self) {}

    /// The user cancelled meanwhile: the install ends as [`Cancelled`] as
    /// soon as it can.
    fn stopped(&self) -> bool {
        false
    }

    /// A setting an installer keeps between installs (upstream extensions'
    /// own settings, e.g. Cyberpunk's "Don't prompt when reaching the fallback installer").
    fn flag(&self, _key: &str) -> bool {
        false
    }

    fn set_flag(&self, _key: &str, _value: bool) {}
}

/// What a question dialog looks like (upstream `DialogType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestionKind {
    Question,
    Info,
    Error,
}

/// A question an install asks: upstream's `api.showDialog(type, title, content, actions)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    pub kind: QuestionKind,
    pub title: String,
    /// The text: Markdown when [`Question::markdown`] (upstream `md`),
    /// else plain text whose line breaks show (upstream `text` and `bbcode`).
    pub text: String,
    pub markdown: bool,
    /// Details under the text in a box (upstream `message`).
    pub message: Option<String>,
    /// The buttons, left to right (upstream `actions`).
    pub buttons: Vec<String>,
    /// A text field under the text (upstream `content.input`), answered
    /// through [`FomodPrompt::question_with_input`].
    pub input: Option<QuestionInput>,
}

/// A question's text field (upstream `IInput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionInput {
    pub label: String,
    /// Typed characters show as dots (upstream `type: "password"`).
    pub password: bool,
}

impl Question {
    pub fn new(kind: QuestionKind, title: impl Into<String>, text: impl Into<String>, buttons: &[&str]) -> Self {
        Question {
            kind,
            title: title.into(),
            text: text.into(),
            markdown: false,
            message: None,
            buttons: buttons.iter().map(|b| b.to_string()).collect(),
            input: None,
        }
    }

    /// A password field labelled `label`.
    pub fn password_input(mut self, label: impl Into<String>) -> Self {
        self.input = Some(QuestionInput { label: label.into(), password: true });
        self
    }

    /// Ask a question with a text field: the label of the button clicked
    /// and the text typed; `None` as for [`Question::ask`].
    pub fn ask_input(self, prompt: &dyn FomodPrompt, mod_name: &str) -> Option<(String, String)> {
        let buttons = self.buttons.clone();
        prompt
            .question_with_input(mod_name, self)
            .and_then(|(i, text)| buttons.get(i).cloned().map(|b| (b, text)))
    }

    pub fn markdown(mut self) -> Self {
        self.markdown = true;
        self
    }

    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// Ask through `prompt` and return the label of the button clicked;
    /// `None` when there is no one to ask or the dialog went unanswered.
    pub fn ask(self, prompt: &dyn FomodPrompt, mod_name: &str) -> Option<String> {
        let buttons = self.buttons.clone();
        prompt.question(mod_name, self).and_then(|i| buttons.get(i).cloned())
    }
}

/// The user cancelled the install (upstream `UserCanceled`): not reported as an error.
#[derive(Debug, thiserror::Error)]
#[error("installation cancelled")]
pub struct Cancelled;

impl Cancelled {
    /// Does `error` come from a cancelled install?
    pub fn caused(error: &anyhow::Error) -> bool {
        error.chain().any(|cause| cause.is::<Cancelled>())
    }
}

/// The mod attribute with what doesn't work of a mod this copy of the game
/// can only use in part (`games::ModFit::Partly`).
pub const PARTLY_USABLE: &str = "partlyUsable";

/// The copy of the game here can't use the mod (`games::ModFit::Unusable`), so
/// it wasn't installed. Nothing went wrong. Holds the reason.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct NotForThisGame(pub String);

impl NotForThisGame {
    /// The reason, when `error` comes from such a mod.
    pub fn reason(error: &anyhow::Error) -> Option<&str> {
        error.chain().find_map(|cause| cause.downcast_ref::<NotForThisGame>()).map(|e| e.0.as_str())
    }
}

/// Result of an installer's support test (upstream `ISupportedResult`).
#[derive(Debug, Clone, Default)]
pub struct Supported {
    pub supported: bool,
    pub required_files: Vec<String>,
}

impl Supported {
    pub fn yes() -> Self {
        Self { supported: true, required_files: Vec::new() }
    }
    pub fn no() -> Self {
        Self::default()
    }
}

/// An installer (upstream `registerInstaller(id, priority, testSupported, install)`).
/// Lower priority values are tried first.
pub trait Installer: Send + Sync {
    fn id(&self) -> &str;
    fn priority(&self) -> i32;
    fn test(&self, files: &[String], ctx: &InstallContext) -> Result<Supported>;
    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>>;
}

/// Lowercased, `/`-separated helpers shared by installers.
pub mod paths {
    /// Normalize an archive path: `\` → `/`, strip leading `./` and `/`.
    pub fn normalize(p: &str) -> String {
        let s = p.replace('\\', "/");
        let s = s.trim_start_matches("./").trim_start_matches('/');
        s.to_string()
    }

    pub fn is_dir(p: &str) -> bool {
        p.ends_with('/')
    }

    /// File name component (no trailing slash).
    pub fn file_name(p: &str) -> &str {
        p.trim_end_matches('/').rsplit('/').next().unwrap_or(p)
    }

    /// Parent directory with trailing slash, or "" at the root.
    pub fn parent(p: &str) -> &str {
        let t = p.trim_end_matches('/');
        match t.rfind('/') {
            Some(i) => &t[..=i],
            None => "",
        }
    }

    pub fn extension_lower(p: &str) -> String {
        let name = file_name(p);
        match name.rfind('.') {
            Some(i) if i > 0 => name[i + 1..].to_ascii_lowercase(),
            _ => String::new(),
        }
    }

    pub fn join(a: &str, b: &str) -> String {
        if a.is_empty() {
            b.to_string()
        } else if a.ends_with('/') {
            format!("{a}{b}")
        } else {
            format!("{a}/{b}")
        }
    }

    /// Case-insensitive `starts_with` on path prefixes.
    pub fn starts_with_ci(p: &str, prefix: &str) -> bool {
        p.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix))
    }
}

/// The generic fallback installer (upstream `basicInstaller`, priority 100):
/// copies every file as-is.
pub struct FallbackInstaller;

impl Installer for FallbackInstaller {
    fn id(&self) -> &str {
        "fallback"
    }
    fn priority(&self) -> i32 {
        100
    }
    fn test(&self, _files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        Ok(Supported::yes())
    }
    fn install(&self, files: &[String], _ctx: &InstallContext) -> Result<Vec<Instruction>> {
        Ok(files
            .iter()
            .filter(|f| !paths::is_dir(f))
            .map(|f| Instruction::Copy { source: f.clone(), destination: f.clone() })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::paths::starts_with_ci;

    #[test]
    fn prefixes_are_compared_whole_letters_at_a_time() {
        assert!(starts_with_ci("Data/a.esp", "data/") && starts_with_ci("data/", "data/"));
        assert!(!starts_with_ci("data", "data/") && !starts_with_ci("Date/a.esp", "data/"));
        // `é` lies across the fifth byte.
        assert!(!starts_with_ci("abcdé.dds", "data/"));
    }
}
