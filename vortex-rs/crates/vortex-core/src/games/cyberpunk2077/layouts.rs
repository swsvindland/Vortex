//! Port of the constants in `installers.layouts.ts` (paths, extensions,
//! identifying files). Upstream writes them with `\`; here every path uses
//! `/` and keeps upstream's trailing separator where it had one, because the
//! file tree treats `dir/` and `dir` differently in `pathInTree`.
//!
//! The layout *kinds* live in [`super::shared::Layout`]; the long layout
//! descriptions only feed upstream's dialogs and are not ported.

use super::paths;

// Common

pub(crate) const KNOWN_TOPLEVEL_DIRS: &[&str] =
    &["archive", "bin", "engine", "r6", "red4ext", "mods"];

/// `isKnownToplevelDir` (exact, case-sensitive match of the first component).
pub(crate) fn is_known_toplevel_dir(file_path: &str) -> bool {
    KNOWN_TOPLEVEL_DIRS.contains(&paths::first_segment(file_path))
}

pub(crate) const MODS_EXTRA_FILETYPES_ALLOWED_IN_ANY_MOD: &[&str] = &[
    ".md", ".txt", ".pdf", ".png", ".jpg", ".webp", ".gif", ".svg", ".odt", ".rtf", ".doc",
];

pub(crate) const MODS_EXTRA_BASEDIR: &str = "V2077/mod-extra-files/";

// Archives

pub(crate) const ARCHIVE_MOD_FILE_EXTENSION: &str = ".archive";
pub(crate) const ARCHIVE_MOD_XL_EXTENSION: &str = ".xl";
pub(crate) const ARCHIVE_MOD_EXTENSIONS: &[&str] =
    &[ARCHIVE_MOD_FILE_EXTENSION, ARCHIVE_MOD_XL_EXTENSION];
pub(crate) const ARCHIVE_MOD_CANONICAL_PREFIX: &str = "archive/pc/mod/";
pub(crate) const ARCHIVE_MOD_TRADITIONAL_WRONG_PREFIX: &str = "archive/pc/patch/";

// Core Redscript

pub(crate) const REDSCRIPT_CORE_REQUIRED_FILES: &[&str] = &[
    "engine/config/base/scripts.ini",
    "engine/tools/scc.exe",
    "r6/config/cybercmd/scc.toml",
];
pub(crate) const DEPRECATED_REDSCRIPT_CORE_REQUIRED_FILES: &[&str] = &[
    "engine/config/base/scripts.ini",
    "engine/tools/scc.exe",
    "r6/scripts/redscript.toml",
];

// Core frameworks identified by a single file

pub(crate) const INPUT_LOADER_CORE_IDENTIFIER: &str =
    "red4ext/plugins/input_loader/input_loader.dll";
pub(crate) const MOD_SETTINGS_CORE_IDENTIFIER: &str =
    "red4ext/plugins/mod_settings/mod_settings.dll";
pub(crate) const TWEAK_XL_CORE_IDENTIFIER: &str = "red4ext/plugins/TweakXL/TweakXL.dll";
pub(crate) const AUDIOWARE_CORE_IDENTIFIER: &str = "red4ext/plugins/audioware/audioware.dll";
pub(crate) const ARCHIVE_XL_CORE_IDENTIFIER: &str = "red4ext/plugins/ArchiveXL/ArchiveXL.dll";

// TweakXL mods

pub(crate) const TWEAK_XL_MOD_CANONICAL_PATH_PREFIX: &str = "r6/tweaks/";
pub(crate) const TWEAK_XL_MOD_CANONICAL_EXTENSIONS: &[&str] = &[".yaml", ".yml"];

// Audioware mods

pub(crate) const AUDIOWARE_MOD_CANONICAL_PATH_PREFIX: &str = "r6/audioware/";
pub(crate) const AUDIOWARE_MOD_CANONICAL_EXTENSIONS: &[&str] =
    &[".yaml", ".yml", ".wav", ".ogg", ".mp3", ".flac"];

// XML configs

pub(crate) const CONFIG_XML_MOD_BASEDIR: &str = "r6/config/";
pub(crate) const CONFIG_XML_MOD_MERGEABLE_BASEDIR: &str = "r6/input/";
pub(crate) const CONFIG_XML_MOD_EXTENSION: &str = ".xml";
pub(crate) const CONFIG_XML_MOD_PROTECTED_FILES: &[&str] = &[
    "r6/config/inputContexts.xml",
    "r6/config/inputDeadzones.xml",
    "r6/config/inputUserMappings.xml",
    "r6/config/uiInputActions.xml",
];
pub(crate) const CONFIG_XML_MOD_PROTECTED_FILENAMES: &[&str] = &[
    "inputContexts.xml",
    "inputDeadzones.xml",
    "inputUserMappings.xml",
    "uiInputActions.xml",
];

