//! The FOMOD installer dialog's model: upstream's
//! `installer_fomod_shared/views/InstallerDialog.tsx` together with the step
//! handling of its C# engine.
//!
//! The UI shows [`FomodDialog::view`] and reports clicks. Steps are entered in
//! order, each preselected the way an unattended install would choose (the
//! recorded choices, else Required and Recommended options), and the group
//! rules are kept the same way. When the user finishes, [`FomodDialog::choices`]
//! records every group of the steps shown, and `engine::run` replays those
//! exactly like a collection's choices, so what was on screen is what installs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use super::engine::{self, Env, FileProbe};
use super::script::{GroupType, ModuleConfig, PluginType};
use crate::install::{FomodChoices, FomodGroupChoice, FomodPluginChoice, FomodStepChoice};

/// How a group lets the user pick: radio buttons for `ExactlyOne` and
/// `AtMostOne` (with a "None" option), checkboxes otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pick {
    Any,
    AtLeastOne,
    AtMostOne,
    ExactlyOne,
    All,
}

impl Pick {
    pub fn is_radio(self) -> bool {
        matches!(self, Pick::AtMostOne | Pick::ExactlyOne)
    }
}

/// What the dialog shows for the current step.
#[derive(Debug, Clone, PartialEq)]
pub struct FomodView {
    pub module_name: String,
    pub module_image: Option<PathBuf>,
    pub step_name: String,
    /// Upstream's progress bar: `step` out of `last` (all steps, shown or not).
    pub step: usize,
    pub last: usize,
    /// Name of the previous step shown; `None` on the first one.
    pub previous: Option<String>,
    /// Name of the next step that will show; `None` when this one is the last ("Finish").
    pub next: Option<String>,
    pub groups: Vec<GroupView>,
}

