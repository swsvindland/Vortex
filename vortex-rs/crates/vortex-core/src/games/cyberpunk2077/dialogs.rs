//! Port of `ui.dialogs.ts`: the questions the installers ask, with
//! upstream's text and buttons. They show whenever a window can answer them,
//! collection installs included (upstream asks there too). With no one to
//! ask (the CLI, a dry run) the answer is upstream's default button, "Yes,
//! Install To Staging Anyway".

use super::shared::{Env, InstallDecision, InstallerType};
use crate::install::{Question, QuestionKind};

/// `InstallChoices`, in upstream's button order.
pub(crate) const CANCEL: &str = "No, Cancel Installation";
pub(crate) const PROCEED: &str = "Yes, Install To Staging Anyway";
pub(crate) const PROCEED_AND_REMEMBER: &str = "Yes, Install And Don't Ask Again";

/// `DynamicFeature.REDmodFallbackInstallAnyways`: the setting behind "Don't
/// prompt when reaching the fallback installer" (Settings), set by "Yes,
/// Install And Don't Ask Again" on the fallback question.
pub const FALLBACK_INSTALL_ANYWAYS: &str = "v2077_feature_redmod_fallback_install_anyways";

/// `EXTENSION_URL_NEXUS`, `EXTENSION_NAME_NEXUS`, `EXTENSION_URL_GITHUB`.
const EXTENSION_URL_NEXUS: &str = "https://www.nexusmods.com/site/mods/196";
const EXTENSION_NAME_NEXUS: &str = "Cyberpunk 2077 Vortex Support";
const EXTENSION_URL_GITHUB: &str = "https://github.com/Nexus-Mods/game-cyberpunk2077";

const INSTRUCTIONS_TO_FIX_IN_STAGING: &str = "
    If you want to proceed, I'll install *EVERYTHING* in the mod
    into the Staging folder. You will need to check and possibly
    fix the mod manually before you enable it. (The Staging folder
    is where all installed mods live - they only go into the game
    mod folder when you `enable` the mod.)

    To do so, once the mod is installed, click on the File Manager
    option in the action menu (arrow down next to Remove on the right
    in the mod listing.) Make your changes and just close the Manager.
    ";

fn instructions_to_report_issue() -> String {
    format!(
        "
    Please let the team know if this looks like a valid mod. You can
    reach us at:

    - [{EXTENSION_URL_NEXUS}]({EXTENSION_URL_NEXUS}) (or just search for {EXTENSION_NAME_NEXUS})
    - [{EXTENSION_URL_GITHUB}]({EXTENSION_URL_GITHUB})
    "
    )
}

const INSTRUCTIONS_TO_IGNORE_FOREVER: &str = "
    If you feel you are getting this message too much and want to
    stop knowing when you have a choice, you can select the button labeled
    \"Yes, Install And Don't Ask Again.\"

    Should you want to reverse your decision, you can change it in Settings.
    ";

/// `heredoc`: no leading whitespace on any line, `|` at the start of a line
/// kept as a space, at most one empty line in a row.
pub(crate) fn heredoc(text: &str) -> String {
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            let line = line.trim_start_matches([' ', '\t']);
            match line.strip_prefix('|') {
                Some(rest) => format!(" {rest}"),
                None => line.to_string(),
            }
        })
        .collect();
    let mut out = lines.join("\n");
    while out.contains("\n\n\n") {
        out = out.replace("\n\n\n", "\n\n");
    }
    out
}

/// Paths as upstream lists them on Windows.
fn listing(files: &[String]) -> String {
    files.iter().map(|f| f.replace('/', "\\")).collect::<Vec<_>>().join("\n")
}

/// `promptUserToInstallOrCancel`. The dialog's text is Markdown.
pub(crate) fn install_or_cancel(env: &Env, title: &str, explanation: &str) -> InstallDecision {
    let Some(prompt) = env.prompt else {
        tracing::info!("\"{title}\": no one to ask, proceeding with the default answer");
        return InstallDecision::Proceed;
    };
    let question =
        Question::new(QuestionKind::Question, title, heredoc(explanation), &[CANCEL, PROCEED, PROCEED_AND_REMEMBER]).markdown();
    match question.ask(prompt, &env.mod_info.name).as_deref() {
        Some(PROCEED_AND_REMEMBER) => InstallDecision::ProceedAndRemember,
        Some(PROCEED) => InstallDecision::Proceed,
        _ => InstallDecision::Cancel,
    }
}

