//! The tools a curator puts in a collection (port of upstream
//! `collections/tools.ts`, `setUpTools`): when the collection installs, each
//! one becomes a tool of the game, unless the game already has that tool.

use std::path::{Component, Path, PathBuf};

use crate::collections::types::CollectionTool;
use crate::engine::{Engine, Level};
use crate::tools::{self, OnStart, ToolEntry, ToolView};

/// Paths compared the way upstream does: upper case, normalized.
fn normalize(path: &Path) -> String {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out.to_string_lossy().replace('\\', "/").to_uppercase()
}

/// Where the tool's exe is: relative paths are inside the game folder.
pub fn exe_path(tool: &CollectionTool, game_dir: &Path) -> PathBuf {
    let exe = Path::new(&tool.exe);
    if exe.is_absolute() { exe.to_path_buf() } else { game_dir.join(exe) }
}

fn same_args(a: &[String], b: &[String]) -> bool {
    let a: std::collections::BTreeSet<&String> = a.iter().collect();
    let b: std::collections::BTreeSet<&String> = b.iter().collect();
    a == b
}

/// Is `known` the tool the collection brings (upstream `isSameTool`)? The
/// same exe with the same arguments is; another exe is when the names match.
pub fn is_same_tool(known: &ToolView, tool: &CollectionTool, game_dir: &Path) -> bool {
    let Some(path) = &known.path else { return false };
    if normalize(path) == normalize(&exe_path(tool, game_dir)) {
        return same_args(&known.parameters, &tool.args);
    }
    known.name == tool.name
}

/// The collection's tools the game doesn't have yet, as new tool entries.
pub fn new_tools(tools: &[CollectionTool], known: &[ToolView], game_dir: &Path) -> Vec<ToolEntry> {
    let mut added: Vec<ToolEntry> = Vec::new();
    for tool in tools {
        if known.iter().any(|k| is_same_tool(k, tool, game_dir)) || added.iter().any(|a| a.name.as_deref() == Some(tool.name.as_str())) {
            continue;
        }
        added.push(ToolEntry {
            name: Some(tool.name.clone()),
            path: Some(exe_path(tool, game_dir)),
            parameters: Some(tool.args.clone()),
            working_directory: tool.cwd.as_deref().filter(|c| !c.trim().is_empty()).map(PathBuf::from),
            environment: tool.env.clone(),
            hidden: false,
            custom: true,
            manual: true,
            shell: tool.shell,
            exclusive: None,
            on_start: match tool.on_start.as_deref() {
                Some("hide") => OnStart::Hide,
                Some("hide_recover") => OnStart::HideRecover,
                Some("close") => OnStart::Close,
                _ => OnStart::Nothing,
            },
        });
    }
    added
}

impl Engine {
    /// Add a collection's tools to the active game's tools. Returns the
    /// names of those whose exe isn't there (yet).
    pub(crate) fn set_up_collection_tools(&self, tools: &[CollectionTool]) -> Vec<String> {
        if tools.is_empty() {
            return Vec::new();
        }
        let (Some(game), Some(game_dir)) = (self.game(), self.game_dir()) else { return Vec::new() };
        let added = self.mutate(|s| {
            let entries = s.settings.tools.entry(game.id().to_string()).or_default();
            let known = tools::list(game.as_ref(), entries, None);
            let added = new_tools(tools, &known, &game_dir);
            for entry in &added {
                let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
                entries.insert(id, entry.clone());
            }
            added
        });
        if added.is_empty() {
            return Vec::new();
        }
        if let Err(e) = self.snapshot().settings.save(&self.paths) {
            tracing::error!("saving settings: {e:#}");
        }
        self.refresh_tools();
        let missing: Vec<String> =
            added.iter().filter(|t| !t.path.as_ref().is_some_and(|p| p.is_file())).filter_map(|t| t.name.clone()).collect();
        if !missing.is_empty() {
            self.notify(
                Level::Info,
                format!(
                    "Tool not found: the collection you just installed set up tools to be run from the dashboard, however not all were found locally. It's possible that these tools will be available after the next deployment completes, otherwise you may have to edit the configuration for the tool to adjust them to your own setup. ({})",
                    missing.join(", ")
                ),
            );
        }
        missing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str, exe: &str, args: &[&str]) -> CollectionTool {
        CollectionTool { name: name.into(), exe: exe.into(), args: args.iter().map(|a| a.to_string()).collect(), ..Default::default() }
    }

