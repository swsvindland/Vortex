//! The native Mac version of the game (`docs/specs/macos-cyberpunk.md`; not
//! in upstream). Mods are made for Windows: they keep their Windows paths in
//! the staging folder, and get their place in the Mac version when they are
//! deployed.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::layouts::ARCHIVE_MOD_CANONICAL_PREFIX;
use crate::games::{ModFit, Port};

/// The game's program inside its app.
pub(crate) const PROGRAM: &str = "Cyberpunk2077.app/Contents/MacOS/Cyberpunk2077";
const INFO_PLIST: &str = "Cyberpunk2077.app/Contents/Info.plist";
/// Where the Mac version loads archive mods and their `modlist.txt` from.
const ARCHIVES: &str = "archive/Mac/mod/";

/// `game_dir` holds the Mac version. A folder with the Windows program is the
/// Windows version, whatever else is in it.
pub(crate) fn is_mac_build(game_dir: &Path) -> bool {
    game_dir.join(PROGRAM).is_file() && !game_dir.join(super::GAME_EXE_RELATIVE_PATH).is_file()
}

/// Where this copy of the game keeps archive mods.
pub(crate) fn archive_dir(game_dir: &Path) -> PathBuf {
    game_dir.join(if is_mac_build(game_dir) { ARCHIVES } else { ARCHIVE_MOD_CANONICAL_PREFIX })
}

/// The version in the app's `Info.plist`, with four parts as the Windows
/// program and collections have it (`2.5.1` → `2.5.1.0`).
pub(crate) fn version(game_dir: &Path) -> Option<String> {
    let plist = std::fs::read_to_string(game_dir.join(INFO_PLIST)).ok()?;
    let (_, rest) = plist.split_once("<key>CFBundleShortVersionString</key>")?;
    let (between, rest) = rest.split_once("<string>")?;
    let (version, _) = rest.split_once("</string>").filter(|_| between.trim().is_empty())?;
    let mut parts: Vec<&str> = version.trim().split('.').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return None;
    }
    while parts.len() < 4 {
        parts.push("0");
    }
    Some(parts.join("."))
}

/// What a file of a mod needs that the Mac version doesn't have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Need {
    Cet,
    Red4ext,
    ArchiveXl,
    TweakXl,
    Audioware,
    InputLoader,
    RedmodTool,
    PcSettings,
    WindowsProgram,
    /// The Windows redscript: Vortex RS has its own for the Mac.
    Redscript,
}

impl Need {
    fn name(self) -> &'static str {
        match self {
            Need::Cet => "Cyber Engine Tweaks",
            Need::Red4ext => "RED4ext",
            Need::ArchiveXl => "ArchiveXL",
            Need::TweakXl => "TweakXL",
            Need::Audioware => "Audioware",
            Need::InputLoader => "Input Loader",
            Need::RedmodTool => "the REDmod tool",
            Need::PcSettings => "the PC version's settings",
            Need::WindowsProgram => "Windows programs",
            Need::Redscript => "redscript",
        }
    }
}

