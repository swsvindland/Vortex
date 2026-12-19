//! The game version check (upstream `test-gameversion`), run when a game is
//! activated and when mods were installed or removed:
//!
//! - mods that say which game versions they work with (`minGameVersion`,
//!   `maxGameVersion`, set by Pillars of Eternity II's installer) and don't
//!   work with the installed one: "Incompatible mods";
//! - else, the game was updated since the last check: "Game updated", with
//!   a word about the script extender for the Bethesda games.
//!
//! The version seen last is kept per game in the settings (upstream
//! `persistent.gameMode.versions`).

use std::cmp::Ordering;
use std::sync::Arc;

use anyhow::Result;

use crate::engine::Engine;
use crate::state::ModEntry;
use crate::test_runner::{Check, Event, Severity, TestResult};

pub const GAME_VERSION: Check = Check { id: "game-version", events: &[Event::GameActivated, Event::ModInstalled], run: check };

/// The script extender to wait for after an update (upstream `gamebryoUpdate`).
fn update_text(game_id: &str) -> Option<String> {
    let se = match game_id {
        "oblivion" => "obse",
        "skyrim" => "skse",
        "skyrimse" => "skse64",
        "fallout3" => "fose",
        "falloutnv" => "nvse",
        "fallout4" => "f4se",
        "starfield" => "sfse",
        _ => return None,
    };
    Some(format!(
        "\"{se}\" in particular and all plugins for it will need to be updated. If this update was released only recently, \
         you may have to wait for {se} to be updated as well."
    ))
}

/// Compare two versions as Windows' four numbers (upstream `compareQuadVer`):
/// the numbers both have, left to right. Something that isn't a number
/// compares as equal, as upstream's `NaN` does.
pub fn compare_versions(lhs: &str, rhs: &str) -> Ordering {
    let parse = |v: &str| -> Vec<Option<i64>> {
        v.split('.')
            .map(|seg| {
                let t = seg.trim_start();
                let digits: String = t.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
                digits.parse().ok()
            })
            .collect()
    };
    for (l, r) in parse(lhs).into_iter().zip(parse(rhs)) {
        match (l, r) {
            (Some(l), Some(r)) if l != r => return l.cmp(&r),
            (Some(_), Some(_)) => {}
            _ => return Ordering::Equal,
        }
    }
    Ordering::Equal
}

/// The mod works with game `version` (upstream `isCompatible`).
pub fn is_compatible(m: &ModEntry, version: &str) -> bool {
    let attr = |key: &str| m.attributes.get(key).and_then(|v| v.as_str()).map(str::to_string);
    if let Some(min) = attr("minGameVersion")
        && compare_versions(&min, version) == Ordering::Greater
    {
        return false;
    }
    if let Some(max) = attr("maxGameVersion")
        && compare_versions(&max, version) == Ordering::Less
    {
        return false;
    }
    true
}

/// What the check reports for the game at `current`, given the version seen
/// last and the game's mods.
pub fn evaluate<'a>(game_id: &str, previous: Option<&str>, current: Option<&str>, mods: impl Iterator<Item = &'a ModEntry>) -> Option<TestResult> {
    if let Some(current) = current {
        let incompatible: Vec<String> = mods.filter(|m| !is_compatible(m, current)).map(|m| format!("\"{}\"", m.name)).collect();
        if !incompatible.is_empty() {
            return Some(TestResult::new(
                Severity::Warning,
                "Incompatible mods",
                format!(
                    "Some mods are incompatible with the current game version, please check if updates are available:\n\n{}",
                    incompatible.join("\n")
                ),
            ));
        }
    }
    let (Some(before), Some(after)) = (previous, current) else { return None };
    if before == after {
        return None;
    }
    // Every game here: "usually game updates invalidate some mods but not all".
    let mut text = format!("The game has been updated from {before} to {after}.\n\nYou may have to update mods to be compatible.");
    if let Some(more) = update_text(game_id) {
        text.push_str("\n\n");
        text.push_str(&more);
    }
    Some(TestResult::new(Severity::Warning, "Game updated", text))
}

fn check(engine: &Arc<Engine>) -> Result<Option<TestResult>> {
    let Some(game) = engine.game() else { return Ok(None) };
    let current = engine.game_dir().and_then(|dir| game.installed_version(&dir));
    let (previous, result) = {
        let s = engine.snapshot();
        let previous = s.settings.game_versions.get(game.id()).cloned();
        let result = evaluate(game.id(), previous.as_deref(), current.as_deref(), s.game_state.mods.values());
        (previous, result)
    };
    if previous != current {
        engine.mutate(|s| match &current {
            Some(v) => {
                s.settings.game_versions.insert(game.id().to_string(), v.clone());
            }
            None => {
                s.settings.game_versions.remove(game.id());
            }
        });
        engine.snapshot().settings.save(&engine.paths)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(min: Option<&str>, max: Option<&str>) -> ModEntry {
        let mut m = ModEntry::new_for_test("m");
        m.name = "Some Mod".into();
        if let Some(v) = min {
            m.attributes.insert("minGameVersion".into(), v.into());
        }
        if let Some(v) = max {
            m.attributes.insert("maxGameVersion".into(), v.into());
        }
        m
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert_eq!(compare_versions("1.10.0.0", "1.9.0.0"), Ordering::Greater);
        assert_eq!(compare_versions("1.6.1170.0", "1.6.1170"), Ordering::Equal);
        assert_eq!(compare_versions("1.0", "9.0"), Ordering::Less);
        assert_eq!(compare_versions("beta", "1.0"), Ordering::Equal);
    }

    #[test]
    fn mods_outside_their_versions_are_incompatible() {
        assert!(is_compatible(&with(None, None), "1.0"));
        assert!(is_compatible(&with(Some("1.0"), Some("9.0")), "4.1.0.25"));
        assert!(!is_compatible(&with(Some("5.0"), None), "4.1"));
        assert!(!is_compatible(&with(None, Some("4.0")), "4.1"));
        let mods = [with(Some("5.0"), None)];
        let r = evaluate("pillarsofeternity2", Some("4.0"), Some("4.1"), mods.iter()).unwrap();
        assert_eq!(r.short, "Incompatible mods");
        assert!(r.long.unwrap().ends_with("please check if updates are available:\n\n\"Some Mod\""));
    }

    #[test]
    fn an_update_is_reported_once() {
        assert!(evaluate("skyrimse", None, Some("1.6.1170.0"), [].iter()).is_none(), "first seen");
        assert!(evaluate("skyrimse", Some("1.6.1170.0"), Some("1.6.1170.0"), [].iter()).is_none());
        assert!(evaluate("skyrimse", Some("1.6.1170.0"), None, [].iter()).is_none());
        let r = evaluate("skyrimse", Some("1.6.640.0"), Some("1.6.1170.0"), [].iter()).unwrap();
        assert_eq!((r.short.as_str(), r.severity), ("Game updated", Severity::Warning));
        let long = r.long.unwrap();
        assert!(long.starts_with("The game has been updated from 1.6.640.0 to 1.6.1170.0.\n\nYou may have to update mods to be compatible.\n\n"));
        assert!(long.contains("\"skse64\" in particular and all plugins for it will need to be updated."));
        let r = evaluate("stardewvalley", Some("1.5"), Some("1.6"), [].iter()).unwrap();
        assert!(r.long.unwrap().ends_with("You may have to update mods to be compatible."));
    }
}
