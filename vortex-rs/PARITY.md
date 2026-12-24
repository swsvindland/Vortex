# Windows release parity

What Vortex RS needs before it can replace Vortex on Windows. Mac and SteamOS come
after this; Linux, Proton games and controllers were started on 2026-12-20
([design](docs/specs/linux-and-controller.md)), the Mac version of Cyberpunk 2077 on
2026-12-22 ([design](docs/specs/macos-cyberpunk.md)). Statuses were checked against the code (last on 2026-12-18), not taken
from the README. **Must** = needed for a first release; **Should** = soon after;
**Later** = not blocking. Size: S (days), M (a week or two), L (more).

## Fix first: safety

These could lose or damage user files, so they came before new features.

| Risk | Where | Status |
|---|---|---|
| ~~Deploy backups can lose a file.~~ The next deploy at a target deleted the current file when a backup already existed, and backup records were dropped while their files stayed. | `deploy.rs` | **fixed** 2026-12-13: nothing that isn't ours is deleted or overwritten. Foreign files only move to free backup names (`MoveFileExW` without replace). Unrestorable backups stay tracked. Tests in `deploy.rs` |
| ~~"Ours" is decided by file size alone.~~ | `deploy.rs` | **fixed**: hard-link identity, or the size and modification time recorded at deploy. Changed files are kept and reported, and the external changes dialog asks what to do with them |
| ~~Installer destinations aren't confined to the mod folder.~~ | `install/pipeline.rs`, `collections/install.rs`, `deploy.rs` | **fixed**: `fsops::confined_rel` guards instruction sources and destinations, patch paths and file overrides |
| ~~Hardlink falls back to copying without telling anyone; the staging folder is fixed under `%APPDATA%`.~~ | `storage.rs`, `deploy.rs` | **fixed** 2026-12-18: staging and download folders per game (`{GAME}`, `{USERDATA}`), "use the suggested path" puts staging on the game's drive, and the deployment method (hard link, symlink, move) is chosen per game with upstream's checks and messages |
| ~~The CLI and the app can run at once and both write `state.json`.~~ | `state.rs` | **fixed**: a lock on the data folder (`vortex-rs.lock`); the second one refuses to start (the CLI exits with code 2) |
| ~~A corrupt `state.json` means starting empty, and the next deploy then removes every deployed file.~~ | `backups.rs`, `state.rs` | **fixed**: state backups (startup, daily, before restore), "Restore a backup", "Rebuild from staging folder"; deploy and purge are refused while the mod list can't be read |
| ~~A collection mod with a very long name hung the install.~~ The staging folder name went past Windows' 255-character limit and the name reservation retried forever. | `collections/install.rs`, `fsops.rs` | **fixed** 2026-12-18 (found by the Gate To Sovngarde dress rehearsal): names are cut to 100 characters before the `-<mod id>-<version>` suffix, and any error other than "already exists" fails that mod |
| ~~Purge leaves REDmod's output (`r6/cache/modded`) and `modlist.txt` in place.~~ | `engine.rs` | **checked** 2026-12-18: upstream leaves them in place too, so the port matches |

## Feature checklist

