//! FOMOD installer (XmlScript `fomod/ModuleConfig.xml`) with replay of the
//! choices a collection recorded.
//!
//! Upstream Vortex hands FOMODs to the external C# engine
//! `@nexusmods/fomod-installer-native` (derived from Nexus Mod Manager's
//! XmlScript implementation) via `installer_fomod_native/installer.ts`; the
//! choice format (`IChoiceType`) and how it is recorded from the dialog
//! (`getChoicesFromState`) live in `installer_fomod_shared/`. Collections pass
//! those choices plus `unattended` through `mod_management/InstallManager.ts`.
//! This module re-implements the engine:
//!
//! * [`decode`] and [`script`] read ModuleConfig.xml leniently: UTF-8 or
//!   UTF-16 LE/BE with or without BOM, wrong `encoding` declarations,
//!   case-insensitive names, `\` or `/` separators, schema 1.0 to 5.0.
//! * [`engine`] walks the install steps like the C# engine: step visibility,
//!   plugin types, group constraints, condition flags, conditional file
//!   installs, priorities, and folder expansion against the archive's files.
//! * Recorded choices are matched by step → group → plugin name, with the
//!   plugin's recorded index as fallback. The choices actually used are
//!   returned as the `installerChoices` attribute, as upstream does.
//! * [`validate`] finds what upstream's schema validation rejects, for its
//!   "Invalid fomod" dialog (Cancel, or Ignore and install anyway).
//! * [`dialog`] is the installer dialog's model. Like upstream, the dialog
//!   shows unless the install is unattended *and* has recorded choices (a
//!   collection mod without choices asks too); recorded choices preselect.

mod decode;
mod dialog;
mod engine;
mod script;
#[cfg(test)]
mod tests;
mod validate;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};

use super::{Cancelled, FomodChoices, InstallContext, Installer, Instruction, Question, QuestionKind, Supported, paths};
pub use dialog::{Advance, FomodDialog, FomodView, GroupView, OptionView, Pick};
use engine::{ArchiveIndex, FileProbe};
use script::ModuleConfig;

/// Path of the script relative to the FOMOD root (compared case-insensitively).
const MODULE_CONFIG: &str = "fomod/moduleconfig.xml";

pub struct FomodInstaller;

impl FomodInstaller {
    // Returns the trait object because that is what `pipeline.rs` collects.
    #[allow(clippy::new_ret_no_self)]
    pub fn new() -> Arc<dyn Installer> {
        Arc::new(FomodInstaller)
    }
}

impl Installer for FomodInstaller {
    fn id(&self) -> &str {
        "fomod"
    }

    fn priority(&self) -> i32 {
        10
    }

    fn test(&self, files: &[String], _ctx: &InstallContext) -> Result<Supported> {
        let Some(location) = Location::find(files) else {
            return Ok(Supported::no());
        };
        let fomod_dir = &location.config[..location.config.len() - "moduleconfig.xml".len()];
        let required_files =
            files.iter().filter(|f| !paths::is_dir(f) && strip_prefix_ci(f, fomod_dir).is_some()).cloned().collect();
        Ok(Supported { supported: true, required_files })
    }

    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let location = Location::find(files).context("the archive has no fomod/ModuleConfig.xml")?;
        let config_path = ctx.extracted.join(location.config.split('/').collect::<PathBuf>());
        let bytes = fs::read(&config_path).with_context(|| format!("reading {}", config_path.display()))?;
        if let Some(problem) = validate::problem(&bytes) {
            tracing::warn!(mod_name = ctx.mod_name, "{} failed validation: {problem}", location.config);
            // Upstream rejects with the validation error unless the user
            // ignores it. With no one to ask, the lenient parser installs it.
            if let Some(prompt) = ctx.prompt
                && invalid_fomod(&problem).ask(prompt, ctx.mod_name).as_deref() != Some("Ignore")
            {
                anyhow::bail!("{problem}");
            }
        }
        let config = ModuleConfig::parse(&bytes).with_context(|| format!("invalid {}", location.config))?;
        tracing::debug!(module = %config.module_name, root = location.root, "installing FOMOD");

