//! The event history (upstream `history_management`, with the stacks
//! `mod_management/util/ModHistory.ts` and
//! `gamebryo_plugin_management/util/PluginHistory.ts`) and the "sticky" mod
//! warning (`sticky_mods`).
//!
//! Upstream watches the store (`onStateChange`) and records what changed.
//! Here the engine compares what the state looks like now with what it
//! looked like at the last look ([`Baseline`]), each time it saves (every
//! 1.5 s at most), and records the differences: mods installed, removed,
//! enabled or disabled in a profile, attributes changed, plugins turned on
//! or off. Deployments and plugin sorts are recorded where they happen.
//!
//! Each stack keeps its last [`STACK_SIZE`] events in `<data>/history.json`.
//! Events of the managed game can be reverted while the state still allows
//! it (upstream `canRevert`); Vortex RS only has the managed game's mods
//! loaded, so another game's events can't be.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::engine::{Engine, Level};
use crate::state::GameState;

/// The mods stack (upstream `registerHistoryStack("mods", …)`).
pub const MODS: &str = "mods";
/// The plugins stack of the Bethesda games.
pub const PLUGINS: &str = "plugins";
/// Events kept per stack (upstream `IHistoryStack.size`).
pub const STACK_SIZE: usize = 100;

/// Attributes that are caches, not something the user set (upstream
/// `HIDDEN_ATTRIBUTES`, and `enabledTime`, which upstream keeps in the
/// profile instead).
const HIDDEN_ATTRIBUTES: &[&str] = &["noContent", "installTime", "content", "endorsed", "newestFileId", "lastUpdateTime", "enabledTime"];

/// What happened (upstream `IHistoryEvent.type` and `data`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "kebab-case")]
pub enum Event {
    ModEnabled { id: String, name: String, profile_id: String, profile_name: String },
    ModDisabled { id: String, name: String, profile_id: String, profile_name: String },
    ModInstalled { id: String, name: String },
    ModUninstalled { id: String, name: String },
    ModAttributeChanged { id: String, name: String, attribute: String, from: Value, to: Value },
    WillDeploy,
    DidDeploy,
    /// `old_state` is whether it was enabled before (upstream `oldState`).
    PluginEnabled { id: String, name: String, old_state: bool, profile_id: String, profile_name: String },
    PluginDisabled { id: String, name: String, old_state: bool, profile_id: String, profile_name: String },
    PluginsSorted,
    /// Written by a newer version (read with `lenient_event`).
    Unsupported,
}

/// One entry of a stack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEvent {
    pub id: String,
    pub game_id: String,
    pub timestamp: DateTime<Utc>,
    #[serde(default)]
    pub reverted: bool,
    #[serde(deserialize_with = "lenient_event")]
    pub event: Event,
}

/// An event this version doesn't know is kept, as [`Event::Unsupported`].
fn lenient_event<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Event, D::Error> {
    let value = Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or(Event::Unsupported))
}

/// Upstream `Revertability`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Revertability {
    Yes,
    /// This kind of event can't be reverted.
    Never,
    /// It could, but not this one any more (the state changed since).
    Invalid,
}

/// A text to translate: upstream's English key and its `{{ }}` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub key: &'static str,
    pub args: Vec<(&'static str, String)>,
}

impl Text {
    fn new(key: &'static str) -> Self {
        Self { key, args: Vec::new() }
    }
    fn arg(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.args.push((name, value.into()));
        self
    }
    /// The English text, for logs and tests.
    pub fn english(&self) -> String {
        let mut out = self.key.to_string();
        for (name, value) in &self.args {
            out = out.replace(&format!("{{{{ {name} }}}}"), value).replace(&format!("{{{{{name}}}}}"), value);
        }
        out
    }
}