/// `promptUserOnProtectedPaths`.
pub(crate) fn on_protected_paths(env: &Env, protected_paths: &[String]) -> InstallDecision {
    let explanation = format!(
        "
    This mod contains some paths that I consider protected! They might be
    either critical game files, or for example configuration files that
    you may have customized or that other mods might also have modified.

    **This does not mean there's a problem with the mod, just that I
    want to make sure you're ready to proceed.**

    Review the files below to make sure it's okay to install these and
    that you've backed up your config files etc. before you enable the mod :)

    (Just installing this mod won't overwrite the files yet, that's only
    when you enable the mod - if you use the auto-enable setting, you
    should make your backups before proceeding, otherwise you can do it later.)

    These are the protected paths this mod will write to:
    ```
    {}
    ```",
        listing(protected_paths)
    );
    install_or_cancel(env, "Mod Contains Protected Paths", &explanation)
}

/// `promptUserOnUnresolvableLayout`.
pub(crate) fn on_unresolvable_layout(env: &Env, installer: InstallerType, files: &[String]) -> InstallDecision {
    tracing::error!("{installer}: unresolvable layout, can't install automatically");
    tracing::info!("Asking user to proceed/cancel installation");
    let explanation = format!(
        "
    This looked like the {installer} kind of mod to me, but I can't figure
    out what the intended layout here is. It's also possible I've misidentified
    the mod, or that this is a valid layout I just don't understand (yet)!

    You need to decide if you want to proceed or not.

    {INSTRUCTIONS_TO_FIX_IN_STAGING}

    These are the supported layouts for {installer} mods:

    {}

    {}

    These are the files I found in the mod:

    ```
    {}
    ```",
        layout_description(installer),
        instructions_to_report_issue(),
        listing(files)
    );
    install_or_cancel(env, "Can't Figure Out How To Install This Mod!", &explanation)
}

/// `promptUserToInstallOrCancelOnDeprecatedCoreMod`. `files` are where the
/// mod's files would go.
pub(crate) fn on_deprecated_core_mod(env: &Env, core_mod: InstallerType, files: &[String]) -> InstallDecision {
    // Upstream drops /installer.*$/i from the installer's name, keeping the space before it.
    let name = core_mod.as_str();
    let core_mod_name = name.to_ascii_lowercase().find("installer").map_or(name, |i| &name[..i]);
    tracing::info!("Deprecated {core_mod_name} found, prompting to proceed/cancel: {files:?}");
    let title = format!("This looks like an old version of {core_mod_name}!");
    let explanation = format!(
        "
    It looks like you are attempting to install an older version of {core_mod_name}.
    I can still install this version, but please check the mod
    page for the most recent version and update to that.
    "
    );
    install_or_cancel(env, &title, &explanation)
}

/// `promptUserToInstallOrCancelOnReachingFallback`: not asked when the user
/// chose "Don't Ask Again" (or turned the setting on).
pub(crate) fn on_reaching_fallback(env: &Env, files: &[String]) -> InstallDecision {
    if env.prompt.is_some_and(|p| p.flag(FALLBACK_INSTALL_ANYWAYS)) {
        return InstallDecision::Proceed;
    }
    tracing::info!("Fallback installer reached, prompting to proceed/cancel");
    let explanation = format!(
        "
    I wasn't able to figure out what kind of mod this is, so you have
    reached the fallback installer (ta-dah!)

    {INSTRUCTIONS_TO_FIX_IN_STAGING}

    {INSTRUCTIONS_TO_IGNORE_FOREVER}

    {}

    These are the files in the mod:

    ```
    {}
    ```
    ",
        instructions_to_report_issue(),
        listing(files)
    );
    install_or_cancel(env, "You Have Reached The Fallback Installer!", &explanation)
}

// Layout enum values from `installers.layouts.ts`, for the descriptions.
const ARCHIVE_XL: &str = r".\archive\pc\mod\*.xl, *.archive";
const ARCHIVE_CANON: &str = r".\archive\pc\mod\*.archive";
const ARCHIVE_HERITAGE: &str = r".\archive\pc\patch\*.archive";
const ARCHIVE_OTHER: &str = r".\**\*.archive + [any files + subdirs] (NOTE! These may not work without manual selection)";
const AMM_CANON: &str = r"
    - .\bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\Collabs\Custom Appearances\*.lua + [any files or subdirs]
    - .\bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\Collabs\Custom Entities\*.lua + [any files or subdirs]
    - .\bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\Collabs\Custom Poses\*.lua + [any files or subdirs]
    - .\bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\Collabs\Custom Props\*.lua + [any files or subdirs]
    - .\bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\User\Decor\*.json + [any files or subdirs]
    - .\bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\User\Locations\*.json + [any files or subdirs]
    - .\bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\User\Scripts\*.json + [any files or subdirs]
    - .\bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\User\Themes\*.json + [any files or subdirs]
    ";
