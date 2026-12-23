//! Script mods in the Mac version: `r6/scripts/**.reds` are compiled into
//! `r6/cache/final.redscripts` with the Mac build of redscript
//! (<https://github.com/jac3km4/redscript>, MIT). On Windows the game starts
//! the compiler itself; the Mac version doesn't, so every full deployment does.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use anyhow::{Context, Result, ensure};
use sha2::Digest;

use crate::engine::{Engine, Level};
use crate::games::{DeployContext, DeployedMod, GameSupport, PostDeploy};
use crate::state::ModEntry;

/// The redscript release Vortex RS uses, and its Mac download.
const RELEASE: &str = "1.0.5";
const DOWNLOAD: &str = "https://github.com/jac3km4/redscript/releases/download/v1.0.5/redscript-v1.0.5-macos.zip";
const DOWNLOAD_SHA256: &str = "f2d2bd4c476e10c8cbaa4315d875febe35bb035b429102c7546f096d1ca30b57";
const COMPILER: &str = "engine/tools/scc";
const COMPILER_LIBRARY: &str = "engine/tools/libscc_lib.dylib";

const SCRIPTS: &str = "r6/scripts";
const CACHE: &str = "r6/cache/final.redscripts";
/// The compiler's backup of the game's own file, and the modification time of
/// the file it wrote (nanoseconds since 1970, 16 bytes, little endian).
const BACKUP: &str = "r6/cache/final.redscripts.bk";
const WRITTEN: &str = "r6/cache/final.redscripts.ts";

fn compiler_folder(app_data: &Path) -> PathBuf {
    app_data.join("tools").join(format!("redscript-{RELEASE}-macos"))
}

/// The compiler: one the user put into the game folder, else ours.
fn compiler(game_dir: &Path, app_data: &Path) -> Option<PathBuf> {
    [game_dir.to_path_buf(), compiler_folder(app_data)]
        .into_iter()
        .find(|dir| dir.join(COMPILER).is_file() && dir.join(COMPILER_LIBRARY).is_file())
        .map(|dir| dir.join(COMPILER))
}

/// Script mods are to be compiled and there is no compiler yet.
fn needs_download<'a>(game_dir: &Path, app_data: &Path, mut enabled: impl Iterator<Item = &'a Path>) -> bool {
    compiler(game_dir, app_data).is_none()
        && (!scripts_in(&game_dir.join(SCRIPTS)).is_empty() || enabled.any(|staging| !scripts_in(&staging.join(SCRIPTS)).is_empty()))
}

/// Unpack the downloaded release, once it is what it has to be.
fn unpack(download: &[u8], app_data: &Path) -> Result<()> {
    let sha256 = hex::encode(sha2::Sha256::digest(download));
    ensure!(sha256 == DOWNLOAD_SHA256, "the redscript download isn't the expected file (SHA-256 {sha256})");
    let folder = compiler_folder(app_data);
    let mut zip = zip::ZipArchive::new(io::Cursor::new(download)).context("reading the redscript download")?;
    for name in [COMPILER_LIBRARY, COMPILER] {
        let mut file = zip.by_name(name).with_context(|| format!("the redscript download has no {name}"))?;
        let target = folder.join(name);
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir)?;
        }
        // In place only once it is complete.
        let part = target.with_extension("part");
        io::copy(&mut file, &mut fs::File::create(&part)?).with_context(|| format!("writing {}", part.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&part, fs::Permissions::from_mode(0o755))?;
        }
        fs::rename(&part, &target)?;
    }
    Ok(())
}

