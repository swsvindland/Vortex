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

1. Merge `upstream/master` into the fork's `master`, as usual.
2. Run `upstream-diff.ps1`. For every changed area that has a row below, port the
   change to the Rust module in the same row. Areas marked *not ported* are listed
   so you can decide whether the change is a reason to port them now.
3. Run `cargo test` and a collection install (`vortex-cli rehearse`, or
   `vortex-cli install-local` into a test copy of the game).
4. Write the new upstream commit into `UPSTREAM_BASE` and commit:
   `vortex-rs: sync with upstream <short sha>`.

The last sync (2026-12-22, `50655f6e3`) brought 15 upstream commits: E2E tests, Electron
45.8.2 and a test for start hooks. Nothing in them needed porting.

## Map: upstream → Rust

Paths are under `src/renderer/src/extensions/` unless they start otherwise; Rust paths
are under `vortex-rs/crates/`.

| Upstream (TypeScript) | Rust | Status |
| --- | --- | --- |
| `src/main/src/...` (Electron main, single instance, nxm handler, tray) | `vortex-app/src/main.rs`, `vortex-core/src/ipc.rs` | ported (localhost socket instead of Electron IPC); the data folder is locked (`vortex-rs.lock`) so the CLI and the app never write it at once |
| `nexus_integration/` | `vortex-core/src/nexus/` | ported: API key login, validate, download links, GraphQL, rate limits, update checks (`nexus/updates.rs`). OAuth not ported (it uses Vortex's own client id) |
| `nexus_integration/util/nxm`, `src/util/NXMUrl.ts` | `vortex-core/src/nexus/nxm.rs` | ported |
| `download_management/` | `vortex-core/src/download.rs`, `download_queue.rs`, `vortex-app/src/pages/downloads.rs` | ported: queue, parallel chunked downloads, pause and resume across restarts, delete, redownload, install from the page, damaged-archive notices |
| `mod_management/InstallManager.ts` | `vortex-core/src/install/pipeline.rs`, `mod_install.rs`, `collections/install.rs` | ported: install, reinstall with replayed choices, variants and the "mod exists" question, `determineModType` (`confirm_mod_type`), `processIniEdits` (INI tweaks), `hasCSScripts` and "Unsafe Mod Detected" (`install/csharp.rs`, with `util/cSharpScriptAllowList.ts`), `extractWithRetry` with `isCritical`, `isFileInUse`, `isDiskFull`, `queryContinue` and `queryPassword`, `processSubmodule`, override instructions (`install/overrides.rs`). Not ported: the "Installer reported errors" notice |
| `installer_nested_fomod` | `vortex-core/src/install/nested_fomod.rs` | ported |
| node-7z `extractFull` and its password handler, `util/archives.ts` (`knownArchiveExt`) | `vortex-core/src/archive.rs` (`extract_with`), `archive/{tar,packed}.rs` | ported: zip, 7z and rar (with passwords), tar, gz, bz2, xz, lzma, zst and `.001` parts natively; an installed 7-Zip for other formats |
| `mod_management/` update checks and "install newer version" | `vortex-core/src/mod_updates.rs` | ported |
| `mod_management/LinkingDeployment.ts`, `deployment`, `hardlink_activator`, `symlink_activator`, `move_activator` | `vortex-core/src/deploy.rs`, `storage.rs`, `storage_ops.rs` | ported: hard link, symlink and move, the per-game choice with upstream's checks, staging and download folders per game, moving them, purge, `DEPLOY_BLACKLIST` |
| `mod_management/util/sort` (rules), `BlacklistSet.ts`, `resolverInput.ts` (file overrides) | `vortex-core/src/deploy.rs` (`deployment_order`, `deploy_full`) | ported: before/after rules; `fileOverrides` as upstream's skip list (a mod steps aside for the listed files) |
| `mod_management` external changes (`ExternalChangeDialog`) | `vortex-core/src/external_changes.rs`, `vortex-app/src/pages/external_changes.rs` | ported |
| `mod_management` conflicts, `ModRules`, `OverrideEditor` | `vortex-core/src/conflicts.rs`, `vortex-app/src/pages/conflicts.rs` | ported |
| `controls/table`, `mod_management/views/ModList.tsx` (and its attributes), `category_management`, `mod-highlight`, `mod-content` | `vortex-app/src/pages/{mods,mods_table,mod_details,categories}.rs`, `vortex-core/src/{categories,mod_meta}.rs` | ported: columns (show, resize, sort, group), filters, bulk actions, the details panel, categories with the Categories dialog, notes, highlights. Not ported: `meta-editor`, per-column filters |
| `browse_nexus/`, `nexus_integration/queries/{collection_search,mod_search,mod,mod_categories}` | `vortex-core/src/browse/`, `nexus/browse.rs`, `vortex-app/src/pages/browse.rs` | ported: both tabs, the presets with their changes until a restart, sorts, date, adult and category filters, cursor paging, the details pane, the main file question, the empty states. Not ported: views of the user's own, feedback and analytics, the comments tab, the Premium offer (a free account gets the file's page, as everywhere in the port) |
| `nexus_integration/util/endorseMod.ts`, `tracking.tsx` | `vortex-core/src/nexus/community.rs`, `mod_meta.rs` | ported |
| `health_check` (`modRequirementsCheck`, `HealthCheckPage`) | `vortex-core/src/health_check.rs`, `vortex-app/src/pages/health_check.rs` | ported. `dlcRequirements` are collected and logged; upstream shows them nowhere either. Not ported: `author_notes_modal`, `premium_modal`, `premium_banner`, feedback and tracking |
| `health_check` (`fileRequirementsCheck`, `utils/fileRequirements`, `components/file_requirement`), `packages/file-dependency-resolver`, the v3 batch calls of `@vortex/nexus-api-v3` | `vortex-core/src/health_check/file_requirements.rs`, `vortex-core/src/nexus/file_versions.rs`, `vortex-app/src/pages/health_files.rs` | ported. Upstream's feature flag for the check isn't asked: the setting alone turns it off |
| `installer_fomod*`, `fomod-installer` (C#) | `vortex-core/src/install/fomod*` | ported (native Rust). Collection replay follows the headless `XmlScriptExecutor` (`preselectOptions`, `fixSelected`): recorded options forced usable, Required always selected, no Recommended defaults or group limits while replaying |
| `installer_fomod_shared/views/InstallerDialog.tsx`, `installer_fomod_native/installer.ts`, `controls/ZoomableImage.tsx` | `vortex-core/src/install/fomod/dialog.rs`, `install/fomod/validate.rs`, `vortex-core/src/installer_dialog.rs`, `vortex-app/src/pages/fomod_dialog.rs` | ported: the dialog, presets marked "(Preset)", image zoom, "Invalid fomod" (an XSD subset) with Cancel / Ignore |
| `installer_fomod_ipc`, `CSharpBaseScript` of `fomod-installer` | `vortex-core/src/install/csharp.rs` (`CSharpScriptInstaller`), `install/csharp/` | partial: C# isn't run; a small interpreter acts out part of it. The functions are listed in `csharp/check.rs`. Left out: `CreateCustomForm`, `ImageSelect`, `ExtendedMessageBox`, `GenerateDataFile`, `GetFileFromMod`, `GetExistingDataFile(List)`, `GetIni*`; `DataFileExists` answers for plugins only |
| `views/Dialog.tsx`, `api.showDialog` | `vortex-core/src/question.rs` with `vortex-app/src/pages/question_dialog.rs` (async callers), `installer_dialog.rs` with `vortex-app/src/pages/install_question.rs` (installer threads) | ported, twice: the two should become one |
| `mod_management/util/extendAPI.ts` `awaitNextPhaseDeployment` | `collections/install.rs` (`deploy_before_dialog`) | ported |
| `collections/` | `vortex-core/src/collections/`, `vortex-app/src/pages/collection_dialogs.rs`, `collection_manage.rs` | ported: install (phases, bundled, patches, file overrides, rules, load order with `fbLoadOrders`, tools as hidden tools, INI tweaks), the install dialogs, revision updates with changelog and cleanup of dropped mods, uninstall, per-mod instruction overlays. `collections/report.rs` (`vortex-cli inspect`) lists what a collection asks for that is not ported |
| `collections/` for curators (`CollectionPageEdit/`, `Workshop`, `collectionCreate.ts`, `collectionExport.ts`, `util/modToCollection.ts`, `util/profile.ts`), `nexus_integration`'s v3 uploads (`packages/nexus-api-v3`) | `vortex-core/src/collections/workshop/` (`mod.rs` data, `export.rs`, `upload.rs`, `dialogs.rs`), `vortex-core/src/nexus/v3.rs`, `vortex-app/src/pages/workshop.rs` | ported. Not ported: the Load Order tab (the order is exported as it is), `detach` of tools; the File Overrides tab is a switch per mod |
| `collections/initweaks.ts`, `ini_prep` (tweaks), `InstallManager.processIniEdits` | `vortex-core/src/ini_tweaks.rs`, `game_settings::bake_with_tweaks`, the mod details panel | ported |
| `games/game-cyberpunk2077` + [E1337Kat/cyberpunk2077_ext_redux](https://github.com/E1337Kat/cyberpunk2077_ext_redux) (v0.13.3) | `vortex-core/src/games/cyberpunk2077/` | ported: the installer pipeline and its 28 sub-installers, the prompts (`dialogs.rs`, `ui.dialogs.ts`, `installer.fallback.ts`, the layout descriptions), V2077 Settings (`views/settings.tsx`, a Settings tab), archive `modlist.txt`, REDmod load order and `redMod.exe` deploy. Not ported: REDmod autoconversion, the after-install info dialogs (shown as warnings) |
| `games/game-skyrimse` and the other Bethesda game extensions | `vortex-core/src/games/bethesda.rs`, `games/gamebryo/`, `games/skyrimse.rs`, `games/starfield.rs` | ported: one table for Skyrim, Skyrim SE, Skyrim VR, Enderal, Enderal SE, Fallout 3, New Vegas, Fallout 4, Fallout 4 VR, Oblivion, Nehrim, Morrowind, Starfield. Not ported: Xbox |
| `installer_fomod_*` basic install with stop patterns, `script-extender-installer`, `modtype-dinput`, `modtype-enb` | `vortex-core/src/games/gamebryo/mod.rs` | ported for Gamebryo games, with `modtype-dinput`'s dll confirmation |
| `gamebryo-archive-support` | `vortex-core/src/games/gamebryo/archives.rs` | ported: BSA (v103–105) and BA2 (GNRL, DX10) file lists and the incompatible-archives check. Upstream doesn't look inside archives for conflicts, nor does the port |
| `gamebryo-test-settings`, `script-extender-error-check`, `fnis-integration` | `vortex-core/src/games/gamebryo/test_settings.rs`, `script_extender.rs`, `fnis.rs`, `vortex-app/src/pages/bethesda_checks.rs` | ported. Not ported: the script extender errors column |
| `test_runner`, `test-gameversion`, `test-setup` | `vortex-core/src/{test_runner,game_version,setup_check}.rs` | ported; of `test-setup`, only the uninstall entry check applies |
| `common-interpreters`, `new-file-monitor` | `vortex-core/src/{interpreters,new_file_monitor}.rs` | ported (the monitor for BattleTech and Stardew Valley, as upstream) |
| `games/game-*` with a load order (BG3, Witcher 3, XCOM 2, Code Vein, Bloodstained, Spyro, Conan Exiles, Blade & Sorcery, MSFS, 7 Days to Die) | `vortex-core/src/games/<game>` | ported |
| `games/game-*` (the simple ones) | `vortex-core/src/games/generic/table.rs` (entries), `generic/installers.rs` (`registerInstaller`), `generic/hooks.rs` (setup, did-deploy, did-purge, `queryModPath`) | ported; a test checks every `games/*/info.json` id is covered |
| `games/game-stardewvalley` | `vortex-core/src/games/stardewvalley.rs` | ported, without SMAPI download, config-mod sync, SMAPI.io compatibility, the log viewer |
| `Nexus-Mods/game-palworld`, `subnautica-support`, `subnautica-below-zero-support`, `games/game-darkestdungeon`, `games/game-masterchiefcollection` | `vortex-core/src/games/generic/{palworld,subnautica,darkestdungeon,mcc}.rs` | ported, without the tool downloaders and the .NET assembly inspection |
| `modtype-bepinex`, `modtype-umm`, `modtype-dazip`, `modtype-gedosato` | `vortex-core/src/games/modtypes.rs`, `generic/installers.rs` | ported. `mtframework-arc-support`, `quickbms-support`: not ported (external tools) |
| `installer_fomod_shared/utils/gameSupport.ts` stop patterns | `generic::StopPatternInstaller`, `gamebryo` installers | ported |
| `src/util/GameStoreHelper.ts`, `gamestore-*` | `vortex-core/src/gamestore.rs` | Steam (Windows, Linux, macOS, Flatpak), GOG, Epic, Xbox (`util/xbox/*`, `gamestore-xbox`: the `xbox` module) |
| `src/renderer/src/util/linux/proton.ts`, Proton parts of `util/Steam.ts` and `util/StarterInfo.ts` | `vortex-core/src/runtime.rs` | Which Proton and prefix a game uses, running Windows tools in it. Vortex RS also reads the Proton a game last ran with (`config_info`) before Steam's setting |
| `profile_management/` | `vortex-core/src/profiles.rs`, `state.rs` (`Profile`), Profiles page | ported, with the "Game Settings" and "Save Games" features and per-profile LOOT rules |
| `gamemode_management/` (game picker, discovery, `setup`) | Games page, `engine.rs::locate_game`, `managed_games.rs`, `GameSupport::{discover, setup, after_purge}` | ported; several games can be managed, a game while it has saved state (upstream: a profile). Not ported: "Stop Managing"; the drive scan (`searchDiscovery`) is `vortex-core/src/discovery.rs` with `vortex-app/src/pages/scan.rs` |
| `gamebryo-plugin-management` (`onModEnabled`, `PluginPersistor`, `autosort.ts`, `PluginList.tsx`, `UserlistEditor.tsx`, `GroupEditor.tsx`, `profileUserlist.ts`, `pluginFileConflict.ts`, `util/masterlist.ts`) | `vortex-core/src/games/gamebryo/{plugins,loot}.rs` (LOOT's `libloadorder`, `esplugin`, `libloot` crates), `plugin_list.rs`, `vortex-app/src/pages/plugins.rs` | ported: LOOT sort with the masterlist, messages and dirty info, the cycle-fix dialog, rules and groups editors, per-profile userlists, "Enable all", the "changed outside" Keep/Revert prompt, `autoEnable`, ghosting (`makeSetPluginGhost`, `util/ghost.ts`; `deploy.rs` renames a mod's plugin in staging with the deployed one). Not ported: `PluginHistory` |
| `collections/util/gameSupport/gamebryo.tsx` `parser`, "Skip plugin rules" | `CollectionJson::plugin_setup`, `Profile::pending_plugin_setup`, `gamebryo::plugins::after_deploy` | ported; exporting them is in `collections/workshop/export.rs` |
| `load_order` (`registerLoadOrder`, `LoadOrderPage`) | `vortex-core/src/load_order/`, `vortex-app/src/pages/load_order.rs` | ported |
| `types/ITool.ts`, `gamemode_management/util/discovery.ts`, `starter_dashlet`, `views/pages/Tools`, `ToolEditDialog.tsx`, `RemoveToolDialog` (LAZ-1764) | `vortex-core/src/games/tools.rs`, `tools.rs`, `starter.rs`, `vortex-app/src/pages/tools.rs` | ported; icons come from each exe (`vortex-core/src/exe_icon.rs`) |
| `util/StarterInfo.ts`, `ProcessMonitor.ts`, `mod_management/preStartDeployHook.ts` | `vortex-core/src/starter.rs` | ported. Not ported: start hooks |
| `local-gamesettings`, `ini_prep`, `gamebryo-savegame-management` (settings part), `gamebryo-archive-invalidation` | `vortex-core/src/game_settings.rs`, `profiles.rs` | ported for every Bethesda game. `VORTEX_RS_MY_GAMES` replaces `Documents\My Games` for testing. BSA redirection for Oblivion, Fallout 3 and New Vegas is `games/gamebryo/bsa_redirection.rs` |
| `gamebryo-savegame-management` (`SavegameList.tsx`, `savegameAttributes.tsx`, `ScreenshotCanvas.tsx`, `util/{refreshSavegames,restoreSavegamePlugins,transferSavegames,profileSavePath}.ts`, `GamebryoSaveGame.ts`) | `vortex-core/src/games/gamebryo/savegame.rs`, `saves.rs`, `vortex-app/src/pages/saves.rs` | ported: list, details, delete, restore a save's plugins, transfer, Open Save Games. Not ported: the folder watcher and its setting (the list is read again on page open, profile change and window focus), the character filter |
| `morrowind-plugin-management` | `games/bethesda.rs` (libloadorder), `games/gamebryo/plugins.rs` `move_plugin`, `vortex-app/src/pages/plugins.rs` | ported, with Move up and Move down instead of drag and drop |
| `history_management`, `ModHistory.ts`, `PluginHistory.ts`, `sticky_mods` | `vortex-core/src/history.rs`, `vortex-app/src/pages/history_dialog.rs` | ported |
| `mod-report` | `vortex-core/src/mod_report/`, `vortex-app/src/pages/extras.rs` | ported (Share has its own AES-GCM, for upstream's 16-byte IV) |
| `diagnostics_files`, `about_dialog`, `Header/help/useHelpMenu.hook.tsx` | `vortex-core/src/logs.rs`, `vortex-app/src/pages/{logs_dialog,about,extras}.rs`, `assets/third-party-licenses.json` | ported for Vortex RS's own logs; About lists the Rust crates (a test keeps the list current). Not ported: the log viewer's "Report" |
| `settings_application`, `recovery`, `tool_variables_base`, `file_preview` | `vortex-core/src/{multi_user,recovery,tool_variables,file_preview}.rs` | ported: Multi-User Mode (the Electron settings don't apply), Reset to manifest and Save copy, tool variables, file preview with the system opener |
| `settings_metaserver`, `symlink_activator_elevate` | none | not ported: there is no modmeta-db, and Vortex RS never elevates |
| `settings_interface`, `settings_download`, `settings_mods`, `settings_workarounds` | `vortex-app/src/pages/settings.rs` | ported as tabs (Interface, Downloads, Mods, Workarounds, and game tabs such as V2077 Settings) |
| `updater` (auto-update), `src/main/src/` crash handling, `bugreport` | `vortex-core/src/updater/`, `crash.rs`, `support.rs`, `vortex-app/src/pages/{updates,support}.rs` | ported: update channels, What's new, crash reports on the next start, a support bundle. The release build: `installer/vortex-rs.nsi`, `scripts/build-installer.ps1`, `.github/workflows/vortex-rs-release.yml` |
| state backups (`util/backup`, `Restore` in settings) | `vortex-core/src/backups.rs` | ported |
| `actions/notifications.ts`, `reducers/notifications.ts`, `views/NotificationButton.tsx`, `Notification.tsx` | `vortex-core/src/notifications.rs`, `vortex-app/src/pages/shell.rs` | ported |
| `theme-switcher` | `vortex-app/src/{themes,theme}.rs`, `pages/theme_settings.rs` | ported: the variables (no SCSS); margins and titlebar rows are kept but not editable |
| `src/main/src/TrayIcon.ts`, `settings_interface` (start-up, language), `util/i18n.ts` | `vortex-app/src/{tray,i18n}.rs`, `pages/interface_settings.rs` | ported; about 880 texts of the app go through the lookup (all but the Health Check page), English only. Own plural forms are in `vortex-app/locales/en/vortex_rs.json`; texts that say "Vortex RS" use upstream's translation of the same text with "Vortex". Messages from `vortex-core` are English |
| `dashboard`, `firststeps_dashlet`, `onboarding_dashlet`, `news_dashlet`, `starter_dashlet`, `changelog-dashlet` | `vortex-core/src/{interface,feeds}.rs`, `vortex-app/src/pages/dashboard.rs` | ported; dashlets move with buttons, not by dragging |
| `open-directory` | `vortex-core/src/interface.rs` (`open_folders`), `pages/shell.rs` | ported |
| `src/main/src/store/` (state.v2), `activationStore.ts`, the state of each mod-related extension | `vortex-core/src/import/{vortex_db,vortex,session}.rs`, `vortex-app/src/pages/import_dialog.rs` | read for "Import from Vortex": a copy of the LevelDB, read with `rusty-leveldb` |
| `mo-import`, `nmm-import-tool` | `vortex-core/src/import/{mo2,nmm}.rs` | ported (NMM categories are not) |

### Adding a game

Most games are one entry in `vortex-core/src/games/generic/table.rs` (store ids,
required files, executables, mod path, installers, mod types, tools, setup and
deploy hooks). A game with more of its own (a load order, a file format) implements
`vortex_core::games::GameSupport` (`games/mod.rs`) and is registered in `games::all()`.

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
  from the website's "Add to Vortex" button, and installed from an unpacked
  collection folder or an exported collection file without the site
  (`vortex-cli install-local`). Installing a newer export of the same collection
  turns off the mods that only the earlier one had.
- **Browsing:** works without a login; installing, adding a collection and the adult
  filter need one. The site preference that hides adult content isn't known with an API
  key, so adult mods show their blurred picture and there is no "Adult content warning"
  before adding a collection (nor in upstream with a key). The categories fall back to
  the v1 API, as the v3 one answered 404 when this was written.
- **Creating collections:** updating a collection from its profile keeps each mod's
  settings (upstream resets some of them), and file overrides are written relative to
  the mod, not as paths on the curator's PC (both forms are read). A collection
  uploaded by another account becomes a new collection. Uploads start from the edit
  page only, after a question that lists what is sent, where and as whom.
- **Staging folder names** are cut to 100 characters of the mod's name (some
  collection mods have names of several hundred, past Windows' 255-character limit).
- **A full disk pauses a collection install** until you click Resume or Cancel.
  Upstream goes on, and every mod that doesn't fit fails. Without a window (the CLI)
  the install ends.
- **Leftovers are deleted when a game is opened** (`leftovers.rs`): unpacking folders,
  collections that were added but never installed, partial downloads and half-written
  state files. Only names Vortex RS gives itself; an unknown folder with files in it
  stays. Upstream removes only the mods it was installing when it closed.
- **Removing a collection** shows its steps with a progress bar, and waits for the
  collection's install to stop first.
- **Upstream Vortex downloads are reused** (read-only) when they match by size and MD5,
  so switching does not mean downloading everything again.
- **REDmod deploy** (`redMod.exe`) runs after a deploy, not at game launch, so REDmods
  also work when the game is started from Steam. It is skipped on the deploys between
  collection install phases and runs once at the end.
- **Vortex's deployment is respected**: Vortex RS will not deploy into a game folder
  where Vortex has files deployed (`vortex.deployment*.json`).
- **Files changed outside Vortex RS** go through the external changes dialog, as
  upstream. A file counts as deployed by us only while it is still a hard link to the
  staged file, or still has the size and modification time we recorded; upstream
  checks size and time. Without an answer (the CLI) nothing is deleted or
  overwritten: a changed file stays, or is moved aside to `<name>.vortex_backup.<n>`
  when another mod needs the place, with a warning.
- **Deploys read file identity by path** where Windows allows it (11 24H2 and later,
  `GetFileInformationByName`), without opening each file, so a deploy of a big
  collection that changes nothing takes seconds.
- **Installer and collection paths are confined**: an installer instruction, a
  collection file override or a patch path that would leave the mod or game folder
  (`..`, drive letters, NTFS streams) stops the install or is skipped with a warning.
- **Importing from Vortex never changes Vortex**: its database is read from a copy,
  its staging is hard linked or copied (never moved), and its downloads are used where
  they are. A deployment Vortex made is taken over, or the game is skipped.
- **The native Mac version of Cyberpunk 2077** is supported; upstream only knows the
  Windows one. Mods keep their Windows paths in staging and get their Mac place when they
  are deployed (`games::Port`, [design](docs/specs/macos-cyberpunk.md)).
- **C# installer scripts are never run.** For the games whose scripts upstream runs,
  `install/csharp/` reads the script and acts out a harmless part of it: a script that
  uses anything else is refused before it asks a question, and one that goes wrong
  installs nothing. It sees the names of the archive's files, the user's answers, the
  plugins, and the versions of the game and its script extender. Unlike upstream, paths
  are relative to the folder that has `fomod`, `GetFoseVersion` and the like give the
  extender's version (upstream: the game's), `Select` shows a list (upstream: always
  null), and a file that isn't in the archive ends the install.
- **The command line** takes installers' defaults instead of asking. A C# script that
  asks something is refused there.
- **State** is JSON under the data folder (`%APPDATA%\vortex-rs` on Windows,
  `~/.local/share/vortex-rs` on Linux, `~/Library/Application Support/vortex-rs` on macOS),
  not a LevelDB store.
