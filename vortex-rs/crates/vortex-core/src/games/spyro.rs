//! Spyro Reignited Trilogy (port of `game-spyroreignitedtrilogy`): `.pak`
//! mods in `falcon/content/paks/~mods`, ordered by folder prefix
//! (`pak_prefix.rs`).

use super::pak_prefix::{PakGame, PakGameDef};
use crate::gamestore::StoreIds;

pub const GAME_ID: &str = "spyroreignitedtrilogy";

pub static DEF: PakGameDef = PakGameDef {
    id: GAME_ID,
    name: "Spyro Reignited Trilogy",
    store_ids: StoreIds { steam_app_id: Some("996580"), gog_id: None, epic_app_name: None },
    executable: "Spyro.exe",
    required_files: &["Spyro.exe"],
    mods_path: "falcon/content/paks/~mods",
    environment: &[("SteamAPPId", "996580")],
    installer_id: "spyroreignitedtrilogy-mod",
    instructions: "Re-position entries by drag and dropping them - note that \
                   the mod with the higher index value will win any conflicts.",
    epic_launcher: false,
    version_exe: None,
};

pub fn game() -> PakGame {
    PakGame(&DEF)
}