/// Upstream `midClip`: long values keep their start and end.
fn mid_clip(input: &str, max: usize) -> String {
    let chars: Vec<char> = input.chars().collect();
    if chars.len() <= max {
        return input.to_string();
    }
    let half = max / 2;
    let head: String = chars[..half - 2].iter().collect();
    let tail: String = chars[chars.len() - (half - 1)..].iter().collect();
    format!("{head}...{tail}")
}

/// Upstream `shorten`: strings and objects clipped to 20 characters.
fn shorten(value: &Value) -> String {
    match value {
        Value::String(s) => mid_clip(s, 20),
        Value::Null => "undefined".into(),
        Value::Bool(_) | Value::Number(_) => value.to_string(),
        _ => mid_clip(&value.to_string(), 20),
    }
}

impl Event {
    /// Upstream `describe`.
    pub fn describe(&self) -> Text {
        match self {
            Event::ModEnabled { name, profile_name, .. } => {
                Text::new("Mod was enabled: {{ name }} (Profile: {{ profileName }})").arg("name", name).arg("profileName", profile_name)
            }
            Event::ModDisabled { name, profile_name, .. } => {
                Text::new("Mod was disabled: {{ name }} (Profile: {{ profileName }})").arg("name", name).arg("profileName", profile_name)
            }
            Event::ModUninstalled { name, .. } => Text::new("Mod was uninstalled: {{ name }}").arg("name", name),
            Event::ModInstalled { name, .. } => Text::new("Mod was installed: {{ name }}").arg("name", name),
            Event::ModAttributeChanged { name, attribute, to, .. } => {
                Text::new("Mod \"{{ name }}\" attribute \"{{ attribute }}\" set: {{ to }}").arg("name", name).arg("attribute", attribute).arg("to", shorten(to))
            }
            Event::WillDeploy => Text::new("Deployment started"),
            Event::DidDeploy => Text::new("Deployment finished"),
            Event::PluginEnabled { name, profile_name, .. } => {
                Text::new("Plugin was enabled: {{ name }} (Profile: {{ profileName }})").arg("name", name).arg("profileName", profile_name)
            }
            Event::PluginDisabled { name, profile_name, .. } => {
                Text::new("Plugin was disabled: {{ name }} (Profile: {{ profileName }})").arg("name", name).arg("profileName", profile_name)
            }
            Event::PluginsSorted => Text::new("Plugins were sorted"),
            Event::Unsupported => Text::new("Unsupported event"),
        }
    }

    /// Upstream `describeRevert`: the revert button's label, `None` when
    /// this kind can't be reverted.
    pub fn describe_revert(&self) -> Option<Text> {
        Some(match self {
            Event::ModEnabled { .. } => Text::new("Disable mod"),
            Event::ModDisabled { .. } => Text::new("Enable mod"),
            Event::ModInstalled { .. } => Text::new("Uninstall mod"),
            Event::ModAttributeChanged { from, .. } => Text::new("Revert to {{ from }}").arg("from", shorten(from)),
            // Upstream `renderAct` (ghosting is not ported).
            Event::PluginEnabled { old_state, .. } | Event::PluginDisabled { old_state, .. } => {
                Text::new("{{oldState}} plugin").arg("oldState", if *old_state { "Enable" } else { "Disable" })
            }
            _ => return None,
        })
    }
}

/// The stacks as saved.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Stacks {
    stacks: BTreeMap<String, Vec<HistoryEvent>>,
}

/// One mod as the history compares it.
#[derive(Debug, Clone, PartialEq)]
struct ModDigest {
    name: String,
    /// Upstream's attributes: the mod's attributes with `version` and `author`.
    attributes: Map<String, Value>,
}

/// What the state looked like at the last look.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Baseline {
    game: String,
    mods: BTreeMap<String, ModDigest>,
    /// Profile id → (name, enabled mods).
    profiles: BTreeMap<String, (String, BTreeSet<String>)>,
    /// The active profile's plugins: (profile id, profile name, states).
    plugins: Option<(String, String, PluginStates)>,
    /// After a profile switch: the old profile's list, still on screen
    /// until the plugins are read again (not compared meanwhile).
    stale_plugins: Option<PluginStates>,
}

