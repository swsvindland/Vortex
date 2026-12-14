# Windows release parity

What Vortex RS needs before it can replace Vortex on Windows. Mac and SteamOS come
after this. Statuses were checked against the code (2026-12-13), not taken from the
README. **Must** = needed for a first release; **Should** = soon after; **Later** =
not blocking. Size: S (days), M (a week or two), L (more).

## Fix first: safety

These can lose or damage user files today, so they come before new features.

| Risk | Where | Status |
|---|---|---|
| ~~Deploy backups can lose a file.~~ The next deploy at a target deleted the current file when a backup already existed, and backup records were dropped while their files stayed. | `deploy.rs` | **fixed** 2026-12-13: nothing that isn't ours is deleted or overwritten. Foreign files only move to free backup names (`MoveFileExW` without replace). Unrestorable backups stay tracked. Tests in `deploy.rs` |
| ~~"Ours" is decided by file size alone.~~ | `deploy.rs` | **fixed**: hard-link identity, or the size and modification time recorded at deploy. Changed files are kept and reported. A mod reinstalled since its deploy is now redeployed (the old check missed it). Older manifests are upgraded on the next deploy. The external changes *dialog* is still missing (feature list) |
| ~~Installer destinations aren't confined to the mod folder.~~ | `install/pipeline.rs`, `collections/install.rs`, `deploy.rs` | **fixed**: `fsops::confined_rel` guards instruction sources and destinations, patch paths and file overrides. A bad path stops the install, or is skipped with a warning |
| Hardlink falls back to copying without telling anyone, and the staging folder is fixed under `%APPDATA%`, so a game on another drive is copied in full on every deploy. | `deploy.rs` 301-316 | from the audit |
| The CLI and the app can run at once and both write `state.json`; the last writer wins and the other's mods look stale on the next deploy. | `vortex-cli/src/main.rs` | from the audit |
| A corrupt `state.json` means starting empty, and the next deploy then removes every deployed file. No state backups. | `state.rs` 267-276 | from the audit |
| Purge leaves REDmod's output (`r6/cache/modded`) and `modlist.txt` in place. Upstream's behaviour not checked yet. | `engine.rs` 617-629 | from the audit |

## Feature checklist

