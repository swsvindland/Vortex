//! Code Vein (port of `game-codevein`): `.pak` mods in
//! `CodeVein/content/paks/~mods`, ordered by folder prefix (`pak_prefix.rs`).

use super::pak_prefix::{PakGame, PakGameDef};
use crate::gamestore::StoreIds;

pub const GAME_ID: &str = "codevein";
const EXECUTABLE: &str = "CodeVein/Binaries/Win64/CodeVein-Win64-Shipping.exe";

pub static DEF: PakGameDef = PakGameDef {
    id: GAME_ID,
    name: "Code Vein",
    store_ids: StoreIds { steam_app_id: Some("678960"), gog_id: None, epic_app_name: None },
    executable: EXECUTABLE,
    required_files: &[EXECUTABLE],
    mods_path: "CodeVein/content/paks/~mods",
    environment: &[("SteamAPPId", "678960")],
    installer_id: "codevein-mod",
    instructions: "Drag and drop the mods on the left to reorder them. Code Vein loads mods in alphabetic order so Vortex prefixes \
                   the directory names with \"AAA, AAB, AAC, ...\" to ensure they load in the order you set here.",
    epic_launcher: false,
    version_exe: Some(EXECUTABLE),
};

pub fn game() -> PakGame {
    PakGame(&DEF)
}
