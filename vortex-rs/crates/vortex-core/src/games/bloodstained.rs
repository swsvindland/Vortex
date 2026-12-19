//! Bloodstained: Ritual of the Night (port of
//! `game-bloodstainedritualofthenight`): `.pak` mods in
//! `BloodstainedRotN/Content/Paks/~mods`, ordered by folder prefix
//! (`pak_prefix.rs`).

use super::pak_prefix::{PakGame, PakGameDef};
use crate::gamestore::StoreIds;

pub const GAME_ID: &str = "bloodstainedritualofthenight";

pub static DEF: PakGameDef = PakGameDef {
    id: GAME_ID,
    name: "Bloodstained: Ritual of the Night",
    store_ids: StoreIds {
        steam_app_id: Some("692850"),
        gog_id: None,
        epic_app_name: Some("a2ac59c83b704e40b4ab3a9e963fef52"),
    },
    executable: "BloodstainedROTN.exe",
    required_files: &["BloodstainedRotN.exe", "BloodstainedROTN/Binaries/Win64/BloodstainedRotN-Win64-Shipping.exe"],
    mods_path: "BloodstainedRotN/Content/Paks/~mods",
    environment: &[("SteamAPPId", "692850")],
    installer_id: "bloodstainedrotn-mod",
    instructions: "Drag and drop the mods on the left to reorder them. BloodstainedROTN loads mods in alphabetic order so Vortex prefixes \
                   the directory names with \"AAA, AAB, AAC, ...\" to ensure they load in the order you set here.",
    epic_launcher: true,
    version_exe: None,
};

pub fn game() -> PakGame {
    PakGame(&DEF)
}