// JSON configs

pub(crate) const CONFIG_JSON_MOD_EXTENSION: &str = ".json";
pub(crate) const CONFIG_JSON_MOD_ENGINE_BASEDIR: &str = "engine/config/";
pub(crate) const CONFIG_JSON_MOD_BASEDIR: &str = "r6/config/";
pub(crate) const CONFIG_JSON_MOD_BASEDIR_SETTINGS: &str = "r6/config/settings/";
pub(crate) const CONFIG_JSON_MOD_BASEDIR_PLATFORM: &str = "r6/config/settings/platform/pc/";
/// `CONFIG_JSON_MOD_FIXABLE_FILENAMES_TO_PATHS` (= `CONFIG_JSON_MOD_KNOWN_FILES`).
pub(crate) const CONFIG_JSON_MOD_FIXABLE_FILENAMES_TO_PATHS: &[(&str, &str)] = &[
    ("giweights.json", "engine/config/giweights.json"),
    ("bumpersSettings.json", "r6/config/bumpersSettings.json"),
];
pub(crate) const CONFIG_JSON_MOD_UNFIXABLE_FILENAMES: &[&str] = &["options.json"];
pub(crate) const CONFIG_JSON_MOD_PROTECTED_DIRS: &[&str] = &[
    CONFIG_JSON_MOD_ENGINE_BASEDIR,
    CONFIG_JSON_MOD_BASEDIR,
    CONFIG_JSON_MOD_BASEDIR_SETTINGS,
    CONFIG_JSON_MOD_BASEDIR_PLATFORM,
];
pub(crate) const CONFIG_JSON_MOD_PROTECTED_FILES: &[&str] = &[
    "engine/config/giweights.json",
    "r6/config/bumpersSettings.json",
    "r6/config/settings/options.json",
    "r6/config/settings/platform/pc/options.json",
];
pub(crate) const CONFIG_JSON_MOD_PROTECTED_FILENAMES: &[&str] = &[
    "giweights.json",
    "bumpersSettings.json",
    "options.json",
    "options.json",
];

// INI and Reshade

pub(crate) const CONFIG_INI_MOD_BASEDIR: &str = "engine/config/platform/pc";
pub(crate) const CONFIG_INI_MOD_EXTENSION: &str = ".ini";
pub(crate) const CONFIG_RESHADE_MOD_BASEDIR: &str = "bin/x64";
pub(crate) const CONFIG_RESHADE_MOD_SHADER_DIRNAME: &str = "reshade-shaders";

// ASI

pub(crate) const ASI_MOD_EXT: &str = ".asi";
pub(crate) const ASI_MOD_PATH: &str = "bin/x64/plugins";

// CET

pub(crate) const CET_GLOBAL_INI: &str = "bin/x64/global.ini";
pub(crate) const CET_MOD_CANONICAL_INIT_FILE: &str = "init.lua";
pub(crate) const CET_MOD_CANONICAL_PATH_PREFIX: &str = "bin/x64/plugins/cyber_engine_tweaks/mods";

// CyberScript

pub(crate) const CYBERSCRIPT_CORE_CETBASEDIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/quest_mod";
pub(crate) const CYBERSCRIPT_CORE_CPSTYLING_PLUGINDIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/CPStyling";
pub(crate) const CYBERSCRIPT_CORE_ASI: &str = "bin/x64/plugins/ImmersiveRoleplayFramework.asi";
pub(crate) const CYBERSCRIPT_CORE_REQUIRED_FILES: &[&str] = &[
    CYBERSCRIPT_CORE_ASI,
    "bin/x64/plugins/cyber_engine_tweaks/mods/quest_mod/init.lua",
];

// Core RED4ext

