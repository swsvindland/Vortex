//! Checks of the setup (upstream `test_runner`): the checks other parts
//! register (`registerTest(id, event, check)`) run when their event happens,
//! and each problem found becomes a notification (`test-<id>`) that stays
//! until the problem is gone: "More" shows the long description, "Fix" runs
//! the automatic fix when there is one, else "Check again" runs the check
//! once more. Warnings can be suppressed ("Never show again"), errors not.
//!
//! The events: `startup`, `gamemode-activated`, `profile-did-change`,
//! `settings-changed`, `mod-installed` and `mod-activated` (5 s after the
//! mod list or the enabled mods changed), `plugins-changed`. Runs of one
//! event that come in quick succession are one run. While a collection
//! installs, the checks on mods, plugins and settings wait until it is done
//! (upstream `withSuppressedTests`).
//!
//! Checks only run in the app (`Engine::start_checks`), not in the CLI or
//! tests that don't ask for them.
//!
//! The checks ported so far are listed in [`CHECKS`].

use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use parking_lot::Mutex;

use crate::engine::{Engine, Level, NoteAction, NoteCommand};
use crate::notifications::Note;
use crate::question::Question;

/// When checks run (upstream's event types).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Event {
    Startup,
    GameActivated,
    ProfileChanged,
    SettingsChanged,
    ModInstalled,
    ModActivated,
    PluginsChanged,
}

impl Event {
    /// How long a run waits for more of the same event (upstream: 500 ms,
    /// 5 s for changes of the mod list).
    fn delay(self) -> Duration {
        match self {
            Event::ModInstalled | Event::ModActivated => Duration::from_secs(5),
            _ => Duration::from_millis(500),
        }
    }

    /// Held back while a collection installs.
    fn waits_for_installs(self) -> bool {
        matches!(self, Event::PluginsChanged | Event::SettingsChanged | Event::ModActivated | Event::ModInstalled)
    }
}

/// How bad a problem is (upstream `ProblemSeverity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Warning,
    Error,
}

/// An automatic fix (upstream `automaticFix`).
pub type Fix = Arc<dyn Fn(&Arc<Engine>) -> Result<()> + Send + Sync>;

/// What a check found (upstream `ITestResult`).
#[derive(Clone)]
pub struct TestResult {
    pub severity: Severity,
    /// The notification's text (upstream `description.short`).
    pub short: String,
    /// What "More" shows; paragraphs are separated by empty lines.
    pub long: Option<String>,
    pub fix: Option<Fix>,
    /// "Never show again" (upstream: warnings only, unless the check says).
    pub allow_suppress: Option<bool>,
}

impl TestResult {
    pub fn new(severity: Severity, short: impl Into<String>, long: impl Into<String>) -> Self {
        TestResult { severity, short: short.into(), long: Some(long.into()), fix: None, allow_suppress: None }
    }
    pub fn fix(mut self, fix: impl Fn(&Arc<Engine>) -> Result<()> + Send + Sync + 'static) -> Self {
        self.fix = Some(Arc::new(fix));
        self
    }
}

impl std::fmt::Debug for TestResult {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestResult")
            .field("severity", &self.severity)
            .field("short", &self.short)
            .field("long", &self.long)
            .field("fix", &self.fix.is_some())
            .finish()
    }
}

/// A check: runs off the UI thread and may read files; `Ok(None)` when
/// there's no problem.
pub struct Check {
    pub id: &'static str,
    pub events: &'static [Event],
    pub run: fn(&Arc<Engine>) -> Result<Option<TestResult>>,
}

/// Every check ported so far, with upstream's ids and events.
pub const CHECKS: &[Check] = &[
    crate::games::gamebryo::test_settings::OBLIVION_FONTS,
    crate::games::gamebryo::test_settings::SKYRIM_FONTS,
    crate::games::gamebryo::archives::INCOMPATIBLE_ARCHIVES,
    crate::game_version::GAME_VERSION,
    crate::fnis::FNIS_CHECK,
    crate::setup_check::UNINSTALL_ENTRY,
];

/// A button of a check's notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckAction {
    More,
    Fix,
    CheckAgain,
}