| Area | Feature | Status | Priority | Size |
|---|---|---|---|---|
| Games | Cyberpunk 2077 | done, with the installer prompts and the V2077 Settings tab | | |
| | Skyrim Special Edition | done: detection, installers (basic, FOMOD, SKSE, dinput with its confirmation), deploy to `Data`, plugins and LOOT, collection plugin rules, tools with SKSE as the launcher, INIs and saves per profile, INI tweaks from mods, collections and installers, archive invalidation, Vortex's checks (archives built for another game, missing fonts, script extender plugin errors, game updated), the Saves page (screenshots, details, delete, restore a save's plugins, transfer saves between profiles), plugin ghosting | Must | M |
| | FNIS (run on deploy, patches per profile), BSA redirection for Oblivion, Fallout 3 and New Vegas | done. Missing: bringing FNIS's window to the front | | |
| | The other Bethesda games: Skyrim, Skyrim VR, Enderal, Enderal SE, Fallout 3, New Vegas, Fallout 4, Fallout 4 VR, Oblivion, Nehrim, Morrowind, Starfield | done (one table, `games/bethesda.rs`), with the same plugin, LOOT and profile features as Skyrim SE. The Saves page for every one of them but Morrowind, Nehrim and Starfield (as upstream); Morrowind's plugins move up and down by hand | Must | |
| | Games with their own load order: Baldur's Gate 3, Witcher 3, XCOM 2 and War of the Chosen, Code Vein, Bloodstained, Spyro, Conan Exiles, Blade & Sorcery, Flight Simulator, 7 Days to Die | done | Must | |
| | Stardew Valley (SMAPI), Palworld, Subnautica and Below Zero, Darkest Dungeon, Halo MCC, and 60 more bundled games (`games/generic/table.rs`) | done: detect, install, deploy, setup, tools, store launchers. Basic support only for Dark Souls (DSfix), the Unity Mod Manager games, Goose (BepInEx), DMC5/RE2/RE3 (QuickBMS), Dragon's Dogma (ARCtool), Wolcen (no XML merge); no load order page for Kingdom Come, Pillars II, Bannerlord. Not ported: SMAPI download, config-mod sync, SMAPI.io compatibility, Palworld UE4SS download | Must | M |
| | Store detection: Steam, GOG, Epic | done | | |
| | Store detection: Xbox (Microsoft Store) | done: the Xbox app's packages (package repository, `MutableLocation`, `.GamingRoot` folders), started through `shell:appsFolder`; ids for the Bethesda games and Flight Simulator. Not yet tried on a real Store install | | |
| | Per-game staging and download folders, set by the user | done | | |
| | Launch: Play button | done (Steam `requiresLauncher` with parameters too, the Xbox launcher). Missing: editing the game's own command line | Must | S |
| | Tools (script extenders, REDprelauncher…) | done: found in the game folder, default launcher, pins, edit, add, remove (a built-in tool is hidden after "Remove {name}?", as upstream LAZ-1764), running state, On Start, collection tools, icons from each tool's exe, "Scan for missing games" for games and tools outside the game folder | | |
| Mods | Enable, disable, remove, purge | done | | |
| | Install from file, drag and drop, from the Downloads page; reinstall; variants and "mod exists" replace | done | | |
| | Update checks and installing a newer version | done | | |
| | Conflict and rule editor, file overrides | done (upstream's skip-list semantics for overrides) | | |
| | Mods table: 18 columns to show, resize, sort and group by (kept between runs), filters, multi-select with bulk actions | done (2,000 mods: rows built in about 2 ms, under 1 ms a frame). Missing: per-column filters, the Game, INI edits and load order columns | | |
| | Categories (from Nexus Mods, Categories dialog), notes, highlights, editable mod details, content types, mod size | done. Missing: the meta-editor, the mod picture, a confirmation before deleting a category | | |
| | Health Check (missing Nexus Mods requirements, file requirements) | done: both checks, hide, 1-click install for Premium, installing downloaded files, switching versions. Required DLCs are collected and logged but not shown, as upstream (it can't tell whether they are there). A file's requirements open in the row, not on a page of their own. Missing: the author notes question before "install all", feedback on a warning, the Premium dialogs | | |
| Downloads | Parallel, chunked, nxm links | done | | |
| | Pause and resume across restarts, the queue | done | | |
| | Delete, install, redownload from the page | done | | |
| | 7-Zip for formats not handled natively | partial: zip, 7z, rar, tar, gz, bz2, xz, lzma and zst are native, also split into .001, .002…; a compressed tar comes out whole (upstream leaves the .tar in the mod). Of the types upstream accepts, .cab, .arj, .lzh, .z and zips split into .z01 need an installed 7-Zip; none is bundled | Nice | S |
| Installers | FOMOD engine and choice replay | done; replay follows upstream's headless executor (recorded options forced usable, Required always, no Recommended defaults) | | |
| | FOMOD dialog | done, with image zoom, "Invalid fomod" Cancel/Ignore (an XSD subset), and the deploy before a dialog during a collection install | | |
| | Cyberpunk installer prompts | done (protected paths, unresolvable layout, deprecated core mods, fallback with "Don't ask again"). Its after-install info dialogs show as warnings | | |
| | C# scripted installers | partial: "Unsafe Mod Detected" with upstream's allow list. No C# is run; Vortex RS acts out the common part of the language and the script API (copying files, message boxes, lists to pick from, plugins, versions, INI edits). Scripts that open their own windows, read or make files, read INIs or use other .NET classes are refused before anything is installed | Nice | L |
| | Nested `.fomod` archives, `vortex_override_instructions.json`, password-protected archives (zip, 7z, rar), damaged archives ("Archive damaged": Cancel, Delete, Continue), the `.dll` avoid list, files in use, a full disk | done. A wrong password is never called damaged (upstream sometimes does for 7z). Missing: the "Installer reported errors" notice, the 1–30 character rule for variant names | | |
| Deployment | Hard link, symlink, move; purge | done. A deploy with nothing to change checks 172k files in about 12 s (Windows 11 24H2+ reads file identity by name, without opening files); files upstream never deploys (`.git`, `__MACOSX`, `meta.ini`, the override file) are left out | | |
| | External changes dialog | done | | |
| Profiles | Create, copy, rename, delete, switch | done | | |
| | Per-profile saves and INIs (Bethesda) | done for every Bethesda game | | |
| Collections | Install: phases, bundled, replay, patches, overrides, rules, load order, INI tweaks, tools | done. Gate To Sovngarde (1,970 mods) installs in full into a test copy of Skyrim | | |
| | Install dialogs: added, version mismatch, switch profile, finished | done | | |
| | Install optional mods afterwards, view failed or optional mods | done. Failed mods keep their reason after a restart, and can be retried | | |
| | Cancel, resume, a full disk | done: Cancel also ends what the install is asking or unpacking; a full disk pauses the install until there is room | | |
| | New revision: changelog and removing mods the new revision dropped | done | | |
| | Uninstall a collection; per-mod instruction overlays | done, with the steps and a progress bar while it is removed | | |
| | Create and upload | done: the Workshop tab (from a profile, empty, or a quick collection), the edit page (mods, rules, instructions, tools, INI tweaks), export to a file that installs again, upload with a confirmation. Missing: the load order tab, tools marked "detach", an upload tried on the real site (tested against a mock server only) | | |
| Load order | Generic load order API and page | done | | |
| | Gamebryo plugins and LOOT | done: plugins page, LOOT sort with the masterlist, messages and dirty info, the cycle-fix dialog, rules and groups editors, per-profile LOOT rules, "Enable all" on the multiple-plugins notice, the "changed outside" prompt, auto-enable, plugin ghosting (Ghost and Unghost; a mod's plugin is renamed in staging too) | Must for Bethesda | S |
| Nexus | Account and Premium | done | | |
| | Login: OAuth or a registered app (needs Nexus) | partial (pasted API key) | Must | M |
| | Endorse, tracking | done | | |
| | In-app browsing | done: the Browse page, mods and collections with search, sort, paging and filters, details with pictures, install and "Add collection". Missing: saved views, the comments tab, resizing the panes, formatted descriptions (plain text), "Uninstall" and "Delete" in the install button's menu. The category filter needs a login: the site answered 404 to upstream's own request for the list (2026-12-23), and the older one asks for the API key | | |
| | Mod hover info | missing | Later | S |
| App | Single instance | done | | |
| | Settings pages (Interface, Downloads, Mods, Workarounds, game tabs) | done | | |
| | Notifications | done: pop-ups with upstream's display times, the notification center (history, grouping, actions, Dismiss All, count badge), "Never show again" with a reset in Settings | | |
| | Installer, version resource, icon | done (NSIS installer, release workflow). Missing: a code-signing certificate | Must | S |
| | Auto-updater | done | | |
| | State backups and restore | done | | |
| | Crash reports and a support bundle | done | | |
| | Setup checks (upstream's test runner: notices with More, Fix, Check again) | done; they run in the app, not the CLI | | |
| | Tools that are scripts (`.jar`, `.py`, `.vbs`, `.cmd`, `.bat`) | done | | |
| | Files a game adds to mod folders (`new-file-monitor`: BattleTech, Stardew Valley) | done. Missing: Stardew Valley's config-mod merge | | |
| | Event history of mods and plugins, with revert; the sticky-mod warning | done: upstream's events, texts and revert rules, kept in `history.json`. Missing: undoing ghosting | | |
| | Mod reports: create, save, share | done: upstream's report; Share uploads to Nexus Mods' PrivateBin as upstream does | | |
| | Help menu, log viewer, About | done: wiki, logs of Vortex RS, support bundle, About with the Rust crates and their licenses. Missing: the log viewer's "Report" button | | |
| | Reset to manifest, Multi-User Mode, tool variables (`{PROFILE_PATH}` and others), file preview | done. Not ported: meta servers (no modmeta-db), deploying symlinks as admin (hard links or Developer Mode instead) | | |
| | Import from Vortex | done: each game's mods (rules, file overrides, attributes), collections, profiles with their plugin lists, load orders, downloads (used where they are), game folder, tools and deployment method; Vortex's deployment is taken over. Vortex's database is read from a copy and nothing of Vortex's changes. Missing: taking over a move deployment, extension state such as Vortex's LOOT userlist | | |
| | Import from Mod Organizer 2 and Nexus Mod Manager | done (mods come in disabled, as upstream). Missing: NMM categories | | |
| | Dashboard | done: upstream's dashlets (set-up ToDo, Get Started, What's New, Latest News, New Files, Tools, Recently Managed, Go Premium), customize, on/off in Settings. Missing: dragging dashlets | | |
| | Themes, tray, start-up, open-folder actions | done: classic, compact and contrast themes, custom themes with an editor, tray icon, start minimized, run at start-up, the Mods "Open" menu and "Open Archive". Missing: theme margins and CSS | | |
| | Translations | done for the app's own texts: every page goes through upstream's lookup, with its English keys where it has the text, plurals and placeholders; a test finds texts that don't. Missing: the Health Check page, messages written in `vortex-core` (notifications, errors, install questions), and files for other languages (upstream has none either) | Later | S |
| | Extension manager | missing (games are built in). The ways to do it, and a recommendation: `docs/specs/extensions.md`; it needs a decision first | Later | L |

## Scope of v1

Decided 2026-12-13: v1 is Windows only, with every Vortex feature, every game Vortex
supports included. Skyrim Special Edition comes first among the other games: it's the
most used, and it is available for testing collections. So the multi-game framework,
load order, Gamebryo plugins and LOOT are release blockers.

## Suggested order

1. ~~Safety fixes~~ (done).
2. ~~Multi-game framework and every bundled game~~ (done, see the basic-support list).
3. ~~Skyrim SE and the Bethesda set~~ (done).
4. Skyrim collections end to end: the dress rehearsal installs Gate To Sovngarde in
   full. Next: install it on a real game and play it.
5. ~~Mod lifecycle, collection follow-ups, downloads~~ (done).
6. ~~The Mods page, import from Vortex / MO2 / NMM, the app shell~~ (done).
   Left: translating the messages `vortex-core` writes.
7. Release: a code-signing certificate, Nexus login (OAuth needs Nexus).
