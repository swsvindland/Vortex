//! C# scripted installers (`fomod/script.cs`).
//!
//! Upstream (`mod_management/InstallManager.ts`, `util/cSharpScriptAllowList.ts`)
//! warns before installing any archive with a C# script, whatever the game,
//! unless the mod is on the game's allow list: "Unsafe Mod Detected", Cancel
//! installation / Install anyway (unsafe). Then only Oblivion, Fallout 3 and
//! New Vegas run the script (`installer_fomod_ipc`, priority 20, in a
//! sandboxed .NET process); every other game installs such an archive like
//! any other (its XML installer if it has one, else the basic install).
//!
//! Vortex RS runs no C# code: nothing is compiled, and there is no .NET. For
//! those three games it reads the script and acts out the common, harmless
//! part of the language and of the script API itself (`parse`, `check`, `run`):
//! questions, lists to pick from, plugin and version checks, and files copied
//! out of the archive. A script that uses anything else is refused as a whole,
//! before it asks or installs something. One that does nothing but
//! `PerformBasicInstall()` is left to the basic install.

mod check;
mod parse;
mod run;
#[cfg(test)]
#[path = "csharp/tests.rs"]
mod script_tests;

use std::io::Read as _;
use std::path::Path;

use anyhow::{Context, Result};

use super::{Cancelled, FomodPrompt, InstallContext, Installer, Instruction, Question, QuestionKind, Supported, paths};
use run::{Game, Job, Loader, Stop, run};

/// Mods whose scripts upstream trusts, by game: no warning for these
/// (upstream's allow list: the Mod Configuration Menu for New Vegas).
const ALLOW_LIST: &[(&str, &[u64])] = &[("falloutnv", &[42507, 67870]), ("fallout3", &[]), ("oblivion", &[])];

/// The games whose C# scripts upstream runs, with their script extender
/// (upstream `extenderForGame`).
const SCRIPT_GAMES: &[(&str, &str)] = &[("oblivion", "obse"), ("fallout3", "fose"), ("falloutnv", "nvse")];

/// Upstream's dialog buttons.
pub const CANCEL: &str = "Cancel installation";
pub const INSTALL_ANYWAY: &str = "Install anyway (unsafe)";

/// Does the archive carry a C# script (`script.cs` in a `fomod` folder)? Upstream `hasCSScripts`.
pub fn has_scripts(files: &[String]) -> bool {
    files.iter().any(|f| {
        !paths::is_dir(f)
            && paths::file_name(f).eq_ignore_ascii_case("script.cs")
            && f.split('/').rev().skip(1).any(|dir| dir.eq_ignore_ascii_case("fomod"))
    })
}

/// Is `nexus_mod_id` on `game_id`'s allow list?
pub fn allowed(game_id: &str, nexus_mod_id: Option<u64>) -> bool {
    let Some(id) = nexus_mod_id else { return false };
    ALLOW_LIST.iter().any(|(game, ids)| *game == game_id && ids.contains(&id))
}

/// Upstream's "Unsafe Mod Detected" question. `mod_name` is what upstream
/// shows: the archive's name without extension.
pub fn unsafe_mod_question(mod_name: &str) -> Question {
    Question::new(
        QuestionKind::Question,
        "Unsafe Mod Detected",
        format!(
            "\"{mod_name}\" contains C# scripts that can run code on your computer.\n\n\
             These scripts give the mod full access to your system and can cause serious harm, \
             including data loss or security breaches.\n\
             Unless you personally reviewed and trust the source, we strongly recommend you do not install this mod.\n\n\
             Are you sure you want to continue?"
        ),
        &[CANCEL, INSTALL_ANYWAY],
    )
}