impl FomodView {
    /// Next/Finish is enabled when every group's rule is met.
    pub fn can_continue(&self) -> bool {
        self.groups.iter().all(|g| g.problem.is_none())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GroupView {
    pub name: String,
    pub pick: Pick,
    pub options: Vec<OptionView>,
    /// The rule the selection breaks, as upstream words it ("Select exactly one").
    pub problem: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OptionView {
    pub name: String,
    pub description: String,
    pub image: Option<PathBuf>,
    pub selected: bool,
    /// The user can't change it: Required, not usable, in a "select all"
    /// group, or a radio group that has a Required option.
    pub locked: bool,
    /// Not usable on this system (`NotUsable`).
    pub unusable: bool,
    /// One of the recorded choices (upstream adds " (Preset)").
    pub preset: bool,
}

/// What [`FomodDialog::advance`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advance {
    /// A group's rule is not met: nothing happened.
    Blocked,
    Moved,
    /// That was the last step: take [`FomodDialog::choices`].
    Finished,
}

pub struct FomodDialog {
    config: Arc<ModuleConfig>,
    /// The folder containing `fomod/`, on disk (images are relative to it).
    root: PathBuf,
    game_dir: PathBuf,
    preset: Option<FomodChoices>,
    /// Per step, once it was shown: the selection per group and option.
    selected: Vec<Option<Vec<Vec<bool>>>>,
    current: usize,
}

impl FomodDialog {
    /// `None` when no step would show, so there is nothing to ask.
    pub(super) fn new(
        config: Arc<ModuleConfig>,
        root: PathBuf,
        game_dir: PathBuf,
        preset: Option<FomodChoices>,
    ) -> Option<Self> {
        let steps = config.steps.len();
        let mut dialog = FomodDialog { config, root, game_dir, preset, selected: vec![None; steps], current: 0 };
        let first = dialog.visible_from(0)?;
        dialog.enter(first);
        Some(dialog)
    }

    pub fn view(&self) -> FomodView {
        let k = self.current;
        let step = &self.config.steps[k];
        let selected = self.selected[k].as_ref().expect("the current step was entered");
        let types = self.types(k);
        let preset = self.preset_marks(k);
        let groups = step
            .groups
            .iter()
            .enumerate()
            .map(|(g, group)| {
                let pick = pick_of(group.kind);
                let has_required = types[g].contains(&PluginType::Required);
                let options = group
                    .plugins
                    .iter()
                    .enumerate()
                    .map(|(o, plugin)| {
                        let kind = types[g][o];
                        let unusable = kind == PluginType::NotUsable;
                        OptionView {
                            name: plugin.name.clone(),
                            description: plugin.description.clone(),
                            image: plugin.image.as_deref().and_then(|p| self.image(p)),
                            selected: selected[g][o],
                            locked: pick == Pick::All
                                || unusable
                                || kind == PluginType::Required
                                || (pick.is_radio() && has_required),
                            unusable,
                            preset: preset.get(g).is_some_and(|marks| marks[o]),
                        }
                    })
                    .collect();
                let count = selected[g].iter().filter(|s| **s).count();
                let problem = match pick {
                    Pick::AtLeastOne if count == 0 => Some("Select at least one"),
                    Pick::AtMostOne if count > 1 => Some("Select at most one"),
                    Pick::ExactlyOne if count != 1 => Some("Select exactly one"),
                    _ => None,
                };
                GroupView { name: group.name.clone(), pick, options, problem }
            })
            .collect();
        FomodView {
            module_name: self.config.module_name.clone(),
            module_image: self.config.module_image.as_deref().and_then(|p| self.image(p)),
            step_name: step.name.clone(),
            step: k,
            last: self.config.steps.len().saturating_sub(1),
            previous: self.visible_before(k).map(|j| self.config.steps[j].name.clone()),
            next: self.visible_from(k + 1).map(|j| self.config.steps[j].name.clone()),
            groups,
        }
    }

    /// A click on an option of the current step: radio groups switch to it,
    /// checkbox groups toggle it. Locked options don't change.
    pub fn select(&mut self, group: usize, option: usize) {
        let k = self.current;
        let Some(g) = self.config.steps[k].groups.get(group) else { return };
        if option >= g.plugins.len() {
            return;
        }
        let types = self.types(k);
        let pick = pick_of(g.kind);
        let kind = types[group][option];
        if pick == Pick::All
            || matches!(kind, PluginType::Required | PluginType::NotUsable)
            || (pick.is_radio() && types[group].contains(&PluginType::Required))
        {
            return;
        }
        let row = &mut self.selected[k].as_mut().expect("entered")[group];
        if pick.is_radio() {
            row.fill(false);
            row[option] = true;
        } else {
            row[option] = !row[option];
        }
        self.settle(k);
    }

    /// The "None" option of an `AtMostOne` group.
    pub fn select_none(&mut self, group: usize) {
        let k = self.current;
        if self.config.steps[k].groups.get(group).is_none_or(|g| g.kind != GroupType::AtMostOne) {
            return;
        }
        self.selected[k].as_mut().expect("entered")[group].fill(false);
        self.settle(k);
    }

    /// Next or Finish.
    pub fn advance(&mut self) -> Advance {
        if !self.view().can_continue() {
            return Advance::Blocked;
        }
        match self.visible_from(self.current + 1) {
            Some(k) => {
                self.enter(k);
                Advance::Moved
            }
            None => Advance::Finished,
        }
    }

    /// Previous: back to the step shown before this one. Choices are kept.
    pub fn back(&mut self) {
        if let Some(k) = self.visible_before(self.current) {
            self.current = k;
            self.settle(k);
        }
    }

    /// The choices made, in upstream's `IChoices` shape: every group of every
    /// step shown; steps not shown are listed without groups, as `run` does.
    pub fn choices(&self) -> FomodChoices {
        let options = self
            .config
            .steps
            .iter()
            .enumerate()
            .map(|(k, step)| {
                let shown = self.selected[k].as_ref().filter(|_| k <= self.current && self.is_visible(k));
                let groups = shown
                    .map(|selected| {
                        step.groups
                            .iter()
                            .zip(selected)
                            .map(|(group, row)| FomodGroupChoice {
                                name: group.name.clone(),
                                choices: group
                                    .plugins
                                    .iter()
                                    .enumerate()
                                    .filter(|(o, _)| row[*o])
                                    .map(|(o, plugin)| FomodPluginChoice { name: plugin.name.clone(), idx: o as i64 })
                                    .collect(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                FomodStepChoice { name: step.name.clone(), groups }
            })
            .collect();
        FomodChoices { kind: "fomod".to_string(), options }
    }

    /// Show step `k`: preselected the first time, its rules rechecked after that.
    fn enter(&mut self, k: usize) {
        self.current = k;
        if self.selected[k].is_some() {
            self.settle(k);
            return;
        }
        let probe = FileProbe::new(&self.game_dir);
        let mut env = Env { flags: self.flags_before(k), probe: &probe };
        let step = &self.config.steps[k];
        let recorded = self.preset_step(k);
        let recorded_groups = recorded.map(|s| engine::by_occurrence(&s.groups, |g| g.name.as_str())).unwrap_or_default();
        let mut seen = HashMap::new();
        let mut rows = Vec::with_capacity(step.groups.len());
        for group in &step.groups {
            let preset = recorded_groups.get(&engine::occurrence(&mut seen, &group.name)).copied();
            let types: Vec<PluginType> = group.plugins.iter().map(|p| env.plugin_type(&p.type_descriptor)).collect();
            // Warnings about recorded choices come again when the choices are replayed.
            let row = engine::select(group, &types, preset, &mut Vec::new());
            for (plugin, on) in group.plugins.iter().zip(&row) {
                if *on {
                    env.flags.extend(plugin.flags.iter().cloned());
                }
            }
            rows.push(row);
        }
        self.selected[k] = Some(rows);
    }

    /// Keep step `k` within the rules after a change: options that became
    /// unusable are dropped, Required ones selected, and a radio group keeps
    /// its Required option. Empty groups are left for the user (the step
    /// shows the rule instead).
    fn settle(&mut self, k: usize) {
        let types = self.types(k);
        let step = &self.config.steps[k];
        let rows = self.selected[k].as_mut().expect("entered");
        for ((group, row), types) in step.groups.iter().zip(rows.iter_mut()).zip(&types) {
            for (slot, kind) in row.iter_mut().zip(types) {
                match kind {
                    PluginType::NotUsable => *slot = false,
                    PluginType::Required => *slot = true,
                    _ => {}
                }
            }
            if pick_of(group.kind).is_radio() {
                let keep = (0..row.len())
                    .find(|&o| row[o] && types[o] == PluginType::Required)
                    .or_else(|| row.iter().position(|s| *s));
                row.fill(false);
                if let Some(o) = keep {
                    row[o] = true;
                }
            }
            if group.kind == GroupType::All {
                for (slot, kind) in row.iter_mut().zip(types) {
                    *slot = *kind != PluginType::NotUsable;
                }
            }
        }
    }

    /// The type of every option of step `k`, evaluated like `engine::run`
    /// does: with the flags of earlier steps and of the groups above.
    fn types(&self, k: usize) -> Vec<Vec<PluginType>> {
        let probe = FileProbe::new(&self.game_dir);
        let mut env = Env { flags: self.flags_before(k), probe: &probe };
        let rows = self.selected[k].as_ref();
        self.config.steps[k]
            .groups
            .iter()
            .enumerate()
            .map(|(g, group)| {
                let types = group.plugins.iter().map(|p| env.plugin_type(&p.type_descriptor)).collect();
                if let Some(row) = rows.map(|r| &r[g]) {
                    for (plugin, on) in group.plugins.iter().zip(row) {
                        if *on {
                            env.flags.extend(plugin.flags.iter().cloned());
                        }
                    }
                }
                types
            })
            .collect()
    }

    /// Condition flags set by the options selected in the steps shown before `k`.
    fn flags_before(&self, k: usize) -> HashMap<String, String> {
        let probe = FileProbe::new(&self.game_dir);
        let mut env = Env { flags: HashMap::new(), probe: &probe };
        for (step, selected) in self.config.steps.iter().zip(&self.selected).take(k) {
            let Some(rows) = selected else { continue };
            if !env.holds(&step.visible) {
                continue;
            }
            for (group, row) in step.groups.iter().zip(rows) {
                for (plugin, on) in group.plugins.iter().zip(row) {
                    if *on {
                        env.flags.extend(plugin.flags.iter().cloned());
                    }
                }
            }
        }
        env.flags
    }

    fn is_visible(&self, k: usize) -> bool {
        let probe = FileProbe::new(&self.game_dir);
        Env { flags: self.flags_before(k), probe: &probe }.holds(&self.config.steps[k].visible)
    }

    fn visible_from(&self, start: usize) -> Option<usize> {
        (start..self.config.steps.len()).find(|&k| self.is_visible(k))
    }

    fn visible_before(&self, end: usize) -> Option<usize> {
        (0..end).rev().find(|&k| self.is_visible(k))
    }

    /// The recorded choices for step `k`, matched like `engine::run` matches them.
    fn preset_step(&self, k: usize) -> Option<&FomodStepChoice> {
        let preset = self.preset.as_ref()?;
        let mut seen = HashMap::new();
        let key = self.config.steps[..=k].iter().map(|s| engine::occurrence(&mut seen, &s.name)).last()?;
        engine::by_occurrence(&preset.options, |s| s.name.as_str()).get(&key).copied()
    }

    /// Per group of step `k`: which options the recorded choices name.
    fn preset_marks(&self, k: usize) -> Vec<Vec<bool>> {
        let Some(recorded) = self.preset_step(k) else { return Vec::new() };
        let recorded_groups = engine::by_occurrence(&recorded.groups, |g| g.name.as_str());
        let mut seen = HashMap::new();
        self.config.steps[k]
            .groups
            .iter()
            .map(|group| {
                let mut marks = vec![false; group.plugins.len()];
                if let Some(choice) = recorded_groups.get(&engine::occurrence(&mut seen, &group.name)) {
                    for o in engine::match_choices(group, choice, &mut Vec::new()) {
                        marks[o] = true;
                    }
                }
                marks
            })
            .collect()
    }

    /// An image named by the script, if the archive has it.
    fn image(&self, relative: &str) -> Option<PathBuf> {
        let path = relative.split('/').fold(self.root.clone(), |path, part| path.join(part));
        path.is_file().then_some(path)
    }
}

fn pick_of(kind: GroupType) -> Pick {
    match kind {
        GroupType::Any => Pick::Any,
        GroupType::AtLeastOne => Pick::AtLeastOne,
        GroupType::AtMostOne => Pick::AtMostOne,
        GroupType::ExactlyOne => Pick::ExactlyOne,
        GroupType::All => Pick::All,
    }
}
