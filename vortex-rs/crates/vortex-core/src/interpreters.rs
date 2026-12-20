//! Tools that are scripts (upstream `common-interpreters`): a `.jar` runs
//! with Java, a `.py` with Python, a `.vbs` with `cscript`, a `.cmd` or
//! `.bat` in a console that stays open (`cmd /K`). Without Java or Python
//! the tool can't start: "Java isn't installed" / "Python isn't installed",
//! with where to get it.

use std::path::{Path, PathBuf};

use crate::tools::Launch;

/// The interpreter a script needs isn't there (upstream `MissingInterpreter`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingInterpreter {
    pub message: &'static str,
    pub url: &'static str,
}

impl std::fmt::Display for MissingInterpreter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for MissingInterpreter {}

/// What runs a script: the program and the arguments before the script's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interpreted {
    pub program: PathBuf,
    /// Arguments before the script's own (the script is among them).
    pub args: Vec<String>,
    /// `cmd /K`: the script and its arguments go on the command line as they are.
    pub console: bool,
}

/// Where programs are found: `JAVA_HOME`, `PATH`, `windir`.
pub struct Env {
    pub java_home: Option<PathBuf>,
    pub path: Option<std::ffi::OsString>,
    pub windir: Option<PathBuf>,
}

impl Env {
    pub fn current() -> Self {
        Env {
            java_home: std::env::var_os("JAVA_HOME").filter(|v| !v.is_empty()).map(PathBuf::from),
            path: std::env::var_os("PATH"),
            windir: std::env::var_os("windir").or_else(|| std::env::var_os("SystemRoot")).map(PathBuf::from),
        }
    }

    /// `name` in a folder of `PATH` (upstream `which`).
    fn which(&self, name: &str) -> Option<PathBuf> {
        let exe = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        std::env::split_paths(self.path.as_ref()?).map(|d| d.join(&exe)).find(|p| p.is_file())
    }
}

/// How to run `script`, `None` when it is a program itself.
pub fn interpreter_for(script: &Path, env: &Env) -> Option<Result<Interpreted, MissingInterpreter>> {
    let ext = script.extension()?.to_string_lossy().to_lowercase();
    let script_arg = script.to_string_lossy().into_owned();
    let found = |program: PathBuf, mut args: Vec<String>| {
        args.push(script_arg.clone());
        Ok(Interpreted { program, args, console: false })
    };
    Some(match ext.as_str() {
        "jar" => {
            // Upstream takes `JAVA_HOME` only; Java on `PATH` works too here.
            let java = env
                .java_home
                .as_ref()
                .map(|home| home.join("bin").join(format!("java{}", std::env::consts::EXE_SUFFIX)))
                .filter(|p| p.is_file())
                .or_else(|| env.which("java"));
            match java {
                Some(java) => found(java, vec!["-jar".into()]),
                None => Err(MissingInterpreter { message: "Java isn't installed", url: "https://www.java.com/de/download/" }),
            }
        }
        "py" => match env.which("python").or_else(|| env.which("python3")) {
            Some(python) => found(python, Vec::new()),
            None => Err(MissingInterpreter { message: "Python isn't installed", url: "https://www.python.org/downloads/" }),
        },
        "vbs" => {
            let windir = env.windir.clone().unwrap_or_else(|| PathBuf::from("C:\\Windows"));
            found(windir.join("system32").join("cscript.exe"), Vec::new())
        }
        "cmd" | "bat" if cfg!(windows) => Ok(Interpreted { program: PathBuf::from("cmd.exe"), args: vec!["/K".into(), script_arg], console: true }),
        _ => return None,
    })
}

/// The command that starts the tool, and the program to watch for.
pub fn command(launch: &Launch) -> Result<(std::process::Command, PathBuf), MissingInterpreter> {
    let Some(found) = interpreter_for(&launch.exe, &Env::current()) else {
        return Ok((launch.command(), launch.exe.clone()));
    };
    let found = found?;
    let mut command = std::process::Command::new(&found.program);
    if found.console {
        // `cmd /K ""<script>" <args>"`: cmd drops the outer quotes and runs the rest as typed.
        let mut line = format!("\"{}\"", launch.exe.display());
        for a in &launch.args {
            line.push(' ');
            line.push_str(&crate::tools::join_command_line(std::slice::from_ref(a)));
        }
        raw_args(&mut command, "/K", &line);
    } else {
        command.args(&found.args).args(&launch.args);
    }
    command.current_dir(&launch.cwd).envs(&launch.env);
    Ok((command, found.program))
}