const AMM_TOPLEVEL_CANON_SUBDIR: &str = r"
    - .\Collabs\Custom Appearances\*.lua + [any files or subdirs]
    - .\Collabs\Custom Entities\*.lua + [any files or subdirs]
    - .\Collabs\Custom Poses\*.lua + [any files or subdirs]
    - .\Collabs\Custom Props\*.lua + [any files or subdirs]
    - .\User\Decor\*.json + [any files or subdirs]
    - .\User\Locations\*.json + [any files or subdirs]
    - .\User\Scripts\*.json + [any files or subdirs]
    - .\User\Themes\*.json + [any files or subdirs]
  ";
const AMM_TOPLEVEL: &str = r"
    - .\[*.json or *.lua files that can be validated to be AMM format]
  ";
const CONFIG_JSON_PROTECTED: &str = r"
              - .\engine\config\giweights.json
              - .\r6\config\bumpersSettings.json
              - .\r6\config\settings\options.json
              - .\r6\config\settings\platform\pc\options.json
              ";
const CONFIG_JSON_TOPLEVEL: &str = r"
            - .\[any of the protected JSON filenames] (moved to canonical path)
            ";
const CONFIG_XML_PROTECTED: &str = r"
              .\r6\config\{inputContexts,inputDeadzones,inputUserMappings,uiInputActions}.xml
              | - .\r6\config\*.xml
              ";
const CONFIG_XML_CANON: &str = r"
          .\r6\config\*.xml
          ";
const CONFIG_XML_MERGEABLE: &str = r"
              .\r6\input\*.xml
              ";
const CONFIG_XML_TOPLEVEL: &str = r"
            .\{inputContexts,inputDeadzones,inputUserMappings,uiInputActions}.xml
            | - .\*.xml
            ";
const TWEAK_XL_CANON: &str = r"
          - .\r6\tweaks\[*.yaml, *.yml]
          - .\r6\tweaks\[any subdirs]\[*.yaml, *.yml]
          ";
const AUDIOWARE_CANON: &str = r"
          - .\r6\audioware\[any files + subdirs]
          ";
const REDSCRIPT_CANON: &str = r"
          .\r6\scripts\[modname]\[*.reds, any files + subdirs]
          .\r6\config\redsUserHints\*.toml
          .\r6\storages\[any files + subdirs]
          ";
const REDSCRIPT_BASEDIR: &str = r"
          .\r6\scripts\*.reds + [any files + subdirs]
          .\r6\config\redsUserHints\*.toml
          .\r6\storages\[any files + subdirs]
          ";
const RED4EXT_CANON: &str = r".\red4ext\plugins\[modname]\[*.dll, any files or subdirs]";
const RED4EXT_BASEDIR: &str = r".\red4ext\plugins\[*.dll, any files or subdirs]";
const RED4EXT_MODNAMED: &str = r".\[modname]\[*.dll, any files or subdirs]";
const RED4EXT_TOPLEVEL: &str = r".\[*.dll, any files or subdirs]";
const CET_CANON: &str = r"
          - .\bin\x64\plugins\cyber_engine_tweaks\mods\[modname]\init.lua
          - .\bin\x64\plugins\cyber_engine_tweaks\mods\[pluginmod]\[any files + subdirs]
          - .\bin\x64\plugins\cyber_engine_tweaks\mods\[modname]\[any files + subdirs]
          ";
const PRESET_UNLOCKER: &str = r".\bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceChangeUnlocker\character-presets\[female, male]\*.preset";
const PRESET_CYBERCAT: &str = r".\V2077\presets\cybercat\*.preset";
const PRESET_TOPLEVEL: &str = r".\*.preset";
const PRESET_MOD_CYBERCAT_BASEDIR: &str = r"V2077\presets\cybercat\";

