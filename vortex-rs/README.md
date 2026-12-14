# vortex-rs

A Rust port of the [Vortex](https://github.com/Nexus-Mods/Vortex) mod manager, with a
native [GPUI](https://www.gpui.rs) interface. The goal is the same app, minus the
freezes: all work runs on background threads, and the UI only reads a snapshot of
state, so installing a 600-mod collection never blocks scrolling or clicking.

Status: early. Supported today:

- **Game:** Cyberpunk 2077 (Steam, GOG, Epic, or a folder you choose), with a port of
  the Cyberpunk extension's installer pipeline (CET, redscript, RED4ext, TweakXL,
  ArchiveXL, REDmod, INI/Reshade, presets and the rest, 28 installers in upstream's
  order), the archive `modlist.txt`, and the REDmod deploy (`redMod.exe`, run once at
  the end of a collection install rather than after every phase).
- **Game (early):** Skyrim Special Edition: found through Steam, GOG or Epic. Mods
  install into `Data` (wrapper folders and `Data/` are stripped as upstream does, plus
  FOMOD, SKSE and `dinput8.dll` mods to the game folder). A Plugins page lists the load
  order with toggles, and LOOT (the same library Vortex uses, with its masterlist)
  sorts after each deploy or on "Sort now". Each profile has its own `plugins.txt`. A
  collection's plugin states and LOOT rules are applied at the end of its install
  ("Skip plugin rules" in the install dialog leaves the rules out).
- **Nexus Mods:** API key login, mod and collection downloads (Premium: automatic;
  free accounts: one click per file on the website, like Vortex).
- **Collections:** full install (phases, bundled mods, FOMOD choices, file lists,
  patches, file overrides, rules, load order, including the archive and REDmod orders
  upstream writes in `fbLoadOrders`). `vortex-cli inspect <url>` downloads a collection
  without installing it and lists what it asks for that the port handles, what needs
  you, and what it doesn't support. Adding a collection opens Vortex's install
  dialogs: instructions and the profile to install into, a warning when your game
  version differs from the curator's, and at the end the optional and failed mods.
- **Profiles:** per game, like Vortex's: each has its own enabled mods and load order
  files, and mods are installed once and shared. For Skyrim a profile can also have
  its own game settings (the INIs in My Games) and its own save games. As in Vortex,
  deploying sets the save folder and archive invalidation in the INIs, and purging puts
  the user's own INIs back. A collection can go into a new
  profile, the current one, or another one without switching to it
  (`vortex-cli install --profile auto|new|current` for the CLI).
- **Mods:** hardlink deployment, enable/disable, remove, purge. Files changed outside
  Vortex RS are never deleted or overwritten. They are left in place, or moved aside
  under a `.vortex_backup.<n>` name, and reported.
- **Reuse:** matching archives in Vortex's own download folder are used instead of
  downloading them again.

- **FOMOD installers:** a mod installed by hand, or a collection mod the curator
  recorded no choices for, opens the installer dialog (steps, options with images and
  descriptions, Previous / Next / Finish), as in Vortex. Collections with recorded
  choices install without asking.
- **Tools:** a Tools page like Vortex's lists the game's tools (for Skyrim: SKSE,
  FNIS, BodySlide, Creation Kit, SSEEdit, Wrye Bash), found in the game folder after
  each deploy. SKSE becomes the default launcher when found, so Play starts the game
  through it. Tools can be pinned above Play, edited (program, arguments, folder,
  environment, hide or close Vortex RS on start), deleted, or added by hand. Play asks
  before starting when changes are not applied yet, and deploys refuse while the game
  runs.

Not yet: the other installer prompts (such as the dll safety question), the other games
Vortex supports, and per-profile game saves and settings.
[PARITY.md](PARITY.md) is the full checklist for the first (Windows) release.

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
development packages).

`vortex-rs --page mods` (or `collections`, `profiles`, `downloads`, `dashboard`,
`games`, `settings`) opens on that page. With `VORTEX_RS_DATA` pointing at a scratch folder
whose `settings.json` sets `game_paths.cyberpunk2077` to a fake game folder (one file,
`bin/x64/Cyberpunk2077.exe`), the app can be exercised without touching a real install.
For a Bethesda game also set `VORTEX_RS_GAME_LOCAL` to a scratch folder: it stands in
for the game's folder under `%LOCALAPPDATA%`, where `plugins.txt` lives. The fake game
folder needs a real executable (a copy of the game's), because LOOT's masterlist
checks its version.
Debug builds also take `--demo added|mismatch|optional|failed|done`, which shows a
made-up collection install so its dialogs can be looked at without Nexus Mods, and
`--install <archive>`, which installs a local archive as Install From File does (for
example a FOMOD, to see its installer dialog).

## Layout

| Crate | What |
| --- | --- |
| `crates/vortex-core` | Engine: Nexus API, downloads, archives, installers, deployment, collections, game support. No UI. |
| `crates/vortex-app` | The GPUI desktop app. |
| `crates/vortex-cli` | Headless front end (scripting, testing, SSH into a Steam Deck). |

## Data

`%APPDATA%\vortex-rs` (Windows), `~/.local/share/vortex-rs` (Linux),
`~/Library/Application Support/vortex-rs` (macOS). Set `VORTEX_RS_DATA` to use another
folder. Mods are staged in `<data>/<game>/mods` and hardlinked into the game folder, so
staging and the game should be on the same drive (it falls back to copying).