impl Engine {
    /// Get the compiler before script mods are deployed to the Mac version.
    /// Without it they stay off, and `after_deploy` says so.
    pub(crate) async fn fetch_script_compiler(&self, game: &dyn GameSupport, game_dir: &Path, mods: &BTreeMap<String, ModEntry>) {
        if game.id() != super::GAME_ID || !super::mac::is_mac_build(game_dir) {
            return;
        }
        let staging = self.paths.staging(game.id());
        let enabled: Vec<PathBuf> = mods.values().filter(|m| m.enabled).map(|m| staging.join(&m.id)).collect();
        let app_data = self.paths.root.clone();
        if !needs_download(game_dir, &app_data, enabled.iter().map(PathBuf::as_path)) {
            return;
        }
        tracing::info!("downloading redscript {RELEASE} from {DOWNLOAD}");
        let fetched = async {
            let download = self.downloader.fetch(DOWNLOAD).await?;
            tokio::task::spawn_blocking(move || unpack(&download, &app_data)).await?
        };
        match fetched.await {
            Ok(()) => self.notify(Level::Info, format!("Downloaded redscript {RELEASE}, which compiles script mods")),
            Err(e) => tracing::warn!("downloading redscript: {e:#}"),
        }
    }
}

/// The scripts below `dir`, relative to it.
fn scripts_in(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file() && e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("reds")))
        .filter_map(|e| e.path().strip_prefix(dir).ok().map(Path::to_path_buf))
        .collect();
    found.sort();
    found
}

fn nanos(time: SystemTime) -> Option<u128> {
    time.duration_since(SystemTime::UNIX_EPOCH).ok().map(|d| d.as_nanos())
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Put the game's own `final.redscripts` back, if a compiled one is there.
pub(crate) fn restore(game_dir: &Path) -> Result<()> {
    let [cache, backup, written] = [CACHE, BACKUP, WRITTEN].map(|f| game_dir.join(f));
    if backup.is_file() {
        let ours = fs::read(&written).ok().map(|b| b.try_into().ok().map(u128::from_le_bytes));
        let modified = fs::metadata(&cache).and_then(|m| m.modified()).ok().and_then(nanos);
        let updated = match (ours, modified) {
            // The compiled file is gone, or the compiler stopped before it noted
            // the time (the note is empty): the backup is the game's file.
            (_, None) | (None | Some(None), _) => false,
            (Some(Some(ours)), Some(modified)) => ours != modified,
        };
        if updated {
            // A game update brought a new file: the backup is of the old version.
            tracing::info!("final.redscripts changed since scripts were compiled, dropping the old backup");
            remove(&backup)?;
        } else {
            fs::rename(&backup, &cache).with_context(|| format!("putting {} back", cache.display()))?;
        }
    }
    remove(&written).with_context(|| format!("removing {}", written.display()))
}

/// What a compiler run said.
struct Run {
    ok: bool,
    output: String,
}

/// Answer the compiler's windows with OK, without showing them. It opens them
/// through the `osascript` in PATH and waits for a click: to report errors,
/// which we do ourselves, and to ask whether it may update scripts made for
/// redscript 0.5 (`new Vector2(…)`; most mods still are). It may: it gets
/// copies of the scripts.
fn answer_windows(programs: &Path) -> io::Result<()> {
    fs::create_dir_all(programs)?;
    let osascript = programs.join("osascript");
    fs::write(&osascript, "#!/bin/sh\necho 'button returned:OK'\n")?;
    #[cfg(unix)]
    fs::set_permissions(&osascript, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    Ok(())
}

/// Compile the scripts in `scripts` (a `…/r6/scripts`, of copies) into the
/// game's file, with only `programs` for it to run (`answer_windows`).
fn compile(compiler: &Path, scripts: &Path, game_dir: &Path, programs: &Path) -> Result<Run> {
    let output = Command::new(compiler)
        .arg("-compile")
        .arg(scripts)
        .arg(game_dir.join(CACHE))
        .env("PATH", programs)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("Couldn't run {}", compiler.display()))?;
    let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    Ok(Run { ok: output.status.success(), output: text })
}

/// Why scripts don't compile.
#[derive(Debug, Default, Clone)]
struct ScriptErrors {
    /// The compiler's first error.
    first: String,
    /// The frameworks and mods they import that aren't there. These say more:
    /// the other errors mostly follow from them.
    missing: BTreeSet<String>,
}

impl ScriptErrors {
    fn add(&mut self, other: ScriptErrors) {
        if self.first.is_empty() {
            self.first = other.first;
        }
        self.missing.extend(other.missing);
    }
}

impl fmt::Display for ScriptErrors {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        if self.missing.is_empty() {
            return f.write_str(&self.first);
        }
        let missing: Vec<&str> = self.missing.iter().map(String::as_str).collect();
        write!(f, "needs {}", super::mac::listed(&missing))
    }
}