impl crate::engine::Engine {
    /// Upstream's "Failed to run tool" error, with where to get the interpreter.
    pub(crate) fn missing_interpreter(&self, missing: &MissingInterpreter) {
        use crate::engine::{Level, NoteAction, NoteCommand};
        let download = NoteAction { label: "Download".into(), command: NoteCommand::OpenUrl(missing.url.to_string()) };
        self.send_note(
            crate::notifications::Note::new(Level::Error, format!("{}\n{}", missing.message, missing.url))
                .title("Failed to run tool")
                .actions(vec![download]),
        );
    }
}

#[cfg(windows)]
fn raw_args(command: &mut std::process::Command, switch: &str, line: &str) {
    use std::os::windows::process::CommandExt;
    command.arg(switch).raw_arg(format!("\"{line}\""));
}

#[cfg(not(windows))]
fn raw_args(command: &mut std::process::Command, switch: &str, line: &str) {
    command.arg(switch).arg(line);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(dir: &Path) -> Env {
        Env { java_home: None, path: Some(dir.as_os_str().to_owned()), windir: Some(PathBuf::from("C:\\Windows")) }
    }

    #[test]
    fn scripts_get_their_interpreter() {
        let dir = tempfile::tempdir().unwrap();
        let none = env(&dir.path().join("empty"));
        assert!(interpreter_for(Path::new("C:/Tools/xEdit.exe"), &none).is_none());
        assert!(interpreter_for(Path::new("C:/Tools/noext"), &none).is_none());
        assert_eq!(
            interpreter_for(Path::new("C:/Tools/patch.jar"), &none).unwrap().unwrap_err(),
            MissingInterpreter { message: "Java isn't installed", url: "https://www.java.com/de/download/" }
        );
        assert_eq!(interpreter_for(Path::new("C:/Tools/a.PY"), &none).unwrap().unwrap_err().message, "Python isn't installed");
        let vbs = interpreter_for(Path::new("C:/Tools/a.vbs"), &none).unwrap().unwrap();
        assert_eq!(vbs.program, Path::new("C:\\Windows").join("system32").join("cscript.exe"));
        assert_eq!(vbs.args, ["C:/Tools/a.vbs"]);
        // Java from JAVA_HOME, Python from PATH.
        let exe = std::env::consts::EXE_SUFFIX;
        std::fs::create_dir_all(dir.path().join("jdk/bin")).unwrap();
        std::fs::write(dir.path().join(format!("jdk/bin/java{exe}")), "").unwrap();
        std::fs::write(dir.path().join(format!("python{exe}")), "").unwrap();
        let some = Env { java_home: Some(dir.path().join("jdk")), ..env(dir.path()) };
        let jar = interpreter_for(Path::new("C:/Tools/patch.jar"), &some).unwrap().unwrap();
        assert_eq!(jar.program, dir.path().join("jdk/bin").join(format!("java{exe}")));
        assert_eq!(jar.args, ["-jar", "C:/Tools/patch.jar"]);
        let py = interpreter_for(Path::new("C:/Tools/a.py"), &some).unwrap().unwrap();
        assert_eq!(py.program, dir.path().join(format!("python{exe}")));
    }

    #[cfg(windows)]
    #[test]
    fn batch_files_run_in_a_console() {
        let launch = Launch {
            exe: PathBuf::from("C:\\My Tools\\run it.bat"),
            args: vec!["-x".into(), "two words".into()],
            cwd: PathBuf::from("C:\\My Tools"),
            env: Default::default(),
            shell: false,
        };
        let (command, program) = command(&launch).unwrap();
        assert_eq!(program, Path::new("cmd.exe"));
        let args: Vec<String> = command.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args, ["/K", "\"\"C:\\My Tools\\run it.bat\" -x \"two words\"\""]);
        assert_eq!(command.get_current_dir(), Some(Path::new("C:\\My Tools")));
    }
}
