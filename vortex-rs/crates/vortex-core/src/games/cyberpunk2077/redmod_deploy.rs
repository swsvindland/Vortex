//! Port of `redmod.deploy.ts` and `redmodding.metadata.ts`, plus the deploy
//! step of `load_order.ts` (`deployREDmodLoadOrder`) and the folder setup of
//! `redmodding.ts`: write `V2077/modlist.txt` and run the game's `redMod.exe`
//! to build the REDmods into `r6/cache/modded`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, anyhow};

use super::layouts::REDMOD_SCRIPTS_MODDED_DIR;
use crate::runtime::shown_to;
use super::load_order::{WINDOWS_LINE_ENDING, mod_list_on_disk, now_millis, write_file_atomically};

/// `V2077_DIR`: the extension's own folder in the game folder.
const V2077_DIR: &str = "V2077";
/// `V2077_LOAD_ORDER_DIR`.
const V2077_LOAD_ORDER_DIR: &str = "V2077/Load Order";
/// `V2077_MODLIST_PATH`.
const V2077_MODLIST_PATH: &str = "V2077/modlist.txt";
/// `REDMODDING_REQUIRED_DIR_FOR_MODS`.
const REDMODDING_REQUIRED_DIR_FOR_MODS: &str = "mods";
/// `REDMODDING_RTTI_METADATA_FILE_PATH`.
const REDMODDING_RTTI_METADATA_FILE_PATH: &str = "tools/redmod/metadata.json";
/// `REDlauncherExeRelativePath`.
const RED_LAUNCHER_EXE: &str = "REDprelauncher.exe";
/// `REDdeployExeRelativePath`.
const RED_DEPLOY_EXE: &str = "tools/redmod/bin/redMod.exe";

const REDMOD_DEPLOY_FAILED_LINE: &str = "Commandlet deploy has failed.";
const REDMOD_STAGE_LINE_PREFIX: &str = "[DEPLOY]";
/// STATUS_CONTROL_C_EXIT: the console was closed or interrupted.
const REDMOD_INTERRUPTED_EXIT_CODE: u32 = 0xC000_013A;

/// `CREATE_NO_WINDOW`, so no console flashes up.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A game-relative path with native separators (upstream joins with win32 paths).
fn in_game(game_dir: &Path, relative: &str) -> PathBuf {
    crate::spelling::on_disk(game_dir, relative)
}

/// What a finished redMod run said.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DeployOutcome {
    pub exit_code: Option<i32>,
    pub output: String,
}

/// `redmodFailureReason`: redMod prints its reason as the last line before
/// it reports the failure.
pub(crate) fn failure_reason(outcome: &DeployOutcome) -> String {
    // Node reports Windows exit codes unsigned.
    let code = outcome.exit_code.map(|c| c as u32);
    if code == Some(REDMOD_INTERRUPTED_EXIT_CODE) {
        return "REDmod was interrupted".to_string();
    }
    let lines: Vec<&str> = outcome.output.split('\n').map(str::trim).collect();
    let failed_at = lines
        .iter()
        .position(|line| *line == REDMOD_DEPLOY_FAILED_LINE)
        .unwrap_or(0);
    let reason = lines[..failed_at]
        .iter()
        .rev()
        .find(|line| !line.is_empty());
    match reason {
        Some(reason) if !reason.starts_with(REDMOD_STAGE_LINE_PREFIX) => reason.to_string(),
        _ => format!(
            "REDmod exited with code {}",
            code.map_or_else(|| "null".to_string(), |c| c.to_string())
        ),
    }
}

/// `redmodDeployArgs`: the root is a separate argument, every other flag uses `=`.
pub(crate) fn deploy_args(game_dir: &Path) -> Vec<String> {
    vec![
        "deploy".to_string(),
        "-reportProgress".to_string(),
        "-root".to_string(),
        shown_to(game_dir, game_dir),
        format!(
            "-rttiSchemaPath={}",
            shown_to(game_dir, &in_game(game_dir, REDMODDING_RTTI_METADATA_FILE_PATH))
        ),
        format!("-modlist={}", shown_to(game_dir, &mod_list_path(game_dir))),
    ]
}

/// The REDmod modlist redMod reads (`V2077_MODLIST_PATH`).
pub(crate) fn mod_list_path(game_dir: &Path) -> PathBuf {
    in_game(game_dir, V2077_MODLIST_PATH)
}

