//! How far a long piece of work is, for the window's progress bars.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// Files or folders done out of how many. Shared with the window, which
/// looks at it a few times a second while something runs.
#[derive(Debug, Default)]
pub struct WorkProgress {
    done: AtomicUsize,
    total: AtomicUsize,
}

impl WorkProgress {
    /// There are `n` more to do.
    pub fn plan(&self, n: usize) {
        self.total.fetch_add(n, Ordering::Relaxed);
    }

    /// One is done.
    pub fn step(&self) {
        self.done.fetch_add(1, Ordering::Relaxed);
    }

    /// (done, total)
    pub fn counts(&self) -> (usize, usize) {
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed))
    }

    /// `None` until it is known how much there is to do.
    pub fn fraction(&self) -> Option<f32> {
        let (done, total) = self.counts();
        (total > 0).then(|| (done as f32 / total as f32).min(1.))
    }
}

/// What the removal of a collection is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemovalStep {
    /// Its install is being cancelled.
    Stopping,
    /// Its mods' files are taken out of the game folder.
    Undeploying,
    DeletingMods,
    DeletingArchives,
    /// Its own folder (instructions, bundled mods) and archive.
    DeletingCollection,
}

impl RemovalStep {
    pub const ALL: [RemovalStep; 5] =
        [Self::Stopping, Self::Undeploying, Self::DeletingMods, Self::DeletingArchives, Self::DeletingCollection];

    pub fn label(self) -> &'static str {
        match self {
            Self::Stopping => "Stopping its installation",
            Self::Undeploying => "Taking its files out of the game",
            Self::DeletingMods => "Deleting its mods",
            Self::DeletingArchives => "Deleting its downloads",
            Self::DeletingCollection => "Deleting the collection's own files",
        }
    }

    /// 1 for the first step.
    pub fn number(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).map_or(1, |i| i + 1)
    }
}

/// A collection that is being removed.
#[derive(Debug, Clone)]
pub struct RemovalProgress {
    pub slug: String,
    pub name: String,
    pub started: Instant,
    pub step: RemovalStep,
    pub work: Arc<WorkProgress>,
}

impl RemovalProgress {
    pub(crate) fn new(slug: &str, name: &str) -> Self {
        Self {
            slug: slug.to_string(),
            name: name.to_string(),
            started: Instant::now(),
            step: RemovalStep::Stopping,
            work: Default::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractions() {
        let p = WorkProgress::default();
        assert_eq!(p.fraction(), None);
        p.plan(3);
        p.plan(1);
        p.step();
        assert_eq!((p.counts(), p.fraction()), ((1, 4), Some(0.25)));
    }
}