/// The files the compiler's errors are in, relative to `scripts`:
///
/// ```text
/// [ERROR - 2026-12-22T13:45:21Z] error[UNRESOLVED_IMPORT]: imported name `UI` could not be found
///  --> /game/r6/scripts/Mod/a.reds:3:1
///   |
/// 3 | import Codeware.UI.*
///   | ^^^^^^^^^^^^^^^^^^^^
/// ```
fn errors(output: &str, scripts: &Path) -> BTreeMap<PathBuf, ScriptErrors> {
    let root = format!("{}/", scripts.to_string_lossy());
    let mut found: BTreeMap<PathBuf, ScriptErrors> = BTreeMap::new();
    let mut message = None;
    // The file of an import that wasn't found, until its line is shown.
    let mut import_in = None;
    for line in output.lines() {
        if line.contains("error[") || line.contains("warning[") {
            import_in = line.contains("error[UNRESOLVED_IMPORT]").then(PathBuf::new);
        } else if let Some(rel) = import_in.as_ref().filter(|rel| !rel.as_os_str().is_empty())
            && let Some((_, source)) = line.split_once(" | ")
            && let Some(path) = source.trim_start().strip_prefix("import ")
        {
            let module = path.split(['.', ';', ' ']).next().unwrap_or_default();
            if let Some(errors) = found.get_mut(rel).filter(|_| !module.is_empty()) {
                errors.missing.insert(module.to_string());
            }
            import_in = None;
        }
        if let Some((_, rest)) = line.split_once("error[") {
            message = rest.split_once("]: ").map(|(_, m)| m.trim().to_string());
        } else if line.contains("warning[") {
            message = None;
        } else if let Some(place) = line.trim_start().strip_prefix("--> ")
            && let Some(message) = message.take()
        {
            // path:line:column
            let mut parts = place.trim_end().rsplitn(3, ':');
            let path = parts.nth(2).unwrap_or(place);
            if let Some(rel) = path.strip_prefix(&root) {
                found.entry(PathBuf::from(rel)).or_default().add(ScriptErrors { first: message, missing: BTreeSet::new() });
                import_in = import_in.map(|_| PathBuf::from(rel));
            }
        }
    }
    found
}

/// Whose script `rel` (below `r6/scripts`) is: the mod's index, or for one
/// the user put there, its folder.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Owner {
    Mod(usize),
    Own(PathBuf),
}

fn owner(rel: &Path, mods: &[DeployedMod]) -> Owner {
    // The last of them wins a file several mods have.
    match mods.iter().rposition(|m| m.staging.join(SCRIPTS).join(rel).is_file()) {
        Some(ix) => Owner::Mod(ix),
        None => Owner::Own(rel.iter().next().map(PathBuf::from).unwrap_or_default()),
    }
}

