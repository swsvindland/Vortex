//! BSA redirection (upstream `gamebryo-archive-invalidation`'s
//! `bsaRedirection`), for Oblivion, Fallout 3 and New Vegas: "Archive
//! Invalidation" (Settings → Workarounds, and the dashboard) adds the mod
//! "Vortex Archive Invalidation": an empty archive, `Vortex - BSA
//! Redirection.bsa`, listed first in the INI's archive list by an INI tweak,
//! so the game prefers loose files to those in its archives (as "Archive
//! Invalidation Invalidated" does). Turned off, the mod is removed.

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};

use super::archives::{BSA_FALLOUT3, BSA_OBLIVION, write_bsa};
use crate::engine::{Engine, Level};
use crate::notifications::Note;

/// The mod's id and name (upstream `REDIRECTION_MOD`).
pub const REDIRECTION_MOD: &str = "Vortex Archive Invalidation";
/// The archive (upstream `REDIRECTION_FILE`).
pub const REDIRECTION_FILE: &str = "Vortex - BSA Redirection.bsa";

/// A game BSA redirection is for (upstream `gameSupport` with a `bsaVersion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Redirection {
    pub game_id: &'static str,
    pub bsa_version: u32,
    pub ini: &'static str,
    pub list_key: &'static str,
    pub default_archives: &'static [&'static str],
}

pub const GAMES: &[Redirection] = &[
    Redirection {
        game_id: "fallout3",
        bsa_version: BSA_FALLOUT3,
        ini: "Fallout.ini",
        list_key: "SArchiveList",
        default_archives: &[
            "Fallout - Textures.bsa",
            "Fallout - Meshes.bsa",
            "Fallout - Voices.bsa",
            "Fallout - Sound.bsa",
            "Fallout - MenuVoices.bsa",
            "Fallout - Misc.bsa",
        ],
    },
    Redirection {
        game_id: "falloutnv",
        bsa_version: BSA_FALLOUT3,
        ini: "Fallout.ini",
        list_key: "SArchiveList",
        default_archives: &[
            "Fallout - Textures.bsa",
            "Fallout - Textures2.bsa",
            "Fallout - Meshes.bsa",
            "Fallout - Voices1.bsa",
            "Fallout - Sound.bsa",
            "Fallout - Misc.bsa",
        ],
    },
    Redirection {
        game_id: "oblivion",
        bsa_version: BSA_OBLIVION,
        ini: "Oblivion.ini",
        list_key: "SArchiveList",
        default_archives: &[
            "Oblivion - Meshes.bsa",
            "Oblivion - Textures - Compressed.bsa",
            "Oblivion - Sounds.bsa",
            "Oblivion - Voices1.bsa",
            "Oblivion - Voices2.bsa",
            "Oblivion - Misc.bsa",
        ],
    },
];

pub fn redirection(game_id: &str) -> Option<&'static Redirection> {
    GAMES.iter().find(|g| g.game_id == game_id)
}

/// The tweak's file name: `BSA Redirection [Fallout].ini`.
pub fn tweak_name(r: &Redirection) -> String {
    let base = r.ini.strip_suffix(".ini").unwrap_or(r.ini);
    format!("BSA Redirection [{base}].ini")
}

/// The tweak (upstream `genIniTweaksIni`): the archive list as the game's
/// INI has it (or the game's own), with the redirection archive first.
pub fn tweak_text(r: &Redirection, ini: Option<&str>) -> String {
    let current = ini
        .and_then(|text| {
            crate::games::gamebryo::test_settings::ini_section(text, "Archive")
                .into_iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(r.list_key))
                .map(|(_, v)| v)
        })
        // Upstream joins the defaults as JavaScript prints an array.
        .unwrap_or_else(|| r.default_archives.join(","));
    format!("[Archive]\nbInvalidateOlderFiles=1\nbUseArchives=1\n{}={REDIRECTION_FILE}, {current}", r.list_key)
}