| Area | Feature | Status | Priority | Size |
|---|---|---|---|---|
| Games | Cyberpunk 2077 | done | | |
| | Skyrim Special Edition (first: most used, and available for testing) | partial: detection, installs (basic, FOMOD, SKSE, dinput), deploy to `Data`, plugins, LOOT, collection plugin rules, tools with SKSE as the launcher, INIs and saves per profile, archive invalidation. Missing: INI tweaks from mods, the Saves page, Xbox | Must | L |
| | Every other game upstream supports (86; Fallout 4, BG3, Stardew, Witcher 3 lead) | missing | Must | L |
| | Store detection: Steam, GOG, Epic | done | | |
| | Store detection: Xbox | missing | Should | M |
| | Per-game staging and download folders, set by the user | missing (fixed, read-only) | Must | M |
| | Launch: Play button | done: the default launcher or the game (its exe with the game's arguments and store ids, Epic copies of Skyrim through the Epic launcher), "Pending deployment" question, disabled while the game runs. Missing: editing the game's own command line, the Xbox launcher | Must | S |
| | Tools (script extenders, REDprelauncher…) | done: supported tools found in the game folder after each deploy and purge, default launcher (SKSE), pins, edit dialog, add, delete and restore, running state, deploys refused while the game runs, On Start. Missing: tool icons, the drive scan that finds tools outside the game folder (SSEEdit, Wrye Bash: add them by hand), "Run detached", reordering unpinned tools | Must | S |
| Mods | Enable, disable, remove, purge | done | | |
| | Install from file | done | | |
| | Reinstall, drag-drop, install from the Downloads page | missing | Must | S |
| | Update checks and installing a newer version | missing | Must | M |
| | Conflict and rule editor, file overrides UI | missing (rules applied, no UI) | Must | L |
| | Columns, sort, group; categories; notes | partial | Should | M |
| | Health check (missing requirements) | missing | Should | M |
| Downloads | Parallel, chunked, nxm links | done | | |
| | Pause and resume across restarts | missing | Must | M |
| | Delete, install, redownload from the page | missing | Must | S |
| | Bundled 7-Zip for the formats not handled natively | missing | Should | S |
| Installers | FOMOD engine and choice replay | done | | |
| | FOMOD dialog | done: steps, radio and checkbox groups with their rules, Required / Not usable options, images and descriptions, Previous / Next / Finish, Cancel, preset marks; shown for manual installs and for collection mods without recorded choices. Missing: zooming the image, the "Invalid fomod" retry without validation, waiting for the previous collection phase to deploy before asking | Must | S |
| | Cyberpunk installer prompts | missing (defaults) | Must | S |
| | C# scripted installers | missing | Should | L |
| Deployment | Hardlink, purge | done (see safety) | | |
| | External changes dialog | missing | Must | M |
| | Symlink / move methods and choosing one | missing | Should | M |
| Profiles | Create, copy, rename, delete, switch | done | | |
| | Per-profile saves and INIs (Bethesda) | done for Skyrim SE: "Game Settings" and "Save Games" per profile, and the question about a deleted profile's saves. Missing: the other Bethesda games | Must for Bethesda | M |
| Collections | Install: phases, bundled, replay, patches, overrides, rules, load order | done | | |
| | Install dialogs: added, version mismatch, switch profile, finished | done | | |
| | Install optional mods afterwards, view failed or optional mods | done | | |
| | New revision: changelog, and removing mods the new revision dropped | partial (installs; no changelog, no cleanup) | Must | M |
| | Uninstall a collection | missing | Must | S |
| | Per-mod instruction overlays | missing | Should | S |
| | Create and upload | missing | Later | L |
| Load order | Generic load order API and page | missing (Cyberpunk files written, no UI) | Must | M |
| | Gamebryo plugins and LOOT | partial: plugins page (toggles, flags, index), per-profile plugins.txt, LOOT autosort and Sort now with the masterlist, collection plugin states and rules. Missing: cycle-fix dialog, groups and userlist editors, LOOT messages, ghosting, per-profile LOOT rules, "Enable all" on the multiple-plugins notice | Must for Bethesda | M |
| Nexus | Account and Premium | done | | |
| | Login: OAuth or a registered app (needs Nexus) | partial (pasted API key) | Must | M |
| | Endorse, mod hover info, tracking, in-app browsing | missing | Should / Later | S-L |
| App | Single instance | done | | |
| | Settings pages (interface, downloads, mods, workarounds) | partial | Must | M |
| | Notifications with actions | partial | Should | S |
| | Signed installer, version resource, icon | missing | Must | M |
| | Auto-updater | missing | Must | M |
| | State backups and restore | missing | Must | M |
| | Crash reports and a support bundle | partial (logs only) | Should | M |
| | Import an existing Vortex setup (mods, profiles, rules, load orders) | partial (reuses downloads) | Must | L |
| | Themes, tray, i18n, extension manager | missing | Later | S-L |

## Scope of v1

Decided 2026-12-13: v1 is Windows only, with every Vortex feature, every game Vortex
supports included. Skyrim Special Edition comes first among the other games: it's the
most used, and it is available for testing collections. So the multi-game framework,
load order, Gamebryo plugins and LOOT are release blockers.

## Suggested order

1. ~~The deploy and install safety fixes~~ (done). Next, the remaining safety rows:
   staging folder made configurable, with a same-drive check; state backups; one
   writer for `state.json`.
2. Multi-game framework: the game extension surface (setup hook, tools, mod types,
   store launch, required files), with the game picker listing every supported
   game.
3. Skyrim SE: ~~game support, Gamebryo plugins, LOOT sorting, the plugins page~~
   ~~the FOMOD dialog~~, ~~SKSE as the launcher and the tools~~, ~~INIs and saves
   per profile~~ and ~~archive invalidation~~ (done, see the rows above for what is left).
4. Skyrim collections end to end: ~~plugin states and rules from the collection~~
   (done). Next: run a real Skyrim collection and fix what it turns up.
5. Mod lifecycle: update checks, reinstall, conflict and rule editors, external
   changes dialog.
6. Collection follow-ups: revision update with changelog and cleanup, uninstall.
7. Downloads: persistent queue, pause and resume, page actions, bundled 7-Zip.
8. The rest of the Bethesda set (Fallout 4, Fallout NV, Oblivion, Starfield), then
   the other games by usage.
9. Release plumbing: installer, signing, auto-updater, crash reports. Import from Vortex.