/// `LayoutDescriptions`, for the installers that can reach
/// "Can't Figure Out How To Install This Mod!".
fn layout_description(installer: InstallerType) -> String {
    match installer {
        InstallerType::Amm => format!(
            "
    Any combination of the below canonical layouts (including any canonical Archives)

    {AMM_CANON}
    {ARCHIVE_CANON}

    Alternatively, any combination of the below toplevel layouts (including toplevel Archives)

    {AMM_TOPLEVEL_CANON_SUBDIR}
    {AMM_TOPLEVEL}
    {ARCHIVE_OTHER}
    "
        ),
        InstallerType::ConfigJson => format!(
            "
    {CONFIG_JSON_PROTECTED}
    {CONFIG_JSON_TOPLEVEL}

    These JSON files are the only known working and valid ones, and they are protected
    because they may contain multiple modifications. There's a prompt before installing
    any of these files.
    "
        ),
        InstallerType::ConfigXml => format!(
            "
    - `{CONFIG_XML_PROTECTED}` (Protected)
    - `{CONFIG_XML_CANON}` (Can be mixed with above)
    - `{CONFIG_XML_MERGEABLE}` (These files can be merged by CoreInputLoader)
    - `{CONFIG_XML_TOPLEVEL}` (Protected, can be moved to canonical)

    Some of the XML config files are protected, because they often contain modifications
    by the user. There's a prompt before installing into those paths.
    "
        ),
        InstallerType::TweakXl => format!(
            "
    `{TWEAK_XL_CANON}`
    "
        ),
        InstallerType::Audioware => format!(
            "
    `{AUDIOWARE_CANON}`
    "
        ),
        InstallerType::Redscript => format!(
            "
    - `{REDSCRIPT_CANON}` (Canonical)
    | - `{ARCHIVE_CANON}`
    | - `{ARCHIVE_HERITAGE}`
    - `{REDSCRIPT_BASEDIR}`  (Can be fixed to canonical)
    | - `{ARCHIVE_CANON}`
    | - `{ARCHIVE_HERITAGE}`
    "
        ),
        InstallerType::Red4Ext => format!(
            "
    - `{RED4EXT_CANON}` (Canonical)
    | - `{ARCHIVE_CANON}`
    | - `{ARCHIVE_HERITAGE}`
    - `{RED4EXT_BASEDIR}` (Can be fixed to canonical)
    | - `{ARCHIVE_CANON}`
    | - `{ARCHIVE_HERITAGE}`
    - `{RED4EXT_MODNAMED}` (Can be fixed to canonical)
    | - `{ARCHIVE_CANON}`
    | - `{ARCHIVE_HERITAGE}`
    - `{RED4EXT_TOPLEVEL}` (Can be fixed to canonical)
    | - (No other files allowed)
    "
        ),
        InstallerType::Archive => format!(
            "
    - `{ARCHIVE_XL}` (Canonical, with ArchiveXL)
    - `{ARCHIVE_CANON}` (Canonical)
    - `{ARCHIVE_HERITAGE}` (Old style, fixable to Canon)
    - `{ARCHIVE_OTHER}`
    "
        ),
        InstallerType::Preset => format!(
            "
    Appearance Change Unlocker presets:

    `{PRESET_UNLOCKER}`

    CyberCAT presets:

    `{PRESET_CYBERCAT}`

    Either kind of preset at toplevel:

    `{PRESET_TOPLEVEL}`

    Please note that you can put CyberCAT presets anywhere you like!
    I just install them in {PRESET_MOD_CYBERCAT_BASEDIR} but CyberCAT
    can load from any other dir too.
    "
        ),
        InstallerType::MultiType => format!(
            "
    - `{CONFIG_JSON_PROTECTED}`
    - One of
    | - `{CONFIG_XML_PROTECTED}`
    | - `{CONFIG_XML_CANON}`
    - `{CET_CANON}`
    - One of
    | - `{REDSCRIPT_CANON}`
    | - `{REDSCRIPT_BASEDIR}`
    - One of
    | - `{RED4EXT_CANON}`
    | - `{RED4EXT_BASEDIR}`
    - One of
    | - `{ARCHIVE_XL}`
    | - `{ARCHIVE_CANON}`
    | - `{ARCHIVE_HERITAGE}`

    - (No files can exist outside the above locations)

    For separate mod types I can make better guesses and support
    more fixable cases than I can here.
    "
        ),
        // Upstream throws for an installer without a description; none of
        // the others reaches this question.
        other => {
            tracing::error!("No layout description found for {other}");
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::super::filetree::FileTree;
    use super::super::shared::ModInfo;
    use super::*;
    use crate::install::{FomodChoices, FomodPrompt};

    /// Answers with one button; remembers what was asked and the flags set.
    struct Answer {
        button: Option<&'static str>,
        asked: Mutex<Vec<Question>>,
        flags: Mutex<Vec<String>>,
    }

    impl Answer {
        fn new(button: Option<&'static str>) -> Self {
            Answer { button, asked: Mutex::default(), flags: Mutex::default() }
        }
    }

    impl FomodPrompt for Answer {
        fn ask(&self, _: &str, _: crate::install::fomod::FomodDialog) -> Option<FomodChoices> {
            None
        }
        fn question(&self, _: &str, question: Question) -> Option<usize> {
            let index = self.button.and_then(|b| question.buttons.iter().position(|x| x == b));
            self.asked.lock().unwrap().push(question);
            index
        }
        fn flag(&self, key: &str) -> bool {
            self.flags.lock().unwrap().iter().any(|k| k == key)
        }
        fn set_flag(&self, key: &str, value: bool) {
            if value {
                self.flags.lock().unwrap().push(key.to_string());
            }
        }
    }

    fn env<'a>(tree: &'a FileTree, info: &'a ModInfo, prompt: Option<&'a dyn FomodPrompt>) -> Env<'a> {
        Env { tree, mod_info: info, source_dir: PathBuf::from("."), prompt }
    }

    fn info() -> ModInfo {
        ModInfo { name: "Foo".into(), id: "1".into(), version: "1.0".into() }
    }

    #[test]
    fn heredoc_like_upstream() {
        assert_eq!(heredoc("\n    a\n      b\n    | c\n\n\n\n    d\n"), "\na\nb\n  c\n\nd\n");
    }

    #[test]
    fn asks_with_upstream_text_and_buttons() {
        let tree = FileTree::from_paths(&["weird/".to_string(), "weird/thing.bin".to_string()]);
        let info = info();
        let prompt = Answer::new(Some(CANCEL));
        let e = env(&tree, &info, Some(&prompt));
        let files = vec!["weird/thing.bin".to_string()];
        assert_eq!(on_unresolvable_layout(&e, InstallerType::Archive, &files), InstallDecision::Cancel);
        let asked = prompt.asked.lock().unwrap().pop().unwrap();
        assert_eq!(asked.title, "Can't Figure Out How To Install This Mod!");
        assert_eq!(asked.buttons, [CANCEL, PROCEED, PROCEED_AND_REMEMBER]);
        assert!(asked.markdown);
        assert!(asked.text.starts_with("\nThis looked like the Archive + ArchiveXL Mod Installer kind of mod to me"), "{}", asked.text);
        assert!(asked.text.contains("- `.\\archive\\pc\\mod\\*.archive` (Canonical)\n"), "{}", asked.text);
        assert!(asked.text.contains("```\nweird\\thing.bin\n```"), "{}", asked.text);

        let proceed = Answer::new(Some(PROCEED));
        let e = env(&tree, &info, Some(&proceed));
        assert_eq!(on_deprecated_core_mod(&e, InstallerType::CoreRed4ext, &files), InstallDecision::Proceed);
        assert_eq!(proceed.asked.lock().unwrap()[0].title, "This looks like an old version of Core RED4ext !");
        assert_eq!(on_protected_paths(&e, &files), InstallDecision::Proceed);
        assert_eq!(proceed.asked.lock().unwrap()[1].title, "Mod Contains Protected Paths");
    }

    #[test]
    fn nobody_to_ask_means_proceed_and_closing_means_cancel() {
        let tree = FileTree::from_paths(&["a.bin".to_string()]);
        let info = info();
        let files = vec!["a.bin".to_string()];
        assert_eq!(on_reaching_fallback(&env(&tree, &info, None), &files), InstallDecision::Proceed);
        let closed = Answer::new(None);
        assert_eq!(on_reaching_fallback(&env(&tree, &info, Some(&closed)), &files), InstallDecision::Cancel);
    }

    #[test]
    fn the_fallback_question_can_be_turned_off() {
        let tree = FileTree::from_paths(&["a.bin".to_string()]);
        let info = info();
        let files = vec!["a.bin".to_string()];
        let prompt = Answer::new(Some(PROCEED_AND_REMEMBER));
        let e = env(&tree, &info, Some(&prompt));
        assert_eq!(on_reaching_fallback(&e, &files), InstallDecision::ProceedAndRemember);
        let asked = prompt.asked.lock().unwrap().pop().unwrap();
        assert_eq!(asked.title, "You Have Reached The Fallback Installer!");
        assert!(asked.text.contains("\"Yes, Install And Don't Ask Again.\""));
        prompt.set_flag(FALLBACK_INSTALL_ANYWAYS, true);
        assert_eq!(on_reaching_fallback(&e, &files), InstallDecision::Proceed);
        assert!(prompt.asked.lock().unwrap().is_empty(), "not asked again");
    }
}
