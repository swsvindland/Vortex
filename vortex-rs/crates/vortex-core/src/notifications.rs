//! Notifications beyond a text and buttons: the rest of upstream's
//! `INotification` (`types/INotification.ts`), the `addNotification` rules
//! (`actions/notifications.ts`: suppressed ids are dropped, a repeated id
//! replaces the earlier notification), "Never show again"
//! (`suppressNotification`, `settings.notifications.suppress`), grouping
//! (`NotificationButton.tsx`, `useNotificationItems`) and how long a
//! notification pops up (`notificationHideAt.ts`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::engine::{Engine, Level, NoteAction, Notification};

/// Notifications kept before the oldest go (upstream keeps them all).
pub const MAX_NOTIFICATIONS: usize = 200;

/// What upstream's `INotification` has besides the level, message and actions.
#[derive(Debug, Clone, Default)]
pub struct NoteExtra {
    /// Shown in bold above the message (upstream `title`).
    pub title: Option<String>,
    /// Upstream's notification `id`: a notification with the same id
    /// replaces the earlier one, and "Never show again" remembers it.
    pub key: Option<String>,
    /// Notifications of one group are shown as one entry (upstream `group`).
    pub group: Option<String>,
    /// "Never show again" is offered (upstream `allowSuppress`; needs a key).
    pub allow_suppress: bool,
    /// Dismissed by itself after this long (upstream `displayMS`).
    pub display: Option<Duration>,
    /// The user can't dismiss it (upstream `noDismiss`).
    pub no_dismiss: bool,
    /// When it was last added or replaced (upstream `updatedTime`).
    pub updated: Option<Instant>,
}

/// A notification to send with [`Engine::send_note`].
#[derive(Debug, Clone)]
pub struct Note {
    level: Level,
    text: String,
    actions: Vec<NoteAction>,
    extra: NoteExtra,
}

impl Note {
    pub fn new(level: Level, text: impl Into<String>) -> Self {
        Note { level, text: text.into(), actions: Vec::new(), extra: NoteExtra::default() }
    }
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.extra.title = Some(title.into());
        self
    }
    /// Upstream's notification id.
    pub fn id(mut self, key: impl Into<String>) -> Self {
        self.extra.key = Some(key.into());
        self
    }
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.extra.group = Some(group.into());
        self
    }
    /// Offer "Never show again" (the note needs an [`id`](Self::id)).
    pub fn allow_suppress(mut self) -> Self {
        self.extra.allow_suppress = true;
        self
    }
    pub fn display(mut self, time: Duration) -> Self {
        self.extra.display = Some(time);
        self
    }
    pub fn no_dismiss(mut self) -> Self {
        self.extra.no_dismiss = true;
        self
    }
    pub fn actions(mut self, actions: Vec<NoteAction>) -> Self {
        self.actions = actions;
        self
    }
    pub(crate) fn into_parts(self) -> (Level, String, Vec<NoteAction>, NoteExtra) {
        (self.level, self.text, self.actions, self.extra)
    }
}

/// How long a notification pops up after it was added (upstream
/// `notificationHideAt`): its own display time, else until the user acts
/// when it has buttons (`None`), else 5 s for success and info and 10 s for
/// the rest.
pub fn popup_time(n: &Notification) -> Option<Duration> {
    if let Some(d) = n.extra.display {
        return Some(d);
    }
    if !n.actions.is_empty() {
        return None;
    }
    Some(match n.level {
        Level::Success | Level::Info => Duration::from_secs(5),
        Level::Warning | Level::Error => Duration::from_secs(10),
    })
}

/// The notification still pops up at `now`.
pub fn is_popup(n: &Notification, now: Instant) -> bool {
    let since = n.extra.updated.unwrap_or(n.at);
    popup_time(n).is_none_or(|t| now.saturating_duration_since(since) < t)
}

/// One entry of the notification list: a notification and how many of its
/// group it stands for (1 when it has no group or its group is expanded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoteEntry {
    /// Index into the notifications.
    pub index: usize,
    pub count: usize,
}

