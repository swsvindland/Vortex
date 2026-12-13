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
- **Nexus Mods:** API key login, mod and collection downloads (Premium: automatic;
  free accounts: one click per file on the website, like Vortex).
- **Collections:** full install (phases, bundled mods, FOMOD choices, file lists,
  patches, file overrides, rules, load order, including the archive and REDmod orders
  upstream writes in `fbLoadOrders`). `vortex-cli inspect <url>` downloads a collection
  without installing it and lists what it asks for that the port handles, what needs
  you, and what it doesn't support.
- **Profiles:** per game, like Vortex's: each has its own enabled mods and load order
  files, and mods are installed once and shared. A collection whose curator
  recommends it goes into a profile of its own (the Collections page and
  `install --profile auto|new|current` choose).
- **Mods:** hardlink deployment, enable/disable, remove, purge.
- **Reuse:** matching archives in Vortex's own download folder are used instead of
  downloading them again.

Not yet: the FOMOD and installer-prompt dialogs (collections replay their recorded
choices; a mod installed by hand takes the defaults), other games, the load order
pages, and per-profile game saves and settings.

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
