//! Port of `filetree.ts`: the `FileTree` every installer inspects.
//!
//! Upstream wraps the `key-tree` package: each *file* is stored under the node
//! of its directory (`path.dirname`), so top-level files live under a `.` node
//! next to the top-level directories. Directory entries of the input list are
//! kept only in [`FileTree::source_paths`]. Node keys are compared exactly, so
//! directory lookups are case-sensitive, as upstream; only the `path_*`
//! helpers in [`super::paths`] ignore case.

use super::paths;

/// Upstream `FILETREE_ROOT`.
pub(crate) const FILETREE_ROOT: &str = "";
/// Upstream `FILETREE_TOPLEVEL`: the key top-level files are stored under.
const FILETREE_TOPLEVEL: &str = ".";

/// `Glob.Any`.
pub(crate) fn any(_: &str) -> bool {
    true
}

#[derive(Debug, Default)]
struct Node {
    key: String,
    /// `path.join(...node.fullPath)`.
    full: String,
    values: Vec<String>,
    children: Vec<Node>,
}

impl Node {
    fn child(&self, key: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.key == key)
    }

    fn child_or_insert(&mut self, key: &str) -> &mut Node {
        let index = match self.children.iter().position(|c| c.key == key) {
            Some(i) => i,
            None => {
                let full = if self.full.is_empty() {
                    key.to_string()
                } else {
                    format!("{}/{key}", self.full)
                };
                self.children.push(Node {
                    key: key.to_string(),
                    full,
                    ..Node::default()
                });
                self.children.len() - 1
            }
        };
        &mut self.children[index]
    }

    /// `KeyTree.getSub`: this node's values, then every descendant's.
    fn collect_values(&self, out: &mut Vec<String>) {
        out.extend(self.values.iter().cloned());
        for child in &self.children {
            child.collect_values(out);
        }
    }

    /// `findInDirsRecursive`.
    fn find_in_dirs(
        &self,
        break_early: bool,
        predicate: &dyn Fn(&str) -> bool,
        out: &mut Vec<String>,
    ) {
        let matches_here = self.values.iter().any(|v| predicate(v));
        if matches_here && break_early {
            out.push(self.full.clone());
            return;
        }
        for child in &self.children {
            child.find_in_dirs(break_early, predicate, out);
        }
        if matches_here {
            out.push(self.full.clone());
        }
    }
}

#[derive(Debug)]
pub(crate) struct FileTree {
    root: Node,
    /// `_insertedPaths`: files only.
    inserted: Vec<String>,
    /// `_originalPaths`: the list the tree was built from, directories included.
    original: Vec<String>,
}

/// `normalizeDir`: the root becomes the top-level key, otherwise one trailing
/// separator is dropped.
fn normalize_dir(dir: &str) -> &str {
    if dir == FILETREE_ROOT {
        FILETREE_TOPLEVEL
    } else {
        paths::strip_trailing_sep(dir)
    }
}

impl FileTree {
    /// `fileTreeFromPaths`: directories (ending in `/`) are not inserted.
    pub(crate) fn from_paths<S: AsRef<str>>(paths: &[S]) -> Self {
        let original: Vec<String> = paths.iter().map(|p| p.as_ref().to_string()).collect();
        let mut root = Node::default();
        let mut inserted = Vec::new();
        for path in original.iter().filter(|p| !p.ends_with('/')) {
            let dir = paths::dirname(path);
            let mut node = &mut root;
            for segment in dir.split('/') {
                node = node.child_or_insert(segment);
            }
            node.values.push(path.clone());
            inserted.push(path.clone());
        }
        Self {
            root,
            inserted,
            original,
        }
    }

    /// `sourcePaths`.
    pub(crate) fn source_paths(&self) -> &[String] {
        &self.original
    }

    /// `fileCount`: actual files only.
    pub(crate) fn file_count(&self) -> usize {
        self.inserted.len()
    }