/// The entries upstream's notification list shows: oldest first, the
/// notifications of a group collapsed into its first one unless that group
/// is the `expanded` one.
pub fn entries(notes: &[Notification], expanded: Option<&str>) -> Vec<NoteEntry> {
    let mut order: Vec<usize> = (0..notes.len()).collect();
    order.sort_by_key(|&i| notes[i].at);
    let mut out: Vec<NoteEntry> = Vec::new();
    let mut first_of: Vec<(String, usize)> = Vec::new();
    for i in order {
        match notes[i].extra.group.as_deref() {
            Some(g) if Some(g) != expanded => {
                if let Some((_, at)) = first_of.iter().find(|(name, _)| name == g) {
                    out[*at].count += 1;
                } else {
                    first_of.push((g.to_string(), out.len()));
                    out.push(NoteEntry { index: i, count: 1 });
                }
            }
            _ => out.push(NoteEntry { index: i, count: 1 }),
        }
    }
    out
}

impl Engine {
    /// The ids of the notification `id` and, when it has a group, of every
    /// notification in its group.
    fn group_members(&self, id: u64) -> Vec<u64> {
        let s = self.snapshot();
        let group = s.notifications.iter().find(|n| n.id == id).and_then(|n| n.extra.group.clone());
        match group {
            Some(g) => s.notifications.iter().filter(|n| n.extra.group.as_ref() == Some(&g)).map(|n| n.id).collect(),
            None => vec![id],
        }
    }

    /// Dismiss a notification and, for a collapsed group, every notification
    /// in it (upstream "Dismiss All" on a group).
    pub fn dismiss_notification_group(&self, id: u64) {
        let ids = self.group_members(id);
        self.mutate(|s| s.notifications.retain(|n| !ids.contains(&n.id) || n.extra.no_dismiss));
    }

    /// A group's button: the button with the same label on every
    /// notification of the group (upstream fires each member's action).
    pub fn run_group_action(self: &Arc<Self>, id: u64, index: usize) {
        let label = self.snapshot().notifications.iter().find(|n| n.id == id).and_then(|n| n.actions.get(index)).map(|a| a.label.clone());
        let Some(label) = label else { return };
        for member in self.group_members(id) {
            let at = self.snapshot().notifications.iter().find(|n| n.id == member).and_then(|n| n.actions.iter().position(|a| a.label == label));
            if let Some(i) = at {
                self.run_note_action(member, i);
            }
        }
    }

    /// Every notification the user can dismiss.
    pub fn dismiss_all_notifications(&self) {
        self.mutate(|s| s.notifications.retain(|n| n.extra.no_dismiss));
    }

    /// "Never show again": dismiss the notification and drop its id from
    /// now on (upstream `suppressNotification(id, true)`).
    pub fn suppress_notification(&self, id: u64) {
        let key = self.snapshot().notifications.iter().find(|n| n.id == id).and_then(|n| n.extra.key.clone());
        self.dismiss_notification(id);
        if let Some(key) = key {
            self.suppress_notice(&key);
        }
    }

    /// "Reset suppressed notifications" (upstream `resetSuppression`).
    pub fn reset_suppressed_notifications(&self) {
        self.mutate(|s| s.settings.suppressed.clear());
        if let Err(e) = self.snapshot().settings.save(&self.paths) {
            tracing::error!("saving settings: {e:#}");
        }
    }

