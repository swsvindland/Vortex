# Keeping vortex-rs in step with upstream Vortex

`vortex-rs/` is a Rust port of [Nexus-Mods/Vortex](https://github.com/Nexus-Mods/Vortex).
The TypeScript app stays in this repository untouched, so upstream merges keep
working, and the port lives beside it.

`UPSTREAM_BASE` holds the upstream commit the port was last reconciled with.

## Monthly sync

```powershell
cd vortex-rs
./scripts/upstream-diff.ps1          # what changed upstream since UPSTREAM_BASE, grouped by area
./scripts/upstream-diff.ps1 -Log     # the commit list
./scripts/upstream-diff.ps1 -Full    # diff stat
```

1. Merge `upstream/master` into the fork's `master` (and into `rust-rewrite`), as usual.
2. Run `upstream-diff.ps1`. For every changed area that has a row below, port the
   change to the Rust module in the same row. Areas marked *not ported* are listed
   so you can decide whether the change is a reason to port them now.
3. Run `cargo test` and a collection install.
4. Write the new upstream commit into `UPSTREAM_BASE` and commit:
   `vortex-rs: sync with upstream <short sha>`.

## Map: upstream → Rust

| Upstream (TypeScript) | Rust | Status |
| --- | --- | --- |
| `src/main/src/...` (Electron main, single instance, nxm handler) | `vortex-app/src/main.rs`, `vortex-core/src/ipc.rs` | ported (localhost socket instead of Electron IPC) |
| `src/renderer/src/extensions/nexus_integration/` | `vortex-core/src/nexus/` | ported: API key login, validate, download links, GraphQL, rate limits. OAuth not ported (it uses Vortex's own client id) |
| `.../nexus_integration/util/nxm` and `src/util/NXMUrl.ts` | `vortex-core/src/nexus/nxm.rs` | ported |
| `.../download_management/` | `vortex-core/src/download.rs`, `engine.rs` (queue) | ported: parallel chunked, resumable downloads |
| `.../mod_management/InstallManager.ts` | `vortex-core/src/install/pipeline.rs`, `collections/install.rs` | ported (install, dependencies via collections) |
| `.../mod_management/LinkingDeployment.ts`, `deployment` | `vortex-core/src/deploy.rs` | ported (hardlink deployment, manifest, purge) |
| `.../mod_management/util/sort` (rules) | `vortex-core/src/deploy.rs::deployment_order` | ported (before/after) |
| `.../installer_fomod*`, `fomod-installer` (C#) | `vortex-core/src/install/fomod*.rs` | ported (native Rust, choice replay for collections) |
| `.../installer_fomod_shared/views/InstallerDialog.tsx`, `installer_fomod_native/installer.ts` (when to ask) | `vortex-core/src/install/fomod/dialog.rs` (model), `vortex-core/src/installer_dialog.rs` (install ↔ UI), `vortex-app/src/pages/fomod_dialog.rs` | ported: asks unless unattended with recorded choices; recorded choices preselect and are marked "(Preset)"; the answer is replayed by the same engine as collection choices. Not ported: image zoom, the "Invalid fomod" Ignore retry, `awaitNextPhaseDeployment` before asking in a collection |
| `extensions/collections/` | `vortex-core/src/collections/`, `vortex-app/src/pages/collection_dialogs.rs` | ported: install (phases, bundled, patches, file overrides, rules, load order with `fbLoadOrders`) and the install dialogs: "collection added" (instructions, profile choice, Later / Install Now), game version mismatch, "switch to this profile?", and "installation complete/incomplete" with optional and failed mods. `collections/report.rs` (`vortex-cli inspect`) lists what a collection asks for that is not ported. Not ported: the revision changelog dialog, per-mod instruction overlays, creating and uploading collections |
| `extensions/games/game-cyberpunk2077` + [E1337Kat/cyberpunk2077_ext_redux](https://github.com/E1337Kat/cyberpunk2077_ext_redux) (v0.13.3) | `vortex-core/src/games/cyberpunk2077/` | ported: the installer pipeline and its 28 sub-installers (`installers/`, one file per upstream `installer.*.ts`), archive `modlist.txt`, REDmod load order and `redMod.exe` deploy. Prompts take their default (`TODO(prompt)`); REDmod autoconversion and tool registration are not ported. Each profile keeps its own copy of the two `modlist.txt` files |
| `src/util/GameStoreHelper.ts`, `extensions/gamestore-*` | `vortex-core/src/gamestore.rs` | Steam (Windows, Linux, macOS, Flatpak), GOG, Epic |
| `.../profile_management/` | `vortex-core/src/profiles.rs`, `state.rs` (`Profile`), `vortex-app` Profiles page | ported: per-game profiles with their own enabled mods and load order files (`GameSupport::profile_files`), create/copy/rename/delete, switching (purge-free: one deploy of the difference). A collection installs into the profile chosen in its install dialog, which may stay inactive (its mods are enabled there and deployed on switching). Per-profile saves and game settings (`features`) are not ported |
| `.../gamemode_management/` (game picker) | `vortex-app` Games page, `engine.rs::locate_game` | partial: Cyberpunk 2077 and Skyrim SE, each card showing where the game was found |
| `extensions/games/game-skyrimse` | `vortex-core/src/games/skyrimse.rs` | partial: detection (Steam, GOG, Epic), `Data` as the mod path, version, the six `supportedTools` (SKSE64 `defaultPrimary`). Not ported: Xbox, the registry lookup |
| `installer_fomod_*` basic install with stop patterns, `script-extender-installer`, `modtype-dinput`, `modtype-enb` | `vortex-core/src/games/gamebryo/mod.rs` | ported for Gamebryo games (the dll safety prompt is not: TODO(dialog)) |
| `.../gamebryo_plugin_management` (`onModEnabled`, `PluginPersistor`, plugins.txt as a profile file) | `vortex-core/src/games/gamebryo/plugins.rs` (LOOT's `libloadorder` and `esplugin` crates) | partial: after a deploy, a mod's only plugin is activated and a mod with several gets the "multiple plugins" notice; plugins.txt is per profile. Not ported: ghosting, the notice's "Enable all" button, the external-change Keep/Revert prompt, `autoEnable` |
| `.../gamebryo_plugin_management/autosort.ts`, `util/masterlist.ts`, `metadataLists.ts` | `vortex-core/src/games/gamebryo/loot.rs` (the `libloot` crate, same library upstream binds), `Engine::update_masterlist` | ported: masterlist and prelude from LOOT's GitHub (`v0.29`), at most every 30 min; userlist per game; sort after each full deploy when "Sort automatically" is on (default), always at the end of a collection; main master header-only. Not ported: the cycle-fix dialog (cycles are reported), per-profile userlists (`local_loot_rules`), LOOT messages and dirty info, the userlist editor and group editor |
| `.../gamebryo_plugin_management/views/PluginList.tsx` | `vortex-app/src/pages/plugins.rs`, `vortex-core/src/plugin_list.rs` | partial: load order with flags, mod index, source mod, toggles, Sort now. Not ported: groups column, LOOT messages, filters, details panel, ghost |
| `collections/util/gameSupport/gamebryo.tsx` `parser`, "Skip plugin rules" toggle | `CollectionJson::plugin_setup`, `Profile::pending_plugin_setup`, `gamebryo::plugins::after_deploy`, install dialog | ported: after the collection's final deploy its plugins are enabled unless the curator listed them off, its groups and rules go into the userlist (unless skipped), then LOOT sorts. Into an inactive profile, this happens on the profile's first deploy. Generating `plugins`/`pluginRules` (curation) is not ported |
| `types/ITool.ts`, `gamemode_management/util/discovery.ts` (`discoverRelativeTools`), `GameModeManager` (`defaultPrimary`), `starter_dashlet` (primary-tool check, discovery after deploy and purge) | `vortex-core/src/games/tools.rs` (`ToolDef`, `GameSupport::tools`), `vortex-core/src/tools.rs`, `vortex-core/src/starter.rs` | ported: relative tools found under the game folder by their required files on game activation and after each deploy and purge; a found `defaultPrimary` tool becomes the launcher while the user has not chosen; a launcher that is gone is dropped with `"{tool} is missing"`. Not ported: `queryPath`, the drive scan for other tools, `logo`/icons |
| `util/StarterInfo.ts`, `ProcessMonitor.ts`, `mod_management/preStartDeployHook.ts` | `vortex-core/src/starter.rs` | ported: the game through its store's launcher when it `requiresLauncher` (Epic for Skyrim), else its exe with the game's `parameters` (`-modded` for Cyberpunk) and `environment` (store ids), Steam and GOG copies included; tools directly with their arguments, folder, environment and `shell`; `exclusive` tools also wait for the game; running state from a process scan every 2 s (tools among Vortex RS's own child processes, the game among all), and deploys and purges refuse meanwhile; `onStart`. The "Pending deployment" question is in the app. Not ported: `detach` (tools always run on their own), the Xbox launcher, start hooks |
| `views/pages/Tools`, `ToolEditDialog.tsx`, `views/layout/menu` (`GameActions`, `PlayButton`, `ToolButton`) | `vortex-app/src/pages/tools.rs`, `app.rs` (menu) | ported: Default launcher, Pinned tools (10, ordered), Tools with Add, the row menu (Edit, Set as / Remove default launcher, Delete), Launch; pinned tools above Play; the Play tooltip. Differences: the first letter instead of an icon, environment variables as one `NAME=value; …` line, deleted supported tools come back from the + menu (upstream's classic `AddToolButton`) |
| `extensions/local-gamesettings` (`updateLocalGameSettings`, `checkGlobalFiles`), `ini_prep` (`.base`/`.baked`, `discoverSettingsChanges`, `bakeSettings`, `purgeChanges`), `gamebryo-savegame-management` (`local_saves`, `profileSavePath`, `applySaveSettings`), `gamebryo-archive-invalidation` (`testArchivesAge`, `applyIniSettings`) | `vortex-core/src/game_settings.rs`, `GameSupport::game_settings`, `profiles.rs` (`activate_profile`, `set_profile_features`, `bake_settings`, `purge_settings`, `backdate_archives`), Profiles page | ported for Skyrim SE: every deploy bakes the INIs in My Games from `<ini>.base` (the user's or game's changes since the last bake carried in first) with `SLocalSavePath` (`Saves\<profile id>\` or `Saves\`) and `[Archive] bInvalidateOlderFiles=1`, `sResourceDataDirsFinal=`; purge puts `.base` back; the game's `Skyrim - *.bsa` are backdated to 2008-11-01 when the game is activated. The profile features "Game Settings" and "Save Games": a switch saves the old profile's `.base` files, restores the shared ones or puts the new profile's in place (shared ones kept in `<data>/skyrimse/game-settings-backup`), refused with upstream's "Files are missing" message until the game has written its INIs. `VORTEX_RS_MY_GAMES` replaces `Documents\My Games` for testing. Deleting a profile with its own saves asks "Profile deleted" (Cancel / Remove, Open Directory) when its folder holds anything. Not ported: INI tweaks from mods, BSA redirection (only older games), the Saves page |
| themes (`src/renderer/src/extensions/settings_interface`, `themes`) | `vortex-app/src/theme.rs` | default dark theme |

### Adding a game

Games implement `vortex_core::games::GameSupport` (`games/mod.rs`): store ids, required
files, installers, mod types (deploy targets), and an optional post-deploy step
(load order files and so on). Register the game in `games::all()`.

## Decisions that differ from upstream

- **Nexus login** uses a personal API key that you paste in, not OAuth: the OAuth
  client id belongs to Vortex. Requests identify as `Vortex-RS`.
- **Downloads** run several files at once (6 by default) and split big files into
  ranged chunks. Upstream downloads one file at a time by default.
- **Collections** start every download right away and install each mod as soon as
  its archive is ready, still deploying phase by phase like upstream. So there is no
  "Install mods during collection downloads" toggle in the install dialog: it is
  always on.
- **The game version check** comes before creating or switching to the collection's
  profile (upstream checks once the install has started), so Cancel leaves nothing
  behind. Versions are compared as the exe's four-part product version.
- **Collections can be added by pasting a link** on the Collections page, as well as
  from the website's "Add to Vortex" button.
- **Upstream Vortex downloads are reused** (read-only) when they match by size and MD5,
  so switching does not mean downloading everything again.
- **REDmod deploy** (`redMod.exe`) runs after a deploy, not at game launch, so REDmods
  also work when the game is started from Steam. It is skipped on the deploys between
  collection install phases and runs once at the end.
- **Vortex's deployment is respected**: Vortex RS will not deploy into a game folder
  where Vortex has files deployed (`vortex.deployment*.json`).
- **Files changed outside Vortex RS** (a config the game saved over a deployed file,
  Steam restoring a file) have no "external changes" dialog yet. Until then
  `deploy.rs` never deletes or overwrites them. A changed file whose mod is still
  enabled is left as it is. When its mod is disabled or purged, it stays in the game
  folder. When another mod needs the place, it is moved aside to
  `<name>.vortex_backup.<n>`. Every case is reported as a warning. A file counts as
  deployed by us only while it is still a hard link to the staged file, or still has
  the size and modification time we recorded; upstream checks size and time.
- **Installer and collection paths are confined**: an installer instruction, a
  collection file override or a patch path that would leave the mod or game folder
  (`..`, drive letters, NTFS streams) stops the install or is skipped with a warning.
- **State** is JSON under the data folder (`%APPDATA%\vortex-rs` on Windows,
  `~/.local/share/vortex-rs` on Linux, `~/Library/Application Support/vortex-rs` on macOS),
  not a LevelDB store.