        // Upstream only accepts choices of type "fomod"; tolerate a missing type.
        let preset = ctx.choices.filter(|c| c.kind.is_empty() || c.kind.eq_ignore_ascii_case("fomod"));
        let ask = ctx.prompt.filter(|_| !(ctx.unattended && preset.is_some()));
        let config = Arc::new(config);
        let answered = match ask {
            Some(prompt) => {
                // Upstream `awaitNextPhaseDeployment`: a collection deploys
                // what it installed so far before asking.
                prompt.before_dialog();
                let root = location.root.split('/').fold(ctx.extracted.to_path_buf(), |p, part| p.join(part));
                match FomodDialog::new(config.clone(), root, ctx.game_dir.to_path_buf(), preset.cloned()) {
                    Some(dialog) => Some(prompt.ask(ctx.mod_name, dialog).ok_or(Cancelled)?),
                    // No step to show.
                    None => None,
                }
            }
            None => None,
        };
        let probe = FileProbe::new(ctx.game_dir);
        let mut decision = engine::run(&config, answered.as_ref().or(preset), &probe);
        let archive = ArchiveIndex::new(files, location.root);
        let mut instructions = engine::plan(&decision.files, &archive, &mut decision.warnings);

        for message in decision.warnings {
            tracing::warn!(module = %config.module_name, "{message}");
            instructions.push(Instruction::Error { message, fatal: false });
        }
        let choices = FomodChoices { kind: "fomod".to_string(), options: decision.choices };
        instructions.push(Instruction::Attribute {
            key: "installerChoices".to_string(),
            value: serde_json::to_value(choices)?,
        });
        Ok(instructions)
    }
}

/// One option of [`pick_dialog`].
pub(super) struct PickOption {
    pub name: String,
    pub description: String,
    /// A file of the archive.
    pub image: Option<String>,
}

/// The installer dialog with one list, for an installer without a
/// ModuleConfig.xml (a C# script's `Select`): any number of `options`, or one.
/// Its choices have one step with one group.
pub(super) fn pick_dialog(mod_name: &str, title: &str, options: Vec<PickOption>, many: bool, extracted: &Path) -> FomodDialog {
    let plugins = options.into_iter().map(|o| script::Plugin {
        name: o.name,
        description: o.description,
        image: o.image,
        files: Vec::new(),
        flags: Vec::new(),
        type_descriptor: script::TypeDescriptor::Fixed(script::PluginType::Optional),
    });
    let group = script::Group {
        name: if title.trim().is_empty() { mod_name } else { title }.to_string(),
        kind: if many { script::GroupType::Any } else { script::GroupType::ExactlyOne },
        plugins: plugins.collect(),
    };
    let step = script::Step { name: String::new(), visible: script::Condition::default(), groups: vec![group] };
    let config = ModuleConfig {
        module_name: mod_name.to_string(),
        module_image: None,
        module_dependencies: script::Condition::default(),
        required_files: Vec::new(),
        steps: vec![step],
        conditional_files: Vec::new(),
    };
    FomodDialog::new(Arc::new(config), extracted.to_path_buf(), PathBuf::new(), None).expect("its step always shows")
}

/// Upstream's "Invalid fomod" dialog (`installer_fomod_native/installer.ts`):
/// Ignore installs anyway, Cancel fails the install with the validation error.
fn invalid_fomod(problem: &str) -> Question {
    Question::new(
        QuestionKind::Error,
        "Invalid fomod",
        "This fomod failed validation. Vortex tends to be stricter validating installers \
         than other tools to ensure mods actually work as expected.\n\
         You can try installing it anyway but we strongly suggest you test if it \
         actually works correctly afterwards - and you should still inform the mod author \
         about this issue.",
        &["Cancel", "Ignore"],
    )
    .with_message(problem)
}

/// Where the FOMOD lives in the archive.
struct Location<'f> {
    /// The `files` entry of ModuleConfig.xml, original casing.
    config: &'f str,
    /// The folder containing `fomod/` (`""` or e.g. `Wrapper/`); script
    /// source paths are relative to it.
    root: &'f str,
}

impl<'f> Location<'f> {
    /// The shallowest `fomod/ModuleConfig.xml`, any casing: at the archive
    /// root or inside wrapper folder(s), like upstream's search for the
    /// `fomod` folder.
    fn find(files: &'f [String]) -> Option<Self> {
        files
            .iter()
            .filter(|f| is_module_config(f))
            .min_by_key(|f| f.matches('/').count())
            .map(|config| Location { config, root: &config[..config.len() - MODULE_CONFIG.len()] })
    }
}

fn is_module_config(path: &str) -> bool {
    let Some(split) = path.len().checked_sub(MODULE_CONFIG.len()) else { return false };
    path.get(split..).is_some_and(|tail| tail.eq_ignore_ascii_case(MODULE_CONFIG))
        && (split == 0 || path.as_bytes()[split - 1] == b'/')
}

/// `path` without `prefix`, compared ASCII-case-insensitively.
fn strip_prefix_ci<'p>(path: &'p str, prefix: &str) -> Option<&'p str> {
    let head = path.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &path[prefix.len()..])
}