/// What the runner keeps between runs.
#[derive(Default)]
pub(crate) struct Runner {
    /// Checks run (the app started them).
    on: AtomicBool,
    /// The latest trigger of each event: a run only goes ahead if no newer one came.
    generation: Mutex<HashMap<Event, u64>>,
    /// Events held back while a collection installs.
    held: Mutex<BTreeSet<Event>>,
    /// The problem each check found last.
    results: Mutex<HashMap<&'static str, TestResult>>,
    /// Fixes running.
    fixing: Mutex<HashSet<&'static str>>,
    /// What the watcher saw last.
    seen: Mutex<Option<Watched>>,
}

/// What the watcher compares between rounds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Watched {
    game: Option<String>,
    profile: String,
    mods: u64,
    enabled: u64,
    plugins: u64,
}

fn hash_of<T: Hash>(t: T) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    t.hash(&mut h);
    h.finish()
}

fn watched(s: &crate::engine::Snapshot) -> Watched {
    let gs = &s.game_state;
    Watched {
        game: s.game.as_ref().map(|g| g.id.clone()),
        profile: gs.active_profile.clone(),
        mods: hash_of(gs.mods.keys().collect::<Vec<_>>()),
        enabled: hash_of(gs.mods.values().filter(|m| m.enabled).map(|m| &m.id).collect::<Vec<_>>()),
        plugins: hash_of(s.plugins.as_ref().map(|rows| rows.iter().map(|r| (&r.name, r.enabled)).collect::<Vec<_>>())),
    }
}

/// The events a change from `before` to `now` means.
fn changes(before: &Watched, now: &Watched) -> Vec<Event> {
    let mut out = Vec::new();
    if before.game != now.game {
        // Activating a game runs its own checks.
        return out;
    }
    if before.profile != now.profile {
        out.push(Event::ProfileChanged);
    }
    if before.mods != now.mods {
        out.push(Event::ModInstalled);
    }
    if before.enabled != now.enabled {
        out.push(Event::ModActivated);
    }
    if before.plugins != now.plugins {
        out.push(Event::PluginsChanged);
    }
    out
}

fn note_id(check: &str) -> String {
    format!("test-{check}")
}

