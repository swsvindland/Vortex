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

pub mod fomod;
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

/// Asks the user through the FOMOD installer dialog.
pub trait FomodPrompt: Send + Sync {
    /// Show `dialog` for `mod_name` and wait for the answer: the choices made,
    /// or `None` when the user cancelled.
    fn ask(&self, mod_name: &str, dialog: fomod::FomodDialog) -> Option<FomodChoices>;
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
        p.len() >= prefix.len() && p[..prefix.len()].eq_ignore_ascii_case(prefix)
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