    /// Remove the notifications whose own display time is over (upstream
    /// dismisses them on a timer). Cheap when none has one.
    pub fn expire_notifications(&self) {
        let now = Instant::now();
        let expired = |n: &Notification| n.extra.display.is_some_and(|d| now.saturating_duration_since(n.extra.updated.unwrap_or(n.at)) >= d);
        if self.snapshot().notifications.iter().any(expired) {
            self.mutate(|s| s.notifications.retain(|n| !expired(n)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::NoteCommand;

    fn note(id: u64, group: Option<&str>, secs_ago: u64) -> Notification {
        Notification {
            id,
            level: Level::Info,
            text: format!("n{id}"),
            at: Instant::now() - Duration::from_secs(secs_ago),
            actions: Vec::new(),
            extra: NoteExtra { group: group.map(str::to_string), ..Default::default() },
        }
    }

    /// An engine on an empty scratch folder: no game, nothing reused.
    fn engine() -> (tempfile::TempDir, Arc<Engine>) {
        let tmp = tempfile::tempdir().unwrap();
        let paths = crate::state::AppPaths { root: tmp.path().to_path_buf() };
        crate::state::Settings { reuse_vortex_downloads: false, ..Default::default() }.save(&paths).unwrap();
        let engine = Engine::with_paths(paths).unwrap();
        (tmp, engine)
    }

    #[test]
    fn groups_collapse_into_their_first_notification() {
        let notes = vec![note(1, Some("dl"), 30), note(2, None, 20), note(3, Some("dl"), 10), note(4, Some("dl"), 5)];
        let shown = entries(&notes, None);
        assert_eq!(shown, [NoteEntry { index: 0, count: 3 }, NoteEntry { index: 1, count: 1 }]);
        // The expanded group lists every member, oldest first.
        let shown: Vec<u64> = entries(&notes, Some("dl")).iter().map(|e| notes[e.index].id).collect();
        assert_eq!(shown, [1, 2, 3, 4]);
    }

    #[test]
    fn popup_times_follow_upstream() {
        let mut n = note(1, None, 0);
        assert_eq!(popup_time(&n), Some(Duration::from_secs(5)));
        n.level = Level::Error;
        assert_eq!(popup_time(&n), Some(Duration::from_secs(10)));
        n.actions.push(NoteAction { label: "Delete".into(), command: NoteCommand::DeleteDownload("x".into()) });
        assert_eq!(popup_time(&n), None, "stays until acted on");
        assert!(is_popup(&n, Instant::now() + Duration::from_secs(3600)));
        n.extra.display = Some(Duration::from_secs(2));
        assert!(!is_popup(&n, Instant::now() + Duration::from_secs(3)));
    }

    #[test]
    fn suppressed_ids_are_dropped_and_repeats_replace() {
        let (_tmp, engine) = engine();
        let first = engine.send_note(Note::new(Level::Warning, "one").id("same").allow_suppress()).unwrap();
        let at = engine.snapshot().notifications.iter().find(|n| n.id == first).unwrap().at;
        engine.send_note(Note::new(Level::Warning, "two").id("same").allow_suppress()).unwrap();
        let notes: Vec<(String, Instant)> =
            engine.snapshot().notifications.iter().filter(|n| n.extra.key.as_deref() == Some("same")).map(|n| (n.text.clone(), n.at)).collect();
        assert_eq!(notes, [("two".to_string(), at)], "replaced, keeping the first creation time");

        let id = engine.snapshot().notifications.iter().find(|n| n.text == "two").unwrap().id;
        engine.suppress_notification(id);
        assert!(engine.snapshot().settings.suppressed.contains("same"));
        assert_eq!(engine.send_note(Note::new(Level::Warning, "three").id("same").allow_suppress()), None);
        // Without allow_suppress (upstream `allowSuppress: false`) it shows anyway.
        assert!(engine.send_note(Note::new(Level::Warning, "four").id("same")).is_some());
        engine.reset_suppressed_notifications();
        assert!(engine.send_note(Note::new(Level::Warning, "five").id("same").allow_suppress()).is_some());
    }

    #[test]
    fn group_dismissal_and_expiry() {
        let (_tmp, engine) = engine();
        let a = engine.send_note(Note::new(Level::Info, "a").group("g")).unwrap();
        engine.send_note(Note::new(Level::Info, "b").group("g")).unwrap();
        engine.send_note(Note::new(Level::Info, "c")).unwrap();
        engine.send_note(Note::new(Level::Info, "kept").no_dismiss()).unwrap();
        engine.dismiss_notification_group(a);
        let mine = ["a", "b", "c", "kept", "gone"];
        let left = |e: &Engine| e.snapshot().notifications.iter().map(|n| n.text.clone()).filter(|t| mine.contains(&t.as_str())).collect::<Vec<_>>();
        assert_eq!(left(&engine), ["c", "kept"]);
        engine.dismiss_all_notifications();
        assert_eq!(left(&engine), ["kept"]);
        engine.send_note(Note::new(Level::Info, "gone").display(Duration::ZERO)).unwrap();
        engine.expire_notifications();
        assert_eq!(left(&engine), ["kept"]);
    }
}