    /// `KeyTree._getNode`: the empty key is the root.
    fn node(&self, key: &str) -> Option<&Node> {
        if key.is_empty() {
            return Some(&self.root);
        }
        key.split('/')
            .try_fold(&self.root, |node, segment| node.child(segment))
    }

    /// `KeyTree.get`.
    fn get(&self, key: &str) -> &[String] {
        self.node(key).map(|n| n.values.as_slice()).unwrap_or(&[])
    }

    /// `KeyTree.getSub`.
    fn get_sub(&self, key: &str) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(node) = self.node(key) {
            node.collect_values(&mut out);
        }
        out
    }

    /// `subdirNamesIn`.
    pub(crate) fn subdir_names_in(&self, dir: &str) -> Vec<String> {
        self.node(paths::strip_trailing_sep(dir))
            .map(|n| {
                n.children
                    .iter()
                    .map(|c| c.key.clone())
                    .filter(|k| k != FILETREE_TOPLEVEL)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// `subdirsIn`.
    pub(crate) fn subdirs_in(&self, dir: &str) -> Vec<String> {
        self.subdir_names_in(dir)
            .iter()
            .map(|name| paths::join(&[dir, name]))
            .collect()
    }

    /// `dirInTree`.
    pub(crate) fn dir_in_tree(&self, dir: &str) -> bool {
        self.node(paths::strip_trailing_sep(dir)).is_some()
    }

    /// `pathInTree`: a trailing `/` asks for a directory, anything else for a file.
    pub(crate) fn path_in_tree(&self, path: &str) -> bool {
        if path.ends_with('/') {
            self.dir_in_tree(path)
        } else {
            let dir = paths::dirname(path);
            self.get(paths::strip_trailing_sep(&dir))
                .iter()
                .any(|p| p == path)
        }
    }

    /// `filesIn`: files directly in `dir`.
    pub(crate) fn files_in(&self, dir: &str, predicate: impl Fn(&str) -> bool) -> Vec<String> {
        self.get(normalize_dir(dir))
            .iter()
            .filter(|p| predicate(p))
            .cloned()
            .collect()
    }

    /// `filesUnder`: files anywhere below `dir`.
    pub(crate) fn files_under(&self, dir: &str, predicate: impl Fn(&str) -> bool) -> Vec<String> {
        self.get_sub(paths::strip_trailing_sep(dir))
            .into_iter()
            .filter(|p| predicate(p))
            .collect()
    }

    /// `dirWithSomeIn`.
    pub(crate) fn dir_with_some_in(&self, dir: &str, predicate: impl Fn(&str) -> bool) -> bool {
        self.get(normalize_dir(dir)).iter().any(|p| predicate(p))
    }

    /// `dirWithSomeUnder`.
    pub(crate) fn dir_with_some_under(&self, dir: &str, predicate: impl Fn(&str) -> bool) -> bool {
        self.get_sub(paths::strip_trailing_sep(dir))
            .iter()
            .any(|p| predicate(p))
    }

    /// `actualChildren`: the top-level key stands for its siblings.
    fn actual_children(&self, dir: &str) -> Vec<&Node> {
        let key = paths::strip_trailing_sep(dir);
        if key == FILETREE_TOPLEVEL {
            return self
                .root
                .children
                .iter()
                .filter(|c| c.key != FILETREE_TOPLEVEL)
                .collect();
        }
        self.node(key)
            .map(|n| n.children.iter().collect())
            .unwrap_or_default()
    }

    fn find_subdirs(
        &self,
        dir: &str,
        break_early: bool,
        predicate: &dyn Fn(&str) -> bool,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for child in self.actual_children(dir) {
            child.find_in_dirs(break_early, predicate, &mut out);
        }
        out
    }

    /// `findAllSubdirsWithSome`: every directory below `dir` that directly
    /// holds a match. From the root this includes `.` for top-level files.
    pub(crate) fn find_all_subdirs_with_some(
        &self,
        dir: &str,
        predicate: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        self.find_subdirs(dir, false, &predicate)
    }

    /// `findTopmostSubdirsWithSome`: like the above, but stops descending at
    /// the first directory with a match.
    pub(crate) fn find_topmost_subdirs_with_some(
        &self,
        dir: &str,
        predicate: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        self.find_subdirs(dir, true, &predicate)
    }

    /// `findDirectSubdirsWithSome`: direct subdirectories holding a match.
    pub(crate) fn find_direct_subdirs_with_some(
        &self,
        dir: &str,
        predicate: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        self.subdirs_in(dir)
            .into_iter()
            .filter(|subdir| self.dir_with_some_in(subdir, &predicate))
            .collect()
    }

    /// `subtreeFrom`: the files below `dir` with their first component dropped.
    pub(crate) fn subtree_from(&self, dir: &str) -> FileTree {
        let files: Vec<String> = self
            .files_under(dir, any)
            .iter()
            .map(|p| {
                let rest: Vec<&str> = p.split('/').skip(1).collect();
                paths::join(&rest)
            })
            .collect();
        FileTree::from_paths(&files)
    }

    /// `prunedTreeFrom`: a tree without the files `prune` matches.
    pub(crate) fn pruned_tree_from(&self, prune: impl Fn(&str) -> bool) -> FileTree {
        FileTree::from_paths(&self.files_under(FILETREE_ROOT, |p| !prune(p)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> FileTree {
        FileTree::from_paths(&[
            "Foo.archive",
            "archive/",
            "archive/pc/",
            "archive/pc/mod/",
            "archive/pc/mod/A.archive",
            "archive/pc/mod/sub/B.archive",
            "readme.txt",
        ])
    }

    #[test]
    fn files_and_dirs() {
        let t = tree();
        assert_eq!(t.file_count(), 4);
        assert_eq!(t.source_paths().len(), 7);
        assert_eq!(t.files_in("", any), vec!["Foo.archive", "readme.txt"]);
        assert_eq!(
            t.files_in("archive/pc/mod/", any),
            vec!["archive/pc/mod/A.archive"]
        );
        assert_eq!(t.files_under("archive/pc/mod", any).len(), 2);
        assert_eq!(t.files_under("", any).len(), 4);
        assert_eq!(t.subdir_names_in(""), vec!["archive"]);
        assert_eq!(t.subdirs_in("archive/pc"), vec!["archive/pc/mod"]);
        assert!(t.dir_in_tree("archive/pc/"));
        assert!(!t.dir_in_tree("Archive/pc/"));
        assert!(t.path_in_tree("readme.txt"));
        assert!(t.path_in_tree("archive/pc/mod/A.archive"));
        assert!(!t.path_in_tree("archive/pc/mod/C.archive"));
    }

    #[test]
    fn subdir_searches_include_toplevel_marker_from_root() {
        let t = tree();
        let is_archive = |p: &str| p.ends_with(".archive");
        assert_eq!(
            t.find_all_subdirs_with_some("", is_archive),
            vec![".", "archive/pc/mod/sub", "archive/pc/mod"]
        );
        assert_eq!(
            t.find_topmost_subdirs_with_some("archive", is_archive),
            vec!["archive/pc/mod"]
        );
        assert_eq!(
            t.find_all_subdirs_with_some(".", is_archive),
            vec!["archive/pc/mod/sub", "archive/pc/mod"]
        );
        assert_eq!(
            t.find_direct_subdirs_with_some("archive/pc", is_archive),
            vec!["archive/pc/mod"]
        );
    }

    #[test]
    fn subtrees() {
        let t = FileTree::from_paths(&["Wrap/", "Wrap/bin/x.asi", "Wrap/r6/y.reds"]);
        let sub = t.subtree_from("Wrap");
        assert_eq!(sub.source_paths(), ["bin/x.asi", "r6/y.reds"]);
        let pruned = tree().pruned_tree_from(|p| p.starts_with("archive/"));
        assert_eq!(pruned.source_paths(), ["Foo.archive", "readme.txt"]);
    }
}
