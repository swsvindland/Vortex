//! The tools a game knows about (upstream `ITool`, a game's `supportedTools`).
//! Finding them, the user's own tools and running them live in `crate::tools`.

/// A tool a game supports, such as a script extender or an editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolDef {
    pub id: &'static str,
    pub name: &'static str,
    /// Shown where space is short (upstream `shortName`).
    pub short_name: Option<&'static str>,
    /// The executable, relative to where the tool is found. Several when it
    /// depends on what is installed: the first that exists wins (upstream
    /// computes it in `executable(discoveryPath)`, as for BodySlide x64).
    pub executables: &'static [&'static str],
    /// Files that must exist for the tool to count as found.
    pub required_files: &'static [&'static str],
    /// Installed inside the game folder (upstream `relative`): found there.
    /// Other tools are installed anywhere and set by the user.
    pub relative: bool,
    /// Vortex RS waits for it to end before deploying or starting another
    /// exclusive tool (upstream `exclusive`).
    pub exclusive: bool,
    /// Becomes the primary tool, the one Play starts, when found and the user
    /// has not picked one (upstream `defaultPrimary`).
    pub default_primary: bool,
    /// Command line arguments.
    pub parameters: &'static [&'static str],
    /// Run through the shell (upstream `shell`).
    pub shell: bool,
    /// Its program in the game's Linux build, and that one's arguments.
    pub linux: Option<(&'static str, &'static [&'static str])>,
}

impl ToolDef {
    pub const fn new(id: &'static str, name: &'static str, executable: &'static [&'static str]) -> Self {
        ToolDef {
            id,
            name,
            short_name: None,
            executables: executable,
            required_files: executable,
            relative: false,
            exclusive: false,
            default_primary: false,
            parameters: &[],
            shell: false,
            linux: None,
        }
    }

    /// The name to show where space is short.
    pub fn short(&self) -> &'static str {
        self.short_name.unwrap_or(self.name)
    }
}