/// Before an installer runs: warn about C# scripts as upstream does.
/// `Err(Cancelled)` when the user cancels. Without anyone to ask, the
/// install goes on: no C# is ever run here.
pub fn confirm(
    files: &[String],
    game_id: &str,
    nexus_mod_id: Option<u64>,
    shown_name: &str,
    prompt: Option<&dyn FomodPrompt>,
) -> Result<()> {
    if !has_scripts(files) || allowed(game_id, nexus_mod_id) {
        return Ok(());
    }
    let Some(prompt) = prompt else {
        tracing::warn!(shown_name, "the archive has C# scripts; installing without asking (no one to ask, no C# is run)");
        return Ok(());
    };
    // Upstream continues on anything but Cancel; a dialog closed unanswered cancels here.
    match unsafe_mod_question(shown_name).ask(prompt, shown_name).as_deref() {
        Some(INSTALL_ANYWAY) => Ok(()),
        _ => Err(Cancelled.into()),
    }
}

/// Upstream's C# script installer for Oblivion, Fallout 3 and New Vegas
/// (`installer_fomod_ipc`, priority 20): it takes archives whose installer
/// is a C# script (an XML installer, priority 10, comes first). Scripts
/// that only call `PerformBasicInstall()` are left to the basic install.
pub struct CSharpScriptInstaller;

impl CSharpScriptInstaller {
    fn script(files: &[String]) -> Option<&String> {
        files
            .iter()
            .filter(|f| {
                let lower = f.to_ascii_lowercase();
                lower == "fomod/script.cs" || lower.ends_with("/fomod/script.cs")
            })
            .min_by_key(|f| f.matches('/').count())
    }
}

impl Installer for CSharpScriptInstaller {
    fn id(&self) -> &str {
        "fomod-csharp"
    }

    fn priority(&self) -> i32 {
        20
    }

    fn test(&self, files: &[String], ctx: &InstallContext) -> Result<Supported> {
        if !SCRIPT_GAMES.iter().any(|(game, _)| *game == ctx.game_id) {
            return Ok(Supported::no());
        }
        let Some(script) = Self::script(files) else { return Ok(Supported::no()) };
        if only_basic_install(&ctx.extracted.join(script.split('/').collect::<std::path::PathBuf>())) {
            tracing::info!(script = script.as_str(), "the C# script only does a basic install");
            return Ok(Supported::no());
        }
        Ok(Supported { supported: true, required_files: vec![script.clone()] })
    }

    fn install(&self, files: &[String], ctx: &InstallContext) -> Result<Vec<Instruction>> {
        let script = Self::script(files).context("the archive has no fomod/script.cs")?;
        let path = crate::spelling::on_disk(ctx.extracted, script);
        let source = read_script(&path).with_context(|| format!("reading {}", path.display()))?;
        let job = Job {
            files,
            root: &script[..script.len() - "fomod/script.cs".len()],
            extracted: ctx.extracted,
            mod_name: ctx.mod_name,
            prompt: ctx.prompt,
            game: &Installed { game_id: ctx.game_id, game_dir: ctx.game_dir },
        };
        tracing::info!(mod_name = ctx.mod_name, script = script.as_str(), "acting out the C# installer script");
        match run(&source, &job) {
            Ok(instructions) => Ok(instructions),
            Err(Stop::Cancelled) => Err(Cancelled.into()),
            Err(Stop::Refused(why)) => {
                let line = if why.line > 0 { format!("line {}: ", why.line) } else { String::new() };
                let message = format!(
                    "\"{}\" installs through a C# script (fomod/script.cs), which Vortex RS can't run ({line}{}). \
                     Install it with Vortex, or install its files by hand.",
                    ctx.mod_name, why.what
                );
                Ok(vec![Instruction::Error { message, fatal: true }])
            }
        }
    }
}

/// The game as it is installed.
struct Installed<'a> {
    game_id: &'a str,
    game_dir: &'a Path,
}

impl Installed<'_> {
    fn loader_file(&self, extender: &str) -> Option<std::path::PathBuf> {
        Some(crate::spelling::on_disk(self.game_dir, &format!("{extender}_loader.exe"))).filter(|p| p.is_file())
    }
}