/// Compile the deployed scripts. Mods whose scripts have errors are left out,
/// so one that needs something the Mac version doesn't have doesn't take the
/// others with it.
pub(crate) fn after_deploy(ctx: &DeployContext) -> Result<PostDeploy> {
    let game_dir = ctx.game_dir;
    restore(game_dir)?;
    let mut post = PostDeploy::default();
    let scripts = game_dir.join(SCRIPTS);
    let all = scripts_in(&scripts);
    if all.is_empty() {
        return Ok(post);
    }
    let Some(compiler) = compiler(game_dir, ctx.app_data) else {
        post.notices.push((
            Level::Warning,
            "Script mods are off: the redscript compiler could not be downloaded. Apply again to retry.".into(),
        ));
        return Ok(post);
    };
    let owners: Vec<Owner> = all.iter().map(|rel| owner(rel, ctx.mods)).collect();
    let mut left_out: BTreeMap<Owner, ScriptErrors> = BTreeMap::new();
    // From a copy: the compiler updates old scripts in place, and the
    // deployed ones are the mods' own files. Its logs stay out of the game too.
    let copy = ctx.game_data.join("compiled-scripts");
    let copied = copy.join(SCRIPTS);
    let programs = copy.join("programs");
    answer_windows(&programs).context("preparing to compile the scripts")?;
    let run = loop {
        let rest: Vec<&PathBuf> = all.iter().zip(&owners).filter(|(_, o)| !left_out.contains_key(o)).map(|(rel, _)| rel).collect();
        if rest.is_empty() {
            break None;
        }
        copy_scripts(&scripts, &copied, &rest).context("copying the scripts to compile")?;
        let run = compile(&compiler, &copied, game_dir, &programs)?;
        let before = left_out.len();
        if !run.ok {
            for (rel, errors) in errors(&run.output, &copied) {
                left_out.entry(owner(&rel, ctx.mods)).or_default().add(errors);
            }
        }
        if left_out.len() == before {
            break Some(run);
        }
    };
    let _ = fs::remove_dir_all(&copy);
    let failed = run.as_ref().filter(|r| !r.ok);
    let compiled = run.is_some() && failed.is_none();
    if let Some(run) = failed {
        tracing::warn!("redscript: {}", run.output.trim());
    }
    if !compiled {
        restore(game_dir)?;
    }

    let mut names = BTreeSet::new();
    for (owner, errors) in &left_out {
        let name = match owner {
            Owner::Mod(ix) => ctx.mods[*ix].name.to_string(),
            Owner::Own(path) => format!("{SCRIPTS}/{}", path.display()),
        };
        tracing::warn!("scripts of {name} left out: {errors}");
        names.insert(format!("{name}: {errors}"));
    }
    if !names.is_empty() {
        let lead = match (compiled, names.len()) {
            (true, 1) => "The scripts of 1 mod don't work in the Mac version and were left out:".to_string(),
            (true, n) => format!("The scripts of {n} mods don't work in the Mac version and were left out:"),
            (false, _) => "Script mods are off, their scripts don't work in the Mac version:".to_string(),
        };
        post.notices.push((Level::Warning, format!("{lead}\n{}", names.into_iter().collect::<Vec<_>>().join("\n"))));
    } else if let Some(run) = failed {
        let reason = run.output.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no reason given").trim().to_string();
        post.notices.push((Level::Warning, format!("Script mods are off: redscript failed.\n{reason}")));
    }
    Ok(post)
}