    fn view(id: &str, name: &str, path: Option<&Path>, args: &[&str]) -> ToolView {
        ToolView {
            id: id.into(),
            name: name.into(),
            short_name: name.into(),
            path: path.map(Path::to_path_buf),
            parameters: args.iter().map(|a| a.to_string()).collect(),
            working_directory: None,
            environment: Default::default(),
            custom: true,
            hidden: false,
            exclusive: false,
            shell: false,
            on_start: OnStart::Nothing,
            primary: false,
            running: false,
        }
    }

    #[test]
    fn parses_tools_from_collection_json() {
        let json = serde_json::json!({
            "info": { "name": "c" },
            "mods": [],
            "tools": [
                { "name": "xEdit", "exe": "Tools\\SSEEdit.exe", "args": ["-quickautoclean"], "env": { "A": "1" }, "onStart": "hide" },
                { "name": "broken" },
                "not a tool"
            ]
        });
        let c: crate::collections::types::CollectionJson = serde_json::from_value(json).unwrap();
        assert_eq!(c.tools.len(), 1);
        assert_eq!(c.tools[0].args, vec!["-quickautoclean"]);
        assert_eq!(c.tools[0].on_start.as_deref(), Some("hide"));
    }

    #[test]
    fn adds_only_tools_the_game_lacks() {
        let game = Path::new("C:/Games/Skyrim");
        let known = vec![
            view("skse", "Skyrim Script Extender", Some(&game.join("skse64_loader.exe")), &[]),
            view("custom1", "BodySlide", Some(Path::new("C:/Elsewhere/BodySlide x64.exe")), &[]),
            // Not found: never "the same" (upstream needs a path).
            view("loot", "LOOT", None, &[]),
        ];
        let tools = vec![
            // Same exe, same arguments: the game has it.
            tool("SKSE", "skse64_loader.exe", &[]),
            // Same exe, other arguments: a tool of its own.
            tool("SKSE (debug)", "./skse64_loader.exe", &["-debug"]),
            // Another exe with a known name: the game has it.
            tool("BodySlide", "Data/CalienteTools/BodySlide/BodySlide x64.exe", &[]),
            tool("LOOT", "Tools/LOOT/LOOT.exe", &[]),
            // Twice in the collection: added once.
            tool("LOOT", "Tools/LOOT/LOOT.exe", &[]),
            tool("Absolute", "D:/Tools/Thing.exe", &[]),
        ];
        let added = new_tools(&tools, &known, game);
        let names: Vec<&str> = added.iter().filter_map(|t| t.name.as_deref()).collect();
        assert_eq!(names, vec!["SKSE (debug)", "LOOT", "Absolute"]);
        assert_eq!(added[0].path.as_deref(), Some(game.join("./skse64_loader.exe").as_path()));
        assert_eq!(added[0].parameters.as_deref(), Some(&["-debug".to_string()][..]));
        if cfg!(windows) {
            assert_eq!(added[2].path.as_deref(), Some(Path::new("D:/Tools/Thing.exe")));
        }
        assert!(added.iter().all(|t| t.custom && !t.hidden));
    }

    #[test]
    fn exe_paths_compare_like_upstream() {
        assert_eq!(normalize(Path::new("C:/Games/./Skyrim/../Skyrim/SKSE64_loader.exe")), normalize(Path::new("c:\\games\\skyrim\\skse64_loader.exe")));
    }
}