/// Plugin id (lower case) → (name, enabled).
type PluginStates = BTreeMap<String, (String, bool)>;

impl Baseline {
    pub(crate) fn of(game: &str, gs: &GameState, plugins: Option<&[crate::games::gamebryo::plugins::PluginRow]>) -> Self {
        let mods = gs
            .mods
            .values()
            .filter(|m| m.mod_type != "collection")
            .map(|m| {
                let mut attributes = m.attributes.clone();
                if let Some(v) = &m.version {
                    attributes.insert("version".into(), Value::String(v.clone()));
                }
                if let Some(a) = &m.author {
                    attributes.insert("author".into(), Value::String(a.clone()));
                }
                (m.id.clone(), ModDigest { name: crate::mod_meta::display_name(m).to_string(), attributes })
            })
            .collect();
        let profiles = gs.profiles.values().map(|p| (p.id.clone(), (p.name.clone(), gs.enabled_in(&p.id)))).collect();
        let plugins = plugins.map(|rows| {
            let profile = gs.active_profile().map(|p| (p.id.clone(), p.name.clone())).unwrap_or_default();
            let rows = rows.iter().filter(|r| !r.native).map(|r| (r.name.to_lowercase(), (r.name.clone(), r.enabled))).collect();
            (profile.0, profile.1, rows)
        });
        Self { game: game.to_string(), mods, profiles, plugins, stale_plugins: None }
    }

    /// Set the plugin list aside while it is the previous profile's.
    fn settle_plugins(&mut self, prev: &Baseline) {
        let Some((profile, _, rows)) = &self.plugins else { return };
        let stale = prev.game == self.game
            && (prev.stale_plugins.as_ref() == Some(rows) || prev.plugins.as_ref().is_some_and(|(p, _, _)| p != profile));
        if stale {
            self.stale_plugins = Some(rows.clone());
            self.plugins = None;
        }
    }
}

/// What changed between two looks at the same game: the events (stack,
/// event) and the names of sticky mods that got enabled.
pub(crate) fn diff(prev: &Baseline, cur: &Baseline) -> (Vec<(&'static str, Event)>, Vec<String>) {
    let mut events = Vec::new();
    let mut sticky = Vec::new();
    if prev.game != cur.game {
        return (events, sticky);
    }
    // Installed and removed (upstream: the mod's state became "installed", or it went).
    for (id, m) in &cur.mods {
        match prev.mods.get(id) {
            None => events.push((MODS, Event::ModInstalled { id: id.clone(), name: m.name.clone() })),
            Some(before) if before.attributes != m.attributes => {
                // Only changes of attributes that had a value (not their first setting).
                for (attr, to) in &m.attributes {
                    if HIDDEN_ATTRIBUTES.contains(&attr.as_str()) {
                        continue;
                    }
                    if let Some(from) = before.attributes.get(attr).filter(|from| *from != to) {
                        events.push((
                            MODS,
                            Event::ModAttributeChanged {
                                id: id.clone(),
                                name: m.name.clone(),
                                attribute: attr.clone(),
                                from: from.clone(),
                                to: to.clone(),
                            },
                        ));
                    }
                }
            }
            Some(_) => {}
        }
    }
    for (id, m) in &prev.mods {
        if !cur.mods.contains_key(id) {
            events.push((MODS, Event::ModUninstalled { id: id.clone(), name: m.name.clone() }));
        }
    }
    // Enabled and disabled, per profile (upstream `triggerEnabledEvents`).
    let empty = BTreeSet::new();
    for (pid, (pname, enabled)) in &cur.profiles {
        let before = prev.profiles.get(pid).map(|(_, set)| set);
        for id in enabled.union(before.unwrap_or(&empty)) {
            let Some(m) = cur.mods.get(id) else { continue };
            let (was, is) = (before.is_some_and(|b| b.contains(id)), enabled.contains(id));
            if was == is {
                continue;
            }
            // `sticky_mods`: a mod known before, disabled, now enabled.
            if is && before.is_some() && prev.mods.contains_key(id) && m.attributes.get("sticky") == Some(&Value::Bool(true)) {
                sticky.push(m.name.clone());
            }
            let (id, name, profile_id, profile_name) = (id.clone(), m.name.clone(), pid.clone(), pname.clone());
            events.push((MODS, if is { Event::ModEnabled { id, name, profile_id, profile_name } } else { Event::ModDisabled { id, name, profile_id, profile_name } }));
        }
    }
    // Plugins turned on or off in the same profile (upstream watches `loadOrder`).
    if let (Some((p_prev, _, before)), Some((p_cur, p_name, now))) = (&prev.plugins, &cur.plugins)
        && p_prev == p_cur
    {
        for (id, (name, enabled)) in now {
            let Some((_, was)) = before.get(id) else { continue };
            if was == enabled {
                continue;
            }
            let (id, name, old_state, profile_id, profile_name) = (id.clone(), name.clone(), *was, p_cur.clone(), p_name.clone());
            events.push((
                PLUGINS,
                if *enabled {
                    Event::PluginEnabled { id, name, old_state, profile_id, profile_name }
                } else {
                    Event::PluginDisabled { id, name, old_state, profile_id, profile_name }
                },
            ));
        }
    }
    (events, sticky)
}

/// The engine's history: the stacks and the last look at the state.
#[derive(Default)]
pub(crate) struct HistoryState {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    loaded: bool,
    stacks: Stacks,
    baseline: Option<Baseline>,
    seen_revision: u64,
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..10].to_string()
}