pub(crate) const RED4EXT_CORE_ONE_NINE_REQUIRED_FILES: &[&str] = &[
    "bin/x64/winmm.dll",
    "red4ext/LICENSE.txt",
    "red4ext/THIRD_PARTY_LICENSES.txt",
    "red4ext/RED4ext.dll",
];
pub(crate) const RED4EXT_CORE_ONE_SEVEN_REQUIRED_FILES: &[&str] = &[
    "bin/x64/d3d11.dll",
    "red4ext/LICENSE.txt",
    "red4ext/THIRD_PARTY_LICENSES.txt",
    "red4ext/RED4ext.dll",
];
pub(crate) const DEPRECATED_RED4EXT_CORE_REQUIRED_FILES: &[&str] = &[
    "bin/x64/powrprof.dll",
    "red4ext/LICENSE.txt",
    "red4ext/RED4ext.dll",
];
pub(crate) const CORE_RED4EXT_GENERATED_DIRS: &[&str] = &["red4ext/plugins"];

// AMM

pub(crate) const AMM_BASEDIR_PATH: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod";
pub(crate) const AMM_CORE_IDENTIFIER: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/init.lua";
pub(crate) const AMM_MOD_CUSTOMS_DIRNAME: &str = "Collabs";
pub(crate) const AMM_MOD_USERMOD_DIRNAME: &str = "User";
pub(crate) const AMM_MOD_CUSTOMS_CANON_DIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/Collabs";
pub(crate) const AMM_MOD_USERMOD_CANON_DIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/User";
pub(crate) const AMM_MOD_CUSTOM_APPEARANCES_CANON_DIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/Collabs/Custom Appearances";
pub(crate) const AMM_MOD_CUSTOM_ENTITIES_CANON_DIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/Collabs/Custom Entities";
pub(crate) const AMM_MOD_CUSTOM_POSES_CANON_DIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/Collabs/Custom Poses";
pub(crate) const AMM_MOD_CUSTOM_PROPS_CANON_DIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/Collabs/Custom Props";
pub(crate) const AMM_MOD_DECOR_CANON_DIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/User/Decor";
pub(crate) const AMM_MOD_LOCATIONS_CANON_DIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/User/Locations";
pub(crate) const AMM_MOD_SCRIPTS_CANON_DIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/User/Scripts";
pub(crate) const AMM_MOD_THEMES_CANON_DIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceMenuMod/User/Themes";
pub(crate) const AMM_MOD_APPEARANCES_REQUIRED_MATCHES: &[&str] = &[
    r"modder\s*=",
    r"unique_identifier\s*=",
    r"entity_id\s*=",
    r"appearances\s*=",
];
pub(crate) const AMM_MOD_ENTITIES_REQUIRED_MATCHES: &[&str] =
    &[r"modder\s*=", r"unique_identifier\s*=", r"entity_info\s*="];
pub(crate) const AMM_MOD_POSES_REQUIRED_MATCHES: &[&str] = &[
    r"modder\s*=",
    r"category\s*=",
    r"entity_path\s*=",
    r"anims\s*=",
];
pub(crate) const AMM_MOD_PROPS_REQUIRED_MATCHES: &[&str] =
    &[r"modder\s*=", r"unique_identifier\s*=", r"props\s*="];
pub(crate) const AMM_MOD_DECOR_REQUIRED_KEYS: &[&str] = &["name", "props", "lights"];
pub(crate) const AMM_MOD_LOCATION_REQUIRED_KEYS: &[&str] = &["x", "y", "z"];
pub(crate) const AMM_MOD_SCRIPT_REQUIRED_KEYS: &[&str] = &["title", "actors"];
pub(crate) const AMM_MOD_THEME_REQUIRED_KEYS: &[&str] = &["Text", "Border"];

// Redscript

pub(crate) const REDS_MOD_CANONICAL_EXTENSION: &str = ".reds";
pub(crate) const REDS_MOD_CONFIG_EXTENSIONS: &[&str] = &[".toml"];
pub(crate) const REDS_MOD_CANONICAL_PATH_PREFIX: &str = "r6/scripts";
pub(crate) const REDS_MOD_CANONICAL_HINTS_PATH_PREFIX: &str = "r6/config/redsUserHints";
pub(crate) const REDS_MOD_CANONICAL_STORAGES_PATH_PREFIX: &str = "r6/storages";

// RED4ext mods