/// Make `to` hold `files` of `from`, and nothing else.
fn copy_scripts(from: &Path, to: &Path, files: &[&PathBuf]) -> io::Result<()> {
    match fs::remove_dir_all(to) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    for rel in files {
        let target = to.join(rel);
        if let Some(dir) = target.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::copy(from.join(rel), target)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, content: impl AsRef<[u8]>) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// Note the compiled file's time as the compiler does.
    fn note_written(game: &Path) {
        let modified = fs::metadata(game.join(CACHE)).unwrap().modified().unwrap();
        fs::write(game.join(WRITTEN), nanos(modified).unwrap().to_le_bytes()).unwrap();
    }

    fn cache(game: &Path) -> String {
        fs::read_to_string(game.join(CACHE)).unwrap()
    }

    #[test]
    fn restoring_brings_the_games_own_file_back() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();
        write(&game.join(CACHE), "stock");
        restore(game).unwrap();
        assert_eq!(cache(game), "stock", "nothing was compiled");

        // Compiled by us.
        write(&game.join(BACKUP), "stock");
        write(&game.join(CACHE), "compiled");
        note_written(game);
        restore(game).unwrap();
        assert_eq!(cache(game), "stock");
        assert!(!game.join(BACKUP).exists() && !game.join(WRITTEN).exists());

        // The compiler was stopped before it noted the time.
        write(&game.join(BACKUP), "stock");
        write(&game.join(CACHE), "half");
        write(&game.join(WRITTEN), "");
        restore(game).unwrap();
        assert_eq!(cache(game), "stock");
    }

    #[test]
    fn a_game_update_is_not_undone() {
        let tmp = tempfile::tempdir().unwrap();
        let game = tmp.path();
        write(&game.join(BACKUP), "stock 2.5.0");
        write(&game.join(CACHE), "compiled");
        note_written(game);
        write(&game.join(CACHE), "stock 2.5.1");
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        fs::File::options().write(true).open(game.join(CACHE)).unwrap().set_modified(later).unwrap();
        restore(game).unwrap();
        assert_eq!(cache(game), "stock 2.5.1");
        assert!(!game.join(BACKUP).exists() && !game.join(WRITTEN).exists());
    }

    /// What redscript 1.0.5 prints for a mod that needs Codeware.
    #[test]
    fn errors_name_their_files() {
        let output = "[INFO - 2026-12-22T13:45:20Z] Compiling 2 files:\nr6/scripts/A/a.reds\n\
            [WARN - 2026-12-22T13:45:21Z] warning[UNUSED]: unused\n --> /g/r6/scripts/Fine/w.reds:1:1\n  |\n\
            [ERROR - 2026-12-22T13:45:21Z] error[UNRESOLVED_IMPORT]: imported name `Localization` could not be found\n \
            --> /g/r6/scripts/A/a.reds:2:1\n  |\n2 | import Codeware.Localization.*\n  | ^^^\n\n\
            [ERROR - 2026-12-22T13:45:21Z] error[UNRESOLVED_TYPE]: `X` is not a known type\n --> /g/r6/scripts/A/a.reds:3:24\n\
            [ERROR - 2026-12-22T13:45:21Z] error[UNRESOLVED_TYPE]: `Y` is not a known type\n --> /g/r6/scripts/B: C/b.reds:3:24\n\
            [ERROR - 2026-12-22T13:45:21Z] Compilation failed: fatal errors found\n";
        let found = errors(output, Path::new("/g/r6/scripts"));
        let found: Vec<(String, String)> = found.iter().map(|(p, e)| (p.to_string_lossy().into_owned(), e.to_string())).collect();
        let expected = [("A/a.reds", "needs Codeware"), ("B: C/b.reds", "`Y` is not a known type")];
        assert_eq!(found, expected.map(|(p, e)| (p.to_string(), e.to_string())));
    }

    /// Equipment-EX: the first of its files only says that `Print` is missing.
    #[test]
    fn a_mod_needs_what_any_of_its_scripts_imports() {
        let output = "[ERROR - now] error[UNRESOLVED_REF]: `Print` is not defined\n --> /g/r6/scripts/EquipmentEx/a.reds:5:3\n  |\n5 |   Print(x);\n\n\
            [ERROR - now] error[UNRESOLVED_IMPORT]: imported name `UI` could not be found\n --> /g/r6/scripts/EquipmentEx/b.reds:3:1\n  |\n\
            3 | import Codeware.UI.*\n  | ^^^\n\n\
            [ERROR - now] error[UNRESOLVED_IMPORT]: imported name `Other` could not be found\n --> /g/r6/scripts/EquipmentEx/b.reds:4:1\n  |\n\
            4 | import Other.{A, B}\n  | ^^^\n";
        let mut whole = ScriptErrors::default();
        for (_, e) in errors(output, Path::new("/g/r6/scripts")) {
            whole.add(e);
        }
        assert_eq!(whole.to_string(), "needs Codeware and Other");
    }

    #[test]
    fn a_wrong_download_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let error = unpack(b"not redscript", tmp.path()).unwrap_err();
        assert!(error.to_string().contains("isn't the expected file"), "{error:#}");
        assert!(!tmp.path().join("tools").exists());
    }

    /// A stand-in for the compiler with its files and output: a script that
    /// has "bad" in it is an error, one with "old" too unless the user agrees
    /// to have it updated, and the result lists what was compiled.
    #[cfg(unix)]
    fn fake_compiler(app_data: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let compiler = compiler_folder(app_data).join(COMPILER);
        write(
            &compiler,
            r#"#!/bin/sh
dialogs="$PATH"
export PATH=/usr/bin:/bin
scripts="$2"; cache="$3"
if grep -rq old "$scripts" && [ "$("$dialogs/osascript" -e 'display dialog "Migrate?"')" = "button returned:OK" ]; then
  grep -rl old "$scripts" | while read -r f; do sed -i.orig s/old/new/ "$f"; rm "$f.orig"; done
fi
: > "$cache.ts"
[ -f "$cache.bk" ] || cp "$cache" "$cache.bk"
failed=0
for f in $(cd "$scripts" && find . -name '*.reds' | sed 's|^\./||' | sort); do
  if grep -qE 'bad|old' "$scripts/$f"; then
    echo "[ERROR - now] error[E]: $(cat "$scripts/$f")"; echo " --> $scripts/$f:1:1"; failed=1
  fi
done
[ $failed = 0 ] || { echo "Compilation failed" >&2; exit 1; }
{ cat "$cache.bk"; cd "$scripts" && find . -name '*.reds' | sed 's|^\./||' | sort; } > "$cache.new" && mv "$cache.new" "$cache"
"#,
        );
        fs::set_permissions(&compiler, fs::Permissions::from_mode(0o755)).unwrap();
        write(&compiler_folder(app_data).join(COMPILER_LIBRARY), "");
    }

    #[cfg(unix)]
    #[test]
    fn mods_with_errors_are_left_out_and_the_others_compiled() {
        let tmp = tempfile::tempdir().unwrap();
        let (game, data) = (tmp.path().join("game"), tmp.path().join("data"));
        write(&game.join(CACHE), "stock\n");
        fake_compiler(&data);
        // Deployed: two mods of the user's, one of them broken, and a script put there by hand.
        for (m, rel, content) in [
            ("good", "Good/a.reds", "fine"),
            ("codeware", "Needs/a.reds", "bad: needs Codeware"),
            ("codeware", "Needs/b.reds", "fine"),
        ] {
            write(&tmp.path().join("staging").join(m).join(SCRIPTS).join(rel), content);
            write(&game.join(SCRIPTS).join(rel), content);
        }
        write(&game.join(SCRIPTS).join("ByHand/x.reds"), "fine");
        let staging = |m: &str| tmp.path().join("staging").join(m);
        let (good, codeware) = (staging("good"), staging("codeware"));
        let mods = [
            DeployedMod { id: "good", name: "Good Mod", mod_type: "", staging: &good },
            DeployedMod { id: "codeware", name: "Codeware Mod", mod_type: "", staging: &codeware },
        ];
        let ctx = DeployContext::simple(&game, &mods, &data);
        let post = after_deploy(&ctx).unwrap();
        assert_eq!(cache(&game), "stock\nByHand/x.reds\nGood/a.reds\n");
        let [(Level::Warning, text)] = post.notices.as_slice() else { panic!("{:?}", post.notices) };
        assert_eq!(text, "The scripts of 1 mod don't work in the Mac version and were left out:\nCodeware Mod: bad: needs Codeware");
        assert!(game.join(SCRIPTS).join("Needs/a.reds").is_file(), "the mod's files stay");
        assert!(!data.join("compiled-scripts").exists());

        // Only the broken one is left: the game gets its own file back.
        for rel in ["Good", "ByHand"] {
            fs::remove_dir_all(game.join(SCRIPTS).join(rel)).unwrap();
        }
        let post = after_deploy(&ctx).unwrap();
        assert_eq!(cache(&game), "stock\n");
        assert!(!game.join(BACKUP).exists());
        assert!(post.notices[0].1.starts_with("Script mods are off"), "{:?}", post.notices);

        // Without scripts nothing is compiled.
        fs::remove_dir_all(game.join(SCRIPTS)).unwrap();
        assert!(after_deploy(&ctx).unwrap().notices.is_empty());
        assert_eq!(cache(&game), "stock\n");
    }

    /// Mods made for redscript 0.5: the compiler updates them once it is told to.
    #[cfg(unix)]
    #[test]
    fn scripts_for_an_older_redscript_are_updated_in_the_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let (game, data) = (tmp.path().join("game"), tmp.path().join("data"));
        write(&game.join(CACHE), "stock\n");
        fake_compiler(&data);
        write(&game.join(SCRIPTS).join("Old/a.reds"), "old");
        let post = after_deploy(&DeployContext::simple(&game, &[], &data)).unwrap();
        assert!(post.notices.is_empty(), "{:?}", post.notices);
        assert_eq!(cache(&game), "stock\nOld/a.reds\n");
        assert_eq!(fs::read_to_string(game.join(SCRIPTS).join("Old/a.reds")).unwrap(), "old", "the mod's file stays as it is");
        assert!(!data.join("compiled-scripts").exists());
    }

    #[test]
    fn without_the_compiler_scripts_stay_off_and_the_user_is_told() {
        let tmp = tempfile::tempdir().unwrap();
        let (game, data) = (tmp.path().join("game"), tmp.path().join("data"));
        write(&game.join(CACHE), "stock");
        write(&game.join(SCRIPTS).join("A/a.reds"), "x");
        assert!(needs_download(&game, &data, std::iter::empty()));
        let post = after_deploy(&DeployContext::simple(&game, &[], &data)).unwrap();
        assert!(post.notices[0].1.contains("could not be downloaded"), "{:?}", post.notices);
        assert_eq!(cache(&game), "stock");

        // A mod about to be deployed counts too; no scripts, no download.
        let none = tmp.path().join("none");
        assert!(needs_download(&none, &data, [game.as_path()].into_iter()));
        assert!(!needs_download(&none, &data, std::iter::empty()));
    }

    /// With the real compiler and the game's own script file (both only on
    /// the user's Mac): `VORTEX_RS_SCC` is the downloaded zip
    /// (`DOWNLOAD`) or `tools/redscript-…-macos` in the app's data, and `VORTEX_RS_REDSCRIPTS` a copy of the stock
    /// `final.redscripts`.
    #[test]
    #[ignore = "needs redscript and the game's script file"]
    fn the_real_compiler_leaves_out_what_does_not_compile() {
        let tmp = tempfile::tempdir().unwrap();
        let (game, data) = (tmp.path().join("game"), tmp.path().join("data"));
        let stock = PathBuf::from(std::env::var_os("VORTEX_RS_REDSCRIPTS").expect("VORTEX_RS_REDSCRIPTS"));
        write(&game.join(CACHE), fs::read(&stock).unwrap());
        let release = PathBuf::from(std::env::var_os("VORTEX_RS_SCC").expect("VORTEX_RS_SCC"));
        if release.is_dir() {
            for file in [COMPILER, COMPILER_LIBRARY] {
                fs::create_dir_all(compiler_folder(&data).join(file).parent().unwrap()).unwrap();
                fs::copy(release.join(file), compiler_folder(&data).join(file)).unwrap();
            }
        } else {
            unpack(&fs::read(release).unwrap(), &data).unwrap();
        }
        write(&game.join(SCRIPTS).join("Good/a.reds"), "public func VortexRsTest() -> Int32 { return 1; }\n");
        write(&game.join(SCRIPTS).join("Needs/a.reds"), "module Needs\nimport Codeware.Localization.*\n");
        let old = "public func VortexRsOld() -> Vector2 { return new Vector2(1.0, 1.0); }\n";
        write(&game.join(SCRIPTS).join("Old/a.reds"), old);
        let ctx = DeployContext::simple(&game, &[], &data);
        let post = after_deploy(&ctx).unwrap();
        let text = "The scripts of 1 mod don't work in the Mac version and were left out:\nr6/scripts/Needs: needs Codeware";
        assert_eq!(post.notices, [(Level::Warning, text.to_string())]);
        let compiled = fs::read(game.join(CACHE)).unwrap();
        assert!(compiled.windows(12).any(|w| w == b"VortexRsTest"));
        assert!(compiled.windows(11).any(|w| w == b"VortexRsOld"), "written for redscript 0.5");
        assert_eq!(fs::read_to_string(game.join(SCRIPTS).join("Old/a.reds")).unwrap(), old);
        assert!(!game.join("r6/logs").exists());
        restore(&game).unwrap();
        assert!(fs::read(game.join(CACHE)).unwrap() == fs::read(&stock).unwrap(), "the game's own file is back");
    }
}