impl Game for Installed<'_> {
    fn version(&self) -> Option<String> {
        let version = crate::games::by_id(self.game_id)?.installed_version(self.game_dir)?;
        version.split('-').next().map(String::from)
    }

    fn loader(&self, extender: &str) -> Loader {
        match self.loader_file(extender) {
            None => Loader::Missing,
            Some(path) => crate::games::exe_product_version(&path).map_or(Loader::Unreadable, Loader::Version),
        }
    }

    fn extender_present(&self) -> bool {
        SCRIPT_GAMES.iter().any(|(game, extender)| *game == self.game_id && self.loader_file(extender).is_some())
    }

    fn plugins(&self) -> Result<Vec<(String, bool)>> {
        let loot = crate::games::by_id(self.game_id).and_then(|g| g.loot()).context("the game has no plugins")?;
        let rows = crate::games::gamebryo::plugins::list(&loot, self.game_dir, None, &Default::default())?;
        Ok(rows.into_iter().map(|r| (r.name, r.enabled || r.native)).collect())
    }
}

/// As much of a script as is ever looked at: a longer one is refused.
const MAX_FILE: u64 = 4 << 20;

fn read_script(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(MAX_FILE).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Does the script's `OnActivate` do nothing but `PerformBasicInstall()`?
/// (The FOMM template many old scripts never changed.)
fn only_basic_install(script: &Path) -> bool {
    let Ok(bytes) = read_script(script) else { return false };
    let text = String::from_utf8_lossy(&bytes);
    let code: String = strip_comments(&text).chars().filter(|c| !c.is_whitespace()).collect();
    let Some(start) = code.find("OnActivate()") else { return false };
    let body = &code[start + "OnActivate()".len()..];
    let Some(body) = body.strip_prefix('{') else { return false };
    let Some(end) = body.find('}') else { return false };
    matches!(&body[..end], "PerformBasicInstall();returntrue;")
}

/// The code without `//` and `/* */` comments (strings are not looked at).
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("//") {
            rest = after.find('\n').map_or("", |i| &after[i..]);
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after.find("*/").map_or("", |i| &after[i + 2..]);
        } else {
            let c = rest.chars().next().expect("not empty");
            out.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::install::FomodChoices;

    fn files(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// Answers every question with one button and remembers the titles.
    struct Answer(Option<&'static str>, Mutex<Vec<String>>);

    impl FomodPrompt for Answer {
        fn ask(&self, _: &str, _: crate::install::fomod::FomodDialog) -> Option<FomodChoices> {
            None
        }
        fn question(&self, _: &str, question: Question) -> Option<usize> {
            self.1.lock().unwrap().push(question.title.clone());
            self.0.and_then(|label| question.buttons.iter().position(|b| b == label))
        }
    }

    #[test]
    fn finds_scripts_in_fomod_folders_only() {
        assert!(has_scripts(&files(&["fomod/", "fomod/script.cs", "a.esp"])));
        assert!(has_scripts(&files(&["Wrapper/FOMod/Script.CS"])));
        assert!(!has_scripts(&files(&["scripts/script.cs", "fomod/ModuleConfig.xml"])));
        assert!(!has_scripts(&files(&["script.cs"])));
    }

    #[test]
    fn warns_unless_allowed() {
        let list = files(&["fomod/script.cs", "a.esp"]);
        let cancel = Answer(Some(CANCEL), Mutex::default());
        let err = confirm(&list, "skyrimse", Some(42507), "My Mod", Some(&cancel)).unwrap_err();
        assert!(Cancelled::caused(&err));
        assert_eq!(*cancel.1.lock().unwrap(), ["Unsafe Mod Detected"]);

        let anyway = Answer(Some(INSTALL_ANYWAY), Mutex::default());
        confirm(&list, "skyrimse", None, "My Mod", Some(&anyway)).unwrap();
        // Closed without an answer: cancelled.
        assert!(confirm(&list, "skyrimse", None, "My Mod", Some(&Answer(None, Mutex::default()))).is_err());

        // MCM for New Vegas is trusted; no question.
        let asked = Answer(None, Mutex::default());
        confirm(&list, "falloutnv", Some(42507), "MCM", Some(&asked)).unwrap();
        assert!(asked.1.lock().unwrap().is_empty());
        // No script, no question; no one to ask, no question either.
        confirm(&files(&["a.esp"]), "skyrimse", None, "x", Some(&asked)).unwrap();
        confirm(&list, "skyrimse", None, "x", None).unwrap();
        assert!(asked.1.lock().unwrap().is_empty());
        assert!(unsafe_mod_question("My Mod").text.starts_with("\"My Mod\" contains C# scripts"));
    }

    #[test]
    fn scripts_run_by_upstream_are_refused_unless_basic() {
        let dir = tempfile::tempdir().unwrap();
        let list = files(&["fomod/", "fomod/script.cs", "a.esp"]);
        std::fs::create_dir_all(dir.path().join("fomod")).unwrap();
        let ctx = |game_id| InstallContext {
            game_id,
            game_dir: dir.path(),
            extracted: dir.path(),
            archive_name: "a.7z",
            mod_name: "My Mod",
            choices: None,
            unattended: false,
            prompt: None,
        };
        let basic = "using System;\nusing fomm.Scripting;\n\nclass Script : FalloutNewVegasBaseScript {\n  public static bool OnActivate() {\n    //Install all files from the fomod and activate any esps\n    PerformBasicInstall();\n    return true;\n  }\n}\n";
        std::fs::write(dir.path().join("fomod/script.cs"), basic).unwrap();
        assert!(!CSharpScriptInstaller.test(&list, &ctx("falloutnv")).unwrap().supported);

        // Needs the script extender, which isn't there: the script ends itself.
        let custom = basic.replace("PerformBasicInstall();", "if (GetNvseVersion() == null || !ScriptExtenderPresent()) return false;\n PerformBasicInstall();");
        std::fs::write(dir.path().join("fomod/script.cs"), custom).unwrap();
        assert!(CSharpScriptInstaller.test(&list, &ctx("falloutnv")).unwrap().supported);
        assert!(!CSharpScriptInstaller.test(&list, &ctx("skyrimse")).unwrap().supported, "other games: basic install");
        assert!(Cancelled::caused(&CSharpScriptInstaller.install(&list, &ctx("falloutnv")).unwrap_err()));

        // Far too long: refused without reading it all.
        let path = dir.path().join("fomod/script.cs");
        std::fs::File::create(&path).unwrap().set_len(20 << 20).unwrap();
        assert_eq!(read_script(&path).unwrap().len() as u64, MAX_FILE);
        let out = CSharpScriptInstaller.install(&list, &ctx("falloutnv")).unwrap();
        assert!(matches!(&out[..], [Instruction::Error { fatal: true, message }] if message.contains("too long")), "{out:?}");

        let deletes = basic.replace("PerformBasicInstall();", "System.IO.File.Delete(\"a\");\n PerformBasicInstall();");
        std::fs::write(dir.path().join("fomod/script.cs"), deletes).unwrap();
        let out = CSharpScriptInstaller.install(&list, &ctx("falloutnv")).unwrap();
        let [Instruction::Error { fatal: true, message }] = &out[..] else { panic!("{out:?}") };
        assert_eq!(
            message,
            "\"My Mod\" installs through a C# script (fomod/script.cs), which Vortex RS can't run (line 7: \
             \"System.IO.File.Delete\" isn't supported). Install it with Vortex, or install its files by hand."
        );
    }

    #[test]
    fn comments_are_not_code() {
        let code = strip_comments("a // b\nc /* d\n e */ f");
        assert_eq!(code, "a \nc  f");
    }
}