/// Write the mod's files into `mod_dir`.
pub fn write_mod(r: &Redirection, mod_dir: &Path, ini: Option<&str>) -> Result<String> {
    let tweaks = mod_dir.join(crate::ini_tweaks::TWEAKS_FOLDER);
    std::fs::create_dir_all(&tweaks).with_context(|| format!("creating {}", tweaks.display()))?;
    let bsa = mod_dir.join(REDIRECTION_FILE);
    write_bsa(&bsa, r.bsa_version, &[("dummy\\dummy.dds".to_string(), Vec::new())]).with_context(|| format!("writing {}", bsa.display()))?;
    let name = tweak_name(r);
    let path = tweaks.join(&name);
    std::fs::write(&path, tweak_text(r, ini)).with_context(|| format!("writing {}", path.display()))?;
    Ok(name)
}

impl Engine {
    /// "BSA redirection" is on: the mod is there (upstream's toggle).
    pub fn bsa_redirection_on(&self) -> bool {
        self.snapshot().game_state.mods.contains_key(REDIRECTION_MOD)
    }

    /// Add or remove the redirection mod (upstream `toggleInvalidation`).
    pub fn toggle_bsa_redirection(self: &Arc<Self>) {
        let Some(game) = self.game() else { return };
        let Some(r) = redirection(game.id()) else { return };
        if self.bsa_redirection_on() {
            self.remove_mod(REDIRECTION_MOD);
            return;
        }
        let this = self.clone();
        self.spawn(async move {
            let ini = this.local_settings(game.as_ref()).map(|(_, dir, _)| dir.join(r.ini));
            let mod_dir = this.paths.staging(game.id()).join(REDIRECTION_MOD);
            let dir = mod_dir.clone();
            let written = tokio::task::spawn_blocking(move || {
                let text = ini.and_then(|p| std::fs::read(p).ok()).map(|b| String::from_utf8_lossy(&b).into_owned());
                write_mod(r, &dir, text.as_deref())
            })
            .await
            .map_err(|e| anyhow!(e))
            .and_then(|r| r);
            let tweak = match written {
                Ok(t) => t,
                Err(e) => {
                    this.send_note(Note::new(Level::Error, format!("{e:#}")).title("Failed to add invalidation mod"));
                    let _ = std::fs::remove_dir_all(&mod_dir);
                    return Ok(());
                }
            };
            this.mutate_persisted(|s| {
                let mut m = crate::fnis::new_mod(REDIRECTION_MOD, REDIRECTION_MOD);
                m.enabled = true;
                m.attributes.insert("name".into(), serde_json::json!(REDIRECTION_MOD));
                crate::ini_tweaks::set_enabled(&mut m.attributes, &tweak, true);
                s.game_state.mods.insert(m.id.clone(), m);
                s.needs_deploy = true;
            });
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::gamebryo::archives::read_index;

    #[test]
    fn the_mod_redirects_the_games_archives() {
        let r = redirection("falloutnv").unwrap();
        assert_eq!(tweak_name(r), "BSA Redirection [Fallout].ini");
        assert_eq!(
            tweak_text(r, None),
            "[Archive]\nbInvalidateOlderFiles=1\nbUseArchives=1\nSArchiveList=Vortex - BSA Redirection.bsa, Fallout - Textures.bsa,\
             Fallout - Textures2.bsa,Fallout - Meshes.bsa,Fallout - Voices1.bsa,Fallout - Sound.bsa,Fallout - Misc.bsa"
        );
        let ini = "[General]\r\nx=1\r\n[Archive]\r\nsarchivelist=Mine.bsa, Fallout - Misc.bsa\r\n";
        assert!(tweak_text(r, Some(ini)).ends_with("SArchiveList=Vortex - BSA Redirection.bsa, Mine.bsa, Fallout - Misc.bsa"));
        let dir = tempfile::tempdir().unwrap();
        let name = write_mod(r, dir.path(), None).unwrap();
        let index = read_index(&dir.path().join(REDIRECTION_FILE)).unwrap();
        assert_eq!(index.version, BSA_FALLOUT3);
        assert_eq!(index.files, ["dummy\\dummy.dds"]);
        assert!(dir.path().join("Ini Tweaks").join(name).is_file());
        assert_eq!(read_index(&{
            let ob = redirection("oblivion").unwrap();
            let d = dir.path().join("ob");
            write_mod(ob, &d, None).unwrap();
            d.join(REDIRECTION_FILE)
        })
        .unwrap()
        .version, BSA_OBLIVION);
        assert!(redirection("skyrimse").is_none());
    }
}