/// `path` with `/` and in lower case, to compare. Only ASCII, so places in it
/// are places in `path` too.
fn folded(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

fn has_extension(folded: &str, extensions: &[&str]) -> bool {
    extensions.iter().any(|e| folded.ends_with(e))
}

/// An archive in a REDmod (`mods/<Name>/archives/<file>.archive`), as (name, file).
fn redmod_archive(path: &str) -> Option<(&str, &str)> {
    let mut parts = path.split('/');
    let (mods, name, archives, file) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    (parts.next().is_none()
        && mods.eq_ignore_ascii_case("mods")
        && archives.eq_ignore_ascii_case("archives")
        && file.to_ascii_lowercase().ends_with(".archive"))
    .then_some((name, file))
}

/// What the file at `path` (folded, below the game folder) needs, if the Mac
/// version can't use it.
fn need_of(path: &str) -> Option<Need> {
    let is = |prefix: &str| path.starts_with(prefix);
    Some(match path {
        "engine/tools/scc.exe" | "engine/tools/scc_lib.dll" | "engine/config/base/scripts.ini" | "r6/scripts/redscript.toml" => {
            Need::Redscript
        }
        _ if is("r6/config/cybercmd/") => Need::Redscript,
        _ if is("bin/x64/plugins/cyber_engine_tweaks") => Need::Cet,
        _ if is("red4ext/") => Need::Red4ext,
        _ if is("r6/tweaks/") => Need::TweakXl,
        _ if is("r6/audioware/") => Need::Audioware,
        _ if is("r6/input/") => Need::InputLoader,
        _ if is("r6/config/settings/platform/pc/") => Need::PcSettings,
        // The game reads REDmods as the tool leaves them; `info.json` alone says nothing.
        _ if is("mods/") && redmod_archive(path).is_none() => Need::RedmodTool,
        _ if is("tools/redmod/") => Need::RedmodTool,
        _ if is("bin/") || has_extension(path, &[".exe", ".dll", ".asi", ".bat"]) => Need::WindowsProgram,
        _ if path.ends_with(".xl") => Need::ArchiveXl,
        _ => return None,
    })
}

/// The Mac version does something with the file at `path` (folded).
fn is_payload(path: &str) -> bool {
    need_of(path).is_none()
        && (path.ends_with(".archive")
            || path.starts_with("r6/scripts/") && path.ends_with(".reds")
            || path.starts_with("engine/config/")
            || path.starts_with("r6/config/") && !path.starts_with("r6/config/redsuserhints/"))
}

/// "A, B and C".
pub(super) fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// Mods made for Windows in the Mac version.
pub(crate) struct MacPort;

impl Port for MacPort {
    fn place(&self, rel: &Path) -> Option<PathBuf> {
        let path = rel.to_string_lossy().replace('\\', "/");
        let folded = folded(&path);
        // Made for the Mac: an installer that only knows Windows may have put
        // its folders below another one.
        if let Some(at) = folded.find("archive/mac/mod/").filter(|at| *at == 0 || folded.as_bytes()[at - 1] == b'/')
            && let Some(rest) = path.get(at + ARCHIVES.len()..)
        {
            return Some(PathBuf::from(format!("{ARCHIVES}{rest}")));
        }
        if need_of(&folded).is_some() {
            return None;
        }
        if let Some((name, file)) = redmod_archive(&path) {
            // After the other archives, as REDmods load, and apart from another REDmod's file of that name.
            return Some(PathBuf::from(format!("{ARCHIVES}zz_redmod_{name}_{file}")));
        }
        for (windows, mac) in [
            (ARCHIVE_MOD_CANONICAL_PREFIX, ARCHIVES),
            ("engine/config/platform/pc/", "engine/config/platform/mac/"),
        ] {
            if folded.starts_with(windows)
                && let Some(rest) = path.get(windows.len()..)
            {
                return Some(PathBuf::from(format!("{mac}{rest}")));
            }
        }
        Some(rel.to_path_buf())
    }

    fn fit(&self, files: &[String]) -> ModFit {
        let files: Vec<String> = files.iter().map(|f| folded(f)).filter(|f| !f.ends_with('/')).collect();
        let payload = files.iter().any(|f| is_payload(f));
        let redmod_scripts = |f: &str| f.starts_with("mods/") && f.ends_with("/info.json");
        let mut needs: BTreeSet<Need> = files.iter().filter(|f| !(payload && redmod_scripts(f))).filter_map(|f| need_of(f)).collect();
        // Its scripts declare functions that only the plugin has.
        let plugin = files.iter().any(|f| f.starts_with("red4ext/") && f.ends_with(".dll"));
        // Frameworks bring their own programs and settings: their name says more.
        for vague in [Need::Redscript, Need::WindowsProgram] {
            if needs.len() > 1 {
                needs.remove(&vague);
            }
        }
        if needs.is_empty() {
            return ModFit::Full;
        }
        let without = "which the Mac version of the game doesn't have";
        let names: Vec<&str> = needs.iter().map(|n| n.name()).collect();
        let listed = listed(&names);
        if payload && !plugin {
            if needs.iter().all(|n| *n == Need::Redscript) {
                return ModFit::Full;
            }
            return ModFit::Partly(format!("Only part of this mod works on the Mac. The rest needs {listed}, {without}."));
        }
        if needs.iter().all(|n| *n == Need::Redscript) {
            return ModFit::Unusable("Not needed on the Mac: Vortex RS compiles scripts with its own copy of redscript.".into());
        }
        ModFit::Unusable(format!("Doesn't work on the Mac: it needs {listed}, {without}."))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs;

    use super::*;

    /// A folder that looks like the Mac version, at `version`.
    pub(crate) fn mac_game(version: &str) -> tempfile::TempDir {
        let game = tempfile::tempdir().unwrap();
        let program = game.path().join(PROGRAM);
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "").unwrap();
        fs::write(
            game.path().join(INFO_PLIST),
            format!(
                "<plist version=\"1.0\"><dict>\n\t<key>CFBundleName</key>\n\t<string>Cyberpunk2077</string>\n\
                 \t<key>CFBundleShortVersionString</key>\n\t<string>{version}</string>\n</dict></plist>"
            ),
        )
        .unwrap();
        game
    }

    fn fit(files: &[&str]) -> ModFit {
        MacPort.fit(&files.iter().map(|f| f.to_string()).collect::<Vec<_>>())
    }

    fn place(rel: &str) -> Option<String> {
        MacPort.place(Path::new(rel)).map(|p| p.to_string_lossy().replace('\\', "/"))
    }

    #[test]
    fn the_windows_program_makes_it_the_windows_version() {
        let game = mac_game("2.5.1");
        assert!(is_mac_build(game.path()));
        assert_eq!(archive_dir(game.path()), game.path().join("archive/Mac/mod"));
        fs::create_dir_all(game.path().join("bin/x64")).unwrap();
        fs::write(game.path().join("bin/x64/Cyberpunk2077.exe"), "").unwrap();
        assert!(!is_mac_build(game.path()));
        assert_eq!(archive_dir(game.path()), game.path().join("archive/pc/mod"));
    }

    #[test]
    fn the_version_has_four_parts() {
        for (plist, expected) in [("2.5.1", Some("2.5.1.0")), ("2.5", Some("2.5.0.0")), ("2.5.1.7", Some("2.5.1.7")), ("", None)] {
            assert_eq!(version(mac_game(plist).path()).as_deref(), expected, "{plist:?}");
        }
        assert_eq!(version(tempfile::tempdir().unwrap().path()), None);
    }

    #[test]
    fn files_get_their_place_in_the_mac_version() {
        for (staged, deployed) in [
            ("archive/pc/mod/Foo.archive", Some("archive/Mac/mod/Foo.archive")),
            ("Archive/PC/Mod/Foo.archive", Some("archive/Mac/mod/Foo.archive")),
            ("archive/pc/mod/modlist.txt", Some("archive/Mac/mod/modlist.txt")),
            ("mods/Bar/archives/x.archive", Some("archive/Mac/mod/zz_redmod_Bar_x.archive")),
            ("engine/config/platform/pc/my.ini", Some("engine/config/platform/mac/my.ini")),
            ("r6/scripts/Foo/foo.reds", Some("r6/scripts/Foo/foo.reds")),
            ("r6/config/inputUserMappings.xml", Some("r6/config/inputUserMappings.xml")),
            // Made for the Mac, as it is or as the Windows installers leave it.
            ("archive/Mac/mod/Foo.archive", Some("archive/Mac/mod/Foo.archive")),
            ("archive/pc/mod/archive/Mac/mod/Foo.archive", Some("archive/Mac/mod/Foo.archive")),
            ("archive/pc/mod/Foo.archive.xl", None),
            ("mods/Bar/info.json", None),
            ("mods/Bar/scripts/x.script", None),
            ("bin/x64/plugins/cyber_engine_tweaks/mods/Foo/init.lua", None),
            ("bin/x64/version.dll", None),
            ("red4ext/plugins/Foo/Foo.dll", None),
            ("r6/tweaks/Foo.yaml", None),
            ("r6/config/settings/platform/pc/options.json", None),
            ("engine/tools/scc.exe", None),
        ] {
            assert_eq!(place(staged).as_deref(), deployed, "{staged}");
        }
    }

    /// Letters whose lower case has another length don't cut a name in half.
    #[test]
    fn unusual_letters_in_names_are_kept() {
        assert_eq!(place("archive/pc/mod/İstanbul é.archive").as_deref(), Some("archive/Mac/mod/İstanbul é.archive"));
        assert_eq!(place("r6/scripts/İ/a.reds").as_deref(), Some("r6/scripts/İ/a.reds"));
        assert_eq!(place("İ/archive/Mac/mod/a.archive").as_deref(), Some("archive/Mac/mod/a.archive"));
    }

    #[test]
    fn mods_that_run_on_the_mac_fit() {
        for files in [
            &["archive/pc/mod/Foo.archive"][..],
            &["r6/scripts/Foo/foo.reds", "V2077/mod-extra-files/Foo/readme.md"],
            &["mods/Bar/info.json", "mods/Bar/archives/x.archive"],
            &["engine/config/platform/pc/my.ini"],
            // Nothing known about it: not for us to refuse.
            &["something/else.txt"],
        ] {
            assert_eq!(fit(files), ModFit::Full, "{files:?}");
        }
    }

    #[test]
    fn mods_for_windows_only_are_refused_with_what_they_need() {
        let needs = |files: &[&str]| match fit(files) {
            ModFit::Unusable(why) => why,
            other => panic!("{files:?}: {other:?}"),
        };
        for (files, named) in [
            (&["bin/x64/plugins/cyber_engine_tweaks/mods/Foo/init.lua"][..], "it needs Cyber Engine Tweaks, "),
            (&["bin/x64/plugins/cyber_engine_tweaks.asi", "bin/x64/version.dll"], "it needs Cyber Engine Tweaks, "),
            (&["red4ext/plugins/Foo/Foo.dll", "r6/scripts/Foo/foo.reds"], "it needs RED4ext, "),
            (&["r6/tweaks/Foo.yaml"], "it needs TweakXL, "),
            (&["mods/Bar/info.json", "mods/Bar/scripts/x.script"], "it needs the REDmod tool, "),
            (&["bin/x64/plugins/foo.asi"], "it needs Windows programs, "),
            (&["bin/x64/plugins/foo.asi", "engine/tools/scc.exe"], "it needs Windows programs, "),
            (&["r6/tweaks/Foo.yaml", "red4ext/plugins/Foo/Foo.dll", "r6/input/f.xml"], "it needs RED4ext, TweakXL and Input Loader, "),
        ] {
            assert!(needs(files).contains(named), "{files:?}: {}", needs(files));
        }
        let redscript = needs(&["engine/tools/scc.exe", "engine/tools/scc_lib.dll", "engine/config/base/scripts.ini", "r6/config/cybercmd/scc.toml"]);
        assert!(redscript.starts_with("Not needed on the Mac"), "{redscript}");
    }

    #[test]
    fn mods_that_work_in_part_say_what_is_missing() {
        for (files, named) in [
            (&["archive/pc/mod/Foo.archive", "archive/pc/mod/Foo.archive.xl", "r6/tweaks/Foo.yaml"][..], "needs ArchiveXL and TweakXL, "),
            (&["r6/scripts/Foo/foo.reds", "bin/x64/plugins/cyber_engine_tweaks/mods/Foo/init.lua"], "needs Cyber Engine Tweaks, "),
            (&["mods/Bar/info.json", "mods/Bar/archives/x.archive", "mods/Bar/tweaks/x.tweak"], "needs the REDmod tool, "),
        ] {
            match fit(files) {
                ModFit::Partly(what) => assert!(what.contains(named), "{files:?}: {what}"),
                other => panic!("{files:?}: {other:?}"),
            }
        }
    }
}
