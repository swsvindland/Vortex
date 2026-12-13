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
| `extensions/collections/` | `vortex-core/src/collections/` | ported: install (phases, bundled, patches, file overrides, rules, load order with `fbLoadOrders`). `collections/report.rs` (`vortex-cli inspect`) lists what a collection asks for that is not ported. Creating and uploading collections is not ported |
| `extensions/games/game-cyberpunk2077` + [E1337Kat/cyberpunk2077_ext_redux](https://github.com/E1337Kat/cyberpunk2077_ext_redux) (v0.13.3) | `vortex-core/src/games/cyberpunk2077/` | ported: the installer pipeline and its 28 sub-installers (`installers/`, one file per upstream `installer.*.ts`), archive `modlist.txt`, REDmod load order and `redMod.exe` deploy. Prompts take their default (`TODO(prompt)`); REDmod autoconversion and tool registration are not ported. Each profile keeps its own copy of the two `modlist.txt` files |
| `src/util/GameStoreHelper.ts`, `extensions/gamestore-*` | `vortex-core/src/gamestore.rs` | Steam (Windows, Linux, macOS, Flatpak), GOG, Epic |
| `.../profile_management/` | `vortex-core/src/profiles.rs`, `state.rs` (`Profile`), `vortex-app` Profiles page | ported: per-game profiles with their own enabled mods and load order files (`GameSupport::profile_files`), create/copy/rename/delete, switching (purge-free: one deploy of the difference). Collections go into a new profile when the curator recommends one, like upstream's install dialog. Per-profile saves and game settings (`features`) are not ported |
| `.../gamemode_management/` (game picker) | `vortex-app` Games page | partial (Cyberpunk 2077 only so far) |
| `extensions/gamebryo-plugin-management`, LOOT | — | not ported (Bethesda games) |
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
  its archive is ready, still deploying phase by phase like upstream.
- **Upstream Vortex downloads are reused** (read-only) when they match by size and MD5,
  so switching does not mean downloading everything again.
- **REDmod deploy** (`redMod.exe`) runs after a deploy, not at game launch, so REDmods
  also work when the game is started from Steam. It is skipped on the deploys between
  collection install phases and runs once at the end.
- **Vortex's deployment is respected**: Vortex RS will not deploy into a game folder
  where Vortex has files deployed (`vortex.deployment*.json`).
- **State** is JSON under the data folder (`%APPDATA%\vortex-rs` on Windows,
  `~/.local/share/vortex-rs` on Linux, `~/Library/Application Support/vortex-rs` on macOS),
  not a LevelDB store.