/// `redmodDeployExe`.
pub(crate) fn deploy_exe(game_dir: &Path) -> PathBuf {
    in_game(game_dir, RED_DEPLOY_EXE)
}

/// `redmodToolingIsInstalled`: both the launcher and redMod must be there.
pub(crate) fn tooling_is_installed(game_dir: &Path) -> bool {
    [RED_LAUNCHER_EXE, RED_DEPLOY_EXE]
        .iter()
        .all(|file| in_game(game_dir, file).exists())
}

/// `redmodDeployedFilesNeedRebuilding`: redMod rebuilds what changed, but
/// doesn't notice a reordering on its own.
pub(crate) fn deployed_files_need_rebuilding(previous: &[String], next: &[String]) -> bool {
    let mut previous_sorted = previous.to_vec();
    let mut next_sorted = next.to_vec();
    previous_sorted.sort();
    next_sorted.sort();
    previous_sorted == next_sorted && previous != next
}

/// `removeDeployedREDmodFiles`: failures are logged, the deploy goes on.
fn remove_deployed_files(game_dir: &Path) {
    let dir = in_game(game_dir, REDMOD_SCRIPTS_MODDED_DIR);
    tracing::info!("Removing deployed REDmod files in {}", dir.display());
    let removed = match fs::remove_dir_all(&dir) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => fs::create_dir_all(&dir),
    };
    if let Err(err) = removed {
        tracing::warn!("Unable to remove deployed REDmod files, deploying anyway: {err}");
    }
}

