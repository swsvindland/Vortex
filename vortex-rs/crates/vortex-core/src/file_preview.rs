//! Upstream `file_preview`: "Preview" in the file override editor shows the
//! mods' versions of a file. Upstream extensions can register viewers; its
//! own fallback, the only one here, asks which versions to open and opens
//! them with the program the system has for them.

use std::path::PathBuf;
use std::sync::Arc;

use crate::engine::{Engine, Level};
use crate::question::Question;

/// A version of a file to preview (upstream `IPreviewFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewFile {
    /// The mod's name.
    pub label: String,
    pub path: PathBuf,
}

/// The question upstream's fallback handler asks.
pub(crate) fn question(files: &[PreviewFile]) -> Question {
    let mut q = Question::new(
        "Select files to open",
        "The files you select below will be opened with whatever application is set up in your operating system to handle it, if any.",
        &["Cancel", "Open"],
    );
    for (i, f) in files.iter().enumerate() {
        q = q.checkbox(&f.path.display().to_string(), &f.label, i == 0);
    }
    q
}

impl Engine {
    /// Upstream's `preview-files` event, with only the fallback handler.
    pub fn preview_files(self: &Arc<Self>, files: Vec<PreviewFile>) {
        if files.is_empty() {
            return;
        }
        let this = self.clone();
        self.spawn(async move {
            let answer = this.ask(question(&files)).await;
            if !answer.is("Open") {
                return Ok(());
            }
            for f in files.iter().filter(|f| answer.checked(&f.path.display().to_string())) {
                if let Err(e) = crate::ipc::open_url(&f.path.display().to_string()) {
                    this.notify(Level::Error, format!("Failed to open {}: {e}", f.path.display()));
                }
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_version_is_picked() {
        let files = vec![
            PreviewFile { label: "Mod A".into(), path: PathBuf::from("C:/staging/a/x.ini") },
            PreviewFile { label: "Mod B".into(), path: PathBuf::from("C:/staging/b/x.ini") },
        ];
        let q = question(&files);
        assert_eq!(q.title, "Select files to open");
        assert_eq!(q.buttons, ["Cancel", "Open"]);
        assert_eq!(q.checkboxes.iter().map(|c| (c.text.as_str(), c.value)).collect::<Vec<_>>(), [("Mod A", true), ("Mod B", false)]);
    }
}
