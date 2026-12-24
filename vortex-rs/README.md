# vortex-rs

A Rust port of the [Vortex](https://github.com/Nexus-Mods/Vortex) mod manager, with a
native [GPUI](https://www.gpui.rs) interface. The goal is the same app, minus the
freezes: all work runs on background threads, and the UI only reads a snapshot of
state, so installing a 2,000-mod collection never blocks scrolling or clicking.

Status: nearing parity with Vortex on Windows. [PARITY.md](PARITY.md) is the full
checklist for the first (Windows) release. Supported today:

- **Games:** every game Vortex bundles. Cyberpunk 2077 has a port of its extension's
  installer pipeline (28 installers in upstream's order, its install prompts, the
  V2077 Settings tab, the archive `modlist.txt` and the REDmod deploy). The Bethesda
  games (Skyrim, Skyrim SE and VR, Enderal, Fallout 3, New Vegas, Fallout 4 and VR,
  Oblivion, Nehrim, Morrowind, Starfield) have plugins and LOOT, INIs and saves per
  profile, and INI tweaks. Baldur's Gate 3, Witcher 3, XCOM 2 and the other games with
  their own load order have a Load Order page. Stardew Valley (with SMAPI) and about
  65 more games are ported from Vortex's bundled game extensions. Steam, GOG and Epic
  copies are found by themselves.
- **Cyberpunk 2077 on the Mac:** the native version (Steam). Archives and script mods
  work; mods that need Cyber Engine Tweaks, RED4ext or other Windows programs don't, and
  a collection lists them as "Not for Mac". Script mods are compiled on Apply, with
  redscript downloaded from its GitHub releases. How it works:
  [docs/specs/macos-cyberpunk.md](docs/specs/macos-cyberpunk.md).
- **Nexus Mods:** API key login, mod and collection downloads (Premium: automatic;
  free accounts: one click per file on the website, like Vortex), update checks.
- **Collections:** full install (phases, bundled mods, FOMOD choices replayed as
  Vortex does, file lists, patches, file overrides, rules, load orders, plugin rules,
  INI tweaks, tools), Vortex's install dialogs, optional and failed mods, revision
  updates with their changelog, uninstall. Gate To Sovngarde (1,970 mods) installs in
  full. `vortex-cli inspect <url>` lists what a collection asks for;
  `vortex-cli rehearse <url>` downloads it and runs every installer into a scratch
  folder; `vortex-cli install-local <folder or file>` installs a collection without
  the site.
- **Browse:** search the game's mods and collections on Nexus Mods, sorted and
  filtered, and install or add them from there.
- **Making collections:** the Workshop tab makes one from a profile, sets how each mod
  is installed, exports it as a file (`vortex-cli make-collection`, `export-collection`)
  and shares it on Nexus Mods after a confirmation.
- **Mods:** install from file, drag and drop or the Downloads page, reinstall,
  variants, updates, enable/disable, remove, the conflict and rule editors, file
  overrides. Deployment by hard link, symlink or move, chosen per game, with staging
  and download folders you set per game. Files changed outside Vortex RS go through
  the external changes dialog.
- **Installers:** FOMOD with Vortex's dialog (images you can zoom, presets, "Invalid
  fomod" Cancel/Ignore). Installers ask before risky installs as Vortex does: C#
  script and DLL-injector warnings, Cyberpunk's prompts. Password-protected archives ask
  for the password, partly readable ones show "Archive damaged" (Cancel, Delete,
  Continue), and nested `.fomod` archives and `vortex_override_instructions.json` work.
  Simple C# installer scripts (Oblivion, Fallout 3, New Vegas) are acted out without
  running any C#; others are refused.
- **Bethesda plugins:** LOOT sorting (the same library Vortex uses, with its
  masterlist) with messages, dirty-plugin info, cycle fixes, custom rules and groups
  (optionally per profile). Vortex's checks warn about archives built for another
  game, missing fonts, script extender plugin errors and game updates; FNIS runs on
  deploy when asked; BSA redirection for Oblivion, Fallout 3 and New Vegas. The Saves page
  shows screenshots, restores a save's plugins and moves saves between profiles;
  plugins can be ghosted.
- **Profiles:** per game, like Vortex's: each has its own enabled mods and load order,
  and for Bethesda games its own INIs and saves.
- **Tools:** the game's tools (SKSE as the default launcher when found), pinned above
  Play, edited, added by hand. Play asks before starting when changes are not applied.
- **The app:** Settings tabs as Vortex's, notifications with buttons, state backups
  and restore, crash reports and a support bundle, an auto-updater, an installer.
- **Reuse:** matching archives in Vortex's own download folder are used instead of
  downloading them again.

- **Mods page:** columns you choose, resize, sort and group; categories (from Nexus
  Mods, with a Categories dialog); notes and highlights; endorse and track; a Health
  Check that suggests missing requirements.
- **Coming from Vortex?** Games → Import from Vortex… brings over each game's mods,
  profiles, load orders and downloads, and takes over what Vortex has deployed.
  Vortex itself isn't changed. Mod Organizer 2 and Nexus Mod Manager imports are in
  Settings → Interface → Import and on the Mods page. `vortex-cli import-scan` shows
  what an import would bring.
- **App shell:** Vortex's dashboard dashlets, a notification center, themes with an
  editor, a tray icon, start minimized or at start-up, Xbox (Microsoft Store) games,
  "Scan for missing games", tool icons.
- **Help and history:** a Help menu (wiki, log viewer, support bundle, About), event
  history of mods and plugins with revert, mod reports to save or share, Reset to
  manifest and Multi-User Mode, as in Vortex.

Not yet: translations beyond English and Nexus Mods login by OAuth.

See [UPSTREAM.md](UPSTREAM.md) for how this maps to the TypeScript code and how it is
kept in step with upstream.

## Next to Vortex

Vortex RS keeps its own data and never writes to Vortex's. It reads Vortex's download
folder to reuse archives. Both apps deploy into the game folder, so use one at a
time: if Vortex has mods deployed there (its `vortex.deployment*.json` lists files),
Vortex RS refuses to deploy until you purge them in Vortex (Mods → Purge).

Website links (`nxm://`) go to whichever app is registered for them; Settings →
Mod manager links switches them to Vortex RS, and Vortex can take them back from its
own settings.

## Build

Rust stable (1.85+). On Windows, the MSVC build tools and the Windows SDK.

```powershell
cargo run --release -p vortex-app      # the app
cargo run --release -p vortex-cli -- --help
```

Linux needs the usual GPUI dependencies (Vulkan, Wayland or X11 and xkbcommon
development packages) and libudev for controllers. On Debian 12:

```sh
sudo apt install build-essential clang cmake lld pkg-config libasound2-dev libfontconfig-dev \
  libfreetype-dev libudev-dev libvulkan-dev libwayland-dev libx11-xcb-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev
```

### Mac

macOS with the Xcode command line tools. Website links (`nxm://`) need an app, which this
builds for your own Mac (`target/package/Vortex RS.app`, not signed for others):

```sh
node scripts/package-mac.mjs
```

Open it once, then choose Settings → Interface → "Handle nxm links with Vortex RS".

### Steam Deck

SteamOS has no compilers and its system partition is read-only, so build in a Debian 12
container (Podman is installed) and run the result outside it. A program built there runs
on SteamOS as it is. Settings → Interface → "Add to Steam" shows it in Gaming Mode.

`vortex-rs --page mods` (or `collections`, `profiles`, `downloads`, `dashboard`,
`games`, `settings`, `plugins`, `tools`) opens on that page. To try things without
touching a real install, point these at scratch folders:

- `VORTEX_RS_DATA`: the data folder. Its `settings.json` can set `active_game` and
  `game_paths.<game>` to a fake game folder (the game's required files; for Bethesda
  games a copy of the real executable, because LOOT's masterlist checks its version).
- `VORTEX_RS_GAME_LOCAL`: the game's folder under `%LOCALAPPDATA%`, where
  `plugins.txt` lives.
- `VORTEX_RS_MY_GAMES`: `Documents\My Games`, where the Bethesda INIs and saves live.
- `VORTEX_RS_USER_HOME`: a fake user folder for the games that keep mods in
  Documents or AppData.
- `VORTEX_RS_VORTEX_DATA`, `VORTEX_RS_MO_INSTANCES`, `VORTEX_RS_NMM_ROOT`: where the import
  looks for Vortex's data, Mod Organizer's instances and NMM's settings.

Debug builds also take `--demo added|mismatch|optional|failed|done`, which shows a
made-up collection install so its dialogs can be looked at without Nexus Mods, and
`--install <archive>`, which installs a local archive as Install From File does (for
example a FOMOD, to see its installer dialog). With `VORTEX_RS_PAD_STDIN=1` they take
controller input by name from the standard input, one per line: `up`, `down`, `left`,
`right`, `a`, `b`, `x`, `y`, `l1`, `r1`, `l2`, `r2`, `menu`, `scroll`. With
`VORTEX_RS_OWN_FILE_DIALOG=1` they show the app's own file dialog, the one Gaming Mode
gets, instead of the system's.

## Layout

| Crate | What |
| --- | --- |
| `crates/vortex-core` | Engine: Nexus API, downloads, archives, installers, deployment, collections, game support. No UI. |
| `crates/vortex-app` | The GPUI desktop app. |
| `crates/vortex-cli` | Headless front end (scripting, testing, SSH into a Steam Deck). |

## Data

`%APPDATA%\vortex-rs` (Windows), `~/.local/share/vortex-rs` (Linux),
`~/Library/Application Support/vortex-rs` (macOS). Set `VORTEX_RS_DATA` to use another
folder. Mods are staged in `<data>/<game>/mods` by default; Settings → Mods sets the
staging folder per game. Hard links need staging and the game on the same drive:
"use the suggested path" puts it there.

`credentials.json` in it holds the Nexus Mods API key. On Linux and macOS only you can read
that file (mode `0600`), and `settings.json` and its backups in `state_backups_full`, as a
tool's environment variables may hold tokens. Files of older versions are closed to others
the next time the app or the CLI opens the folder.