impl Inner {
    fn push(&mut self, stack: &str, game_id: &str, event: Event) {
        let list = self.stacks.stacks.entry(stack.to_string()).or_default();
        list.push(HistoryEvent { id: new_id(), game_id: game_id.to_string(), timestamp: Utc::now(), reverted: false, event });
        if list.len() > STACK_SIZE {
            let extra = list.len() - STACK_SIZE;
            list.drain(..extra);
        }
    }
}

impl Engine {
    fn history_file(&self) -> std::path::PathBuf {
        self.paths.root.join("history.json")
    }

    fn history_lock(&self) -> parking_lot::MutexGuard<'_, Inner> {
        let mut h = self.history.inner.lock();
        if !h.loaded {
            h.loaded = true;
            h.stacks = crate::fsops::read_json(&self.history_file()).ok().flatten().unwrap_or_default();
        }
        h
    }

    fn save_history(&self, h: &Inner) {
        if let Err(e) = crate::fsops::write_json_atomic(&self.history_file(), &h.stacks) {
            tracing::warn!("saving the event history: {e:#}");
        }
    }

    /// Record what changed since the last look (called when state is saved).
    pub(crate) fn record_history(&self) {
        let rev = self.revision();
        let sticky = {
            let mut h = self.history_lock();
            if h.seen_revision == rev {
                return;
            }
            h.seen_revision = rev;
            let cur = {
                let s = self.snapshot();
                let Some(game) = s.game.as_ref() else { return };
                // An unreadable mod list is not "every mod was removed".
                if s.state_problems.iter().any(|p| matches!(p, crate::storage_ops::StateProblem::Game { game: g, .. } if *g == game.id)) {
                    h.baseline = None;
                    return;
                }
                Baseline::of(&game.id, &s.game_state, s.plugins.as_deref())
            };
            let mut cur = cur;
            let (events, sticky) = match &h.baseline {
                Some(prev) => {
                    cur.settle_plugins(prev);
                    diff(prev, &cur)
                }
                None => (Vec::new(), Vec::new()),
            };
            let game = cur.game.clone();
            h.baseline = Some(cur);
            if !events.is_empty() {
                for (stack, event) in events {
                    h.push(stack, &game, event);
                }
                self.save_history(&h);
            }
            sticky
        };
        for name in sticky {
            self.notify(
                Level::Warning,
                format!("{name} is \"sticky\". Disabling it at a later time will probably  make all savegames created with it unusable. Keep a backup!"),
            );
        }
    }

    /// Add an event that isn't a change of state (a deployment, a sort).
    pub(crate) fn add_history(&self, stack: &str, game_id: &str, event: Event) {
        // What changed before it is recorded first, to keep the order.
        self.record_history();
        let mut h = self.history_lock();
        h.push(stack, game_id, event);
        self.save_history(&h);
    }

    /// The events of a stack, newest first.
    pub fn history(&self, stack: &str) -> Vec<HistoryEvent> {
        self.record_history();
        self.history_lock().stacks.stacks.get(stack).map(|l| l.iter().rev().cloned().collect()).unwrap_or_default()
    }

    /// Whether an event can be reverted now (upstream `canRevert`, with
    /// `reverted` events "invalid" as the dialog has it).
    pub fn history_revertability(&self, ev: &HistoryEvent) -> Revertability {
        if ev.event.describe_revert().is_none() {
            return Revertability::Never;
        }
        if ev.reverted {
            return Revertability::Invalid;
        }
        let s = self.snapshot();
        if s.game.as_ref().is_none_or(|g| g.id != ev.game_id) {
            return Revertability::Invalid;
        }
        let gs = &s.game_state;
        let possible = match &ev.event {
            Event::ModEnabled { id, profile_id, .. } => {
                gs.profiles.contains_key(profile_id) && gs.mods.contains_key(id) && gs.enabled_in(profile_id).contains(id)
            }
            Event::ModDisabled { id, profile_id, .. } => {
                gs.profiles.contains_key(profile_id) && gs.mods.contains_key(id) && !gs.enabled_in(profile_id).contains(id)
            }
            Event::ModInstalled { id, .. } => gs.mods.contains_key(id),
            Event::ModAttributeChanged { id, attribute, to, .. } => gs.mods.get(id).is_some_and(|m| {
                let now = match attribute.as_str() {
                    "version" => m.version.clone().map(Value::String),
                    "author" => m.author.clone().map(Value::String),
                    _ => m.attributes.get(attribute).cloned(),
                };
                now.as_ref() == Some(to)
            }),
            Event::PluginEnabled { id, profile_id, .. } | Event::PluginDisabled { id, profile_id, .. } => {
                let wanted = matches!(ev.event, Event::PluginEnabled { .. });
                gs.active_profile == *profile_id
                    && s.plugins.as_ref().is_some_and(|rows| rows.iter().any(|r| r.name.to_lowercase() == *id && r.enabled == wanted))
            }
            _ => false,
        };
        if possible { Revertability::Yes } else { Revertability::Invalid }
    }

    /// Revert an event (upstream `onReverted`, then `revert`; on an error
    /// "Failed to revert event" and the event is no longer marked).
    pub fn revert_history_event(self: &Arc<Self>, stack: &str, id: &str) {
        let Some(ev) = self.history(stack).into_iter().find(|e| e.id == id) else { return };
        if self.history_revertability(&ev) != Revertability::Yes {
            return;
        }
        self.mark_reverted(stack, id, true);
        if let Err(e) = self.revert_now(&ev) {
            self.notify(Level::Error, format!("Failed to revert event: {e:#}"));
            self.mark_reverted(stack, id, false);
        }
    }

    fn mark_reverted(&self, stack: &str, id: &str, reverted: bool) {
        let mut h = self.history_lock();
        if let Some(e) = h.stacks.stacks.get_mut(stack).and_then(|l| l.iter_mut().find(|e| e.id == id)) {
            e.reverted = reverted;
        }
        self.save_history(&h);
        drop(h);
        // Redraw the dialog.
        self.mutate(|_| {});
    }

    fn revert_now(self: &Arc<Self>, ev: &HistoryEvent) -> Result<()> {
        let active = self.snapshot().game_state.active_profile.clone();
        let set_enabled = |id: &str, profile: &str, enabled: bool| {
            if profile == active {
                self.set_mod_enabled(id, enabled);
            } else {
                self.mutate_persisted(|s| s.game_state.set_enabled_in(profile, id, enabled));
            }
        };
        match &ev.event {
            Event::ModEnabled { id, profile_id, .. } => set_enabled(id, profile_id, false),
            Event::ModDisabled { id, profile_id, .. } => set_enabled(id, profile_id, true),
            Event::ModInstalled { id, .. } => self.remove_mod(id),
            Event::ModAttributeChanged { id, attribute, from, .. } => {
                self.set_mod_attribute(std::slice::from_ref(id), attribute, Some(from.clone()))
            }
            Event::PluginEnabled { name, old_state, .. } | Event::PluginDisabled { name, old_state, .. } => {
                self.set_plugins_enabled(vec![name.clone()], *old_state)
            }
            _ => return Err(anyhow!("this event can't be reverted")),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::gamebryo::plugins::PluginRow;
    use crate::state::{AppPaths, ModEntry, Settings};

    fn state() -> GameState {
        let mut gs = GameState::default();
        for id in ["a", "b"] {
            gs.mods.insert(id.into(), ModEntry::new_for_test(id));
        }
        gs.mods.get_mut("b").unwrap().enabled = false;
        gs.ensure_profiles();
        gs
    }

    fn plugin(name: &str, enabled: bool) -> PluginRow {
        PluginRow { name: name.into(), enabled, native: false, master: false, light: false, index: None, mod_name: None, ghost: false }
    }

    fn english(events: &[(&str, Event)]) -> Vec<String> {
        events.iter().map(|(_, e)| e.describe().english()).collect()
    }

    #[test]
    fn installs_removals_and_toggles_are_events() {
        let mut gs = state();
        let before = Baseline::of("skyrimse", &gs, None);
        gs.mods.insert("c".into(), ModEntry::new_for_test("c"));
        gs.mods.remove("a");
        gs.forget_mod("a");
        gs.mods.get_mut("b").unwrap().enabled = true;
        let (events, sticky) = diff(&before, &Baseline::of("skyrimse", &gs, None));
        assert_eq!(english(&events), [
            "Mod was installed: c",
            "Mod was uninstalled: a",
            "Mod was enabled: b (Profile: Default)",
            "Mod was enabled: c (Profile: Default)",
        ]);
        assert!(sticky.is_empty());
        assert!(events.iter().all(|(s, _)| *s == MODS));
    }

    #[test]
    fn switching_profiles_is_not_toggling_mods() {
        let mut gs = state();
        let empty = gs.create_profile("Empty", None, None);
        let before = Baseline::of("skyrimse", &gs, None);
        gs.switch_profile(&empty).unwrap();
        let (events, _) = diff(&before, &Baseline::of("skyrimse", &gs, None));
        assert!(events.is_empty(), "{:?}", english(&events));
        // Another game's state is never compared with this one's.
        assert!(diff(&before, &Baseline::of("fallout4", &state(), None)).0.is_empty());
    }

    #[test]
    fn attribute_changes_but_not_first_settings_or_caches() {
        let mut gs = state();
        gs.mods.get_mut("a").unwrap().attributes.insert("notes".into(), Value::String("old".into()));
        let before = Baseline::of("skyrimse", &gs, None);
        let a = gs.mods.get_mut("a").unwrap();
        a.attributes.insert("notes".into(), Value::String("a much longer note than twenty".into()));
        a.attributes.insert("color".into(), Value::String("red".into()));
        a.attributes.insert("enabledTime".into(), Value::from(5));
        a.version = Some("1.1".into());
        let (events, _) = diff(&before, &Baseline::of("skyrimse", &gs, None));
        assert_eq!(english(&events), ["Mod \"a\" attribute \"notes\" set: a much l...an twenty"]);
        assert_eq!(events[0].1.describe_revert().unwrap().english(), "Revert to old");
        // A version that was set before does count.
        let before = Baseline::of("skyrimse", &gs, None);
        gs.mods.get_mut("a").unwrap().version = Some("1.2".into());
        assert_eq!(english(&diff(&before, &Baseline::of("skyrimse", &gs, None)).0), ["Mod \"a\" attribute \"version\" set: 1.2"]);
    }

    #[test]
    fn sticky_mods_warn_when_enabled() {
        let mut gs = state();
        gs.mods.get_mut("b").unwrap().attributes.insert("sticky".into(), Value::Bool(true));
        let before = Baseline::of("x", &gs, None);
        gs.mods.get_mut("b").unwrap().enabled = true;
        let (_, sticky) = diff(&before, &Baseline::of("x", &gs, None));
        assert_eq!(sticky, ["b"]);
        // Not a fresh install that comes enabled (upstream checks mods it knew).
        let before = Baseline::of("x", &gs, None);
        let mut c = ModEntry::new_for_test("c");
        c.attributes.insert("sticky".into(), Value::Bool(true));
        gs.mods.insert("c".into(), c);
        assert!(diff(&before, &Baseline::of("x", &gs, None)).1.is_empty());
    }

    #[test]
    fn plugin_toggles_in_the_same_profile() {
        let gs = state();
        let before = Baseline::of("skyrimse", &gs, Some(&[plugin("A.esp", true), plugin("B.esp", false)]));
        let now = Baseline::of("skyrimse", &gs, Some(&[plugin("A.esp", false), plugin("B.esp", true), plugin("New.esp", true)]));
        let (events, _) = diff(&before, &now);
        assert_eq!(english(&events), ["Plugin was disabled: A.esp (Profile: Default)", "Plugin was enabled: B.esp (Profile: Default)"]);
        assert!(events.iter().all(|(s, _)| *s == PLUGINS));
        assert_eq!(events[0].1.describe_revert().unwrap().english(), "Enable plugin");
        assert_eq!(events[1].1.describe_revert().unwrap().english(), "Disable plugin");
        // The first read of the list is not a change.
        assert!(diff(&Baseline::of("skyrimse", &gs, None), &now).0.is_empty());
    }

    #[test]
    fn a_profile_switch_waits_for_the_new_profiles_plugins() {
        let mut gs = state();
        let other = gs.create_profile("Other", None, None);
        let old = [plugin("A.esp", true)];
        let prev = Baseline::of("skyrimse", &gs, Some(&old));
        gs.switch_profile(&other).unwrap();
        // The switch: the list on screen is still the old profile's.
        let mut cur = Baseline::of("skyrimse", &gs, Some(&old));
        cur.settle_plugins(&prev);
        assert!(diff(&prev, &cur).0.is_empty());
        let prev = cur;
        let mut cur = Baseline::of("skyrimse", &gs, Some(&old));
        cur.settle_plugins(&prev);
        assert!(cur.plugins.is_none(), "still the old list");
        // The new profile's list is read: taken as it is, no events.
        let prev = cur;
        let mut cur = Baseline::of("skyrimse", &gs, Some(&[plugin("A.esp", false)]));
        cur.settle_plugins(&prev);
        assert!(diff(&prev, &cur).0.is_empty());
        // Then changes count again.
        let prev = cur;
        let mut cur = Baseline::of("skyrimse", &gs, Some(&[plugin("A.esp", true)]));
        cur.settle_plugins(&prev);
        assert_eq!(english(&diff(&prev, &cur).0), ["Plugin was enabled: A.esp (Profile: Other)"]);
    }

    #[test]
    fn events_survive_a_round_trip_and_unknown_ones_load() {
        let ev = HistoryEvent {
            id: "x".into(),
            game_id: "skyrimse".into(),
            timestamp: Utc::now(),
            reverted: false,
            event: Event::ModAttributeChanged { id: "a".into(), name: "A".into(), attribute: "notes".into(), from: Value::Null, to: Value::from(3) },
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<HistoryEvent>(&json).unwrap(), ev);
        let deploy = serde_json::to_value(Event::WillDeploy).unwrap();
        assert_eq!(deploy, serde_json::json!({ "type": "will-deploy" }));
        let unknown: HistoryEvent = serde_json::from_value(serde_json::json!({
            "id": "y", "game_id": "skyrimse", "timestamp": "2026-01-01T00:00:00Z",
            "event": { "type": "plugin-ghosted", "data": { "id": "a" } }
        }))
        .unwrap();
        assert_eq!(unknown.event, Event::Unsupported);
        assert_eq!(mid_clip("abcdefghijklmnopqrstuvwxyz", 20), "abcdefgh...rstuvwxyz");
    }

    fn wait_for(what: &str, ok: impl Fn() -> bool) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !ok() {
            assert!(std::time::Instant::now() < until, "timed out waiting for {what}");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// The engine records, keeps the stack and reverts, on a fake game.
    #[test]
    fn engine_records_and_reverts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let game_dir = tmp.path().join("game");
        let exe = game_dir.join("bin/x64/Cyberpunk2077.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"exe").unwrap();
        let paths = AppPaths { root: root.clone() };
        let mut settings = Settings { active_game: Some("cyberpunk2077".into()), reuse_vortex_downloads: false, ..Default::default() };
        settings.game_paths.insert("cyberpunk2077".into(), game_dir.clone());
        std::fs::create_dir_all(&root).unwrap();
        settings.save(&paths).unwrap();
        let engine = Engine::with_paths(paths.clone()).unwrap();
        assert_eq!(engine.game_dir().as_deref(), Some(game_dir.as_path()), "must never touch the real game");

        engine.record_history();
        engine.mutate_persisted(|s| {
            s.game_state.mods.insert("m".into(), ModEntry::new_for_test("m"));
        });
        engine.record_history();
        let events = engine.history(MODS);
        assert_eq!(events.iter().map(|e| e.event.describe().english()).collect::<Vec<_>>(), [
            "Mod was enabled: m (Profile: Default)",
            "Mod was installed: m",
        ], "newest first");
        let enabled = events[0].clone();
        assert_eq!(engine.history_revertability(&enabled), Revertability::Yes);

        engine.revert_history_event(MODS, &enabled.id);
        assert!(!engine.snapshot().game_state.mods["m"].enabled);
        let events = engine.history(MODS);
        assert_eq!(events[0].event.describe().english(), "Mod was disabled: m (Profile: Default)");
        let reverted = events.iter().find(|e| e.id == enabled.id).unwrap();
        assert!(reverted.reverted);
        assert_eq!(engine.history_revertability(reverted), Revertability::Invalid);
        // "Enable mod" on the disable is possible, "Disable mod" on the enable no longer.
        assert_eq!(engine.history_revertability(&events[0]), Revertability::Yes);

        // Kept on disk, at most STACK_SIZE.
        for _ in 0..STACK_SIZE + 5 {
            engine.add_history(MODS, "cyberpunk2077", Event::DidDeploy);
        }
        let saved: Stacks = crate::fsops::read_json(&root.join("history.json")).unwrap().unwrap();
        assert_eq!(saved.stacks[MODS].len(), STACK_SIZE);
        assert_eq!(engine.history_revertability(&saved.stacks[MODS][0]), Revertability::Never);
        wait_for("the engine to settle", || !engine.snapshot().deploying);
    }
}