/// `runREDmodDeploy`: no shell and no window; stdout and stderr collected.
fn run_deploy(game_dir: &Path) -> Result<DeployOutcome> {
    let exe = deploy_exe(game_dir);
    let args = deploy_args(game_dir);
    tracing::debug!("Running {} {}", exe.display(), args.join(" "));

    let mut command = crate::runtime::program(game_dir, &exe, &args, exe.parent().unwrap_or(game_dir))?;
    command.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command
        .output()
        .with_context(|| format!("Couldn't run {}", exe.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(DeployOutcome {
        exit_code: output.status.code(),
        output: text.trim().to_string(),
    })
}

/// `setupFunctionToRunAtExtensionInit` / `setupREDmodding`: the folders the
/// extension and REDmod expect. Failures are only logged, as upstream.
pub(crate) fn ensure_dirs(game_dir: &Path) {
    for dir in [
        V2077_DIR,
        REDMODDING_REQUIRED_DIR_FOR_MODS,
        REDMOD_SCRIPTS_MODDED_DIR,
        V2077_LOAD_ORDER_DIR,
    ] {
        if let Err(err) = fs::create_dir_all(in_game(game_dir, dir)) {
            tracing::warn!(
                "Unable to create or access {dir} under {}: {err}",
                game_dir.display()
            );
        }
    }
}

/// `deployREDmodLoadOrder`: writes the modlist, clears `r6/cache/modded`
/// when the order changed (or the old modlist is unreadable), and runs redMod.
///
/// Skipped when the tooling is missing. Also skipped when there are no
/// REDmods now and none were deployed before: upstream would still run
/// redMod (on game launch), which then has nothing to do.
pub(crate) fn deploy(game_dir: &Path, next_mod_list: &[String]) -> Result<()> {
    if !tooling_is_installed(game_dir) {
        tracing::info!("REDmod tooling isn't installed, not deploying REDmods");
        return Ok(());
    }
    let mod_list_path = mod_list_path(game_dir);
    let previous = mod_list_on_disk(&mod_list_path);
    if next_mod_list.is_empty() && previous.as_deref().is_some_and(<[String]>::is_empty) {
        tracing::debug!("No REDmods to deploy and none deployed before");
        return Ok(());
    }

    let deploy_id = now_millis();
    tracing::info!("Starting REDmod deployment {deploy_id}!");
    write_file_atomically(
        &mod_list_path,
        deploy_id,
        &next_mod_list.join(WINDOWS_LINE_ENDING),
    )?;

    if previous
        .as_deref()
        .is_none_or(|previous| deployed_files_need_rebuilding(previous, next_mod_list))
    {
        remove_deployed_files(game_dir);
    }

    let outcome = run_deploy(game_dir)?;
    if !outcome.output.is_empty() {
        if outcome.exit_code == Some(0) {
            tracing::debug!("redMod said: {}", outcome.output);
        } else {
            tracing::warn!("redMod said: {}", outcome.output);
        }
    }
    if outcome.exit_code != Some(0) {
        let reason = failure_reason(&outcome);
        tracing::error!("REDmod deployment {deploy_id} failed: {reason}");
        return Err(anyhow!(reason));
    }
    tracing::info!("REDmod deployment {deploy_id} complete!");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(exit_code: i32, output: &str) -> DeployOutcome {
        DeployOutcome {
            exit_code: Some(exit_code),
            output: output.to_string(),
        }
    }

    #[test]
    fn failure_reasons() {
        assert_eq!(
            failure_reason(&outcome(0xC000_013Au32 as i32, "")),
            "REDmod was interrupted"
        );
        assert_eq!(
            failure_reason(&outcome(
                1,
                "[DEPLOY] Starting\r\nScript compilation failed: foo.script\r\nCommandlet deploy has failed.\r\n"
            )),
            "Script compilation failed: foo.script"
        );
        assert_eq!(
            failure_reason(&outcome(
                1,
                "[DEPLOY] Archives\nCommandlet deploy has failed."
            )),
            "REDmod exited with code 1"
        );
        assert_eq!(
            failure_reason(&outcome(2, "some output")),
            "REDmod exited with code 2"
        );
    }

    #[test]
    fn deploy_arguments() {
        let game = Path::new("C:/Games/Cyberpunk 2077");
        let args = deploy_args(game);
        assert_eq!(
            &args[..4],
            [
                "deploy",
                "-reportProgress",
                "-root",
                &game.display().to_string()
            ]
        );
        assert_eq!(
            args[4],
            format!(
                "-rttiSchemaPath={}",
                game.join("tools")
                    .join("redmod")
                    .join("metadata.json")
                    .display()
            )
        );
        assert_eq!(
            args[5],
            format!(
                "-modlist={}",
                game.join("V2077").join("modlist.txt").display()
            )
        );
        assert_eq!(
            deploy_exe(game),
            game.join("tools")
                .join("redmod")
                .join("bin")
                .join("redMod.exe")
        );
    }

    #[test]
    fn rebuilds_only_for_reorders() {
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert!(deployed_files_need_rebuilding(
            &list(&["a", "b"]),
            &list(&["b", "a"])
        ));
        assert!(!deployed_files_need_rebuilding(
            &list(&["a", "b"]),
            &list(&["a", "b"])
        ));
        assert!(!deployed_files_need_rebuilding(
            &list(&["a"]),
            &list(&["a", "b"])
        ));
    }

    #[test]
    fn reorder_writes_the_modlist_and_clears_deployed_files() {
        let game = tempfile::tempdir().unwrap();
        let at = |relative: &str| in_game(game.path(), relative);
        // Empty stand-ins: present for the tooling check, but they can't run.
        fs::create_dir_all(at("tools/redmod/bin")).unwrap();
        fs::write(at(RED_DEPLOY_EXE), "").unwrap();
        fs::write(at(RED_LAUNCHER_EXE), "").unwrap();
        fs::create_dir_all(at(V2077_DIR)).unwrap();
        fs::write(at(V2077_MODLIST_PATH), "A\r\nB").unwrap();
        fs::create_dir_all(at(REDMOD_SCRIPTS_MODDED_DIR)).unwrap();
        fs::write(at("r6/cache/modded/stale.bin"), "").unwrap();

        let error = deploy(game.path(), &["B".to_string(), "A".to_string()]).unwrap_err();
        // On Linux it would run in the game's Proton, and the game isn't in Steam.
        let expected = if cfg!(not(target_os = "linux")) { "Couldn't run" } else { "Only Windows games installed through Steam" };
        assert!(error.to_string().starts_with(expected), "{error:#}");
        assert_eq!(
            fs::read_to_string(at(V2077_MODLIST_PATH)).unwrap(),
            "B\r\nA"
        );
        assert!(at(REDMOD_SCRIPTS_MODDED_DIR).is_dir());
        assert!(!at("r6/cache/modded/stale.bin").exists());
    }

    #[test]
    fn nothing_happens_without_tooling() {
        let game = tempfile::tempdir().unwrap();
        deploy(game.path(), &["Foo".to_string()]).unwrap();
        assert!(!game.path().join(V2077_MODLIST_PATH).exists());
    }
}
