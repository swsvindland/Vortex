//! Debug builds only: `--demo <kind>` shows a made-up collection install, so
//! the collection dialogs can be looked at and screenshotted without Nexus
//! Mods or a game. Kinds: `added`, `mismatch`, `optional`, `failed`, `done`,
//! `paused` (the disk is full), `removing`; and for an installed collection
//! `lux-light`: `update`, `cleanup`, `overlay`.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use vortex_core::collections::manage::{CollectionCleanup, Overlay, RevisionUpdate};
use vortex_core::engine::{CollectionInstall, Engine, InstallStage, MemberStatus, MemberView};

pub fn show(engine: &Arc<Engine>, kind: &str) {
    // Collection upkeep, for an installed collection with slug `lux-light`.
    match kind {
        "update" => {
            let update = RevisionUpdate {
                revision: 4,
                changelog: Some("## What's new\n\n- Added **Lux Via**\n- Removed *SkyUI* (now in the base pack)\n- Fixed the load order of the interior lighting patches".into()),
                changelog_at: Some("2026-11-30T12:00:00Z".into()),
            };
            engine.show_demo_collection_state(Some(("lux-light".into(), update)), None);
            return;
        }
        "cleanup" => {
            let cleanup = CollectionCleanup {
                slug: "lux-light".into(),
                name: "Lux Lighting Pack".into(),
                revision: 4,
                mods: vec![("skyui".into(), "SkyUI".into()), ("smim".into(), "Static Mesh Improvement Mod".into())],
            };
            engine.show_demo_collection_state(None, Some(cleanup));
            return;
        }
        "overlay" => {
            for (name, text) in [
                ("Static Mesh Improvement Mod", "Pick **Full** in the installer.\n\nThen disable the *Lite* textures."),
                ("Lux", "Load Lux after every other lighting mod.\n\n1. Open the plugins page\n2. Sort\n3. Check that `Lux.esp` is near the end"),
            ] {
                engine.show_overlay(Overlay {
                    id: format!("install-instructions-{name}"),
                    title: name.into(),
                    text: text.into(),
                    collection: Some("lux-light".into()),
                });
            }
            return;
        }
        _ => {}
    }
    let member = |name: &str, optional: bool, status: MemberStatus| MemberView {
        name: name.into(),
        version: "1.0.0".into(),
        phase: 0,
        optional,
        source: "nexus",
        status,
        message: (status == MemberStatus::Failed).then(|| {
            "Download interrupted: the server closed the connection before the whole file was sent, \
             and none of the other download servers of Nexus Mods had the file either"
                .into()
        }),
        size: Some(12 << 20),
        progress: None,
        mod_id: None,
        reused: None,
        instructions: None,
    };
    let finished = kind != "added" && kind != "mismatch";
    let mut members: Vec<MemberView> = (0..40)
        .map(|n| member(&format!("Required mod {n}"), false, if finished { MemberStatus::Installed } else { MemberStatus::Pending }))
        .collect();
    if kind == "failed" {
        for n in [3, 17] {
            members[n] = member(&format!("Required mod {n}"), false, MemberStatus::Failed);
        }
    }
    if kind == "paused" {
        members[25..].iter_mut().for_each(|m| m.status = MemberStatus::Pending);
    }
    for n in 0..6 {
        let status = match kind {
            "added" | "mismatch" => MemberStatus::Pending,
            "done" => MemberStatus::Installed,
            _ => MemberStatus::Skipped,
        };
        members.push(member(&format!("Optional mod {n}"), true, status));
    }
    let active = engine.snapshot().game_state.active_profile.clone();
    engine.show_demo_install(CollectionInstall {
        slug: "demo".into(),
        name: "Night City Overhaul".into(),
        revision: 12,
        author: "SomeCurator".into(),
        stage: match kind {
            "added" | "mismatch" => InstallStage::Added,
            "failed" => InstallStage::Failed,
            "paused" => InstallStage::Installing,
            _ => InstallStage::Done,
        },
        members,
        started: Instant::now(),
        elapsed: finished.then_some(Duration::from_secs(754)),
        error: (kind == "failed").then(|| "2 mods could not be installed".into()),
        current_phase: None,
        paused: (kind == "paused").then(|| "C:\\".into()),
        resumes: 0,
        cancel: Arc::new(AtomicBool::new(false)),
        instructions: Some(
            "Install on a clean game.\n\nAfter installing, launch the game once, then enable the HUD preset in the mod settings menu."
                .into(),
        ),
        summary: Some("Lighting, weather and street life for a denser city.".into()),
        recommend_new_profile: true,
        game_versions: vec!["2.5.0.0".into()],
        installed_game_version: Some(if kind == "mismatch" { "2.3.1.0" } else { "2.5.0.0" }.into()),
        profile: finished.then_some(active),
        skip_plugin_rules: false,
    });
    if kind == "removing" {
        engine.show_demo_removal("demo", "Night City Overhaul", 118, 400);
    }
}