pub(crate) const RED4EXT_MOD_CANONICAL_EXTENSION: &str = ".dll";
pub(crate) const RED4EXT_MOD_CANONICAL_BASEDIR: &str = "red4ext/plugins/";
pub(crate) const RED4EXT_CORE_RED4EXT_DLL: &str = "red4ext/RED4ext.dll";
pub(crate) const RED4EXT_KNOWN_NONOVERRIDABLE_DLLS: &[&str] = &[
    "clrcompression.dll",
    "clrjit.dll",
    "coreclr.dll",
    "D3DCompiler_47_cor3.dll",
    "mscordaccore.dll",
    "PenImc_cor3.dll",
    "PresentationNative_cor3.dll",
    "vcruntime140_cor3.dll",
    "wpfgfx_cor3.dll",
];
pub(crate) const RED4EXT_KNOWN_NONOVERRIDABLE_DLL_DIRS: &[&str] = &["bin/x64/"];

// REDmod

pub(crate) const REDMOD_BASEDIR: &str = "mods";
pub(crate) const REDMOD_ARCHIVES_DIRNAME: &str = "archives";
pub(crate) const REDMOD_ARCHIVES_VALID_EXTENSIONS: &[&str] = &[".archive", ".xl"];
pub(crate) const REDMOD_CUSTOMSOUNDS_DIRNAME: &str = "customSounds";
pub(crate) const REDMOD_CUSTOMSOUNDS_VALID_EXTENSIONS: &[&str] = &[".wav"];
pub(crate) const REDMOD_SCRIPTS_DIRNAME: &str = "scripts";
pub(crate) const REDMOD_SCRIPTS_VALID_EXTENSIONS: &[&str] = &[".script", ".ws"];
pub(crate) const REDMOD_TWEAKS_DIRNAME: &str = "tweaks";
pub(crate) const REDMOD_TWEAKS_VALID_EXTENSIONS: &[&str] = &[".tweak"];
pub(crate) const REDMOD_SCRIPTS_VALID_SUBDIR_NAMES: &[&str] =
    &["core", "cyberpunk", "exec", "samples", "tests"];
pub(crate) const REDMOD_TWEAKS_VALID_SUBDIRS: &[&str] =
    &["base/gameplay/static_data", "ep1/gameplay/static_data"];
pub(crate) const REDMOD_SUBTYPE_DIRNAMES: &[&str] = &[
    REDMOD_ARCHIVES_DIRNAME,
    REDMOD_CUSTOMSOUNDS_DIRNAME,
    REDMOD_SCRIPTS_DIRNAME,
    REDMOD_TWEAKS_DIRNAME,
];
pub(crate) const REDMOD_SCRIPTS_MODDED_DIR: &str = "r6/cache/modded";
pub(crate) const REDMOD_INFO_FILENAME: &str = "info.json";

// CyberCAT

pub(crate) const CYBERCAT_CORE_BASEDIR: &str = "CyberCAT";
pub(crate) const CYBERCAT_CORE_REQUIRED_FILES: &[&str] = &[
    "CP2077SaveEditor.exe",
    "D3DCompiler_47_cor3.dll",
    "e_sqlite3.dll",
    "kraken.dll",
    "PenImc_cor3.dll",
    "PresentationNative_cor3.dll",
    "vcruntime140_cor3.dll",
    "wpfgfx_cor3.dll",
];

// Presets

pub(crate) const PRESET_MOD_EXTENSION: &str = ".preset";
pub(crate) const PRESET_MOD_CYBERCAT_BASEDIR: &str = "V2077/presets/cybercat/";
pub(crate) const PRESET_MOD_CYBERCAT_REQUIRED_KEYS: &[&str] = &[
    "DataExists",
    "Unknown1",
    "UnknownFirstBytes",
    "FirstSection",
    "SecondSection",
    "ThirdSection",
    "StringTriples",
];
pub(crate) const PRESET_MOD_UNLOCKER_BASEDIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceChangeUnlocker/character-presets";
pub(crate) const PRESET_MOD_UNLOCKER_FEMDIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceChangeUnlocker/character-presets/female";
pub(crate) const PRESET_MOD_UNLOCKER_MASCDIR: &str =
    "bin/x64/plugins/cyber_engine_tweaks/mods/AppearanceChangeUnlocker/character-presets/male";
/// `PRESET_MOD_UNLOCKER_REQUIRED_MATCHES_FEM_MUST_MATCH_FIRST` (the magic hash is upstream's).
pub(crate) const PRESET_MOD_UNLOCKER_REQUIRED_MATCH_FEM: &str =
    r"LocKey#14444638123505366956:[0-9]+";
pub(crate) const PRESET_MOD_UNLOCKER_REQUIRED_MATCH_MASC: &str = r"LocKey#[0-9]+:[0-9]+";