impl Engine {
    /// Start running checks: the app does once a window is there (upstream
    /// runs `startup` and `gamemode-activated` checks when it starts), and
    /// watch the mods and plugins for the events that follow changes.
    pub fn start_checks(self: &Arc<Self>) {
        if self.checks.on.swap(true, Ordering::AcqRel) {
            return;
        }
        *self.checks.seen.lock() = Some(watched(&self.snapshot()));
        self.trigger_checks(Event::Startup);
        self.trigger_checks(Event::GameActivated);
        let this = self.clone();
        self.spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                this.watch_for_checks();
            }
        });
    }

    /// One round of the watcher: the events since the last one, and those
    /// held back by an install that is now done.
    fn watch_for_checks(self: &Arc<Self>) {
        let (now, installing) = {
            let s = self.snapshot();
            (watched(&s), s.installs.iter().any(|i| i.stage.is_running()))
        };
        let events = {
            let mut seen = self.checks.seen.lock();
            let events = seen.as_ref().map(|before| changes(before, &now)).unwrap_or_default();
            *seen = Some(now);
            events
        };
        for e in events {
            self.trigger_checks(e);
        }
        if !installing {
            let held = std::mem::take(&mut *self.checks.held.lock());
            for e in held {
                self.trigger_checks(e);
            }
        }
    }

    /// Run the checks of `event` (upstream `trigger-test-run`), after its
    /// delay, once for triggers in quick succession.
    pub fn trigger_checks(self: &Arc<Self>, event: Event) {
        if !self.checks.on.load(Ordering::Acquire) {
            return;
        }
        let generation = {
            let mut g = self.checks.generation.lock();
            let n = g.entry(event).or_insert(0);
            *n += 1;
            *n
        };
        let this = self.clone();
        self.spawn(async move {
            tokio::time::sleep(event.delay()).await;
            if this.checks.generation.lock().get(&event) != Some(&generation) {
                return Ok(());
            }
            let installing = this.snapshot().installs.iter().any(|i| i.stage.is_running());
            if installing && event.waits_for_installs() {
                this.checks.held.lock().insert(event);
                return Ok(());
            }
            tracing::debug!(?event, "running checks");
            for check in CHECKS.iter().filter(|c| c.events.contains(&event)) {
                this.run_check(check).await;
            }
            Ok(())
        });
    }

    /// Run one check and show or clear its notification.
    async fn run_check(self: &Arc<Self>, check: &'static Check) {
        let this = self.clone();
        let result = tokio::task::spawn_blocking(move || (check.run)(&this)).await;
        match result {
            Ok(Ok(found)) => self.show_check_result(check.id, found),
            Ok(Err(e)) => tracing::warn!(id = check.id, "check failed to run: {e:#}"),
            Err(e) => tracing::warn!(id = check.id, "check failed to run: {e}"),
        }
    }

    /// The notification for what a check found (upstream `runCheck`).
    fn show_check_result(&self, id: &'static str, found: Option<TestResult>) {
        let key = note_id(id);
        let Some(result) = found else {
            self.checks.results.lock().remove(id);
            self.mutate(|s| s.notifications.retain(|n| n.extra.key.as_deref() != Some(key.as_str())));
            return;
        };
        let mut actions = Vec::new();
        if result.long.is_some() {
            actions.push(NoteAction { label: "More".into(), command: NoteCommand::Check(id.to_string(), CheckAction::More) });
        }
        let label = if result.fix.is_some() { ("Fix", CheckAction::Fix) } else { ("Check again", CheckAction::CheckAgain) };
        actions.push(NoteAction { label: label.0.into(), command: NoteCommand::Check(id.to_string(), label.1) });
        let level = match result.severity {
            Severity::Warning => Level::Warning,
            Severity::Error => Level::Error,
        };
        let mut note = Note::new(level, result.short.clone()).id(key).no_dismiss().actions(actions);
        if result.allow_suppress.unwrap_or(result.severity != Severity::Error) {
            note = note.allow_suppress();
        }
        self.checks.results.lock().insert(id, result);
        self.send_note(note);
    }

    /// A button of a check's notification (the notification stays: the
    /// check's next run decides).
    pub(crate) fn run_check_action(self: &Arc<Self>, id: &str, action: CheckAction) {
        let Some(check) = CHECKS.iter().find(|c| c.id == id) else { return };
        let result = self.checks.results.lock().get(check.id).cloned();
        let this = self.clone();
        match action {
            CheckAction::CheckAgain => self.spawn(async move {
                this.run_check(check).await;
                Ok(())
            }),
            CheckAction::Fix => self.spawn(async move {
                this.apply_check_fix(check, result).await;
                Ok(())
            }),
            CheckAction::More => {
                let Some(result) = result else { return };
                self.spawn(async move {
                    let mut buttons = vec!["Close"];
                    if result.fix.is_some() {
                        buttons.push("Fix");
                    }
                    let text = result.long.clone().unwrap_or_default();
                    let answer = this.ask(Question::new(result.short.clone(), text, &buttons)).await;
                    if answer.is("Fix") {
                        this.apply_check_fix(check, Some(result)).await;
                    }
                    Ok(())
                });
            }
        }
    }

    /// Run a check's fix, then the check again (upstream `applyFix`).
    async fn apply_check_fix(self: &Arc<Self>, check: &'static Check, result: Option<TestResult>) {
        let Some(fix) = result.and_then(|r| r.fix) else { return };
        if !self.checks.fixing.lock().insert(check.id) {
            return;
        }
        let this = self.clone();
        let done = tokio::task::spawn_blocking(move || fix(&this)).await;
        self.checks.fixing.lock().remove(check.id);
        match done {
            Ok(Ok(())) => self.run_check(check).await,
            Ok(Err(e)) => {
                if !crate::install::Cancelled::caused(&e) {
                    self.send_note(Note::new(Level::Error, format!("{e:#}")).title("Failed to run automatic fix"));
                }
            }
            Err(e) => {
                self.send_note(Note::new(Level::Error, e.to_string()).title("Failed to run automatic fix"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(mods: u64, enabled: u64, plugins: u64) -> Watched {
        Watched { game: Some("skyrimse".into()), profile: "default".into(), mods, enabled, plugins }
    }

    #[test]
    fn changes_become_events() {
        assert!(changes(&w(1, 1, 1), &w(1, 1, 1)).is_empty());
        assert_eq!(changes(&w(1, 1, 1), &w(2, 2, 1)), [Event::ModInstalled, Event::ModActivated]);
        assert_eq!(changes(&w(1, 1, 1), &w(1, 1, 2)), [Event::PluginsChanged]);
        let other_profile = Watched { profile: "p2".into(), ..w(1, 2, 1) };
        assert_eq!(changes(&w(1, 1, 1), &other_profile), [Event::ProfileChanged, Event::ModActivated]);
        let other_game = Watched { game: Some("fallout4".into()), ..w(5, 5, 5) };
        assert!(changes(&w(1, 1, 1), &other_game).is_empty(), "the game's activation runs its own checks");
    }

    #[test]
    fn checks_have_unique_ids_and_events() {
        let mut ids: Vec<&str> = CHECKS.iter().map(|c| c.id).collect();
        ids.sort();
        let n = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), n);
        assert!(CHECKS.iter().all(|c| !c.events.is_empty()));
        assert!(Event::ModInstalled.waits_for_installs() && !Event::GameActivated.waits_for_installs());
        assert_eq!(Event::ModActivated.delay(), Duration::from_secs(5));
    }

    /// An engine on an empty scratch folder, checks on.
    fn engine() -> (tempfile::TempDir, Arc<Engine>) {
        let tmp = tempfile::tempdir().unwrap();
        let paths = crate::state::AppPaths { root: tmp.path().to_path_buf() };
        crate::state::Settings { reuse_vortex_downloads: false, ..Default::default() }.save(&paths).unwrap();
        (tmp, Engine::with_paths(paths).unwrap())
    }

    fn notes(e: &Engine, key: &str) -> Vec<crate::engine::Notification> {
        e.snapshot().notifications.iter().filter(|n| n.extra.key.as_deref() == Some(key)).cloned().collect()
    }

    #[test]
    fn results_become_notifications_until_fixed() {
        let (_tmp, e) = engine();
        // A warning without a fix: More and Check again, suppressible, stays.
        e.show_check_result("game-version", Some(TestResult::new(Severity::Warning, "Game updated", "From 1 to 2.")));
        let n = notes(&e, "test-game-version");
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].level, Level::Warning);
        assert_eq!(n[0].text, "Game updated");
        assert!(n[0].extra.no_dismiss && n[0].extra.allow_suppress);
        let labels: Vec<&str> = n[0].actions.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["More", "Check again"]);
        // An error with a fix: not suppressible, Fix instead of Check again.
        let fixed = Arc::new(AtomicBool::new(false));
        let f = fixed.clone();
        let result = TestResult::new(Severity::Error, "Fonts missing.", "x").fix(move |_| {
            f.store(true, Ordering::Release);
            Ok(())
        });
        e.show_check_result("oblivion-fonts", Some(result));
        let n = notes(&e, "test-oblivion-fonts");
        assert!(!n[0].extra.allow_suppress);
        assert_eq!(n[0].actions.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["More", "Fix"]);
        // The fix runs; the check (Oblivion fonts, not the managed game) then finds nothing.
        e.run_check_action("oblivion-fonts", CheckAction::Fix);
        for _ in 0..100 {
            if notes(&e, "test-oblivion-fonts").is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(fixed.load(Ordering::Acquire));
        assert!(notes(&e, "test-oblivion-fonts").is_empty(), "gone once the check passes");
        // A run that finds nothing clears the notification.
        e.show_check_result("game-version", None);
        assert!(notes(&e, "test-game-version").is_empty());
    }

    #[test]
    fn more_shows_the_long_description() {
        let (_tmp, e) = engine();
        e.show_check_result("game-version", Some(TestResult::new(Severity::Warning, "Incompatible mods", "Some mods are incompatible.")));
        let id = notes(&e, "test-game-version")[0].id;
        e.run_note_action(id, 0);
        let mut question = None;
        for _ in 0..100 {
            question = e.snapshot().question.clone();
            if question.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let q = question.expect("a dialog");
        assert_eq!((q.title.as_str(), q.text.as_str()), ("Incompatible mods", "Some mods are incompatible."));
        assert_eq!(q.buttons, ["Close"]);
        assert_eq!(notes(&e, "test-game-version").len(), 1, "More doesn't dismiss");
        e.answer_question(q.id, "Close");
    }

    #[test]
    fn checks_wait_until_started() {
        let (_tmp, e) = engine();
        e.trigger_checks(Event::GameActivated);
        assert!(e.checks.generation.lock().is_empty(), "nothing runs before the app starts them");
    }
}
