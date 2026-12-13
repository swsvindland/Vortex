# Cyberpunk 2077 game support, mod installation and deployment: implementation spec for the Rust (GPUI) port

## 0. Read this first

### 0.1 Scope

This spec covers one vertical slice of Vortex: installing a Cyberpunk 2077 collection from nexusmods.com end to end on Windows. It covers the part from "an archive is on disk" to "files are in the game folder and the game starts with the right load order":

1. Game discovery (section 1).
2. The Cyberpunk 2077 game extension: registration, its installer pipeline and every per-type installer (section 2A, 2B), its load orders and REDmod deployment (section 2C).
3. The core install pipeline: extraction, installer selection, staging layout, metadata (section 3).
4. FOMOD (section 4).
5. Deployment: activators, manifest, purge, conflicts (section 5), load order and post-deploy hooks (section 6).
6. A consolidated list of what could not be determined (section 7).

Downloading, the Nexus API, collection metadata parsing and the collection install orchestration are other people's areas. They are referenced here only where they feed data into installation (installer choices, file lists, patches, load orders).

### 0.2 Sources and how to read the citations

There are two source trees. Every claim cites one of them.

| Source | What it is | Citation form |
|---|---|---|
| Vortex | The Vortex repository checkout (read-only). Root called `R` below. | Each section declares its own abbreviations at its top (they differ per section, see table 0.3). Plain paths such as `src/renderer/src/...` or `extensions/...` are relative to `R`. |
| cp2077-ext | The real Cyberpunk 2077 Vortex extension, v0.13.3 (Nexus "site" mod 196), TypeScript recovered from its source map. This is what Vortex downloads at runtime. | `cp2077-ext/src/<file>:<line>` |

**The Cyberpunk extension inside the Vortex repo is only a stub.** `extensions/games/game-cyberpunk2077/src/index.js:1-16` calls `registerGameStub` with `{id: "cyberpunk2077", executable: null, mergeMods: false, queryModPath: () => ".", requiredFiles: []}` and the download pointer `{name: "Game: Cyberpunk 2077", modId: 196}`. The stub exists only so that Vortex can download the real extension the first time the game is managed (section 1.2). **All Cyberpunk-specific behaviour comes from cp2077-ext**, which overrides the stub: `mergeMods: true`, `queryModPath: () => ""`, `compatible: {symlinks: false}`, store ids, executable, installers, load orders and REDmod (section 2C.3). Sections 1, 4 and 5 were researched against the Vortex repo first. Where they mention the stub, inline notes give the real extension's values.

### 0.3 Citation abbreviations per section

| Section | Abbreviations |
|---|---|
| 1 | `GM/` `PM/` `EM/` `MM/` `U/` `T/` = `src/renderer/src/extensions/{gamemode_management,profile_management,extension_manager,mod_management}/`, `src/renderer/src/util/`, `src/renderer/src/types/`; `EXTMGR` = `src/renderer/src/ExtensionManager.ts`; `CP/` = `extensions/games/game-cyberpunk2077/` |
| 2A, 2B | `cp2077-ext/src/...`; Vortex core as `vortex:<path from R>` |
| 2C | `cp2077-ext/src/...`; `RS/` = `src/renderer/src/`, `FBLO/` = `src/renderer/src/extensions/file_based_loadorder/` |
| 3 | `IM` = `src/renderer/src/extensions/mod_management/InstallManager.ts`; `MM/` = `src/renderer/src/extensions/mod_management/`; `RS/` = `src/renderer/src/`; `EXT/` = `extensions/` |
| 4 | `rs/` = `src/renderer/src/`; `IM` as in 3 |
| 5, 6 | `RS/` = `src/renderer/src/`; `MM/` and `FBLO/` as above |

"Not found in source" means the behaviour is not in either tree (typically it lives in an npm package or native binary that is not vendored). "Derived" means the statement follows from reading several cited places together and was not observed at runtime.

### 0.4 Key facts for the Cyberpunk slice (summary; details in the cited sections)

1. **Game registration** (2C.3): id `cyberpunk2077`; Steam `1091500`, GOG `1423049311`, Epic AppName `Ginger`; discovery through `GameStoreHelper.findByAppId([steam, gog, epic])`, which returns the first match walking the stores in the order Steam, Epic, GOG (first installed copy wins, no priority sort); no registry lookup, no Xbox id; executable and required file `bin/x64/Cyberpunk2077.exe`; deploy root = game directory (`queryModPath` `""`); `mergeMods: true`; `compatible.symlinks: false`; environment `SteamAPPId=1091500`; launch parameter `-modded`.
2. **Installer selection** (2A.1.2, 3.7): Vortex sorts installers by ascending priority and takes the first that reports `supported: true`. For Cyberpunk the order is nested `.fomod` (0), collection (5), FOMOD XmlScript (10), FOMOD C# (20), **`V2077 Installer Pipeline` (30)**. The pipeline claims **every** remaining Cyberpunk archive, so Vortex's own manual (50), FOMOD Basic (100) and fallback (1000) installers never run for Cyberpunk.
3. **Inside the pipeline** (2A, 2B): 28 internal installers are tried in fixed order (core frameworks such as CET, redscript, RED4ext, TweakXL, ArchiveXL first; then ASI, MultiType, RED4ext plugins, REDmod, AMM, CET mods, redscript, Audioware, TweakXL, INI/Reshade, JSON, XML, presets, archives; Fallback last). Each returns `copy` / `mkdir` / `attribute` instructions with paths relative to the game directory. One wrapper folder is stripped ("giftwrapped" archives). Readmes and images go to `V2077\mod-extra-files\<modName>\`. If too few instructions come back, the Fallback installer takes over and asks the user.
4. **The extension ignores Vortex's `unattended` flag.** Its question dialogs (fallback, unresolvable layout, protected paths, deprecated core) block a collection install until the user answers (2A.1.6). Only the Fallback question can be pre-answered, by a setting.
5. **Staging** (3.5): each mod is extracted into `<staging>\<modId>.installing`, the instructions are applied into `<staging>\<modId>` by hard-linking, and the temp folder is removed. `<staging>` defaults to `<Vortex userData>\cyberpunk2077\mods`. `modId` is the archive file name without extension, with `< > : " / \ | ? *` replaced by `_<charCode>_`.
6. **Mod type** (3.9, 5.3): the extension registers no mod types. REDmods are marked with the attribute `V2077_mod_attr_mod_type = {data: "V2077_REDmod"}`. The bundled generic `dinput` type also applies to Cyberpunk and claims a mod whose instructions contain the root destination `dinput8.dll`.
7. **Deployment** (5): with `symlinks: false`, the default method is `hardlink_activator` if staging and game are on the same volume, else `move_activator` (same-volume requirement too), else deployment is impossible. All mods merge into the game directory. Later mods in the rule-sorted order overwrite earlier ones. Manifest `<game>\vortex.deployment.json`.
8. **Load orders** (2C.6, 6): FBLO with two named orders. `cyberpunk2077-archive` is written as `<game>\archive\pc\mod\modlist.txt`, and only while it differs from alphabetical order; otherwise the file is removed. `cyberpunk2077-redmod` is stored per profile in `<game>\V2077\Load Order\V2077-load-order-<profileId>.json`; the REDmod deployer turns it into `<game>\V2077\modlist.txt` (CRLF) right before running redMod.exe. On older Vortex only the REDmod order exists.
9. **REDmod deploy** (2C.7): `redMod.exe` runs only from start hooks, when the game or the "REDmod Deploy Latest Load Order" tool is launched through Vortex, never on Vortex deploy: `<game>\tools\redmod\bin\redMod.exe deploy -reportProgress -root <game> -rttiSchemaPath=<game>\tools\redmod\metadata.json -modlist=<game>\V2077\modlist.txt`, working directory `<game>\tools\redmod\bin`, no shell, no timeout. On failure the launch is cancelled.

### 0.5 End-to-end flow for one collection member (map of the sections)

1. The archive is downloaded (out of scope) into the game's download folder.
2. The dependency installer calls `installModAsync` with the member's `installerChoices`, `patches` and `fileList`, `unattended` and `enable` both equal to its `silent` flag (true on the collection-member path), `forceGameId` = the collection's game, `sourceModId = <collection mod id>` (3.1).
3. `install()` (3.2 to 3.4): resolve game and profile; hash; metadata lookup; derive `modId`; resolve name conflicts (automatic for collection dependencies); detect a previous version.
4. Extract with 7-Zip into `<staging>\<modId>.installing` (3.6).
5. Select the installer (3.7). A collection-provided `fileList` bypasses selection completely (list installer). Otherwise FOMOD (section 4) or the Cyberpunk pipeline (section 2).
6. Apply instructions into `<staging>\<modId>` (3.8), determine the mod type (3.9), write mod attributes, enable the mod in the profile, emit `did-install-mod` (3.10).
7. The collection driver stamps `installerChoices`, `patches`, `fileList`, file overrides and reference tags onto the mod and applies binary patches (3.11).
8. After all members: the collection applies its mod rules, triggers a deployment (section 5) and applies the collection's load orders (6.6, 2C.6).
9. When the user starts the game through Vortex, the extension's start hook runs `redMod.exe deploy` for the current REDmod order (2C.7). Vortex's own pre-launch "deploy pending?" check runs after it (2C.7.1).

---

## 1. Game discovery and the Cyberpunk stub

All paths are relative to the Vortex checkout root `R`. Abbreviations used in citations:

| Abbrev. | Path |
|---|---|
| `GM/` | `src/renderer/src/extensions/gamemode_management/` |
| `PM/` | `src/renderer/src/extensions/profile_management/` |
| `EM/` | `src/renderer/src/extensions/extension_manager/` |
| `MM/` | `src/renderer/src/extensions/mod_management/` |
| `U/` | `src/renderer/src/util/` |
| `T/` | `src/renderer/src/types/` |
| `EXTMGR` | `src/renderer/src/ExtensionManager.ts` |
| `CP/` | `extensions/games/game-cyberpunk2077/` |

"Not found in source" means a repo-wide search found nothing.

---

### 1.1 Cyberpunk 2077 identifiers available in this repo

* The only Cyberpunk game code is the stub `CP/src/index.js:1-20`. It calls `context.registerGameStub` with `{ id: "cyberpunk2077", executable: null, mergeMods: false, name: "Cyberpunk 2077", queryModPath: () => ".", requiredFiles: [] }` and the download info `{ name: "Game: Cyberpunk 2077", modId: 196 }`. `CP/info.json:3-6` gives the name "Game: Cyberpunk 2077", version `0.1.0`, and the description "This is a stub of the Cyberpunk 2077 extension. It will be downloaded the first time it's managed."
* **Steam app id (`1091500`): not found in source.** **GOG product id (`1423049311`): not found in source.** **Epic AppName / catalog ids: not found in source.** A case-insensitive search for `1091500`, `1423049311` and `77f2b98e2cef40c8a7437518bf420e47` returned nothing. `"Ginger"` appears only as generic test fixture data, as an Epic `appid` whose display name is `"Some Game"` (`GM/tiered/tierZero.test.ts:145,156,164`). Nothing ties it to Cyberpunk.
* The real extension's `queryArgs`/`queryPath`, `requiredFiles`, `executable`, mod types, and its `info.json` `id`/`name`: **not found in source**. `packages/vortex-api/docs/EXAMPLES.md:13` points to the external repo `E1337Kat/cyberpunk2077_ext_redux`.
* A Rust port therefore has to supply Cyberpunk's store ids, required files and executable from outside this repo. Everything below covers the generic machinery those values feed into.
* **Resolved from the real extension (cp2077-ext v0.13.3, see 2C.1 and 2C.3):** Steam app id `"1091500"`, GOG id `"1423049311"`, Epic AppName `"Ginger"` (`cp2077-ext/src/index.metadata.ts:5-9`); `queryPath` = `GameStoreHelper.findByAppId(["1091500","1423049311","Ginger"])` then `.gamePath` (no `queryArgs`, so discovery uses the `queryByCB` path of 1.4.4; `findGameEntry` walks the stores in list order Steam, Epic, GOG, ... and returns the first matching entry, `U/storeLookup.ts:352-362`; the store is then re-identified from the path by `identifyStore`) (`cp2077-ext/src/index.ts:133-136, 233`); `executable` = `bin/x64/Cyberpunk2077.exe`; `requiredFiles` = `["bin/x64/Cyberpunk2077.exe"]`; `queryModPath` = `() => ""` (deploy root = game dir); `mergeMods: true`; `compatible: {symlinks: false}`; `environment: {SteamAPPId: "1091500"}`; launch `parameters: ["-modded"]` (`cp2077-ext/src/index.ts:228-252`). No Xbox id and no registry key are registered. Where this section says "not found in source" about these values, 2C supersedes it.

---

### 1.2 The game-stub mechanism (`registerGameStub`)

#### 1.2.1 API contract
* Declared in `T/IExtensionContext.ts:1393-1397`: "register a game stub. This is to ease the transition for games that used to be bundled with Vortex ... but are now maintained by a third party." Signature: `(game: IGame, ext: IExtensionDownloadInfo) => void`.
* `IExtensionDownloadInfo = { name: string; modId: number; fileId?: number }` (`T/extensions.ts:81-86`). Per the comment there, a stub knows only the mod; the `fileId` is resolved from the catalog (`T/extensions.ts:84`).
* `IGameStub = { ext: IExtensionDownloadInfo; game: IGame }` (`GM/GameModeManager.ts:55-58`).

#### 1.2.2 What registration does
* `context.registerGameStub` is implemented at `GM/index.ts:788-802`:
  1. A stub whose `game.id` is falsy is logged ("skipping game stub without an id") and dropped (`:791-794`).
  2. If a full extension already called `registerGame` with the same id, the stub is dropped (`:798-800`).
  3. Otherwise `{ ext, game }` is pushed to the module-local `$.extensionStubs` (`:801`). This is the process-local store keyed `"gamemode-management"` (`GM/index.ts:93-101`, `GM/util/getGame.ts:59-67`).
* **Ordering guarantee.** Register calls are recorded first and applied later. `context.X = fn` assignments become "API additions" in assignment order (`EXTMGR:609-615`). `invokeAdditions` then replays, for each addition in turn, every recorded call to it (`EXTMGR:450-458`). `gamemode_management` assigns `registerGame` (`GM/index.ts:752`) before `registerGameStub` (`GM/index.ts:788`). So every `registerGame` call is processed before any `registerGameStub` call, and the check at `:798` is independent of extension load order.
* `registerGame` (`GM/index.ts:752-786`) sets `game.extensionPath`. It reads `<extensionPath>/info.json` to set `contributed`, `final = semver.gte(version,"1.0.0")` and `version`. Without an info.json it uses `final = true` and `version = "1.0.0"`. It then pushes the game to `$.extensionGames`.
* Extension load order is static extensions, then user extensions (`<userData>/plugins`), then bundled extensions (`EXTMGR:3115-3156`). A dynamic extension's name is `info.id || <folder name>`. A later extension with an already-loaded name is skipped (`EXTMGR:2858-2871`).

#### 1.2.3 Runtime behaviour while only the stub is loaded
* **Not a known game.** `GameModeManager` keeps the stubs in `mGameStubs`, separate from `mKnownGames` (`GM/GameModeManager.ts:85-106`). They are exposed only through the `stubs` getter (`:304-306`), which nothing in `src/` reads. `dispatchKnownGames` publishes only `mKnownGames` to `session.gameMode.known` (`:129-137`). The stub is therefore not in `known`, gets no `IGameStored`, and is not passed to startup quick discovery (`:349`) or search discovery (`:446`).
* **Still visible to `getGame`.** `getGame(id)` checks `$.extensionGames` first, then falls back to a stub's `game` (`GM/util/getGame.ts:77-86`). `isGameRegistered(id)` only looks at `$.extensionGames`, so it is `false` for stubs (`:88-91`). `getGameStubDownloadInfo(id)` returns the stub's `ext` (`:93-96`).
* **Discovery is a no-op for the stub.** The `discover-game` event resolves `getGame(gameId)`, which is the stub, and runs `startQuickDiscovery([stub])` (`GM/index.ts:1061-1080`). In `quickDiscovery` the stub has no `supportedTools`, no `queryArgs` and no `queryPath`, so it returns `undefined` and nothing is discovered (`GM/util/discovery.ts:299-341`). The test `PM/discoverPickedGame.test.ts:12-14` confirms `discoverPickedGame` resolves for a stub. The store snapshots are still reloaded and the detected-games request still runs (`GM/GameModeManager.ts:346,362`).
* **Manual "set location" is refused.** `browseGameLocation` requires `gameById(state, id)` in `session.gameMode.known`. For a stub it shows "Game support not installed ... click "Manage" to install the extension" and returns (`GM/index.ts:307-326`).
* **Profile activation is refused.** Switching to a profile whose game is not registered fails with "Game no longer supported, please install the game extension" (`PM/index.ts:417-426`). `GameModeManager.setGameMode` also only looks in `mKnownGames` and rejects with `ProcessCanceled("game mode not found")` (`GM/GameModeManager.ts:185-191`).
* **Leftover discovery entries survive.** A `settings.gameMode.discovered.cyberpunk2077` entry from an earlier install stays. At startup `removeDisappearedGames` checks it: `known.find` gives `undefined`, so `requiredFiles` is `undefined` and only `stat(path)` matters (`GM/index.ts:522-545`). The entry is cleared only when the directory is gone (ENOENT).
* **Startup with an active Cyberpunk profile.** `GM/index.ts:1378-1399` leaves the profile set when the game is not registered (comment `:1395-1397`). Later, `removeDisappearedGames` resets the next profile when the active game is not in `known` (`GM/index.ts:589-599`). It then offers the extension install (1.2.4 B).

#### 1.2.4 How the real extension (Nexus modId 196) gets downloaded and installed
There are three entry points.

**A. "Manage" on a games-page tile** (`PM/index.ts:1024-1047`):
1. If the tile came from the catalog, `session.gameMode.gameAddExtension` is non-null. It is set on click by `GM/hooks/use_game_card_actions/useGameCardActions.hook.tsx:225-227`, and `offerGameExtension` is called with that catalog entry directly (`PM/index.ts:1038-1045`).
2. Otherwise `manageTile` runs (`PM/index.ts:810-840`): optional Tier-0 registration (flag `vortex-tier-0-game-support`), then `discoverPickedGame`. That emits `discover-game` (`PM/index.ts:632-653`; for a stub it returns early at `:641-643`). Then `manageGameUndiscovered`, because `isGameRegistered` is false (`:833-838`).
3. `manageGameUndiscovered` (`PM/index.ts:722-738`): if the id is not in `known`, it calls `getGameStubDownloadInfo(gameId)`. If that is `undefined` it throws `ProcessCanceled("Invalid game id ...")`; otherwise it calls `offerGameExtension(api, stubExt, pickedStore)`.
4. `offerGameExtension` (`PM/index.ts:659-720`) shows the "Game support not installed" dialog with Cancel and Download. Download does the following:
   * sets UI blocker `installing-game` ("Installing Game, Vortex will restart upon completion.")
   * `api.ext.ensureLoggedIn()` (Nexus login required)
   * `emitAndAwait("install-extension", ext)`
   * if any handler returned `true`: `relaunch(["--game", ext.name])`, or with `"--game-store", store` appended when a store was picked (`:692-696`)
   * clears the blocker in all cases

**B. Startup prompt for an already-managed game** (`GM/index.ts:1048-1057` → `removeDisappearedGames` `:601-610` → `installGameExtension` `:449-494`):
* Applies to every game id that has a profile (`managedGames`, `:518`) but is not in `known`. If a stub exists for it, a dialog titled `dlInfo.name` says: 'In an older version of Vortex you were managing "{{name}}" ... the extension for this game is no longer included...'. `name` is `dlInfo.name` with `^Game: ` stripped (`:456`). The buttons are:
  * "Ask later": no-op.
  * "Stop managing": `api.ext.unmanageGame?.(gameId, dlInfo.name)` (implemented at `PM/index.ts:896`, exposed `:1180-1182`).
  * "Install": `emitAndAwait("install-extension", dlInfo)`.
* `UserCanceled`/`ProcessCanceled` are swallowed. Other errors produce "Failed to install game extension".
* The stub map is passed only on the startup call (`GM/index.ts:1052-1055`). The `start-quick-discovery` rescan calls `removeDisappearedGames` without it (`:1115`), so no prompt appears then.

**C. The `install-extension` handler** (`EM/index.ts:434-440`):
1. Awaits the first catalog fetch (`didFetchAvailableExtensions`, `:426-432`).
2. Calls `downloadAndInstallExtension(api, ext)` (`EM/util.ts:79-149`):
   * returns `false` if `modId` is undefined
   * fetches the catalog (memoized, `:41-55`) and looks up the entry by `modId` (`:96`)
   * `fileId = ext.fileId ?? catalogEntry.fileId`; if still undefined it throws `ProcessCanceled("Extension with mod id 196 is not in the catalog")` (`:98-101`)
   * downloads with `emitAndAwait("nexus-download", "site", 196, fileId, archiveFileName, false)` (`:162-176`; `SITE_ID = "site"` at `GM/constants.ts:4`). The archive name `"Game: X"` becomes `"Vortex Extension Update - X"`, sanitized, plus `.7z`, so the stub yields `Vortex Extension Update - Cyberpunk 2077.7z` (`EM/util.ts:151-160`)
   * marks the download `internal` (`:111`) and installs from `<downloadPathForGame("site")>/<localPath>` (`:113-124`)
   * any failure other than `UserCanceled` shows the dialog "Installation failed" and returns `false` (`:127-147`)
3. `installExtensionImpl` (`EM/installExtension.ts:254-402`):
   * 7z-extracts to `<userData>/plugins/<archive basename>.installing` (`:259-261,288-312`)
   * validates that `index.js` and `info.json` are at the top level (`:211-213,315`)
   * moves the result to `<userData>/plugins/<sanitize(info.id ?? archive basename)>` (`:347-358`)
   * adds an `app.extensions` entry with `name = catalogEntry.name ?? info.name`, `modId`, `fileId`, `nexus {gameId, gameDomain}` and `enabled: true` (`:362-384`)
4. On success, `signalRestartNeeded` shows "Extensions installed, please restart to use them" with a "Restart now" action (`EM/index.ts:339-355`).

#### 1.2.5 After the restart
* The real extension's `registerGame` runs before the stub's `registerGameStub`, so the stub is discarded (1.2.2). The stub folder itself stays loaded (it is bundled) unless the real extension has the same extension name (`EXTMGR:2863-2871`). Whether the names collide is not found in source.
* `--game <name>` handling (`PM/index.ts:1246-1281`): `known.find(g => g.id === arg || extPathLookup[g.extensionPath] === arg)`, where `extPathLookup` maps `app.extensions[*].path` to `.name`. If a game matches, `discoverPickedGame(gameId, commandLine.gameStore)` runs, then `manageGame`. If not, it logs "game specified on command line not found". After a stub-triggered install, `arg` is `"Game: Cyberpunk 2077"`. It matches only if the installed entry's `name` (the catalog name, or else info.json `name`) equals that string. **Catalog name for modId 196: not found in source.**

#### 1.2.6 Meaning of the stub's fields
| Field | Value | Meaning in source |
|---|---|---|
| `id` | `"cyberpunk2077"` | Vortex game id. Profiles, mods and `settings.gameMode.discovered` are keyed by it (`T/IGame.ts:19-23`). |
| `executable` | `null` | Violates `ITool.executable: (discoveredPath?) => string` (`T/ITool.ts:84`). It is never called because stubs never reach `storeGame` (`GM/GameModeManager.ts:587`). `getGameVersion.assertDiscovered` uses `game?.executable?.(...)`, so `null` there yields `ProcessCanceled("Game is not discovered")` (`GM/util/getGameVersion.ts:67-71`). |
| `mergeMods` | `false` | Each mod deploys into a subfolder named after the mod's id under the mod-type target. The default is `true`, which means no subfolder; a `null` mod with `false` uses `zzz_merge` (`MM/util/deploy.ts:53-66`; doc `T/IGame.ts:146-162`). When `requiresCleanup` is undefined, cleanup is on whenever `mergeMods !== true` (`MM/LinkingDeployment.ts:328`). Irrelevant for the stub, which can never be activated. |
| `queryModPath` | `() => "."` | A relative result is resolved against the game install directory, so `"."` means the game root (`T/IGame.ts:26-31`; `GM/util/getGame.ts:29-35`; `GM/GameModeManager.ts:195-198`). An empty or falsy return is also treated as `"."` (`getGame.ts:30-32`). |
| `requiredFiles` | `[]` | Nothing to verify or match. An empty list passes every validator and gives the disk search nothing to look for (1.4). |
| `name` | `"Cyberpunk 2077"` | Display name. |
| ext `name` | `"Game: Cyberpunk 2077"` | Dialog titles, archive naming and the `--game` relaunch argument (above). |
| ext `modId` | `196` | Nexus mod id on the `site` domain. `fileId` comes from the catalog. |

---

### 1.3 Data model and persistence

#### 1.3.1 Game definition fields used by discovery (`T/IGame.ts`, `T/ITool.ts`)
* `queryArgs?: { [storeId]: string | IStoreQuery | IStoreQuery[] }`, with `IStoreQuery = { id?, name?, prefer? }` (`T/IGame.ts:39-50`; `U/storeQuery.ts:1-10`). `normalizeStoreQuery` turns a string into `[{id}]`, an object into `[obj]`, and passes an array through (`U/storeQuery.ts:18-23`). The store key `"registry"` is special (1.5.6).
* `queryPath?: () => string | Promise<string | IGameStoreEntry>` (`T/ITool.ts:56-66`). It is used only when `queryArgs` is absent (`GM/util/discovery.ts:315-341`).
* `executable(discoveredPath?) => string` is the path of the exe relative to the game root (`T/ITool.ts:68-84`).
* `requiredFiles: string[]` holds paths relative to the game root; directories are allowed. All must exist for a directory to count as the game (`T/ITool.ts:86-108`).
* `environment` (`T/ITool.ts:118-122`), `parameters`, `supportedTools`.
* `getGameVersion?`, `setup?`, `requiresLauncher?`, `details?` (`T/IGame.ts:65-184`).
* `getModPaths`, `modTypes` and `getInstalledVersion` are injected by Vortex through a Proxy (`GM/util/getGame.ts:16-56`). `getGames()`/`getGame()` always return proxies (`:70-86`).

#### 1.3.2 `IDiscoveryResult`, persisted at `settings.gameMode.discovered[gameId]` (`GM/types/IDiscoveryResult.ts:15-43`)
| Field | Meaning |
|---|---|
| `path` | Game base directory, without the exe. |
| `pathSetManually` | `true` when the user picked the folder; auto-discovery then never overwrites `path`. |
| `store` | Store id (`steam`, `gog`, `epic`, `xbox`, `origin`, `uplay`, `registry`) or undefined. |
| `tools` | `{ [toolId]: IDiscoveredTool }`. `IDiscoveredTool` = `ITool` + `path` (including the exe name), `hidden`, `custom`, `workingDirectory?`, `timestamp?` (`T/IDiscoveredTool.ts:3-11`). |
| `environment` | Env overrides. Used for launching only when the discovery also has `envCustomized` (`U/StarterInfo.ts:522-525`). |
| `hidden` | Hidden on the games page. |
| `timestamp` | Epoch ms when the path first appeared or changed (`:27-32`). |
| `executable` | Stored only when `game.executable(path) !== game.executable()` (`GM/util/discovery.ts:252-256`). |
| `id`, `name`, `shortName`, `parameters`, `logo`, `extensionPath`, `mergeMods`, `shell` | User overrides of game defaults. |
* State shape `ISettingsGameMode = { discovered, searchPaths, pickerLayout, sortManaged, sortUnmanaged, sortDetected, confirmTierZero? }` (`T/IState.ts:284-293`). Defaults are at `GM/reducers/settings/settings.ts:10-18`. The reducer is registered at `["settings","gameMode"]` (`GM/index.ts:725`). The `settings` hive is a persisted hive (`src/main/src/Application.ts:1088`).
* `session.gameMode.known: IGameStored[]` is not persisted (`GM/reducers/session.ts:11-51`). `IGameStored` (`GM/types/IGameStored.ts:11-31`) is built by `storeGame` (`GM/GameModeManager.ts:564-595`):
  * `executable: game.executable()`, called with no argument. The type's own comment says "DO NOT USE" for discovery-dependent values (`IGameStored.ts:19-21`).
  * If the first `queryArgs.steam` id exists, `environment.SteamAPPId = id` and `details.steamAppId = +id` are filled in unless already set (`:565-575`, `:622-625`).
  * Games with `executable`, `requiredFiles` or `name` undefined are filtered out (`:558-562`).
* `persistent.gameMode.gameInfo[gameId][key] = { key, provider, priority, expires, title, value }` (`GM/reducers/persistent.ts:44-67`).
* `session.discovery = { running, phases{idx:{progress,directory}} }` tracks search-scan progress (`GM/reducers/discovery.ts:6-41`).

#### 1.3.3 Reducer merge rules (`GM/reducers/settings/settings.ts`)
* `ADD_DISCOVERED_GAME` (`:24-59`):
  1. If `old.pathSetManually` and the incoming result is not manual, the incoming `path` is dropped.
  2. `merged = {...old, ...result}`.
  3. An `executable` key whose value is undefined is deleted.
  4. If `result.path` is defined and `result.store` is undefined, `store` is set to undefined.
  5. If `result.path` is defined and differs from `old.path`, `timestamp` becomes `Date.now()`.
  6. If the result deep-equals the old entry, the state is left unchanged.
* `UNDISCOVER_GAME` (`clearDiscoveredGame`, `:60-71`) removes only `path` and `pathSetManually`. `store`, `tools`, `hidden` and the rest are kept.
* `SET_GAME_PATH` (`:72-91`) sets `{ path, pathSetManually: path !== undefined, store, executable }`. The `executable` key is deleted when undefined. `timestamp` is not touched.
* `ADD_DISCOVERED_TOOL` (`:92-121`) does nothing if the game has no discovery entry. It skips the write when the tool is unchanged, ignoring `timestamp`, unless `manual`. It keeps the old `hidden` and stamps `timestamp`.
* `SET_GAME_PARAMETERS` spreads arbitrary keys into the entry (`:150-162`). `SET_GAME_HIDDEN` and `SET_GAME_SEARCH_PATHS` are at `:163-170`.

---

### 1.4 Discovery flow (`GM/`)

#### 1.4.1 Startup order
1. Extension init records `registerGame`/`registerGameStub` calls, which are applied into `$.extensionGames`/`$.extensionStubs` (1.2.2).
2. `gamemode_management` `once()` (`GM/index.ts:963-1059`):
   * a. `new GameModeManager(api, $.extensionGames, $.extensionStubs, cb)`. The store list is `[Steam, EpicGamesLauncher, GoGLauncher.create(), OriginLauncher.create(), UPlayLauncher.create(), XboxLauncher.create(api)].filter(Boolean)` (`GM/GameModeManager.ts:95-102`). This order is also the `identifyStore` order. Steam and Epic are module-level singletons built when their modules are imported (`U/Steam.ts:429`; `U/EpicGamesLauncher.ts:264-265`). Their registry reads therefore happen once per process.
   * b. `GameStoreHelper.attach(() => manager.gameStores)` (`GM/index.ts:981`).
   * c. Persisted Tier-0 games are synthesized (`:987-991`).
   * d. `attachToStore` runs `dispatchKnownGames`, which fills `session.gameMode.known` (`:1014`; `GM/GameModeManager.ts:115-137`).
   * e. `startInitialScan()` is fire-and-forget (`GM/index.ts:1036`). It runs `reloadStoreGames(true)`: every store's `reloadGames()` in parallel, with per-store errors logged, then a non-forced `requestDetectedGames` (`GM/GameModeManager.ts:518-556`).
   * f. If `VORTEX_E2E !== "1"`: `startQuickDiscovery()` runs, then `removeDisappearedGames(api, gamesWithPathBeforeScan, stubMap)` (`GM/index.ts:1038-1058`).
   * g. Independently, if the active profile's game is discovered and registered, `changeGameMode(undefined, game, profile)` runs (`:1378-1399`).
3. `startQuickDiscovery(games?, preference?)` (`GM/GameModeManager.ts:338-369`) does three things:
   * `reloadStoreGames(false)`: a second store reload, which can run concurrently with step 2e
   * `quickDiscovery(games ?? mKnownGames, discovered, ...)`
   * unless aborted, `requestDetectedGames({ force: true })`
   
   It returns the ids of the games it discovered.

#### 1.4.2 `quickDiscovery`, per game and concurrently (`GM/util/discovery.ts:291-357`)
For each known game, in parallel:
1. `quickDiscoveryTools(game.id, game.supportedTools)` (`:45-99`). For every tool with `queryPath`, it awaits the call and requires a string. A truthy result is reported with `path = join(toolPath, tool.executable(toolPath))`, `hidden: false`, `custom: false`. When the tool's `logo === "auto"` it also extracts an icon to `<userData>/<gameId>/icons/<toolId>.png` (`:542-551`; `U/StarterInfo.ts:125-127`).
2. If aborted, skip.
3. If `discovered[id].pathSetManually`, call `updateManuallyConfigured` (`:101-125`) and stop. That function does nothing if the store is already set. Otherwise it runs `identifyStore(path)` and, on a hit, dispatches `addDiscoveredGame(id, {...existing, store})`.
4. `preferredStore` applies only if `preference.gameId === game.id` (`:310`).
5. If `game.queryArgs` is set, run `queryByArgs` (1.4.3). Otherwise, if `queryPath` is set, run `queryByCB` (1.4.4). Otherwise return undefined. A non-empty result goes to `handleDiscoveredGame` (1.4.5).
6. Any thrown error is logged as "failed to use game support plugin" and that game yields undefined (`:342-352`).

Quick discovery never clears an existing discovery. A game it fails to find keeps its old path until `removeDisappearedGames` (1.4.6) proves the folder or required files are gone.

#### 1.4.3 `queryByArgs` and `storeLookup.find` (`GM/util/discovery.ts:136-166`; `U/storeLookup.ts:118-160,282-370`)
1. `find(stores, queryArgs)` walks the `queryArgs` keys in object order, and the normalized queries under each key sequentially:
   * `storeId === "registry"`: `registryLookup(query.id)` (1.5.6).
   * `query.id` set: `findGameEntry(stores, "id", id, storeId)`.
   * else `query.name` set: `findGameEntry(stores, "name", name, storeId)`.
   * else: the error "set either id or name" is logged.
   * `GameEntryNotFound` is swallowed silently; other errors are logged (`:142-150`).
   * Each hit gets `priority = query.prefer ?? store.priority ?? 100` plus `prioOffset/1000`. `prioOffset` counts earlier hits under the same key (`:151-156`).
2. `findGameEntry` (`:282-370`):
   * If `storeId` names a store that is not loaded while other stores are, `getGameStore` throws `GameStoreNotFound` (`:24-33`). That becomes a logged `GameEntryNotFound` (`:325-340`).
   * It reads `store.snapshot().entries` synchronously. A lookup never triggers a scan (`:272-281`).
   * `id` matching uses exact string equality, or membership when given an array (`:314-316`).
   * `name` matching uses the regex `^<name>$`, unescaped (`:291-312,357`).
   * The first matching entry wins.
3. Back in `queryByArgs`:
   * keep only hits with `gameStoreId === preferredStore` when a preference is given
   * keep only hits whose `fs.stat(gamePath)` succeeds
   * sort ascending by `prio`, where `prio = 0` for the store recorded in the current discovery and `entry.priority ?? 100` otherwise
   * take the first (`:141-165`)
4. Default store priorities (lower wins): GOG 15 (`U/GOGLauncher.ts:16`), Steam 40 (`U/Steam.ts:33`), Origin 50 (`U/OriginStore.ts:16`), Uplay 55 (`U/UplayStore.ts:14`), Epic 60 (`U/EpicGamesLauncher.ts:17`), registry 100 (`U/storeQuery.ts:1`), Xbox 105 (`U/xbox/common.ts:5`). The rationale is documented at `T/IGameStore.ts:100-112`.

#### 1.4.4 `queryByCB`, used when there are no `queryArgs` (`GM/util/discovery.ts:168-239`)
1. Call `game.queryPath()`. A synchronous throw, or a function as the return value (`SetupError`), is logged and returns undefined (`:174-186`).
2. Await the result. `undefined` throws `GameEntryNotFound` (`:189-194`).
3. A string result gets its store from `identifyStore(path)`; if identification fails, the store is undefined (`:198-207`). An `IGameStoreEntry` result uses its `gameStoreId`/`gamePath` (`:208-211`).
4. An empty path returns undefined (`:213`).
5. If a preferred store is given and the identified store differs, the result is rejected. An unidentified store is kept (`:215-225`).
6. `stat(path)` must succeed (`:227-236`).

#### 1.4.5 `handleDiscoveredGame` (`GM/util/discovery.ts:241-281`)
1. `exe = game.executable(path)`; `discovery = { path, executable: exe !== game.executable() ? exe : undefined, store }`.
2. `onDiscoveredGame` dispatches `addDiscoveredGame` (`GM/GameModeManager.ts:696-707`). An `undefined` result instead dispatches `clearDiscoveredGame`, plus `setNextProfile(undefined)` if the game is active.
3. Build a normalize function for the path and run `discoverRelativeTools` (1.4.9). If that throws, the discovery is cleared again (`:271-279`).
4. **`requiredFiles` are not checked in quick discovery.** Validation happens in `removeDisappearedGames` at startup and in `assertToolDir` at activation. See the comment at `GM/GameModeManager.ts:202-204`.

#### 1.4.6 Validation of discovered games: `removeDisappearedGames` (`GM/index.ts:509-615`)
1. For every discovered game with a `path`, in parallel:
   * `fs.stat(path)`
   * then `stat(join(path, f))` for each `f` in the stored `requiredFiles`, skipped when there is no stored game, as for stubs (`:522-545`)
   * ENOENT means the game is gone. Other errors such as EPERM count as present, because Xbox folders can't be stat'ed (comment `:551-555`).
2. When a game is gone:
   * if it had a path before this scan, an info notification "{{gameName}} no longer found" is shown
   * otherwise it is only debug-logged
   * then it batch-dispatches `setNextProfile(undefined)` if the game is active, plus `clearDiscoveredGame(id)` (`:557-586`)
3. `awaitProfileSwitch`. If the active game is not in `known`, `setNextProfile(undefined)` (`:589-600`).
4. If a stub map was passed, the install is offered for each managed game that is missing from `known` (1.2.4 B).

#### 1.4.7 `identifyStore` (`GM/util/identifyStore.ts:4-29`)
* Stores are tried sequentially in manager order. For each store, the result is `store.identifyGame?.(path, fallback) ?? fallback(path)`. The first `true` returns `store.id`; if no store matches, the result is `undefined`.
* `fallback` checks whether any `store.allGames()` entry has a path equal to the queried path after normalization. The normalizer is `getNormalizeFunc(gamePath)` with defaults: upper-case on case-insensitive volumes, `/` to `\` on win32, Unicode NFC, `path.normalize`, trailing separator stripped (`U/getNormalizeFunc.ts:103-139`).
* Store-specific `identifyGame` hooks:
  * Steam: true if a path component equals `steamapps` (case-insensitive) OR the fallback matches (`U/Steam.ts:195-211`).
  * GOG: true if `<path>/gog.ico` exists OR the fallback matches (`U/GOGLauncher.ts:158-178`).
  * Xbox: true if a path component equals `modifiablewindowsapps`; otherwise the fallback (`U/xbox/XboxLauncher.ts:183-192`).
  * Epic: no hook, fallback only.
* Because Steam is tried first, any folder under a `steamapps` component identifies as Steam.

#### 1.4.8 Single-game discovery and store preference
* `discover-game(gameId, store?)` is suppressed under `VORTEX_E2E=1`. It runs `startQuickDiscovery([getGame(gameId)], store ? {gameId, store} : undefined)` (`GM/index.ts:1061-1080`).
* `discoverPickedGame` (`PM/index.ts:632-653`) awaits `discover-game`. When a store was picked and the game is registered, a resulting discovery with no path, or with a different non-undefined store, throws `VortexError(kind "game-not-found")`.
* `start-quick-discovery(cb)` is the full rescan from the UI. It runs `startQuickDiscovery()` and then `removeDisappearedGames` without stubs, and reports detected ids and errors through `cb` (`GM/index.ts:1084-1131`). `cancel-game-scan` stops both quick and search discovery (`:1156-1160`; `GM/GameModeManager.ts:407-413`).

#### 1.4.9 Full disk search ("search discovery")
1. `start-discovery`: if `settings.gameMode.searchPaths` is empty, it is filled from `getDriveList`. That uses the `drivelist` module, keeps disks with `isSystem && !isRemovable`, and collects their mountpoint paths; on failure it falls back to `["C:"]` (`GM/util/getDriveList.ts:5-49`). Then the `game-search-paths` dialog opens (`GM/index.ts:1137-1155`), whose `onScan` calls `startSearchDiscovery(paths)` (`:950-961`).
2. `startSearchDiscovery` (`GM/GameModeManager.ts:420-474`):
   * returns immediately if `session.discovery.running`
   * `setPhaseCount(n)`
   * runs `searchDiscovery` over the sorted paths
   * finishes with a success notification "{{searched}} directories were searched, {{numTotal}} games found ({{numDiscovered}} new)" and `discoveryFinished`
3. `searchDiscovery` (`GM/util/discovery.ts:653-737`) handles each search path in parallel (`Bluebird.map`):
   * A path ending in `:` gets `\` appended (`:665-670`).
   * The normalizer is built with `{separators: true, unicode: false, relative: false}` (`:678-682`).
   * Wanted files are each known game's `requiredFiles`, only for games without a discovered `path`, plus the `requiredFiles` of each non-relative tool that has no discovered `path` (`:685-704`, `:591-614`).
   * The match set holds the **basenames** of the normalized names (`:708-710`).
   * `walk` (turbowalk, terminators on) calls back for every file whose normalized basename is in the set, and reports progress (`:375-448`).
   * `onFile` (`:616-640`) handles each callback. For each wanted entry whose normalized `fileName` is a suffix of the normalized file path (`endsWith`, no separator-boundary check), the candidate root is `filePath.substring(0, filePath.length - fileName.length)`. The candidate keeps its trailing separator.
   * `testApplicationDirValid` (`:553-589`) runs `verifyToolDir`: `fs-extra.stat` on every required file, in series, with no elevation (`:450-461`).
   * On success for a game (an object with `queryModPath`), `onDiscoveredGame(id, { path: testPath, executable })` is dispatched with **no `store`**. The reducer then sets `store: undefined`. `discoverRelativeTools` follows.
   * On success for a tool, an `IDiscoveredTool` is dispatched with `path = join(testPath, tool.executable(testPath))`.
   * Failures are logged "invalid".
   * An ENOENT on a search path produces the error notification "A search path doesn't exist or is not connected" (`:720-730`).
4. `discoverRelativeTools(game, gamePath, ...)` (`:495-540`) covers `supportedTools` with `relative: true` whose discovery is missing or has no `executable`. It walks the whole game directory with the same suffix matching and the default normalizer.

#### 1.4.10 Manual "set location" (`GM/index.ts:213-447`)
* Entry points:
  * the actions "Manually Set Location" in `game-managed-buttons` and `game-unmanaged-buttons` (`:917-937`)
  * the event `manually-set-game-location` (`:1173-1177`), used by `manageGameUndiscovered` after a "Game not discovered" dialog (`PM/index.ts:740-775`)
* Algorithm (`browseGameLocation`):
  1. The game must be in `known`; otherwise the "Game support not installed" dialog appears (`:310-326`).
  2. `selectDir({ defaultPath: discovery.path })`. A cancel returns.
  3. `findGamePath(game, selected, 0, searchDepth(requiredFiles))` (`:230-258`). `searchDepth` is the maximum number of path components across `requiredFiles`, splitting on `/` and `\` on win32. The selected directory is tested first, then each parent in turn, while `depth <= maxDepth`. The test is `verifyGamePath` (`:213-228`), which stats every required file; any non-ENOENT error counts as success. With `requiredFiles: []`, depth is 0 and only the selected directory is tested, which always passes.
  4. Unless `VORTEX_E2E=1`, `manualGameStoreSelection` (`:260-305`) runs. It calls `identifyStore(path)` and shows the "Choose a Game Store" dialog: radio choices for every store, preselected to the identified one, plus "Other". Choosing "Other" returns the *identified* store id, which may be undefined. No selection throws `UserCanceled`.
  5. `executable = game.executable(path)`, or `undefined` if it equals `game.executable()`.
  6. Persist:
     * if the game had a discovery path before: `setGamePath(id, path, store, executable)`
     * else: `addDiscoveredGame(id, { path, tools: {}, hidden: false, environment: game.environment, executable, pathSetManually: true, store })` (`:362-378`)
  7. If an earlier `store` was set and differs, a warning notification "Game store changed - mod loaders and tools (e.g. UE4SS) may need to be re-installed." appears, with a "More" dialog (`:380-417`).
  8. On failure, a "Game not found" dialog lists the required files and offers "Try Again" (`:418-446`).

#### 1.4.11 Validation at game activation
* `prepareGameMode` (`GM/index.ts:1179-1280`) runs these steps in order:
  1. `setupGameMode`
  2. a re-check that the discovery has a path
  3. `getGame(id).getModPaths(path)`, called to surface setup errors
  4. `setGameMode`
  
  On failure the next profile is cleared. ENOENT errors produce a special "missing file" dialog (`:1235-1265`).
* `setupGameMode` (`GM/GameModeManager.ts:250-298`):
  * Without a discovery path it fails with `ProcessCanceled("game not discovered")`.
  * If the game has no `setup`, it only calls `getInstalledVersion`.
  * Otherwise it runs `assertToolDir(game, path)`, `stat(path)`, `getInstalledVersion`, then `game.setup(discovery)`. ENOENT on the path becomes `ProcessCanceled("Game folder ... doesn't exist (any more).")`.
* `assertToolDir` (`GM/util/discovery.ts:463-491`): an undefined path resolves. Missing required files (ENOENT) reject. EPERM is treated as valid.
* `setGameMode` (`GM/GameModeManager.ts:183-240`):
  1. computes the mod path (1.7)
  2. `assertToolDir`
  3. `stat(modPath)`
  4. `ensureDirWritableAsync(modPath)`, with an "Access Denied ... Allow access" elevation dialog (`:489-512`)
  5. `discoverRelativeTools`
  6. emits `gamemode-activated`
  7. sets the default primary tool if none was chosen (`:225-230`)
  
  ENOENT or ENOTFOUND becomes `SetupError("Missing: <file>")` (`:235-239`).

#### 1.4.12 Game info providers (`queryGameInfo`)
* Providers are registered with `registerGameInfoProvider(id, priority, expireMS, keys, query)` (`GM/index.ts:804-812`). The built-ins are:
  * `game-path` (priority 0, 1 s, key `path`)
  * `game-store` (15, 60 s, key `store`, holding the store display name)
  * `main` (30, 24 h, keys `size`, `size_nolinks`) (`:816-848`)
* `queryGameInfo` (`GM/util/queryGameInfo.ts:10-40`) walks `game.path` with `lstat`. It sums `size` for `size`, and sums only entries with `nlink === 1` for `size_nolinks`.
* `refreshGameInfo` (`GM/index.ts:123-211`) picks, for each key, the provider with the **numerically higher** priority (`prev.priority < value.priority`, `:131`). It re-queries providers whose keys are missing or expired, and stores the results with `setGameInfo`. This contradicts the API doc, which says a smaller number wins (`T/IExtensionContext.ts:1402-1403`).

---

### 1.5 Store helpers (Windows)

#### 1.5.1 Common contract
* `IGameStore` (`T/IGameStore.ts:88-230`) has:
  * `id`, `name`, `priority`
  * `allGames()`, `snapshot()` (synchronous view of the last scan, `:64-81`), `reloadGames()`
  * `findByAppId`, `findByName`
  * `getGameStorePath()`, `launchGame(appInfo, api)`
  * optional: `identifyGame`, `isGameStoreInstalled`, `getPosixPath`, `getExecInfo`, `launchGameStore`
* `IGameStoreEntry = { appid, name, gamePath, gameStoreId, priority?, lastUpdated?, lastUser? }` (`T/IGameStoreEntry.ts:1-9`).
* Stores are internal. `registerGameStore` and the `IGameStore` export were removed from the API (`CHANGELOG.md:468`; `T/IGameStore.ts:69`). Extensions reach stores only through the facade `GameStoreHelper`: `isGameInstalled`, `findByName`, `findByAppId` and `launchGameStore`, all delegating to `storeLookup` over the manager's list (`U/GameStoreHelper.ts:23-84`).

#### 1.5.2 Steam (`U/Steam.ts`; id `steam`, name `Steam`, priority 40, exe `Steam.exe` on win32)
* **Install location:** registry `HKEY_CURRENT_USER\Software\Valve\Steam`, value `SteamPath`, read in the constructor (`:59-74`). If it is missing, `baseFolder` is undefined, `isInstalled` is false, and every scan returns `[]` (`:279-281`).
* **Library list** (`resolveSteamPaths`, `:218-273`):
  * Start with `[SteamPath]`.
  * Read `<SteamPath>\config\libraryfolders.vdf` and parse it with `simple-vdf`.
  * If the file is missing or unreadable for permissions, return the base folder only. Other read errors throw, so `reloadGames` rejects and the manager logs it. A parse error returns the base folder only.
  * Find the root key whose lowercase form is `libraryfolders`; older Steam versions used mixed case.
  * Children are numbered `"0"` or `"1"` upward. Start at 0 if `"0"` exists, otherwise at 1. Stop at the first missing index **or at the first entry that is not a block**, so legacy string-valued entries end the list (`Steam.test.ts:213-239,275-296`).
  * Each block's `path` leaf is added if it is a non-empty string not already in the list. The duplicate check is raw string equality with no normalization (`:264`).
* **Manifests** (`parseLibrary`, `:303-330`, and `parseManifest`, `:338-397`):
  * Enumerate `<lib>\steamapps\` for entries whose basename starts with `appmanifest_` and whose extension is `acf`.
  * Parse with `@nexusmods/steam-kv-parser` (escapes off).
  * Required: root key `AppState`, non-empty leaf `appid`, leaves `name` and `installdir`. Otherwise the manifest is skipped as invalid. Keys are matched case-sensitively through `manifestLeaf` (`U/steamManifest.ts:32-35`).
  * Entry built: `appid`, `name`, `gamePath = <lib>\steamapps\common\<installdir>`, `lastUser = LastOwner`, `lastUpdated = new Date(LastUpdated * 1000)`, `manifestPath = <lib>\steamapps\<file>`, and `installData`.
  * `installData` comes from `collectInstallData` (`U/steamManifest.ts:74-141`):
    * `appid`, `buildid`, `StateFlags`
    * `TargetBuildID` (default 0)
    * `UserConfig/BetaKey`; `""` and `public` map to null
    * `UserConfig/language`, `MountedConfig/language`
    * `InstalledDepots/<depot>/{manifest, dlcappid}`. Depots without a manifest are skipped. A legacy leaf `<depot> "<manifest>"` is also accepted.
    * `SharedDepots/<depot> "<ownerAppId>"`
    * validated with zod; undefined on failure
  * **No `StateFlags` filtering.** Partially installed apps are listed. Only the later `stat(gamePath)` in `queryByArgs` can exclude them.
  * A manifest that cannot be read aborts the whole library, which returns `[]`. A missing library folder is logged at info level and also returns `[]` (`:322-329`).
* **KV parser behaviour** (`packages/steam-kv-parser/src/index.ts:97-384`):
  * ordered tree of `{type:"leaf",key,value}` and `{type:"block",key,children}` nodes
  * a leading BOM is skipped (`:104`)
  * `//` comments; a single `/` also starts a comment (`:165-175`)
  * quoted and unquoted tokens; `=` acts as an assignment only directly after a key
  * backslashes kept verbatim unless `escapes: true` (`:26-31`)
  * `#include`/`#base` rejected (`:257-265`)
  * multiple root objects rejected (`:271-276`)
* **Matching:** `findByAppId` uses exact `appid` equality, or membership for an array (`:161-175`). `findByName` uses the regex `^name$` (`:85-92`). Discovery itself goes through `storeLookup` on snapshots (1.4.3).
* **Launching:**
  * `getExecInfo(appId)` (`:125-156`) requires the app in the snapshot. A path-like appId is matched by substring against `gamePath`. It returns `{ execPath: <SteamPath>\Steam.exe, arguments: ["-applaunch", appId, ...parameters] }`.
  * `launchGame` (`:94-118`) runs this with `cwd = dirname(exe)`, `shell: true` and `suggestDeploy: true`. It takes the appId from `appInfo.steamAppId` when present.
  * If `appInfo` is an `ICustomExecutionInfo` with `launchType === "gamestore"`, it instead opens `steam://launch/<appId>/<parameters.join()>`, where the default join separator is `,` (`:101-105,120-123`).
  * `getGameStorePath` returns `<SteamPath>\Steam.exe` (`:185-188`).
* **Linux (brief):**
  * The base folder is the first of several candidate paths containing `config/libraryfolders.vdf` (`U/linux/steamPaths.ts:10-45`).
  * Proton info is attached per entry (`U/Steam.ts:381-394`), and tools can run through Proton (`:402-426`).
  * Linux discovery is otherwise identical.

#### 1.5.3 GOG Galaxy (`U/GOGLauncher.ts`; id `gog`, name `GOG`, priority 15; created only on win32, `:79-82`)
* **Client:** `HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\GOG.com\GalaxyClient\paths`, value `client`, which is the client directory (`:55-69`). **If this value is missing, `getGameEntries` returns `[]` even when installed games are registered** (`:180-183`). GOG games installed without Galaxy are then not found through the store; `gog.ico` identification still works.
* **Games:**
  * Open `HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\GOG.com\Games` and enumerate its subkeys (`:20,187-188`).
  * Per subkey, `appid` = value `gameID`, `gamePath` = value `path`, `name` = value `startMenu` (`:192-198`).
  * `dependsOn` = value `dependsOn` if it is a non-empty string; Galaxy sets it on DLC keys (`:34-43`).
  * If any of `gameID`, `path` or `startMenu` is missing, that subkey is skipped with an error log (`:200-204`).
  * The subkey *name* is not used.
  * A missing Games key (ENOENT) yields `[]`.
* **Matching:** `findByAppId` matches `gameID` exactly. `gogGameProductId(entry)` returns `dependsOn ?? appid`, i.e. the root game of a DLC (`:28-32`).
* **Launching:**
  * `getExecInfo(appId)` returns `{ execPath: <client>\GalaxyClient.exe, arguments: ["/command=runGame", "/gameId=<appid>", 'path="<gamePath>"'] }`, launched with `shell: true` (`:97-121`).
  * `getGameStorePath` returns `<client>\GalaxyClient.exe` (`:152-156`).
  * **No `goggalaxy://` protocol is used: not found in source.**
* **Install identity** (`GM/util/store_install/gogInstall.ts:25-117`; telemetry and resolver input only):
  * Reads `<gamePath>\goggame-<productId>.info`.
  * Regexes over the raw text extract `"rootGameId"`, `"buildId"`, `"languages":[ "<first>"` or else `"language"`. Regexes are used because build ids exceed 2^53 (`:20-24`).
  * When `rootGameId` differs from the product id, the root game's `.info` is followed (`:97-101`).
  * When the registry has no entry for the folder, the product id is taken from a `goggame-*.info` found in the folder.

#### 1.5.4 Epic Games Launcher (`U/EpicGamesLauncher.ts`; id `epic`, name `Epic Games Launcher`, priority 60; instance exists only on win32, `:264-267`)
* **Data path:** `HKEY_LOCAL_MACHINE\SOFTWARE\Epic Games\EpicGamesLauncher`, value `AppDataPath`, falling back to `HKEY_LOCAL_MACHINE\SOFTWARE\WOW6432Node\Epic Games\EpicGamesLauncher`, value `AppDataPath` (`:21-43`). A missing value means not installed and no entries.
* **Manifests** (`parseManifests`, `:173-247`):
  * Enumerate `<AppDataPath>\Manifests\*.item`. A missing folder yields `[]`.
  * Each file is decoded as UTF-8 and passed through `JSON.parse`.
  * zod `looseObject` validation requires string fields `LaunchExecutable`, `InstallLocation`, `DisplayName`, `AppName`, `CatalogItemId` and `CatalogNamespace`; extra fields are allowed (`:255-262`).
  * The entry is kept only if `<InstallLocation>\<LaunchExecutable>` exists, because stale manifests are not cleaned up (`:214-224`).
  * Entry: `appid = AppName`, `name = DisplayName`, `gamePath = InstallLocation`, `catalogItemId`, `catalogNamespace` (`:226-233,250-253`).
  * Per-file failures are skipped. An outer failure returns `[]`.
* **`LauncherInstalled.dat`: not found in source.** Only the `.item` manifests are read.
* **Matching:** `findByAppId` matches `AppName` exactly. `findByName` uses the regex `^name$` against `DisplayName` (`:105-132`).
* **Launching:**
  * `launchGame` opens `com.epicgames.launcher://apps/<appId>?action=launch&silent=true`, where `appId = appInfo.appId ?? String(appInfo)` (`:64-80`).
  * `launchGameStore` opens `com.epicgames.launcher://start` (`:72-76`).
  * `getGameStorePath` reads `HKEY_LOCAL_MACHINE\SOFTWARE\Classes\com.epicgames.launcher\DefaultIcon` value `(Default)` and keeps the part before the first `,` (`:147-166`).
  * The class also has a `queryPath()` that returns `<AppDataPath>\EpicGamesLauncher.exe` (`:82-84`). It is not part of `IGameStore`, and no caller was found.

#### 1.5.5 Xbox / Microsoft Store (`U/xbox/XboxLauncher.ts`; id `xbox`, name `Xbox`, priority 105; win32 only, `:77-79`)
* **Installed check:** enumerate `HKEY_CLASSES_ROOT\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages`. The store counts as installed if any subkey, lowercased, starts with `microsoft.xboxapp` or `microsoft.gamingapp` (`:34-61`; `U/xbox/common.ts:8,45-46`). `getGameStorePath` returns undefined and `isGameStoreInstalled` reports the flag (`:164-175`).
* **Entries** (`getGameEntries`, `:339-438`), for each Packages subkey not starting with an `IGNORABLE` prefix (`common.ts:12-41`):
  * `appid` = key up to the first `_`; `publisherId` = key after the last `_`.
  * `executionName` = the part after the last `!` of the first subkey under `...\AppModel\PackageRepository\Packages\<key>`, default `App` (`common.ts:49-50`).
  * `name` = value `DisplayName`. A name starting with `@` is resolved through `HKCR\Local Settings\MrtCache\C:%5CProgram Files%5CWindowsApps%5C<packageId>%5Cresources.pri` (`:300-331`; `common.ts:59-60`). A missing `DisplayName` skips the key.
  * `gamePath`:
    * if the package is found by the `.GamingRoot` scan (below), that path
    * else the `MutableLocation` from `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModel\StateRepository\Cache\Package\Data\<n>`, whose `MutableLink` equals the `PackageRootFolder` (`:248-298`; `common.ts:53-54`)
    * else `PackageRootFolder`
    * a missing `PackageRootFolder` with no scan hit skips the key
  * `manifestData` = the parsed `<gamePath>\appxmanifest.xml`.
* **`.GamingRoot` scan** (`U/xbox/util.ts:20-118`):
  * For each drive in `settings.gameMode.searchPaths`, or `getDriveList` if that is empty, read `<drive>\.GamingRoot`.
  * The file holds the bytes `52 47 42 58 01 00 00 00` ("RGBX", 1), followed by a NUL-terminated UTF-16LE folder path relative to the drive.
  * The path is decoded from char16 offset 4, dropping the trailing NUL. Validity requires an absolute path with at most one `X:\` in it.
  * Walk that folder recursively for `appxmanifest.xml`. The key is `Package.Identity[0].$.Name` and the value is the manifest's directory.
* **Launching:**
  * `explorer.exe shell:appsFolder\<appid>_<publisherId>!<execName>`, spawned with `shell: true`. `execName` comes from `ICustomExecutionInfo.parameters[].appExecName`, else the entry's `executionName` (`:88-115,230-235`).
  * The store app is launched as `shell:appsFolder\Microsoft.GamingApp_8wekyb3d8bbwe!Microsoft.Xbox.App` (`:177-181`).

#### 1.5.6 Registry pseudo-store (`queryArgs.registry`) (`U/storeLookup.ts:76-116`)
* The query `id` has the form `"<HIVE>:<key path>:<value name>"`. It is split with `split(":", 3)`; JavaScript drops any text after a third colon.
* The hive must be one of `HKEY_CLASSES_ROOT`, `HKEY_CURRENT_CONFIG`, `HKEY_CURRENT_USER`, `HKEY_LOCAL_MACHINE` or `HKEY_USERS`.
* The value must be `REG_SZ`.
* Result: `{ appid: <query>, gamePath: <value>, gameStoreId: "registry", name: basename(value), priority: 100 }`. A miss throws `GameEntryNotFound`.
* The resulting discovery's `store` is `"registry"`.

#### 1.5.7 Origin and Uplay (not relevant to Cyberpunk; listed for completeness)
* Origin (`origin`, priority 50): `HKLM\SOFTWARE\WOW6432Node\Origin` value `ClientPath`, plus `.mfst` manifests and `__Installer\installerdata.xml` (`U/OriginStore.ts:14-19,54-57`).
* Uplay (`uplay`, priority 55): `HKLM\SOFTWARE\WOW6432Node\Ubisoft\Launcher` value `InstallDir`; games under `...\Launcher\Installs\<id>` value `InstallDir`, with the name read from an uninstall key (`U/UplayStore.ts:12-17,35-38,132-145`).

#### 1.5.8 How a store launch is chosen
* `StarterInfo.run`: when the game is started and it defines `requiresLauncher`, `requiresLauncher(dirname(exePath), discovery.store)` is called (`U/StarterInfo.ts:129-160`).
* A `{launcher, addInfo}` result routes to `runThroughLauncher`. That calls `getGameStore(launcher).launchGame(addInfo ?? dirname(exePath), api)` (`:413-425`).
* `storeLookup.launchGameStore` launches the store client itself:
  * it checks `isGameStoreInstalled`, or else stats `getGameStorePath`
  * it prefers the store's own `launchGameStore`
  * otherwise it runs the store executable detached, unless the process is already running (`U/storeLookup.ts:188-266`)

#### 1.5.9 Detected-games endpoint (online)
* After scans, `requestDetectedGames` posts `{ instance_id, vortex_version, steam: [appids], gog: [appids], epic: ["<CatalogNamespace>:<CatalogItemId>"] }` (sorted, de-duplicated) to the Nexus v3 API.
* It is skipped when logged out or when the payload is unchanged, unless forced.
* The response becomes `session.gameMode.detectedGames`. Each entry can carry the catalog extension that supports the game (`GM/util/detected_games/detectedGames.ts:41-58,72-87,147-217`).
* This is how a Cyberpunk install can surface as a "detected" tile while only the stub is loaded.
* Tier-0 synthesis applies only when neither the response nor the catalog provides an extension (`GM/util/detected_games/listableDetectedIds.ts:25-30`). The Tier-0 game factory, with `queryModPath ".", requiredFiles [], executable ""` and `queryArgs` built from store ids, is `makeTierZeroGame` at `GM/tiered/tierZero.ts:130-164`, with the `queryArgs` builder at `:76-128`.

---

### 1.6 Game version detection and executable resolution

* **Executable resolution:**
  * `IGame.executable(discoveredPath?)` is called with no argument at registration, giving the cached `IGameStored.executable` (`GM/GameModeManager.ts:587`).
  * It is called with the discovered path during discovery and manual selection (`GM/util/discovery.ts:252,566`; `GM/index.ts:358`).
  * `discovery.executable` is persisted only when the two results differ.
  * At launch the game exe is `join(discovery.path, discovery.executable || stored.executable)` (`U/StarterInfo.ts:517-519`).
  * A tool's exe is `join(toolDir, tool.executable(toolDir))` (`GM/util/discovery.ts:76,575`).
* **`getInstalledVersion(discovery)`** is injected by the `getGame` proxy as `resolveGameVersion(target, discovery)` (`GM/util/getGame.ts:43-44`; `GM/util/getGameVersion.ts:73-84`):
  1. If the raw game object defines its own `getInstalledVersion`, as Tier-0 games do, return that.
  2. `assertDiscovered`: if `discovery.path` is undefined or `game.executable?.(discovery.path)` is falsy, throw `ProcessCanceled("Game is not discovered")` (`:67-71`).
  3. `fromExtension`: `game.getGameVersion(discovery.path, discovery.executable || game.executable())`. A string result is returned. A non-string is warned about and becomes null; a throw is warned about and becomes null (`:17-41`).
  4. `fromExecutable`: stat `join(discovery.path, discovery.executable || game.executable())`, then call `exe-version`'s default `getFileVersion` (`:46-65`).
     * A failed stat or a parse throw yields null.
     * `getFileVersion` returns the `VS_FIXEDFILEINFO` file version as `"a.b.c.d"` from `dwFileVersionMS`/`LS`. It returns `""` when the file has no version resource (`packages/exe-version/src/index.ts:10-14,34`; `peVersion.ts:65-97,173-232`).
  5. The result is `fromExtension ?? fromExecutable ?? "0.0.0"`. **`""` is not nullish, so a missing version resource yields `""`, not `"0.0.0"`.**
* Consumers:
  * `setupGameMode`, which only checks that the call does not fail (`GM/GameModeManager.ts:266,274`)
  * collections (`src/renderer/src/extensions/collections/util/InstallDriver.ts:938`, `.../modToCollection.ts:423`)
  * the profile UI (`PM/index.ts:1081`)
  * `readGameVersions`, which returns both sources separately for telemetry (`GM/util/getGameVersion.ts:88-97`)

---

### 1.7 Mod path (deploy root) and per-mod-type paths, discovery side

* **Default mod path** (type id `""`):
  * `queryModPath(discovery.path)`; falsy becomes `"."`; a relative result goes through `path.resolve(discovery.path, result)` (`GM/util/getGame.ts:28-35`; `GM/GameModeManager.ts:194-198`).
  * For a `() => "."` game such as the Cyberpunk stub, this equals the game root.
* **`getModPaths(gamePath)`** (`GM/util/getGame.ts:18-40`):
  * When the property is *accessed*, the proxy collects every registered mod type with `isSupported(game.id) === true`.
  * For each it calls `getPath(game)`, passing the **raw game object, not `gamePath`**, and keeps the result under `typeId` if it is not `undefined`.
  * The returned function yields `{ ...extTypes, "": defaultModPath }`.
  * Mod-type paths are **not** resolved against the game path. `getPath` must return an absolute path, typically by reading `state.settings.gameMode.discovered[game.id].path` itself, as `modtype-dinput` does (`extensions/modtype-dinput/src/index.ts:55-63,91-94`).
  * Types whose `getPath` returns `undefined`, such as the built-in `collection` type (`src/renderer/src/extensions/collections/index.ts:846-857`), are left out. Deployment also ignores type ids with falsy paths (`MM/index.ts:658`).
  * Deployment targets are looked up as `modPaths[mod.type || ""]` (`MM/eventHandlers.ts:685`; `MM/index.ts:1272`).
* **Registration:**
  * `registerModType(id, priority, isSupported, getPath, test, options?)` appends `{typeId, priority, isSupported, getPath, test, options: options || {}}` to a module-level array. There is no de-duplication (`GM/util/modTypeExtensions.ts:6-40`; hooked up at `GM/index.ts:814`).
  * `getModType(id)` finds the first entry with that id (`:20-22`).
  * `IModType` is defined at `GM/types/IModType.ts:6-13`.
  * `IModTypeOptions` holds `mergeMods`, which overrides the game's value per type, plus `name`, `customDependencyManagement`, `deploymentEssential` and `noConflicts` (`T/IExtensionContext.ts:1082-1097`).
* **Selector:** `modPathsForGame(state, gameId)` returns `getGame(id).getModPaths(discovered[id].path)`, or `undefined` if the game or its path is missing (`MM/selectors.ts:99-113`). Note: mod paths are recomputed from current state each time. The only persisted input is `discovery.path`.
* **The staging folder is not the deploy target.** `getInstallPath(settings.mods.installPath[gameId], gameId)` defaults to `{USERDATA}\{GAME}\mods`; keys are case-insensitive and include `{USERNAME}`. Non-absolute and drive-relative results are resolved under `userData` (`MM/util/getInstallPath.ts:9-42`; `MM/selectors.ts:32-42`). `suggestStagingPath` proposes `{USERDATA}\{game}\mods` when the deploy root is on the same device as `userData`, else `<volume>\<suggestInstallPathDirectory>\{game}` (`GM/util/discovery.ts:739-773`).

---

### 1.8 Behaviour summary the Rust port must reproduce (derived from the code above)

1. Build store snapshots once per scan (Steam, Epic, GOG, then the optional Xbox/Origin/Uplay). All lookups read the snapshots; none scans (1.4.3, 1.5).
2. Per game, `queryArgs` take precedence over `queryPath`. Collect hits in every store listed, keep the hits whose folder exists, and pick the lowest priority. The store already recorded for the game gets priority 0; otherwise the defaults are GOG 15, Steam 40, Epic 60, Xbox 105, and `prefer` overrides (1.4.3).
3. Persist `{path, store, executable-if-differs, timestamp-on-change}`. Never overwrite a `pathSetManually` path. Store inference for a raw path uses `identifyStore` (1.3.3, 1.4.7).
4. Validate `requiredFiles` only at startup cleanup and at activation, never in quick discovery. ENOENT invalidates; other errors such as EPERM count as valid (1.4.6, 1.4.11).
5. For Cyberpunk the deploy root for type `""` is the game directory (stub: `queryModPath "."`; real extension: `queryModPath ""`, which core turns into `"."`). Store ids, required files and the exe path come from the real extension (1.1, 2C.3): Steam `1091500`, GOG `1423049311`, Epic `Ginger`, `bin/x64/Cyberpunk2077.exe`.
6. A stub only maps a game id to an extension download (modId 196). It never takes part in discovery or activation (1.2.3).

### 1.9 Could not be determined from this repo
* (Resolved by cp2077-ext, see 1.1 and 2C.3: store ids, `queryPath`, `requiredFiles`, `executable`, `getGameVersion`, mod types (none). Still not found: `requiresLauncher` (not set), the extension's `info.json` `id`/`name`, and an Epic catalog id beyond the AppName `Ginger`.)
* The catalog entry for modId 196 (its name and `fileId`), and therefore whether the `--game "Game: Cyberpunk 2077"` relaunch argument matches the installed extension (1.2.5).
* How `simple-vdf` (an external npm package, not vendored) unescapes `\\` in `libraryfolders.vdf` paths.
* `winapi-bindings` semantics (an external native module), e.g. how the value name `"(Default)"` is interpreted in Epic's `getGameStorePath`.

---

## 2A. Cyberpunk extension installer framework

### 2A.0 Scope, conventions and sources

- Subject: the installer framework of the Cyberpunk 2077 Vortex extension v0.13.3 (Nexus "site" mod 196). The extension's
  TypeScript was extracted from its source map. Per-type installers (Archive, CET, Redscript, RED4ext, TweakXL, ASI,
  Audioware, AMM, Config INI/JSON/XML, Preset, REDmod) are covered in another section. They are only listed here (2A.1.3),
  and their "allowed in MultiType" helpers are summarised in 2A.3.
- Citations: `cp2077-ext/src/<file>:<line>`. Vortex core citations use `vortex:` for
  `vortex-src/x/Vortex-master/` (for example `vortex:src/renderer/src/extensions/mod_management/InstallManager.ts:1087`).
- Runtime path semantics: Vortex runs on Windows, so every `path` call in the extension is Node's `path.win32`.
  `installers.ts` and `installer.special.deprecated.ts` / `installer.core.ts` force it with `const path = win32`
  (`cp2077-ext/src/installers.ts:175-176`, `cp2077-ext/src/installer.core.ts:19`,
  `cp2077-ext/src/installer.special.deprecated.ts:19`). The other files use the default `path` import, which is
  win32 on Windows. A Rust port must reproduce Node `path.win32` behaviour for `normalize` (folds `/` to `\`,
  resolves `.` and `..`, keeps a trailing separator), `join` (joins with `\` then normalizes; `join()` of nothing is `.`),
  `dirname` (the dirname of a bare file name is `.`), `basename(p, ext)` and `extname` (case is preserved; `extname("a.archive.xl") == ".xl"`).
- Not in the extracted source: the npm library `key-tree` that backs `FileTree` (`cp2077-ext/src/filetree.ts:3`). 2A.2.2 gives the semantics
  the extension's code relies on. The library's own implementation, including the order in which it returns values, is **not found in source**.
- Strings shown in `code` below are the runtime values. Template-literal `\\` in the TypeScript is a single `\` at runtime.

---

### 2A.1 Registration with Vortex and the installer pipeline

#### 2A.1.1 What is registered with Vortex: exactly one installer

The extension calls `registerInstaller` exactly once (`cp2077-ext/src/index.ts:258-268`):

| id (1st arg) | priority | testSupported | install |
|---|---|---|---|
| `V2077 Installer Pipeline` (`InstallerType.Pipeline`, `cp2077-ext/src/installers.types.ts:39`) | `30` (`PRIORITY_FOR_PIPELINE_INSTALLER`, `cp2077-ext/src/installers.ts:178`, `:772-778`) | `wrapTestSupported(vortexExt, vortexApiLib, internalPipelineInstaller)` (`cp2077-ext/src/installers.ts:535-561`) wrapping `testUsingPipelineOfInstallers` (`:708-711`) | `wrapInstall(vortexExt, vortexApiLib, internalPipelineInstaller, fullFeatureSetAvailablePostStartup)` (`:575-696`) wrapping `installUsingPipelineOfInstallers` (`:718-770`) |

- The 28 "real" installers are **not** registered with Vortex. They live in an internal array and are tried in array
  order inside the single Vortex slot at priority 30 (`cp2077-ext/src/installers.ts:224-414`, `:733-748`).
- No `registerModType` call is active. The REDmod mod-type registration is commented out (`cp2077-ext/src/index.ts:401-420`).

#### 2A.1.2 Position relative to Vortex core installers

Vortex keeps installers sorted ascending by priority (`vortex:src/renderer/src/extensions/mod_management/InstallManager.ts:1087-1097`).
It returns the first whose `testSupported` resolves `supported === true`
(`vortex:src/renderer/src/extensions/mod_management/InstallManager.ts:5687-5711`):

| priority | Vortex id | source | relation to V2077 |
|---|---|---|---|
| 0 | `nested_fomod` | `vortex:src/renderer/src/extensions/installer_nested_fomod/index.ts:58-61` | runs **before** V2077 |
| 0 | `site-installer` (supported only when gameId is `site`) | `vortex:src/renderer/src/extensions/extension_manager/index.ts:410-417` | before (never matches cyberpunk2077) |
| 5 | `collection` | `vortex:src/renderer/src/extensions/collections/index.ts:1068-1073` | before |
| 10 | `fomod` (native, XmlScript) | `vortex:src/renderer/src/extensions/installer_fomod_native/index.ts:15-27` | **before** V2077: a CP2077 archive that this FOMOD tester accepts never reaches the extension |
| 20 | `fomod` (IPC; the extension's comment says "Fomod is 20") | `vortex:src/renderer/src/extensions/installer_fomod_ipc/index.ts:23-25`, `cp2077-ext/src/installers.ts:178` | before |
| **30** | **`V2077 Installer Pipeline`** | `cp2077-ext/src/index.ts:258-268` | — |
| 50 | manual (`MANUAL_INSTALLER_PRIORITY`) | `vortex:src/renderer/src/extensions/mod_management/manualInstaller.ts:43`, `vortex:src/renderer/src/extensions/mod_management/index.ts:2387-2390` | after |
| 100 | `fomod` (native "Basic") | `vortex:src/renderer/src/extensions/installer_fomod_native/index.ts:52-64` | after |
| 1000 | `fallback` | `vortex:src/renderer/src/extensions/mod_management/index.ts:2394` | after |

For gameId `cyberpunk2077`, the V2077 test always returns `supported: true` (2A.1.5). So the installers at 50, 100 and 1000
**never run for Cyberpunk mods**. The exception is a forced installer id, which skips `getInstaller`
(`vortex:src/renderer/src/extensions/mod_management/InstallManager.ts:4378-4391`). The source comment says so:
"this does mean that nothing will run after us" (`cp2077-ext/src/installers.ts:698-707`).

If a collection supplies an explicit file list (`extractList`), Vortex uses its own list installer and none of the above
runs (`vortex:src/renderer/src/extensions/mod_management/InstallManager.ts:4366-4368`).

#### 2A.1.3 Internal pipeline: full ordered table

- Priority formula: `priority = PRIORITY_STARTING_NUMBER + index`, where `PRIORITY_STARTING_NUMBER = 30 + 1 = 31`
  (`cp2077-ext/src/installers.ts:178-179`). `addPriorityFrom(start)` concatenates `{priority: start + index, ...installer}`
  (`:202-210`) over the array with `reduce` (`:411-414`).
- These numbers are informational only. The pipeline loop iterates the array in order (`:733`).
- For every entry, `id === type` (both are the `InstallerType` string).
- The last entry must be Fallback, or module load throws `Fallback installer not found in pipeline` (`:416-421`).

| idx | internal prio | id / type string (exact) | testSupported (file:line) | install (file:line) | array entry |
|---|---|---|---|---|---|
| 0 | 31 | `Core CET Installer` | `testForCetCore` installer.core.ts:23 | `installCetCore` installer.core.ts:39 | installers.ts:225-230 |
| 1 | 32 | `Core Redscript Installer` | `testForCoreRedscript` installer.core.redscript.ts:113 | `installCoreRedscript` installer.core.redscript.ts:124 | installers.ts:231-236 |
| 2 | 33 | `Core RED4ext Installer` | `testRed4ExtCore` installer.core.red4ext.ts:82 | `installRed4ExtCore` installer.core.red4ext.ts:226 | installers.ts:237-242 |
| 3 | 34 | `(DEPRECATED - use TweakXL/ArchiveXL) Core CSVMerge Installer` | `testCoreCsvMerge` installer.special.deprecated.ts:25 | `notInstallableMod` installers.ts:188 | installers.ts:243-248 |
| 4 | 35 | `Core WolvenKitCLI Installer` | `testCoreWolvenKitCli` installer.special.deprecated.ts:41 | `notInstallableMod` installers.ts:188 | installers.ts:249-254 |
| 5 | 36 | `Core Audioware Installer` | `testForCoreAudioware` installer.core-audioware.ts:31 | `installCoreAudioware` installer.core-audioware.ts:39 | installers.ts:255-260 |
| 6 | 37 | `Core TweakXL Installer` | `testForCoreTweakXL` installer.core-tweak-xl.ts:31 | `installCoreTweakXL` installer.core-tweak-xl.ts:39 | installers.ts:261-266 |
| 7 | 38 | `Core ArchiveXL Installer` | `testForCoreArchiveXL` installer.core-archive-xl.ts:28 | `installCoreArchiveXL` installer.core-archive-xl.ts:35 | installers.ts:267-272 |
| 8 | 39 | `Core Input Loader Installer (special case of Red4Ext)` | `testForCoreInputLoader` installer.core.inputloader.ts:34 | `installCoreInputLoader` installer.core.inputloader.ts:45 | installers.ts:273-278 |
| 9 | 40 | `Core Mod Settings Installer (special case of Red4Ext)` | `testForCoreModSettings` installer.core.modsettings.ts:33 | `installCoreModSettings` installer.core.modsettings.ts:43 | installers.ts:279-284 |
| 10 | 41 | `CyberCAT Save Editor Installer` | `testForCyberCatCore` installer.core.cybercat.ts:44 | `installCoreCyberCat` installer.core.cybercat.ts:50 | installers.ts:285-290 |
| 11 | 42 | `Core Appearance Menu Mod Installer (special case of CET)` | `testForCoreAmm` installer.core.amm.ts:24 | `installCoreAmm` installer.core.amm.ts:31 | installers.ts:291-296 |
| 12 | 43 | `Core CyberScript Installer` | `testForCoreCyberScript` installer.core.cyberscript.ts:34 | `installCoreCyberScript` installer.core.cyberscript.ts:40 | installers.ts:297-302 |
| 13 | 44 | `ASI Mod Installer` | `testForAsiMod` installer.asi.ts:75 | `installAsiMod` installer.asi.ts:85 | installers.ts:303-308 |
| 14 | 45 | `MultiType Mod Installer` | `testForMultiTypeMod` installer.multitype.ts:79 | `installMultiTypeMod` installer.multitype.ts:123 | installers.ts:309-314 |
| 15 | 46 | `RED4ext Mod Installer` | `testForRed4ExtMod` installer.red4ext.ts:195 | `installRed4ExtMod` installer.red4ext.ts:231 | installers.ts:315-320 |
| 16 | 47 | `REDmod Installer` | `testForREDmod` installer.redmod.ts:739 | `installREDmod` installer.redmod.ts:748 | installers.ts:321-326 |
| 17 | 48 | `AMM Mod Installer` | `testForAmmMod` installer.amm.ts:266 | `installAmmMod` installer.amm.ts:315 | installers.ts:327-332 |
| 18 | 49 | `CET Mod Installer` | `testForCetMod` installer.cet.ts:107 | `installCetMod` installer.cet.ts:126 | installers.ts:333-338 |
| 19 | 50 | `Redscript Mod Installer` | `testForRedscriptMod` installer.redscript.ts:205 | `installRedscriptMod` installer.redscript.ts:218 | installers.ts:339-344 |
| 20 | 51 | `Audioware Mod Installer` | `testForAudiowareMod` installer.audioware.ts:67 | `installAudiowareMod` installer.audioware.ts:75 | installers.ts:345-350 |
| 21 | 52 | `TweakXL Mod Installer` | `testForTweakXLMod` installer.tweak-xl.ts:67 | `installTweakXLMod` installer.tweak-xl.ts:75 | installers.ts:351-356 |
| 22 | 53 | `INI Mod Installer` | `testForIniMod` installer.config.ini-reshade.ts:61 | `installIniMod` installer.config.ini-reshade.ts:107 | installers.ts:365-370 |
| 23 | 54 | `JSON Config Mod Installer` | `testForJsonMod` installer.config.json.ts:137 | `installJsonMod` installer.config.json.ts:156 | installers.ts:379-384 |
| 24 | 55 | `XML Config Mod Installer` | `testForConfigXmlMod` installer.config.xml.ts:162 | `installConfigXmlMod` installer.config.xml.ts:177 | installers.ts:385-390 |
| 25 | 56 | `Character Preset Installer` | `testForPresetMod` installer.preset.ts:217 | `installPresetMod` installer.preset.ts:227 | installers.ts:391-396 |
| 26 | 57 | `Archive + ArchiveXL Mod Installer` | `testForArchiveMod` installer.archive.ts:392 | `installArchiveMod` installer.archive.ts:462 | installers.ts:397-402 |
| 27 | 58 | `Fallback Installer` | `testForFallback` installer.fallback.ts:141 | `installFallback` installer.fallback.ts:149 | installers.ts:403-408 |

(Paths in the table are relative to `cp2077-ext/src/`. The type strings come from `cp2077-ext/src/installers.types.ts:37-80`.)

- Commented out and **not** in the pipeline: TweakDB (`(DEPRECATED - USE TweakXL) TweakDB Mod Installer`, id would have been
  `cp2077-tweakdb-mod`) and LUT (`LUT Mod Installer`, id `cp2077-lut-mod`) (`cp2077-ext/src/installers.ts:357-364`, `:371-378`).
- `InstallerType` values that are never pipeline entries: `V2077 Installer Pipeline`, `(Special) Extra Files Installer`,
  `(Special) REDmod Autoconversion Installer`, `Reshade Mod Installer`, and the test-only marker
  `<NONEXISTING INSTALLER - THIS SHOULD NOT BE SEEN OUTSIDE TESTS>` (`cp2077-ext/src/installers.types.ts:38-41`, `:67`, `:71`, `:79`).
- Helpers: `notSupportedModType` always resolves `{supported:false, requiredFiles:[]}` (`cp2077-ext/src/installers.ts:183-184`). `notInstallableMod` throws
  `Should never get here` (`:188-190`). The two deprecated-tool tests either resolve unsupported or reject, so their
  `install` is never reached.

#### 2A.1.4 Signatures (internal contract)

- Internal test: `(api, fileTree, modInfo?, features?) => Promise<{supported: boolean, requiredFiles: string[]}>`
  (`cp2077-ext/src/installers.types.ts:254-259`). Every installer returns `requiredFiles: []`.
- Internal install: `(api, fileTree, modInfo, features) => Promise<{instructions: VortexInstruction[]}>`
  (`cp2077-ext/src/installers.types.ts:262-267`).
- `Installer = {type, id, testSupported, install}`; `InstallerWithPriority` adds `priority` (`cp2077-ext/src/installers.types.ts:272-281`).
- `api` is `{...vortexExt.api, log: vortexApiLib.log}`, built fresh on every call (`cp2077-ext/src/vortex-wrapper.ts:113-123`;
  used at `cp2077-ext/src/installers.ts:545`, `:591`).

#### 2A.1.5 The pipeline algorithm (exact)

**Vortex `testSupported(files, gameId)`** → `wrapTestSupported` (`cp2077-ext/src/installers.ts:535-561`):
1. If `gameId !== "cyberpunk2077"` (`GAME_ID`, `cp2077-ext/src/index.metadata.ts:3`), resolve `{supported:false, requiredFiles:[]}` (`:547-549`).
2. Log, build `fileTreeFromPaths(files)`, run `unwrapTreeIfNecessary` (2A.2.4) (`:551-554`).
3. Call the pipeline's own test, `testUsingPipelineOfInstallers`, which **always** resolves `{supported:true, requiredFiles:[]}`
   (`:708-711`). The real matching is deferred to install time.

**Vortex `install(files, destinationPath, gameId, progressDelegate, choices?, unattended?, archivePath?, details?)`** →
`wrapInstall`. The returned function declares only the first four parameters (`files`, `destinationDirPath`, `_gameId`,
`_progressDelegate`) (`cp2077-ext/src/installers.ts:584-589`). **`choices`, `unattended`, `archivePath` and `details` are ignored.**
`gameId` is not re-checked. Steps (`:590-695`):

```
1. tree0      = fileTreeFromPaths(files)
   processed  = unwrapTreeIfNecessary(api, tree0)            // 2A.2.4
   tree       = processed.fileTree
2. sourceFileCount = fileCount(tree)                         // file entries only, no "dir\" entries
3. archivePathOnDisk = destinationPath                       // Vortex passes "<staging>\<modId>.installing"
   archivePath = processed unwrapped
       ? path.join(...archivePathOnDisk.split("\\").filter(p => !pathEq(wrapperDir)(p)))   // case-insensitive
       : archivePathOnDisk
4. modInfo = modInfoFromArchiveNameOrSynthetic({relativePath: archivePath, pathOnDisk: archivePathOnDisk})   // 2A.2.5
   modName = modInfo.name
5. result = await installUsingPipelineOfInstallers(api, tree, modInfo, features)   // a rejection aborts the install
6. if result.instructions.length >= sourceFileCount:
       extra = {kind: NoLayout.Optional, instructions: []}
   else:
       extra = extraFilesAllowedInOtherModTypesInstructions(api, modName, tree)   // 2A.2.9
7. all = [...result.instructions, ...extra.instructions]
8. if all.length < sourceFileCount:
       log error "There are fewer instructions than source files, meaning we're missing files. Reverting to Fallback!"
       final = (await installFallback(api, tree, modInfo, features)).instructions   // prompts, see 2A.4
   else:
       final = all
9. final = processed unwrapped ? final.map(i => i.source ? {...i, source: path.join(wrapperDir, i.source)} : i) : final
10. if extra.instructions.length > 0: await showInfoNotification(api, InstallerExtraFilesMoved)   // 2A.7.2
11. resolve {instructions: final}
```
Sources: steps 1-4 `:596-622`, step 5 `:624-629`, step 6 `:631-640`, step 7 `:642-645`, step 8 `:647-679`, step 9 `:681-685` and `:506-523`,
step 10 `:687-691`, step 11 `:693-695`.

**`installUsingPipelineOfInstallers`** (`cp2077-ext/src/installers.ts:718-770`):
```
for candidate in installerPipeline (array order, 2A.1.3):
    r = await candidate.testSupported(api, tree, modInfo, features)   // a rejection propagates and fails the whole install
    if r.supported === true: matched = candidate; break
if no match: reject Error("V2077 Installer Pipeline: no installer matched this mod (this should never happen!)")
return {instructions: (await matched.install(api, tree, modInfo, features)).instructions}
```
Fallback's test is always true, so "no match" cannot happen in practice.

Counting rule to preserve exactly (step 6/8): the comparison is the **number of instruction objects of any type**
(`copy`, `mkdir`, `attribute`; duplicates count) against the **number of files** in the (unwrapped) tree. `mkdir` and
`attribute` instructions inflate the count, and no check is made that every source file is actually covered
(`cp2077-ext/src/installers.ts:631-632`, `:647-648`).

#### 2A.1.6 Unattended / collection-install behaviour

- The extension never reads the `unattended` flag. `wrapInstall` does not declare it (`cp2077-ext/src/installers.ts:584-589`), and no
  other source file references `unattended` (grep over `cp2077-ext/src`: no match).
- No dialog sets a Vortex `default` action. Each action is just `{label}` (`cp2077-ext/src/ui.dialogs.ts:88-91`, `:315`, `:331`, `:366`, `:401`, `:427`, `:448`).
  Vortex's `showDialog` resolves only when a button is clicked (`vortex:src/renderer/src/actions/notifications.ts:208-255`).
- So during a collection install, every question dialog below **still appears and blocks that mod's install** until the
  user answers. That covers fallback, unresolvable layout, protected paths and deprecated core.
- The only state-driven bypass is the dynamic setting `REDmodFallbackInstallAnyways` (2A.6). When it is true, the
  **Fallback** question is skipped and treated as "proceed" (`cp2077-ext/src/ui.dialogs.ts:210-212`). It does **not** bypass the
  unresolvable-layout, protected-path or deprecated-core prompts.
- Core CyberCAT reads `state.settings.automation.enable && state.settings.automation.deploy` to choose a notification over an
  info dialog (`cp2077-ext/src/installer.core.cybercat.ts:84-92`).
- Any extension-side special handling for collections: **not found in source**.

#### 2A.1.7 Failure semantics

- Installers fail with `Promise.reject(new Error(message))`, or in one case with a bare string, `Promise.reject(errorMessage)`, in
  Core Redscript (`cp2077-ext/src/installer.core.redscript.ts:163`). Vortex's `UserCanceled` type is never used, so a user
  cancel reaches Vortex as an ordinary error (for example `cp2077-ext/src/installer.fallback.ts:103-108`).
- Error dialogs shown before a rejection (`showWarningForUnrecoverableStructureError`, `showErrorForDeprecatedModTool`,
  `wolvenKitDesktopFoundErrorDialog`, `showRed4ExtReservedDllErrorDialog`) are not awaited. The rejection happens
  immediately and the dialog stays open (`cp2077-ext/src/ui.dialogs.ts:319-403`).

---

### 2A.2 Shared machinery

#### 2A.2.1 Input file list

Vortex walks the extracted temp dir. Each file is pushed as `path.normalize(relative)`, with backslashes. **Each directory
is also pushed, with a trailing `\`** (`vortex:src/renderer/src/extensions/mod_management/InstallManager.ts:274-289`).
`destinationPath` passed to `install` is `<installPath>\<modId>.installing`
(`vortex:src/renderer/src/extensions/mod_management/InstallManager.ts:1794-1797`, `:4416-4428`).

#### 2A.2.2 FileTree: data model and helper semantics

Data (`cp2077-ext/src/filetree.ts:44-48`, `:193-206`):
- `_originalPaths` holds a copy of **all** input paths, including `dir\` entries, in input order.
- `_insertedPaths` holds only inputs that do **not** end with `\`.
- `_kt` is a `key-tree` with separator `\`. Each file `f` is added under key `path.dirname(f)`. Top-level files therefore
  sit under the key `.`. The `.` node is a child of the root, alongside the top-level directories (comment
  `cp2077-ext/src/filetree.ts:77-78`). Directory nodes exist only as ancestors of files, so empty directories vanish.

Constants: `FILETREE_ROOT = ""` (`cp2077-ext/src/filetree.ts:59`). `FILETREE_TOPLEVEL = path.dirname("This has no directory…") = "."` (`:65-67`).
`Glob.Any = "*"`, `Glob.AnySubdir = "**"` (`:51-54`).

Path normalisers (`cp2077-ext/src/filetree.ts:133-181`):
- `stripTrailingSeparator(p)` removes one trailing `\`.
- `normalizeDir(d)`: `""` → `"."`, otherwise `stripTrailingSeparator(d)`.
- `safeNormalizePath(p) = path.normalize(p).toLocaleLowerCase()`.
- `pathEq(a)(b)`: `safeNormalizePath(a) === safeNormalizePath(b)`. **Case-insensitive.**
- `pathIn(list)(p)`: some `pathEq(p)` matches in `list`. **Case-insensitive.**
- `pathContains(sub)(p)`: substring test on the safe-normalized strings. **Case-insensitive, not segment-aware.**
- `pathStartsWith(prefix)(p)`: string `startsWith` on the safe-normalized strings. **Case-insensitive, not segment-aware.**

The extension relies on three underlying key-tree operations:
- `get(key)` returns the files stored directly at that node, or `[]`.
- `getSub(key)` returns the files at that node and all its descendants. `getSub("")` returns every file.
- `_getNode(key)` returns the node, or `null` when it is missing. `dirInTree` tests `!== null`.

A source comment warns that these three "behave subtly differently wrt. paths" (`cp2077-ext/src/filetree.ts:153-156`). That is why `get` is called with `normalizeDir`
(root becomes `.`) while `getSub` and `_getNode` are called with `stripTrailingSeparator` (root stays `""`).

Public helpers. "dir" arguments may carry a trailing `\`. All key lookups are exact-string (case-sensitive) unless noted:

| helper | semantics | source |
|---|---|---|
| `fileTreeFromPaths(paths)` | build as above | filetree.ts:193-206 |
| `sourcePaths(t)` | copy of `_originalPaths`, **including `dir\` entries** when the tree came from Vortex's list | filetree.ts:215 |
| `fileCount(t)` | `_insertedPaths.length` (files only) | filetree.ts:221 |
| `subdirNamesIn(dir, t)` | names of the immediate child nodes of `stripTrailingSeparator(dir)`, excluding `.`; `[]` if the node is missing or has no children. For `""` these are the top-level directory names | filetree.ts:229-237 |
| `subdirsIn(dir, t, pred=alwaysTrue)` | `path.join(dir, name)` for each name above, filtered by `pred` | filetree.ts:246-251 |
| `dirInTree(dir, t)` | node for `stripTrailingSeparator(dir)` exists, meaning at least one file is at or below it | filetree.ts:259-260 |
| `pathInTree(p, t)` | if `p` ends with `\`: `dirInTree(p)`. Otherwise `get(stripTrailingSeparator(dirname(p))).includes(p)`, an **exact, case-sensitive** JS string match | filetree.ts:268-272 |
| `filesIn(dir, pred\|Glob.Any, t)` | files **directly** in `normalizeDir(dir)`; `""` gives the top-level files | filetree.ts:283-290 |
| `filesUnder(dir, pred\|Glob.Any, t)` | files at or below `stripTrailingSeparator(dir)`, recursive; `""` gives all files | filetree.ts:299-306 |
| `dirWithSomeIn(dir, pred, t)` | `filesIn(...).some(pred)`. **Quirk:** with `Glob.Any` it returns the array itself, which is truthy even when empty. No caller in src passes `Glob.Any` | filetree.ts:315-322 |
| `dirWithSomeUnder(dir, pred, t)` | `filesUnder(...).some(pred)`, with the same `Glob.Any` quirk | filetree.ts:331-338 |
| `findAllFiles(pred, t)` | every file anywhere matching `pred`, collected post-order (children first, then own values) from the root | filetree.ts:99-106, 346-347 |
| `findAllSubdirsWithSome(dir, pred, t)` | for each child of `dir`'s node, recursively, every directory node that **directly** holds a matching file, returned as `path.join(...node.fullPath)` in post-order. If `dir` is `""`, the children **include the `.` node**, so a match among top-level files yields `"."`. If `dir`'s node is `.`, its siblings are used | filetree.ts:84-97, 115-130, 356-362 |
| `findTopmostSubdirsWithSome(dir, pred, t)` | the same, but stops descending once a node matches, giving the topmost matching dirs | filetree.ts:371-377 |
| `findDirectSubdirsWithSome(dir, pred, t)` | `subdirsIn(dir)` filtered to those whose **direct** files contain a `pred` match | filetree.ts:386-391 |
| `subtreeFrom(dir, t)` | `filesUnder(dir)`, each with its **first** path segment removed (`path.join(...split("\\").slice(1))`), rebuilt as a new tree. `_originalPaths` of the result contains files only. It is only correct for a single-segment `dir` | filetree.ts:401-406 |
| `prunedTreeFrom(matchToPrune, t)` | a new tree of all files for which `matchToPrune(file)` is false | filetree.ts:410-418 |

The order of values from `getSub` and `get` is decided by key-tree: **not found in source**. It only matters when two copy
instructions share a destination.

#### 2A.2.3 Case-sensitivity matrix (preserve exactly)

| check | sensitivity | source |
|---|---|---|
| All tree lookups (`filesIn`, `filesUnder`, `subdirNamesIn`, `dirInTree`, `pathInTree`) | case-**sensitive** (exact keys / exact `includes`) | filetree.ts:229-306 |
| `sourcePaths(t).includes(X)` (core CET, CSVMerge, WolvenKit CLI) | case-sensitive | installer.core.ts:30-31; installer.special.deprecated.ts:29, 54 |
| WolvenKit Desktop prefix | case-**insensitive** (`toLowerCase().startsWith("wolvenkit desktop")`) | installer.special.deprecated.ts:48 |
| Giftwrap: wrapper subdir names vs `KNOWN_TOPLEVEL_DIRS` | case-**insensitive** (`pathIn`) | installers.ts:437-440 |
| Extra files: known-toplevel prune (`isKnownToplevelDir`) | case-sensitive (`Array.includes` on first segment) | installers.layouts.ts:25-26 |
| Extra files: extension list | case-sensitive (`includes(path.extname)`) | installer.special.extrafiles.ts:29-30 |
| Re-wrap / modInfo: wrapper dir removal from the staging path | case-insensitive (`pathEq`) | installers.ts:606-609 |
| Every core identifier (`pathInTree` of a fixed path) | case-sensitive | see 2A.5 |

#### 2A.2.4 "Giftwrapped" mods: single wrapper folder

Layout name: `GiftwrapLayout.ExtraToplevelDir` (`cp2077-ext/src/installers.layouts.ts:62-66`).

Detection, `detectGiftwrapLayout(tree)` (`cp2077-ext/src/installers.ts:428-447`):
1. `toplevelDirs = subdirsIn("", tree)`, i.e. top-level **directories** only. Top-level files and the `.` node are ignored.
2. If `toplevelDirs.length !== 1`, the mod is not giftwrapped.
3. Otherwise `W = toplevelDirs[0]`. The mod is giftwrapped iff at least one name in `subdirNamesIn(W)` is case-insensitively equal to a
   member of `KNOWN_TOPLEVEL_DIRS = ["archive","bin","engine","r6","red4ext","mods"]` (`cp2077-ext/src/installers.layouts.ts:23`).

Unwrap, `unwrapTreeIfNecessary` (`cp2077-ext/src/installers.ts:472-504`):
- `wrapperDir = subdirNamesIn("", tree)[0]`. This is computed even when not giftwrapped, but then it is unused.
- If giftwrapped, the tree used by every installer is `subtreeFrom(W, tree)` (`transform = Unwrapped`). The log lines are
  `Mod was giftwrapped, unwrapped it for install.` and `Using unwrapped filetree: `. Otherwise the original tree is used unchanged.
- Only **one** level is ever unwrapped. A known top-level directory is unwrapped too if it happens to contain a
  known name as a child, for example `r6\r6\…` or `mods\bin\…`; the rule makes no exception for that.
- **Files at the top level next to the single wrapper folder are dropped silently.** They are not in the subtree, so they are
  not counted, not installed and not reported (consequence of steps 1 and 3 above plus `subtreeFrom`).

Re-wrap (`cp2077-ext/src/installers.ts:506-523`): after all instructions are final, every instruction with a truthy `source`
gets `source = path.join(W, source)`. Destinations are untouched, so they are relative to the unwrapped root. `mkdir`
and `attribute` instructions have no `source` and are left as is.

Test side: `wrapTestSupported` also unwraps (`cp2077-ext/src/installers.ts:554`). The internal tests run during install on the
unwrapped tree (`:596-597`).

#### 2A.2.5 ModInfo derivation (mod name used by installers)

`modInfoFromArchivePath({relativePath, pathOnDisk})` (`cp2077-ext/src/installers.shared.ts:170-205`):
- `stagingDirPrefix = path.dirname(relativePath)`.
- `cleanedArchiveName = path.basename(relativePath, ".installing")`.
- Try `NexusFilenameParser` (`cp2077-ext/src/installers.shared.ts:155-157`):
  `^(?<name>.+?) (?<id>\d+) (?<major>[^.\s]+)(?:\.(?<minor>[^.\s]+)(?:\.(?<patch>\S+))?)? (?<createTime>\d{4}-\d{2}-\d{2}T\d{2}-\d{2}Z) [A-Za-z0-9]+(?<copy>\.\d+|\(\d+\))?(?:\+(?<variant>.+))?$`
- If that fails, try `LegacyNexusFilenameParser` (`:160-162`):
  `^(?<name>.+?)-(?<id>\d+)-(?<major>\w+)(?:-(?<minor>\w+)(?:-(?<patch>\w+))?)?-(?<createTime>\d+)(?<copy>\.\d+|\(\d+\))?(?:\+(?<variant>.+))?$`
- On a match: `{name, id, version:{major,minor,patch}, createTime, stagingDirPrefix, installingDir, copy, variant}`.
  `createTime` for the new format is `YYYY-MM-DDTHH-MMZ`. It is converted by replacing `T(\d{2})-(\d{2})Z$` with `T$1:$2:00Z`, then
  parsed as a Date and turned into seconds (`:164-167`, `:197`). The legacy format uses the number as given.
- On no match, a synthetic ModInfo (`:136-147`, `:180-182`):
  - `name = id = cleanedArchiveName + " (V2077)"` (`V2077_GENERATED_MOD_NAME_TAG`, `cp2077-ext/src/index.metadata.ts:23`).
  - version `0.0.1-V2077` (major `0`, minor `0`, patch `1`, prerelease `V2077`, `cp2077-ext/src/index.metadata.ts:24`).
  - `createTime = now`.
- `makeModInfo` sets `version.v = major[.minor][.patch][-prerelease][+build]`, with each part included only if truthy. `createTime` becomes
  `new Date(parseInt(seconds)*1000)`. `stagingDirPrefix` and both `installingDir` paths go through `normalizeDir`
  (`cp2077-ext/src/installers.shared.ts:118-133`).
- `modInfoFromArchiveNameOrSynthetic` returns either branch (`:208-212`).
- In the framework, `modInfo.name` is used for the extra-files folder name (2A.2.9) and, in MultiType, for the RED4ext-basedir and
  Redscript-basedir target folder names (2A.3).

#### 2A.2.6 Layout results and combinators

Result tags (`cp2077-ext/src/installers.layouts.ts:1155-1224`):
- `Instructions = {kind: Layout, instructions: VortexInstruction[]}`. `Layout` is the union of all layout enums plus
  `NoLayout.Optional = "it's a valid result that nothing was found"`.
- `NoInstructions.NoMatch = "attempted layout didn't match"`.
- `InvalidLayout.Conflict = "can't determine what the intended layout is, conflicting files"`.
- `NotAllowed.CanceledByUser = "user didn't permit using these instructions when prompted"`.
- `MaybeInstructions = Instructions | NoMatch | Conflict`. `PromptedOptionalInstructions = Instructions | CanceledByUser`.
- A layout function has the shape `(api, modName, fileTree) -> MaybeInstructions`. An async variant takes `sourceDirPathForMod` as well.

Combinators (`cp2077-ext/src/installers.shared.ts:287-359`):
- `useFirstMatchingLayoutForInstructions(api, modName, tree, layouts)` keeps trying layouts **only while the result is
  `NoMatch`**. A layout returning **`Conflict` stops the search** and `Conflict` is returned (`:294-297`).
- `useFirstMatchingLayoutForInstructionsAsync(...)`: same idea, awaited sequentially. It returns the first non-`NoMatch`, which includes `Conflict`
  (`:300-319`).
- `useAllMatchingLayouts(api, modName, tree, layouts)` evaluates **every** layout and keeps the results that have a `kind`. `NoMatch` and
  `Conflict` are dropped (`:321-337`).
- `promptBeforeContinuingWithProtectedInstructions(api, installerType, protectedPaths, instrs)`:
  - `affected` = the destinations of `instrs` that appear in `protectedPaths` (exact `includes`).
  - It **always** shows the "Mod Contains Protected Paths" question (2A.7.1-C), even if `affected` is empty.
  - Cancel returns `NotAllowed.CanceledByUser`. Any other choice returns `instrs` unchanged. "Proceed and remember" persists nothing here
    (`:339-359`).

#### 2A.2.7 Instruction building

Only three Vortex instruction types are ever produced (grep of `type: \`` in src):

| builder | output | source |
|---|---|---|
| `instructionsForSourceToDestPairs(pairs)` | drops pairs whose `src` ends with `\` (directory entries); emits `{type:"copy", source: src, destination: dst}` for the rest; **no de-duplication** | installers.shared.ts:242-262 |
| `instructionsForSameSourceAndDestPaths(files)` | the above with `[f, f]` | installers.shared.ts:264-266 |
| `instructionsToGenerateDirs(dirs)` | `{type:"mkdir", destination: dir}` | installers.shared.ts:268-277 |
| `instructionToGenerateMetadataAttribute(attr)` | `{type:"attribute", key: attr.key, value: attr.value}`, where `value = {data: T}` | installers.shared.ts:279-285 |
| `fileToInstruction(fileMove)` | `{type:"copy", source: originalRelativePath, destination: relativePath}` | installers.shared.ts:85-89 |

- `copy.source` is relative to the extracted archive root. After re-wrap (2A.2.4) it includes the wrapper folder.
- `copy.destination` and `mkdir.destination` are relative to the mod's staging folder. The game registers `queryModPath: () => ""`, so
  that equals the **game root** at deploy time (`cp2077-ext/src/index.ts:234`).

Path mappers (`cp2077-ext/src/installers.shared.ts:219-235`):
- `toSamePath(f) = [f, f]`.
- `toDirInPath(prefix, dir)(f) = [f, path.join(prefix, dir, basename(f))]`.
- `moveFromTo(from, to)(f)`:
  - if `from === ""`: `[f, path.join(to, f)]`.
  - else `[f, path.normalize(f).replace(path.normalize(from), path.normalize(to))]`. This is JS `String.replace` with a string
    pattern: it replaces the **first occurrence anywhere**, case-sensitive and not anchored.
- `fileMove(to, file)` → `relativePath = path.join(to, basename(file.relativePath))` (`:78-83`).

#### 2A.2.8 Mod types and attributes

- No `setmodtype` instruction is ever emitted. No mod type is registered; the registration is commented out (`cp2077-ext/src/index.ts:401-420`).
  Every Cyberpunk mod therefore keeps whatever mod type Vortex core determines from its own registered types.
- REDmods are marked with attribute instructions instead:
  - `{type:"attribute", key:"V2077_mod_attr_mod_type", value:{data:"V2077_REDmod"}}`
    (`REDMOD_MODTYPE_ATTRIBUTE`, `cp2077-ext/src/installers.layouts.ts:840-841`; `cp2077-ext/src/installers.types.ts:111-130`;
    emitted at `cp2077-ext/src/installer.redmod.ts:605-606`).
  - plus `V2077_mod_attr_redmod_info_array` (`cp2077-ext/src/installer.redmod.ts:582-599`). The REDmod section covers these.
- Attribute keys (`cp2077-ext/src/installers.types.ts:111-116`): `V2077_mod_attr_mod_type`, `V2077_mod_attr_redmod_info`,
  `V2077_mod_attr_redmod_info_array`, `V2077_mod_attr_archive_conversion`.

#### 2A.2.9 Extra files (readmes, images): special "installer"

Only invoked from `wrapInstall` step 6, when the chosen installer returned fewer instructions than there are files
(`cp2077-ext/src/installers.ts:634-640`). Logic (`cp2077-ext/src/installer.special.extrafiles.ts:29-97`):
1. Build `pruned = prunedTreeFrom(isKnownToplevelDir, tree)`. This removes every file whose **first path segment** is exactly
   (case-sensitive) one of `archive`, `bin`, `engine`, `r6`, `red4ext`, `mods` (`cp2077-ext/src/installers.layouts.ts:23-26`).
2. Collect `extra = filesUnder("", f => ALLOWED.includes(path.extname(f)), pruned)`, where `ALLOWED` is, in order:
   `.md .txt .pdf .png .jpg .webp .gif .svg .odt .rtf .doc` (case-sensitive; `cp2077-ext/src/installers.layouts.ts:29-41`). This includes
   top-level files and files in any non-reserved subdirectory.
3. If `extra` is empty, return `{kind: NoLayout.Optional, instructions: []}` and log
   `(Special) Extra Files Installer: No valid extra files (this is ok)`.
4. Otherwise `destDir = path.normalize(".\\" + "V2077\\mod-extra-files\\" + "\\" + modName)`, which is `V2077\mod-extra-files\<modName>`.
   Each file maps to `path.join(destDir, f)`. The **relative sub-path is kept**, for example `docs\a.png` becomes
   `V2077\mod-extra-files\<modName>\docs\a.png` (`moveFromTo("", destDir)`). The kind is `ExtraFilesLayout.Toplevel`.
5. These instructions are added for **all** matching files, even ones the main installer already copied.
6. If at least one extra instruction was produced, then after success (`cp2077-ext/src/installers.ts:689-691`) the notification
   `V2077-notify-info-installer-extrafilesmoved` is sent (2A.7.2). This happens **even if step 8 then replaced everything with Fallback output**.

#### 2A.2.10 Path constants (`installers.layouts.ts`), all of them, runtime values

| constant | value | line |
|---|---|---|
| `KNOWN_TOPLEVEL_DIRS` | `["archive","bin","engine","r6","red4ext","mods"]` | 23 |
| `MODS_EXTRA_FILETYPES_ALLOWED_IN_ANY_MOD` | `[".md",".txt",".pdf",".png",".jpg",".webp",".gif",".svg",".odt",".rtf",".doc"]` | 29-41 |
| `MODS_EXTRA_FILETYPES_AS_STRING` (private, description only) | `*..md, *..txt, *..pdf, *..png, *..jpg, *..webp, *..gif, *..svg, *..odt, *..rtf, *..doc` (double dot: a quirk) | 43-45 |
| `MODS_EXTRA_BASEDIR` | `V2077\mod-extra-files\` | 47-49 |
| `ARCHIVE_MOD_FILE_EXTENSION` | `.archive` | 95 |
| `ARCHIVE_MOD_XL_EXTENSION` | `.xl` | 96 |
| `ARCHIVE_MOD_EXTENSIONS` | `[".archive", ".xl"]` | 97-100 |
| `ARCHIVE_MOD_CANONICAL_PREFIX` | `archive\pc\mod\` | 102 |
| `ARCHIVE_MOD_TRADITIONAL_WRONG_PREFIX` | `archive\pc\patch\` | 103 |
| `REDSCRIPT_CORE_FILES` = `REDSCRIPT_CORE_REQUIRED_FILES` | `engine\config\base\scripts.ini`, `engine\tools\scc.exe`, `r6\config\cybercmd\scc.toml` | 126-131 |
| `DEPRECATED_REDSCRIPT_CORE_FILES` = `..._REQUIRED_FILES` | `engine\config\base\scripts.ini`, `engine\tools\scc.exe`, `r6\scripts\redscript.toml` | 133-138 |
| `CYBERPUNK_CACHE_PATH` | `r6\cache` | 170 |
| `INPUT_LOADER_CORE_IDENTIFIER` | `red4ext\plugins\input_loader\input_loader.dll` | 174-175 |
| `MOD_SETTINGS_CORE_IDENTIFIER` | `red4ext\plugins\mod_settings\mod_settings.dll` | 194-195 |
| `TWEAK_XL_CORE_IDENTIFIER` | `red4ext\plugins\TweakXL\TweakXL.dll` | 215-216 |
| `TWEAK_XL_MOD_CANONICAL_PATH_PREFIX` | `r6\tweaks\` | 233 |
| `TWEAK_XL_MOD_CANONICAL_EXTENSIONS` | `[".yaml", ".yml"]` | 234 |
| `AUDIOWARE_CORE_IDENTIFIER` | `red4ext\plugins\audioware\audioware.dll` | 259-260 |
| `AUDIOWARE_MOD_CANONICAL_PATH_PREFIX` | `r6\audioware\` | 276 |
| `AUDIOWARE_MOD_CANONICAL_EXTENSIONS` | `[".yaml",".yml",".wav",".ogg",".mp3",".flac"]` | 277 |
| `ARCHIVE_XL_CORE_IDENTIFIER` | `red4ext\plugins\ArchiveXL\ArchiveXL.dll` | 312-313 |
| `CONFIG_XML_MOD_BASEDIR` | `r6\config\` | 338 |
| `CONFIG_XML_MOD_MERGEABLE_BASEDIR` | `r6\input\` | 339 |
| `CONFIG_XML_MOD_EXTENSION` | `.xml` | 341 |
| `CONFIG_XML_MOD_PROTECTED_FILES` | `r6\config\inputContexts.xml`, `r6\config\inputDeadzones.xml`, `r6\config\inputUserMappings.xml`, `r6\config\uiInputActions.xml` | 343-348 |
| `CONFIG_XML_MOD_PROTECTED_FILENAMES` | basenames of the above | 350-352 |
| `CONFIG_JSON_MOD_EXTENSION` | `.json` | 368 |
| `CONFIG_JSON_MOD_ENGINE_BASEDIR` | `engine\config\` | 370 |
| `CONFIG_JSON_MOD_BASEDIR` | `r6\config\` | 371 |
| `CONFIG_JSON_MOD_BASEDIR_SETTINGS` | `r6\config\settings\` | 372 |
| `CONFIG_JSON_MOD_BASEDIR_PLATFORM` | `r6\config\settings\platform\pc\` | 373-375 |
| `CONFIG_JSON_MOD_KNOWN_FILES` = `CONFIG_JSON_MOD_FIXABLE_FILENAMES_TO_PATHS` | `{"giweights.json": "engine\config\giweights.json", "bumpersSettings.json": "r6\config\bumpersSettings.json"}` | 377-382 |
| `CONFIG_JSON_MOD_UNFIXABLE_FILENAMES` | `["options.json"]` | 383 |
| `CONFIG_JSON_MOD_PROTECTED_DIRS` | `engine\config\`, `r6\config\`, `r6\config\settings\`, `r6\config\settings\platform\pc\` | 385-390 |
| `CONFIG_JSON_MOD_PROTECTED_FILES` | `engine\config\giweights.json`, `r6\config\bumpersSettings.json`, `r6\config\settings\options.json`, `r6\config\settings\platform\pc\options.json` | 392-396 |
| `CONFIG_JSON_MOD_PROTECTED_FILENAMES` | `giweights.json`, `bumpersSettings.json`, `options.json`, `options.json` | 398-400 |
| `CONFIG_INI_MOD_BASEDIR` | `engine\config\platform\pc` | 404 |
| `CONFIG_INI_MOD_EXTENSION` | `.ini` | 405 |
| `CONFIG_RESHADE_MOD_BASEDIR` | `bin\x64` | 407 |
| `CONFIG_RESHADE_MOD_SHADER_DIRNAME` | `reshade-shaders` | 408 |
| `CONFIG_RESHADE_MOD_SHADER_BASEDIR` | `bin\x64\reshade-shaders` | 409-412 |
| `CET_GLOBAL_INI` | `bin\x64\global.ini` | 429 |
| `CET_MOD_CANONICAL_INIT_FILE` | `init.lua` | 430 |
| `CET_MOD_CANONICAL_PATH_PREFIX` | `bin\x64\plugins\cyber_engine_tweaks\mods` (no trailing `\`) | 431-433 |
| `CYBERSCRIPT_CORE_BASEDIR` | `bin\x64\plugins` | 450 |
| `CYBERSCRIPT_CORE_CETBASEDIR` | `bin\x64\plugins\cyber_engine_tweaks\mods\quest_mod` | 451-453 |
| `CYBERSCRIPT_CORE_CPSTYLING_PLUGINDIR` | `bin\x64\plugins\cyber_engine_tweaks\mods\CPStyling` | 454-456 |
| `CYBERSCRIPT_CORE_ASI` | `bin\x64\plugins\ImmersiveRoleplayFramework.asi` | 458-460 |
| `CYBERSCRIPT_CORE_REQUIRED_FILES` | `bin\x64\plugins\ImmersiveRoleplayFramework.asi`, `bin\x64\plugins\cyber_engine_tweaks\mods\quest_mod\init.lua` | 462-465 |
| `RED4EXT_CORE_BASEDIR` | `red4ext\` | 502 |
| `RED4EXT_CORE_ONE_NINE_HOOK_DLL` | `bin\x64\winmm.dll` | 504-506 |
| `RED4EXT_CORE_ONE_SEVEN_HOOK_DLL` | `bin\x64\d3d11.dll` | 508-510 |
| `DEPRECATED_RED4EXT_CORE_HOOK_DLL` | `bin\x64\powrprof.dll` | 512-514 |
| `RED4EXT_PLUGIN_BASEDIR` | `red4ext\plugins` | 516 |
| `CORE_RED4EXT_GENERATED_DIRS` | `["red4ext\plugins"]` | 517 |
| `RED4EXT_BASE_FILES` (private) | `red4ext\LICENSE.txt`, `red4ext\THIRD_PARTY_LICENSES.txt`, `red4ext\RED4ext.dll` | 518-522 |
| `RED4EXT_CORE_ONE_NINE_REQUIRED_FILES` | `bin\x64\winmm.dll` + the 3 base files | 524-527 |
| `RED4EXT_CORE_ONE_SEVEN_REQUIRED_FILES` | `bin\x64\d3d11.dll` + the 3 base files | 529-532 |
| `DEPRECATED_RED4EXT_CORE_REQUIRED_FILES` | `bin\x64\powrprof.dll`, `red4ext\LICENSE.txt`, `red4ext\RED4ext.dll` | 534-538 |
| `AMM_BASEDIR_PATH` = `AMM_MOD_BASEDIR_PATH` | `bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod` | 546-549, 591 |
| `AMM_CORE_PLACEHOLDER_FILENAME` | `vortex_needs_this.txt` | 551 |
| `AMM_CORE_IDENTIFIER` | `bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\init.lua` | 589 |
| `AMM_MOD_COLLAB_LUA_EXTENSION` / `AMM_MOD_USERMOD_JSON_EXTENSION` | `.lua` / `.json` | 623-624 |
| `AMM_MOD_CUSTOMS_DIRNAME` / `AMM_MOD_USERMOD_DIRNAME` | `Collabs` / `User` | 626-627 |
| `AMM_MOD_CUSTOMS_CANON_DIR` | `<AMM_BASEDIR_PATH>\Collabs` | 629-632 |
| `AMM_MOD_USERMOD_CANON_DIR` | `<AMM_BASEDIR_PATH>\User` | 633-636 |
| `AMM_MOD_CUSTOM_APPEARANCES_CANON_DIR` | `<AMM_BASEDIR_PATH>\Collabs\Custom Appearances` | 638-640 |
| `AMM_MOD_CUSTOM_ENTITIES_CANON_DIR` | `<AMM_BASEDIR_PATH>\Collabs\Custom Entities` | 649-651 |
| `AMM_MOD_CUSTOM_POSES_CANON_DIR` | `<AMM_BASEDIR_PATH>\Collabs\Custom Poses` | 659-661 |
| `AMM_MOD_CUSTOM_PROPS_CANON_DIR` | `<AMM_BASEDIR_PATH>\Collabs\Custom Props` | 670-672 |
| `AMM_MOD_DECOR_CANON_DIR` | `<AMM_BASEDIR_PATH>\User\Decor` | 680 |
| `AMM_MOD_LOCATIONS_CANON_DIR` | `<AMM_BASEDIR_PATH>\User\Locations` | 684-686 |
| `AMM_MOD_SCRIPTS_CANON_DIR` | `<AMM_BASEDIR_PATH>\User\Scripts` | 690-692 |
| `AMM_MOD_THEMES_CANON_DIR` | `<AMM_BASEDIR_PATH>\User\Themes` | 696 |
| AMM content matchers | appearances `[/modder\s*=/, /unique_identifier\s*=/, /entity_id\s*=/, /appearances\s*=/]`; entities `[/modder\s*=/, /unique_identifier\s*=/, /entity_info\s*=/]`; poses `[/modder\s*=/, /category\s*=/, /entity_path\s*=/, /anims\s*=/]`; props `[/modder\s*=/, /unique_identifier\s*=/, /props\s*=/]`; decor keys `[name, props, lights]`; location keys `[x, y, z]`; script keys `[title, actors]`; theme keys `[Text, Border]` | 642-698 |
| `REDS_MOD_CANONICAL_EXTENSION` | `.reds` | 726 |
| `REDS_MOD_CONFIG_EXTENSIONS` | `[".toml"]` | 727 |
| `REDS_MOD_CANONICAL_PATH_PREFIX` | `r6\scripts` | 728 |
| `REDS_MOD_CANONICAL_HINTS_PATH_PREFIX` | `r6\config\redsUserHints` | 729 |
| `REDS_MOD_CANONICAL_STORAGES_PATH_PREFIX` | `r6\storages` | 730 |
| `RED4EXT_MOD_CANONICAL_EXTENSION` | `.dll` | 743 |
| `RED4EXT_MOD_CANONICAL_BASEDIR` | `red4ext\plugins\` | 744 |
| `RED4EXT_CORE_RED4EXT_DLL` | `red4ext\RED4ext.dll` | 746 |
| `RED4EXT_KNOWN_NONOVERRIDABLE_DLLS` | `clrcompression.dll`, `clrjit.dll`, `coreclr.dll`, `D3DCompiler_47_cor3.dll`, `mscordaccore.dll`, `PenImc_cor3.dll`, `PresentationNative_cor3.dll`, `vcruntime140_cor3.dll`, `wpfgfx_cor3.dll` | 748-758 |
| `RED4EXT_KNOWN_NONOVERRIDABLE_DLL_DIRS` | `["bin\x64\"]` | 760 |
| `REDMOD_BASEDIR` | `mods` | 811 |
| `REDMOD_ARCHIVES_DIRNAME` / valid ext | `archives` / `[".archive",".xl"]` | 813-814 |
| `REDMOD_CUSTOMSOUNDS_DIRNAME` / valid ext | `customSounds` / `[".wav"]` | 815-816 |
| `REDMOD_SCRIPTS_DIRNAME` / valid ext | `scripts` / `[".script",".ws"]` | 817-818 |
| `REDMOD_TWEAKS_DIRNAME` / valid ext | `tweaks` / `[".tweak"]` | 819-820 |
| `REDMOD_SCRIPTS_VALID_SUBDIR_NAMES` | `core, cyberpunk, exec, samples, tests` | 823 |
| `REDMOD_TWEAKS_VALID_SUBDIRS` | `base\gameplay\static_data`, `ep1\gameplay\static_data` | 824 |
| `REDMOD_SUBTYPE_DIRNAMES` | `archives, customSounds, scripts, tweaks` | 826-831 |
| `REDMOD_SCRIPTS_MODDED_DIR` | `r6\cache\modded` | 833 |
| `REDMOD_INFO_FILENAME` | `info.json` | 835 |
| `REDMOD_AUTOCONVERTED_NAME_TAG` / `..._VERSION_TAG` | `(V2077 Autoconverted)` / `V2077RED` | 837-838 |
| `REDMOD_MODTYPE` | `REDmod` | 840 |
| `REDMOD_MODTYPE_ATTRIBUTE` | `{key:"V2077_mod_attr_mod_type", value:{data:"V2077_REDmod"}}` | 841 |
| `ASI_MOD_EXT` | `.asi` | 847 |
| `ASI_MOD_PATH` | `bin\x64\plugins` | 848 |
| `CYBERCAT_CORE_BASEDIR` | `CyberCAT` | 852 |
| `CYBERCAT_CORE_REQUIRED_FILES` | `CP2077SaveEditor.exe`, `D3DCompiler_47_cor3.dll`, `e_sqlite3.dll`, `kraken.dll`, `PenImc_cor3.dll`, `PresentationNative_cor3.dll`, `vcruntime140_cor3.dll`, `wpfgfx_cor3.dll` (all top-level) | 853-862 |
| `PRESET_MOD_UNLOCKER_MAGIC_HASH_FOR_BOOBIES` (private) | `14444638123505366956` | 884 |
| `PRESET_MOD_EXTENSION` | `.preset` | 886 |
| `PRESET_MOD_CYBERCAT_BASEDIR` | `V2077\presets\cybercat\` | 888-890 |
| `PRESET_MOD_CYBERCAT_REQUIRED_KEYS` | `DataExists, Unknown1, UnknownFirstBytes, FirstSection, SecondSection, ThirdSection, StringTriples` | 916-924 |
| `PRESET_MOD_UNLOCKER_BASEDIR` | `bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceChangeUnlocker\character-presets` | 926-928 |
| `PRESET_MOD_UNLOCKER_FEMDIR` / `..._MASCDIR` | `<UNLOCKER_BASEDIR>\female` / `<UNLOCKER_BASEDIR>\male` | 930-934 |
| `PRESET_MOD_UNLOCKER_REQUIRED_MATCHES_FEM_MUST_MATCH_FIRST` | `[/LocKey#14444638123505366956:\d+/]` | 936-938 |
| `PRESET_MOD_UNLOCKER_REQUIRED_MATCHES_MASC` | `[/LocKey#\d+:\d+/]` | 940 |

Other framework constants:
- From `cp2077-ext/src/index.metadata.ts:3-28`:
  - `GAME_ID = "cyberpunk2077"`, `EXTENSION_NAME_NEXUS = "Cyberpunk 2077 Vortex Support"`, `EXTENSION_NAME_VORTEX = "Cyberpunk 2077"`.
  - `EXTENSION_NAME_INTERNAL = "V2077"`, `EXTENSION_URL_NEXUS = "https://www.nexusmods.com/site/mods/196"`.
  - `EXTENSION_URL_GITHUB = "https://github.com/Nexus-Mods/game-cyberpunk2077"`, `V2077_DIR = "V2077"`.
  - `V2077_GENERATED_MOD_NAME_TAG = " (V2077)"`, `V2077_GENERATED_MOD_VERSION_PRERELEASE = "V2077"`, `VORTEX_STORE_PATHS.settings = ["settings","v2077"]`.
- From `cp2077-ext/src/installer.core.ts:21`: `CET_CORE_IDENTIFIERS = ["bin\x64\plugins\cyber_engine_tweaks.asi"]`.
- From `cp2077-ext/src/installer.special.deprecated.ts:21-23`: `CSVMERGE_UNIQUE_FILE = "csvmerge\CSVMerge.cmd"`, `WOLVENKIT_UNIQUE_FILE = "WolvenKit CLI\WolvenKit.CLI.exe"`.

#### 2A.2.11 Layout enum runtime strings used inside framework dialogs

These are inserted verbatim into dialog bodies through `LayoutDescriptions` (2A.7.1). Each value is a multi-line string. The
leading spaces and `|` markers are later normalised by `heredoc`.
- From `cp2077-ext/src/installers.layouts.ts:52-83, 113-124, 226-231, 270-274, 422-428, 441-448, 471-500, 704-741, 864-871`:

~~~
ExtraFilesLayout.Toplevel   = "- .\[any allowed extra filetype]" / "- .\[any non-reserved subdir]\[any allowed extra filetype]"
GiftwrapLayout.ExtraToplevelDir = "| - .\[dirname]\[any dir that should be toplevel: archive, bin, engine, r6, red4ext]"
FallbackLayout.LooksSafe    = ".\**\* - everything in this mod, and we've checked things we know to be risky"
FallbackLayout.Unvalidated  = ".\**\* - everything in this mod, but nothing has been validated"
ArchiveLayout.XL            = ".\archive\pc\mod\*.xl, *.archive"
ArchiveLayout.Canon         = ".\archive\pc\mod\*.archive"
ArchiveLayout.Heritage      = ".\archive\pc\patch\*.archive"
ArchiveLayout.Other         = ".\**\*.archive + [any files + subdirs] (NOTE! These may not work without manual selection)"
CoreRedscriptLayout.OnlyValid  = "- .\engine\config\base\scripts.ini" / "- .\engine\tools\scc.exe" / "- .\r6\config\cybercmd\scc.toml"
CoreRedscriptLayout.Deprecated = "- .\engine\config\base\scripts.ini" / "- .\engine\tools\scc.exe" / "- .\r6\scripts\redscript.toml"
CoreRed4extLayout.OneNine    = "- .\bin\x64\winmm.dll" / "- .\red4ext\LICENSE.txt" / "- .\red4ext\THIRD_PARTY_LICENSES.txt" / "- .\red4ext\RED4ext.dll"
CoreRed4extLayout.OneSeven   = "- .\bin\x64\d3d11.dll" / "- .\red4ext\LICENSE.txt" / "- .\red4ext\THIRD_PARTY_LICENSES.txt" / "- .\red4ext\RED4ext.dll"
CoreRed4extLayout.Deprecated = "- .\bin\x64\powrprof.dll" / "- .\red4ext\LICENSE.txt" / "- .\red4ext\RED4ext.dll"
CoreCyberScriptLayout.OnlyValid = "- .\bin\x64\plugins\ImmersiveRoleplayFramework.asi"
                                 / "- .\bin\x64\plugins\cyber_engine_tweaks\mods\quest_mod\init.lua"
                                 / "- .\bin\x64\plugins\cyber_engine_tweaks\mods\quest_mod\[any files + subdirs]"
                                 / "- .\bin\x64\plugins\cyber_engine_tweaks\mods\CPStyling\[any files + subdirs]  (plugin only)"
CyberCatLayout.OnlyValid = "- .\CyberCAT\config.json" / "- .\CyberCAT\CP2077SaveEditor.exe" / "- .\CyberCAT\*.dll"
                           / "- .\CyberCAT\licenses\*.txt" / "- .\CyberCAT\previews\[category]\*.jpg"
CetLayout.Canon = "- .\bin\x64\plugins\cyber_engine_tweaks\mods\[modname]\init.lua"
                  / "- .\bin\x64\plugins\cyber_engine_tweaks\mods\[pluginmod]\[any files + subdirs]"
                  / "- .\bin\x64\plugins\cyber_engine_tweaks\mods\[modname]\[any files + subdirs]"
ConfigJsonLayout.Protected = "- .\engine\config\giweights.json" / "- .\r6\config\bumpersSettings.json"
                             / "- .\r6\config\settings\options.json" / "- .\r6\config\settings\platform\pc\options.json"
ConfigXmlLayout.Protected = ".\r6\config\{inputContexts,inputDeadzones,inputUserMappings,uiInputActions}.xml" / "| - .\r6\config\*.xml"
ConfigXmlLayout.Canon     = ".\r6\config\*.xml"
RedscriptLayout.Canon   = ".\r6\scripts\[modname]\[*.reds, any files + subdirs]" / ".\r6\config\redsUserHints\*.toml" / ".\r6\storages\[any files + subdirs]"
RedscriptLayout.Basedir = ".\r6\scripts\*.reds + [any files + subdirs]" / ".\r6\config\redsUserHints\*.toml" / ".\r6\storages\[any files + subdirs]"
Red4ExtLayout.Canon   = ".\red4ext\plugins\[modname]\[*.dll, any files or subdirs]"
Red4ExtLayout.Basedir = ".\red4ext\plugins\[*.dll, any files or subdirs]"
~~~
("/" separates lines. Each multi-line value begins and ends with a newline.)

#### 2A.2.12 Nested archives

There is no nested-archive handling anywhere in the extension. The source has no reference to `.zip`, `.7z`, `.rar` or
"nested" (grep over `cp2077-ext/src`). An archive inside the mod is just a file to the layouts, so typically
Fallback copies it as-is. Vortex core's `nested_fomod` (priority 0) runs before the extension (2A.1.2).

---

### 2A.3 MultiType installer (`MultiType Mod Installer`, internal priority 45)

#### 2A.3.1 Test

`testForMultiTypeMod` (`cp2077-ext/src/installer.multitype.ts:79-121`) computes ten booleans on the unwrapped tree. It returns
`supported: true` iff **at least two** are true (`filter(trueish).length > 1`, `:95-107`). Otherwise it logs
`MultiType Mod Installer: no multitype match`. It is reached only if every core installer and ASI declined (2A.1.3).

| flag | true when | source |
|---|---|---|
| `hasAllowedArchives` | some `.xl` directly in `archive\pc\mod\`, OR some `.archive` directly in `archive\pc\mod\`, OR some `.archive` directly in `archive\pc\patch\` (extension compare `===`, case-sensitive) | installer.archive.ts:71-75, 82-89, 103-115 |
| `hasAllowedAudioware` | `dirInTree("r6\audioware\")`: any file at or below `r6\audioware` | installer.audioware.ts:44-46, 104-105 |
| `hasAllowedConfigJson` | any of the 4 `CONFIG_JSON_MOD_PROTECTED_FILES` is present (`pathInTree`) | installer.config.json.ts:48-53, 212 |
| `hasAllowedConfigXml` | some `.xml` directly in `r6\config\` (protected or not), OR some `.xml` directly in `r6\input\` | installer.config.xml.ts:44-73, 249-252 |
| `hasCanonCet` | some direct subdir of `bin\x64\plugins\cyber_engine_tweaks\mods` directly contains a file whose basename is exactly `init.lua` | installer.cet.ts:67-75 |
| `hasAllowedREDmods` | `dirInTree("mods")`: any file at or below top-level `mods` | installer.redmod.ts:214-215, 771-772 |
| `hasAllowedRedscript` | **basedir**: some `.reds` (case-insensitive ext) directly in `r6\scripts`; OR **canon-only**: no basedir `.reds` and some subdir of `r6\scripts` with `.reds` somewhere below; OR **config-only**: some `.toml` (case-insensitive) directly in `r6\config\redsUserHints`, or any file under `r6\storages` | installer.redscript.ts:52-75, 252-255 |
| `hasCanonRed4Ext` | no `.dll` directly in `red4ext\plugins\` AND some direct subdir of `red4ext\plugins\` directly contains a `.dll` (ext `===`, case-sensitive) | installer.red4ext.ts:52, 93-97 |
| `hasBasedirRed4Ext` | some `.dll` directly in `red4ext\plugins\` | installer.red4ext.ts:61-62 |
| `hasAllowedTweakXL` | `dirInTree("r6\tweaks\")`: any file at or below `r6\tweaks` | installer.tweak-xl.ts:44-46, 104-105 |

Notes:
- `hasCanonRed4Ext` and `hasBasedirRed4Ext` are mutually exclusive.
- The REDmod flag does not check whether REDmodding is enabled (TODO at `cp2077-ext/src/installer.multitype.ts:77-78`).
- On success it logs `MultiType Mod Installer: found multiple mod types to handle`.

#### 2A.3.2 Install: processing order and mapping

`installMultiTypeMod` (`cp2077-ext/src/installer.multitype.ts:123-250`). The steps run strictly in this order:

1. **Prompted parts, sequential and awaited** (`:135-159`):
   - (a) `configJsonAllowedInMultiInstructions` (`cp2077-ext/src/installer.config.json.ts:214-244`):
     - Takes the protected JSON files that are present, as `copy` to the same path.
     - If there are any, it **always** shows "Mod Contains Protected Paths" (2A.7.1-C) listing them.
     - Cancel returns `NotAllowed.CanceledByUser`. With no protected JSON it returns an empty `Optional`.
   - (b) `configXmlAllowedInMultiInstructions` (`cp2077-ext/src/installer.config.xml.ts:244-293`). It takes the first matching of:
     - `Protected`: the protected-named `.xml` directly in `r6\config\` **plus** all other `.xml` directly in `r6\config\`, all same-path.
     - `Canon`: `.xml` directly in `r6\config\` whose full path is not a protected path, same-path.
     - `Mergeable`: `.xml` directly in `r6\input\`, same-path.
     - The prompt appears only if the kind is `Protected`. It lists only the protected destinations.
   - If either part returns `CanceledByUser`, reject the entire install with
     `MultiType Mod Installer: user has canceled installation for some part of this mod. Can't proceed safely, canceling entirely.` (`:146-151`).
     If JSON was canceled, the XML prompt is never shown.
2. **`useAllMatchingLayouts`** over `[cetLazyLayout, red4extBasedirLayout, red4extCanonLayout]`. Every match contributes
   (`:173-188`):
   - `cetLazyLayout`: **all** files at or below `bin\x64\plugins\cyber_engine_tweaks\mods`, same-path (`cp2077-ext/src/installer.cet.ts:77-93`).
   - `red4extBasedirLayout` (only if a `.dll` lies directly in `red4ext\plugins\`): **all** files at or below `red4ext\plugins\`
     go to `moveFromTo("red4ext\plugins\", "red4ext\plugins\<modInfo.name>\")`. That puts them in a folder named after the mod
     (`cp2077-ext/src/installer.red4ext.ts:64-91`).
   - `red4extCanonLayout` (canon-only case): all files at or below `red4ext\plugins\`, same-path (`cp2077-ext/src/installer.red4ext.ts:99-133`).
3. **TweakXL** `tweakXLAllowedInMultiInstructions`: files under `r6\tweaks\` with extension `.yaml`/`.yml` (case-sensitive), same-path.
   Other files under `r6\tweaks` are **not** covered (`cp2077-ext/src/installer.tweak-xl.ts:38-63`, `:107-122`).
4. **Audioware** `audiowareAllowedInMultiInstructions`: files under `r6\audioware\` with extension in
   `.yaml .yml .wav .ogg .mp3 .flac` (case-sensitive), same-path (`cp2077-ext/src/installer.audioware.ts:38-63`, `:107-122`).
5. **Redscript** `redscriptAllowedInMultiInstructions(api, modInfo.name, tree)` takes the first matching of
   (`cp2077-ext/src/installer.redscript.ts:257-282`):
   - `Basedir`: all files at or below `r6\scripts` go to `moveFromTo("r6\scripts", "r6\scripts\<modInfo.name>")`, plus side files same-path (`:91-124`).
   - `Canon`: all files under each topmost `r6\scripts` subdir that contains `.reds`, same-path, plus side files (`:158-180`).
   - `ConfigOnly`: side files only.
   - "Side files" means `.toml` directly in `r6\config\redsUserHints` plus every file under `r6\storages` (`:59-62`).
6. **REDmod** `redmodAllowedInstructionsForMultitype(api, tree, modInfo, features)` (`cp2077-ext/src/installer.redmod.ts:774-792`).
   If no `mods` directory exists it returns `Right([])`. Otherwise it runs the REDmod pipeline with **only the canonical layout**
   (`mods\<name>\info.json …`; `layoutsAllowedInMultitype = [canonLayoutMatches]`, `:730-732`). The REDmod section has the details.
   On `Left(error)` (`cp2077-ext/src/installer.multitype.ts:204-216`):
   - The error dialog `showWarningForUnrecoverableStructureError(api, "MultiType Mod Installer", "Can't Install MultiType Mod when the REDmod Part Fails!", sourcePaths(tree))` appears (2A.7.1-F). Its file list is `sourcePaths`, which **includes `dir\` entries** when the mod was not giftwrapped.
   - The install then rejects with `MultiType Mod Installer: REDmod instructions failed, canceling installation: <error>`.
7. **Archives** `archiveCanonInstructionsAllowedForMultiType` takes the first matching of `[XL, Canon, Heritage]`
   (`cp2077-ext/src/installer.archive.ts:339-365`, `:498-512`). A `NoMatch` or `Conflict` gives no archive instructions. A layout that matches can
   fire the non-blocking "Mod Installed But May Need Manual Adjustment!" info dialog (2A.7.1-G). The Archive section has the details.
8. Concatenate in this exact order (`cp2077-ext/src/installer.multitype.ts:221-233`):
   `[JSON, XML] ++ [CET, RED4ext-basedir, RED4ext-canon] ++ TweakXL ++ Audioware ++ Redscript ++ Archives ++ REDmod`.
9. If the result is empty, run `promptToFallbackOrFailOnUnresolvableLayout(api, "MultiType Mod Installer", tree)` (2A.4.3) (`:235-241`).
   Otherwise resolve the instructions.

#### 2A.3.3 What MultiType does not cover (and what happens)

- MultiType never maps anything outside these canonical areas: ASI, INI, presets, AMM user content outside the CET dir, top-level
  loose files, or non-yaml files under `r6\tweaks`. MultiType also does not check that it accounts for every file. It also
  takes **only the first** XML layout, so `.xml` in both `r6\config\` and `r6\input\` leaves the `r6\input` files out.
- The framework then handles uncovered files (2A.1.5 steps 6-8):
  - Uncovered allowed-extension extras outside the known top-level dirs go to `V2077\mod-extra-files\<modName>\…`.
  - If the instruction count is still short, the **entire** install is replaced by Fallback (everything same-path) after the
    Fallback question (2A.4.2). Any MultiType prompts already answered are not repeated, but their instructions are discarded.

---

### 2A.4 Fallback installer and the install/cancel decision flow

#### 2A.4.1 Test and mapping

- `testForFallback` always resolves `{supported: true}` (`cp2077-ext/src/installer.fallback.ts:141-147`).
- Mapping, `fallbackLayout` (`cp2077-ext/src/installer.fallback.ts:44-64`): every file in the (unwrapped) tree,
  `filesUnder("", Glob.Any)`, becomes `copy` **to the same relative path**. That is the game root, relative to the
  unwrapped root. The kind is `FallbackLayout.Unvalidated`. Nothing is redirected to `archive\pc\mod` or anywhere else, and no
  extension filtering is applied.
- Fallback is reached in three ways:
  - (1) as the last pipeline entry;
  - (2) by `wrapInstall` when instructions are fewer than files (2A.1.5 step 8);
  - (3) indirectly, through `promptToFallbackOrFailOnUnresolvableLayout`. In that case the Fallback **layout** is used under the
    unresolvable-layout dialog, not the Fallback question.

#### 2A.4.2 `installFallback` decision flow

`installFallback` (`cp2077-ext/src/installer.fallback.ts:149-162`):
1. `decision = promptUserToInstallOrCancelOnReachingFallback(api, features, filesUnder("", Glob.Any, tree))`
   (`cp2077-ext/src/ui.dialogs.ts:205-235`):
   - If `features.REDmodFallbackInstallAnyways()` is Enabled, return `UserWantsToProceed` **without a dialog** (`:210-212`).
   - Otherwise log `Fallback installer reached, prompting to proceed/cancel` and show the question "You Have Reached The Fallback Installer!" (2A.7.1-B).
2. Run `useFallbackOrFail(api, "Fallback Installer", tree, decision)` (`cp2077-ext/src/installer.fallback.ts:96-124`).

`useFallbackOrFail` decision table:

| decision | effect |
|---|---|
| `UserWantsToCancel` (button `No, Cancel Installation`, or any unknown/closed result) | log `<type>: user chose to cancel installation`; **reject** `Error("<type>: user chose to cancel installation")` |
| `UserWantsToProceed` (button `Yes, Install To Staging Anyway`, or the setting is on) | install all files same-path |
| `UserWantsToProceedAndRemember` (button `Yes, Install And Don't Ask Again`) | `api.store.dispatch(setREDmodFallbackInstallAnywaysAction(true))`, which persists the setting at `settings.v2077.v2077_feature_redmod_fallback_install_anyways = true`; then install all files same-path |
| `UserAlwaysProceeds` | install all files same-path. No prompt function in the source ever returns this value |

`proceedInstall` logs `<type>: user chose to continue installation` / `using fallback layout to install everything` and
returns the fallback instructions (`cp2077-ext/src/installer.fallback.ts:66-94`). The four `InstallDecision` strings are at
`cp2077-ext/src/installers.types.ts:283-291`.

#### 2A.4.3 `promptToFallbackOrFailOnUnresolvableLayout` (used by many installers)

`cp2077-ext/src/installer.fallback.ts:127-139`:
- It calls `promptUserOnUnresolvableLayout(api, installerType, filesUnder("", Glob.Any, tree))` (2A.7.1-A), then `useFallbackOrFail`. The decision table is the same as 2A.4.2.
- **This dialog is not suppressed by the setting.** The setting is only checked in the Fallback question (`cp2077-ext/src/ui.dialogs.ts:142-182`).
- Choosing "Don't Ask Again" here still turns the setting on. That setting then only silences future **Fallback** questions.
- Callers in src: AMM, Archive (on Conflict), Audioware, Config JSON, Config XML, MultiType (empty result), Preset, RED4ext
  (on Conflict), Redscript and TweakXL (`cp2077-ext/src/installer.amm.ts:338`, `installer.archive.ts:482`, `installer.audioware.ts:88`,
  `installer.config.json.ts:181`, `installer.config.xml.ts:200`, `installer.multitype.ts:236`, `installer.preset.ts:250`,
  `installer.red4ext.ts:265`, `installer.redscript.ts:236`, `installer.tweak-xl.ts:88`).

#### 2A.4.4 Behaviour during a collection install (summary)

- `unattended` is ignored (2A.1.6).
- With the default setting (`false`), any mod that falls through to Fallback, by pipeline or by missing-file count, **blocks** on
  "You Have Reached The Fallback Installer!". The user must click.
- With the setting `true`, Fallback proceeds silently and copies everything same-path.
- Unresolvable-layout, protected-path and deprecated-core questions always block.

---

### 2A.5 Core framework installers

All of these run on the unwrapped tree. "Copy all" means `instructionsForSameSourceAndDestPaths(sourcePaths(tree))`, or
`filesUnder("", Glob.Any)`. Either way every file goes to the same relative path and `dir\` entries are dropped. Since all files are
covered, the extra-files step never triggers for them.

| # | installer | test (exact) | install / mapping | special behaviour |
|---|---|---|---|---|
| 31 | Core CET | `sourcePaths(tree).includes("bin\x64\plugins\cyber_engine_tweaks.asi")`: an exact, case-sensitive string in the input list (`cp2077-ext/src/installer.core.ts:21-37`) | copy all, same path (`:39-51`) | none |
| 32 | Core Redscript | all 3 files of `REDSCRIPT_CORE_REQUIRED_FILES` present, **or** all 3 of `DEPRECATED_REDSCRIPT_CORE_REQUIRED_FILES` (`pathInTree`) (`cp2077-ext/src/installer.core.redscript.ts:47-64`, `:113-120`) | first matching of `[OnlyValid, Deprecated]`; each copies **all** files same-path (`:70-105`, `:133-143`) | **NoMatch/Conflict**: error dialog, title `Didn't Find Expected Core Redscript Installation!` (2A.7.1-F), then `Promise.reject("Didn't Find Expected Core Redscript Installation!")` with a bare string (`:145-164`). **Deprecated** (`r6\scripts\redscript.toml` variant): the deprecated-core question (2A.7.1-D) with coreModName `Core Redscript ` (note the trailing space); cancel rejects `Error("Core Redscript Installer: user chose to cancel installing deprecated version")` (`:172-190`). No other `r6\config` handling. |
| 33 | Core RED4ext | all of `RED4EXT_CORE_ONE_NINE_REQUIRED_FILES` **or** `…ONE_SEVEN…` **or** `DEPRECATED…` present (`pathInTree`) (`cp2077-ext/src/installer.core.red4ext.ts:53-89`) | first matching of `[OneNine, OneSeven, Deprecated]`; each copies **all** files same-path, **plus** `{type:"mkdir", destination:"red4ext\plugins"}` (`:94-141`, `:171-181`) | **NoMatch/Conflict**: error dialog, title `Didn't Find Expected Core RED4ext Installation!`; it then **resolves with empty instructions** rather than rejecting (`:182-200`), so `wrapInstall` falls through to extra files and then Fallback. **Deprecated** (`powrprof.dll`): builds a tree of destinations and, if every deprecated required file is among them, shows the deprecated-core question with coreModName `Core RED4ext ` (`:145-165`, `:202-219`); cancel rejects `Error("Core RED4ext Installer: user chose to cancel installing deprecated version")`. |
| 34 | CSVMerge (deprecated) | if `sourcePaths(tree).includes("csvmerge\CSVMerge.cmd")` (exact): show error dialog (2A.7.1-H) titled `CSVMerge has been deprecated.` and **reject** `Error("CSVMerge has been deprecated.")` **from the test**; otherwise unsupported (`cp2077-ext/src/installer.special.deprecated.ts:25-39`) | never reached | The rejection aborts the whole install with no fallback. |
| 35 | WolvenKit CLI (deprecated) | (1) if any source path, lowercased, starts with `wolvenkit desktop`: error dialog (2A.7.1-I) titled `WolvenKit Desktop is not able to be installed with Vortex.` and reject with that message. (2) Else if `sourcePaths(tree).includes("WolvenKit CLI\WolvenKit.CLI.exe")`: error dialog (2A.7.1-H) titled `WolvenKit installation has been deprecated.` and reject. (3) Else unsupported (`cp2077-ext/src/installer.special.deprecated.ts:41-64`) | never reached | Rejection aborts the install. |
| 36 | Core Audioware | `pathInTree("red4ext\plugins\audioware\audioware.dll")` (`cp2077-ext/src/installer.core-audioware.ts:28-35`) | copy all + `mkdir "r6\audioware\"` (`:39-49`) | none |
| 37 | Core TweakXL | `pathInTree("red4ext\plugins\TweakXL\TweakXL.dll")` (`cp2077-ext/src/installer.core-tweak-xl.ts:28-35`) | copy all + `mkdir "r6\tweaks\"` (`:39-49`) | none |
| 38 | Core ArchiveXL | `pathInTree("red4ext\plugins\ArchiveXL\ArchiveXL.dll")` (`cp2077-ext/src/installer.core-archive-xl.ts:25-32`) | copy all (`:35-42`) | none |
| 39 | Core Input Loader | `pathInTree("red4ext\plugins\input_loader\input_loader.dll")` (`cp2077-ext/src/installer.core.inputloader.ts:28-38`) | copy all + `mkdir "r6\input\"` (`:45-55`) | none |
| 40 | Core Mod Settings | `pathInTree("red4ext\plugins\mod_settings\mod_settings.dll")` (`cp2077-ext/src/installer.core.modsettings.ts:27-37`) | copy all (`:43-50`) | none |
| 41 | CyberCAT | **any** of the 8 `CYBERCAT_CORE_REQUIRED_FILES` present **at the top level** (`pathInTree`) (`cp2077-ext/src/installer.core.cybercat.ts:40-48`) | if **not all 8** are present: error dialog titled `CyberCAT archive seems to be missing required files!` and reject with that message (`:59-79`). Else every source path goes to `moveFromTo("", "CyberCAT")`, i.e. `CyberCAT\<original path>` (`:81-82`) | Afterwards, if `state.settings.automation.enable && state.settings.automation.deploy`: notification `V2077-notify-info-restart-required` (2A.7.2); else the info dialog "Manual Step Required For CyberCAT" (2A.7.1-J). Neither is awaited (`:84-94`). |
| 42 | Core AMM | `pathInTree("bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\init.lua")` (`cp2077-ext/src/installer.core.amm.ts:21-28`) | copy all (`:31-38`) | none (`AMM_CORE_PLACEHOLDER_FILENAME` is not used here) |
| 43 | Core CyberScript | **any** of `bin\x64\plugins\ImmersiveRoleplayFramework.asi` or `bin\x64\plugins\cyber_engine_tweaks\mods\quest_mod\init.lua` present (`cp2077-ext/src/installer.core.cyberscript.ts:30-38`) | candidate list `[ASI path (always included), ...filesUnder(quest_mod dir), ...filesUnder(CPStyling dir)]`. **Error** if not **both** required files are present (title `Didn't find all required CyberScript files!`), or if the candidate count is not `fileCount(tree)` (title `Found files outside known CyberScript directories!`): error dialog (2A.7.1-F) plus reject. Else copy the candidates same-path (`:40-84`) | Order: Core CET (31) and Core AMM (42) are tested first. If a CyberScript archive also contained `cyber_engine_tweaks.asi`, Core CET would take it. |

There is no separate "core CET mod-type" installer beyond Core CET (31). The CET mod installer (49) belongs to the per-type section.

**Rejection of unsafe layouts from per-type tests** (pointer only): `testForRed4ExtMod` (internal priority 46) **rejects from the test** with
`Red4Ext Mod Installation Canceled, Dangerous DLL paths!` and the dialog 2A.7.1-K. It does so when a directory containing a `.dll`
equals `bin\x64\` (via `path.join(dir, "\")`), or a top-level `.dll` is named in `RED4EXT_KNOWN_NONOVERRIDABLE_DLLS`
(`cp2077-ext/src/installer.red4ext.ts:53-56`, `:195-229`). Because pipeline test rejections propagate, this aborts the whole
install with no fallback. This happens for any mod that reaches priority 46 with, say, a DLL directly in `bin\x64`.

---

### 2A.6 Feature flags (`features.ts`)

| feature | kind | key / id | default | effect | source |
|---|---|---|---|---|---|
| `REDmodding` | static | `v2077_feature_redmodding` | **Enabled** in `StaticFeaturesForStartup` (Disabled in `BaselineFeatureSetForTests`) | Gates: REDmod tools and start hooks (`cp2077-ext/src/index.ts:145-165`, `:191-199`); REDmodding prep in game `setup` (`:211-213`) and on `mods-enabled` (`:388-397`); default launch parameters (`:218-221`); the settings reducer and settings page, the Convert/Revert actions and the migration (`:316-363`). **No installer consults it.** | `cp2077-ext/src/features.ts:46-49`, `:73-84` |
| `REDmodLoadOrder` | static | `v2077_feature_redmod_load_order` | **Enabled** | Together with REDmodding, enables the REDmod load-order registration (`cp2077-ext/src/index.ts:284-300`). Not used by installers | `cp2077-ext/src/features.ts:46-49`, `:80-84` |
| `REDmodFallbackInstallAnyways` | dynamic (read on each call) | `v2077_feature_redmod_fallback_install_anyways`, stored at `state.settings.v2077.v2077_feature_redmod_fallback_install_anyways` | `false` | When true, the Fallback question is skipped and treated as "proceed" (2A.4.2). Set by the settings toggle or by "Yes, Install And Don't Ask Again" in any fallback-or-fail flow | `cp2077-ext/src/features.ts:52-54`, `:91-93`, `:107-116`, `:129-139`; `cp2077-ext/src/ui.dialogs.ts:210-212`; `cp2077-ext/src/installer.fallback.ts:109-112` |

- `FeatureState` values (`cp2077-ext/src/features.ts:22-26`):
  - `This feature is enabled`
  - `This feature is disabled`
  - `This feature should be removed`
- `fromVersion: "0.9.3"` (`cp2077-ext/src/features.ts:74`, `:81`).
- The full feature set is built once at init. The dynamic feature is a closure that calls
  `getSafe(store.getState(), ["settings","v2077","v2077_feature_redmod_fallback_install_anyways"], false)` (`cp2077-ext/src/features.ts:107-112`, `:129-139`;
  `cp2077-ext/src/index.ts:223-224`). The same object is handed to every installer (`cp2077-ext/src/installers.ts:580`, `:628`, `:676`, `:740`, `:762`).
- Redux:
  - The action `SET_REDMOD_FALLBACK_INSTALL_ALWAYS` (payload boolean) (`cp2077-ext/src/actions.ts:12-16`) sets
    `[feature] = payload` in the `settings.v2077` slice. Defaults are `{v2077_feature_redmod_fallback_install_anyways: false}` (`cp2077-ext/src/reducers.ts:13-22`).
  - The reducer is registered only when `REDmodding` is enabled (`cp2077-ext/src/index.ts:316-317`).
  - The legacy key `v2077_feature_redmod_autoconvert_archives` is deleted by `CLEAR_REDMOD_AUTOCONVERT_ARCHIVES_SETTING`, dispatched from a
    migration (`cp2077-ext/src/reducers.ts:11`, `:17-19`; `cp2077-ext/src/index.ts:352-361`).
- Settings UI: page `V2077 Settings`, visible when the active game is `cyberpunk2077`, priority 51 (`cp2077-ext/src/index.ts:319-320`;
  `cp2077-ext/src/state.functions.ts:30`). It has one toggle (`cp2077-ext/src/views/settings.tsx:44-60`):
  - label `Don't prompt when reaching the fallback installer`;
  - "More" popover id `red-fallback-install-setting`, title `Do NOT prompt on fallback installer`;
  - popover text: "Usually, when you are installing mods and we can't figure out what you are installing, we will tell you that
    and let you cancel to make changes or install anyways (and make changes after the fact). This setting hides the prompt we
    would be showing in that case. Be warned that you could end up installing something wrong if the mod is packaged wrong."
    The whitespace is squashed and the text is followed by `\n\n`.

---

### 2A.7 Dialogs, notifications and texts

#### 2A.7.1 Dialogs (`ui.dialogs.ts`)

General rules:
- All bodies are passed as `{ md: heredoc(text) }`, i.e. Markdown. `heredoc` (`cp2077-ext/src/util.functions.ts:106-110`) does three things:
  - (1) strips leading spaces and tabs from every line;
  - (2) replaces a line-leading `|` with a single space;
  - (3) collapses 3 or more consecutive `\n` into exactly 2.
- Bodies below are shown after `heredoc`. `{x}` marks interpolation.
- Shared fragments:

FIX_IN_STAGING (`cp2077-ext/src/ui.dialogs.ts:33-43`):
~~~
If you want to proceed, I'll install *EVERYTHING* in the mod
into the Staging folder. You will need to check and possibly
fix the mod manually before you enable it. (The Staging folder
is where all installed mods live - they only go into the game
mod folder when you `enable` the mod.)

To do so, once the mod is installed, click on the File Manager
option in the action menu (arrow down next to Remove on the right
in the mod listing.) Make your changes and just close the Manager.
~~~
REPORT_ISSUE (`:45-51`):
~~~
Please let the team know if this looks like a valid mod. You can
reach us at:

- [https://www.nexusmods.com/site/mods/196](https://www.nexusmods.com/site/mods/196) (or just search for Cyberpunk 2077 Vortex Support)
- [https://github.com/Nexus-Mods/game-cyberpunk2077](https://github.com/Nexus-Mods/game-cyberpunk2077)
~~~
IGNORE_FOREVER (`:53-59`):
~~~
If you feel you are getting this message too much and want to
stop knowing when you have a choice, you can select the button labeled
"Yes, Install And Don't Ask Again."

Should you want to reverse your decision, you can change it in Settings.
~~~

**The three-button question** `promptUserToInstallOrCancel(api, title, explanation)` (`cp2077-ext/src/ui.dialogs.ts:77-108`):
- dialog type `question`;
- buttons in this order: `No, Cancel Installation`, `Yes, Install To Staging Anyway`, `Yes, Install And Don't Ask Again`
  (`InstallChoices`, `:27-31`);
- no default button;
- mapping: `Yes, Install And Don't Ask Again` → `UserWantsToProceedAndRemember`; `Yes, Install To Staging Anyway` → `UserWantsToProceed`;
  **anything else** (including `No, Cancel Installation`) → `UserWantsToCancel` (`:94-103`).

A. **Unresolvable layout**: title `Can't Figure Out How To Install This Mod!` (`cp2077-ext/src/ui.dialogs.ts:142-182`).
- It first logs `{type}: unresolvable layout, can't install automatically` and `Asking user to proceed/cancel installation`.
- It looks up `LayoutDescriptions[type]`. If none exists it throws `No layout description found for {type}, exiting`. Descriptions exist for
  CoreRed4ext, CoreRedscript, CoreCyberCat, CoreCyberScript, AMM, ConfigJson, ConfigXml, TweakXL, Audioware, Redscript, Red4Ext,
  REDmod, Archive, Preset, MultiType, SpecialExtraFiles and Fallback (`cp2077-ext/src/installers.layouts.ts:950-1153`).
- Body:
~~~
This looked like the {type} kind of mod to me, but I can't figure
out what the intended layout here is. It's also possible I've misidentified
the mod, or that this is a valid layout I just don't understand (yet)!

You need to decide if you want to proceed or not.

{FIX_IN_STAGING}

These are the supported layouts for {type} mods:

{LayoutDescriptions[type]}

{REPORT_ISSUE}

These are the files I found in the mod:

```
{files joined by "\n"}
```
~~~

B. **Fallback**: title `You Have Reached The Fallback Installer!` (`cp2077-ext/src/ui.dialogs.ts:205-235`). It is skipped entirely when the setting is on.
~~~
I wasn't able to figure out what kind of mod this is, so you have
reached the fallback installer (ta-dah!)

{FIX_IN_STAGING}

{IGNORE_FOREVER}

{REPORT_ISSUE}

These are the files in the mod:

```
{files joined by "\n"}
```
~~~

C. **Protected paths**: title `Mod Contains Protected Paths` (`cp2077-ext/src/ui.dialogs.ts:110-140`).
~~~
This mod contains some paths that I consider protected! They might be
either critical game files, or for example configuration files that
you may have customized or that other mods might also have modified.

**This does not mean there's a problem with the mod, just that I
want to make sure you're ready to proceed.**

Review the files below to make sure it's okay to install these and
that you've backed up your config files etc. before you enable the mod :)

(Just installing this mod won't overwrite the files yet, that's only
when you enable the mod - if you use the auto-enable setting, you
should make your backups before proceeding, otherwise you can do it later.)

These are the protected paths this mod will write to:
```
{affected destination paths joined by "\n"}
```
~~~

D. **Deprecated core** (`cp2077-ext/src/ui.dialogs.ts:184-203`):
- `coreModName = type.replace(/installer.*$/i, "")`, giving `Core Redscript ` or `Core RED4ext ` (each with a trailing space).
- It logs `Deprecated {coreModName} found, prompting to proceed/cancel`. The file list is logged only, not shown.
- Title: `This looks like an old version of {coreModName}!`
- Body:
~~~
It looks like you are attempting to install an older version of {coreModName}.
I can still install this version, but please check the mod
page for the most recent version and update to that.
~~~

E. LayoutDescriptions used by framework installers, after substitution of the 2A.2.11 values (`cp2077-ext/src/installers.layouts.ts:950-1153`):

| type | template |
|---|---|
| CoreRed4ext | `` `{CoreRed4extLayout.OneSeven}` `` / `This is the only possible valid layout for current Core RED4ext Installer that I know of.` / `This older version can still be installed, but should be updated:` / `` `{CoreRed4extLayout.Deprecated}` `` (it shows OneSeven, not OneNine; source TODO at :952) |
| CoreRedscript | `` `{OnlyValid}` `` / `This is the only possible valid layout for current Core Redscript Installer that I know of.` / `This older version can still be installed, but should be updated:` / `` `{Deprecated}` `` |
| CoreCyberCat | `` `{CyberCatLayout.OnlyValid}` `` / (blank) / `This is the only possible valid layout for CyberCAT Save Editor Installer that I know of.` |
| CoreCyberScript | `{CoreCyberScriptLayout.OnlyValid}` / (blank) / `This is the only possible valid layout for Core CyberScript Installer that I know of.` |
| MultiType | `` - `{ConfigJsonLayout.Protected}` `` / `- One of` / `` \| - `{ConfigXmlLayout.Protected}` `` / `` \| - `{ConfigXmlLayout.Canon}` `` / `` - `{CetLayout.Canon}` `` / `- One of` / `` \| - `{RedscriptLayout.Canon}` `` / `` \| - `{RedscriptLayout.Basedir}` `` / `- One of` / `` \| - `{Red4ExtLayout.Canon}` `` / `` \| - `{Red4ExtLayout.Basedir}` `` / `- One of` / `` \| - `{ArchiveLayout.XL}` `` / `` \| - `{ArchiveLayout.Canon}` `` / `` \| - `{ArchiveLayout.Heritage}` `` / (blank) / `- (No files can exist outside the above locations)` / (blank) / `For separate mod types I can make better guesses and support` / `more fixable cases than I can here.` |
| Fallback | `` - `{FallbackLayout.Unvalidated}` `` / (blank) / `This is the fallback installer. That means I can install anything.` |
| SpecialExtraFiles | `` - `{ExtraFilesLayout.Toplevel}` `` / (blank) / `Some mods may contain extra files, usually documentation or pictures. If` / `the files aren't located in a place where the appropriate mod type installer` / `can handle them, I'll move them to ` `` `.\V2077\mod-extra-files\\[mod name]\` `` / `so they're easy to find and don't clutter up the game dir.` / (blank) / `The allowed extra file extensions are:` / (blank) / `{MODS_EXTRA_FILETYPES_AS_STRING}`. Never shown in practice, because nothing prompts with this type |

("/" = line break. `\|` stands for a literal `|`, which heredoc turns into a leading space.)

F. **Unrecoverable structure error** `showWarningForUnrecoverableStructureError(api, type, title, files)`
(`cp2077-ext/src/ui.dialogs.ts:370-403`): type `error`, single button `Understood!`, not awaited. Titles used in the framework:
- `Can't Install MultiType Mod when the REDmod Part Fails!`
- `Didn't Find Expected Core Redscript Installation!`
- `Didn't Find Expected Core RED4ext Installation!`
- `CyberCAT archive seems to be missing required files!`
- `Didn't find all required CyberScript files!`
- `Found files outside known CyberScript directories!`

Body:
~~~
Installation cancelled!

This looks like the {type} kind of mod, but it doesn't fit the expected
file layout. This one is pretty strict, so I can't install this mod because there's
a higher risk that something's wrong with the mod.

These are the supported layouts for {type}:

{LayoutDescriptions[type]}

{REPORT_ISSUE}

The mod contains these files:

```
{files joined by "\n"}
```
~~~
(For Core RED4ext NoMatch the text says "Installation cancelled!", but the installer then resolves with empty instructions and continues, as described in 2A.5.)

G. **Archive manual-adjustment warning** `showArchiveInstallWarning` (`cp2077-ext/src/ui.dialogs.ts:237-317`): type `info`,
title `Mod Installed But May Need Manual Adjustment!`, button `Understood!`, not awaited. It can be triggered from MultiType's
archive part. Body, where each optional section is replaced by `\n` when its flag is false:
~~~
I installed the mod, but it may need to be manually adjusted because:

{xlWarning}

{subdirWarning}

{toplevelWarning}

Make sure to read any instructions the mod might have, and then if necessary
adjust the installation manually.

{FIX_IN_STAGING}

If you want to keep multiple variants of the mod (for different colors, for example),
you can click 'Reinstall' in the Action Menu, and select to install a variant (give
it a good name!).

These are the files I installed:

```
{destination paths joined by "\n"}
```
~~~
- `{dir}` is `archive\pc\mod\`, or `mods\[mod name]\archives` for the REDmod installer.
- The `subdirWarning` text is "- There are `*.archive` files in subdirectories" + blank + "The game does not read archives in subdirectories. You may be expected" / "to pick some of these to place into `{dir}`."
- The `toplevelWarning` text is "- There's more than one top-level `*.archive`" + blank + "This might be intentional, it's perfectly OK to have multiple archives if" / "they do different things. However, it could also be an oversight, or you" / "might be expected to pick only some of these to place into `{dir}`".
- The `xlWarning` text (Archive installer only) is "- There are `*.xl` files in subdirectories" + blank + "XL files are not supported in subdirectories. They must be placed into" / "the Archive mod basedir `archive\pc\mod\`. It's possible" / "you're intended to choose one, but either way you'll have to move the XLs" / "manually if the mod otherwise looks valid.".
- When this dialog is called from MultiType, the toplevel warning can never be true, because the layout kind is not `Other` (`cp2077-ext/src/installer.archive.ts:130-136`).

H. **Deprecated tool** `showErrorForDeprecatedModTool` (`cp2077-ext/src/ui.dialogs.ts:405-429`): type `error`, title as given in 2A.5, button `Understood!`.
The source keeps trailing spaces after `{type}. ` and `The `.
~~~
Installation cancelled!

It looks like you were trying to install {type}. 

Unfortunately CSVMerge is deprecated and the authors no longer support it. The 
authors encourage you to look into the new [ArchiveXL tool](https://www.nexusmods.com/cyberpunk2077/mods/4198).

If you were attempting to install WolvenKit.Console (aka WolvenKit.CLI), this
tool was only supported as a dependency of CSVMerge and also is no longer
supported for installation to the game directory. Please consider installing
this tool manually.
~~~
`{type}` is `(DEPRECATED - use TweakXL/ArchiveXL) Core CSVMerge Installer` or `Core WolvenKitCLI Installer`.

I. **WolvenKit Desktop**: type `error`, title `WolvenKit Desktop is not able to be installed with Vortex.`, button `Understood!`.
Body: `This is an unsupported mod tool. The file you tried to install` / `is WolvenKit Desktop which cannot be installed through Vortex`
(`cp2077-ext/src/ui.dialogs.ts:319-332`).

J. **Manual step**: type `info`, title `Manual Step Required For CyberCAT`, button `Understood!` (`cp2077-ext/src/ui.dialogs.ts:431-450`):
~~~
To finish installing CyberCAT, you need to first `enable` the mod,
and then restart Vortex once the deployment is complete. Until you do this,
the Tool will remain grayed out (which isn't a problem, you just can't use it!)

Once you've restarted Vortex, you'll be able to use CyberCAT either directly
through Vortex, or as you normally would.
~~~

K. **RED4ext reserved DLL** (per-type, listed for completeness): type `error`, title `Red4Ext Mod Installation Canceled, Dangerous DLL paths!`,
button `Understood!` (`cp2077-ext/src/ui.dialogs.ts:335-368`). The body has this structure:
- "Installation cancelled!"
- "Because this mod has DLLs, it seems like it might be a Red4Ext mod, but I can't install DLLs that look like they could conflict with known DLL files!"
- "These are the supported layouts for Red4Ext mods:" followed by `LayoutDescriptions[Red4Ext]`.
- A bug-report paragraph, then `{REPORT_ISSUE}`.
- "I cancelled the installation because of these files:" followed by the danger paths in a code fence.

The exact line breaks are at `:344-364`.

#### 2A.7.2 Notifications (`ui.notifications.ts`)

Sent via `api.sendNotification({id, type, title, message, actions})`. `actions` is `undefined` here, and no `displayMS` is set
(`cp2077-ext/src/ui.notifications.ts:169-181`). The install-time ones:

| id | type | title | message | when |
|---|---|---|---|---|
| `V2077-notify-info-installer-extrafilesmoved` | `info` | `Extra Files Moved To .\V2077\mod-extra-files\` | `There were some extra files (usually text documentation or images) in this mod. You can find them in .\V2077\mod-extra-files\` | `wrapInstall` step 10, after any install that generated extra-file instructions (`cp2077-ext/src/installers.ts:689-691`; text `cp2077-ext/src/ui.notifications.ts:46-55`) |
| `V2077-notify-info-restart-required` | `info` | `Vortex Restart Required` | `To complete installing CyberCAT, wait for the deploy to finish and then restart Vortex!` | Core CyberCAT with auto-enable and auto-deploy both on (`cp2077-ext/src/installer.core.cybercat.ts:88-89`; text `cp2077-ext/src/ui.notifications.ts:56-64`) |

The other notification ids (load order, conversion, REDmod deploy) are not raised by the installer framework (`cp2077-ext/src/ui.notifications.ts:22-40`).
An unknown id throws `No notification definition found for {id}` (`:142-163`).

---

### 2A.8 Edge cases and quirks the port must preserve (or consciously change)

1. Only one Vortex installer, at priority 30. All 28 internal installers are tried in array order, and the first `supported === true` wins (2A.1).
2. A rejection from **any internal test** (CSVMerge, WolvenKit, RED4ext dangerous DLLs) aborts the whole install. Fallback does not run (`cp2077-ext/src/installers.ts:730-741`).
3. Giftwrap unwraps one level only. It drops top-level sibling files. Wrapper-name matching is case-insensitive. Sources are re-prefixed after the installer runs (2A.2.4).
4. The "missing files" check compares the count of **all** instructions (including `mkdir` and `attribute`, and duplicates) with the file count. It does not compare sets (2A.1.5).
5. Extra files are appended for **all** matching files, not only uncovered ones. The notification fires even if the install then fell back to Fallback (2A.2.9).
6. `useFirstMatchingLayoutForInstructions` stops at `Conflict`. `useAllMatchingLayouts` drops `Conflict` (2A.2.6).
7. `moveFromTo` uses non-anchored, first-occurrence string replacement (2A.2.7).
8. Case sensitivity differs per check (2A.2.3). Tree lookups and core identifiers are exact-case.
9. `sourcePaths` includes Vortex's `dir\` entries when the mod is not giftwrapped. `instructionsForSourceToDestPairs` filters them, but dialogs that list `sourcePaths` show them.
10. `unattended` is ignored, and no dialog has a default button. Only the Fallback question can be bypassed, via the setting (2A.1.6, 2A.4).
11. Core RED4ext NoMatch shows an error dialog but **resolves** with empty instructions. Core Redscript NoMatch rejects with a **string**, not an `Error`.
12. Protected-path prompts show even when the affected list is empty. "Don't Ask Again" there persists nothing (2A.2.6).
13. Deprecated-core titles contain a trailing space before `!` (`Core RED4ext !`, `Core Redscript !`).
14. `MODS_EXTRA_FILETYPES_AS_STRING` renders with a double dot (`*..md`). It appears only in a description that is never shown.

### 2A.9 Not found in source / could not be determined

- The `key-tree` library implementation: value order from `get`/`getSub`, the exact `_getNode("")` and `"."` handling, and whether a missing node yields
  `null` or `undefined`. The extension's code assumes `null` (`cp2077-ext/src/filetree.ts:259-260`) and assumes the semantics in 2A.2.2.
- Any extension-side handling of collections or `unattended`: not found in source. The extension ignores the flag.
- What Vortex does with a dialog closed without clicking a button (the extension maps every non-proceed result to cancel). The Vortex dialog
  UI's close behaviour is outside this section.
- Nested-archive handling: not found in source.
- `setmodtype` / registered mod types: none in source. The registration is commented out (`cp2077-ext/src/index.ts:401-420`).

---

## 2B. Cyberpunk per-type installers

Source: the Cyberpunk 2077 Vortex extension v0.13.3 (Nexus "site" mod 196), TypeScript recovered from its source map.
Every citation has the form `cp2077-ext/src/<file>:<line>`. "Derived" marks a consequence read off the code
that was not observed at runtime. "Not found in source" means the extracted sources do not contain the behaviour.

This section covers the 13 per-type installers. The pipeline, MultiType, Fallback, core-* installers and
feature flags belong to the framework section. They are referenced here only where a per-type installer depends on them.

### 2B.0 Conventions shared by all per-type installers

#### 2B.0.1 Registration, ids and order

- Vortex gets only one installer from this extension: id `V2077 Installer Pipeline`, priority 30
  (`cp2077-ext/src/installers.ts:178`, `cp2077-ext/src/installers.ts:772-778`, `cp2077-ext/src/index.ts:258-268`).
  Its `testSupported` always returns `supported: true` (`cp2077-ext/src/installers.ts:708-711`).
- The per-type installers below are **internal**. They are not registered with Vortex. The pipeline's `install` tries them
  in array order (`cp2077-ext/src/installers.ts:224-409`, `cp2077-ext/src/installers.ts:733-748`) and uses the first one whose
  `testSupported` resolves `supported: true`. Each internal priority is `31 + array index`
  (`cp2077-ext/src/installers.ts:179`, `cp2077-ext/src/installers.ts:202-210`, `cp2077-ext/src/installers.ts:411-414`).
  The loop has no try/catch, so a **rejected** `testSupported` makes the whole install fail (`cp2077-ext/src/installers.ts:730-741`).
- The `id` of every installer equals its `type`, which is an `InstallerType` string (`cp2077-ext/src/installers.types.ts:37-80`).

| Sub-section | id (`InstallerType` value) | internal priority | registration |
|---|---|---|---|
| 2B.1 | `ASI Mod Installer` | 44 | `cp2077-ext/src/installers.ts:303-308`, `cp2077-ext/src/installers.types.ts:61` |
| (framework) | `MultiType Mod Installer` | 45 | `cp2077-ext/src/installers.ts:309-314` |
| 2B.2 | `RED4ext Mod Installer` | 46 | `cp2077-ext/src/installers.ts:315-320`, `cp2077-ext/src/installers.types.ts:65` |
| 2B.3 | `REDmod Installer` | 47 | `cp2077-ext/src/installers.ts:321-326`, `cp2077-ext/src/installers.types.ts:66` |
| 2B.4 | `AMM Mod Installer` | 48 | `cp2077-ext/src/installers.ts:327-332`, `cp2077-ext/src/installers.types.ts:62` |
| 2B.5 | `CET Mod Installer` | 49 | `cp2077-ext/src/installers.ts:333-338`, `cp2077-ext/src/installers.types.ts:63` |
| 2B.6 | `Redscript Mod Installer` | 50 | `cp2077-ext/src/installers.ts:339-344`, `cp2077-ext/src/installers.types.ts:64` |
| 2B.7 | `Audioware Mod Installer` | 51 | `cp2077-ext/src/installers.ts:345-350`, `cp2077-ext/src/installers.types.ts:75` |
| 2B.8 | `TweakXL Mod Installer` | 52 | `cp2077-ext/src/installers.ts:351-356`, `cp2077-ext/src/installers.types.ts:69` |
| 2B.9 | `INI Mod Installer` (handles Reshade too) | 53 | `cp2077-ext/src/installers.ts:365-370`, `cp2077-ext/src/installers.types.ts:70` |
| 2B.10 | `JSON Config Mod Installer` | 54 | `cp2077-ext/src/installers.ts:379-384`, `cp2077-ext/src/installers.types.ts:59` |
| 2B.11 | `XML Config Mod Installer` | 55 | `cp2077-ext/src/installers.ts:385-390`, `cp2077-ext/src/installers.types.ts:60` |
| 2B.12 | `Character Preset Installer` | 56 | `cp2077-ext/src/installers.ts:391-396`, `cp2077-ext/src/installers.types.ts:73` |
| 2B.13 | `Archive + ArchiveXL Mod Installer` | 57 | `cp2077-ext/src/installers.ts:397-402`, `cp2077-ext/src/installers.types.ts:74` |
| (framework) | `Fallback Installer` | 58 | `cp2077-ext/src/installers.ts:403-408` |

- Priorities 31-43 are the core-* installers (`cp2077-ext/src/installers.ts:225-302`). They run before every installer listed here.
- The `TweakDB` and `LUT` entries are commented out (`cp2077-ext/src/installers.ts:357-364`, `cp2077-ext/src/installers.ts:371-378`).
  `InstallerType.Reshade` is never registered. Reshade mods are handled by the INI installer.
- **Mod type:** none of these installers emits a `setmodtype` instruction. REDmod `registerModType` is commented out
  (`cp2077-ext/src/index.ts:401-420`). The REDmod installer marks its mods with `attribute` instructions instead (2B.3).

#### 2B.0.2 Paths and the file tree

- All relative paths use `\`. `installers.ts` pins `path` to `win32` (`cp2077-ext/src/installers.ts:175-176`). The installer
  modules import Node's default `path` (e.g. `cp2077-ext/src/installer.archive.ts:1`).
- `fileTreeFromPaths` drops every input path that ends in `\` (directory entries). It keys each file under `path.dirname(file)`
  (`cp2077-ext/src/filetree.ts:193-206`). `sourcePaths(tree)` returns the **original** list, directory entries included
  (`cp2077-ext/src/filetree.ts:215`). `fileCount(tree)` counts files only (`cp2077-ext/src/filetree.ts:221`).
- Files at the archive root sit in a pseudo-directory `.`. `FILETREE_ROOT` is `""`, and `filesIn("")` reads `.`
  (`cp2077-ext/src/filetree.ts:59-67`, `cp2077-ext/src/filetree.ts:157-158`, `cp2077-ext/src/filetree.ts:283-290`).
- Helper semantics used below:
  - `filesIn(dir, p)`: files **directly** in `dir` (`cp2077-ext/src/filetree.ts:283-290`).
  - `filesUnder(dir, p)`: files at any depth under `dir` (`cp2077-ext/src/filetree.ts:299-306`).
  - `dirWithSomeIn` / `dirWithSomeUnder`: whether any such file exists (`cp2077-ext/src/filetree.ts:315-338`).
  - `subdirNamesIn(dir)` / `subdirsIn(dir)`: immediate child directory names / joined paths. For the root, the `.` pseudo-dir is excluded
    (`cp2077-ext/src/filetree.ts:229-251`).
  - `findDirectSubdirsWithSome(dir, p)`: immediate subdirs of `dir` that **directly** contain a matching file (`cp2077-ext/src/filetree.ts:386-391`).
  - `findAllSubdirsWithSome(dir, p)`: every directory at any depth below `dir` that directly contains a match.
    Children come before parents (`cp2077-ext/src/filetree.ts:115-130`, `cp2077-ext/src/filetree.ts:356-362`).
  - `findTopmostSubdirsWithSome(dir, p)`: for each child of `dir`, the shallowest self-or-descendant directory that directly
    contains a match. Descent stops at the first hit (`cp2077-ext/src/filetree.ts:115-130`, `cp2077-ext/src/filetree.ts:371-377`).
  - `dirInTree(dir)`: true iff a directory node exists, i.e. some file lies at or below it (`cp2077-ext/src/filetree.ts:253-260`).
  - `pathInTree(p)`: for `p` ending in `\` this is `dirInTree`. Otherwise it is true iff exactly that file path is present
    (`cp2077-ext/src/filetree.ts:262-272`).
- **Case handling.** `filetree.ts` does no case folding when it builds or queries the tree (`cp2077-ext/src/filetree.ts:193-199`,
  `cp2077-ext/src/filetree.ts:283-306`). Treat every directory lookup as **exact case**. The `key-tree` dependency itself is not
  in the extracted sources. Only the helpers `pathEq`, `pathIn` and `pathStartsWith` compare case-insensitively
  (`toLocaleLowerCase` after `normalize`, `cp2077-ext/src/filetree.ts:160-181`). Each installer section says which comparison
  applies to its file names and extensions. `path.extname(x) === ".foo"` is case-sensitive.
- `moveFromTo(from, to)(file)` (`cp2077-ext/src/installers.shared.ts:224-235`):
  - If `from === ""`, the destination is `path.join(to, file)`.
  - Otherwise the destination is `normalize(file).replace(normalize(from), normalize(to))`. This is a plain, case-sensitive
    first-occurrence string replace.
- `instructionsForSourceToDestPairs` emits `{type:"copy", source, destination}` and skips sources ending in `\`.
  `instructionsForSameSourceAndDestPaths` uses `destination = source` (`cp2077-ext/src/installers.shared.ts:242-266`).
  `mkdir` and `attribute` instructions come from `cp2077-ext/src/installers.shared.ts:268-285`.
- **First-match rule.** `useFirstMatchingLayoutForInstructions` and the `...Async` variant try layouts in order. They stop at
  the first result that is not `NoMatch`, so an `InvalidLayout.Conflict` result also ends the search
  (`cp2077-ext/src/installers.shared.ts:287-319`).

#### 2B.0.3 Giftwrapped archives

The framework strips a wrapper folder before any per-type `testSupported` or `install` runs. The condition: the root has exactly
one directory, and that directory has at least one child directory named (case-insensitively) `archive`, `bin`, `engine`, `r6`,
`red4ext` or `mods`. Top-level files are not considered. Afterwards every `source` gets the wrapper name prefixed again
(`cp2077-ext/src/installers.ts:428-447`, `cp2077-ext/src/installers.ts:472-523`, `cp2077-ext/src/installers.ts:554`,
`cp2077-ext/src/installers.ts:596-597`, `cp2077-ext/src/installers.ts:681-685`, `cp2077-ext/src/installers.layouts.ts:23`).
**Every layout below is relative to the unwrapped root.**

- Derived quirk: `modInfo.installingDir.pathOnDisk` keeps the original extraction directory, while the relative paths are
  unwrapped (`cp2077-ext/src/installers.ts:601-616`). Four installers read file contents by joining the two: AMM toplevel,
  Preset legacy/toplevel, INI Reshade detection and REDmod `info.json`. For a giftwrapped archive their path is missing the
  wrapper folder. Not verified at runtime.

#### 2B.0.4 `modName` / `modInfo`

Several layouts put files under a directory named `modInfo.name`. That value comes from the extraction directory name:
- the Nexus filename regexes (current form and legacy form) when one matches;
- otherwise the synthetic `"<cleaned archive name> (V2077)"`, with id equal to the name and version `0.0.1-V2077`

(`cp2077-ext/src/installers.shared.ts:135-212`, `cp2077-ext/src/index.metadata.ts:23-24`, `cp2077-ext/src/installers.ts:603-622`).
The framework section has the details.

#### 2B.0.5 Files an installer does not return

After a per-type installer resolves, the wrapper compares counts (`cp2077-ext/src/installers.ts:631-679`):
1. If `instructions.length < fileCount`, it appends "extra files": every file with an extension in
   `.md .txt .pdf .png .jpg .webp .gif .svg .odt .rtf .doc` (case-sensitive) whose first path component is not one of
   `archive bin engine r6 red4ext mods`. Each goes to `V2077\mod-extra-files\<modName>\<original relative path>`
   (`cp2077-ext/src/installer.special.extrafiles.ts:29-65`, `cp2077-ext/src/installers.layouts.ts:23-49`).
2. If the total is still lower, the installer's result is **discarded** and the Fallback installer runs. It shows dialog D3
   unless the setting described in 2B.0.7 is on (`cp2077-ext/src/installers.ts:647-679`, `cp2077-ext/src/installer.fallback.ts:149-162`).
3. When extra-file instructions were used, the info notification "Extra Files Moved To .\V2077\mod-extra-files\" is shown
   (`cp2077-ext/src/installers.ts:689-691`, `cp2077-ext/src/ui.notifications.ts:48-54`).

The check only compares **counts**. Any instruction counts, including `mkdir` and `attribute`, and duplicate copies count twice.
No file-by-file identity check exists. Wherever a section below says a file is "dropped", this mechanism decides its fate.
An installer that rejects never reaches this step.

#### 2B.0.6 Dialogs used by per-type installers

Every body goes through `heredoc` first. It strips leading spaces and tabs on each line, turns a leading `|` into a space,
and collapses 3+ newlines into 2 (`cp2077-ext/src/util.functions.ts:106-110`). No button is flagged as default
(`cp2077-ext/src/ui.dialogs.ts:88-91`, `cp2077-ext/src/ui.dialogs.ts:315`): **default button not found in source.**

**Three-way choice buttons** (`cp2077-ext/src/ui.dialogs.ts:27-31`, `cp2077-ext/src/ui.dialogs.ts:77-108`). Order as shown:
1. `No, Cancel Installation`
2. `Yes, Install To Staging Anyway`
3. `Yes, Install And Don't Ask Again`

The result maps as follows: button 3 is "proceed and remember", button 2 is "proceed", and **any other result, including a
dismissed dialog, is "cancel"** (`cp2077-ext/src/ui.dialogs.ts:94-103`). The dialog type is `question`.

**D1: unresolvable layout.** Called as `promptToFallbackOrFailOnUnresolvableLayout(api, type, tree)`
(`cp2077-ext/src/installer.fallback.ts:127-139`, `cp2077-ext/src/ui.dialogs.ts:142-182`). Awaited, so it blocks.
- Title: `Can't Figure Out How To Install This Mod!`
- Body:
  ~~~
  This looked like the ${installerType} kind of mod to me, but I can't figure
  out what the intended layout here is. It's also possible I've misidentified
  the mod, or that this is a valid layout I just don't understand (yet)!

  You need to decide if you want to proceed or not.

  ${INSTRUCTIONS_TO_FIX_IN_STAGING}

  These are the supported layouts for ${installerType} mods:

  ${LayoutDescriptions.get(installerType)}

  ${INSTRUCTIONS_TO_REPORT_ISSUE}

  These are the files I found in the mod:

  ```
  ${every file of the (unwrapped) tree, one per line}
  ```
  ~~~
- `INSTRUCTIONS_TO_FIX_IN_STAGING` is at `cp2077-ext/src/ui.dialogs.ts:33-43`:
  "If you want to proceed, I'll install *EVERYTHING* in the mod into the Staging folder. You will need to check and possibly
  fix the mod manually before you enable it. (The Staging folder is where all installed mods live - they only go into the
  game mod folder when you \`enable\` the mod.) To do so, once the mod is installed, click on the File Manager option in the
  action menu (arrow down next to Remove on the right in the mod listing.) Make your changes and just close the Manager."
  The source has the original line breaks.
- `INSTRUCTIONS_TO_REPORT_ISSUE` is at `cp2077-ext/src/ui.dialogs.ts:45-51`: "Please let the team know if this looks like a
  valid mod. You can reach us at:", followed by the links `https://www.nexusmods.com/site/mods/196` ("or just search for
  Cyberpunk 2077 Vortex Support") and `https://github.com/Nexus-Mods/game-cyberpunk2077` (`cp2077-ext/src/index.metadata.ts:11-17`).
- The layout description comes from `LayoutDescriptions` (`cp2077-ext/src/installers.layouts.ts:950-1153`).
  `getLayoutDescriptionOrThrow` **throws** when the type has no entry (`cp2077-ext/src/ui.dialogs.ts:62-73`). Every installer
  in this section that calls D1 has an entry.
- Outcomes (`useFallbackOrFail`, `cp2077-ext/src/installer.fallback.ts:96-124`):
  - **Cancel:** reject with `Error("<installerType>: user chose to cancel installation")`.
  - **Proceed:** install **every** file of the tree at its **same relative path** (fallback layout,
    `cp2077-ext/src/installer.fallback.ts:49-64`, `cp2077-ext/src/installer.fallback.ts:66-94`).
  - **Proceed and remember:** first dispatch `SET_REDMOD_FALLBACK_INSTALL_ALWAYS(true)`
    (`cp2077-ext/src/installer.fallback.ts:109-113`, `cp2077-ext/src/actions.ts:12-16`), then do the same as Proceed.

**D2: protected paths.** Called as `promptBeforeContinuingWithProtectedInstructions` (`cp2077-ext/src/installers.shared.ts:339-359`,
`cp2077-ext/src/ui.dialogs.ts:110-140`). Awaited, so it blocks.
- Title: `Mod Contains Protected Paths`
- Body (verbatim apart from indentation):
  ~~~
  This mod contains some paths that I consider protected! They might be
  either critical game files, or for example configuration files that
  you may have customized or that other mods might also have modified.

  **This does not mean there's a problem with the mod, just that I
  want to make sure you're ready to proceed.**

  Review the files below to make sure it's okay to install these and
  that you've backed up your config files etc. before you enable the mod :)

  (Just installing this mod won't overwrite the files yet, that's only
  when you enable the mod - if you use the auto-enable setting, you
  should make your backups before proceeding, otherwise you can do it later.)

  These are the protected paths this mod will write to:
  ```
  ${affected paths, one per line}
  ```
  ~~~
- "Affected paths" are the instruction destinations that appear **exactly** (case-sensitive string compare) in the installer's
  protected list (`cp2077-ext/src/installers.shared.ts:345-346`). The dialog appears even when that list is empty.
- Outcomes:
  - **Cancel:** the installer rejects (see the JSON and XML sections).
  - **Proceed / Proceed and remember:** the installer continues. Nothing is persisted, because "remember" is ignored here
    (`cp2077-ext/src/installers.shared.ts:354-358`).

**D3: fallback reached.** This belongs to the framework and is listed here only because a dropped file can trigger it
(2B.0.5). Title `You Have Reached The Fallback Installer!` (`cp2077-ext/src/ui.dialogs.ts:205-235`).

**D4: archive manual-adjustment warning.** Called as `showArchiveInstallWarning` (`cp2077-ext/src/ui.dialogs.ts:237-317`).
`api.showDialog` is not awaited, so it does not block and the install goes on.
- Dialog type `info`, title `Mod Installed But May Need Manual Adjustment!`, single button `Understood!`.
- Body: "I installed the mod, but it may need to be manually adjusted because:", followed by three optional blocks in this order:
  1. XL block, only when `warnAboutXLs` is true and the installer is Archive:
     "- There are \`*.xl\` files in subdirectories / XL files are not supported in subdirectories. They must be placed into
     the Archive mod basedir \`archive\pc\mod\\`. It's possible you're intended to choose one, but either way you'll have to
     move the XLs manually if the mod otherwise looks valid."
  2. Subdir block, when `warnAboutSubdirs` is true:
     "- There are \`*.archive\` files in subdirectories / The game does not read archives in subdirectories. You may be
     expected to pick some of these to place into \`<dir>\`."
  3. Toplevel block, when `warnAboutToplevel` is true:
     "- There's more than one top-level \`*.archive\` / This might be intentional, it's perfectly OK to have multiple
     archives if they do different things. However, it could also be an oversight, or you might be expected to pick only
     some of these to place into \`<dir>\`"
- After the blocks: "Make sure to read any instructions the mod might have, and then if necessary adjust the installation
  manually.", then `INSTRUCTIONS_TO_FIX_IN_STAGING`, then "If you want to keep multiple variants of the mod (for different
  colors, for example), you can click 'Reinstall' in the Action Menu, and select to install a variant (give it a good name!).
  These are the files I installed:", then a code block of the files.
- `<dir>` is `mods\[mod name]\archives` for REDmod and `archive\pc\mod\` for everything else (`cp2077-ext/src/ui.dialogs.ts:245-248`).

**D5: dangerous RED4ext DLL.** Called as `showRed4ExtReservedDllErrorDialog` (`cp2077-ext/src/ui.dialogs.ts:335-368`). Not awaited.
- Dialog type `error`, title `Red4Ext Mod Installation Canceled, Dangerous DLL paths!`, button `Understood!`.
- Body: "Installation cancelled! Because this mod has DLLs, it seems like it might be a Red4Ext mod, but I can't install DLLs
  that look like they could conflict with known DLL files! These are the supported layouts for Red4Ext mods:", then
  `LayoutDescriptions[RED4ext]`, then "If any of the files below contain DLLs that this mod _should_ install or this isn't a
  Red4Ext mod at all, please report a bug and we'll see how we can handle it better! In the meanwhile, you can manually install
  the files (but please be careful with DLLs!)", then `INSTRUCTIONS_TO_REPORT_ISSUE`, then "I cancelled the installation because
  of these files:", then a code block of the dangerous paths.

**D6: unrecoverable structure.** Called as `showWarningForUnrecoverableStructureError` (`cp2077-ext/src/ui.dialogs.ts:370-403`). Not awaited.
- Dialog type `error`, title supplied by the caller, button `Understood!`.
- Body: "Installation cancelled! This looks like the ${installerType} kind of mod, but it doesn't fit the expected file layout.
  This one is pretty strict, so I can't install this mod because there's a higher risk that something's wrong with the mod.
  These are the supported layouts for ${installerType}:", then the layout description, then `INSTRUCTIONS_TO_REPORT_ISSUE`,
  then "The mod contains these files:", then a code block of the files.

#### 2B.0.7 Unattended / collection installs

- The extension never reads Vortex's `unattended` flag. A search of `src` finds no occurrence of "unattended".
  The wrapped install function takes only `(files, destinationPath, gameId, progressDelegate)`, so later arguments are ignored
  (`cp2077-ext/src/installers.ts:584-589`).
- D1, D2, D4, D5 and D6 are therefore shown during collection installs too.
- The only automatic suppression applies to **D3**, and only when Redux state `settings.v2077.v2077_feature_redmod_fallback_install_anyways`
  is `true`. The default is `false` (`cp2077-ext/src/ui.dialogs.ts:205-212`, `cp2077-ext/src/features.ts:52-54`,
  `cp2077-ext/src/features.ts:91-93`, `cp2077-ext/src/features.ts:107-112`, `cp2077-ext/src/features.ts:129-139`,
  `cp2077-ext/src/index.metadata.ts:26-28`, `cp2077-ext/src/reducers.ts:13-21`).
- D1 never consults this setting. Choosing "Don't Ask Again" on D1 sets it to `true`, which only skips future D3 prompts.

---

### 2B.1 ASI mods (`ASI Mod Installer`, priority 44)

**Mod type set:** none.

**Constants.** Extension `.asi`; directory `bin\x64\plugins` (`cp2077-ext/src/installers.layouts.ts:847-848`).

**testSupported.** Supported iff at least one file **directly** in `bin\x64\plugins` has `path.extname === ".asi"`.
The comparison is case-sensitive, and `.asi` files in subfolders of `plugins` do not count
(`cp2077-ext/src/installer.asi.ts:32-38`, `cp2077-ext/src/installer.asi.ts:75-82`). No toplevel or basedir variant exists.

**Layout `Canon`** (`.\bin\x64\plugins\*.asi + [any files + subdirs]`, `cp2077-ext/src/installers.layouts.ts:416-418`).
- Recognition: the same as the test.
- Mapping: every file under `bin\x64\plugins`, any extension, any depth, keeps its path
  (`cp2077-ext/src/installer.asi.ts:40-41`, `cp2077-ext/src/installer.asi.ts:47-68`).
- Example:
  - `bin\x64\plugins\Foo.asi` → `bin\x64\plugins\Foo.asi`
  - `bin\x64\plugins\Foo\config.ini` → `bin\x64\plugins\Foo\config.ini`

**Rejections.** There are no dialogs and no fallback.
- If the layout returns `NoMatch` or `Conflict` (unreachable after a positive test), the installer rejects with
  `Error("ASI installer failed to generate instructions")` (`cp2077-ext/src/installer.asi.ts:96-103`).
- If `instructions.length !== fileCount(tree)`, it rejects with `Error("Too many files in ASI Mod! <n>")`
  (`cp2077-ext/src/installer.asi.ts:107-114`). This fires when **any** file lies outside `bin\x64\plugins`: a root `readme.txt`,
  `bin\x64\*.dll`, `archive\...`, and so on. The rejection comes before 2B.0.5, so extra-file handling never runs.

**Notes.**
- ASI runs before MultiType, RED4ext and CET (`cp2077-ext/src/installers.ts:303-338`). A mod with any `.asi` directly in
  `bin\x64\plugins` is therefore claimed by ASI. Everything under `plugins`, CET mod folders included, is installed as-is.
- The CoreCyberScript installer (priority 43) is tried earlier (`cp2077-ext/src/installers.ts:297-302`). Its layout includes
  `bin\x64\plugins\ImmersiveRoleplayFramework.asi` (`cp2077-ext/src/installers.layouts.ts:441-465`).

### 2B.2 RED4ext plugins (`RED4ext Mod Installer`, priority 46)

**Mod type set:** none.

**Constants** (`cp2077-ext/src/installers.layouts.ts:736-760`):
- Canonical base `red4ext\plugins\`.
- Core marker `red4ext\RED4ext.dll`.
- Reserved DLL directory: `bin\x64\`.
- Reserved DLL file names, compared exact-case: `clrcompression.dll`, `clrjit.dll`, `coreclr.dll`, `D3DCompiler_47_cor3.dll`,
  `mscordaccore.dll`, `PenImc_cor3.dll`, `PresentationNative_cor3.dll`, `vcruntime140_cor3.dll`, `wpfgfx_cor3.dll`.
- DLL match: `path.extname === ".dll"`, case-sensitive (`cp2077-ext/src/installer.red4ext.ts:52`).

**testSupported** (`cp2077-ext/src/installer.red4ext.ts:195-229`):
1. If the exact file `red4ext\RED4ext.dll` is in the tree, return not supported. RED4ext core is handled elsewhere
   (`cp2077-ext/src/installer.red4ext.ts:205-208`).
2. Collect every directory at any depth that directly contains a `.dll`, plus every `.dll` at the root. If both lists are empty,
   return not supported (`cp2077-ext/src/installer.red4ext.ts:199-212`).
3. Compute the dangerous paths (`cp2077-ext/src/installer.red4ext.ts:53-56`, `cp2077-ext/src/installer.red4ext.ts:214-217`):
   - every DLL-containing directory whose path is exactly `bin\x64` (any DLL name);
   - every **root-level** DLL whose name is in the reserved list.
4. If any dangerous path exists: log an error, show **D5**, and **reject** with
   `Error("Red4Ext Mod Installation Canceled, Dangerous DLL paths!")` (`cp2077-ext/src/installer.red4ext.ts:219-224`).
   This aborts the whole install (`cp2077-ext/src/installers.ts:730-741`). There is no fallback prompt.
5. Otherwise return supported (`cp2077-ext/src/installer.red4ext.ts:228`).

Derived consequence: any mod that reaches priority 46 with a `.dll` anywhere is claimed by RED4ext. Examples are a DLL inside a
CET mod folder or in `bin\x64\plugins`. When no install layout fits, the install hard-fails (see below).

**Install layouts**, tried in this order (`cp2077-ext/src/installer.red4ext.ts:244-256`):

| # | Layout | Recognition | Mapping | Source |
|---|---|---|---|---|
| 1 | `Basedir` `.\red4ext\plugins\[*.dll, any files or subdirs]` | ≥1 `.dll` directly in `red4ext\plugins` | every file under `red4ext\plugins` (recursive) → `red4ext\plugins\<modName>\<rest>` via `moveFromTo("red4ext\plugins\", "red4ext\plugins\<modName>\")` | `cp2077-ext/src/installer.red4ext.ts:58-91` |
| 2 | `Canon` `.\red4ext\plugins\[modname]\[*.dll, ...]` | no `.dll` directly in `red4ext\plugins` **and** ≥1 immediate subdir of `red4ext\plugins` directly containing a `.dll` | every file under `red4ext\plugins` (recursive) → same path | `cp2077-ext/src/installer.red4ext.ts:93-133` |
| 3 | `Toplevel` `.\[*.dll, any files or subdirs]` | ≥1 `.dll` directly at root | **every file in the mod** → `red4ext\plugins\<modName>\<original relative path>` | `cp2077-ext/src/installer.red4ext.ts:135-161` |
| 4 | `Modnamed` `.\[modname]\[*.dll, ...]` | immediate subdirs of the root that directly contain a `.dll`: exactly 1 matches; 0 gives NoMatch; >1 gives **Conflict** | every file under that one subdir → `red4ext\plugins\<subdir>\<rest>` (the folder name is kept, `modName` is not used) | `cp2077-ext/src/installer.red4ext.ts:163-193` |

Examples (with `modName = MyMod`):
- **Basedir:** `red4ext\plugins\a.dll` → `red4ext\plugins\MyMod\a.dll`; `red4ext\plugins\Other\b.dll` → `red4ext\plugins\MyMod\Other\b.dll`.
- **Canon:** `red4ext\plugins\Foo\Foo.dll`, `red4ext\plugins\Foo\data\x.json` → same paths.
- **Toplevel:** `Foo.dll`, `readme.md`, `archive\pc\mod\x.archive` →
  `red4ext\plugins\MyMod\Foo.dll`, `red4ext\plugins\MyMod\readme.md`, `red4ext\plugins\MyMod\archive\pc\mod\x.archive`.
  As the code comment says, nothing else is allowed (`cp2077-ext/src/installer.red4ext.ts:146-147`).
- **Modnamed:** `Foo\Foo.dll`, `Foo\readme.md` → `red4ext\plugins\Foo\Foo.dll`, `red4ext\plugins\Foo\readme.md`.

**Outcomes** (`cp2077-ext/src/installer.red4ext.ts:258-277`):
- `NoMatch`: reject with `Error("Red4Ext installer failed to generate any instructions!")`. No dialog. This happens, for example,
  when DLLs exist only two or more levels deep outside `red4ext\plugins`, such as `bin\x64\plugins\x.dll` or `a\b\x.dll`.
- `Conflict` (only from Modnamed): **D1** with type `RED4ext Mod Installer`. The layout description is at
  `cp2077-ext/src/installers.layouts.ts:1047-1062`.
- Success: instructions as listed.

**Dropped files.** Basedir, Canon and Modnamed include nothing outside their subtree, for example `archive\pc\mod\*` or
`r6\scripts\*`. Those files go through 2B.0.5. Mixed mods are normally claimed earlier by MultiType (priority 45).

**MultiType use.** Layouts `red4extBasedirLayout` and `red4extCanonLayout` are exported (`cp2077-ext/src/installer.multitype.ts:22-23`).

### 2B.3 REDmod (`REDmod Installer`, priority 47)

**Mod type set.** There is no `setmodtype`. The installer emits these instead (`cp2077-ext/src/installer.redmod.ts:565-606`,
`cp2077-ext/src/installers.types.ts:111-130`, `cp2077-ext/src/installers.layouts.ts:840-841`):
- `{type:"attribute", key:"V2077_mod_attr_mod_type", value:{data:"V2077_REDmod"}}`
- one `{type:"attribute", key:"V2077_mod_attr_redmod_info_array", value:{data:[REDmodInfoForVortex...]}}`
- `{type:"mkdir", destination:"r6\cache\modded"}`

**Constants** (`cp2077-ext/src/installers.layouts.ts:811-841`):

| Constant | Value |
|---|---|
| Base dir | `mods` |
| Info file | `info.json` |
| `archives` | `.archive`, `.xl` |
| `customSounds` | `.wav` |
| `scripts` | `.script`, `.ws`; allowed subdirs `core`, `cyberpunk`, `exec`, `samples`, `tests` |
| `tweaks` | `.tweak`; allowed subdirs `base\gameplay\static_data`, `ep1\gameplay\static_data` |

- The subtype directory names are exactly `archives`, `customSounds`, `scripts` and `tweaks`. A `sounds` directory is **not**
  a subtype. It is handled as an extra-files subdirectory, see step 3f below.
- Matching (`cp2077-ext/src/installer.redmod.ts:182-203`):
  - `info.json` basename, extensions and subtype dir names are compared **case-insensitively** (`pathEq` / `pathIn`).
  - Files are found through exact-case directory paths such as `<src>\archives` (2B.0.2). Derived: a directory named `Archives`
    passes detection, but its files are found by no sub-layout and are excluded from extras. The mod then fails validation.

**testSupported**, `detectREDmodLayout` (`cp2077-ext/src/installer.redmod.ts:214-227`, `cp2077-ext/src/installer.redmod.ts:739-745`).
Supported if any of these holds:
- **Canon:** a directory `mods` exists at the root (`dirInTree("mods")`). Nothing else is checked at test time.
- **Named:** some immediate subdir of the root directly contains `info.json` **and** has at least one child directory named
  like a subtype (`cp2077-ext/src/installer.redmod.ts:208-212`).
- **Toplevel:** `info.json` directly at the root **and** the root has a child directory named like a subtype.

**Layout selection.** The first detector that matches, in the order Canon → Named → Toplevel, picks the list of mod
directories (`cp2077-ext/src/installer.redmod.ts:617-634`, `cp2077-ext/src/installer.redmod.ts:706-710`, `cp2077-ext/src/installer.redmod.ts:724-728`):
- **Canon:**
  - Valid dirs are the immediate subdirs of `mods` that directly contain `info.json`.
  - If any immediate subdir of `mods` is **not** valid, the result is Left
    `"REDmod Installer: Canon Layout: these directories don't look like valid REDmods: <dirs>"` (`cp2077-ext/src/installer.redmod.ts:233-247`).
  - Several mods are allowed.
- **Named:** every root subdir that has `info.json` and a subtype dir. Other root dirs are **not** validated (`cp2077-ext/src/installer.redmod.ts:249-251`).
- **Toplevel:** the root (`""`) itself (`cp2077-ext/src/installer.redmod.ts:619`).

**Per-mod pipeline**, for each mod directory `<src>` (`cp2077-ext/src/installer.redmod.ts:681-704`):

1. **Read `info.json` from disk** at `path.join(installingDir.pathOnDisk, <src>, "info.json")` as UTF-8, then `JSON.parse` it
   (`cp2077-ext/src/installer.redmod.ts:148-164`, `cp2077-ext/src/installers.shared.ts:64-76`).
   - The decoder is io-ts `REDmodInfoType` (`cp2077-ext/src/installers.types.ts:175-230`):
     - Required: `name: string` and `version: string`.
     - Optional: `description: string` and `customSounds: [{ name: string, type: <audio type>, file?: string, gain?: number, pitch?: number }]`.
     - Audio type is one of `mod_skip`, `mod_sfx_2d`, `mod_sfx_city`, `mod_sfx_low_occlusion`, `mod_sfx_occlusion`,
       `mod_sfx_radio`, `mod_sfx_room`, `mod_sfx_street`, `mod_sfx_ui`.
   - Whether unknown extra keys are accepted depends on the io-ts library, which is not in the extracted sources: not found
     in source.
   - Any read, parse or decode failure gives Left `"Error decoding <src>\info.json: ..."`.
   - Derived: the extension does no BOM handling before parsing (`cp2077-ext/src/installers.shared.ts:64-70`,
     `cp2077-ext/src/installer.redmod.ts:157-162`).
2. **Fix-ups:**
   - If `version` is `""`, replace it with `modInfo.version.v` (`cp2077-ext/src/installer.redmod.ts:141-146`).
   - Destination dir = `path.join("mods", info.name)`, then **every `.` in that string becomes `_`**
     (`cp2077-ext/src/installer.redmod.ts:253-276`).
   - The destination name comes from `info.json` `name`, **not** from the source folder name. No other sanitisation and no
     uniqueness check is done.
3. **Sub-layouts**, run in this order. All must return Right, and the instructions are concatenated
   (`cp2077-ext/src/installer.redmod.ts:690-699`).
   - **a. archives** (`cp2077-ext/src/installer.redmod.ts:336-389`):
     - Install every `.archive`/`.xl` under `<src>\archives` at any depth, moved `<src>` → `<dest>` with the subpath preserved.
     - Show **D4** (installer = REDmod) when there are archives in subdirectories, or when there are several archives directly
       in `archives` and none of them ends with `.xl` (case-sensitive `endsWith`).
     - The flags passed to D4 are `warnAboutSubdirs = hasArchivesInSubdirs`, `warnAboutToplevel = hasMultipleArchives` and
       `warnAboutXLs = false`.
     - This step never fails.
     - Non-archive files inside `archives\` are **dropped**: no sub-layout includes them.
   - **b. customSounds** (`cp2077-ext/src/installer.redmod.ts:392-446`):
     - Collect `.wav` files under `<src>\customSounds`.
     - `requires` is true iff `info.customSounds` has at least one entry whose type is not `mod_skip`.
     - **Left** `"customSounds sublayout: {"soundFilesRequiredPresent":..,"hasSoundFiles":..}!"` when `requires` holds but there
       are no wavs, **or** when `requires` does not hold but wavs exist. The second case includes wavs present with no
       `customSounds` key at all.
     - The wavs are moved to `<dest>`.
     - If every declared sound is `mod_skip` (at least one is declared) and no wav was moved, emit
       `{type:"mkdir", destination:"<dest>\customSounds"}` instead. This is the "InfoOnly" special case
       (`cp2077-ext/src/installers.layouts.ts:777-782`).
     - Non-wav files in `customSounds\` are dropped.
   - **c. scripts** (`cp2077-ext/src/installer.redmod.ts:449-486`):
     - Collect every `.script`/`.ws` under `<src>\scripts`.
     - Each one must lie under `<src>\scripts\{core|cyberpunk|exec|samples|tests}\` (exact case, any depth). Otherwise the result
       is Left `"Script sublayout: these files don't look like valid REDmod scripts: <files>"`.
     - Files are moved with the subpath preserved. Other extensions in `scripts\` are dropped.
   - **d. tweaks** (`cp2077-ext/src/installer.redmod.ts:489-531`):
     - Collect every `.tweak` under `<src>\tweaks`.
     - Each one must lie under `<src>\tweaks\base\gameplay\static_data\` or `<src>\tweaks\ep1\gameplay\static_data\`.
       Otherwise the result is Left `"Tweak Layout: these files don't look like valid REDmod tweaks: <files>"`.
     - Files are moved with the subpath preserved. Other extensions are dropped.
   - **e. info.json:** `<src>\info.json` → `<dest>\info.json` (`cp2077-ext/src/installer.redmod.ts:320-333`).
   - **f. extra files** (`cp2077-ext/src/installer.redmod.ts:533-563`):
     - Include every file directly in `<src>` except `info.json`, plus every file under any child dir of `<src>` whose name is
       not a subtype name. Examples: `<src>\readme.md`, `<src>\sounds\x.wav`, `<src>\docs\a.png`.
     - They are moved to `<dest>` with the subpath preserved.
     - The info log is always written: "Found some extra files in mod root, installing them too:".
4. **Append** the attribute `{key:"V2077_mod_attr_redmod_info", value:{data:{name, version, relativePath:<dest without trailing \>, vortexModId: modInfo.id}}}`
   (`cp2077-ext/src/installer.redmod.ts:565-579`).
5. **Validate** (`cp2077-ext/src/installer.redmod.ts:640-670`):
   - Passes when, among the destinations, `<dest>` has at least one child directory named like a subtype (case-insensitive),
     **or** some destination equals `<dest>\customSounds`.
   - Otherwise the result is Left `"REDmods require at least one mod file or placeholder in addition to an info.json, ..."`.
   - So `info.json` plus extras only is rejected.

**After all mods** (`cp2077-ext/src/installer.redmod.ts:706-718`, `cp2077-ext/src/installer.redmod.ts:582-603`):
- The instructions are flattened, then `mkdir r6\cache\modded` is appended, then the mod-type attribute.
- Finally all per-mod `V2077_mod_attr_redmod_info` attributes are **removed** and replaced by a single
  `V2077_mod_attr_redmod_info_array` attribute placed last.
- Final order: `[mod1 archives, customSounds, scripts, tweaks, info.json, extras, mod2 ..., mkdir r6\cache\modded, attr mod_type, attr redmod_info_array]`.

**Failure** (any Left, `cp2077-ext/src/installer.redmod.ts:289-312`, `cp2077-ext/src/installer.redmod.ts:759-763`):
- The underlying error is logged.
- **D6** is shown with title `Didn't Find Expected REDmod Installation!` and the REDmod layout description
  (`cp2077-ext/src/installers.layouts.ts:1063-1075`).
- The installer rejects with `Error("Didn't Find Expected REDmod Installation!")`.
- There is no fallback prompt.

**Examples** (assume `info.json` = `{"name":"Cool.Mod","version":"1.0"}`):
- **Canon:**
  - `mods\CoolMod\info.json` → `mods\Cool_Mod\info.json`
  - `mods\CoolMod\archives\cool.archive` → `mods\Cool_Mod\archives\cool.archive`
  - `mods\CoolMod\scripts\exec\x.ws` → `mods\Cool_Mod\scripts\exec\x.ws`
  - plus `mkdir r6\cache\modded` and the two attributes; the info array holds
    `[{name:"Cool.Mod", version:"1.0", relativePath:"mods\Cool_Mod", vortexModId:<modInfo.id>}]`.
- **Named:** `CoolMod\info.json`, `CoolMod\tweaks\base\gameplay\static_data\a.tweak` →
  `mods\Cool_Mod\info.json`, `mods\Cool_Mod\tweaks\base\gameplay\static_data\a.tweak`.
- **Toplevel:** `info.json`, `customSounds\a.wav`, `readme.md` → `mods\Cool_Mod\info.json`, `mods\Cool_Mod\customSounds\a.wav`,
  `mods\Cool_Mod\readme.md`.
- **Rejected:**
  - `mods\CoolMod\archives\a.archive` without `info.json` gives the Canon dir error.
  - `mods\A\scripts\b.ws` (not in a valid subdir) gives the Script error.
  - `info.json` with `customSounds` entries of type `mod_sfx_2d` and no wav gives the customSounds error.

**Dropped files** (2B.0.5):
- Files outside the mod dirs, for example a root `readme.md` next to `mods\`, or `archive\pc\mod\*`.
- Wrong-extension files inside subtype dirs.
- Derived: the result carries at least 3 non-file instructions (`mkdir` plus 2 attributes). Up to that many unreturned files
  can therefore slip past the count check.
- Derived: if `mods\` holds only loose files and no subdirs, the Canon split yields no mods and no error. The result is just the
  3 non-file instructions.

**Conversion.** No legacy layout is converted to REDmod at install time. See 2B.14.

**MultiType use.** Only the Canon layout is allowed there (`cp2077-ext/src/installer.redmod.ts:730-732`, `cp2077-ext/src/installer.redmod.ts:771-792`).

### 2B.4 AppearanceMenuMod user content (`AMM Mod Installer`, priority 48)

**Mod type set:** none.

**Constants** (`cp2077-ext/src/installers.layouts.ts:546-549`, `cp2077-ext/src/installers.layouts.ts:597-698`).
AMM base `B` = `bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod`.

| Kind | File | Destination dir | Classifier |
|---|---|---|---|
| Custom Appearances | `.lua` | `B\Collabs\Custom Appearances` | regexes `/modder\s*=/`, `/unique_identifier\s*=/`, `/entity_id\s*=/`, `/appearances\s*=/` |
| Custom Entities | `.lua` | `B\Collabs\Custom Entities` | `/modder\s*=/`, `/unique_identifier\s*=/`, `/entity_info\s*=/` |
| Custom Poses | `.lua` | `B\Collabs\Custom Poses` | `/modder\s*=/`, `/category\s*=/`, `/entity_path\s*=/`, `/anims\s*=/` |
| Custom Props | `.lua` | `B\Collabs\Custom Props` | `/modder\s*=/`, `/unique_identifier\s*=/`, `/props\s*=/` |
| Decor | `.json` | `B\User\Decor` | top-level keys `name`, `props`, `lights` |
| Locations | `.json` | `B\User\Locations` | keys `x`, `y`, `z` |
| Scripts | `.json` | `B\User\Scripts` | keys `title`, `actors` |
| Themes | `.json` | `B\User\Themes` | keys `Text`, `Border` |

Extension matches are case-sensitive `===` (`cp2077-ext/src/installer.amm.ts:80-83`).

**Content classification** (`cp2077-ext/src/installer.amm.ts:112-155`):
- **`.json`:** `JSON.parse` the content. The file matches the **first** row in the order Decor, Locations, Scripts, Themes for
  which the file has at least as many top-level keys as required and contains every required key (case-sensitive).
- **`.lua`:** the content must match **every** regex of the row. The **first** matching row in the order Appearances, Entities,
  Poses, Props wins.
- The destination is `<row dir>\<basename>`.
- Derived: `JSON.parse` errors, or a JSON `null`, are not caught. They make the test or install reject.

**testSupported** (`cp2077-ext/src/installer.amm.ts:266-311`). The first true check below returns supported:
1. Directory `B` exists at exactly that path from the root, i.e. some file lies at or below it (`dirInTree`, exact case).
2. A root `Collabs` dir has an immediate subdir directly containing a `.lua`, **or** a root `User` dir has an immediate subdir
   directly containing a `.json` (`cp2077-ext/src/installer.amm.ts:102-110`).
3. The root holds `.json`/`.lua` files and the toplevel layout (below) yields instructions, i.e. **all** of them classify.
   This reads the files from disk during the test (`cp2077-ext/src/installer.amm.ts:283-308`).

Otherwise the result is not supported.

**Install** (`cp2077-ext/src/installer.amm.ts:315-344`): first try `[Canon, ToplevelCanonSubdir]` with the first-match rule.
If the result is NoMatch **or Conflict**, try `Toplevel`. If that is also NoMatch or Conflict, show **D1** with type
`AMM Mod Installer` (layout description at `cp2077-ext/src/installers.layouts.ts:986-1000`).

- **Canon** (`cp2077-ext/src/installer.amm.ts:161-192`):
  - Files: for every directory at any depth below `B\Collabs` that directly contains a `.lua`, all files under it; plus the same
    for `.json` below `B\User`. These are found with `findAllSubdirsWithSome`, so **any** subdir name is accepted, not only the
    four documented ones.
  - **Conflict** if that file count ≠ the number of files under `B`. Any other file in `B`, e.g. `B\init.lua`,
    `B\Collabs\API.lua` directly in `Collabs`, or `B\readme.txt`, causes a conflict.
  - Instructions: those files at the same path, plus the canonical archive extras from 2B.13 (layouts XL/Canon/Heritage;
    Conflict or NoMatch means none, D4 may show) (`cp2077-ext/src/installer.archive.ts:516-525`).
  - Derived: nested dirs that both contain matches produce duplicate entries, which makes the count differ and yields Conflict.
    Example: `Collabs\Custom Props\a.lua` together with `Collabs\Custom Props\sub\b.lua`.
- **ToplevelCanonSubdir** (`cp2077-ext/src/installer.amm.ts:194-220`):
  - The same discovery rooted at root-level `Collabs` (`.lua`) and `User` (`.json`).
  - Each file → `B\<original relative path>`.
  - Root-level `.archive`/`.xl` files are added → `archive\pc\mod\<name>` (`cp2077-ext/src/installer.archive.ts:292-311`,
    `cp2077-ext/src/installer.archive.ts:529-538`).
  - No conflict check.
- **Toplevel** (`cp2077-ext/src/installer.amm.ts:222-262`):
  - Every root `.json`/`.lua` is read from `installingDir.pathOnDisk\<file>` and classified.
  - None classifies: NoMatch. Some but not all classify: Conflict.
  - Otherwise use the classified moves plus root-level archives → `archive\pc\mod\`.

**Examples:**
- `bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceMenuMod\Collabs\Custom Appearances\Judy.lua` → same path.
- `Collabs\Custom Entities\Bot.lua`, `User\Decor\Bar.json`, `MyProps.archive` →
  `B\Collabs\Custom Entities\Bot.lua`, `B\User\Decor\Bar.json`, `archive\pc\mod\MyProps.archive`.
- Root file `Apartment.json` with `{"name":..,"props":..,"lights":..}` → `B\User\Decor\Apartment.json`.

**Dropped files:** anything not covered, for example a root `readme.md` in the Canon layout, goes through 2B.0.5.

**MultiType:** AMM content in MultiType is left to CET (`cp2077-ext/src/installer.amm.ts:346-349`).

### 2B.5 Cyber Engine Tweaks mods (`CET Mod Installer`, priority 49)

**Mod type set:** none.

**Constants.** Prefix `bin\x64\plugins\cyber_engine_tweaks\mods`; init file `init.lua`
(`cp2077-ext/src/installers.layouts.ts:422-433`).

**testSupported.** Supported iff some **immediate** subdirectory of the prefix directly contains a file whose basename is
exactly `init.lua`. The comparison is case-sensitive `===` (`cp2077-ext/src/installer.cet.ts:67-75`,
`cp2077-ext/src/installer.cet.ts:107-123`).

**Layout `Canon`** (`cp2077-ext/src/installers.layouts.ts:422-428`):
- Mapping: **every** source path under `bin\x64\plugins\cyber_engine_tweaks\mods`, at any depth and in any mod folder (including
  folders without `init.lua`), keeps its path. Directory entries are skipped
  (`cp2077-ext/src/installer.cet.ts:30-51`, `cp2077-ext/src/installer.cet.ts:126-146`).
- Example: `bin\x64\plugins\cyber_engine_tweaks\mods\MyMod\init.lua` and `...\MyMod\modules\ui.lua` → same paths.

**Variants:**
- No basedir, toplevel or modnamed variant exists. The comment reads "Fixable: no" (`cp2077-ext/src/installer.cet.ts:97-105`).
- A root `MyMod\init.lua` is not recognised by this installer.
- The giftwrap rule (2B.0.3) only helps if the wrapper contains `bin\...`.

**Rejections:**
- If no files are found under the prefix (unreachable after a positive test), the installer rejects with
  `Error("CET install but no CET files, should never get here")` (`cp2077-ext/src/installer.cet.ts:137-141`).
- There are no dialogs.

**Dropped files.**
- Everything outside the prefix goes through 2B.0.5: `archive\...`, `r6\...`, root docs.
- The comment "as well as any archives we find" is not implemented (`cp2077-ext/src/installer.cet.ts:125`).
- Mixed CET+archive mods are normally claimed by MultiType (45) first. MultiType uses `cetLazyLayout`
  (`cp2077-ext/src/installer.cet.ts:77-93`), which also installs everything under the prefix.

**Order notes.**
- A `.dll` anywhere sends the mod to RED4ext (46) before CET (2B.2).
- Content under `...\mods\AppearanceMenuMod\` goes to AMM (48) before CET (2B.4).

### 2B.6 Redscript mods (`Redscript Mod Installer`, priority 50)

**Mod type set:** none.

**Constants** (`cp2077-ext/src/installers.layouts.ts:704-730`):

| Constant | Value |
|---|---|
| `.reds` match | case-insensitive (`pathEq`, `cp2077-ext/src/installer.redscript.ts:52-53`) |
| Scripts dir | `r6\scripts` |
| Hints dir | `r6\config\redsUserHints` (only `.toml`, case-insensitive, `cp2077-ext/src/installer.redscript.ts:55-56`) |
| Storages dir | `r6\storages` |

**Side files** (`cp2077-ext/src/installer.redscript.ts:58-62`):
- `.toml` files **directly** in `r6\config\redsUserHints`;
- **all** files at any depth under `r6\storages`.

Side files are always copied to the same path, alongside whichever layout is chosen.

**Detectors** (`cp2077-ext/src/installer.redscript.ts:64-84`):
- `basedir`: some `.reds` directly in `r6\scripts`.
- `canonOnly`: `!basedir` and `findTopmostSubdirsWithSome("r6\scripts", .reds)` is non-empty. For each immediate child of
  `r6\scripts`, this takes the shallowest dir at or below it that directly holds `.reds`.
- `toplevel`: `!basedir && !canonOnly` and some `.reds` directly at the root.
- `configOnly`: there is at least one side file.

**testSupported** (`cp2077-ext/src/installer.redscript.ts:82-84`, `cp2077-ext/src/installer.redscript.ts:205-211`):
- Supported iff (`configOnly` **or** any `.reds` anywhere in the tree) **and not** RED4ext-canon-only.
- RED4ext-canon-only means no `.dll` directly in `red4ext\plugins`, plus an immediate subdir of `red4ext\plugins` with a `.dll`
  (`cp2077-ext/src/installer.red4ext.ts:96-97`).

**Install layouts**, in this order: Basedir, Canon, Toplevel, ConfigOnly (`cp2077-ext/src/installer.redscript.ts:218-246`).

| # | Layout | Recognition | Mapping |
|---|---|---|---|
| 1 | `Basedir` (`.\r6\scripts\*.reds`) | `basedir` | every file under `r6\scripts` (recursive, any ext) → `moveFromTo("r6\scripts", "r6\scripts\<modName>")`, i.e. `r6\scripts\<modName>\<rest>`; plus side files (`cp2077-ext/src/installer.redscript.ts:91-124`) |
| 2 | `Canon` (`.\r6\scripts\[modname]\...`) | some topmost `.reds` dir exists (detected without the `!basedir` guard, but Basedir already ran first) | every file under each topmost `.reds` dir → same path; plus side files. The result `kind` is `RedscriptLayout.Basedir` in code (`cp2077-ext/src/installer.redscript.ts:158-180`) |
| 3 | `Toplevel` (`.\*.reds`) | `toplevel` | **every** file in the mod except side files → `r6\scripts\<modName>\<original relative path>`; plus side files (`cp2077-ext/src/installer.redscript.ts:126-156`) |
| 4 | `ConfigOnly` | `configOnly` | side files only (`cp2077-ext/src/installer.redscript.ts:182-195`) |

Examples (`modName = MyMod`):
- **Basedir:** `r6\scripts\a.reds`, `r6\scripts\lib\b.reds` → `r6\scripts\MyMod\a.reds`, `r6\scripts\MyMod\lib\b.reds`.
- **Canon:** `r6\scripts\Foo\a.reds`, `r6\config\redsUserHints\Foo.toml` → same paths.
- Derived (Canon): if `r6\scripts\Foo\` has no `.reds` of its own but `r6\scripts\Foo\Sub\a.reds` exists, only `Foo\Sub\**` is
  taken. `r6\scripts\Foo\readme.md` is dropped.
- **Toplevel:** `a.reds`, `readme.md` → `r6\scripts\MyMod\a.reds`, `r6\scripts\MyMod\readme.md`.
- **ConfigOnly:** `r6\storages\Foo\data.json` → same path.

**Rejections.**
- If none of the four layouts matches, show **D1** with type `Redscript Mod Installer` (layout description at
  `cp2077-ext/src/installers.layouts.ts:1036-1046`; `cp2077-ext/src/installer.redscript.ts:232-241`).
- Example: `.reds` only in `foo\bar.reds`, outside `r6\scripts` and not at the root.

**Dropped files:**
- In Basedir or Canon: files outside `r6\scripts` (or outside the topmost dirs) that are not side files.
- Non-`.toml` files in `redsUserHints`.

**MultiType use.** Only Basedir, Canon and ConfigOnly are allowed there (`cp2077-ext/src/installer.redscript.ts:252-282`).

### 2B.7 Audioware mods (`Audioware Mod Installer`, priority 51)

**Mod type set:** none.

**Constants.** Dir `r6\audioware\`; extensions `.yaml .yml .wav .ogg .mp3 .flac`, compared case-sensitively
(`cp2077-ext/src/installers.layouts.ts:270-277`, `cp2077-ext/src/installer.audioware.ts:38-39`).

**testSupported.** Supported iff directory `r6\audioware` exists, i.e. some file lies at any depth under it
(`cp2077-ext/src/installer.audioware.ts:44-46`, `cp2077-ext/src/installer.audioware.ts:67-71`).

**Layout `Canon`** (`.\r6\audioware\[any files + subdirs]`):
- Every file under `r6\audioware` (recursive) **with an allowed extension** keeps its path
  (`cp2077-ext/src/installer.audioware.ts:41-63`).
- Example: `r6\audioware\MyVoices\audioware.yml`, `r6\audioware\MyVoices\en-us\a.wav` → same paths.

**Rejections.** If there is no allowed file under the directory, show **D1** with type `Audioware Mod Installer`
(`cp2077-ext/src/installer.audioware.ts:84-93`, layout description at `cp2077-ext/src/installers.layouts.ts:1030-1035`).

**Dropped files** (2B.0.5):
- Other extensions under `r6\audioware`. These are not "extras" because `r6` is a reserved top dir, so they lead to D3.
- Everything outside `r6\audioware`.

**Variants:** none. A toplevel or giftwrap-free variant is not found in source.

### 2B.8 TweakXL tweaks (`TweakXL Mod Installer`, priority 52)

**Mod type set:** none.

**Constants.** Dir `r6\tweaks\`; extensions `.yaml` and `.yml` only, compared case-sensitively
(`cp2077-ext/src/installers.layouts.ts:226-234`, `cp2077-ext/src/installer.tweak-xl.ts:38-39`).
`.tweak` is **not** accepted by this installer. It is only valid inside REDmod `tweaks\` (2B.3).

**testSupported.** Supported iff directory `r6\tweaks` exists (`cp2077-ext/src/installer.tweak-xl.ts:44-46`,
`cp2077-ext/src/installer.tweak-xl.ts:67-71`).

**Layout `Canon`** (`.\r6\tweaks\[*.yaml, *.yml]` and `.\r6\tweaks\[any subdirs]\[*.yaml, *.yml]`):
- Every `.yaml`/`.yml` at any depth under `r6\tweaks` keeps its path (`cp2077-ext/src/installer.tweak-xl.ts:41-63`).
- Example: `r6\tweaks\MyMod\items.yaml` → same path.

**Rejections.** If there are no `.yaml`/`.yml` under `r6\tweaks`, show **D1** with type `TweakXL Mod Installer`
(`cp2077-ext/src/installer.tweak-xl.ts:84-93`, layout description at `cp2077-ext/src/installers.layouts.ts:1024-1029`).

**Dropped files** (2B.0.5): for example `r6\tweaks\x.tweak`, `r6\tweaks\readme.txt`, and anything outside `r6\tweaks`.

**Variants:** no toplevel variant. Root `*.yaml` files are not recognised: not found in source.

### 2B.9 INI and Reshade (`INI Mod Installer`, priority 53)

**Mod type set:** none.

**Constants** (`cp2077-ext/src/installers.layouts.ts:402-412`):
- INI dir `engine\config\platform\pc`.
- Reshade dir `bin\x64`.
- Shader dir name `reshade-shaders`.
- CET global ini `bin\x64\global.ini` (`cp2077-ext/src/installers.layouts.ts:429`).

**testSupported** (`cp2077-ext/src/installer.config.ini-reshade.ts:61-105`). Operates on `sourcePaths`:
1. No path with extension `.ini` (**case-insensitive**, lowercased): not supported.
2. Any path whose basename **contains** the substring `init.lua`, or whose extension is exactly `.reds`: not supported. Logged
   as "INI file detected within a CET or Redscript mod, aborting".
3. The list contains exactly `bin\x64\global.ini`: not supported.
4. Otherwise supported.

**Reshade detection** (`cp2077-ext/src/installer.config.ini-reshade.ts:29-58`):
- Take the **first** path in source order with extension exactly `.ini`.
- Read it synchronously from `path.join(installingDir.pathOnDisk, <that path>)` as UTF-8.
- Apply the regex `/^[\[#].+/` (no flags). The file is **Reshade iff the regex does not match**, i.e. the content does **not**
  start with `[` or `#` followed by at least one more character on the first line.
- Derived consequences:
  - Files that are empty, start with whitespace or a BOM, or start with `key=value` count as Reshade.
  - If no exact-case `.ini` exists (e.g. only `.INI`), `path.join` gets `undefined` and throws, which rejects the install.
  - A read failure also throws.

**Install mapping** (`cp2077-ext/src/installer.config.ini-reshade.ts:107-166`):
- Every path with extension exactly `.ini` → **flattened** to its basename:
  - not Reshade: `engine\config\platform\pc\<basename>`
  - Reshade: `bin\x64\<basename>`
- If Reshade, every non-directory path that **contains** `reshade-shaders` (case-sensitive substring) is mapped as follows:
  everything up to and including the **last** `reshade-shaders` in the path is replaced by `reshade-shaders`, and the result is
  joined under `bin\x64\`.
- Shader files are ignored when the INI is not Reshade.

**Examples:**
- `engine\config\platform\pc\mymod.ini` (content starts `[Rendering]`) → `engine\config\platform\pc\mymod.ini`.
- `Sub\tweaks.ini` (starts `[X]`) → `engine\config\platform\pc\tweaks.ini`.
- `MyPreset.ini` (starts `Techniques=...`), `Foo\reshade-shaders\Shaders\a.fx` →
  `bin\x64\MyPreset.ini`, `bin\x64\reshade-shaders\Shaders\a.fx`.

**Rejections and prompts:** none apart from the derived throws above.

**Dropped files** (2B.0.5): every non-INI file other than Reshade shader files, plus `.INI`/`.Ini` files.

**Derived:**
- Two INIs with the same basename in different folders map to the same destination.
- A shader path that also ends in `.ini` gets two instructions.

### 2B.10 JSON config (`JSON Config Mod Installer`, priority 54)

**Mod type set:** none.

**Protected files** (`cp2077-ext/src/installers.layouts.ts:356-400`). These are the only JSON files this installer will install:
- `engine\config\giweights.json`
- `r6\config\bumpersSettings.json`
- `r6\config\settings\options.json`
- `r6\config\settings\platform\pc\options.json`

**Other constants:**
- Protected dirs: `engine\config\`, `r6\config\`, `r6\config\settings\`, `r6\config\settings\platform\pc\`.
- Fixable root names: `giweights.json` → `engine\config\giweights.json`; `bumpersSettings.json` → `r6\config\bumpersSettings.json`.
- Unfixable root name: `options.json`.
- The JSON extension match is case-sensitive `.json` (`cp2077-ext/src/installer.config.json.ts:45-46`).

**testSupported** (`cp2077-ext/src/installer.config.json.ts:137-150`). Supported if any of these holds:
- (a) any of the 4 protected files exists at its exact path, compared exact-case;
- (b) the root holds a `.json` whose basename is exactly one of `giweights.json`, `bumpersSettings.json`, `options.json`;
- (c) any `.json` lies at any depth under any protected dir, e.g. `r6\config\settings\foo.json` or `engine\config\x\y.json`
  (`cp2077-ext/src/installer.config.json.ts:62-67`).

**Install layouts** (first-match rule, `cp2077-ext/src/installer.config.json.ts:156-206`):
1. **Protected:** each protected file present → same path (`cp2077-ext/src/installer.config.json.ts:73-93`).
2. **Toplevel:**
   - Root protected-named JSONs. If **any** of them is `options.json`, the result is **Conflict**.
   - Otherwise `giweights.json` → `engine\config\giweights.json` and `bumpersSettings.json` → `r6\config\bumpersSettings.json`
     (`cp2077-ext/src/installer.config.json.ts:95-131`).
   - This layout is used only when (1) found nothing. If both kinds are present, the root files are dropped.

**Flow:**
- NoMatch or Conflict → **D1** with type `JSON Config Mod Installer` (layout description at
  `cp2077-ext/src/installers.layouts.ts:1001-1011`). The comment notes this also happens when only test (c) matched
  (`cp2077-ext/src/installer.config.json.ts:176-186`).
- Otherwise **always D2**, listing the destinations that are in the protected list.
  - Cancel: reject with `Error("JSON Config Mod Installer: user chose to cancel installing to protected paths")`.
  - Proceed: return the instructions (`cp2077-ext/src/installer.config.json.ts:188-205`).

**Examples:**
- `r6\config\settings\platform\pc\options.json` → same path, after D2.
- Root `giweights.json` → `engine\config\giweights.json`, after D2.
- Root `options.json` → D1.
- `r6\config\settings\my.json` only → D1.

**Dropped files** (2B.0.5): every non-protected file, e.g. other JSONs and docs.

**Merge:** no merging of JSON content exists: not found in source.

**MultiType use.** Only the Protected layout is allowed, still with D2. Cancel there returns `NotAllowed`
(`cp2077-ext/src/installer.config.json.ts:212-244`).

### 2B.11 XML config (`XML Config Mod Installer`, priority 55)

**Mod type set:** none.

**Constants** (`cp2077-ext/src/installers.layouts.ts:321-352`):
- Base `r6\config\`; mergeable base `r6\input\`; extension `.xml`, case-sensitive (`cp2077-ext/src/installer.config.xml.ts:44-45`).
- Protected: `r6\config\inputContexts.xml`, `r6\config\inputDeadzones.xml`, `r6\config\inputUserMappings.xml`,
  `r6\config\uiInputActions.xml`. The bare file names are used for name checks.

**Finders** (`cp2077-ext/src/installer.config.xml.ts:47-73`):

| Finder | Files it returns |
|---|---|
| protected | `.xml` directly in `r6\config` whose basename is exactly a protected name |
| canon | `.xml` directly in `r6\config` whose full path is not exactly one of the 4 protected paths |
| mergeable | `.xml` directly in `r6\input` |
| toplevel | root `.xml` whose basename is exactly a protected name |

Files in subfolders, and other root XMLs, are not recognised.

**testSupported.** Supported if any of the four finders returns something (`cp2077-ext/src/installer.config.xml.ts:162-173`).

**Install layouts** (first-match rule, `cp2077-ext/src/installer.config.xml.ts:177-238`):

| # | Layout | Mapping | D2 prompt? |
|---|---|---|---|
| 1 | `Protected` | protected + canon files → same path | **yes** |
| 2 | `Canon` | canon files → same path | no |
| 3 | `Mergeable` | `r6\input\*.xml` → same path | no |
| 4 | `Toplevel` | root protected-named XMLs → `r6\config\<name>` | **yes** |

Cancel on D2 → reject with `Error("XML Config Mod Installer: user chose to cancel installing to protected paths")`.
NoMatch or Conflict → **D1** with type `XML Config Mod Installer` (layout description at `cp2077-ext/src/installers.layouts.ts:1012-1023`).

**Examples:**
- `r6\config\inputUserMappings.xml` + `r6\config\myKeys.xml` → same paths. D2 lists only `r6\config\inputUserMappings.xml`.
- `r6\config\myKeys.xml` only → same path, no prompt.
- `r6\input\myMod.xml` → same path, no prompt.
- Root `inputContexts.xml` → `r6\config\inputContexts.xml`, after D2.

**Merge and protection behaviour:**
- The installer **does not merge** anything. The layout text only says `r6\input` files "can be merged by CoreInputLoader"
  (`cp2077-ext/src/installers.layouts.ts:1017`).
- Protection is only the D2 prompt.

**Derived:**
- Layouts 1 and 2 never include `r6\input` files, so a mod with both `r6\config\*.xml` and `r6\input\*.xml` has the input files
  dropped (2B.0.5, leading to D3).
- Because of exact-case name checks, `r6\config\InputUserMappings.xml` counts as "canon" and installs **without** a prompt.

**MultiType use.** Protected, Canon and Mergeable are allowed. D2 only for Protected (`cp2077-ext/src/installer.config.xml.ts:244-293`).

### 2B.12 Character presets (`Character Preset Installer`, priority 56)

**Mod type set:** none.

**Constants** (`cp2077-ext/src/installers.layouts.ts:877-940`, `cp2077-ext/src/index.metadata.ts:14`):

| Constant | Value |
|---|---|
| Extension | `.preset`, case-sensitive (`cp2077-ext/src/installer.preset.ts:57-58`) |
| CyberCAT dir | `V2077\presets\cybercat\` |
| Unlocker base `U` | `bin\x64\plugins\cyber_engine_tweaks\mods\AppearanceChangeUnlocker\character-presets` |
| Unlocker female dir | `U\female` |
| Unlocker male dir | `U\male` |
| CyberCAT required JSON keys | `DataExists`, `Unknown1`, `UnknownFirstBytes`, `FirstSection`, `SecondSection`, `ThirdSection`, `StringTriples` |
| Female regex | `/LocKey#14444638123505366956:\d+/` |
| Male regex | `/LocKey#\d+:\d+/` |

AMM-specific presets: not found in source. The installer only knows CyberCAT and Appearance Change Unlocker.

**testSupported.** Supported iff any `.preset` exists at any depth (`cp2077-ext/src/installer.preset.ts:71-72`,
`cp2077-ext/src/installer.preset.ts:217-223`).

**Classification** of an unknown preset (`cp2077-ext/src/installer.preset.ts:78-106`):
- If the content **parses as JSON**:
  - if it has at least 7 top-level keys including all the required ones → `V2077\presets\cybercat\<basename>`;
  - otherwise, if the content matches the **male** regex → `U\male\<basename>`;
  - otherwise it does not classify.
  - The female regex is **not** tried for valid JSON.
- If it is **not JSON**:
  - female regex matches → `U\female\<basename>`;
  - otherwise male regex matches → `U\male\<basename>`;
  - otherwise it does not classify.

Files are read from `installingDir.pathOnDisk` (`cp2077-ext/src/installer.preset.ts:108-141`).
- None classifies: NoMatch. Some but not all classify: Conflict.
- Derived: JSON `null` makes `Object.keys` throw.

**Install layouts** (async first-match rule, `cp2077-ext/src/installer.preset.ts:227-260`):

| # | Layout | Recognition | Mapping |
|---|---|---|---|
| 1 | `CyberCAT` | `.preset` directly in `V2077\presets\cybercat` | those files → same path (`cp2077-ext/src/installer.preset.ts:147-166`) |
| 2 | `Unlocker` | `.preset` directly in `U\female` or `U\male` | those files → same path (`cp2077-ext/src/installer.preset.ts:168-187`) |
| 3 | `ACLegacy` | `.preset` directly in `U` | classify each by content (`cp2077-ext/src/installer.preset.ts:189-200`) |
| 4 | `Toplevel` | `.preset` directly at the root | classify each by content (`cp2077-ext/src/installer.preset.ts:202-213`) |

The layout description adds: "Please note that you can put CyberCAT presets anywhere you like!"
(`cp2077-ext/src/installers.layouts.ts:1085-1104`).

**Examples:**
- `U\female\V.preset` → same path.
- `U\V.preset` (not JSON, contains `LocKey#14444638123505366956:3`) → `U\female\V.preset`.
- Root `V.preset` (JSON with the CyberCAT keys) → `V2077\presets\cybercat\V.preset`.

**Rejections.**
- NoMatch or Conflict → **D1** with type `Character Preset Installer`.
- Example: `.preset` only in some other folder such as `presets\female\V.preset`. That passes the test but no layout matches.

**Dropped files:** in layouts 1 and 2, presets elsewhere and other files go through 2B.0.5.

### 2B.13 Archives / ArchiveXL (`Archive + ArchiveXL Mod Installer`, priority 57)

**Mod type set:** none.

**Constants** (`cp2077-ext/src/installers.layouts.ts:76-103`):
- Extensions `.archive` and `.xl`. Layout matching uses `path.extname ===`, which is case-sensitive
  (`cp2077-ext/src/installer.archive.ts:71-80`).
- Canonical dir `archive\pc\mod\`.
- Heritage dir `archive\pc\patch\`.

**testSupported** (`cp2077-ext/src/installer.archive.ts:392-456`):
1. If some `.xl` lies directly in `archive\pc\mod`, return supported.
2. Otherwise take `sourcePaths`, directory entries included, and keep the paths with extension `.archive`, lowercased.
   If there are none, return not supported. (An `.xl` outside the canonical dir is therefore not enough.)
3. Otherwise, if any other path has a first `dirname` component exactly equal to `bin`, `r6` or `red4ext`, return not
   supported. The comment explains: "Other mod folder exist... probably an archive as part of those."
4. Otherwise return supported.

**Install layouts**, standalone order: XL, Canon, Heritage, Other (`cp2077-ext/src/installer.archive.ts:318-337`,
`cp2077-ext/src/installer.archive.ts:462-492`).

"All non-REDmod archives" means every `.archive`/`.xl` in the tree except paths that start with `mods`. That is a
case-insensitive string prefix, so it also skips a dir like `modsX\...` (`cp2077-ext/src/installer.archive.ts:97-101`).

1. **XL** (`.\archive\pc\mod\*.xl, *.archive`, `cp2077-ext/src/installer.archive.ts:164-203`):
   - Recognition: at least one `.xl` directly in `archive\pc\mod`. When there are only `.xl` files, an info line is logged
     and installation still goes ahead.
   - Instructions, all at the same path: every `.xl` directly in the dir, every `.archive` directly in it, and every other file
     directly in it.
   - **Conflict** if the count of all non-REDmod archives ≠ the number of instructions.
   - Derived: an extra non-archive file directly in `archive\pc\mod`, e.g. `readme.txt`, also makes the counts differ, so it
     produces Conflict. Archives in subdirs or elsewhere do too.
2. **Canon** (`.\archive\pc\mod\*.archive`, `cp2077-ext/src/installer.archive.ts:205-232`):
   - Recognition: at least one `.archive` directly in `archive\pc\mod`.
   - **Conflict** if the count of all non-REDmod archives (`.xl` included) ≠ the count of `.archive` directly in
     `archive\pc\mod`.
   - Instructions: **every** file under `archive\pc\mod`, at any depth and of any type, at the same path.
3. **Heritage** (`.\archive\pc\patch\*.archive`, `cp2077-ext/src/installer.archive.ts:234-264`):
   - Recognition: at least one `.archive` directly in `archive\pc\patch`.
   - Every file under `archive\pc\patch` (recursive) → the `archive\pc\patch\` prefix is replaced by `archive\pc\mod\`.
   - No conflict check. Files elsewhere are dropped.
4. **Other** (`.\**\*.archive + [any files + subdirs]`, `cp2077-ext/src/installer.archive.ts:266-290`):
   - Always returns instructions. It never returns NoMatch.
   - Take every directory at any depth that directly contains an `.archive` or `.xl`. Per `cp2077-ext/src/filetree.ts:77-97`,
     the root's children include the `.` pseudo-dir, so when a root-level archive exists **all root files** are taken.
   - For each such directory, all files under it. A file whose path starts with `archive\pc\mod\` (case-sensitive) keeps its
     path; any other file goes to `archive\pc\mod\<original relative path>`.
   - Derived: when a dir and one of its subdirs both hold archives, files appear twice and produce duplicate instructions.

The first-match rule (2B.0.2) means a **Conflict from XL stops the search**, and so does a Conflict from Canon.

**Examples:**
- **XL:** `archive\pc\mod\Hat.archive`, `archive\pc\mod\Hat.archive.xl` → same paths.
- **Canon:** `archive\pc\mod\a.archive`, `archive\pc\mod\docs\readme.txt` → same paths. D4 appears because `archive\pc\mod`
  then has a subdirectory.
- **Heritage:** `archive\pc\patch\a.archive` → `archive\pc\mod\a.archive`.
- **Other:**
  - root `a.archive`, `readme.md` → `archive\pc\mod\a.archive`, `archive\pc\mod\readme.md`;
  - `Option A\a.archive` → `archive\pc\mod\Option A\a.archive`, with D4 (subdir);
  - `archive\pc\patch\sub\x.archive` → `archive\pc\mod\archive\pc\patch\sub\x.archive`.
- **Conflict:** `archive\pc\mod\a.archive` + `archive\pc\mod\Alt\b.archive` (Canon) → D1.

**Outcomes** (`cp2077-ext/src/installer.archive.ts:473-491`):
- NoMatch (unreachable) → reject with `Error("Archive + ArchiveXL Mod Installer installer failed to generate any instructions!")`.
- Conflict → **D1** with type `Archive + ArchiveXL Mod Installer` (layout description at `cp2077-ext/src/installers.layouts.ts:1076-1084`).
- Success → evaluate the warning below and return the instructions.

**Post-install warning** (`cp2077-ext/src/installer.archive.ts:119-160`). This is **D4**, non-blocking. It is computed on the
**destination** paths:
- `warnAboutSubdirs`: `archive\pc\mod` has any subdirectory, whatever files it contains.
- `warnAboutToplevel`: only for layout Other, and only when there is more than one `.archive` directly in `archive\pc\mod`.
- `warnAboutXLs`: some directory below `archive\pc\mod` directly contains an `.xl`.

D4 is shown if any of the three is true. The install proceeds regardless.

**Dropped files** (2B.0.5): XL drops subdir files that are not archives; Heritage drops files outside `patch`; Other drops
files in dirs without archives.

**Exported helpers** (used by AMM and MultiType):
- `archiveCanonInstructionsAllowedForMultiType` / `extraCanonArchiveInstructions` try XL, Canon and Heritage only. NoMatch or
  Conflict yields an empty optional result (`cp2077-ext/src/installer.archive.ts:339-365`, `cp2077-ext/src/installer.archive.ts:498-525`).
- `extraToplevelArchiveInstructions` maps root `.archive`/`.xl` → `archive\pc\mod\<name>` (`cp2077-ext/src/installer.archive.ts:292-311`,
  `cp2077-ext/src/installer.archive.ts:367-382`, `cp2077-ext/src/installer.archive.ts:529-538`).
- All three run the D4 check.

### 2B.14 REDmod conversion is not part of installation

- No layout is converted to REDmod at install time. `InstallerType.SpecialREDmodAutoconversion` is defined but never used
  (`cp2077-ext/src/installers.types.ts:67`).
- The retired setting `v2077_feature_redmod_autoconvert_archives` is deleted by a migration
  (`cp2077-ext/src/index.ts:352-361`, `cp2077-ext/src/reducers.ts:11-19`).
- Conversion is a manual mod action, `Convert to REDmod`, with its inverse `Revert to archive mod`
  (`cp2077-ext/src/index.ts:327-348`). It works on files already in staging (`cp2077-ext/src/redmod.conversion.ts:43-48`):
  - Accepted mods have only files under `archive\pc\mod\`, all `.archive`/`.xl`, at least one `.archive`.
  - Files move to `mods\<module name>\archives\...`, and `info.json` `{name, version}` is written.
  - The module name is the mod name with `.<>:"/\|?*` replaced by `_` (`cp2077-ext/src/redmod.conversion.ts:88-217`).
  - The attribute `V2077_mod_attr_archive_conversion` is set (`cp2077-ext/src/redmod.conversion.actions.ts:242-243`).
- This is outside the collection-install path.

### 2B.15 Not determined / not found in source

- **Default dialog button.** No action is flagged default. The handling of Enter or Escape in a dialog is not found in this
  source; it belongs to Vortex core.
- **`key-tree` behaviour.** The library source (case sensitivity, ordering of `getSub` results, `_getNode("")` returning the
  root) is not in the extracted tree. The case and order claims above rest on `filetree.ts` applying no folding.
- **Instruction order.** The order of instructions within a layout follows `key-tree` traversal order. The exact order is
  not determined.
- **Unknown `info.json` keys.** No extension code states whether unknown keys are kept. Only `name`, `version` and the
  `REDmodInfoForVortex` fields are propagated (`cp2077-ext/src/installers.types.ts:232-235`).
- **Wrapper-path reads.** The 2B.0.3 issue (reading file content of giftwrapped mods from a path without the wrapper) is
  derived from the code and was not verified at runtime.

---

## 2C. Cyberpunk game registration, mod types, load order and REDmod

Conventions for this section:

- Extension citations are `cp2077-ext/src/<file>:<line>`. This is the Cyberpunk 2077 extension v0.13.3 (Nexus "site" mod 196).
- Vortex core citations use `RS/` = `src/renderer/src/` and `FBLO/` = `src/renderer/src/extensions/file_based_loadorder/` of the Vortex source. Core is cited only to explain how Vortex calls the extension's callbacks.
- `<game>` = the discovered game directory, `settings.gameMode.discovered.cyberpunk2077.path`.
- All paths are Windows paths. Every `path` call in this scope is `path/win32` or Node's platform `path` on Windows.
- Strings in backticks are exact. Long multi-sentence prose (help texts, long dialog bodies) is summarised paragraph by paragraph with its line range. Copy those from the cited lines if exact wording is needed.
- "Derived" marks a consequence that follows from reading two or more cited code paths together. It has not been observed at runtime.

### 2C.1 Identifiers, constants and feature flags

| Constant | Value | Source |
|---|---|---|
| `GAME_ID` | `cyberpunk2077` | `cp2077-ext/src/index.metadata.ts:3` |
| `STEAMAPP_ID` | `1091500` (a string) | `cp2077-ext/src/index.metadata.ts:5` |
| `GOGAPP_ID` | `1423049311` (a string) | `cp2077-ext/src/index.metadata.ts:7` |
| `EPICAPP_ID` | `Ginger` | `cp2077-ext/src/index.metadata.ts:9` |
| `EXTENSION_NAME_NEXUS` | `Cyberpunk 2077 Vortex Support` | `cp2077-ext/src/index.metadata.ts:11` |
| `EXTENSION_NAME_VORTEX` (game display name) | `Cyberpunk 2077` | `cp2077-ext/src/index.metadata.ts:12` |
| `EXTENSION_NAME_INTERNAL` (prefix for ids and logs) | `V2077` | `cp2077-ext/src/index.metadata.ts:14` |
| Extension URLs | `https://www.nexusmods.com/site/mods/196`, `https://github.com/Nexus-Mods/game-cyberpunk2077` | `cp2077-ext/src/index.metadata.ts:16-17` |
| `GAME_EXE_RELATIVE_PATH` | `bin/x64/Cyberpunk2077.exe` (forward slashes) | `cp2077-ext/src/index.metadata.ts:19` |
| `V2077_DIR` | `V2077` | `cp2077-ext/src/index.metadata.ts:21` |
| Settings store path | `["settings","v2077"]` | `cp2077-ext/src/index.metadata.ts:26-28` |
| REDmod mods dir | `mods` | `cp2077-ext/src/redmodding.metadata.ts:6` |
| REDmod generated-files dir | `r6\cache\modded` | `cp2077-ext/src/redmodding.metadata.ts:7` |
| RTTI schema | `tools\redmod\metadata.json` | `cp2077-ext/src/redmodding.metadata.ts:9` |
| Load order JSON dir | `V2077\Load Order` | `cp2077-ext/src/redmodding.metadata.ts:11` |
| REDmod modlist written by the extension | `V2077\modlist.txt` | `cp2077-ext/src/redmodding.metadata.ts:12` |
| REDprelauncher | `REDprelauncher.exe` | `cp2077-ext/src/redmodding.metadata.ts:14` |
| redMod.exe | `tools\redmod\bin\redMod.exe` | `cp2077-ext/src/redmodding.metadata.ts:15` |
| Archive mod dir | `archive\pc\mod\` (`path.normalize("archive/pc/mod/")`) | `cp2077-ext/src/installers.layouts.ts:102` |
| Archive extension | `.archive` | `cp2077-ext/src/installers.layouts.ts:95` |
| REDmod base dir | `mods` | `cp2077-ext/src/installers.layouts.ts:811` |
| REDmod archives subdir | `archives` | `cp2077-ext/src/installers.layouts.ts:813` |
| Allowed in a REDmod `archives` dir | `.archive`, `.xl` | `cp2077-ext/src/installers.layouts.ts:814` |
| REDmod info file | `info.json` | `cp2077-ext/src/installers.layouts.ts:835` |
| Legacy autoconvert version tag | `V2077RED` | `cp2077-ext/src/installers.layouts.ts:838` |
| Load order format version | `1.0.0` | `cp2077-ext/src/load_order.types.ts:27` |
| REDmod load order id | `cyberpunk2077-redmod` | `cp2077-ext/src/load_order.types.ts:30` |
| Archive load order id | `cyberpunk2077-archive` | `cp2077-ext/src/load_order.types.ts:31` |

**Mod attributes.** The extension stores these on Vortex mods (`cp2077-ext/src/installers.types.ts:111-147, 232-247`). Every value is wrapped as `{ "data": <payload> }` (`makeAttr`, `cp2077-ext/src/installers.types.ts:134-135`).

- `V2077_mod_attr_mod_type`
  - `{ "data": "V2077_REDmod" }` marks a REDmod mod (`cp2077-ext/src/installers.types.ts:127-130`).
  - If the attribute is missing, the mod type reads as `INVALID mod type used as a marker`, which means "not a REDmod" (`cp2077-ext/src/installers.types.ts:146-147`).
- `V2077_mod_attr_redmod_info_array`
  - Payload: `{ "data": [ { "name", "version", "relativePath", "vortexModId" }, ... ] }`, one element per REDmod module in the mod (`cp2077-ext/src/installers.types.ts:232-240`).
  - `relativePath` is `mods\<module dir>` without a trailing separator. The REDmod installer builds it from `mods` + the info.json `name` with dots fixed (`cp2077-ext/src/installer.redmod.ts:261, 275, 568-573`).
  - A missing attribute reads as `[]` (`cp2077-ext/src/installers.types.ts:239-240`).
- `V2077_mod_attr_archive_conversion`
  - `{ "data": true }` is present only on mods converted from archive mods (`cp2077-ext/src/installers.types.ts:242-247`).
- `V2077_mod_attr_redmod_info`
  - A per-module intermediate key used inside the REDmod installer. The installer merges these into the array attribute (`cp2077-ext/src/installer.redmod.ts:565-599`).
- Installers set attributes through Vortex `attribute` install instructions `{type:"attribute", key, value}` (`cp2077-ext/src/installers.shared.ts:279-285`). The REDmod installer always adds the mod-type attribute (`cp2077-ext/src/installer.redmod.ts:605-606`). It also adds an `mkdir` instruction for `r6\cache\modded` (`cp2077-ext/src/installer.redmod.ts:602-603`, `cp2077-ext/src/installers.layouts.ts:833`).

**Feature flags.**

- The static flags are hard-coded on in v0.13.3: `REDmodding = Enabled` and `REDmodLoadOrder = Enabled` (`cp2077-ext/src/features.ts:80-84`). Every branch gated by them below (`IsFeatureEnabled(StaticFeaturesForStartup.REDmodding)`, `...REDmodLoadOrder`) is therefore active. A rewrite can treat them as always on.
- There is one dynamic (user) flag, `v2077_feature_redmod_fallback_install_anyways`, default `false` (`cp2077-ext/src/features.ts:52-54, 91-93`). See 2C.10.

### 2C.2 Extension entry point: what is registered, in order

`main(vortexExt)` (`cp2077-ext/src/index.ts:189-422`) does the following, in this order:

1. **Builds the tool list.** REDmod tools `[GameExeModded, REDlauncher, REDdeployManual]` come first, then external tools `[CyberCAT]` (`cp2077-ext/src/index.ts:191-199`, `cp2077-ext/src/tools.redmodding.ts:174-178`, `cp2077-ext/src/tools.external.ts:27-32`).
2. **Registers the game** with `registerGame(...)`. See 2C.3 (`cp2077-ext/src/index.ts:228-256`).
3. **Registers one installer**, `registerInstaller("V2077 Installer Pipeline", 30, ...)` (`cp2077-ext/src/index.ts:258-268`, `cp2077-ext/src/installers.ts:178, 772-778`). The installer itself is covered in the installer section.
4. **Registers the start hooks** with priority `40 + index` (`cp2077-ext/src/index.ts:145-165, 270-282`):
   - 40 = `V2077-tools-redMod-hook` (manual REDdeploy, 2C.7.3).
   - 41 = `V2077-redmod-deploy-on-launch` (2C.7.2).
   - External tools contribute no hooks (`cp2077-ext/src/tools.external.ts:31`).
   - Each hook is wrapped so it returns a Bluebird promise (`cp2077-ext/src/tools.hooks.ts:12-16`).
   - A registration error is only logged (`cp2077-ext/src/index.ts:279-281`).
5. **Registers load orders** with `registerLoadOrder(...)`, once per entry of `loadOrderRegistrations(vortexVersion, redmodRegistration, archiveRegistration)`. See 2C.6.1 (`cp2077-ext/src/index.ts:284-310`).
6. **Registers the archive sort action** (`Sort Archives Alphabetically`) only when the Vortex version supports named load orders (`cp2077-ext/src/index.ts:312-314`).
7. **Registers the settings reducer** at `settings.v2077` with defaults `{ v2077_feature_redmod_fallback_install_anyways: false }` (`cp2077-ext/src/index.ts:317`, `cp2077-ext/src/reducers.ts:13-22`).
8. **Registers the settings page** `V2077 Settings`. See 2C.10 (`cp2077-ext/src/index.ts:319-320`).
9. **Registers two mod actions**, `Convert to REDmod` and `Revert to archive mod`. See 2C.8 (`cp2077-ext/src/index.ts:326-348`).
10. **Registers a migration** that deletes the retired setting key `v2077_feature_redmod_autoconvert_archives` from `settings.v2077` (`cp2077-ext/src/index.ts:352-361`, `cp2077-ext/src/reducers.ts:11, 17-19`, `cp2077-ext/src/actions.ts:9-10`).
    - Vortex runs migrations when the stored extension version differs from the new one (`RS/ExtensionManager.ts:1869-1905`).
11. **`once()` handlers:**
    - On `startup`, it logs extension info.
    - It handles `did-deploy`, which triggers tool discovery (2C.9).
    - It handles `mods-enabled`, which re-runs the REDmod preparation (2C.9) (`cp2077-ext/src/index.ts:365-399`).
12. **It registers no mod types.** The only `registerModType` call, for a `REDmod` type, is commented out (`cp2077-ext/src/index.ts:401-420`). See 2C.5.

### 2C.3 Game registration (`registerGame`)

The object passed to `registerGame` (`cp2077-ext/src/index.ts:228-252`):

| Field | Value | Notes / source |
|---|---|---|
| `id` | `cyberpunk2077` | `cp2077-ext/src/index.ts:229` |
| `name` | `Cyberpunk 2077` | `cp2077-ext/src/index.ts:230` |
| `setup` | `setupFunctionToRunAtExtensionInit(discovery)` | See below. `cp2077-ext/src/index.ts:201-216, 231` |
| `mergeMods` | `true` | `cp2077-ext/src/index.ts:232` |
| `queryPath` | `GameStoreHelper.findByAppId(["1091500","1423049311","Ginger"])`, then `.gamePath` | The array order does not matter: `findGameEntry` walks the **stores** in the manager's list order (Steam, Epic, GOG, Origin, Uplay, Xbox) and returns the first entry, in the first store that has one, whose `appid` is in the array (`RS/util/storeLookup.ts:175-186, 314-316, 352-362`; store list `RS/extensions/gamemode_management/GameModeManager.ts:95-102`). So with Steam and GOG copies installed, Steam wins; store priorities are not used on this path (section 1.4.4). A miss rejects `GameEntryNotFound`. `cp2077-ext/src/index.ts:133-136, 233` |
| `queryModPath` | `() => ""` | Core turns a falsy mod path into `"."` resolved against the game path. The deploy root of every mod is therefore `<game>` (`RS/extensions/gamemode_management/util/getGame.ts:29-34`). `cp2077-ext/src/index.ts:234` |
| `logo` | `gameart.png` | The image file is not in `src` (not found in source). `cp2077-ext/src/index.ts:235` |
| `executable` | `() => "bin/x64/Cyberpunk2077.exe"` | `cp2077-ext/src/index.ts:236` |
| `parameters` | `["-modded"]` | Because REDmodding is enabled (`cp2077-ext/src/index.ts:218-221, 237`, `cp2077-ext/src/tools.redmodding.ts:83`). Core uses `game.parameters` as the launch command line (`RS/util/StarterInfo.ts:517-521`). |
| `requiredFiles` | `["bin/x64/Cyberpunk2077.exe"]` | `cp2077-ext/src/index.ts:238` |
| `supportedTools` | The 4 tools of 2C.4, in order | `cp2077-ext/src/index.ts:239` |
| `compatible` | `{ symlinks: false }` | `cp2077-ext/src/index.ts:240-242` |
| `getGameVersion` | See below | `cp2077-ext/src/index.ts:167-181, 243` |
| `environment` | `{ SteamAPPId: "1091500" }` | `cp2077-ext/src/index.ts:244-246` |
| `details` | `{ steamAppId: "1091500", gogAppId: "1423049311", epicAppId: "Ginger" }` (all strings) | `cp2077-ext/src/index.ts:247-251` |

**Not set** (not found in source):

- `requiresLauncher`, `requiresCleanup`, `deploymentGate`, `stopPatterns`, `shell`, `contributed`, `version`, `overrides`.
- An Xbox / Microsoft Store id, a registry key, or a non-empty `queryModPath`.

Without `requiresLauncher`, core always runs the exe directly through `runExecutable`, so the start hooks always apply (`RS/util/StarterInfo.ts:135-137, 196-206, 322-330`).

**`getGameVersion(gamePath)`** (`cp2077-ext/src/index.ts:167-181`):

1. Return the PE **ProductVersion** of `<game>\bin\x64\Cyberpunk2077.exe` (the `exe-version` package).
2. If that throws, log error `Failed to get product version for Cyberpunk EXE` and return the PE **FileVersion**.
3. If that also throws, log error `Failed to get file version for Cyberpunk EXE` and return `0.0.0`.

**`setup(discovery)`.** Runs on game activation. A code comment says it runs "on starting up Vortex or switching to Cyberpunk" (`cp2077-ext/src/redmodding.ts:42`). Steps:

1. `ensureDirWritable(<game>\V2077)`. On success, log info. On failure, log error and continue (`cp2077-ext/src/index.ts:203-209`).
2. Run `prepareForModdingWithREDmodding(discovery)`, because REDmodding is enabled (`cp2077-ext/src/index.ts:211-213`, `cp2077-ext/src/redmodding.ts:150-160`). It first logs `Checking for REDmod install` (`cp2077-ext/src/redmodding.ts:157`). Then:
   1. `ensureDirWritable(<game>\mods)` and then `ensureDirWritable(<game>\r6\cache\modded)`. On failure, log warn and continue (`cp2077-ext/src/redmodding.ts:111-118`).
   2. `ensureDirWritable(<game>\V2077\Load Order)`. On failure, log error and continue (`cp2077-ext/src/redmodding.ts:120-126`).
   3. If `redmodToolingIsInstalled(<game>)` returns true, stop (`cp2077-ext/src/redmodding.ts:128-130`). That check is: both `<game>\REDprelauncher.exe` and `<game>\tools\redmod\bin\redMod.exe` can be `stat`ed. Each stat failure counts as "missing" (`cp2077-ext/src/redmod.deploy.ts:61-78`).
   4. Otherwise log `REDmod not found for Cyberpunk 2077`. Then check whether any mod of the game has `state === "installed"` and mod type `V2077_REDmod`. If none does, log and stop silently (`cp2077-ext/src/redmodding.ts:132-138, 73-80`).
   5. Find the store with `GameStoreHelper.findByAppId(["1423049311","1091500","Ginger"])` (GOG id listed first, but the store list order decides, as for `queryPath` above), using `undefined` on failure. If the found `gamePath !== discovery.path`, log warn but still use that store id (`cp2077-ext/src/redmodding.ts:140-145`).
   6. Show the "REDmod DLC missing" notification for that store id (2C.7.7) (`cp2077-ext/src/redmodding.ts:147`).
3. If REDmodding were disabled, setup would instead just `readdir(<game>)` (`cp2077-ext/src/index.ts:215`). That path is unreachable in v0.13.3.

### 2C.4 Tools (`supportedTools`)

Order: GameExeModded, REDlauncher, REDdeployManual, CyberCAT (`cp2077-ext/src/index.ts:196-199`).

| id | name | shortName | logo | executable (relative to `<game>`) | parameters | other flags | source |
|---|---|---|---|---|---|---|---|
| `V2077-game-exe-modded` | `Launch Game with REDmods Enabled` | `cp2077.exe -modded` | `gameicon.jpg` | `bin/x64/Cyberpunk2077.exe` | `["-modded"]` | `relative: true`, `requiredFiles: ["bin/x64/Cyberpunk2077.exe"]` | `cp2077-ext/src/tools.redmodding.ts:56, 75-84` |
| `REDprelauncher.exe` | `REDLauncher (GOG/Steam/Epic)` | `REDLauncher` | `REDLauncher.png` | `REDprelauncher.exe` | `["-modded"]` | `relative: true`, `requiredFiles: ["REDprelauncher.exe"]` | `cp2077-ext/src/tools.redmodding.ts:86-95` |
| `V2077-tools-redMod` | `REDmod Deploy Latest Load Order` | `REDdeploy` | `REDdeploy.png` | `tools\redmod\bin\redMod.exe` | `["V2077-tools-redMod-will-generate-params-later"]` (a placeholder the hook intercepts, 2C.7.3) | `relative: true`, `shell: true`, `exclusive: true`, `requiredFiles: ["tools\redmod\bin\redMod.exe"]`. `expectSuccess` is deliberately not set here (comment) | `cp2077-ext/src/tools.redmodding.ts:60-61, 97-110` |
| `CyberCat` | `CyberCAT Save Editor` | `CyberCAT` | `SaveEditor.jpg` | `CyberCAT\CP2077SaveEditor.exe` | none | `relative: true`, `shell: false`, `defaultPrimary: false`, `requiredFiles: ["CyberCAT\CP2077SaveEditor.exe", "CyberCAT\licenses\CyberCAT.Core.LICENSE.txt"]` | `cp2077-ext/src/tools.external.ts:12-25` |

- No tool sets `environment`, `detach`, `onStart` or `queryPath` (`cp2077-ext/src/tools.redmodding.ts:75-110`, `cp2077-ext/src/tools.external.ts:12-25`).
- The logo image files are not in `src` (not found in source).
- The REDprelauncher tool's `id` is the exe file name itself (`cp2077-ext/src/tools.redmodding.ts:87`).

### 2C.5 Mod types and deploy destinations

- **There is no `registerModType`.** Every Cyberpunk mod uses Vortex's default mod type `""`. (Exception from core, not the extension: the bundled generic `dinput` mod type also applies to Cyberpunk and claims a mod whose instructions contain `destination === "dinput8.dll"`, after a confirmation dialog; see 3.9 and 5.3.) With `mergeMods: true` and `queryModPath` `""`, every mod's staging tree is merged into `<game>` as-is (`cp2077-ext/src/index.ts:232-234, 401-420`; `RS/extensions/gamemode_management/util/getGame.ts:29-34`).
  - Where a file lands is decided entirely by the relative destination paths the installers emit. Examples: `archive\pc\mod\...` for archive mods, `mods\<module>\...` for REDmods (`cp2077-ext/src/installers.layouts.ts:102, 811`). Those layouts are covered in the installer section.
- **"REDmod" is a mod attribute, not a mod type.** It is `V2077_mod_attr_mod_type = {data:"V2077_REDmod"}` (2C.1). The comment explains why: registering a new mod type "makes Vortex unable to deploy anything because the type didn't exist previously", with a reference to Vortex issue 13376 (`cp2077-ext/src/index.ts:401-404`).
- The commented-out registration would have been `registerModType("V2077_REDmod", 100, () => true, () => "", test = any instruction with key V2077_mod_attr_mod_type and value.data === "V2077_REDmod", { name: "REDmod" })` (`cp2077-ext/src/index.ts:405-419`). It is **inactive**. Do not implement it.
- The game's deployment manifest is therefore the default-type one, `<game>\vortex.deployment.json` (core naming, `RS/extensions/mod_management/util/activationStore.ts:38-46`). The archive load order reads it (2C.6.5).

### 2C.6 Load orders

#### 2C.6.1 What is registered

**The REDmod load order registration object** (`cp2077-ext/src/index.ts:284-300`):

- `gameId: "cyberpunk2077"`.
- `usageInstructions`: see 2C.6.2.
- `validate`, `deserializeLoadOrder`, `serializeLoadOrder`: wrappers that build an API object on each call and forward to the REDmod orderer (`cp2077-ext/src/load_order.ts:722-784`).
- `toggleableEntries` is deliberately **not** set (commented out, `cp2077-ext/src/index.ts:290-293`). Core defaults it to `false`, so no checkboxes appear (`FBLO/views/LoadOrderPanel.tsx:100`).
- It is only built when both REDmodding and REDmodLoadOrder are enabled, which they are.

**Choosing the registrations by Vortex version** (`cp2077-ext/src/load_order.registrations.ts:8-36`):

- `supportsNamedLoadOrders(appVersion)` is true when either:
  - `appVersion === "1.0.0"` (dev builds), or
  - the version is 2.10 or later: split on `.`, then `major > 2 || (major === 2 && minor >= 10)`.
- **Without named load orders** (Vortex below 2.10): only the REDmod registration above is registered, as the game's primary load order. There is no archive load order and no sort action.
- **With named load orders** (Vortex 2.10+), two registrations, in this order:
  1. The REDmod registration plus `loadOrderId: "cyberpunk2077-redmod"`, `displayName: "REDmods"`, `priority: 2`, `adoptsLegacyOrder: true`, `conflictWinner: "first"`.
  2. The archive registration (`cp2077-ext/src/load_order.archive.ts:271-284`): `gameId: "cyberpunk2077"`, `loadOrderId: "cyberpunk2077-archive"`, `displayName: "Archives"`, `priority: 1`, `conflictWinner: "first"`, archive usage instructions, and the archive validate/deserialize/serialize. It sets no `toggleableEntries`, `clearStateOnPurge`, `noCollectionGeneration` or `condition`.
- **Core semantics** (context):
  - Neither registration is primary, because both have a `loadOrderId` (`FBLO/registry.ts:16-30`).
  - Tabs are sorted by `priority`: **Archives** first, **REDmods** second (`FBLO/registry.ts:55-66`).
  - Named orders are stored at `persistent.loadOrders[profileId][loadOrderId]`. The legacy/primary order is at `persistent.loadOrder[profileId]` (`FBLO/reducers/multiLoadOrder.ts:15-35`, `FBLO/reducers/loadOrder.ts:57-63`).
  - The REDmod order is the **adopter**. The first time it is read for a profile that has no named REDmod order, it starts as a copy of `persistent.loadOrder[profileId]` (`FBLO/adoption.ts:8-17`, `FBLO/handlers.ts:82-105`).
  - Neither registration has a `condition`, so both are always "in use" (`FBLO/handlers.ts:46-47`).

**The REDmod order the deployer uses** (`loadOrderFromVortexState`, `cp2077-ext/src/load_order.functions.ts:21-29`):

- It is `persistent.loadOrders[profileId]["cyberpunk2077-redmod"]`, falling back to `persistent.loadOrder[profileId]`, falling back to none (`[]`).
- It reads **Vortex state**, not the JSON file.

#### 2C.6.2 REDmod load order: building the list ("deserialize")

`compileDetesToGenerateLoadOrderUi` (`cp2077-ext/src/load_order.ts:372-462`). Despite the name, this does not just parse a file. It rebuilds the full list from the installed mods and uses the stored JSON only for positions (comment, `cp2077-ext/src/load_order.ts:355-370`). Steps:

1. **Check the game path.** `gameDirPath = settings.gameMode.discovered.cyberpunk2077.path` (`cp2077-ext/src/load_order.ts:171-183`). If it is undefined, reject with `NotFound("V2077 Load Order: Game not found")` (`cp2077-ext/src/load_order.ts:375-379`).
2. **Check the profile.** `activeProfile = selectors.activeProfile(state)`. If `activeProfile.gameId !== "cyberpunk2077"`, reject with `Error("V2077 Load Order: Invalid profile or wrong game, canceling: <JSON of profile>")` (`cp2077-ext/src/load_order.ts:381-386`).
3. **Read the stored order** from `<game>\V2077\Load Order\V2077-load-order-<profileId>.json` (`cp2077-ext/src/load_order.ts:143-149, 390-393`):
   - Reading first `stat`s the parent dir, then reads the file as UTF-8 (`cp2077-ext/src/installers.shared.ts:64-76`).
   - **Any read failure** (a missing file or a missing dir) gives an empty list. It logs warn `V2077 Load Order: Couldn't open load order file, proceeding with an empty list: <msg>` (`cp2077-ext/src/load_order.ts:245-253`).
   - **A decode failure** fails. This covers invalid JSON (`Failed to parse JSON: ...`) and schema mismatch (`Failed to decode load order: ...`) (`cp2077-ext/src/installers.types.ts:89-105`). The error is wrapped as `Couldn't decode load order file: ...` (`cp2077-ext/src/load_order.ts:254-260`). The function then:
     - logs error,
     - shows the dialog in 2C.11 ("Error Loading Stored Load Order"),
     - rejects (`cp2077-ext/src/load_order.ts:398-403`).
   - On success it uses `entriesInOrderWithEarlierWinning` (`cp2077-ext/src/load_order.ts:260-264`).
4. **Build the position index** `vortexId -> index in the stored entries`. The **last** stored entry with a given `vortexId` wins, so all modules of one mod share one index (`cp2077-ext/src/load_order.ts:269-281`).
5. **Collect the candidate mods:** all of `persistent.mods.cyberpunk2077` where `state === "installed"` and the mod-type attribute is `V2077_REDmod` (`cp2077-ext/src/load_order.ts:411-431`). For each mod:
   - Merge in its profile mod state, defaulting to `{enabled:false, enabledTime:0}` (`cp2077-ext/src/load_order.ts:283-300`).
   - Attach its stored index, if any.
6. **Emit one entry per element** of the mod's `V2077_mod_attr_redmod_info_array`, with `subModIndex` = the array index. A REDmod-typed mod with an empty array yields no entries (`cp2077-ext/src/load_order.ts:433-441`). Each entry (`cp2077-ext/src/load_order.ts:302-352`):
   - `id`: `<vortex mod id>` for `subModIndex == 0`, otherwise `<vortex mod id>-V2077-<subModIndex>`.
   - `modId`: `<attributes.modId>` (the **Nexus** mod id) with the same `-V2077-<n>` suffix rule, or `undefined` if the mod has no `attributes.modId`. Note: this is **not** the Vortex mod id that core documents for `modId` (`FBLO/types/types.ts:46-52`). See 2C.6.7.
   - `enabled`: the mod's enabled state in the active profile.
   - `name`: `"<marker> <redmodInfo.name> <redmodInfo.version> (from <renderModName(mod)> <vortexModVersion><variant>)"`, where:
     - `<marker>` is U+2705 (check mark) if enabled and U+1F6AB (prohibited sign) if disabled. Note: the extracted source contains these characters' UTF-8 bytes mis-decoded as Windows-1252, i.e. `âœ…` / `ðŸš«` (`cp2077-ext/src/load_order.ts:160-164`). The intended code points are derived by re-decoding those bytes.
     - `<vortexModVersion>` = `attributes.version`, else `0.0.1+V2077` (`cp2077-ext/src/load_order.ts:158, 315`).
     - `<variant>` = ` +<attributes.variant>` if set, else empty.
     - `renderModName` = `customFileName || logicalFileName || fileName || name`, else `installationPath` (`RS/extensions/mod_management/util/modName.ts:9-27, 40-48`).
   - `data`: `{ ownerVortexProfileId: <active profile id>, vortexId: <vortex mod id>, vortexModId: <attributes.modId as string or undefined>, vortexModVersion, vortexEnabled: <enabled>, redmodInfo: <the array element {name, version, relativePath, vortexModId}> }`.
7. **Sort** (`cp2077-ext/src/load_order.ts:443-449`, `cp2077-ext/src/load_order.types.ts:119-131`):
   - Primary key: the stored index. Entries with no stored index get `N`, the total number of entries, so they go at the back.
   - Secondary key: `basename(redmodInfo.relativePath)` (the module dir name), ascending by plain string (UTF-16 code unit) comparison.
   - The sort is stable (JS `Array.sort`).
8. **Remove `data.indexForSorting`** from every entry and return the array (`cp2077-ext/src/load_order.ts:451-461`).

**Usage instructions** shown beside the REDmod list (`cp2077-ext/src/load_order.ts:190-230`):

- Formatting: the text first has every run of 2+ newlines replaced by `\n[br][/br][br][/br]\n`. Then `heredoc` strips leading whitespace from each line, replaces a leading `|` with a space, and squashes 3+ newlines to 2 (`cp2077-ext/src/util.functions.ts:106-118`).
- Paragraph summary:
  1. Drag mods into order. They are deployed on the next Vortex deployment.
  2. Only order mods that need it or that conflict.
  3. Only REDmods are orderable, including converted archive mods. Click Refresh if a new install is missing.
  4. Enabled and disabled mods can both be ordered, but only enabled ones are in the REDmod deployment. Disabled ones keep their place unless uninstalled.
  5. Every non-REDmod archive mod loads before all REDmods, alphabetically, and the first mod to change a file wins. So an archive beats a REDmod, and the fix is right-click, `Convert to REDmod`.
  6. Converting rearranges the staging folder, and `Revert to archive mod` undoes it. It needs the free REDmod DLC and only works for archive-only mods.
  7. REDmods installed outside Vortex are not supported.
  8. The order saves automatically and is deployed when the game is started through Vortex. The game waits.
  9. REDmod deployment recompiles scripts each run, so the first launch after a change can take minutes.
  10. The REDdeploy tool deploys without starting the game.
  11. Changes made with command-line redMod.exe or WolvenKit are not reflected in Vortex.

#### 2C.6.3 REDmod load order: the stored JSON ("serialize")

`serializeNewLoadOrder(loadOrder)` (`cp2077-ext/src/load_order.ts:649-698`). Steps:

1. If the game path is undefined, log error and reject with `NotFound("Game Not Found.")` (`cp2077-ext/src/load_order.ts:653-658`).
2. If `loadOrder` is undefined or empty, log info and **resolve without writing**, so an existing file is left untouched (`cp2077-ext/src/load_order.ts:660-663`).
3. `loID = Date.now()`. Build the file object from the entries' `data` (`cp2077-ext/src/load_order.ts:469-502, 671-674`).
4. Write it atomically (`writeFileAtomically`, `cp2077-ext/src/load_order.ts:516-532`):
   1. `stat(<dir>)`, which fails if `V2077\Load Order` does not exist. Setup creates that dir (2C.3).
   2. Write `<file>.<loID>.tmp` as UTF-8.
   3. `rename` it to `<file>`.
   - Error text: `Couldn't write <basename>` or `Couldn't write <basename> (<errno code>)`.
5. On failure, log error and show the notification `V2077-notify-error-loadorder-write-failed` (2C.11) (`cp2077-ext/src/load_order.ts:687-695`).
   - The function returns the result of calling a `TaskEither`, which is a promise that **resolves** to an `Either` and never rejects (`cp2077-ext/src/load_order.ts:697`). Derived: core sees success either way, so the only signal is the extension's notification.

**File path:** `<game>\V2077\Load Order\V2077-load-order-<Vortex profile id>.json` (`cp2077-ext/src/load_order.ts:143-149`, `cp2077-ext/src/redmodding.metadata.ts:11`).

**Format.** UTF-8, `JSON.stringify(obj, null, 2)`: 2-space indent, `\n` newlines, no trailing newline, and properties whose value is `undefined` omitted (`cp2077-ext/src/load_order.types.ts:91-92`, `cp2077-ext/src/util.functions.ts:40`). Key order follows object construction (`cp2077-ext/src/load_order.ts:472-480, 496-501`):

```json
{
  "loadOrderFormatVersion": "1.0.0",
  "ownerVortexProfileId": "<profile id>",
  "generatedAt": "<new Date(loID).toISOString(), e.g. 2025-01-31T12:34:56.789Z>",
  "entriesInOrderWithEarlierWinning": [
    {
      "vortexId": "<entry.data.vortexId>",
      "vortexModId": "<entry.data.vortexModId; omitted when undefined>",
      "vortexModVersion": "<entry.data.vortexModVersion>",
      "redmodName": "<entry.data.redmodInfo.name>",
      "redmodVersion": "<entry.data.redmodInfo.version>",
      "redmodPath": "<entry.data.redmodInfo.relativePath, e.g. mods\\SomeMod>",
      "enabled": "<entry.data.vortexEnabled (boolean)>"
    }
  ]
}
```

- `enabled` comes from `data.vortexEnabled`, which is the mod's profile state captured when the list was built. It is **not** taken from the load order entry's own `enabled` (`cp2077-ext/src/load_order.ts:479`).
- **Decoding schema** (io-ts, extra keys tolerated) (`cp2077-ext/src/load_order.types.ts:62-88, 95`):
  - `loadOrderFormatVersion` must be exactly `"1.0.0"`.
  - `generatedAt` and `ownerVortexProfileId` are strings.
  - Each entry requires `vortexId`, `vortexModVersion`, `redmodName`, `redmodVersion`, `redmodPath` (strings) and `enabled` (boolean). `vortexModId` is optional.
- The file stores order and enabled state only. Nothing reads `ownerVortexProfileId` or `generatedAt` back, except a log line (`cp2077-ext/src/load_order.ts:261`).

**Never serialized:** `encodeModList` / `decodeModList` / `ModListType` are defined but unused for writing. They encode or decode a full `LoadOrder` object, not a list (`cp2077-ext/src/load_order.types.ts:99-111`).

#### 2C.6.4 REDmod load order: validate

`validate` always resolves `undefined` (pass) and logs debug (`cp2077-ext/src/load_order.ts:707-714`).

#### 2C.6.5 Archive load order (`cyberpunk2077-archive`, Vortex 2.10+ only)

**On-disk file:** `<game>\archive\pc\mod\modlist.txt` (`cp2077-ext/src/load_order.archive.ts:55-56, 115-121, 168`).

- Lines are archive **file names** (no directories), in load order, joined with `\r\n`, UTF-8, no trailing newline (`cp2077-ext/src/load_order.archive.ts:174-176`, `cp2077-ext/src/load_order.ts:141`).
- A code comment says the game loads the listed archives first, in that order, then the rest (`cp2077-ext/src/load_order.archive.ts:55`). How the game orders the unlisted rest is not in source, beyond the instruction text saying "alphabetically".

**Deserialize** (`cp2077-ext/src/load_order.archive.ts:189-190, 147-154`):

1. Read the archive dir `<game>\archive\pc\mod`. If the game path is undefined, throw `NotFound("Game not found")` (`cp2077-ext/src/load_order.archive.ts:115-121`).
2. **Archive names** (`cp2077-ext/src/load_order.archive.ts:123-133`): `readdir(dir)`, keeping names whose extension equals `.archive` case-insensitively.
   - Only the top level, no recursion. `.xl` files are not included.
   - ENOENT gives `[]`. Other errors are rethrown.
3. **Modlist** (`cp2077-ext/src/load_order.archive.ts:135-145`): read `modlist.txt` as UTF-8, split on `/\r?\n/`, trim each line, drop empty lines.
   - ENOENT gives `undefined` (no modlist). Other errors are rethrown.
4. **Owning mod per archive** (`cp2077-ext/src/load_order.archive.ts:179-187`): load the default-mod-type deployment manifest (`getManifest(api, "", "cyberpunk2077")`).
   - For each manifest file whose `dirname(relPath) + "\"` equals `archive\pc\mod\` (case-insensitive, normalized), map `lowercase(basename(relPath))` to `file.source`.
   - Core documents `source` as the mod the file came from, i.e. its staging folder name (`RS/extensions/mod_management/types/IDeploymentMethod.ts:44-52`).
5. **Build the order** (`archiveLoadOrderFrom`, `cp2077-ext/src/load_order.archive.ts:86-105`):
   1. `onDisk` maps each lowercased name to its real on-disk name.
   2. `listed` is an insertion-ordered set. For each modlist line in order, it gets the on-disk name matched case-insensitively. Lines with no file are skipped, and duplicates collapse to the first occurrence.
   3. `unlisted` = on-disk names not in `listed`, sorted with default JS sort (UTF-16 code units, case-sensitive).
   4. Start with `inOrder = [...listed]`. For each unlisted name, in sorted order, insert it at `slotFor(inOrder, name)` (`cp2077-ext/src/load_order.archive.ts:71-83`):
      - If some names in `inOrder` are `< name`: take the greatest of them (the predecessor) and insert at `indexOf(predecessor) + 1`.
      - Else, if `inOrder` is empty: insert at 0.
      - Else: insert at `indexOf(min(inOrder))`, i.e. just before the smallest name.
   5. Each entry is `{ id: <file name>, name: <file name>, enabled: true, modId: <the source mapped from the lowercased name, or undefined for unmanaged archives> }` (`cp2077-ext/src/load_order.archive.ts:61-69`).
   - So **only archives present on disk** (deployed or unmanaged) appear.

**Serialize** (`writeArchiveModList`, `cp2077-ext/src/load_order.archive.ts:163-177, 192-196`):

1. `modListFor(loadOrder)` takes `ids = entries.map(e => e.id)` (`cp2077-ext/src/load_order.archive.ts:107-113`).
   - If the ids are non-decreasing (`ids[i-1] <= ids[i]` by JS string comparison), the order is the default, so the result is `undefined` and the file is `rm(..., {force:true})`'d. No error is raised if it is absent.
   - Otherwise:
     1. Write `modlist.txt.<Date.now()>.tmp` (UTF-8, ids joined by `\r\n`).
     2. Rename it to `modlist.txt`.
   - There is no dir `stat` beforehand. If `archive\pc\mod` is missing, the write rejects and core reports it (`FBLO/handlers.ts:176-184`).
2. `enabled` is not used. Every entry is written.

**Validate:** always `undefined` (`cp2077-ext/src/load_order.archive.ts:198-202`).

**Usage instructions** (`cp2077-ext/src/load_order.archive.ts:204-223`), same bbcode and heredoc formatting as 2C.6.2. Summary:

1. The game loads archives alphabetically by file name, which most setups need. Only change this when two archives conflict.
2. Drag to reorder. Higher in the list wins.
3. Every archive loads before every REDmod.
4. The order is written to `archive\pc\mod\modlist.txt` once it differs from alphabetical, and the file is removed when the order goes back.
5. Only deployed archives are listed. A newly deployed archive, including one from a re-enabled mod, goes in at its alphabetical place next to the archive it sorts beside.

**The "Sort Archives Alphabetically" action** (`cp2077-ext/src/load_order.archive.ts:225-269`):

- Registration: `registerAction("fb-load-order-icons", 100, "loot-sort", {}, "Sort Archives Alphabetically", onClick, condition)`. The condition is `instanceIds?.[0] === "cyberpunk2077-archive"`, i.e. the action is shown only on the Archives tab.
- `onClick` shows a `question` dialog:
  - Title: `Sort Archives Alphabetically`.
  - Text (plain `text`, not markdown): `This puts the archives back in alphabetical order, which is the order the game uses on its own, and removes archive\pc\mod\modlist.txt. The order you set here is lost.`
  - Buttons: `Cancel`, `Sort Alphabetically`.
- On `Sort Alphabetically`:
  1. Compute `readDefaultArchiveLoadOrder`, which is the deserialize above with the modlist ignored, i.e. all archives sorted.
  2. Dispatch `setFBLoadOrder(activeProfileId, order, "cyberpunk2077-archive")`.
  3. Core's change handler then calls serialize, which removes `modlist.txt` (2C.6.6).
  - On error: `showErrorNotification("Failed to sort archives", error, { allowReport: false })`.

#### 2C.6.6 How Vortex core drives these callbacks (context for the rewrite)

- **Change handling.** When `persistent.loadOrders[activeProfile][id]` changes, core diffs the new order against the previous one.
  - An entry counts as "same" only if it has the same id at the same index with the same `enabled`.
  - Any add, remove or other difference triggers `serializeLoadOrder(next, prev)`, then `validate` (`FBLO/handlers.ts:156-185`, `FBLO/loadOrderDiff.ts:16-38`).
  - Nothing is written while a collection install session is active (`FBLO/handlers.ts:187-201`).
- **Read-back.** Core calls `deserializeLoadOrder`:
  - on page mount (`FBLO/handlers.ts:411-439`),
  - when the active profile changes and when all tools/the game have exited (`FBLO/handlers.ts:260-284`),
  - after each `did-deploy` and `did-purge` (`FBLO/handlers.ts:289-330, 477-482`).
- **After a deploy**, core dispatches `reconcileLoadOrder(stored, fromGame, mods)` (`FBLO/reconcile.ts:115-140`):
  - The result keeps the game-reported entries.
  - Entries that continue a stored entry keep the stored relative order. Matching is by `id`, else a unique key of `modId`+`name`, else Nexus `fileId`+`name`, else Nexus `modId`+`name`.
- **After a purge**, core dispatches the game's order, unless that order is empty (`FBLO/resolveLoadOrder.ts:5-13`).
- **Holds.** A purge "holds" the orders, and the next deploy restores them (`FBLO/handlers.ts:332-408`, `FBLO/hold.ts:5-28`).
  - For REDmod entries, `vortexModIdOf(entry) = entry.modId ?? entry.id`, which is the Nexus id when present (`FBLO/hold.ts:6`).
- **The REDmod JSON is written only by `serializeLoadOrder`.** The REDmod modlist (`V2077\modlist.txt`) is written only by the REDmod deployer (2C.7.4). The extension does not run redMod.exe on serialize or on Vortex deploy (2C.7.1).

#### 2C.6.7 Collections: export and apply

Core implements this; the extension registers nothing collection-specific and does not set `noCollectionGeneration`.

**Export.** When a collection is created, core takes, for each in-use load order (`FBLO/collections/loadOrder.ts:25-67`, `FBLO/util.ts:28-58`):

1. Call the extension's `deserializeLoadOrder()`.
2. Keep only entries where `mods[entry.modId]` exists and is not `type:"collection"`. Here `mods` is the collection's included mods, keyed by **Vortex mod id**.
3. Run `validate`.

The collection then stores:

- `loadOrder` = the legacy owner's entries. With named orders that is the REDmod adopter, so `loadOrder` = the REDmod entries.
- `fbLoadOrders` = `[{ id, entries }]` for every non-primary order, in tab order: `cyberpunk2077-archive` first, then `cyberpunk2077-redmod`.

**Derived consequences of the export filter:**

- Archive entries carry `modId` = the manifest `source` (staging folder) (2C.6.5). They pass the filter when that matches a Vortex mod id.
- REDmod entries carry `modId` = the **Nexus** mod id, with `-V2077-<n>` for sub-modules, or no `modId` at all (2C.6.2). They generally fail it, so the REDmod order would be exported empty.

**Apply** (on the installing machine). After the collection's mods are installed, `postprocessCollection` (`RS/extensions/collections/postprocessCollection.ts:155-183`, parser `FBLO/collections/loadOrder.ts:80-104`):

1. Applies the collection's mod rules.
2. Emits `deploy-mods` with `{isCollectionPostprocessCall:true}` and waits for it.
3. Calls the FBLO parser for profile `lastActiveProfileForGame("cyberpunk2077")`:
   1. `setFBLoadOrder(profileId, collection.loadOrder)` stores to the **primary** slot `persistent.loadOrder[profileId]`.
   2. For each `fbLoadOrders` element whose `id` is registered for the game, `setFBLoadOrder(profileId, entries, id)` stores to `persistent.loadOrders[profileId][id]`. Unknown ids are logged and skipped.
4. The change handler then calls the extension's serialize, writing the REDmod JSON and/or `archive\pc\mod\modlist.txt`, unless a collection install session is still active (`FBLO/handlers.ts:187-201`).
   - Whether the session is still active at this point is decided by the collections install flow (`RS/extensions/collections/util/InstallDriver.ts:168-190, 774-815`). That flow is outside this section.
   - The next `did-deploy` reconciles the stored order with what the extension reads back (2C.6.6).
5. When the REDmod deployer later runs, it uses `loadOrders[pid]["cyberpunk2077-redmod"] ?? loadOrder[pid]` (2C.6.1). It takes module folder names from `entry.data.redmodInfo.relativePath` and the enabled flag from `entry.data.vortexEnabled` (2C.7.4).
   - Derived: collection-applied REDmod entries therefore carry the **author's** `data`, including `vortexEnabled`, until a reconcile replaces them with locally built entries.
   - Reconcile matches REDmod entries by `id` (the author's Vortex mod id, so it differs per machine) or by `modId`+`name`. The name embeds the enabled marker, both versions and the display name (`FBLO/reconcile.ts:33-41`).
   - Archive entries match by file name `id`.

### 2C.7 REDmod deployment (running redMod.exe)

#### 2C.7.1 When it runs

- **Only two triggers.** Both funnel into `deployREDmodForCurrentLoadOrder(api, <game>)`:
  1. The **launch start hook**, when the game is started through Vortex (2C.7.2).
  2. The **REDdeploy tool** start hook (2C.7.3).
- `deployREDmodForCurrentLoadOrder` is called only from `cp2077-ext/src/tools.redmodding.ts:161, 242`. It is not run on `did-deploy`, on `will-deploy`, or on serialize. The extension's `did-deploy` handler only emits `discover-tools` (`cp2077-ext/src/index.ts:374-384`).
- **One deploy at a time.** Deploys run through a FIFO queue, `vortexUtil.makeQueue()`, enqueued with `tryOnly = false`. Each deploy reads the load order that is current **when it starts** (`cp2077-ext/src/load_order.ts:616-624`, `RS/util/util.ts:196-227`).
- **There is no timeout** (`cp2077-ext/src/redmod.deploy.ts:108-134`).
- **Hook ordering vs Vortex.** Core runs start hooks in ascending priority (`RS/ExtensionManager.ts:1230-1243, 2303-2330`). The extension's hooks (40, 41) therefore run **before** core's `check-deployment` hook (100), the one that offers a pending Vortex deployment (`RS/extensions/mod_management/index.ts:2396-2398`, `RS/extensions/mod_management/preStartDeployHook.ts:83-87`).

#### 2C.7.2 Launch hook `V2077-redmod-deploy-on-launch` (priority 41)

Source: `cp2077-ext/src/tools.redmodding.ts:204-263`. The hook receives `{executable, args, options}`:

1. If the **active profile's** `gameId !== "cyberpunk2077"`, return the input unchanged (`cp2077-ext/src/tools.redmodding.ts:220-225`).
2. Let `gameDir = discoveryByGame(state, "cyberpunk2077")?.path`. If it is undefined, or the call does not launch the game, return the input unchanged (`cp2077-ext/src/tools.redmodding.ts:227-232`).
   - "Launches the game" (`cp2077-ext/src/tools.redmodding.ts:183-193`) means either:
     - `lowercase(path.win32.relative(gameDir, executable))` equals `bin\x64\cyberpunk2077.exe` or `redprelauncher.exe`, or
     - `args` contains an element exactly equal to `/gameId=1423049311`. This is how core starts a game through GOG Galaxy: `["/command=runGame", "/gameId=<appid>", "path=\"...\""]` (`RS/util/GOGLauncher.ts:117-120`).
   - So the game itself, the `Launch Game with REDmods Enabled` tool and the `REDLauncher` tool all trigger it.
3. If `redmodToolingIsInstalled(gameDir)` is false, log info `... REDmod tooling isn't installed, launching without deploying` and return the input unchanged (`cp2077-ext/src/tools.redmodding.ts:234-237`).
4. Log `Deploying REDmods before launch` and `await deployREDmodForCurrentLoadOrder(api, gameDir)`.
   - **On success:** return the input unchanged, and the game launches.
   - **On failure:**
     1. Log error.
     2. Show notification `V2077-notify-error-redmod-deployment-failed` with its message overridden to `The game wasn't started: <reason>`.
     3. **Throw `UserCanceled("REDmod deployment failed, so the game wasn't started.")`**. Core then aborts the launch quietly (`cp2077-ext/src/tools.redmodding.ts:239-261`, `RS/ExtensionManager.ts:2311-2314`, `RS/util/StarterInfo.ts:332-333`).
     - Comments: UserCanceled is used because a launcher route would report any other error and still start the game, and the notification is the only feedback (`cp2077-ext/src/tools.redmodding.ts:248-257`).

#### 2C.7.3 Manual tool hook `V2077-tools-redMod-hook` (priority 40)

Source: `cp2077-ext/src/tools.redmodding.ts:113-171`. The hook is reached when the user starts the `REDmod Deploy Latest Load Order` tool:

1. Resolve `gameDir` from `settings.gameMode.discovered.cyberpunk2077.path`. It must be a non-empty string (`cp2077-ext/src/state.functions.ts:33-47`).
   - If it can't be resolved, log warn and return the input **unchanged** (`cp2077-ext/src/tools.redmodding.ts:127-135`). Derived: Vortex would then run redMod.exe with the placeholder argument.
2. Only act if all of these hold (`cp2077-ext/src/tools.redmodding.ts:137-145`). Otherwise return the input unchanged:
   - `executable === path.win32.join(gameDir, "tools\redmod\bin\redMod.exe")`, an exact, case-sensitive string comparison;
   - `args.length === 1`;
   - `args[0] === "V2077-tools-redMod-will-generate-params-later"`.
3. If there is no active profile, reject with `ProcessCanceled("V2077 REDdeploy hook: no active profile, cannot deploy load order")` (`cp2077-ext/src/tools.redmodding.ts:150-158`).
4. `await deployREDmodForCurrentLoadOrder(api, gameDir)`. **Success or failure**, log and return the dummy run parameters (`cp2077-ext/src/tools.redmodding.ts:65-73, 160-169`):

   ```
   { executable: "cmd.exe", args: ["/c", "echo", ""], options: { shell: true, detach: true, expectSuccess: true } }
   ```

   - Vortex then runs that harmless command instead of redMod.exe. Failures are reported only through the deployer's own notification (2C.7.4).
   - Derived: the replaced `options` drop `suggestDeploy`, `onSpawned` and `onExit`. Core's `check-deployment` hook therefore does not prompt for this tool (`RS/extensions/mod_management/preStartDeployHook.ts:83-87`). The working directory and environment core computed before the hooks still apply (`RS/ExtensionManager.ts:2353, 2370-2380, 2392-2397`).
5. This hook checks neither the active game nor REDmod tooling. The deployer itself returns early if the active profile is not Cyberpunk's (2C.7.4, step 1).

#### 2C.7.4 The deploy algorithm (`deployREDmodLoadOrder`)

Source: `cp2077-ext/src/load_order.ts:544-614`:

1. If `activeProfile.gameId !== "cyberpunk2077"`, log warn `... isn't the active game, not deploying` and **resolve** without doing anything (`cp2077-ext/src/load_order.ts:548-554`).
2. `vortexLoadOrder = loadOrderFromVortexState(state, activeProfile)`, else `[]` (2C.6.1) (`cp2077-ext/src/load_order.ts:556-559`).
3. `loID = Date.now()`. Build the V2077 load order from the entries (`cp2077-ext/src/load_order.ts:561-564`).
   - Each entry must have `data` with `redmodInfo`. Derived: an entry without `data` throws a `TypeError` here, before the `try`, so no activity or failed notification comes from this function. The launch hook still catches it (`cp2077-ext/src/load_order.ts:469-480, 563-574`).
4. If there are no entries, log warn and show notification `V2077-notify-warn-redmod-deployment-default` ("REDmod DEFAULT Deployment Started!"). **Continue anyway** (`cp2077-ext/src/load_order.ts:566-569`).
5. Log info, then show the **activity** notification `V2077-notify-activity-redmod-deploying` (`cp2077-ext/src/load_order.ts:571-572`).
6. Inside `try` (`cp2077-ext/src/load_order.ts:574-604`):
   1. `modListPath = <game>\V2077\modlist.txt`.
   2. `nextModList` = for each entry in order where `enabled === true` (i.e. `data.vortexEnabled`), `basename(redmodPath)`, the module folder name under `mods\` (`cp2077-ext/src/load_order.ts:505-513`).
   3. `previousModList` = the existing file, read as UTF-8, split on `/\r?\n/`, empty lines dropped. ENOENT gives `[]`. Any other read error gives `undefined`, meaning "unknown" (`cp2077-ext/src/load_order.ts:534-542, 578`).
   4. Write `nextModList.join("\r\n")` atomically: `stat` the dir `<game>\V2077`, write `modlist.txt.<loID>.tmp`, rename. A comment says redMod only reads the modlist with Windows line endings. On failure, throw (`cp2077-ext/src/load_order.ts:580-586, 516-532`).
      - With zero enabled entries, an **empty** file is written. What redMod.exe does with an empty `-modlist` is not in source; the notification text says "everything in `mods/`" (`cp2077-ext/src/ui.notifications.ts:125`).
   5. If `previousModList === undefined`, or `redmodDeployedFilesNeedRebuilding(previous, next)`, remove the deployed REDmod files (`cp2077-ext/src/load_order.ts:588-591`, `cp2077-ext/src/redmod.deploy.ts:80-105`):
      - `redmodDeployedFilesNeedRebuilding` is true when the two lists contain the same names (compared sorted) **and** differ in order. A code comment says redMod does not notice a pure reordering.
      - Removal: `fs.remove(<game>\r6\cache\modded)` then `ensureDirWritable(<game>\r6\cache\modded)`. A failure only logs warn `Unable to remove deployed REDmod files, deploying anyway`.
   6. `{exitCode, output} = await runREDmodDeploy(api, <game>)` (2C.7.5).
   7. If `output` is non-empty, log it at `debug` when exit 0, otherwise `warn` (`cp2077-ext/src/load_order.ts:595-597`).
   8. If `exitCode !== 0`, throw `Error(redmodFailureReason({exitCode, output}))` (2C.7.6). A `null` exit code (killed by signal) also counts as failure.
   9. On success, log info and show `V2077-notify-success-redmod-deployment-succeeded`.
7. In `catch`: `reason = error.message`, or the string itself, or `unknown error` (`cp2077-ext/src/util.functions.ts:49-55`). Then:
   1. Log error.
   2. Show `V2077-notify-error-redmod-deployment-failed` with the message overridden by `reason`. An empty reason keeps the default message (`cp2077-ext/src/ui.notifications.ts:157-160`).
   3. **Rethrow** (`cp2077-ext/src/load_order.ts:605-610`).
8. In `finally`: dismiss the activity notification (`cp2077-ext/src/load_order.ts:611-613`, `cp2077-ext/src/ui.notifications.ts:187-189`).

#### 2C.7.5 redMod.exe command line

Source: `cp2077-ext/src/redmod.deploy.ts:46-57, 107-134`.

- **Executable:** `<game>\tools\redmod\bin\redMod.exe`.
- **Arguments** (an argv array, in this order; no shell, so no quoting is applied):
  1. `deploy`
  2. `-reportProgress`
  3. `-root`
  4. `<game>`, as a separate argv element. A comment says redMod takes the root as a separate argument and every other flag with `=`.
  5. `-rttiSchemaPath=<game>\tools\redmod\metadata.json`
  6. `-modlist=<game>\V2077\modlist.txt`
- **Spawn options:** `child_process.spawn(exe, args, { cwd: <game>\tools\redmod\bin, windowsHide: true })`. No shell, so there is no console window and no command-line length cap (comment). Environment is inherited (not set explicitly).
- **Output:** stdout and stderr chunks are appended in arrival order into one string. On `close`, resolve `{ exitCode, output: joined.trim() }`. A spawn `error` event (e.g. a missing exe) rejects, which the deployer treats as a failure with that error's message.
- Before spawning, it logs debug `Running <exe> <args joined by space>`.
- The mods passed to redMod are exactly the lines of `V2077\modlist.txt`: enabled module folder names in load order, earlier wins (the JSON key `entriesInOrderWithEarlierWinning`, `cp2077-ext/src/load_order.types.ts:84`).

#### 2C.7.6 Failure reason parsing

`redmodFailureReason({exitCode, output})` (`cp2077-ext/src/redmod.deploy.ts:24-44`):

1. If `exitCode === 0xC000013A` (STATUS_CONTROL_C_EXIT), the reason is `REDmod was interrupted`.
2. Otherwise:
   1. Split `output` on `/\r?\n/` and trim each line.
   2. Find the first line exactly equal to `Commandlet deploy has failed.`.
   3. Take the last non-empty line **before** it. If that line is not found, there is no candidate.
3. If there is no candidate, or the candidate starts with `[DEPLOY]`, the reason is `REDmod exited with code <exitCode>`. Otherwise the reason is the candidate line.

#### 2C.7.7 REDmod tooling detection and the "DLC missing" prompt

- **`redmodToolingIsInstalled(<game>)`** is true only if both `<game>\REDprelauncher.exe` and `<game>\tools\redmod\bin\redMod.exe` can be `stat`ed (`cp2077-ext/src/redmod.deploy.ts:59-78`). It is used by:
  - setup and the `mods-enabled` handler (2C.3, 2C.9),
  - the launch hook (2C.7.2),
  - the Convert action (2C.8).
- **The DLC-missing notification** (`warnREDmoddingDlcIsMissing(api, storeId?)`, `cp2077-ext/src/redmodding.ts:52-103`):
  - Store pages, keyed by Vortex store id. The comment explains that store pages are used because launcher protocols open an empty page and report success either way:
    - `epic`: name `the Epic Games Store`, URL `https://store.epicgames.com/en-US/p/cyberpunk-2077`
    - `steam`: name `Steam`, URL `https://store.steampowered.com/app/2060310/Cyberpunk_2077_REDmod/`
    - `gog`: name `GOG`, URL `https://www.gog.com/en/game/cyberpunk_2077_redmod`
    - Any other id or no id: no name, URL `https://www.cyberpunk.net/en/modding-support`
    - Vortex store ids are `steam`, `gog`, `epic` (`RS/util/Steam.ts:30`, `RS/util/GOGLauncher.ts:14`, `RS/util/EpicGamesLauncher.ts:15`).
  - The notification:
    - id `V2077-notify-warn-redmod-dlc-missing`, type `warning`, title `REDmod is not installed` (`cp2077-ext/src/ui.notifications.ts:92-100`).
    - Message when the store name is known: `You have REDmods installed, and they won't load without the free REDmod DLC. You can get it from <name>.`
    - Otherwise the default message: `You have REDmods installed, and they won't load without the free REDmod DLC. You can get it from wherever you bought the game.`
    - One action, `Get REDmod`, which opens the URL in the default browser (errors ignored) and dismisses the notification.
  - Callers:
    - setup and `mods-enabled`, with the detected store (2C.3);
    - the Convert action, with **no** store id, so it always uses the cyberpunk.net URL and the default message (`cp2077-ext/src/redmod.conversion.actions.ts:436-440`).
- There is no store-specific DLC install call and no protocol handler. Only the web URLs above (`cp2077-ext/src/redmodding.ts:52-53`).

### 2C.8 REDmod conversion (archive mod ⇄ REDmod)

**When it runs.** Only on demand, from two mod actions (`cp2077-ext/src/index.ts:326-348`):

- `registerAction("mods-action-icons", 300, "swap", {}, "Convert to REDmod", (modIds) => convertArchiveModsToREDmods(api, modIds), canConvertToREDmod)`
- `registerAction("mods-action-icons", 301, "undo", {}, "Revert to archive mod", (modIds) => revertREDmodsToArchiveMods(api, modIds), canRevertToArchiveMod)`
- The old automatic "convert on install" behaviour is retired. Its setting key is deleted by the migration (2C.2, step 10).

**Visibility conditions.** Every selected mod must pass, the selection must resolve to at least one mod, and the active game must be `cyberpunk2077` (`cp2077-ext/src/redmod.conversion.actions.ts:467-495`):

- **Convert:** `state === "installed"` and mod type is not `V2077_REDmod`.
- **Revert:** `state === "installed"`, mod type is `V2077_REDmod`, and either:
  - attribute `V2077_mod_attr_archive_conversion` is truthy, or
  - any `redmodInfo.version` contains `V2077RED` (the legacy autoconvert marker) (`cp2077-ext/src/redmod.conversion.actions.ts:94-96`, `cp2077-ext/src/redmod.conversion.ts:282-290`).

**Convert pre-check.** If the game path cannot be resolved or REDmod tooling is not installed, Convert logs warn, shows the DLC-missing notification (no store id) and stops (`cp2077-ext/src/redmod.conversion.actions.ts:421-440`). Revert has no such check.

**Planning a Convert, per mod.** Mods are processed in selection order. Missing ids are dropped (`cp2077-ext/src/redmod.conversion.actions.ts:82-89, 195-251`).

1. **Module name.** Start from `renderModName(mod)`, then (`cp2077-ext/src/redmod.conversion.ts:85-101`):
   - replace every one of `.<>:"/\|?*` with `_`;
   - collapse whitespace runs into one space;
   - trim.
   - If the result is empty, skip the mod with reason `Can't build a REDmod name out of '<name>'`.
2. **Make the name unique** (`cp2077-ext/src/redmod.conversion.ts:103-122`, `cp2077-ext/src/redmod.conversion.actions.ts:98-115, 214-218`):
   - Names already taken = `basename(relativePath)` of every REDmod info of every **other** mod of the game (mods in the current selection excluded), plus names claimed earlier in this selection.
   - Comparison is lowercased and path-normalized.
   - On a collision, try `<name> 2`, then `<name> 3`, and so on.
   - The chosen name is claimed immediately, before any await, so claims happen in selection order.
3. **Staging files.** Recursively list every non-directory file under the mod's staging dir (`getModInstallPath`), as paths relative to that dir (`cp2077-ext/src/redmod.conversion.actions.ts:91-92, 121-132`).
4. **`planConversionToREDmod(modId, name, version = attributes.version ?? "0.0.1+V2077", files)`** (`cp2077-ext/src/redmod.conversion.ts:149-217`, `cp2077-ext/src/redmod.conversion.actions.ts:73, 222-227`). The checks run in this order; the first failure skips the mod with the given reason:
   1. Any file not under `archive\pc\mod\` (case-insensitive prefix): `Only mods that are purely archives can be converted, and this one also has <files joined by ", ">`.
   2. Any file whose extension is not `.archive` or `.xl` (case-insensitive): `A REDmod's archives directory only takes .archive and .xl files, and this mod also has <files>`.
   3. No file whose extension is exactly `.archive` (case-sensitive comparison): `There are no .archive files here to convert`.
   4. If the checks pass, the plan is:
      - **Relocations:** each `archive\pc\mod\<rest>` moves to `mods\<name>\archives\<rest>`. Subdirectories under `archive\pc\mod` are preserved in `<rest>`.
      - **Generated file:** `mods\<name>\info.json` with content `JSON.stringify({ "name": <name>, "version": <version> }, null, 2)`.
      - **Deletes:** none.
      - **REDmod info:** `{ name, version, relativePath: "mods\<name>", vortexModId: <mod.id> }`.
5. **Attribute changes** for a successful plan (`cp2077-ext/src/redmod.conversion.actions.ts:237-244`):
   - `V2077_mod_attr_mod_type = {data:"V2077_REDmod"}`
   - `V2077_mod_attr_redmod_info_array = {data:[redmodInfo]}`
   - `V2077_mod_attr_archive_conversion = {data:true}`

**Planning a Revert, per mod** (`planRevertToArchiveMod`, `cp2077-ext/src/redmod.conversion.ts:226-276`, `cp2077-ext/src/redmod.conversion.actions.ts:253-288`):

1. The REDmod info array must have exactly one element. Otherwise skip with `Only a mod converted from a single archive mod can be reverted, and this one has <n> REDmods in it`.
2. Let `moduleDir = relativePath`, `archivesDir = moduleDir\archives`, `info = moduleDir\info.json`.
3. Files that are under neither `archivesDir\` nor `info` (case-insensitive): skip with `Only a converted archive mod can be reverted, and this one also has <files>`.
4. No files under `archivesDir\`: skip with `There are no archives in <archivesDir> to restore`.
5. The plan is:
   - **Relocations:** each `archivesDir\<rest>` moves to `archive\pc\mod\<rest>`.
   - **Deletes:** `[info]`.
   - **Attribute changes:** set all three attributes above to `undefined`, which deletes them.

**Running it** (`runStagingConversion`, `cp2077-ext/src/redmod.conversion.actions.ts:350-415`):

1. A module-level flag `conversionInProgress` allows only one conversion at a time.
   - If one is running, show notification `V2077-notify-warn-archive-conversion-busy` and return (`cp2077-ext/src/redmod.conversion.actions.ts:75-76, 355-358`).
2. Plan every selected mod. The plan is split into `planned` and `skipped` (mod + reason).
3. **If nothing can be planned:**
   - Show an `info` dialog, titled with the operation title (`Convert to REDmod` / `Revert to archive mod`).
   - Markdown body: `Nothing here can be changed:` + `\n\n` + (empty list) + `\n\nThese can't be changed and will be left alone:\n\n` + lines `- <mod name>: <reason>`.
   - Button `Close`. Then return (`cp2077-ext/src/redmod.conversion.actions.ts:294-313, 366-374`).
4. **Otherwise ask for confirmation** with a `question` dialog (`cp2077-ext/src/redmod.conversion.actions.ts:376-385, 442-459`):
   - Title: the operation title.
   - Markdown body: `<explanation>\n\n- <name>` (one line per planned mod), followed by the skipped section above if any mods were skipped.
   - Buttons: `Cancel` and `Convert` (or `Revert`).
   - Anything other than the confirm label returns without changes.
   - The explanation texts, summarised:
     - **Convert:** converting rearranges the mod in staging so REDmod loads it. That puts it in the load order and lets it override plain archive mods. Vortex will purge and redeploy. Ends with "These will be converted:".
     - **Revert:** reverting puts the archives back, takes the mod out of the load order, and it loads alphabetically again. Vortex will purge and redeploy. Ends with "These will be reverted:".
5. **Purge.** Emit `purge-mods` with `false` and wait for the callback (`cp2077-ext/src/redmod.conversion.actions.ts:389`).
6. **Apply each planned mod sequentially** (`cp2077-ext/src/redmod.conversion.actions.ts:315-341`, `cp2077-ext/src/redmod.conversion.ts:298-375`):
   1. **Staging changes**, with every path resolved under the mod's staging dir:
      1. Move each relocation in order. The move creates destination dirs.
      2. Write the generated files, creating their dirs, UTF-8.
      3. Delete the files to delete.
      - If any step throws, move the already-moved files back in reverse order and rethrow.
   2. **Clean up dirs.** Attempt `rmdir` on every directory the moves or deletes may have emptied: each source file's dir and all its parents up to the mod root, deepest (longest path) first. Errors are ignored, i.e. a non-empty dir is kept (`cp2077-ext/src/redmod.conversion.ts:305-331`, `cp2077-ext/src/redmod.conversion.actions.ts:150-156`).
   3. **Attributes.** Dispatch `setModAttribute("cyberpunk2077", mod.id, key, value)` once per attribute.
   4. A failure of this mod is recorded as `{mod, reason: String(err)}`, and processing continues with the next mod.
7. **Redeploy.** Emit `deploy-mods` and wait (`cp2077-ext/src/redmod.conversion.actions.ts:393`).
8. **Report the result:**
   - If any mod failed: `showErrorNotification("<title> didn't finish", "- <name>: <reason>\n...", { allowReport: false })` (`cp2077-ext/src/redmod.conversion.actions.ts:395-402`).
   - Otherwise: show `V2077-notify-success-archive-conversion-done` with message `<n> mod(s) changed - check the load order!` (`cp2077-ext/src/redmod.conversion.actions.ts:404-408`).
9. **Unexpected errors:** log and `showErrorNotification("<title> failed", err)`. The flag is always cleared (`cp2077-ext/src/redmod.conversion.actions.ts:409-414`).

Notes:

- Converted mods appear in the REDmod load order on its next rebuild, because they now have the REDmod type and info (2C.6.2).
- Core holds load orders across the purge and restores them after the deploy (`FBLO/handlers.ts:371-379, 383-408`).

### 2C.9 Other event handlers and pre-launch / post-deploy steps

- **`did-deploy`** (async handler, `cp2077-ext/src/index.ts:374-384`):
  - If `profileById(profileId).gameId === "cyberpunk2077"`, call `emitAndAwait("discover-tools", "cyberpunk2077")` **without awaiting it**, then resolve.
  - Core's `discover-tools` handler runs tool discovery for the game (`RS/extensions/gamemode_management/index.ts:1133-1135`). This lets tools installed by mods (e.g. CyberCAT's `requiredFiles`) become available after deploying.
  - Nothing else runs post-deploy. In particular, redMod.exe does not run (2C.7.1).
- **`mods-enabled`** `(modIds, enabled, gameId)` (`cp2077-ext/src/index.ts:386-397`):
  - Acts only if `gameId === "cyberpunk2077"`, `enabled === true` and the game is discovered.
  - Re-runs `wrappedPrepareForModdingWithREDmodding(discovery)`, i.e. step 2 of setup (2C.3): the dirs, the tooling check and the DLC-missing notification. It is not awaited.
  - The comment's reasoning is that enabling a mod can be when REDmods start to matter, while setup only runs on game activation.
- **`startup`** (once): logs `V2077 Vortex Extension Detes: <JSON {extensionId, extensionName, extensionVersion, featureSet}>`, found by case- and whitespace-insensitive match of the installed extension name to `Cyberpunk 2077` (`cp2077-ext/src/index.ts:114-130, 367-372`).
- **Pre-launch:** only the two start hooks of 2C.7 (`cp2077-ext/src/index.ts:270-282`).

### 2C.10 Settings (`views/settings.tsx`)

- **Registration:**
  - `registerSettings("V2077 Settings", component, undefined, visible, 51)`, where `visible` is true when `activeGameId === "cyberpunk2077"` (`cp2077-ext/src/index.ts:319-320`, `cp2077-ext/src/state.functions.ts:30`).
  - Translation namespaces `common`, `redmod-integration` (`cp2077-ext/src/views/settings.tsx:75-80`).
- **Store:**
  - The value lives at `settings.v2077.v2077_feature_redmod_fallback_install_anyways` (boolean), default `false`. A missing key reads as the default (`cp2077-ext/src/features.ts:91-93, 107-112`, `cp2077-ext/src/reducers.ts:13-22`).
  - Action `SET_REDMOD_FALLBACK_INSTALL_ALWAYS` with a boolean payload sets it (`cp2077-ext/src/actions.ts:12-16`, `cp2077-ext/src/features.ts:114-116`).
- **The one control** (`cp2077-ext/src/views/settings.tsx:36-73`):
  - A `Toggle`, checked = the setting, labelled `Don't prompt when reaching the fallback installer`.
  - It has a `More` help popover with id `red-fallback-install-setting` and title `Do NOT prompt on fallback installer`.
  - Help text summary (`cp2077-ext/src/views/settings.tsx:52-58`): normally, when the extension can't identify what is being installed, the user is told and can cancel or install anyway; this setting hides that prompt, at the risk of installing a badly packaged mod wrongly.
- **Effect:**
  - When the setting is true, the fallback-installer prompt is skipped and treated as "proceed" (`cp2077-ext/src/ui.dialogs.ts:205-212`).
  - The prompt's `Yes, Install And Don't Ask Again` choice sets it to true (`cp2077-ext/src/ui.dialogs.ts:27-31`, `cp2077-ext/src/installer.fallback.ts:109-112`). The fallback installer itself is covered in the installer section.
- There are **no** settings for REDmod deployment, the load order, autoconversion or the game path (not found in source). The retired key `v2077_feature_redmod_autoconvert_archives` is deleted by the migration (2C.2, step 10).

### 2C.11 Notifications and dialogs in this scope

Defined in `cp2077-ext/src/ui.notifications.ts:22-140`. They are sent with `api.sendNotification({id, type, title, message, actions})`, where `message` may be overridden (`cp2077-ext/src/ui.notifications.ts:142-185`).

| id | type | title | default message | overridden by |
|---|---|---|---|---|
| `V2077-notify-error-loadorder-write-failed` | error | `Writing Load Order to Disk Failed!` | `Couldn't write the new load order to disk. Check the log for details!` | never |
| `V2077-notify-warn-archive-conversion-busy` | warning | `Conversion Already Running` | `Wait for the conversion that's already running to finish` | never |
| `V2077-notify-success-archive-conversion-done` | success | `Conversion Complete` | `Your mods were converted - check the load order!` | `<n> mod(s) changed - check the load order!` |
| `V2077-notify-warn-redmod-dlc-missing` | warning | `REDmod is not installed` | see 2C.7.7 | the store name variant (2C.7.7), plus action `Get REDmod` |
| `V2077-notify-success-redmod-deployment-succeeded` | success | `REDmod Deployment Completed!` | `You're good to go, choom! The game will now pick up your newest enabled mods and load order!` | never |
| `V2077-notify-error-redmod-deployment-failed` | error | `REDmod Deployment Failed!` | `Oh no! Something went wrong with the REDmod deployment. Check the log for details!` | the failure reason (deployer). On a launch, sent a second time with `The game wasn't started: <reason>` under the same id |
| `V2077-notify-warn-redmod-deployment-default` | warning | `REDmod DEFAULT Deployment Started!` | ``There was no load order defined, running the default (everything in `mods/`)!`` | never |
| `V2077-notify-activity-redmod-deploying` | activity | `Deploying REDmods` | `redMod.exe is compiling your mods and load order. This can take a few minutes.` | never. Dismissed by id when the deploy ends |

**The dialog "Error Loading Stored Load Order"** (`cp2077-ext/src/ui.dialogs.ts:452-478`):

- Type `error`, markdown body, single button `Understood!`.
- Body summary: the stored load order in `<file path>` could not be loaded and must be fixed before continuing. If it was edited by hand, it must be valid JSON in the right format; otherwise it may be corrupted or the error may be transient. Suggested fix:
  1. Make sure the load order is correct in Vortex.
  2. Delete `<file path>`, or rename or move it.
  3. Move something in the load order, or restart Vortex.

The other dialogs in `ui.dialogs.ts` belong to installers and are out of this scope.

### 2C.12 Not found in source / open points

- No `registerModType`, so there are no mod-type ids, priorities, `getPath` or `test` functions (`cp2077-ext/src/index.ts:401-420`).
- No `requiresLauncher`, `requiresCleanup`, `deploymentGate`, `stopPatterns`, Xbox / Microsoft Store id or registry-based discovery in `registerGame` (`cp2077-ext/src/index.ts:228-252`).
- `tools.types.ts` (types `ToolSpec`, `ToolStartHook`, `MakeToolStartHookWithStateFunc`) is imported but not among the extracted sources. Its runtime shape can be read from usage: `{ tools, startHooks }` and `{ hookId, doActualWorkInTheHookAndReturnDummyParams }` (`cp2077-ext/src/index.ts:105-107, 274-276`).
- Image assets (`gameart.png`, `gameicon.jpg`, `REDLauncher.png`, `REDdeploy.png`, `SaveEditor.jpg`) are not in `src`.
- redMod.exe behaviour is not in source:
  - its handling of an empty `-modlist` file,
  - whether `-reportProgress` output is parsed (the extension only collects it),
  - how the game orders archives that `archive\pc\mod\modlist.txt` doesn't list.
- No timeout or cancellation exists for redMod.exe.
- Whether a collection install session is still active when the FBLO parser applies a collection's load orders (which decides whether serialization happens immediately) is part of the collections install flow and is not traced here.

---

## 3. Core install pipeline (Vortex `InstallManager`)

Conventions for this section:

- Paths are relative to the Vortex checkout `R`. `IM` = `src/renderer/src/extensions/mod_management/InstallManager.ts`. `MM/` = `src/renderer/src/extensions/mod_management/`. `RS/` = `src/renderer/src/`. `EXT/` = `extensions/` (bundled extensions at the repo root). Extension citations are `cp2077-ext/src/<file>:<line>`.
- "Staging" = the per-game mod folder (`installPathForGame`). "Temp" = the per-install extraction folder.
- All paths are Windows paths; Node's `path` is `path.win32`.
- Dialog buttons are listed in the order Vortex passes them. A button is "default" only where the source sets `default: true`.

### 3.1 Entry points and concurrency

| Entry | Where | Call |
|---|---|---|
| User or automation installs a finished download | `start-install-download` handler `onStartInstallDownload`, `MM/eventHandlers.ts:985-1107` | `install(downloadId, fullPath, download.game, api, {download, choices: options.choices, profileId: options.profileId}, processDependencies = true, enable = settings.automation.enable && allowAutoDeploy, callback, forcedGameId, options.fileList, options.unattended, options.forceInstaller, allowAutoDeploy)` (`MM/eventHandlers.ts:1089-1105`) |
| Collection member / dependency | `installModAsync`, `IM:7685-7755` | `install(downloadId, fullPath, downloadGame, api, {...modInfo, download}, processDependencies = false, enable = silent, cb, forceGameId, fileList, unattended = silent, forceInstaller = undefined, allowAutoDeploy = false, sourceModId, requirement)` (`IM:7730-7753`) |

- `start-install-download` preconditions: the download must exist (`DataInvalid("Unknown Download")` or notification "Unknown Download", `MM/eventHandlers.ts:995-1010`); its state must be `finished` (`DataInvalid("Download not finished (state: <state>), cannot install")` or notification "Download Not Ready", `:1012-1026`); `localPath` must be set (else "Download invalid" after `refresh-downloads`, `:1041-1051`). `fullPath = join(downloadPathForGame(state, convertedGameId), download.localPath)` (`:1053-1054`). It waits 100 ms, then `stat`s the file and requires `size > 0`; failure gives `DataInvalid("Download file not accessible for installation: ...")` or the notification "Download File Locked" (`:1056-1087`). `forcedGameId` = the active game if the download's game list contains it, else the converted first download game (`:1028-1039`). `allowAutoDeploy = options.allowAutoEnable !== false` (`:1089`).
- `installModAsync` (collection path): `modInfo = {choices: dep.installerChoices, patches: dep.patches}`, `fileList = dep.fileList` (`IM:2880-2892` with `silent = true`; `IM:6735-6744`). `fullPath = join(downloadPathForGame(state, convertedGameId || downloadGame[0]), download.localPath)`; if the converted id differs from the download's id and that file does not exist, the original-id folder is tried (`IM:7700-7728`). Missing download → `NotFound` (`IM:7697-7699`).
- **Concurrency.** The whole body of `install()` runs inside `mInstallLimit.do(...)` (`IM:1337`). `MAX_SIMULTANEOUS_INSTALLS = 5` (`IM:568`, limiter `IM:611-613`). Dependency installs additionally pass through `mDependencyPipelineLimit` of 10 (`IM:583`, `IM:6724`).

### 3.2 `install()` step by step: preflight

Signature: `install(archiveId, archivePath, downloadGameIds, api, info, processDependencies, enable, callback, forceGameId?, fileList?, unattended?, forceInstaller?, allowAutoDeploy?, sourceModId?, modReference?)` (`IM:1228-1244`).

1. `baseName = basename(archivePath, extname(archivePath)).trim()`, or `"EMPTY_NAME"` if that is empty (`IM:1245`). `dummyArchiveId = archiveId || "direct-install-" + shortid()` (`IM:1247`).
2. If `archiveId` names a download whose `state !== "finished"`, fail with `Error("Cannot install: download not finished (state: <state>)")`. Otherwise `modReference` defaults to `downloadToModRef(download)` (`IM:1313-1322`).
3. Profile: the `profileId` of an active `install-dependencies` / `install-recommendations` batch context, else the active profile (`IM:1329-1331`).
4. Inside the install slot (`IM:1337`): dismiss notification `ready-to-install-<archiveId or dummyArchiveId>` (`IM:1362`); `installProfile = currentProfile`; `modId = baseName` (provisional) (`IM:1363-1364`).
5. **Game id** (`IM:1405-1452`):
   - `forceGameId` if given, else `queryGameId(store, downloadGameIds, modId)`; then `convertGameIdReverse(knownGames, id)` (Nexus domain id to internal id), falling back to the raw id.
   - `undefined` → `ProcessCanceled("You need to select a game before installing this mod")`.
   - `"site"` and the archive is a Vortex extension download → keep `"site"`; later `emitAndAwait("install-extension-from-download", archiveId)` and stop with `UserCanceled` (`IM:1421-1431`, `IM:1503-1508`). This is how the real Cyberpunk extension itself gets installed (section 1.2).
   - An id with no registered game → use the current profile's game; no profile → `ProcessCanceled("You need to manage a game before installing this mod")` (`IM:1432-1446`).
   - No discovery path for the game → the same `ProcessCanceled` (`IM:1447-1452`).
   - If the game differs from the current profile's game, `installProfile = lastActiveProfileForGame(gameId)` and it is stored in the batch context; else if `info.profileId` differs from the current profile, `installProfile = info.profileId` (`IM:1453-1461`).
6. `await emitAndAwait("will-install-mod", gameId, archiveId, modId, fullInfo)` (`IM:1463-1469`).
7. **Hash.** If `fullInfo.download.fileMD5` and `fullInfo.download.size` are both set, reuse them; else `genMd5Hash(archivePath)` and merge `{download: {fileMD5, size}}` into `fullInfo` (`IM:1475-1501`).
8. **Install context.** `new InstallContext(gameId, api, unattended, notificationAggregator if sourceModId, sourceModId)`; `startIndicator(baseName)` adds notification id `install_<baseName>`, title `Installing {{ id }}`, message `Preparing`, type `silent` when unattended else `activity`, and starts activity `installing_<baseName>` (`IM:1509-1516`, `MM/InstallContext.ts:173-193`).
9. **Metadata lookup.** `lookupModMeta({fileMD5, fileSize, gameId})`; `metaLookupMatch(results, basename(archivePath), gameId)`; a match sets `fullInfo.meta` and completes `details.modReference` (`IM:1518-1538`).

### 3.3 Mod id (staging folder name) and name conflicts

**Mod id.** `modId = deriveModInstallName(baseName)` (`IM:1540`, `IM:5725-5727`). On Windows every character of `< > : " / \ | ? *` is replaced by `"_" + charCode + "_"` (for example `:` becomes `_58_`); nothing else changes (`MM/modIdManager.ts:1-30`). The second parameter is unused. So the staging folder name is the archive file name without its last extension. Typical Nexus file names look like `<name>-<modId>-<version>-<timestamp>`.

**Conflict loop** `checkNameLoop` (`IM:1546-1612`):

1. If the previous round chose `replace`, accept `testModId`.
2. `existingIds` = ids of mods whose `id === testModId` (`checkModNameExists`, `IM:5078-5084`), plus, unless the previous round chose `variant`, ids of mods whose `archiveId` equals this archive id (`checkModVariantsExist`, `IM:5069-5076`).
3. None → accept `testModId`.
4. Otherwise `queryUserReplace(api, existingIds, gameId, {...info, unattended, variantNumber: ++counter, fileList})` returns `{id, variant, enable, attributes, rules, replaceChoice}`. Then: `testModId = id`; `enable ||= choice.enable`; **only when no collection install session is active**, delete `fullInfo.choices` and `fullInfo.patches` and drop `fileList` (fresh installer run) (`IM:1597-1604`); `fullInfo.custom.variant = variant`; `rules = choice.rules`; `fullInfo.previous = choice.attributes`; loop.

**`queryUserReplace`** (`IM:5249-5685`):

- Only existing mods with `state === "installed"` count. If none are left, resolve `replace` with `modIds[0]` (`IM:5257-5279`).
- Batch context `install-mod` keyed by the existing mod's `archiveId`. If it is marked canceled → `UserCanceled`. A remembered `replace-or-variant` decision is reused without asking (`IM:5456-5501`).
- `isDependency = unattended && !modMatchesInstallSpec(mod, {installerChoices: choices, fileList, patches})` (`IM:5346-5352`).
- **Collection path (no remembered choice and `isDependency`)**, no dialog (`IM:5516-5561`):
  - If an existing variant is enabled in another profile of the same game, or the mod is used by another collection, **and** a collection session is active: automatic `variant` named `<collection mod's customFileName, trimmed, cut to MAX_VARIANT_NAME - len(variantNumber) + 1 chars>.<variantNumber>` (`MAX_VARIANT_NAME = 30`, `MM/constants.ts:17`), `preserveChoices: true`.
  - Otherwise automatic `replace` with `preserveChoices: true`.
- **Otherwise dialog** `"Install options"` (type question) (`IM:5357-5415`): bbcode `"{{modName}}" is already installed on your system.` (or, if `isDependency`, `... and is trying to be reinstalled as a dependency by another mod or collection.`) followed by `Would you like to:`. Radio choices: `replace` (preselected; text `Replace the existing mod` plus ` (recommended)` when `isDependency`; subtext `This will replace the existing mod on all your profiles.`) and `variant` (`Install as variant of the existing mod`). Checkboxes: `remember` = `Do this for all remaining reinstalls ({{count}} more)` when more than one item is left in the batch (`IM:5465-5474`); `preserveChoices` = `Pre-populate installer options from existing mod`, checked, when an existing mod has `installerChoices.options` (`IM:5503-5509`). Buttons `Cancel`, `Continue`. Cancel marks the batch canceled and rejects `UserCanceled`.
  - `variant` opens `"Install options - Name mod variant"`: text input `variant`, prefilled `"2"` (or the variant number when it is greater than 2), validated by `validateVariantName`, optional checkbox `Use this name for all remaining variants ({{count}} more)`, buttons `Cancel` / `Continue` (`IM:5283-5339`).
- **Applying `variant`** (`IM:5610-5645`): disable every existing id in the current profile (emitting `disabled` / `variant_replace` state events); new id = the **shortest** existing mod id with the same `archiveId`, plus `"+" + variant`; `enable` = true if any of them was enabled; `attributes` = `pick(mod.attributes, ["modId", "fileId", "installerChoices"])` when `preserveChoices`, else `{}`; `rules = []`.
- **Applying `replace`** (`IM:5646-5663`, `IM:5580-5608`): with several existing ids, dialog `"Select Variant to Replace"` lists them (`IM:5417-5447`). The chosen mod is removed with `emit("remove-mod", gameId, modId, cb, {willBeReplaced: true, reason: "profile_replace"})`; resolve `{id: <same id>, variant: <its variant>, enable: wasEnabled, attributes: omit(attributes, ["version", "fileName", "fileVersion"] + ["installerChoices" unless preserveChoices]), rules: mod.rules, replaceChoice: "replace"}`.

**Collection variant tag** (`IM:1629-1638`): when `sourceModId` is set (collection member) and no variant was chosen, `fullInfo.custom.variant = modName(collection mod)`. This is an attribute only; it does not change `modId`.

### 3.4 Previous version, dependents and version choice

1. `modInfo = filterModInfo(fullInfo, undefined)` (3.10.2). `fileId = modInfo.fileId ?? modInfo.revisionId`; it is a collection when `revisionId` is set (`IM:1644-1649`).
2. **`findPreviousVersionMod`** (skipped for collections) (`IM:5086-5120`). Candidates exclude mods of type `collection`. First choice: a mod whose `attributes.newestFileId !== attributes.fileId` and `newestFileId === fileId`. Else, when the Nexus mod id is known: a mod with the same `attributes.modId`, the same `logicalFileName` (only compared when the incoming one is set) and a different `fileId`.
3. **Dependents** (`IM:1664-1713`): other mods (except the source collection) with a non-ignored `requires` rule matching the previous version. Those whose rule is not id-only and does not match the new download (`lookupFromDownload`) are "broken" and trigger `queryIgnoreDependent`: dialog "Updating may break dependencies" with `Cancel` / `Ignore` (`IM:5122-5188`).
4. If `fullInfo.choices` is unset and `fullInfo.previous.fileId` equals the incoming file id, reuse `fullInfo.previous.installerChoices` (`IM:1715-1729`).
5. **`userVersionChoice`** (only when a previous version was found and there is an install profile) (`IM:1731-1783`, `IM:5196-5247`):
   - A remembered batch action is reused. Otherwise, with exactly one profile in total and an old mod that is not a collection → `Update all profiles` without asking.
   - Otherwise dialog titled with the old mod's name: `An older version of this mod is already installed. You can replace the existing one - which will update all profiles - or install this one alongside it. In the latter case both versions will be available and only the active profile will be updated. `; checkbox `Remember my choice`; buttons `Cancel`, `Update all profiles`, `Update current profile`.
   - `Update current profile` (`INSTALL_ACTION`, `IM:293`): `enable ||= wasEnabled`; the old mod is disabled in the install profile; `rules`, file `overrides` and `previous` come from the old mod; the new version gets its own id (`IM:1738-1751`).
   - `Update all profiles` (`REPLACE_ACTION`, `IM:294`): same carry-over; then `emit("remove-mod", gameId, oldId, cb, {willBeReplaced: true, reason: "version_update"})`; `modId = oldId` (the old staging folder name is reused); `enable ||= wasEnabled` (`IM:1752-1777`).

### 3.5 Staging layout

- **Staging root.** `installPathForGame(state, gameId) = getInstallPath(settings.mods.installPath[gameId], gameId)` (`MM/selectors.ts:15-42`). Pattern default `join("{USERDATA}", "{GAME}", "mods")`. Placeholders are case-insensitive: `{userdata}` = Vortex's userData path, `{username}` = OS user name, `{game}` = the game id. A result that is not absolute, or starts with a single `\` (drive-relative), is resolved against userData (`MM/util/getInstallPath.ts:9-42`). For Cyberpunk the default is `<userData>\cyberpunk2077\mods`.
- **userData** = Electron `app.getPath("userData")`, unless the `--user-data` command line argument is given or Vortex runs in multi-user (shared) mode, which uses `%ProgramData%\vortex` (`src/main/src/Application.ts:896-899`, `:1011-1018`). The concrete default folder name Electron derives for Vortex is **not found in source**.
- **Per install** (`IM:1792-1797`): `destinationPath = join(stagingRoot, modId)`; `tempPath = destinationPath + ".installing"`.
- **Mod record while installing.** `startInstallCB` adds `{id: modId, type: "", archiveId, installationPath: modId, state: "installing", attributes: {name: modId, installTime: new Date()}}` (`MM/InstallContext.ts:251-275`); `setInstallPathCB` sets `installationPath = basename(destinationPath)` (`MM/InstallContext.ts:344-348`).
- **Details passed to the installer** (`IM:1798-1811`, `IM:4402-4411`): `modReference`, `previousAttributes`, `stagingFolder` (= modId), `previousStagingFolder` (previous version's `installationPath` if a version choice happened), `archiveId`, `installId`, `hasInstructionsOverrideFile`, `hasCSScripts`, `hasXmlConfigXML`. The Cyberpunk pipeline ignores all of these (2A.1.5).

### 3.6 Extraction (`installInner`, `IM:4251-4448`)

1. **Avoid list.** If `extname(archivePath).toLowerCase()` is `.dll` (`FILETYPES_AVOID`, `IM:297-300`), fail with `ArchiveBrokenError(<file name>, "file type on avoidlist")` (`IM:4276-4279`).
2. **Extract** with `extractWithRetry` (`IM:4179-4246`):
   - Remove `tempPath` (stale leftovers), then `node-7z` `extractFull(archivePath, tempPath, {ssc: false}, progress, queryPassword)` (`IM:19`, `IM:4218-4221`). `ssc` is 7-Zip's case-sensitivity switch. The 7-Zip binary, its version and the exact command line node-7z builds are inside the npm package (a Nexus fork) and are **not found in source**. Required behaviour: extract every entry with its full relative path into `tempPath`.
   - **Retry**: if the result code is non-zero, or the call rejects, and any error text matches "file in use" (lowercased contains `being used by another process`, `locked by another process`, `denied`, `cannot open` or `can not open`), wait 1000 ms and retry, at most 3 retries (`IM:4145-4158`, `IM:4185-4199`, `IM:4226-4234`).
   - A rejection whose message is critical (contains `unexpected end of archive` or `error: data error`, and is not a file-in-use message) becomes `ArchiveBrokenError` (`IM:4160-4168`, `IM:4235-4239`).
3. **Non-zero exit code after retries** (`IM:4297-4313`): critical error line → `ArchiveBrokenError`; a line containing `not enough space` or `enospc` → `InsufficientDiskSpace(root of tempPath)` (`IM:4174-4177`); otherwise error dialog `Archive damaged "{{archiveName}}"`, bbcode `Encountered errors extracting this archive. Please verify this file was downloaded correctly.` plus the error list, buttons `Cancel` (→ `UserCanceled`), `Delete` (delete the archive file and its download entry, then `UserCanceled`) and `Continue` (omitted if any error contains `Can not open the file as archive`) (`IM:4484-4538`). This dialog is shown even for unattended installs.
4. **Password**: dialog `Password Protected` (type info), password input labelled `A password is required to extract this archive`, buttons `Cancel`, `Continue` (default) (`IM:4540-4568`).
5. **Progress**: phase `Extracting` during 7-Zip, then `Installing` (`IM:4266-4296`). The notification is updated when the phase changes or the percentage moves by at least 5 (`MM/InstallContext.ts:239-249`).
6. **File list** `buildFileList(tempPath)` (`IM:274-289`, walk `RS/util/walk.ts:22-74`): every entry relative to `tempPath`, `path.normalize`d (backslashes). Files as is; **every non-file entry (directories) gets a trailing `\`**. Order: the entries of a directory in `readdir` order, then each subdirectory's subtree in `readdir` order; no sorting. Entries are `lstat`ed, so a symlink is listed as a directory entry but not followed. Directories named `*.asar` are not descended into.
7. **FOMOD flags** (`IM:4317-4333`): `hasFomodSegment(file)` = some lowercased path segment equals `fomod`. `hasCSScripts` = a file with a fomod segment whose lowercased basename is `script.cs`. `hasXmlConfigXML` = basename `moduleconfig.xml` or `script.xml`.
8. **C# safety gate** (`IM:4335-4364`): if `hasCSScripts` and `modReference.repo.modId` is not in `getCSharpScriptAllowListForGame(gameId)`, dialog `Unsafe Mod Detected` with buttons `Cancel installation` (→ `UserCanceled`) and `Install anyway (unsafe)`. Not suppressed for unattended installs.
9. **Installer choice** (`IM:4366-4396`), see 3.7.
10. **Run the installer**: `installer.install(fileList, tempPath, gameId, progress, installChoices, unattended, archivePath, innerDetails)`; `installerId` is recorded (`IM:4416-4429`). Note that the second argument is the **temp** folder, `<staging>\<modId>.installing`; the Cyberpunk extension derives its `modInfo.name` from that path (2A.1.5, 2A.2.5).
11. **Override file**: if any file's basename is `vortex_override_instructions.json` and the installer did not copy it from that exact source, append `{type: "copy", source: "vortex_override_instructions.json", destination: "vortex_override_instructions.json"}` (`IM:4399-4401`, `IM:4434-4445`; constant `MM/constants.ts:3`).

### 3.7 Installer selection, as it applies to Cyberpunk

- Registry: `addInstaller` inserts and sorts by ascending priority (`IM:1087-1097`). `getInstaller` walks that list and returns the first whose `testSupported(fileList, gameId, archivePath, testDetails)` resolves `supported === true`; an `undefined` result is logged as "Buggy installer" and skipped (`IM:5687-5711`).
- `fileList` from a collection (`extractList`, non-empty) bypasses the registry: the **list installer** is used (`IM:4366-4368`; 3.7.1).
- `forceInstaller` (id) bypasses `getInstaller`, but the forced installer's own test must still pass (`IM:4378-4391`).
- No installer → `Error("no installer supporting this file")` (`IM:4393-4396`).

| Priority | Id | Test | Relevance for Cyberpunk |
|---|---|---|---|
| 0 | `nested_fomod` | a file whose `extname` is exactly `.fomod` | Installs the inner archive as a submodule (section 4.7) |
| 0 | `site-installer` | `gameId === "site"` | Extension downloads only |
| 5 | `collection` | `collection.json` present | Collection archives themselves (`RS/extensions/collections/index.ts:1068-1073`) |
| 10 | `fomod` (native XmlScript) | XML FOMOD present | Section 4 |
| 20 | `fomod` (IPC, C#) | `script.cs` FOMOD | Section 4.8 |
| **30** | **`V2077 Installer Pipeline`** | `gameId === "cyberpunk2077"` → always supported | **Every other Cyberpunk archive** (section 2) |
| 50 | `dinput` (`EXT/modtype-dinput/src/index.ts:95-101`) | a `dinput8.dll` anywhere | Never reached for Cyberpunk |
| 50 | manual installer | tier-0 games only (`MM/index.ts:2387-2390`) | Never reached |
| 100 | `fomod` (native Basic) | catch-all | Never reached |
| 1000 | `fallback` (`MM/util/basicInstaller.ts`) | always | Never reached |

#### 3.7.1 List installer (collection `fileList`)

`makeListInstaller(extractList, tempPath)` (`MM/listInstaller.tsx:33-100`), id `list-installer`:

1. Algorithm: xxh64 (digest as base64) only if **every** item has `xxh64` and **no** item has `md5`; otherwise MD5 for all items (`:37-48`).
2. Hash every extracted file (directory entries skipped) into `checksum → relPath`; with duplicate content the last file wins (`:63-72`).
3. For each list item in list order: a match gives `{type: "copy", source: <relPath>, destination: item.path}`; no match gives `{type: "error", source: "<item.path> (checksum: <hash>) missing", value: "warn"}` (non-fatal, 3.8 step 5) (`:77-94`).

This bypasses both FOMOD and the Cyberpunk pipeline entirely, so the collection author's recorded destinations are used verbatim.

### 3.8 Applying instructions (`processInstructions`, `IM:4859-5067`)

Instruction fields (`RS/types/IInstallResult.ts`): `type` ∈ `copy`, `mkdir`, `submodule`, `generatefile`, `iniedit`, `unsupported`, `attribute`, `setmodtype`, `error`, `rule`, `enableallplugins`; plus `path`, `source`, `destination`, `section`, `key`, `value`, `submoduleType`, `data`, `rule`. The Cyberpunk pipeline emits only `copy`, `mkdir` and `attribute` (2A.1.5).

1. `instructions === null` → `UserCanceled` (the installer already reported). Undefined or empty → `ProcessCanceled("Empty archive or no options selected")` (`IM:4875-4884`).
2. **Override instructions** from `vortex_override_instructions.json` (3.10.1) are dropped while the activity `installing_dependencies` runs, i.e. during collection installs (`IM:4886-4892`). Otherwise they are merged by key `(source ?? type).toUpperCase()`: an override replaces the instruction with the same key; extra overrides are appended unless a copy with the same destination already exists; `setmodtype` overrides require an existing mod type (`IM:4893-4952`).
3. **Validation** (`IM:4570-4601`, `IM:4958-4986`): for every instruction with a `destination`, strip one leading `\`, replace `/` with `\`, and require `isPathValid(dest, allowRelative = true)` (`RS/util/util.ts:590-609`): split on `\` after trimming trailing separators, drop `.` and `..` segments, allow a leading drive letter, and reject any segment that is empty, ends with a space or a dot, contains `/ ? * : | " < >`, or whose name without extension is a reserved device name (`CON PRN AUX NUL COM1-9 LPT1-9`, case-insensitive) (`RS/util/util.ts:510-564`). Any invalid destination → error notification "Invalid mod installer instructions" and `ProcessCanceled("Invalid installer instructions")`.
4. Group by `type`; unknown types are dropped (`IM:4603-4610`, groups `IM:260-272`).
5. `error` instructions → notification "Installer reported errors" listing their `source`. Any with `value === "fatal"` → `ProcessCanceled("Installer script failed: <sources joined by '; '>")` (`IM:4990-5022`).
6. `unsupported` → info notification "Installer unsupported" with a "More" dialog (`IM:4612-4658`).
7. Then, strictly in this order (`IM:5028-5066`):
   1. `mkdir`: `ensureDir(join(destinationPath, destination))` (`IM:4660-4664`).
   2. `copy`: `extractArchive` (below).
   3. `generatefile`: ensure the parent, write `data` to `join(destinationPath, destination)` (`IM:4666-4676`).
   4. `iniedit`: grouped per destination into `<destinationPath>\Ini Tweaks\From Installer [<basename>].ini` with `key = value` lines, enabled as INI tweaks (`IM:4799-4847`; `INI_TWEAKS_PATH`, `IM:291`). Not used by Cyberpunk.
   5. `submodule`: for each, extract `path` into `destinationPath + "." + shortid() + ".installing"`, run installer selection on it, process its instructions into the **same** `destinationPath` / `modId`, apply `submoduleType` as the mod type if set, then remove that temp folder (`IM:4678-4740`). Used by nested `.fomod` (4.7).
   6. `attribute`: `setModAttribute(gameId, modId, key, value)` for each (`IM:4742-4752`). The Cyberpunk REDmod installer uses this (2B.3).
   7. `enableallplugins`: attribute `enableallplugins = true` (`IM:4754-4764`).
   8. `setmodtype`: the **last** one wins (an error is logged if there are several) (`IM:4766-4784`).
   9. `rule`: `addModRule` for each (`IM:4786-4797`).

**`extractArchive`** (copy instructions) (`IM:7764-7876`):

1. Sort the copies by `destination` length, ascending.
2. Skip any copy whose `source` ends in `/` or `\` (logged as a warning).
3. `src = join(tempPath, source)`, `dst = join(destinationPath, destination)`. Create all distinct parent directories first (concurrency `min(64, max(4, 2 × CPU count))`).
4. **Hard-link** `src` → `dst` in parallel (concurrency `min(256, max(8, 8 × CPU count))`). On failure:
   - `ENOENT` (source missing): record it and continue. Afterwards one error notification "Invalid installer" lists the missing files ('The installer in "{{name}}" tried to install files that were not part of the archive...'). **The install still succeeds.**
   - `EISDIR` / `EEXIST`: remove `dst`, then copy.
   - `EXDEV` / `EPERM` / `EACCES` / `ENOTSUP`: copy.
   - Any other code: the install fails.
   - The copy helper swallows **every** copy error (it returns early for "same file" errors and has no rethrow for others) (`IM:7783-7795`). Derived: a failed fallback copy leaves the file missing without an error.
5. Derived consequences: one source may be linked to several destinations. Two copies with the **same destination** race: the second link hits `EEXIST`, deletes the first and copies its own source, so the survivor depends on completion order. Because `tempPath` and `destinationPath` are siblings on one volume, staging files are normally hard links of the extracted files; removing `tempPath` afterwards (3.10) leaves them as the only links.

### 3.9 Mod type

- After the installer returns, if the mod's `type` is still `""`, `determineModType(gameId, instructions)` runs: the game's supported mod types sorted ascending by priority, first whose `test(instructions)` is truthy wins; a throwing test is logged and skipped; no match → `""` (`IM:1843-1852`, `IM:4450-4482`). A later `setmodtype` instruction overrides this (3.8 step 7.8).
- **For Cyberpunk** (the extension registers none, 2C.5) the supported types are the bundled generic ones:
  - `dinput`, priority 100, "Engine Injector": test = some instruction has `destination === "dinput8.dll"` exactly (root of the mod, case-sensitive). Then dialog `Confirm mod installation` ("The mod you're about to install contains dll files that will run with the game...") with `Cancel` (→ `UserCanceled`, install canceled) / `Continue` (→ type `dinput`) (`EXT/modtype-dinput/src/index.ts:46-94`). Deploy path = game folder, `mergeMods: true`.
  - `enb`, priority 100: test always false (`EXT/modtype-enb/src/index.ts:51-102`).
  - `collection`, priority 200: test always false (`RS/extensions/collections/index.ts:846-857`).
  - So every Cyberpunk mod gets type `""`, except one with a root `dinput8.dll` destination, which gets `dinput` after the confirmation. Both deploy into the game folder (5.3).

### 3.10 Finalization

1. **Override file** (`IM:1857-1896`): if a `copy` instruction's source basename is `vortex_override_instructions.json`, that instruction is removed (the file is not installed), the file is read from `tempPath` as a JSON array of instructions, and entries of type `generatefile`, `unsupported` and `error` are discarded. The rest become override instructions (3.8 step 2). Read errors are logged and ignored.
2. `processInstructions` (3.8). Then, in a `finally`, `tempPath` is removed (`IM:1925-1931`).
3. `fullInfo.download` is refreshed from the current download state; `modInfo = filterModInfo(fullInfo, destinationPath)` (`IM:1933-1942`). `filterModInfo` runs all registered attribute extractors, sorted by **descending** priority, and `Object.assign`s their results in that order, so lower-priority extractors overwrite higher ones; nullish values are dropped (`MM/util/filterModInfo.ts`). Extractors: mod_management 150 (`MM/util/extractors.ts`: version, logicalFileName, rules, source, category, description, author, homepage, variant), collections 100, download_management 100 (fileName, fileMD5, fileSize, source, version, logicalFileName, modId, fileId, downloadGame) and 25 (`download.modInfo.custom`), nexus 50, upgrade 10 (category, customFileName, variant, notes, icon, color carried from the previous version).
4. `finishInstallCB("success", omit(modInfo, <attribute keys the mod already has>))` (`IM:1944-1950`): state `installed`; attributes `{installTime: now, category, version, fileId, newestFileId: fileId, changelog, endorsed: undefined, bugMessage: "", ...info}`; the download is marked installed for this mod (`MM/InstallContext.ts:277-306`). Derived: because existing keys are omitted, attributes written by `attribute` instructions during 3.8 (for example the Cyberpunk REDmod markers) are not overwritten by extractor output.
5. One batch: the carried `rules` (`addModRule`) and `setFileOverride(overrides)` (`IM:1951-1955`).
6. If there is an install profile and `enable` is true: `setModsEnabled(api, profileId, [modId], true, {allowAutoDeploy, installed: true, skipStateChangeEvent: true})` (`IM:1956-1965`).
7. `calculateModSize` (`IM:1966`, `IM:2541-2543`); callback with `modId`; `emit("did-install-mod", gameId, archiveId, modId, modInfo, dummyArchiveId)` (`IM:1967-1975`).
8. **Errors** (`IM:1978-2183`):
   - "Canceled" means: `UserCanceled`, `TemporaryError`, `ProcessCanceled`, a falsy error, message `"Canceled"`, or a stack starting with `UserCanceled: canceled by user` (`IM:1982-1989`). Note that the Cyberpunk extension rejects with plain `Error`s, so a user cancel inside its dialogs is reported as a failure (2A.1.7).
   - Always remove `destinationPath` (failure → "Failed to clean up installation directory ..."); `finishInstallCB("canceled" | "failed")`, which removes the mod record (`IM:1993-2024`, `MM/InstallContext.ts:307-313`).
   - `ArchiveBrokenError`: the download is marked `failed`; unless unattended, notification "Installation failed, archive is damaged" with actions `Delete` and `Delete & Redownload` (`IM:2034-2086`).
   - `InsufficientDiskSpace`: "Not enough disk space" (`IM:2130-2141`). `DataInvalid`: "The installer ... is invalid" (`IM:2097-2112`). Others: "Installation failed" with the error (`IM:2142-2183`).

### 3.11 What the collection driver adds after a member is installed

- When a member mod finishes installing, the collection driver stamps the member's install spec onto the mod in one batch: `setFileOverride(dependent.extra.fileOverrides)` and the attributes `installerChoices`, `patches`, `fileList`, plus the collection's reference tag appended to `referenceTag(s)` (`RS/extensions/collections/util/InstallDriver.ts:278-296`). These are what `modMatchesInstallSpec` compares on later passes (3.3).
- **Binary patches** (`RS/extensions/collections/util/binaryPatching.ts:196-267`), started without awaiting; deployment waits for pending patches (`:177-190`). For each `relPath → expectedCRC` in `patches`:
  1. Diff file `= <staging>\<collection mod installationPath>\patches\<member description>\<relPath>.diff` (`PATCHES_PATH = "patches"`, `RS/extensions/collections/constants.ts:21`). It must exist.
  2. `CRC32` of `<staging>\<mod installationPath>\<relPath>` as 8 uppercase hex digits, zero-padded (`RS/extensions/collections/util/fileCRC.ts:6-13`). Only if it equals `expectedCRC`: apply the patch into `<file>.patched` (BSDIFF40, implemented in the main process, `RS/extensions/collections/util/bsdiff.ts:14-16`, `src/main/src/bsdiff/host.ts:81`), delete the original, rename `.patched` over it. A CRC mismatch is only logged.
  3. Any failure → error notification "failed to patch"; after the loop the mod's `patches` attribute is cleared so a later pass reinstalls the member.
- After all members: rules, deployment and load orders are applied by the collection post-processing (6.6).

---

## 4. FOMOD installer

All paths are relative to `R` (the Vortex checkout). `src/renderer/src/` is abbreviated as `rs/` below
(for example, `rs/extensions/mod_management/InstallManager.ts` means
`src/renderer/src/extensions/mod_management/InstallManager.ts`). "IM" means
`rs/extensions/mod_management/InstallManager.ts`.

### 4.0 Scope and what is not in the source tree

- **The FOMOD engine is not in R.** XML parsing, schema validation, condition and dependency evaluation,
  step visibility, flag handling, file-list generation, stop-pattern/path-prefix logic and preset
  application all live in two npm packages:
  - `@nexusmods/fomod-installer-native` 0.13.4: a native Node addon (dependency `node-gyp-build`) used for XML
    fomods and for the "Basic" catch-all (`pnpm-workspace.yaml:36-37`, `pnpm-lock.yaml:6212-6214`,
    `pnpm-lock.yaml:14266-14268`; build artefacts under `node_modules/@nexusmods/fomod-installer-native/build` and `/bin`, `.github/actions/package/action.yml:118-119`).
  - `@nexusmods/fomod-installer-ipc` 0.13.4: a TypeScript client (`BaseIPCConnection`, transports, launchers)
    plus `ModInstallerIPC.exe` under `dist/`, used for C# `script.cs` fomods (`src/main/electron-builder.config.json:74`,
    `rs/extensions/installer_fomod_ipc/utils/VortexIPCConnection.ts:87-99`).
  - `node_modules` is absent from R. `vortex.sln:10-25` references the C# projects `FomodInstaller.Interface`, `ModInstaller`,
    `ModInstallerIPC`, `Utils`, `Scripting`, `XmlScript`, `CSharpScript` and `AntlrUtil` under
    `node_modules\fomod-installer\...`. None of those sources are present in R.
- In this spec, "not found in source" means the behaviour is decided inside those packages. R shows only
  how Vortex calls them, which is what 4.1 to 4.4 and 4.6 to 4.8 document.
- **The Cyberpunk 2077 game extension in R is a stub.** `extensions/games/game-cyberpunk2077/src/index.js:1-16` only calls
  `registerGameStub` with id `cyberpunk2077`, `queryModPath: () => "."` and a pointer to Nexus "site" mod 196.
  The real extension is downloaded at runtime. **Superseded by cp2077-ext (section 2):** the real extension registers
  exactly one Vortex installer, `V2077 Installer Pipeline`, at priority 30 (`cp2077-ext/src/index.ts:258-268`,
  `cp2077-ext/src/installers.ts:178`). It sets no `details.stopPatterns` (`cp2077-ext/src/index.ts:247-251`) and has
  no FOMOD-specific handling. Consequence: archives the native XmlScript tester accepts (priority 10) and archives
  containing a `.fomod` file (nested_fomod, priority 0) are installed by core and never reach the Cyberpunk pipeline;
  everything else is claimed by the pipeline at 30, so Basic (100) and fallback (1000) never run for Cyberpunk (2A.1.2).

### 4.1 Registration, priorities and installer selection

#### 4.1.1 How installers are ordered

- `InstallManager.addInstaller(id, priority, testSupported, install)` pushes the installer and sorts ascending by
  `priority` (IM:1087-1097). The lowest number is tried first (doc comment IM:1079-1081). `Array.prototype.sort` is stable,
  so installers with equal priority keep their registration order.
- `getInstaller(fileList, gameId, archivePath, offset, details)` walks the sorted list and returns the first installer
  whose `testSupported(...)` resolves `{supported: true}` (IM:5687-5711). `requiredFiles` is destructured but never
  used (IM:4398), because the whole archive is already extracted at that point.
- Installers that matter for a Cyberpunk collection, in order:

| priority | id | source | testSupported condition |
|---|---|---|---|
| 0 | `nested_fomod` | `rs/extensions/installer_nested_fomod/index.ts:58-70` | some entry has `path.extname(file) === ".fomod"` (case-sensitive) (`:19-28`) |
| 0 | `site-installer` | `rs/extensions/extension_manager/index.ts:410-417` | `gameId === "site"` only |
| 5 | `collection` | `rs/extensions/collections/index.ts:1068-1071` | `files.indexOf("collection.json") !== -1` (`rs/extensions/collections/testSupported.ts:6-11`) |
| **10** | `fomod` (native, XmlScript) | `rs/extensions/installer_fomod_native/index.ts:15-50` | see 4.1.2 |
| **20** | `fomod` (IPC, C# script) | `rs/extensions/installer_fomod_ipc/index.ts:23-59` | only `oblivion`/`fallout3`/`falloutnv` (4.8) |
| 30 | `V2077 Installer Pipeline` | `cp2077-ext/src/index.ts:258-268` | `gameId === "cyberpunk2077"`, then always supported (2A.1.5) |
| 50 | `manual-installer` | `rs/extensions/mod_management/index.ts:2387-2392`, `manualInstaller.ts:40-43` | only "tier-0" managed games behind flag `vortex-tier-0-game-support` (`manualInstaller.ts:110-115`) |
| **100** | `fomod` (native, Basic) | `rs/extensions/installer_fomod_native/index.ts:52-87` | see 4.1.2. The comment calls it the FOMOD "Basic" catch-all (`manualInstaller.ts:42`) |
| 1000 | `fallback` | `rs/extensions/mod_management/index.ts:2394` | basic installer |

- **Three installers share the id `fomod`.** `forceInstaller: "fomod"` resolves to the first one in sorted order,
  which is the native priority-10 installer, via `this.mInstallers.find((inst) => inst.id === forceInstaller)` (IM:4379).
- Extension load order: `installer_dotnet`, `installer_fomod_ipc`, `installer_fomod_native`, `installer_fomod_shared`,
  `installer_nested_fomod` (`rs/ExtensionManager.ts:3067-3071`, `rs/extensions/index.ts:23-27`).

#### 4.1.2 Detection flags computed by InstallManager

In `installInner`, after extraction (IM:4315-4333):

- `fileList = buildFileList(tempPath)`. Entries are relative paths, `path.normalize`d (backslashes on Windows).
  **Directories are included with a trailing `path.sep`**, because "some mods contain empty directories to control
  stop-folder management" (IM:274-289).
- `hasFomodSegment(file)` is true if `file.toLowerCase().split(path.sep)` contains a segment equal to `"fomod"` **at any depth** (IM:4317-4320).
- `hasCSScripts` is true if some file has a fomod segment and a lower-cased basename of `script.cs` (IM:4321-4324).
- `hasXmlConfigXML` is true if some file has a fomod segment and a lower-cased basename of `moduleconfig.xml` **or `script.xml`** (IM:4325-4329).
- These go to every `testSupported` as `details: ITestSupportedDetails = {hasCSScripts, hasXmlConfigXML}`
  (IM:4330-4333, 4370-4376; type in `rs/extensions/mod_management/types/TestSupported.ts:6-9`). They are also copied into the
  install-time `IInstallationDetails` (IM:4402-4411).
- A fomod folder in a subfolder (for example `MyMod/fomod/ModuleConfig.xml`) still sets `hasXmlConfigXML = true`.
  Whether the native engine accepts a fomod folder that is not at the archive root, and how it re-roots paths, is decided
  by the library (**not found in source**). The native test file notes: "Native detection rules are owned and tested
  upstream" (`rs/extensions/installer_fomod_native/tester.test.ts:6-10`).
- If a `fileList` (collection "Replicate"/`hashes`) is supplied, `makeListInstaller` is used and **no fomod
  installer runs at all** (IM:4366-4368; `rs/extensions/mod_management/listInstaller.tsx:29-33`).

#### 4.1.3 Native testSupported (priorities 10 and 100)

`rs/extensions/installer_fomod_native/tester.ts:12-31`:

1. If not Basic and `details.hasXmlConfigXML === false`, return `{supported:false, requiredFiles:[]}` immediately (`:17-22`).
   If `details` is undefined (as in `simulate()`, IM:1170), this short-circuit is skipped.
2. Lazily create `VortexModTester` by dynamically importing `@nexusmods/fomod-installer-native`. If the import fails,
   return unsupported (`:24-27`; `utils/VortexModTester.ts:9-17`).
3. Call the static `NativeModInstaller.testSupported(files, allowedTypes)`, where `allowedTypes` is
   `["XmlScript"]` at priority 10 and `["Basic"]` at priority 100 (`tester.ts:29`; `VortexModTester.ts:26-40`).
   Any exception counts as unsupported.
4. The tests show that `["fomod/", "fomod/ModuleConfig.xml", "textures/example.dds"]` with `hasXmlConfigXML:true` is supported,
   and that Basic supports `["data/a.esp"]` (`tester.test.ts:11-30`). Exact library rules are **not found in source**.

#### 4.1.4 Native versus IPC

- An XML fomod (`ModuleConfig.xml`) is always handled by the **native** installer at priority 10.
  The IPC tester refuses every game other than `oblivion`, `fallout3` and `falloutnv`
  (`rs/extensions/installer_fomod_ipc/tester.ts:16-21`) and also refuses when `details.hasCSScripts === false` (`:23-28`).
- A C# fomod (`script.cs`) uses IPC only for those three games. For `cyberpunk2077`, IPC never claims an archive (see 4.8).
- The native Basic tester at priority 100 catches archives that nothing earlier claimed.
  It still goes through the native install path (4.2) with no dialog.

#### 4.1.5 Game support table (`rs/extensions/installer_fomod_shared/utils/gameSupport.ts`)

- `toWordExp(x)` returns `"(^|/)" + x + "(/|$)"` (`:13-15`). Patterns are regex **strings written with `/` separators**.
  Whether the library normalizes `\` before matching, and whether matching is case-insensitive, is **not found in source**.
- `uniPatterns = ["(^|/)fomod(/|$)"]` (`:48`).
- `gamebryoPatterns` are `[^/]*\.esp$`, `[^/]*\.esm$`, `[^/]*\.esl$`, `[^/]*\.bsa$`, `[^/]*\.ba2$`, `fomod/ModuleConfig.xml$`
  plus word patterns for `distantlod, textures, meshes, music, shaders, video, interface, fonts, scripts, facegen, menus,
  lodsettings, lsdata, sound, strings, trees, asi, tools, calientetools` (`:17-46`).
- The per-game `stopPatterns(gameMode)` switch is at `:50-280`. Its `default:` returns `uniPatterns` (`:277-278`).
- The `gameSupport` dictionary (`:289-509`) has `iniPath?`, `stopPatterns`, `pluginPath?` and `nativePlugins?` (`:282-287`).
  It has entries for Bethesda games, witcher2, kcd, subnautica (`pluginPath: "QMods"`), thesims4 and others.
  **It has no `cyberpunk2077` entry.**
- Accessors (`:522-539`):
  - `getStopPatterns(gameMode, game)` returns `game.details.stopPatterns` if that is defined. Otherwise it returns
    `gameSupport.get(gameMode,"stopPatterns") ?? []`.
  - `getPluginPath(gameMode)` returns `gameSupport.get(gameMode,"pluginPath") ?? null`.
  - `getIniFilePath(gameMode)` returns `gameSupport.get(gameMode,"iniPath")?.() ?? ""`.
  - `getNativePlugins(gameMode)` returns `... ?? []`.
- `Overlayable.get` returns `undefined` for an unknown key (`rs/util/util.ts:1112-1122`).
- **Values for `cyberpunk2077`:**
  - `stopPatterns` is `game.details.stopPatterns` if the CP2077 extension defines it. It does not: its `details` are only
    `{steamAppId, gogAppId, epicAppId}` (`cp2077-ext/src/index.ts:247-251`). So it is
    **`[]`**, not `uniPatterns`: the `default:` branch is only reached for dictionary entries that call
    `stopPatterns(<unlisted name>)`.
  - `pluginPath` is **`null`**, `iniPath` is `""` and `nativePlugins` is `[]`.
- Override file: when the archive contains `vortex_override_instructions.json` (`rs/extensions/mod_management/constants.ts:3`),
  the fomod receives `stopPatterns = uniPatterns` and `pluginPath = null`. The code comment reads "to prevent any automatic
  path manipulation (both FindPathPrefix and pluginPath stripping)" (`installer_fomod_native/installer.ts:36-41`;
  `installer_fomod_ipc/installer.ts:105-110`). This comment is the only evidence in R that the library (a) finds a
  path prefix with the stop patterns and (b) strips `pluginPath` from destinations. The exact algorithms are **not found in source**.

#### 4.1.6 C# script safety gate (applies before installer selection)

IM:4335-4364:

- `allowList = getCSharpScriptAllowListForGame(gameId)`.
- If `hasCSScripts` is true and `details.modReference.repo.modId` is not in the allow list, Vortex shows the question dialog
  "Unsafe Mod Detected" with buttons `"Cancel installation"` and `"Install anyway (unsafe)"`. Cancel throws `UserCanceled`.
- **The dialog is not suppressed for unattended or collection installs:** the code has no `unattended` check.
- The allow list is in `rs/extensions/mod_management/util/cSharpScriptAllowList.ts:7-29`:

  | internalId | domainName | numericGameId | allowed modIds |
  |---|---|---|---|
  | falloutnv | newvegas | 130 | `"42507"`, `"67870"` |
  | fallout3 | fallout3 | 120 | none |
  | oblivion | oblivion | 101 | none |

  Lookup is by `internalId`. For `cyberpunk2077` the set is empty.

### 4.2 The native install call

#### 4.2.1 Signature as Vortex calls it

InstallManager calls `installer.install(fileList, tempPath, gameId, progressCb, installChoices, unattended, archivePath, innerDetails)` (IM:4416-4428).
The generic type is `InstallFunc` (`rs/extensions/mod_management/types/InstallFunc.ts:32-41`).

| param | value at call site | meaning for the fomod |
|---|---|---|
| `files` | `buildFileList(tempPath)` (relative, OS separators, directories end with the separator) | the archive listing given to the engine |
| `destinationPath` | **`tempPath`**, the extraction directory `<staging>/<modId>.installing` (IM:1794-1797) | used as **`scriptPath`** (native `installer.ts:19`) and as the dialog's `dataPath` for images |
| `gameId` | the internal game id | used for stop patterns, plugin path and delegates |
| `progressDelegate` | ignored by the native installer (`index.ts:33`) | |
| `choices` | `fullInfo.choices` (`IChoiceType` or undefined) (IM:1821) | preset source |
| `unattended` | the `unattended` argument of `InstallManager.install` | |
| `archivePath` | ignored by native (`index.ts:36`) | |
| `details` | `IInstallationDetails` (IM:4402-4411): `hasInstructionsOverrideFile`, `modReference`, `previousAttributes`, `stagingFolder`, `previousStagingFolder`, `archiveId`, `hasCSScripts`, `hasXmlConfigXML` | native reads `hasInstructionsOverrideFile` and `hasXmlConfigXML` |

- Both registrations (priorities 10 and 100) call the same `install(api, files, destinationPath, gameId, choices, unattended, details)`
  (`installer_fomod_native/index.ts:28-49, 65-86`).

#### 4.2.2 Algorithm (`rs/extensions/installer_fomod_native/installer.ts:16-152`)

1. `instanceId = shortid()` (`:25`).
2. `fomodChoices` (`:27-33`): set to `choicesIn.options` **only if** `choicesIn` is a non-null object, `choicesIn.type === "fomod"`
   and `Array.isArray(choicesIn.options)`. Otherwise it is `undefined`.
   - CHANGELOG `CHANGELOG.md:1122`: "FOMOD installer rejecting saved presets when 'no options' fell back to an empty object
     instead of an empty array".
3. `shouldBypassDialog = (unattended === true) && fomodChoices != null` (`:100-101`).
   If `details?.hasXmlConfigXML` is true and `shouldBypassDialog` is false, first `await api.ext.awaitNextPhaseDeployment?.()` (`:102-106`).
   - That function (`rs/extensions/mod_management/util/extendAPI.ts:24-49`) returns immediately if no collection session is active.
     Otherwise it awaits `installManager.scheduleDeployOnPhaseSettled(api, collectionId, currentPhase, true)`.
   - Effect: during a collection install, a fomod that will show a dialog waits until the current phase is deployed.
     A fomod with a preset does not wait (`CHANGELOG.md:1449`).
4. `invokeInstall(validate=true)` (`:35-97`):
   - `stopPatterns` and `pluginPath` are set as in 4.1.5 (`:38-41`). **`details` is dereferenced without `?.` here**, see 4.9.
   - `isUnattended = unattended === true && fomodChoices != null` (`:48`).
   - `preselect = !isUnattended && fomodChoices != null` (`:53`).
   - `modInstaller = await VortexModInstaller.create(api, instanceId, gameId, isUnattended)` (`:55`).
   - `result = await modInstaller.installAsync(files, stopPatterns, pluginPath, scriptPath, fomodChoices, preselect, validate)` (`:57-65`).
   - If `result` is falsy, throw `UserCanceled` (`:67-69`).
   - `choices = getChoicesFromState(api, instanceId)` (`:71`, see 4.6.1).
   - Convert each library instruction to `{type, data: data ? Buffer.from(data) : undefined, ...allOtherProps}` (`:73-85`).
   - **Always** append `{type:"attribute", key:"installerChoices", value:{type:"fomod", options: choices ?? fomodChoices}}` (`:87-94`).
   - `modInstaller.dispose()` dispatches `clearDialog(instanceId)` (`:95`; `DialogManager.ts:59-61`). Then return.
5. Error handling (`:109-151`):
   - The error counts as a validation error if it is an `Error` and its message contains `"Invalid XML"`, `"XmlException"`
     or `"validation"`, or its stack contains `"Validate"`.
   - For a validation error, show the dialog `"error","Invalid fomod"` with buttons `Cancel` / `Ignore`.
     **This dialog is shown regardless of `unattended`.**
   - `Ignore` retries `invokeInstall(false)`, which is `validate=false`. If that also fails, the error gets
     `allowReport=false` and is rejected.
   - All other errors are rejected unchanged.

**The three runtime modes:**

| `unattended` | `choices` present (valid fomod array) | `isUnattended` | `preselect` | dialog | phase-deploy wait |
|---|---|---|---|---|---|
| true | yes | **true** | false | **never shown**: UI callbacks become no-ops | no |
| false/undefined | yes | false | **true** | shown, options pre-selected from the preset | yes (if `hasXmlConfigXML`) |
| any | no | false | false | shown (fresh) | yes (if `hasXmlConfigXML`) |

- The "pre-selected" behaviour comes from comments only: "pass them as a preset with preselect=true so the C# engine pre-selects options
  in the dialog while still showing it" (`installer.ts:50-52`) and `CHANGELOG.md:1176, 1322`.
  How the engine pre-selects is **not found in source**. The UI marks options with `preset:true` with the suffix " (Preset)" (4.3.4).

#### 4.2.3 Native library surface used by Vortex

Inferred from call sites. The package type definitions are not in R.

- `new NativeModInstaller(pluginsGetAll, getAppVersion, getCurrentGameVersion, getExtenderVersion, uiStartDialog, uiEndDialog, uiUpdateState)`
  (`installer_fomod_native/utils/VortexModInstaller.ts:42-51`). The callbacks are:
  - `pluginsGetAll(activeOnly: boolean): string[]` (`:98-100`)
  - `getAppVersion(): string` (`:105-107`)
  - `getCurrentGameVersion(): string` (`:112-114`)
  - `getExtenderVersion(extender: string): string` (`:119-121`)
  - `uiStartDialog(moduleName: string, image: IHeaderImage, select: SelectCallback, cont: ContinueCallback, cancel: CancelCallback): void` (`:127-146`)
  - `uiUpdateState(installSteps: IInstallStep[], currentStepId: number): void` (`:152-175`)
  - `uiEndDialog(): void` (`:181-195`)
- `install(files, stopPatterns, pluginPath, scriptPath, preset, preselect, validate): Promise<InstallResult | null>` (`:74-93`).
  `InstallResult.instructions[]` items have at least `type` and an optional `data` (byte array). All other properties are copied
  through unchanged (`installer.ts:73-85`).
- Static `NativeModInstaller.testSupported(files, allowedTypes) -> {supported, requiredFiles}` (`VortexModTester.ts:28`).
- Callback signatures used by the dialog: `SelectCallback(stepId:number, groupId:number, pluginIds:number[])`,
  `ContinueCallback(forward:boolean, currentStepId:number)` and `CancelCallback()` (`DialogManager.ts:211-286`).
- `NativeFileSystem(readFileContent(path, offset, length) -> Uint8Array|null, readDirectoryFileList(dir) -> string[]|null, readDirectoryList(dir) -> string[]|null)`
  has `.setCallbacks()` and static `.setDefaultCallbacks()`. `NativeLogger(log(level 0..5, message))` has the same two methods.
  `allocWithoutOwnership(n)` also exists (`utils/VortexModInstallerFileSystem.ts:15-30, 100`; `utils/VortexModInstallerLogger.ts:7-40`).
  Log levels map as 0,1 to debug, 2 to info, 3 to warn, and 4,5 to error.
  - These Vortex file-system and logger callbacks are **never installed** (see 4.9), so the library defaults are in effect.
- Inside `uiUpdateState`, Vortex ignores the update when `currentStepId < 0 || currentStepId >= installSteps.length` (`VortexModInstaller.ts:163-167`).
- In unattended mode, `uiStartDialog`, `uiUpdateState` and `uiEndDialog` return immediately (`:134-136, 156-158, 182-184`).
  The engine still calls them per step (comment at `:29-33`).

#### 4.2.4 Game-state delegates (`rs/extensions/installer_fomod_shared/delegates/SharedDelegates.ts`)

- `create(api, gameId)` caches `getGame(gameId).getInstalledVersion(discovery)` once (`:26-31`).
- `getAppVersion()` returns `getApplication().version`, or `""` on error (`:36-42`).
- `getCurrentGameVersion()` returns the cached game version split on `/-+/`, first part, or `""` on error (`:47-53`).
- `getExtenderVersion(extender)` **returns the game version, not the extender's**. It uses the same code (`:58-64`).
- `getAllPlugins(activeOnly)`:
  - Returns `Object.keys(state.session.plugins.pluginList)`. If `activeOnly`, it keeps plugins that are `isNative` or have
    `state.loadOrder[name].enabled` (`:69-109`).
  - It returns `[]` if `session.plugins` does not exist. That key exists only while a gamebryo game is managed (`utils/guards.ts:14-19`).
  - **For Cyberpunk this is always `[]`.**
- The native path has **no** file-exists, INI-read or data-file delegate. How the engine evaluates `fileDependency`
  against the game is **not found in source**.

### 4.3 The dialog flow (attended mode)

#### 4.3.1 Redux state (`rs/extensions/installer_fomod_shared`)

- Reducer path: `state.session.fomod.installer.dialog` (`index.ts:12`). The shape is in `types/interface.ts:102-118`:

```
dialog: {
  activeInstanceId: string | null,                 // initial null
  instances: { [instanceId]: {
      info:  { moduleName: string, image: IHeaderImage, dataPath: string } | null | undefined,
      state: { installSteps: IInstallStep[], currentStep: number } | undefined } }
}
```

- Actions are in `actions/installerUI.ts:4-26`. Reducer semantics are in `reducers/installerUI.ts:13-68` (tests in `reducers/installerUI.test.ts`):

| action | type string | effect |
|---|---|---|
| `startDialog(info, instanceId)` | `START_FOMOD_DIALOG` | `activeInstanceId = instanceId`; create the instance as `{info, state: undefined}`, or merge `info` into an existing one |
| `setDialogState(dialogState, instanceId)` | `SET_FOMOD_DIALOG_STATE` | create the instance as `{info: undefined, state}`, or merge `state` |
| `endDialog(instanceId)` | `END_FOMOD_DIALOG` | `activeInstanceId = null`; `instances[id].info = null`; **`state` is kept** |
| `clearDialog(instanceId)` | `CLEAR_FOMOD_DIALOG` | delete `instances[id]` |

- Types (`types/interface.ts:1-56`):
  - `IHeaderImage {path: string; showFade: boolean; height: number}`
  - `OrderType = "AlphaAsc"|"AlphaDesc"|"Explicit"`
  - `GroupType = "SelectAtLeastOne"|"SelectAtMostOne"|"SelectExactlyOne"|"SelectAll"|"SelectAny"`
  - `PluginType = "Required"|"Optional"|"Recommended"|"NotUsable"|"CouldBeUsable"`
  - `IPlugin {id:number; selected:boolean; preset:boolean; name:string; description:string; image:string; type:PluginType; conditionMsg?:string}`
  - `IGroup {id:number; name:string; type:GroupType; options:IPlugin[]}`
  - `IGroupList {group:IGroup[]; order:OrderType}`
  - `IInstallStep {id:number; name:string; visible:boolean; optionalFileGroups?:IGroupList}`
  - `Direction = "forward"|"back"`
- The native step objects are copied field by field into these types (`installer_fomod_native/utils/DialogManager.ts:292-318`).
  The library decides `selected`, `type`, `visible` and `conditionMsg` (**not found in source**).

#### 4.3.2 Sequence (`DialogManager.ts`, `DialogQueue.ts`)

1. The engine calls `uiStartDialog`. `VortexModInstaller` creates `new DialogManager(api, instanceId, scriptPath)` and calls `enqueueDialog`
   (`VortexModInstaller.ts:138-145`). `enqueueDialog` stores the callbacks, module name and image, then pushes the request onto the
   global singleton `DialogQueue` (`DialogManager.ts:67-98`; `DialogQueue.ts:68-81`). **No Redux change happens yet.**
2. The engine calls `uiUpdateState(steps, current)`. `updateDialogState` dispatches `setDialogState({installSteps, currentStep}, instanceId)`
   and then `dialogQueue.processNext()` (`DialogManager.ts:104-135`).
3. `processNext` does nothing if it is already processing, the queue is empty, or **any** fomod dialog is active (`activeInstanceId` truthy).
   Otherwise it shifts the head of the queue and calls `startDialogImmediate()` (`DialogQueue.ts:83-105`; `helpers.ts:7-15`).
   Result: **only one fomod dialog is visible at a time across concurrent installs**.
4. `startDialogImmediate` subscribes to `fomod-installer-select-<id>`, `fomod-installer-continue-<id>` and `fomod-installer-cancel-<id>`.
   It then dispatches `startDialog({moduleName, image, dataPath: scriptPath}, id)` (`DialogManager.ts:169-199`).
5. The user acts in the view (`InstallerDialog.tsx`, registered as dialog `"fomod-installer"`, `index.ts:14`):
   - **select**: emits `fomod-installer-select-<id>` with `(installSteps[currentStep].id, groupId, pluginIds[])` (`InstallerDialog.tsx:467-483`).
     The manager `parseInt`s the values and calls `select(stepId, groupId, pluginIds)` (`DialogManager.ts:211-235`).
     **The full selected set of one group is sent each time**, not a delta.
   - **next/finish**: emits `fomod-installer-continue-<id>` with `("forward" | "finish", currentStep)`. The direction is `"finish"` when no
     later step is `visible` (`InstallerDialog.tsx:548-566`). The manager calls `cont(forward = direction==="forward"||direction==="finish", currentStepId)`
     (`DialogManager.ts:240-261`).
   - **back**: emits `("back", currentStep)` (`InstallerDialog.tsx:532-547`), which becomes `cont(false, currentStepId)`.
   - **cancel**: triggered by the close button or by `onHide` of the modal. It emits `fomod-installer-cancel-<id>` (`InstallerDialog.tsx:567-571`).
     The manager calls `cancel()`, dispatches `endDialog`, then calls `queue.onDialogEnd` (`DialogManager.ts:266-286`).
     The engine then resolves `install` with a falsy result, which leads to `UserCanceled` (`installer.ts:67-69`).
   - The engine answers select and continue by calling `uiUpdateState` again, with new steps or a new current step.
6. The engine calls `uiEndDialog`. `endDialog` dispatches `endDialog(id)`, removes the three listeners, clears the callbacks and
   calls `queue.onDialogEnd(id)`, which removes the instance from the queue and starts the next dialog (`DialogManager.ts:141-164`; `DialogQueue.ts:107-116`).
7. After `install` resolves, the choices are read from `instances[id].state` (4.6.1), then `clearDialog(id)` runs.
- Stale-queue checker: every 5 s, any **queued** request whose `instanceId` equals `activeInstanceId` and whose timestamp is older than 5 s
  is cancelled with `cancelDialogImmediate()` and removed (`DialogQueue.ts:33-59`).
- Stall detection treats an open fomod dialog as "waiting on user" for as long as it is open (`rs/extensions/mod_management/util/stallWatchdog.ts:17-29`).

#### 4.3.3 What the dialog renders (`rs/extensions/installer_fomod_shared/views/InstallerDialog.tsx`)

- The dialog renders nothing unless `installerState` is truthy. The modal is shown while `activeInstanceId != null` (`:378-405`).
- The title is `moduleName`, or "FOMOD Installer" if missing. The subtitle is `steps[currentStep].name` (`:387, 406-416`).
- Only `steps[currentStep]` is rendered. Visibility is used only to label and enable navigation:
  - The "previous" button appears if some earlier step is `visible`. Its label is that step's name, or "Previous".
  - The "next" button is labelled with the next visible step's name, or "Next". If no later step is visible, it is labelled "Finish".
  - The progress bar is `now=currentStep`, `max=steps.length-1` (`:388-461`).
- Group order within a step:
  - `optionalFileGroups.order === "Explicit"` keeps the given order.
  - `"AlphaDesc"` sorts by `name` descending (`localeCompare`).
  - Any other value sorts ascending (`:297-303, 313-323`).
  - **Option order is not sorted by the UI**: options appear as the engine supplied them.
- Image and description:
  - The image comes from `path.join(info.dataPath, image)` as a file URL. `dataPath` is the extraction directory.
  - On hover, the description and image are taken from `group.options[pluginId]`. This **indexes the options array by option `id`**,
    so ids are assumed to equal array indices (`:240-247, 485-503`).
  - The initial description is the first selected option of the first group (`:505-522`).

#### 4.3.4 Group and option semantics in the UI

Validation is in `InstallerDialog.tsx:140-154`. Rendering is in `:156-238`.

| GroupType | control | client-side validation | extra |
|---|---|---|---|
| SelectExactlyOne | radio | invalid unless exactly 1 selected ("Select exactly one") | |
| SelectAtMostOne | radio | invalid if more than 1 selected | an extra **"None"** radio clears the selection (`:156-178`) |
| SelectAtLeastOne | checkbox | invalid if 0 selected | |
| SelectAny | checkbox | none | |
| SelectAll | checkbox, **always disabled** | none | the selection is whatever the engine set |

- Option types:
  - `Required` makes the control read-only (`onChange` is a no-op) but not disabled.
  - `NotUsable` disables the control.
  - `Optional`, `Recommended` and `CouldBeUsable` get no special UI treatment. Their default `selected` state comes from the engine.
- `conditionMsg` is shown as a tooltip. `preset === true` appends " (Preset)" to the label (`:186-206`).
- Any group failing validation is put in `invalidGroups`, which disables Next/Finish (`:398, 452-458, 467-483`).
  On mount, a group whose initial selection is invalid immediately reports itself (and its current selection) to the engine (`:108-115`).
- Local edit reconciliation (`:71-106`):
  - The UI sends a selection only when it changed locally and no confirmation is pending.
  - When the engine pushes a changed group, the local selection is replaced unless the user changed it again after the last send.
    In that case the newer local selection is re-sent.

### 4.4 Instruction list returned and how it is applied

#### 4.4.1 Instruction shape

`rs/extensions/mod_management/types/IInstallResult.ts:3-31`:

```
IInstruction { type: InstructionType; path?; source?; destination?; section?; key?; value?; submoduleType?; data?: string|Buffer; rule?: IRule }
InstructionType = "copy"|"mkdir"|"submodule"|"generatefile"|"iniedit"|"unsupported"|"attribute"|"setmodtype"|"error"|"rule"
```

- InstallManager groups instructions with `transformInstructions` into the buckets `copy, mkdir, submodule, generatefile, iniedit,
  unsupported, attribute, setmodtype, error, rule, enableallplugins` (IM:260-272, 4603-4610).
- **Any other `type` is silently dropped.** For example, an `"enableplugin"` instruction, if the engine emits one, has no bucket.
  `enableplugin` appears nowhere in R.
- Which instruction types the native engine actually emits is **not found in source**. Only `copy` (README example, `installer_fomod_ipc/README.md:121-130`)
  and `generatefile` (IPC base64 handling, `installer_fomod_ipc/installer.ts:132-141`) are evidenced, plus the `attribute` that Vortex appends itself.

#### 4.4.2 Per type (`processInstructions`, IM:4859-5067)

- If `instructions === null`, reject with `UserCanceled`. If it is `undefined` or empty, reject with `ProcessCanceled("Empty archive or no options selected")` (IM:4875-4884).
  - **The native fomod always appends one `attribute` instruction**, so a fomod that selects no files still "succeeds"
    with an empty mod (`installer.ts:87-94`).
- Override instructions (from `vortex_override_instructions.json`) are discarded while the activity `installing_dependencies`
  (collection install) is running (IM:4886-4892).
- On non-Windows hosts, `\` is converted to `/` in `source` and `destination` (IM:4954-4956; `util/installerHelpers.ts:31-40`).
- Validation: each instruction with a `destination` has a single leading `path.sep` stripped, `/` replaced by `\` on Windows,
  and is then checked with `isPathValid(dest, true)`. Any failure causes the error notification
  "Invalid mod installer instructions" and `ProcessCanceled` (IM:4570-4601, 4958-4986).
  - Note the comment that fomod destinations may start with a separator "when matching nested stop patterns" (IM:4576-4578).
- `error`: the message is in `source` and the severity in `value`.
  - If any has `value === "fatal"`, the install is rejected with `ProcessCanceled("Installer script failed: ...")`.
  - Otherwise a non-reportable "Installer reported errors" notification is shown and the install continues (IM:4990-5022).
- `unsupported`: an "Installer unsupported" notification listing `source` values (IM:4612-4658, 5026).
- Processing order (IM:5028-5066): `mkdir` → `copy` → `generatefile` → `iniedit` → `submodule` → `attribute` → `enableallplugins` → `setmodtype` → `rule`.
  - **mkdir**: `ensureDir(join(dest, destination))` (IM:4660-4664).
  - **copy** (`extractArchive`, IM:7764-7876):
    - Instructions are sorted by destination length.
    - Any `source` ending in `/` or `\` is **skipped**, with a warning (IM:7797-7812).
    - `src = join(tempPath, source)` and `dst = join(modDir, destination)`.
    - Parent directories are created, then the file is hard-linked. On `EXDEV`/`EPERM`/`EACCES`/`ENOTSUP` it falls back to copying.
      On `EEXIST`/`EISDIR` the destination is removed and the file copied (IM:7822-7848).
    - A missing source (`ENOENT`) is collected and reported in an "Invalid installer" notification. The install continues (IM:7850-7865).
    - An empty `destination` makes `path.join` put the file at the mod root.
    - The same `source` may appear in several copies because hard links are created per destination.
  - **generatefile**: `ensureDir(dirname)`, then write `data` (a Buffer) to `join(modDir, destination)` (IM:4666-4676).
    - Native: `data` is converted with `Buffer.from(data)` (`installer.ts:77`).
    - IPC: `{type:"Buffer", data:<base64>}` is decoded (`installer_fomod_ipc/installer.ts:132-141`).
  - **iniedit**: instructions are grouped by `destination` and then by `section`. Each group is written as
    `"[section]\nkey = value..."` (joined with `os.EOL`) to `<modDir>/Ini Tweaks/From Installer [<basename of destination without ext>].ini`.
    That tweak is enabled (IM:4799-4847; `INI_TWEAKS_PATH` IM:291).
  - **submodule**: see 4.7.
  - **attribute**: `setModAttribute(gameId, modId, key, value)` (IM:4742-4752). This is how `installerChoices` is stored.
  - **enableallplugins**: if any is present, set attribute `enableallplugins=true` (IM:4754-4764).
    It is consumed only by gamebryo plugin management (`rs/extensions/gamebryo_plugin_management/util/onModEnabled.ts:145`).
- The temp directory `<modId>.installing` is removed after processing (IM:1925-1931).

### 4.5 ModuleConfig.xml / info.xml semantics

- **Not found in source.** Vortex contains no XML parser or evaluator for `moduleName`, `requiredInstallFiles`, `installSteps`,
  step `visible` conditions, `conditionFlags`, `dependencies` (`fileDependency`/`flagDependency`/`gameDependency`/`fommDependency`,
  operator `And`/`Or`), `conditionalFileInstalls` patterns, `file`/`folder` `priority`, `alwaysInstall`/`installIfUsable`,
  `source`/`destination` defaults, separators or case handling. All of these are evaluated inside `@nexusmods/fomod-installer-native`.
- `info.xml` is not referenced by any installer code in R. Its only mention is the NMM import tool reading `fomod/info.xml`
  from NMM's cache (`extensions/nmm-import-tool/src/util/import.ts:37`, `util.ts:201`).
  The attribute extractor that parsed fomod XML for names is disabled (`installer_fomod_shared/index.ts:47-49`).
- What Vortex itself observes:
  - **Detection:** the basename `moduleconfig.xml` or `script.xml` under any `fomod` path segment, case-insensitive (4.1.2).
  - **Resulting UI model:** steps, groups and options with the types in 4.3.1. The `GroupType` and `PluginType` string values
    are the FOMOD schema names. `order` is one of `AlphaAsc`, `AlphaDesc` or `Explicit`.
  - **Image paths** are resolved relative to the extraction root (`dataPath`), not relative to the `fomod/` folder (4.3.3).
  - **Output** is a flat instruction list (4.4). Priority, conflict resolution between files and destination defaults are already
    resolved by the engine before Vortex sees the list.
  - **Engine inputs that affect paths:** `stopPatterns`, `pluginPath`, `scriptPath` and `files` (4.1.5, 4.2.1).
  - **Engine inputs that affect conditions:** the plugin list, the app version, the game version, and "extender version"
    (which is really the game version) (4.2.4).
  - **Validation** is on by default. It can be bypassed per install by the user choosing "Ignore" (4.2.2).
    `CHANGELOG.md:1436` notes that XML fomods with a BOM once failed in the native engine.
- Sample fixture: `tools/testfomod/fomod/ModuleConfig.xml:1-126` (ModConfig 5.0 schema) shows the element structure:
  `config/moduleName`, `installSteps@order`, `installStep@name`, `optionalFileGroups@order`, `group@name@type`, `plugins@order`, `plugin@name`,
  `description`, `conditionFlags/flag@name`, `typeDescriptor/type@name`, and `typeDescriptor/dependencyType/defaultType + patterns/pattern/(dependencies/flagDependency@flag@value, type)`.
  It is a test asset only.

### 4.6 Installer choices: recording and collection replay

#### 4.6.1 Data shape

`IChoiceType` (`installer_fomod_shared/types/interface.ts:84-100`; re-exported as `IMod` `installerChoices`, `rs/extensions/mod_management/types/IMod.ts:3-8, 97, 242-248`):

```json
{ "type": "fomod",
  "options": [ { "name": "<step name>",
                 "groups": [ { "name": "<group name>",
                               "choices": [ { "name": "<option name>", "idx": <option id> } ] } ] } ] }
```

- `options` may be `undefined`.
- Example from tests: `{type:"fomod", options:[{name:"Main", groups:[{name:"Group A", choices:[{name:"Option 1", idx:0}]}]}]}`
  (`rs/extensions/mod_management/util/testModReference.test.ts:133-141`).

#### 4.6.2 Recording after an install (`installer_fomod_shared/utils/helpers.ts:17-43`)

- `getChoicesFromState(api, instanceId)`:
  - Throws `ProcessCanceled("FOMOD state missing after installation")` if `state.session.fomod` does not exist.
  - Returns `undefined` if `instances[id].state.installSteps` is undefined.
  - Otherwise maps **every** step in the last `setDialogState` snapshot, including steps with `visible:false`, to
    `{name: step.name, groups: (optionalFileGroups?.group ?? []).map(g => ({name: g.name, choices: g.options.filter(o => o.selected).map(o => ({name: o.name, idx: o.id}))}))}`.
  - Group and option order is the engine's order, not the display sort.
- The native installer stores `{type:"fomod", options: choices ?? fomodChoices}` via the appended `attribute` instruction under key
  **`installerChoices`** (`installer.ts:87-94`). The cases are:
  - **Dialog shown:** the user's final selections.
  - **Unattended with preset:** no Redux updates happen, so `choices` is undefined and the input preset `fomodChoices` is stored unchanged.
  - **Basic installer, or no dialog ever started:** `{type:"fomod", options: undefined}`.
- InstallManager also logs `JSON.stringify(fullInfo.choices)` as a telemetry attribute (IM:1399-1400, 1837-1840). Nothing is persisted from that.
- The "Installer" detail column renders `"<group> = <choice>, <choice>"` for groups with at least one choice (`installer_fomod_shared/index.ts:16-45`).

#### 4.6.3 Export into a collection

- Default install mode per mod:
  - `"choices"` ("Same Installer Options") if `installerChoices.type === "fomod"` and `options.length > 0` (`rs/extensions/collections/util/defaults.ts:9-18`).
  - Otherwise `"fresh"` (`util/modToCollection.ts:132`).
  - Labels: `fresh` "Fresh Install", `choices` "Same Installer Options", `clone` "Replicate" (`views/CollectionPageEdit/ModsEditPage.tsx:101-105`).
- In `"choices"` mode, `ICollectionMod.choices = mod.attributes.installerChoices`, which is the full `IChoiceType` object (`modToCollection.ts:158-160, 210-218`; type `types/ICollection.ts:50-65`).
  In `"clone"` mode, `hashes` (a file list) is exported instead and the fomod never runs on install (4.1.2).
- Authoring warnings:
  - "choices + Latest version may break" (`ModsEditPage.tsx:1128-1137`).
  - "No Installer Options saved ... only works with xml-based fomods installed with Vortex 1.5.0 or later" (`:1233-1247`).
- `collection.json` inside the exported archive contains the full `choices` (`collectionExport.ts:85-88`).
  The metadata sent to the API strips `choices` (`collectionExport.ts:127-139, 319`).

#### 4.6.4 Import and replay path

1. `collectionModToRule` maps `ICollectionMod.choices` to `IModRule.installerChoices`. `hashes` becomes `fileList` and `patches` is kept
   (`rs/extensions/collections/util/transformCollection.ts:228-234, 275, 317-321`).
2. Queued member install (`startQueuedInstallation`, IM:2730-2912):
   - The existing mod is reused only if it matches by identity **and** by install spec:
     `findModByRef(ref, mods, undefined, {installerChoices, fileList, patches})` (IM:2831-2838).
   - Spec matching is in `modMatchesInstallSpec` (`util/testModReference.ts:218-248`). If the rule's `installerChoices` is non-null with at least one key,
     the mod's `installerChoices` must be **deep-equal** (`_.isEqualWith`). The same applies to `fileList` and `patches`.
   - Otherwise it calls `installModAsync(ref, api, downloadId, {choices: dep.installerChoices, patches: dep.patches}, dep.fileList, gameId, true /*silent*/, sourceModId)` (IM:2872-2892).
   - The other dependency path passes `{choices, patches}` with the caller's `silent` (IM:6722-6745).
3. `installModAsync` calls `this.install(downloadId, fullPath, downloadGame, api, {...modInfo, download}, false, silent /*enable*/, cb, forceGameId, fileList, silent /*unattended*/, undefined, false, sourceModId, requirement)` (IM:7685-7755).
   **For collection members `unattended === true`.**
4. `install` sets `fullInfo = {...info}`, so `fullInfo.choices` is the rule's `IChoiceType` (IM:1342). It then calls
   `installInner(..., fullInfo.choices, fileList, unattended, details)` (IM:1812-1825), which calls the fomod `install(files, tempPath, gameId, _, choices, unattended, archivePath, details)` (IM:4416-4428).
5. Inside the native installer:
   - With `unattended` and a valid `options` array, the engine gets `preset = options` and `preselect = false`, and no UI.
   - If the rule has **no** choices (a "fresh" member) or `options` is not an array, the **dialog is shown** even during the collection install.
     The install first waits for the current phase deployment (4.2.2 step 3).
6. After success, the dependency is settled (`settleInstalledDependency`, IM:2668-2727). `applyExtraFromRule` sets
   `installerChoices = dep.installerChoices` **if defined**, overwriting what the installer recorded (IM:2690-2695, 6112-6114).
7. The collection `InstallDriver`'s `did-install-mod` handler **unconditionally** dispatches `setModAttribute(gameId, modId, "installerChoices", installSpec.installerChoices)`,
   with the same treatment for `patches` and `fileList`, so that later passes re-match the mod by spec
   (`rs/extensions/collections/util/InstallDriver.ts:278-296`; tests `InstallDriver.test.ts:486-565`).
   - When the rule has no choices, this writes `undefined` over the choices the dialog recorded.
8. Requeue checks use the same spec matching (IM:3600-3608).

#### 4.6.5 When stored choices no longer match the installer

- How the engine maps preset entries onto steps, groups and options (by name, by `idx`, or both), and what it does with unknown or missing
  entries, is **not found in source**.
- Two related past failures are recorded only in the changelog:
  - "FOMOD `KeyNotFoundException` when saved preset choices referenced steps that no longer exist" (`CHANGELOG.md:1121`).
  - The empty-object/empty-array preset rejection (`CHANGELOG.md:1122`).
- Vortex-side behaviour that is observable:
  - **No fallback to the interactive dialog exists.** When `isUnattended` is true, all UI callbacks are no-ops (`VortexModInstaller.ts:134-136, 156-158, 182-184`),
    and nothing re-runs the install attended after a failure.
  - If the engine throws a validation-looking error, the "Invalid fomod" Cancel/Ignore dialog is shown even in unattended mode (4.2.2 step 5).
  - Any other thrown error fails that member install. Generic InstallManager error handling applies (outside this section).
  - If the engine returns `null`, the result is `UserCanceled`.
  - If the engine silently ignores bad entries and returns instructions, the install succeeds. The recorded `installerChoices` is then
    the **input preset**, not what the engine actually applied (4.6.2), and step 6 overwrites it with the rule's value anyway.
  - If the engine were to wait for UI input in unattended mode, no dialog would appear (behaviour **not found in source**).
    `stallWatchdog` does not count this as "waiting on user" because no fomod dialog is active (`stallWatchdog.ts:27-29`).
- Authoring-side warning only: "Same Installer Options" with a fuzzy version "may break if the mod gets updated" (`ModsEditPage.tsx:1128-1137`).

#### 4.6.6 Reinstall and variant flows that reuse choices (non-collection)

- In the replace/variant prompt, the checkbox "Pre-populate installer options from existing mod" (`preserveChoices`, default `true`) is shown
  when any candidate has `installerChoices.options != null` (IM:5503-5510).
  - On **replace**: the old mod's attributes, minus `version`, `fileName` and `fileVersion` (and minus `installerChoices` if `preserveChoices` is false),
    become `fullInfo.previous` (IM:5580-5603).
  - On **variant**: `previous` is `_.pick(attrs, ["modId","fileId","installerChoices"])` if `preserveChoices` is true, otherwise `{}` (IM:5636-5645).
- Outside an active collection session, choosing replace or variant deletes `fullInfo.choices`, `fullInfo.patches` and `fileList` (IM:1597-1604).
- Then, if `fullInfo.choices === undefined` and `previous.fileId === installingFileId` (same file version), `fullInfo.choices = previous.installerChoices` (IM:1715-1729).
  Since manual installs are not unattended, this yields **attended + preset**: the dialog is shown with pre-selection (4.2.2 table).
- Collection-dependency reinstalls of an existing mod with a different spec (`isDependency`) auto-choose without prompting (IM:5343-5352, 5516-5561):
  - **variant** if another profile has the mod enabled, or another installed collection uses it. The name is
    `<collection name>.<variantNumber>`, truncated to `MAX_VARIANT_NAME`.
  - **replace** otherwise.
  - `preserveChoices: true` in both cases.

### 4.7 Nested fomod installer (`rs/extensions/installer_nested_fomod/index.ts`)

- **What it handles:** an archive that **contains another archive with the extension `.fomod`** (old NMM packaging). It is not a
  `fomod/` folder in a subdirectory: that case is plain native XmlScript (4.1.2).
- **testSupported** (`:19-28`): finds the first file with `path.extname(file) === ".fomod"` (case-sensitive) and returns `{supported:true, requiredFiles:[thatFile]}`.
  It is registered with id `nested_fomod` at **priority 0** (`:57-71`), so it beats the fomod installers.
- **install** (`:30-55`): returns exactly one instruction,
  `{type:"submodule", key: <file>, path: path.join(destinationPath /*= tempPath*/, <file>), choices: choicesIn, unattended}`.
- **Processing** (`processSubmodule`, IM:4678-4740). For each submodule instruction:
  - `subTemp = <modDir>.<shortid>.installing`.
  - A new `InstallContext` is created, with the indicator "nested: <basename>".
  - It calls `installInner(api, mod.path /*the inner .fomod archive inside the outer temp dir*/, subTemp, <same modDir>, gameId, subContext, new Zip(), undefined, choices, undefined, unattended, details)`.
    The inner archive is extracted, installer selection runs again (fomod XmlScript or Basic, and so on), and the outer **`choices` and `unattended` are forwarded**.
  - Then `processInstructions(..., destinationPath = the outer mod dir, modId = the outer modId, ...)`. **All inner files land in the
    same mod folder as the outer mod**, and the inner `installerChoices` attribute is set on the outer mod.
  - If `submoduleType` is set, the mod type is set.
  - `finally`: `finishInstallCB("ignore")`, stop the indicator, `fs.removeAsync(subTemp)`. The removal is not awaited.
  - Re-rooting is therefore: the inner archive's own root becomes the extraction root for the inner install. Destinations are relative to the outer mod's staging folder.
- Ordering: submodules run after the outer copy, generatefile and iniedit steps (IM:5043-5055). The outer temp dir still exists then,
  because it is removed only after `processInstructions` (IM:1925-1931).

### 4.8 C# `script.cs` path (IPC) and sandbox

- **Irrelevant for Cyberpunk 2077 in R.** The IPC tester returns unsupported for every `gameId` other than `oblivion`, `fallout3` and `falloutnv`
  (`installer_fomod_ipc/tester.ts:16-21`).
- For a CP2077 archive with `fomod/script.cs`:
  1. The "Unsafe Mod Detected" prompt is still shown, because the allow list is empty (4.1.6).
  2. If the user continues and there is no `ModuleConfig.xml`, the native XmlScript tester refuses (`hasXmlConfigXML === false`)
     and IPC refuses. The archive falls through to the Cyberpunk `V2077 Installer Pipeline` (30), which always claims it (2A.1.2).
  3. **The script is never executed.** Whether any typical Cyberpunk mod ships `script.cs` is not determinable from R.
- For completeness, IPC behaviour on the three supported games:
  - **testSupported**: if `hasCSScripts !== false`, start a connection (10 s timeout) and send `TestSupported` with `allowedTypes:["CSharpScript"]` (`tester.ts:23-45`).
  - **install** (`installer_fomod_ipc/installer.ts:24-198`):
    - If the dialog is not bypassed (`choices.type==="fomod" && unattended`), call `awaitNextPhaseDeployment` (`:37-46`).
    - `await api.ext.awaitDotnetAssert()`. This is the .NET 9 Desktop Runtime startup check (`:48`; `rs/extensions/installer_dotnet/index.ts:268-278`).
    - Security level: `Regular` if `details.isTrusted === true` or the setting `settings.mods.installerSandbox` is false.
      Otherwise `Sandbox` (`:50-55`).
      - `isTrusted` is never set by any caller in R; it is only declared in `InstallFunc.ts:29`.
      - `installerSandbox` defaults to `true` (`reducers/sandbox.ts:6-14`). It can only be toggled when Windows `SupportsAppContainer()` (`index.ts:18-21`; `views/Sandbox.tsx:26-44`).
    - Connection strategies, tried in order (`utils/connectionStrategy.ts:13-61`):
      1. Sandbox: named pipe + `SandboxProcessLauncher({containerName:"fomod_installer"})`.
      2. Fallback: named pipe + regular launcher.
      3. Then TCP + regular launcher.
    - Connection timeout 30 s. If a command times out, the user gets a dialog with "Cancel"/"Continue Installation" (`utils/VortexIPCConnection.ts:38-85`).
    - Registered callbacks: `getAppVersion`, `getCurrentGameVersion`, `getExtenderVersion`, `getAll`, `isExtenderPresent`, `checkIfFileExists`, `getExistingDataFile`,
      `getExistingDataFileList`, `getIniString`, `getIniInt` and `reportError` (`installer.ts:66-103`). Their implementations are in `delegates/CSharpDelegates.ts:16-237`:
      - Extender existence checks `<gamePath>/<extender>_loader.exe`.
      - File paths are resolved under `queryModPath`.
      - Data files are returned as `{type:"Buffer", data:<base64>}`.
      - INI reads go through `vortex-parse-ini` relative to the game's INI path.
    - **No UI callbacks are registered.** Script dialogs are outside Vortex: the timeout text says the user "may need to interact with the mod's installer manually outside of Vortex" (`VortexIPCConnection.ts:57-61`).
    - The command is `Install {files, stopPatterns, pluginPath, scriptPath: tempPath, fomodChoices, validate: true}`. Before sending it, `grantAdditionalAccess([scriptPath])` is called (`VortexIPCConnection.ts:138-162`).
      `fomodChoices` is `choices.options ?? {}` when `choices.type==="fomod"`, else `undefined` (`installer.ts:112-113`).
    - The wire protocol is `￿`-delimited JSON messages `{id, payload:{command,...}, callback, data, error}` with the commands `TestSupported`, `Install`, `Reply` and `Quit` (`installer_fomod_ipc/README.md:47-186`).
    - The result is post-processed: generatefile data is base64-decoded and an `installerChoices` attribute is appended (`installer.ts:132-150`). See 4.9 for the shape quirk.
    - Errors: `IPCTimeoutError` becomes `FOMODTimeoutError`. `ProcessExitError`/`ProcessError` become `FOMODConnectionError` (`:161-189`).

### 4.9 Observed quirks in R (decide deliberately whether to replicate)

1. **Native logger and filesystem callbacks never installed.** `installer_fomod_native/index.ts:93-99` tests `if (logger != null)` and `if (fileSystem != null)`.
   Both start `null`, so nothing is ever constructed. The library default file I/O and logging are used.
2. `getExtenderVersion` returns the game version (`SharedDelegates.ts:58-64`).
3. Native `invokeInstall` reads `details.hasInstructionsOverrideFile` without `?.` (`installer_fomod_native/installer.ts:38, 41`).
   `InstallManager.simulate()` passes `details = null` while a collection session is active (IM:1183-1187). That would throw a `TypeError`.
   `simulate` is used by "simulate-installer" for binary-patch creation (`rs/extensions/mod_management/index.ts:1753-1790`; `collections/util/binaryPatching.ts:52-62`).
4. IPC stores `options: choices ?? fomodChoices`, where `choices` is the whole `{type, options}` input. When choices were passed, the stored value nests as `{type:"fomod", options:{type:"fomod", options:[...]}}` (`installer_fomod_ipc/installer.ts:143-150`).
   IPC never records dialog choices.
5. The recorded choices for an unattended install are the input preset verbatim (4.6.2). Recorded choices include steps the engine marked invisible.
6. Directory copy instructions are skipped (IM:7797-7812). Instruction types outside the bucket list are dropped silently (IM:4603-4610).
7. The "Unsafe Mod Detected" and "Invalid fomod" dialogs are both modal prompts that can appear during unattended collection installs (4.1.6, 4.2.2).

### 4.10 Minimum behaviour needed for a Cyberpunk collection (derived from the above)

1. Detect an XML fomod when any path segment equals `fomod` (case-insensitive) and the basename is `moduleconfig.xml` or `script.xml`.
   Pass the full relative file list (with directory entries) to the engine.
2. Use `stopPatterns = game.details.stopPatterns ?? []` and `pluginPath = null` for `cyberpunk2077`.
   With an override file, use `["(^|/)fomod(/|$)"]` and `null`.
3. If the collection rule has `installerChoices.type === "fomod"` with an array `options`, run the engine headless with that preset (`preselect=false`) and no UI.
   Otherwise show the interactive dialog after the current phase is deployed.
4. Apply the resulting instructions in the 4.4.2 order. Store `installerChoices` (the dialog result, or the input preset) on the mod.
   Then overwrite it with the rule's `installerChoices` when the rule has one. Use deep equality of `installerChoices`, `fileList` and `patches` to decide whether an existing mod satisfies a rule.
5. A Rust port must supply its own FOMOD XML engine, because Vortex's engine is not in R. Its preset-matching and mismatch semantics must be specified separately.

### 4.11 Could not be determined from R

- The entire FOMOD XML engine:
  - schema and validation rules
  - condition, flag and dependency evaluation (including `fileDependency` against game state)
  - visibility rules and default `selected` and `type` per option
  - `conditionalFileInstalls`, priority and conflict ordering
  - `alwaysInstall` and `installIfUsable`
  - destination defaults, separator normalisation and case handling
  - the stop-pattern (`FindPathPrefix`) and `pluginPath` stripping algorithms
  - support for fomod folders not at the archive root
  - the "Basic" installer's output
- Preset semantics: whether a preset is matched by name or by `idx`, and the behaviour when entries are missing, extra or invalid, or when the engine needs input in unattended mode.
- The exact set of instruction types and fields the native engine emits (for example, whether it emits `enableplugin`, `iniedit` or `mkdir`).
- Whether the native addon depends on the .NET runtime. Native code never awaits `awaitDotnetAssert`, but the dotnet check's text says .NET 9 is required "to run FOMOD mod installers" (`installer_dotnet/index.ts:233, 248`).
- (Resolved by cp2077-ext: the game extension's single installer is at priority 30, between FOMOD XmlScript 10 and Basic 100; no `details.stopPatterns`.) Still unknown: whether typical CP2077 mods use `script.cs`.
- IPC sandbox internals (`BaseIPCConnection`, AppContainer ACLs, `grantAdditionalAccess`). These live in `@nexusmods/fomod-installer-ipc`.

---

## 5. Deployment

Conventions for this section:

- All paths are relative to the Vortex source root R. Abbreviations: `RS/` = `src/renderer/src/`, `MM/` = `src/renderer/src/extensions/mod_management/`, `FBLO/` = `src/renderer/src/extensions/file_based_loadorder/`.
- "Staging folder" = the per-game mod install folder (`installPathForGame`). "Deploy target" / "data path" = the per-mod-type folder that files are linked into.
- The Cyberpunk 2077 extension in R is a stub (`extensions/games/game-cyberpunk2077/src/index.js:1-16`). It calls `registerGameStub` with `{id:"cyberpunk2077", executable:null, mergeMods:false, name:"Cyberpunk 2077", queryModPath:()=>".", requiredFiles:[]}` and download info `{name:"Game: Cyberpunk 2077", modId:196}`. `registerGameStub` only records a placeholder when no full extension registered that id (`RS/extensions/gamemode_management/index.ts:788-802`, doc `RS/types/IExtensionContext.ts:1393-1397`). This section was written against the stub; everything below is the generic machinery. **The real extension (cp2077-ext v0.13.3, section 2C) overrides the stub's values:** `mergeMods: true` (not false), `queryModPath: () => ""` (core makes it `"."` = game root), `compatible: {symlinks: false}`, no `requiresCleanup`, no `deploymentGate`, no `directoryCleaning`, no mergers, no `mergeArchive`, and **no `registerModType`** (`cp2077-ext/src/index.ts:228-252, 401-420`). So for Cyberpunk: in practice one mod type `""` (plus the bundled generic `dinput` / `enb` types, see 5.3), deploy target = `<game>`, every mod's staging folder is linked into `<game>` with subdir `""`, manifest = `<game>\vortex.deployment.json`. Where a statement below says "Cyberpunk stub", read the override notes inline.

### 5.1 Entry points, triggers and serialization

- **Deploy request.** Everything goes through the `deploy-mods` event, `(callback, profileId?, progressCB?, deployOptions?)`. It is handled by a `Debouncer` (2000 ms) wrapping `genUpdateModDeployment`. The handler always calls `runNow`, with `manual = deployOptions?.manual === true` (`MM/index.ts:1460-1488`).
  - `IDeployOptions` = `{ manual?, isCollectionPostprocessCall?, failOnError? }` (`MM/types/IDeployOptions.ts:1-6`).
- **Automatic deployment.** On mod enable or disable, if `settings.automation.deploy` is true and `options.allowAutoDeploy !== false`, an auto deploy is scheduled (`MM/index.ts:1246-1247`). Otherwise `setDeploymentNecessary(gameId, true)` is dispatched (`MM/index.ts:1248-1250`).
  - Default `settings.automation.deploy: true` (`RS/extensions/settings_interface/reducers/automation.ts:11`).
- **Rule and override changes** also mark deployment as necessary: changes to before/after rules, `fileOverrides` or mod type (`MM/eventHandlers.ts:554-618`).
- **"Need to deploy" flag.** Stored in `persistent.deployment.needToDeploy[gameId]`, with `purged[gameId]` and `deploymentCounter[gameId]` alongside (`MM/reducers/deployment.ts:13-38`).
  - At the end of a deploy it is set to `failures.length > 0` (`MM/index.ts:924-925`). It is set to `true` on any deploy error (`MM/index.ts:990`).
- **Before launching a tool or the game.** If `options.suggestDeploy` is set and deployment is pending, the dialog "Pending deployment" offers buttons `Cancel` / `Skip` / `Deploy` (`MM/preStartDeployHook.ts:10-87`).
  - A start hook `"check-deployment"` with priority 100 is registered (`MM/index.ts:2396-2398`).
- **Refusals.** The deploy is refused, with info notification "Can't deploy while the game or a tool is running", if `session.base.toolsRunning` is non-empty (`MM/index.ts:692-700`). The purge equivalent is "Can't purge while the game or a tool is running" (`MM/util/deploy.ts:253-261`).
- **Global lock.** Deploy and purge both run inside `withActivationLock`, a single in-process FIFO queue (`MM/util/activationStore.ts:416-420`, queue implementation `RS/util/util.ts:196-227`).
  - Deploy enqueues normally (`MM/index.ts:798`).
  - Purge passes `tryOnly = true` (`MM/util/deploy.ts:292-375`). If any locked operation is currently running, the purge **resolves immediately without doing anything** (`RS/util/util.ts:218-220`).
  - Inside each `LinkingActivator` instance, `prepare()` additionally chains onto a per-instance promise queue (`mQueue`) that is released by `finalize()` / `cancel()` (`MM/LinkingDeployment.ts:151-181, 340-371`).
  - Cross-process file locking of the manifest: **not found in source**.
- **Pending installs.** Before deploying, the lock body waits for active installs (`installManager.waitForIdle()`, `MM/index.ts:807-810`). It then consumes the set of recently installed or removed installation paths ("recentChanges", `MM/index.ts:816`), which is used for external-change auto-resolution (5.9).

### 5.2 Deployment methods (activators)

#### 5.2.1 Interface

`IDeploymentMethod` (`MM/types/IDeploymentMethod.ts:99-332`) has these members:

- **Identity and metadata:** `id`, `compatible?: string[]`, `name`, `description`, `isFallbackPurgeSafe`, `priority`, `noRedundancy?`, `detailedDescription(t)`.
- **Gating:** `isSupported(state, gameId, modTypeId) -> IUnavailableReason | undefined`, `userGate()`, `onSelected?(api)`.
- **Deployment:** `prepare(dataPath, clean, lastDeployment, normalize)`, `activate(sourcePath, sourceName, deployPath(subdir), blacklist)`, `deactivate`, `finalize(gameId, dataPath, installationPath, progressCB) -> IDeployedFile[]`, `cancel?`.
- **Purge:** `prePurge`, `purge(installPath, dataPath, gameId?, onProgress?)`, `postPurge`.
- **Inspection:** `externalChanges(gameId, installPath, dataPath, activation) -> IFileChange[]`, `getDeployedPath(input)`, `isDeployed(installPath, dataPath, file)`.

`IUnavailableReason = { description(t), solution?(t), fixCallback?(api), order? }` (`MM/types/IDeploymentMethod.ts:77-97`).

All link-based methods derive from the abstract `LinkingActivator` (`MM/LinkingDeployment.ts`). Each subclass supplies `linkFile`, `unlinkFile`, `purgeLinks`, `isLink` and `canRestore` (`MM/LinkingDeployment.ts:613-645`). The default `userGate()` is at `MM/LinkingDeployment.ts:143-145`.

#### 5.2.2 Registry, selection and default

- **Registry.** `registerDeploymentMethod` pushes into a list and re-sorts it ascending by `priority` (`MM/util/deploymentMethods.ts:11-18`).
- **Selected method.** `settings.mods.activator[gameId]` holds the selected id (reducer default `activator: {}`, `MM/reducers/settings.ts:24, 49-52`; selector `MM/util/deploymentMethods.ts:47-53`).
- **`allTypesSupported(activator, state, gameId, types)`** (`MM/util/allTypesSupported.ts:9-44`):
  - Calls `activator.isSupported` per mod type.
  - A non-undefined reason becomes a **warning** if that mod type's `options.deploymentEssential === false`. Otherwise it becomes an **error**; the default for unknown or `""` types is `{deploymentEssential: true}`.
  - A missing activator yields the error "No deployment method selected".
- **`getCurrentActivator(state, gameId, allowDefault)`** (`MM/util/deploymentMethods.ts:55-111`):
  1. If the game is not discovered, or `getModPaths` is missing, return `undefined` (63-72).
  2. If no method is selected and `allowDefault`: walk activators in ascending priority. Pick the **first one with zero errors and zero warnings** across all keys of `modPaths`. If none, pick the first that had only warnings (77-99).
  3. If the chosen activator has any error over the truthy mod-path types, return `undefined` (105-108).
- **Supported list.** `getSupportedActivators(state)` returns activators with zero errors for the active game's truthy mod types (`MM/util/deploymentMethods.ts:30-45`).

Registered activators:

| id | name | priority | fallbackPurgeSafe | canRestore | file |
|---|---|---|---|---|---|
| `null-deployment` | "Null Deployment" | 3 | true | n/a (not a LinkingActivator) | `RS/extensions/null_activator/index.ts:8-14` |
| `hardlink_activator` | "Hardlink Deployment" | 5 | true | true | `RS/extensions/hardlink_activator/index.ts:35-46, 340` |
| `symlink_activator` | "Symlink Deployment" | 10 | true | false | `RS/extensions/symlink_activator/index.ts:23-37, 231-233` |
| `symlink_activator_elevated` | "Symlink Deployment (Run as Administrator)" | 20 | true | false | `RS/extensions/symlink_activator_elevate/index.ts:100-123, 366` |
| `move_activator` | "Move deployment (Experimental!)" | 50 | false | true | `RS/extensions/move_activator/index.ts:43-56, 293-295` |

`compatible` lists:

- symlink: `["symlink_activator_elevated"]` (`symlink_activator/index.ts:24`)
- elevated: `["symlink_activator"]` (`symlink_activator_elevate/index.ts:100`)

These are used for "safe fallback without purge" (5.2.4).

**Resulting default on Windows** for a game without `compatible` / `details` flags (for example the Cyberpunk stub, whose only type is `""`). This follows from the rules above and 5.2.3:

1. `null-deployment` is excluded, because `compatible.nulldeployment` is not set.
2. `hardlink_activator` is chosen if the deploy target is writable, the staging folder is on the same volume (`stat().dev`), and the hard-link canary succeeds.
3. Otherwise `symlink_activator`, if Vortex can create a symlink without elevation (`ensureAdmin`) and the target supports symlinks.
4. Otherwise `symlink_activator_elevated`.
5. `move_activator` can only become the default if all earlier methods fail while staging is on the same volume.

**Real Cyberpunk extension override:** it sets `compatible: {symlinks: false}` (`cp2077-ext/src/index.ts:240-242`), so both symlink methods return "Game doesn't support symlinks" (`symlink_activator/index.ts:86-88`, `symlink_activator_elevate/index.ts:249-251`). The effective order for Cyberpunk is therefore: `hardlink_activator` (staging on the same volume as the game, target writable, hard-link canary OK) → else `move_activator` (same volume) → else **no method**, and deployment reports "Deployment not possible" until the user moves the staging folder to the game's drive (5.4 step 3).

**Staging folder location** decides whether hardlink applies:

- Default `installPathMode: "userData"` (`MM/reducers/settings.ts:21`) gives the pattern `{USERDATA}\{GAME}\mods` (`MM/util/getInstallPath.ts:9-11, 23-41`).
- With `installPathMode === "suggested"` (`MM/stagingDirectory.ts:136-138`), `suggestStagingPath` picks:
  - `{USERDATA}\{game}\mods` if the game's `""` mod path is on the same volume as userData;
  - otherwise `<volume>\<suggestInstallPathDirectory>\{game}`, with default directory "Vortex Mods" (`RS/extensions/gamemode_management/util/discovery.ts:739-769`; default `MM/reducers/settings.ts:22`).

#### 5.2.3 `isSupported` conditions and user-visible reasons (exact strings)

**null-deployment.** Supported only when `game.compatible?.nulldeployment === true`. Otherwise it returns "Only supported for games that can use mods directly from the staging folder" with `order: 1000` (`null_activator/index.ts:27-36`). It sets `noRedundancy = true`. All operations are no-ops and `finalize` returns `[]`.

**hardlink_activator** (`hardlink_activator/index.ts:72-205`). Checks run in this order:

1. Game not discovered → "Game not discovered."
2. `modPaths[typeId] === undefined` → supported (83-85).
3. `fs.accessSync(modPath, W_OK)` fails → "Can't write to output directory." with `order: 3` and solution text 'To resolve this problem, the current user account needs to be given write permission to "{{modPath}}".' (87-108).
4. `stat(stagingPath).dev !== stat(modPath).dev` → "Works only if mods are installed on the same drive as the game." with `order: 5` (110-148).
   - Solution: "Please go to Settings->Mods and set the mod staging folder to be on the same drive as the game ({{gameVolume}})."
   - `fixCallback` opens Settings → Mods and highlights `#install-path-form`.
5. Either stat throws → "Game not fully initialized yet, this should disappear soon." (149-159).
6. Canary test: write `<staging>/__vortex_canary.tmp`, then `linkSync` it to `__vortex_canary.tmp.link`. Any error except `EMFILE` → "Filesystem doesn't support hard links." (161-182). Both files are removed afterwards; a failed removal is retried async after 100 ms (184-202).

**symlink_activator** (`symlink_activator/index.ts:60-152`). Checks run in this order:

1. Game id in the gamebryo list (`morrowind, oblivion, skyrim, enderal, skyrimse, skyrimvr, fallout3, fallout4, fallout4vr, falloutnv`) or in the unsupported list (`nomanssky, stateofdecay, factorio` on win32) → 'Incompatible with "{{name}}".' (65-75, 261-285).
2. Not discovered → "Game not discovered."
3. `game.details?.supportsSymlinks === false || game.compatible?.symlinks === false` → "Game doesn't support symlinks" (86-88).
4. `accessSync(modPath, W_OK)`, then `ensureAdmin()`. `ensureAdmin` tries `symlinkSync(<userData>/Cookies, <userData>/__link_test)` (235-259). If it fails → "Requires admin rights on windows." If the access check throws → the error message (90-97).
5. Canary symlink in the **deploy target**: `EISDIR` → "Filesystem doesn't support symbolic links."; other non-`EMFILE` errors → 'Filesystem doesn't support symbolic links. Error: "{{error}}"' (99-129).

**symlink_activator_elevated** (`symlink_activator_elevate/index.ts:237-275`):

- On non-win32 → "Elevation not required on non-windows systems".
- Same symlink and gamebryo exclusions as above.
- If `ensureAdmin()` succeeds and env `FORCE_ALLOW_ELEVATED_SYMLINKING !== "true"` → "No need to use the elevated variant, use the regular symlink deployment". So the elevated method is offered only when the regular symlink test fails.
- Operation: link and unlink requests go over an IPC named pipe (id `vortex_elevate_symlink`, line 46; pipe path built under `\\?\pipe\`) to an elevated helper process. Message types are `link-file` / `remove-link` / `quit`, with a 5 s timeout and 3 retries.
- The helper is started through UAC. Optionally it runs as a scheduled task "Vortex Symlink Deployment" (line 44) when `settings.workarounds.userSymlinks` is set.
- The helper is kept alive 5 min while a collection session runs, else 5 s (`symlink_activator_elevate/index.ts:639-668`).
- Helper-side retries: `EPERM/EBUSY/EIO/EBADF/UNKNOWN` 5 × 100 ms. `EISDIR` is reported as "not supported" (`symlink_activator_elevate/remoteCode.ts`).

**move_activator** (`move_activator/index.ts:74-165`):

- `game.details?.supportsMoveActivator === false || game.compatible?.moveActivator === false` → "Game doesn't support the move deployment method".
- Not writable → "Can't write to output directory" with `order: 3`.
- Staging on a different volume → "Works only if mods are installed on the same drive as the game" with `order: 8` and the same fixCallback as hardlink.
- Stat failure → "Game not fully initialized yet, this should disappear soon."
- `onSelected` shows the dialog "Move Deployment" with buttons `Cancel` (→ `UserCanceled`) / `Continue` (167-186).

#### 5.2.4 Choosing and changing the method at game activation

`onGameModeActivated` (`MM/eventHandlers.ts:268-518`):

1. **Configured method still valid.** If nothing is configured but a default resolves, it is stored with `setActivator` and the notification "Using default deployment method" / `<name>` is shown (472-481). The same applies in `updateDeploymentMethod` (245-266).
2. **Configured method no longer valid** (`getCurrentActivator(..., true) === undefined`):
   - **Extension gone:** error "Deployment method no longer available". Vortex cannot clean up (383-397).
   - **Method now valid on re-check:** if `allTypesSupported(old)` now has no errors, nothing changes (402-404).
   - **Compatible fallback exists:** if a supported method lists the old id in `compatible` (`safeFB`), the info "Deployment method changed" is shown and it switches **without purging** (374-377, 406-411, 447-449).
   - **No compatible fallback:** error "Deployment method no longer supported" with the first reason (413-430). The old method's files are then purged via `purgeOldMethod` and `supported[0]` is selected (441-470).
   - `purgeOldMethod` (164-243) uses a manifest-based purge instead of `oldActivator.purge` for a type whose manifest `targetPath` differs (normalized) from the current deploy target, when the old method is fallback-purge-safe (198-207).
3. **Manifest from this instance.** Its `gameId` and `stagingPath` are checked first:
   - `checkStagingGame` (75-101).
   - `checkStagingFolder` (104-162) shows the dialog "Staging folder changed" with choices "From config: {{path}}" / "From manifest: {{path}}" and buttons `Quit Vortex` / `Use selected`. Choosing the manifest path also restores `manifest.deploymentMethod` (337-356).
4. `ensureStagingDirectory` (`MM/stagingDirectory.ts:124-249`) validates the staging tag file `__vortex_staging_folder`, which contains `{"instance":..., "game":...}` (`MM/stagingDirectory.ts:25-34`).

#### 5.2.5 What each method does physically

**Hardlink** (`hardlink_activator/index.ts`):

- `linkFile` (295-303): `ensureDir(dirname)`, then `fs.link(source, link)`. On `EEXIST` it removes the target and links again.
- `unlinkFile` = `fs.unlink` (305-307).
- `isLink` (309-338): `nlink > 1 && ino(link) === ino(source)`. When an inode exceeds the safe integer range (ReFS) it re-stats with `bigint`.
- `purgeLinks` (222-293):
  1. Walk the **staging folder** (`details:true, skipHidden:false`) and collect `idStr` of every file with `linkCount > 1`. The result is cached until `postPurge`.
  2. Walk the **whole deploy target** recursively and unlink every file with `linkCount > 1` whose `idStr` is in that set.
  3. Progress is reported every 1000 files. Unlink errors are only logged.
  - This purge does **not** consult the manifest.

**Symlink** (`symlink_activator/index.ts`):

- `linkFile`: `fs.symlink(source, link)`; `EEXIST` → remove, retry (154-164).
- `unlinkFile` removes only if `lstat().isSymbolicLink()`. Otherwise it logs a warning and resolves as success (166-175).
- `isLink`: `readlink(link) === sourcePath` (221-229).
- `purgeLinks` (177-219): walks the deploy target and unlinks every symlink whose target, relative to the staging folder, does not start with `..` and is not absolute. Errors other than `ENOENT` / `UserCanceled` lead to "Some files could not be purged, please check the log file".

**Move** (`move_activator/index.ts`):

- `createLink` (330-356):
  1. If the source is missing but `<source>.vortex_lnk` exists, restore first.
  2. Write `<source>.vortex_lnk` containing JSON `{"target":"<deployed path>"}`.
  3. Copy the source's atime/mtime onto the lnk file (`utimes`).
  4. `rename(source → deployed path)`.
- `restoreLink` (358-385): `rename(target → source)`. `ENOENT` is ignored; `EXDEV` falls back to `move`. Then the lnk file is removed.
- `finalize` (188-213) strips `.vortex_lnk` from relPaths and keys, because `activate` walks the staging folder, which now holds lnk files.
- `purgeLinks` walks the staging folder for `*.vortex_lnk` and restores each, with concurrency 100 (245-264).
- `stat` falls back to the lnk target (297-303). `getDeployedPath` strips the extension (238-243).
- `linkFile` skips sources that are themselves lnk files (266-273).

### 5.3 Deploy targets, mod types and per-type options

- **`game.getModPaths(gamePath)`** is synthesized by a Proxy (`RS/extensions/gamemode_management/util/getGame.ts:16-40`). It returns an object built as follows:
  - For every registered mod type where `isSupported(game.id)` is true and `getPath(game) !== undefined`, the key is `typeId` and the value is `getPath(game)`. This value is **not** resolved against the game path (19-26).
  - Then key `""` (the default type): `game.queryModPath(gamePath)`, with a falsy value replaced by `"."`. A relative path is resolved against `gamePath` (29-39).
  - Key order is the mod types in **registration order, then `""` last**. All per-type loops iterate this order, so deployment runs type by type in it (`deployableModTypes`, `MM/index.ts:657-659, 393-409`). Types whose path is falsy are skipped (`truthy`).
  - For Cyberpunk, the default key is `"": <gamePath>` (stub `queryModPath: () => "."`; real extension `() => ""`, which becomes `"."`). The Cyberpunk extension registers no mod types itself, **but two bundled generic mod types also apply** because their `isSupported` accepts any game except factorio / microsoftflightsimulator unless `compatible.deployToGameDirectory/dinput/enb === false` (the CP extension sets none of these): `dinput` (priority 100, `getPath` = discovery path, `mergeMods: true`, name "Engine Injector", `extensions/modtype-dinput/src/index.ts:46-63, 91-94`) and `enb` (priority 100, `getPath` = discovery path, test always false, `mergeMods: true`, `extensions/modtype-enb/src/index.ts:51-67, 99-102`). The core `collection` type (priority 200) has `getPath` → `undefined` and is dropped (`RS/extensions/collections/index.ts:846-857`). So the effective map is `{dinput: <game>, enb: <game>, "": <game>}`, all the same directory; the relative order of `dinput` / `enb` depends on extension load order (not determined). A Cyberpunk mod only gets type `dinput` if an install instruction has `destination === "dinput8.dll"` exactly (section 3.9); then it deploys from the `dinput` loop into `<game>` with manifest `<game>\vortex.deployment.dinput.json`. Empty per-type manifests are deleted rather than written (5.10), so normally only `<game>\vortex.deployment.json` exists.
- **`registerModType(id, priority, isSupported, getPath, test, options)`** (`RS/extensions/gamemode_management/util/modTypeExtensions.ts:24-40`). `getModType(id)` returns `undefined` for `""` (12-22).
- **`IModTypeOptions`** (`RS/types/IExtensionContext.ts:1082-1097`):
  - `mergeMods` (bool or function, see below)
  - `name`
  - `customDependencyManagement`
  - `deploymentEssential` (default true): non-essential types only produce warnings in activator selection (5.2.2).
  - `noConflicts`: excludes the type from the dependency manager's conflict calculation (`extensions/mod-dependency-manager/src/index.tsx:678`). It does not affect deployment.
- **Mod type of a mod.** `mod.type` (`""` is the default; `MM/types/IMod.ts:139-152`). A mod is deployed only by the loop for its own type: `filter(mod => (mod.type || "") === typeId)` (`MM/index.ts:310`).
- **Folder layout: `genSubDirFunc`** (`MM/util/deploy.ts:53-78`).
  - Effective option = `modType.options.mergeMods` if defined, else `game.mergeMods ?? true`.
  - `true`: every mod deploys into the root of the type's target (subdir `""`).
  - `false`: every mod deploys into `<target>/<mod.id>/`. The merged-output pseudo-mod (`mod === null`) uses `<target>/zzz_merge/`.
  - Function: `subdir = mergeMods(mod)`. If it throws for `mod === null`, `zzz_merge` is used; other throws propagate.
  - The subdir is stored as `target` in each manifest entry.
- **Game-level options in `IGame`** (`RS/types/IGame.ts`): `queryModPath` (37), `getModPaths` (63), `mergeMods` (162), `mergeArchive` (169), `details` (184; `ignoreDeploy`, `supportsSymlinks`, `supportsMoveActivator`), `compatible` (195; `symlinks`, `moveActivator`, `nulldeployment`), `requiresCleanup` (221), `directoryCleaning: "tag" | "all"` (11, 230), `deploymentGate` (242).

### 5.4 Full deployment, step by step

Implementation: `genUpdateModDeployment` (`MM/index.ts:661-1003`).

1. Resolve the profile: `profileId` or the active profile (690). If undefined, return silently (702-708). If the game or discovery path is missing, reject with "Game no longer available" (712-716).
2. `stagingPath = installPathForGame`, `modPaths = game.getModPaths(discovery.path)`, `activator = getCurrentActivator(state, gameId, true)` (717-720).
3. If there is no activator, report the selected method's first error ("Deployment not possible" / 'Deployment method "{{method}}" not available because: {{reason}}') or warning, then return (722-759).
4. If not `manual`, `await userGate()`. `game.deploymentGate()` is used unless a profile switch is in progress, else `activator.userGate()` (768-774, 790-792).
5. Enter `withActivationLock` (798):
   1. Wait for installs to finish; consume `recentChanges` (807-816).
   2. `startActivity("mods","deployment")`, progress 0 "Loading deployment manifest" (825-827).
   3. For each truthy mod type in order, `lastDeployment[typeId] = loadActivation(...)` (manifest read and cross-instance handling, 5.10) (830-840).
   4. Progress 2: `emitAndAwait("will-deploy", profileId, lastDeployment, deployOptions)`. Then reload the profile so mods disabled by handlers take effect (842-854).
   5. Progress 5: `dealWithExternalChanges(...)` (5.9). This may mutate `lastDeployment[typeId]` (856-865).
   6. Progress 25: `checkIncompatibilities`. If an enabled mod has a `conflicts` rule matching another enabled mod, the warning "Incompatible mods enabled" (action "Show" → dialog "Incompatible mods") is shown and the deploy aborts with `ProcessCanceled("Incompatible mods")` (440-502, 867-868).
   7. Progress 30: `doSortMods` (5.5) (870-871).
   8. Progress 35: `doMergeMods` (5.7) (873-882).
   9. `resetDeploymentFailures`. If any mod type has a falsy path, the dialog "Deployment target unknown" offers `Cancel` (→ `UserCanceled`) / `Ignore` (416-438, 885-892).
   10. `deployAllModTypes` (376-414): sequentially per type, `deployModType` (297-374):
       - Filter the sorted list to this type.
       - `normalize = getNormalizeFunc(targetPath)`.
       - `deployMods(...)` (5.6, 5.8).
       - Annotate entries with `merged` (array of mod ids that influenced a merged output) from `mergeInfluences` keyed by `normalize(relPath)`.
       - Collect "overwritten" mods: mods of this type with no entry whose `source === mod.installationPath` and that are not in any `merged`.
       - `doSaveActivation(...)` writes the manifest. On failure the dialog offers Retry/Ignore (1005-1052). If saving still fails, the error dialog "Saving manifest failed" is shown.
   11. After all types, `reportRedundant` is called unless `activator.noRedundancy` (411-413). It notifies about mods that deployed no files, with actions "Disable selected" / "Close" (586-655).
   12. `setDeploymentPurged(gameId, false)` (905).
6. After the lock is released:
   1. Progress 99: `emitAndAwait("did-deploy", profileId, newDeployment, setTitle, deployOptions)` (910-917).
   2. `events.emit("mods-did-deploy", profileId, newDeployment)` (919).
   3. Progress 100: `bakeSettings` runs `emitAndAwait("bake-settings", gameId, sortedModList, profile)`. It is skipped while activities `conflicts`, `installing_dependencies` or `purging` are running (`shouldSuppressUpdate` 249-265, `bakeSettings` 267-271, call 920-922).
   4. `reportRecordedFailures`, then `setDeploymentNecessary(gameId, failures.length > 0)` (924-925).
7. Errors (937-993):
   - `UserCanceled`: silent.
   - `ProcessCanceled`: warning "Deployment interrupted" with the message.
   - `TemporaryError`: "Failed to deploy mods, please try again".
   - `CycleError`: warning "Mod rules contain cycles" with action "Show" (cycle dialog, 273-295).
   - Others: "Failed to deploy mods". `EMFILE` gets a prefixed message. Reports are disabled for `EPERM` and `EMFILE`.
   - Always: `setDeploymentNecessary(gameId, true)`. Rethrow if `failOnError`.
   - `finally`: `stopActivity`, clear progress (994-998).

**Single-mod deployment.** `deploy-single-mod` → `onDeploySingleMod` (`MM/index.ts:1254-1364`). It emits `will-deploy-single-mod` / `did-deploy-single-mod` (1304, 1361). It uses `activateSingleMod` (`MM/util/deploy.ts:105-124`), which runs `prepare(dataPath, clean=false, lastActivation)` and activates only that mod. It skips relPaths currently provided by mods sorted after it, and the merged folder (`laterStagingFolders`, 93-103).

### 5.5 Which mods are deployed, and in what order

- **Included mods.** `doSortMods(api, profile, mods)` keeps every mod in `persistent.mods[gameId]` (snapshot taken at deploy start, `MM/index.ts:820`) for which `profile.modState[mod.id].enabled === true`. The optional `includeModId` is also kept (`MM/util/sort.ts:130-142`).
  - There is **no filter on `mod.state`** ("downloading" / "installing" / "installed", `MM/types/IMod.ts:10`) in this path.
  - The type filter happens per type (5.3): a mod is deployed only in the loop of its own type, and types with a falsy deploy path are skipped (`MM/index.ts:310, 657-659`).
- **Rules used for sorting** (`MM/util/sort.ts:27-128`):
  - For each mod: `api.lookupModMeta({fileMD5, fileSize, filePath, gameId})` rules from the meta server (errors → `[]`), concatenated with `mod.rules`.
  - Each rule's `reference` is resolved against the enabled mods via `findModByRef`. Only resolvable references count.
  - `before`: edge `mod → ref`. `after`: edge `ref → mod`. **All other rule types (`requires`, `recommends`, `conflicts`, `provides`) are ignored for ordering** (80-90).
  - Every mod is a graph node (95-97).
  - Order = `graphlib.alg.topsort(graph)` (108). The order of unconstrained nodes is graphlib's internal behaviour; graphlib is not vendored in R, so it is **not determinable from source**.
- **Cycles.** graphlib's `CycleException` becomes `CycleError(alg.findCycles(graph))` (113-121). `doSortMods` converts it to `ProcessCanceled("Deployment is not possible when you have cyclical mod rules. " + message)` (144-152), shown as the "Deployment interrupted" warning.
- **Cache.** Results are cached per `gameId` + deep-equal mod list (19-35, 125).
- **Conflict resolution.** The sorted list is activated in ascending order, and later activations overwrite earlier entries in the same normalized key ("mods are activated in order of ascending priority so overwriting is fine here", `MM/LinkingDeployment.ts:396-404`). So **the mod later in topological order wins**: `A before B` means B's file wins.
- **Collections.** `before`/`after` rules from `collection.modRules` are written onto the mods during collection postprocessing (`RS/extensions/collections/postprocessCollection.ts:18-85, 155-183`). This replaces existing before/after rules between the same pair. For mods installed later, `applyCollectionRulesForMod` adds rules only where no order rule exists (123-148).

### 5.6 Building the target file map (activate)

`deployMods` (`MM/modActivation.ts:47-107`) runs once per mod type:

1. If the target is falsy, return `[]` (60-62).
2. `ensureWritable(target)` (16-34). Uses `fs.ensureDirWritableAsync`: create the dir, then write and delete the canary `__vortex_canary` (`RS/util/fs.ts:1027-1039`). On Windows, `EPERM/EBADF/UNKNOWN/EEXIST` shows the dialog "Access Denied" with buttons `Cancel` / `Allow access`, then grants rwx through an elevated helper (`RS/util/fs.ts:1048-1111`).
3. `normalize = getNormalizeFunc(target)`. `activator.prepare(target, clean=true, lastActivation, normalize)` (73-74).
   - `prepare` indexes `lastActivation` by key `normalize(join(file.target || "", file.relPath))` into `previousDeployment`.
   - With `clean = true`, `newDeployment` starts **empty** (`MM/LinkingDeployment.ts:166-179`).
4. For each mod in sorted order (76-84):
   - Add the mod's file overrides to the skip set: `fileOverrideEntries(mod, target, normalize)` (`MM/util/BlacklistSet.ts:21-29`).
   - `activator.activate(<staging>/<installationPath>, installationPath, subDir(mod), skipSet)`.
5. Activate the merged folder `<staging>/__merged[.<typeId>]` with `subDir(null)` and an empty skip set (86-93).
6. On error: `activator.cancel(...)`, then rethrow (94-99). Then `activator.finalize(...)` (101-106).

**`LinkingActivator.activate`** (`MM/LinkingDeployment.ts:373-419`):

- `stat(sourcePath)`, then `turbowalk(sourcePath, ..., {skipHidden:false})` over **all non-directory entries, including hidden files**. For each:
  - `relPath = path.relative(sourcePath, entry.filePath)` (original case, OS separators).
  - Skip-check key = `normalize(join(sourceName, relPath))`. If `blacklist.has(key)`, the file is skipped.
  - Map key = `normalize(join(deployPath(subdir), relPath))`. Value `{ relPath, source: sourceName (= mod.installationPath), target: subdir, time: entry.mtime * 1000 }`.
  - `turbowalk`'s `mtime` is in seconds, so `time` is milliseconds at whole-second resolution (see `MM/util/activationStore.ts:123-126`).
- A source folder that does not exist (`ENOENT` / `ENOTFOUND`) is ignored (411-416).

**Blacklist and skip set: `BlacklistSet`** (`MM/util/BlacklistSet.ts:31-57`):

- **Exact entries.** The constructor list (merge "usedInMerge" paths), normalized, plus the file-override entries added per mod.
- **Pattern entries.** `DEPLOY_BLACKLIST` plus `game.details.ignoreDeploy`, each normalized and compiled with `minimatch(..., {nocase:true, dot:true})`. Unusable patterns are logged and dropped. `has(v)` matches exact entries or any pattern. `DEPLOY_BLACKLIST` (`MM/constants.ts:5-14`) contains these `path.join`ed patterns:
  - `**/.git/**/*`
  - `**/.gitignore`
  - `**/.hgignore`
  - `**/.gitattributes`
  - `**/meta.ini`
  - `**/_macosx/**/*`
  - `**/__MACOSX/**/*`
  - `**/vortex_override_instructions.json`
  - Patterns are matched against `normalize(<installationPath>\<relPath>)`.
- **File overrides.**
  - `mod.fileOverrides` is a list of **absolute paths in the deploy target** that the mod must **not** provide (`MM/types/IMod.ts:170-171`).
  - It is written by the dependency manager's override editor: every non-selected provider of a file gets that file's absolute path added (`extensions/mod-dependency-manager/src/views/OverrideEditor.tsx:303-342`).
  - At deploy each path is converted to `normalize(join(mod.installationPath, path.relative(target, file)))` (`MM/util/BlacklistSet.ts:21-29`). The provider that is **not** listed therefore wins regardless of sort order.
  - When `mergeMods === false`, `path.relative(target, file)` includes the `<mod.id>` subdir while the skip-check key does not. This mismatch is a fact of the source; its effect is not otherwise handled.
- **Merge sources.** `usedInMerge` entries are relative to the mod folder (`MM/modMerging.ts:131-134, 185-186, 195-196`). They are passed to the `BlacklistSet` constructor unprefixed (`MM/index.ts:327`), while `activate` checks `normalize(join(installationPath, relPath))` (`MM/LinkingDeployment.ts:393-396`). This form difference is present in source.

### 5.7 Merged files (`MM/modMerging.ts`, `MM/index.ts:509-584`)

- **Mergers.** Registered with `context.registerMerge(test, merge, modType)` (`MM/index.ts:245-247, 2355-2359`). At deploy, each merger's `test(game, discovery)` decides if it applies (`MM/index.ts:518-524`).
- **Merge types.** The types that need merging are those with an applicable merger, plus `""` if `game.mergeArchive` is defined (527-531).
- **Output folder.** For each merge type, `<staging>/<mergedSourceName(typeId)>` is deleted, where `mergedSourceName = typeId ? "__merged.<typeId>" : "__merged"` (`MM/modMerging.ts:21-26`; `MM/index.ts:541-545`).
- **`mergeMods(...)`** (`MM/modMerging.ts:144-289`), for each mod of the type in sort order and each of its files:
  - **Archive merges.** If `game.mergeArchive(filePath)` matches, the file is added to `usedInMerge` and an archive merge is queued. The base is the `.vortex_backup` copy if present. An unsupported archive type is logged, notified with id `archive-merge-unsupported`, and removed from `usedInMerge` so the original deploys (264-276).
  - **File mergers.** Otherwise, the first merger whose `match.filter` accepts the file is used:
    - `realDest = <staging>/__merged[.<merger.modType>]`; the relPath is added to `usedInMerge`.
    - For each `baseFiles(deployedFiles)`, the first influence copies the base file (from backup if it exists, else after removing the deployed link, else the original). Then `merger.merge(file, realDest)` is called (193-230).
- **Result.** `mergeInfluences[normalize(outPath)] = {modType, sources:[modIds]}`, regrouped by the mod type that deploys the output (`MM/index.ts:567-580`).
- The merged folder is deployed last for its type (5.6 step 5), so it overrides everything.
- External changes on sources whose basename starts with `__merged` are resolved automatically (5.9).
- Neither the Cyberpunk stub nor the real extension registers a merger or a `mergeArchive` (no `registerMerge` / `mergeArchive` in `cp2077-ext/src/index.ts:189-422`). Merging is a no-op for Cyberpunk.

### 5.8 `finalize`: link operations, game-file backups, failures, cleanup

`LinkingActivator.finalize` (`MM/LinkingDeployment.ts:183-362`):

1. **Diff** (`diffActivation`, 842-855), comparing previous and new keys:
   - `added` = keys only in new.
   - `removed` = keys only in previous.
   - `sourceChanged` = in both, `source` differs.
   - `contentChanged` = in both, same `source`, `time` differs.
2. **Remove `removed`** with concurrency 50 via `removeDeployedFile(..., restoreBackup=true)` (249-263, 747-797):
   - Call `unlinkFile(<target>/<entry.target>/<relPath>, <staging>/<source>/<relPath>)`. `ENOENT` counts as success (code is duck-typed because the elevated IPC returns plain objects).
   - Then `rename(<out>.vortex_backup → <out>)`, errors ignored. **This restores the original game file.**
   - Delete the key from `previousDeployment`.
   - On failure: the key is copied back into `newDeployment` so the manifest still lists it, and a failure is recorded.
3. **Unlink changed files.** `unlinkChanged(sourceChanged)` then `unlinkChanged(contentChanged)`, concurrency 50, with no backup restore. Keys whose unlink failed are dropped from re-linking (264-277, 719-745).
4. **Deploy `added`** with concurrency 100 via `deployFile(key, replace=false)` (279-299, 799-840):
   - If `isLink(out, src)` is already true, nothing is backed up and the link is re-created.
   - Otherwise `backUpGameFile(out)` (`MM/LinkingDeployment.ts:57-68`):
     - If `out` is absent (`lstat` `ENOENT`), return.
     - If `out + ".vortex_backup"` already exists, throw `"<backup>" already exists`. The file is recorded as a failure and not deployed.
     - Else `fs.renameAsync(out, out + ".vortex_backup")`.
   - Any non-`ENOENT` backup error rejects the deploy of that file ("continuing could cause data loss", 825-832).
   - Then `linkFile(out, src, dirTags)`, and `previousDeployment[key] = newDeployment[key]`.
   - `ENOENT` failures (source vanished) are logged but **not** recorded as failures.
5. **Deploy changed** (`sourceChanged + contentChanged`) with concurrency 100 via `deployFile(key, replace=true)`. No backup is taken (301-319).
6. **Failures.** Dispatched with `addDeploymentFailures(gameId, failures)` (321-323), each `{source, relPath, outputPath}`. At most 100 are kept (`MM/constants.ts:25-26`). Notification id `deployment-failed` (`MM/constants.ts:19-20`).
7. **Directory cleanup after deploy.** If `removed.length > 0` and (`gameRequiresCleanup` or `settings.mods.cleanupOnDeploy`), call `postLinkPurge(target, doRemove=false, restoreBackups=false, directoryCleaning)` (325-338).
   - `gameRequiresCleanup = game.requiresCleanup ?? (game.mergeMods !== true)`; for the Cyberpunk stub this is `true`, but for the **real extension** (`mergeMods: true`, no `requiresCleanup`) it is **`false`**, so deploy-time directory cleanup only happens if the user enabled `cleanupOnDeploy`. Purge (5.11) still removes empty tagged directories.
   - `cleanupOnDeploy` defaults to `false` (`MM/reducers/settings.ts:27`).
8. **Return value.** `Object.values(previousDeployment)`, which after the steps above equals what is actually on disk (340-345). Progress is reported every 1000 operations (216-225).

**Directory tags.**

- `directoryCleaning = game.directoryCleaning || "tag"`; `dirTags = (directoryCleaning === "tag")` (227-229).
- When a link's parent directories are created, `ensureDir` writes a tag file into **each directory it creates**, with text "This directory was created by Vortex deployment and will be removed during purging if it's empty" (667-693). The callback runs per created dir (`RS/util/fs.ts:649-682`).
- Tag file name on Windows: `__folder_managed_by_vortex`. Elsewhere: `.__folder_managed_by_vortex`. Legacy name `__delete_if_empty` is also recognized (`src/shared/src/constants.ts:11-15`; `MM/LinkingDeployment.ts:98-103`).
- The move activator calls `ensureDir` without `dirTags`, so it always tags (`move_activator/index.ts:271-272`).

### 5.9 External-change detection and resolution

**Detection.** `LinkingActivator.externalChanges` (`MM/LinkingDeployment.ts:502-607`) runs with concurrency 200 over the last deployment's entries:

- `stat(<staging>/<source>/<relPath>)`. `ENOENT` / `ENOTFOUND` → `sourceDeleted`. Other errors are only logged.
- `lstat(<target>/<entry.target>/<relPath>)`. `ENOENT` / `ENOTFOUND` → `destDeleted`.
- Classification (`changeType`):
  - `srcdeleted`: source gone, dest present, and `canRestore()` (hardlink / move only).
  - `deleted`: dest gone, source present.
  - `refchange`: both present but `isLink` false (for example a file replaced by a real copy). Carries `sourceTime` / `destTime`.
  - `valchange` detection is commented out (593-600).
- `deduplicate` keeps one change per `${source}\u0000${relPath}`, preferring `deleted` / `srcdeleted` (695-717; key format `MM/util/deployedFilePath.ts`).

**Resolution.** `dealWithExternalChanges` (`MM/util/externalChanges.ts:327-422`), called during deploy (5.4, step 5.5) and purge (5.11, step 7):

1. **Bucket each change** (`classifyExternalChange`, 206-217):
   - Source basename starts with `__merged` → **merged**.
   - Collection installation active, or `recentChanges` contains `change.source` → **autoResolved**.
   - Else → **rest**.
2. **merged / autoResolved** get `defaultInternalAction` without asking (254-265): `refchange → drop`, `valchange → nop`, `deleted → restore`, `srcdeleted → drop`.
3. **rest** is shown in the dialog "External Changes" (`MM/views/ExternalChangeDialog.tsx`) with these defaults (`defaultAction`, 170-191):
   - `refchange → newest`
   - `valchange → nop`
   - `deleted → restore`
   - `srcdeleted → import` if the mod's staging folder still exists, else `drop`.

   Choices per type (`ExternalChangeDialog.tsx:51-97`):
   - `refchange`: `drop` "Revert change (use staging file)", `import` "Save change (use deployed file)", `newest` "Use newer file".
   - `valchange`: `nop` "Save change".
   - `deleted`: `restore` "Revert change (restore file)", `delete` "Save change (delete file)".
   - `srcdeleted`: `import` "Revert change (restore file)", `drop` "Save change (delete file)".

   The body text reads "Mod files were changed outside Vortex. You can undo these changes now or apply them permanently." There is a "Show individual files" toggle (164-189). Buttons are `Cancel` (tooltip "Cancel deployment"; → `UserCanceled`, deployment cancelled) and `Confirm`. If more than one deletion is chosen, a confirmation with `Back` / `Continue` follows (around 569-593). Dialog plumbing: `RS/actions/session.ts:72-96`.
4. **Apply actions** (`applyFileActions`, 47-168):
   - `newest` becomes `drop` if `sourceModified > destModified`, else `import`.
   - `drop`: remove the deployed file.
   - `delete`: remove the staging file.
   - `import`: remove the staging file, then `move(deployed → staging, overwrite)`; `ENOENT` is tolerated.
   - Entries with `restore`, `drop`, `delete` or `import` are **removed from `lastDeployment`**, so the deploy treats them as new and re-creates links (or does nothing for deleted sources).
   - `nop` is left to normal deployment.
   - Events: `mod-content-changed` for affected mods; `check-file-override-redundancies` for `srcdeleted + drop`.

### 5.10 Deployment manifest

**Files** (`MM/util/activationStore.ts:37-46`). `typeTag = modType ? modType + "." : ""`.

| purpose | path |
|---|---|
| Manifest | `<deploy target of type>/vortex.deployment.<typeTag>json`; for the default type: `<target>/vortex.deployment.json` |
| Binary backup | `<staging>/vortex.deployment.<typeTag>msgpack` |
| Legacy JSON backup | `<staging>/vortex.deployment.<typeTag>json`; only read as a fallback; deleted after every successful manifest write |

**Schema** (writer `saveActivation`, `MM/util/activationStore.ts:556-622`; type `MM/types/IDeploymentManifest.ts`; version upgrader `MM/util/manifest_formats/format_1.ts`). Written as `JSON.stringify(data, undefined, 2)` with keys in this order:

```json
{
  "instance": "<state.app.instanceId>",
  "version": 1,
  "deploymentMethod": "<activator id, omitted if undefined>",
  "gameId": "<game id>",
  "deploymentTime": 1700000000000,
  "stagingPath": "<absolute staging folder>",
  "targetPath": "<absolute deploy target of this type>",
  "files": [
    {
      "relPath": "<path relative to target/subdir, original case, OS separators>",
      "source": "<mod.installationPath | __merged | __merged.<type>>",
      "target": "<subdir: \"\" when mergeMods, else mod id or zzz_merge>",
      "time": 1690000000000,
      "merged": ["<modId>", "..."]
    }
  ]
}
```

- `IDeployedFile = {relPath, source, merged?, target?, time}` (`MM/types/IDeploymentMethod.ts:44-72`).
- `time` is the staging file's mtime in ms at whole-second resolution (5.6). `deploymentTime` is `Date.now()`.
- `instance` comes from `state.app.instanceId`, set at startup from app metadata (`RS/renderer.tsx:527`).

**Write** (`saveActivation`):

1. Serialize, then re-parse to validate. If that fails, the JSON is written to `<temp>/failed_manifest.json` and the call rejects (575-586).
2. If `files.length > 0`: write the msgpack backup **synchronously and atomically** (`writeAtomicSync`; errors only logged). Then `writeFileAtomic(manifestPath, json)`, then remove the legacy JSON backup (`ENOENT` OK) (593-600, 614-621).
3. If `files.length === 0`: delete the msgpack backup and **delete the manifest** (601-613).

**When written:**

- After each mod type's deploy (`MM/index.ts:351-359`).
- After a purge, with leftovers (5.11).
- After a cross-instance purge or fallback purge, with `[]`.

**Read** (`getManifestImpl`, 261-330):

- `ENOENT` → empty manifest `{version:1, instance, files:[]}`.
- `EPERM` → error "The manifest file ... is inaccessible due to insufficient permissions..." (not reportable).
- Parse failure (`readManifest`, 87-121: JSON with BOM stripped, or msgpack for Buffers; upgraded via the formats table) → try the msgpack backup, then the legacy JSON backup. The dialog "Manifest damaged" ("The deployment manifest has been corrupted. Fortunately we have a backup that seems to be intact.") offers `Cancel` / `Restore from backup`. If the backup is unreadable, the error says 'You should delete it, then immediately click the "Purge" button on the "Mods" page, then deploy again.'
- `repairManifest` drops entries lacking `relPath`, `source` or `time`, and defaults a missing `version` / `instance` (60-85).

**Reconciliation and other-instance handling:**

- **Different instance** (`loadActivation`, 511-554). If `manifest.instance !== instanceId` and it lists files, the dialog "Purge files from different instance?" offers `Cancel` / `Purge`.
  - Text varies by safety: unsafe if the previous method is known and `!isFallbackPurgeSafe` (190-218, 527-534).
  - `Purge` → `purgeDeployedFiles` deletes each listed file **only if** its `mtime` is within 1000 ms of `time` (`isDeployedFile`, 123-126, 172-188). Then an empty manifest is saved and the deploy continues with `[]`.
  - `Cancel` → `UserCanceled` (deploy aborted).
- **Staging path or game mismatch** is handled at game activation (5.2.4).
- **Target path mismatch** is handled when switching methods (`purgeOldMethod`, 5.2.4).
- **`fallbackPurge(api, gameId)`** (349-414) is a manifest-only purge for all types. It asks "Purge mod files?" (`Cancel` / `Purge`) when the manifest's method is unknown or not fallback-safe (332-347, 363-373). It is used by `purge-mods` with `allowFallback`, and by staging-folder reinitialize (`MM/stagingDirectory.ts:181-204`).
- Code comment: "the manifest is intended only as kind of a fallback ... core functionality ... is designed to work cleanly even if the manifest is deleted by the user" (463-475). The normal purge (5.11) does not use the manifest to decide what to unlink, only to record leftovers.

**Locking:** in-process only (5.1); atomic file writes. No OS-level lock: **not found in source**.

### 5.11 Purge

**`purgeMods(api, gameId?, isUnmanaging?)`** (`MM/util/deploy.ts:150-217`):

1. Profile = last active profile for the game, or the active one. When unmanaging, any profile of the game is used. No profile → `TemporaryError("No active profile")`.
2. Read the `""` manifest. If it names a `deploymentMethod`, purge with **that** activator; else with the current one. An `ENOENT` failure while unmanaging resolves.

**`purgeModsImpl`** (219-383):

1. Undiscovered game → info "Can't purge because game is not discovered" and return. No activator or staging → `NoDeployment`. Tools running → info and return (229-261).
2. `withActivationLock(..., tryOnly=true)`. This does nothing if another deploy or purge holds the lock (5.1).
3. `startActivity("mods","purging")`.
4. `await activator.prePurge(stagingPath)`.
5. `lastDeployment = loadAllManifests(...)`: per truthy type `loadActivation`, which includes the other-instance dialog (`MM/util/deploy.ts:126-148`).
6. `emitAndAwait("will-purge", profileId, lastDeployment)`.
7. Progress 10: `dealWithExternalChanges(...)` without `recentChanges` (328-335).
8. Progress 25–75: per type, sequentially, `activator.purge(stagingPath, modPaths[typeId], gameId, progress)` (338-344).
9. **Leftovers.** `savePurgeLeftovers` per type rewrites each manifest with only the entries still present on disk (`filesStillDeployed`: `lstat` path; symlink → still deployed; else `|mtime − time| < 1000`; concurrency 256). It is deleted if none remain (`MM/util/activationStore.ts:131-170`; `MM/util/deploy.ts:301-314, 346-348`). This is also done on error.
10. `ProcessCanceled` → treated as cancelled. Other errors propagate.
11. `finally`:
    - `activator.postPurge()`.
    - If not failed: `setDeploymentPurged(gameId, true)` unless cancelled, then `emitAndAwait("did-purge", profileId)`.
    - Stop activity and clear progress (358-374).

**`LinkingActivator.purge(installPath, dataPath)`** (`MM/LinkingDeployment.ts:449-481`):

- Falsy `dataPath` → no-op.
- `stat(dataPath)` (`ENOENT` → resolve).
- `purgeLinks(installPath, dataPath)` (method-specific, 5.2.5).
- Then `postLinkPurge(dataPath, doRemove=false, restoreBackups=true, directoryCleaning)`.

**`postLinkPurge(baseDir, doRemove, restoreBackups, mode)`** (`MM/LinkingDeployment.ts:857-971`):

1. Non-recursive `turbowalk(baseDir, {recurse:false, skipHidden:false, skipLinks:false})`.
2. `doRemove = doRemove || (mode === "all" ? true : baseDir contains a tag file)`. The flag is inherited by all subdirectories.
3. Recurse into each subdirectory **sequentially**. If any child is not removed, this dir is not empty.
4. Non-tag files present → not empty. If `restoreBackups`, every file with extension `.vortex_backup` in this dir is restored via `restoreBackup` (973-1047):
   - `rename(x.vortex_backup → x)`; `ENOENT` is ignored.
   - `EEXIST` → dialog "Confirm" with buttons `Keep Existing File` (delete the backup) / `Restore Vortex Backup` (delete the existing file, retry).
   - `UserCanceled` → dialog "Really cancel" / "Try again".
5. If empty and `doRemove`: delete the tag file (`TAG_NAME`, falling back to the legacy name; `ENOENT` OK), then `rmdir`. A failed `rmdir` is only logged. Returns `true`.
6. A missing directory is logged only at the top level (`reportMissing`).

**Ordering relative to deploy:**

- Deploy and purge share `withActivationLock`.
- A purge requested while any deploy or purge holds the lock is silently skipped (`tryOnly`, 5.1). A deploy requested during a purge waits in the queue.
- After a purge, `persistent.deployment.purged[gameId] = true`; the next successful deploy sets it to `false` (`MM/index.ts:905`).
- Backups are restored on purge and on per-file removal during deploy (5.8 step 2). They are **not** restored by the deploy-time directory cleanup.

**Removing a mod** uses `undeploy` (`MM/eventHandlers.ts:620-741`, from `onRemoveMods` 790-946). Purge within one path is `purgeModsInPath` (`MM/util/deploy.ts:385-492`).

### 5.12 Path normalization, case sensitivity, long paths

**`getNormalizeFunc(testPath, params?)`** (`RS/util/getNormalizeFunc.ts:103-139`). All deploy keys use it.

**Case-sensitivity probe** (`isCaseSensitive`, 52-90):

1. `readdir(testPath)` and pick a name that has case variants.
2. `stat` (bigint) the name, its lower-case form and its upper-case form. The folder is case-insensitive iff all three stats succeed with identical `ino`.
3. If no suitable name exists, or the probe errors, retry on the parent directory. At the root, assume **case-insensitive on win32** and case-sensitive elsewhere (39-50).
4. Because the probe is per directory, it also detects NTFS per-directory case sensitivity.
5. If the path does not exist (`ENOENT`), the whole function retries with the parent (128-134).

**Composed transform**, applied in this order (default params; 115-126):

1. Case-insensitive folders only: `input.toUpperCase()` (JS default Unicode mapping).
2. Win32 only: replace `/` with `\`.
3. `String.prototype.normalize()` (NFC).
4. `path.normalize(...)`, then remove **one** trailing `\` or `/`.

**Usage.** Keys = `normalize(join(subdir, relPath))`, relative to the deploy target (`MM/LinkingDeployment.ts:172-175, 395`). The **stored** `relPath` keeps the source spelling of the winning mod. Two mods whose files differ only by case collide on one key, and the later mod wins (5.5).

**Other case-insensitive comparisons:**

- Blacklist patterns use `nocase:true` (5.6).
- The install-time conflict check lowercases keys (`MM/util/destinationConflicts.ts:27-34, 219-241`).
- `checkStagingFolder` and `purgeOldMethod` compare paths through the same normalize (`MM/eventHandlers.ts:113-115, 191-201`).

**Long paths / MAX_PATH:**

- No `\\?\` prefixing, MAX_PATH handling or `ENAMETOOLONG` handling exists in the deployment code. The only `\\?\` usage is the elevated helper's named pipe (`RS/util/fs.ts:1007`).
- The only length guard is in the staging-path settings validation: more than 100 characters → warning, more than 200 → error, both "Staging path shouldn't be too long, otherwise mod installers may fail." (`MM/views/Settings.tsx:932-937`). The settings view also rejects reserved directories, children of the app folder, relative paths and invalid characters (918-949).
- Any further long-path behaviour: **not found in source**.

### 5.13 Filesystem retry behaviour used by deployment (`RS/util/fs.ts`)

**Constants.** `NUM_RETRIES = 5` (120), `RETRY_DELAY_MS = 100`. `RETRY_ERRORS = {EPERM, EBUSY, EIO, EBADF, ENOTEMPTY, EMFILE, UNKNOWN}` (121-122).

**`errorRepeat`** (402-468):

- Retryable codes are retried silently, with a 100 ms delay or 1000 ms on the last try.
- After that:
  - `EBUSY` / native 1224 → dialog "File busy" (`Cancel` / `Retry`), listing the locking processes (367-400).
  - `ENOSPC` → query dialog; `EBADF` / `EIO` → I/O query.
  - `EPERM` → offer an elevated permission unlock (431-462).
  - `UNKNOWN` → `unknownErrorRetry`.

**Per-operation behaviour:**

| operation | lines | behaviour |
|---|---|---|
| `linkAsync` | 764-786 | `errorHandler` per retry |
| `unlinkAsync` | 792-830 | `ENOENT` = success; `EPERM` on a directory becomes `EISDIR` |
| `renameAsync` | 833-865 | `RETRY_ERRORS` retried with linear backoff `(n) * 100 ms`; `EPERM` with a directory destination rejects |
| `rmdirAsync` | 867-881 | `ENOENT` = success; retries `RETRY_ERRORS` |
| `ensureDirAsync` with a callback | 621-682 | creates directories one level at a time so the callback (tag writing) fires per created directory |

### 5.14 Status of the `mod-pipeline` planner / journal / lockfile

- **Package.** `packages/mod-pipeline` (`resolve.ts`, `plan.ts`, `journal.ts`, `lockfile.ts`, `pathKey.ts`, `diskScan.ts`, `gameInstall.ts`) implements a pure resolver, planner and journal:
  - Later mods win; `overriddenPaths` are skipped (`resolve.ts`).
  - Path key = `toUpperCase().normalize("NFC")`; the first spelling is kept (`pathKey.ts`).
  - Operations are `BACKUP / UNLINK / RESTORE / LINK`, driven by a destination-state table (`plan.ts` `OPERATIONS_BY_STATE`), with non-LINK operations first (`inApplyOrder`).
  - JSONL journal (`journal.ts`).
  - Lockfile `{version:1, gameId, install, files}` (`lockfile.ts`).
  - The README states "Backups are taken, never restored".
- **Live wiring is shadow/telemetry only:**
  - `MM/util/resolveLockFile.ts` limits resolution to `RESOLVED_GAMES = {"skyrimse"}` (line 36).
  - It runs only when planner telemetry is on: telemetry enabled, logged in, and feature flag `vortex-planner-telemetry` (`RS/extensions/analytics/utils/plannerPlanEvent.ts:44-50`).
  - It scans before `will-deploy` / `will-remove-mods` / `will-deploy-single-mod`, plans on `did-sort-plugins`, and logs operations plus a shadow comparison against the real deployment (`MM/util/shadowComparison.ts`).
  - Registered at `MM/index.ts:1740`.
  - **No Apply step exists.** `MM/util/journalStorage.ts` is only referenced by its own test.
  - A "Plan" page is registered only in development (`MM/index.ts:2178-2186`).
- **Conclusion.** The live deployment for any game, Cyberpunk included, is `LinkingActivator` as described in 5.4–5.11.

**Unrelated module.** `src/main/src/gameFolderCheck/*` is an analytics game-folder verification (Steam depot comparison). It recognizes the folder tags, the deployment manifest and the `.vortex_backup` suffix (`src/main/src/gameFolderCheck/reconcile.ts:1-27`), but it is not part of deployment.

---

## 6. Load order and post-deploy hooks

### 6.1 Two load-order systems

| | File-based load order ("FBLO") | Legacy generic load order |
|---|---|---|
| Extension | `FBLO/` | `RS/extensions/mod_load_order/` |
| Registration | `context.registerLoadOrder(gameInfo, extPath)` (`FBLO/index.ts:162-164`); runtime API `addLoadOrderPage(gameInfo, isContributed?)` (`FBLO/index.ts:168-173`) | `context.registerLoadOrderPage(gameEntry)` (`mod_load_order/index.ts:34-36`) |
| Page | "Load order", id `file-based-loadorder`, priority 30, hotkey E; visible when any registered load order for the game is in use (`FBLO/index.ts:50-58`) | "Load order", id `generic-loadorder`, priority 120 (`mod_load_order/index.ts:17-32`) |
| Collection feature id | `file_based_load_order_collection_data` (`FBLO/index.ts:175-194`) | `generic_load_order_collection_data` (`mod_load_order/index.ts:38-57`) |

The real Cyberpunk extension uses **FBLO** (`registerLoadOrder`): on Vortex 2.10+ two named orders, `cyberpunk2077-archive` and `cyberpunk2077-redmod`; on older Vortex only the REDmod one. See 2C.6 for the exact callbacks and on-disk formats.

### 6.2 `registerLoadOrder` API (`ILoadOrderGameInfo`, `FBLO/types/types.ts:87-253`)

**Identification and display:**

- `gameId`
- `loadOrderId?`: omitted means the primary, id `"default"` (`DEFAULT_LOAD_ORDER_ID`, 78). Must match `/^[A-Za-z0-9_-]+$/` (`FBLO/registry.ts:5`).
- `displayName?`, `priority?`: tab order is primary first, then by priority, then registration order (`FBLO/registry.ts:55-66`).
- `adoptsLegacyOrder?`: a named order that, when first read with no own order, copies the primary (`FBLO/adoption.ts:6-17`).
- `conflictWinner?: "first" | "last"`: display only.

**Behaviour flags:**

- `toggleableEntries?`: the doc comment says default true, but the page uses `gameEntry.toggleableEntries || false` (`FBLO/views/LoadOrderPanel.tsx:100`). So **checkboxes are off unless set to true**.
- `clearStateOnPurge?`: documented "Defaults to true". It is **not referenced anywhere else in `RS/`**; no effect was found.
- `usageInstructions?`: string or React component (`LoadOrderPanel.tsx:107`).
- `customItemRenderer?`, `uniformRowHeight?`.
- `noCollectionGeneration?`.

**Callbacks:**

- `serializeLoadOrder(loadOrder, prev): Promise<void>`: write to disk.
- `deserializeLoadOrder(): Promise<LoadOrder>`: read from disk.
- `validate(prev, current): Promise<IValidationResult | undefined>`. `undefined` means valid. Otherwise `{invalid: [{id, reason}]}`, which becomes `LoadOrderValidationError` (263-288).
- `condition?()`: `false` hides the load order and disables all of its handlers (`isInUse`, `FBLO/handlers.ts:46-47`).

**Registration** is rejected (logged only) for an invalid id, a duplicate `(gameId, loadOrderId)`, an adopter without id, or a second adopter (`FBLO/registry.ts:32-53`; `FBLO/gameSupport.ts:47-68`).

**Entry type** `ILoadOrderEntry = {id, enabled, name, locked?: true|false|"true"|"false"|"always"|"never", modId?, data?}` (`FBLO/types/types.ts:1, 31-56`). Zod schema `looseObject`, so extra keys survive (`FBLO/types/schemas.ts:6-13`). `modId` must be set for Vortex-managed mods (comment 46-51).

### 6.3 Where load order is stored

| state path | contents | source |
|---|---|---|
| `persistent.loadOrder[profileId]` | Primary FBLO order (array). Shared with legacy `mod_load_order` (object keyed by mod id: `{pos, enabled, prefix?, data?, locked?, external?}`) and the core `setLoadOrder(id, order)` action. Objects passed to `setFBLoadOrder` are converted to arrays | `FBLO/reducers/loadOrder.ts:7-69`; `mod_load_order/types/types.ts:32-57`; `RS/actions/loadOrder.ts:3-18` |
| `persistent.loadOrders[profileId][loadOrderId]` | Named FBLO orders (arrays) | `FBLO/reducers/multiLoadOrder.ts:6-55` |
| `session.fblo` | `refresh`, `validationResult[profileId][loadOrderId]`, `heldForDeploy[profileId][loadOrderId] = {loadOrder, awaitedVortexModIds}`, `activeLoadOrder` | `FBLO/reducers/session.ts:7-72`; bindings `FBLO/reducers/bindings.ts:7-11` |

**Import / export file format.** `{"version":1, "loadOrderId":"<id>", "entries":[...]}`, written with 2-space indent. A bare array is also accepted on import (`FBLO/loadOrderFile.ts:8-54`; UI `FBLO/index.ts:93-150`).

### 6.4 When FBLO reads and writes the game's order (`FBLO/handlers.ts:443-486`)

**Write.** Serialization happens **only** in `handleLoadOrderChange` (156-185): on any change to `persistent.loadOrder` or `persistent.loadOrders` for the **active** profile's in-use load orders.

1. If a hold exists for that order: no write. If the hold awaits mods and the new order lists them all, the held order is restored (164-172).
2. Else, if the order changed (`diffLoadOrder`: added, removed or reordered), call `serializeLoadOrder(next, prev)`.
3. Then `validateLoadOrder`, which calls `gameEntry.validate(prevStored, next)` and throws `LoadOrderValidationError` if invalid (107-134).
4. Errors go to `errorHandler` (`FBLO/util.ts:73+`).

**Read** (`deserializeLoadOrder`):

- When the page mounts (`onStartUp`, 411-439; validated against the stored order).
- When all tools or the game have exited (`toolsRunning` becomes empty, 274-284).
- On profile changes (260-272).
- On `did-deploy` and `did-purge` (6.5).
- On `mods-did-deploy` for awaiting holds (383-408).
- For collection generation (6.6).

**Holds:**

- `will-purge` holds every non-empty in-use order of the profile with no awaited mods (371-379).
- `will-remove-mods` / `will-remove-mod` with `removeOptions.willBeReplaced === true` hold the orders that list the replaced mods (356-369, 332-354).

**While a collection installation session is active** (`isInstallationActive`), all of the following are skipped: change handling, reconcile after deploy/purge, holds, and `onModsDidDeploy` (188-201, 296-298, 342, 390).

### 6.5 Reconciliation after deploy/purge, and the REDmod note

`reconcileProfileLoadOrders(profileId, afterDeploy)` (`FBLO/handlers.ts:289-330`) is registered on `did-deploy` (afterDeploy = true) and `did-purge` (false) (476-482). For each in-use load order:

1. `fromGame = deserializeLoadOrder()`.
2. If a hold exists (after deploy only) and the game now lists all awaited mods, or an awaited mod no longer exists, restore the held order (313-316). `restoreHeldLoadOrder` calls `reconcileLoadOrder(held, fromGame, mods)` and releases the hold (137-152).
3. Otherwise:
   - After deploy: `setFBLoadOrder(reconcileLoadOrder(stored, fromGame, mods))`.
   - After purge: `setFBLoadOrder(loadOrderToPersist(stored, fromGame))`.
   - This dispatch then triggers 6.4, i.e. serialize if it differs from the stored order.

**`loadOrderToPersist(stored, deserialized)`** (`FBLO/resolveLoadOrder.ts:5-13`): if `deserialized` is undefined or empty, return `stored ?? []`; else return `deserialized`. "A game reports nothing both when it has nothing ordered and when its read failed, so the persisted order wins that tie."

**`reconcileLoadOrder(stored, fromGame, mods)`** (`FBLO/reconcile.ts:115-140`):

1. If either side is empty, return `loadOrderToPersist(stored, fromGame)`.
2. For each game entry, find the stored entry it continues. Try the same `id` first, then these continuity keys in order, each used only if unique on both sides (59-80):
   - `vortex-mod\0<modId>\0<name>`
   - `nexus-file\0<attributes.fileId>\0<name>`
   - `nexus-mod\0<attributes.modId>\0<name>`
3. Unlocked entries that continue a stored entry keep the **slots they occupy in the game's list**, but are re-filled **in stored order**.
4. New entries keep the game's slot. Stored entries the game no longer reports drop out. Locked entries keep the game's slot.

`CHANGELOG.md:363` records this fix: "Stored load order replaced by an empty one when the game reports none, e.g. Cyberpunk 2077 losing its REDmod order during deployment (#24407)". The empty-read rule above implements it.

### 6.6 How collections carry and apply load order

**Generate** (publish) (`FBLO/collections/loadOrder.ts:25-67`). For each in-use load order:

1. `genCollectionLoadOrder` (`FBLO/util.ts:28-54`) calls `deserializeLoadOrder()`, filters to entries whose `modId` is an included, non-`collection` mod, and validates.
2. Output:
   - `loadOrder`: the primary's order, or the adopter's if there is no primary; `[]` if neither.
   - `fbLoadOrders`: `[{id, entries}]` for the named orders.
3. Opted out by `noCollectionGeneration` (`FBLO/index.ts:186-192`).

**Apply** (install) (`FBLO/collections/loadOrder.ts:80-104`):

1. Validate `collection.fbLoadOrders` with zod; failure → `CollectionParseError`.
2. `dispatch(setFBLoadOrder(profileId, collection.loadOrder))` into the **primary** slot of the game's last active profile.
3. Each named order whose id is registered is dispatched to its slot. Unknown ids are logged as warnings and skipped.

The parser is invoked from `postprocessCollection` (`RS/extensions/collections/postprocessCollection.ts:155-183`) after all required mods are installed (`InstallDriver.finalizeInstalledCollection`, `RS/extensions/collections/util/InstallDriver.ts:774-815`). The sequence is:

1. Apply collection mod rules.
2. `deploy-mods` with `{isCollectionPostprocessCall: true}`.
3. Each collection feature's `parse` (FBLO and legacy load order among them).
4. `parseGameSpecifics`.
5. Emit `collection-postprocess-complete`.

Whether the collection install session is still "active" when `parse` dispatches (which would suppress the immediate serialize, 6.4) was **not determined**.

**Legacy system** (`mod_load_order/collections/loadOrder.ts:17-69`):

- Generate: `persistent.loadOrder[profileId]` filtered to included mods.
- Apply: `setLoadOrder(profileId, collection.loadOrder)`.
- The legacy entry's `preSort` / `filter` / `callback` are page-driven (`mod_load_order/types/types.ts:130-182`).

### 6.7 Hooks available to a game extension around deployment

**Events** (declared `MM/index.ts:182-210`; emitted where cited):

| event | args | when | awaited |
|---|---|---|---|
| `will-deploy` | `(profileId, deployments: Record<typeId, IDeployedFile[]>, options?)` | after manifests load, before external-change check (`MM/index.ts:843`) | yes (`emitAndAwait`); handlers may disable mods, and the profile is re-read |
| `did-deploy` | `(profileId, newDeployment, setTitle(title), options?)` | after the activation lock is released (`MM/index.ts:911-917`) | yes |
| `mods-did-deploy` | `(profileId, newDeployment)` | right after `did-deploy` (`MM/index.ts:919`) | no (plain emit) |
| `bake-settings` | `(gameId, sortedModList, profile)` | after `did-deploy`/`mods-did-deploy` unless suppressed (`MM/index.ts:249-271, 922`) | yes |
| `will-purge` | `(profileId, deployments)` | after manifests load, before links are removed (`MM/util/deploy.ts:325`; also `MM/eventHandlers.ts:186`) | yes |
| `did-purge` | `(profileId)` | after `postPurge`, only if successful (`MM/util/deploy.ts:366`) | yes |
| `will-deploy-single-mod` / `did-deploy-single-mod` | `(gameId, modId, enable?)` | `MM/index.ts:1304, 1361` | yes |

**Other extension points:**

- `game.deploymentGate()`: awaited before non-manual deploys (5.4 step 4).
- `context.registerMerge(test, merge, modType)`: 5.7.
- `context.registerStartHook(priority, id, hook(IRunParameters))`: runs before any tool or game start and may replace parameters or cancel (`RS/types/IExtensionContext.ts:1514-1530`).
- `api.runExecutable(executable, args, options)` (`RS/types/IExtensionContext.ts:835`).
- Registering handlers: `api.onAsync(event, handler)` (`RS/types/IExtensionContext.ts:859`). `FBLO` itself uses this pattern for `did-deploy` / `did-purge` (`FBLO/handlers.ts:470-482`).

**Ordering among `did-deploy` listeners:** FBLO's reconcile runs as one `did-deploy` listener. `onModsDidDeploy` exists so that a hold gets one more read "after every did-deploy listener has settled, including a game extension listing deployed mods in its file from its own handler" (`FBLO/handlers.ts:381-408`). The relative order of `did-deploy` listeners is **not found in source**.

### 6.8 REDmod

- **References in R:**
  - `CHANGELOG.md:363` (6.5).
  - `packages/vortex-api/docs/EXAMPLES.md:13-22`. It links to the external repository `E1337Kat/cyberpunk2077_ext_redux` and describes "Tool hooks - intercepts tool execution to trigger REDmod deployment before launch" and REDmod DLC prompts.
  - FBLO tests use `"redmod"` as a `loadOrderId` (for example `FBLO/collections/loadOrder.test.ts`, `FBLO/deployment.test.ts`, `FBLO/registry.test.ts`, `FBLO/adoption.test.ts`).
- **Resolved by cp2077-ext (see 2C.7):** redMod.exe is **not** run on Vortex deploy, `did-deploy` or `bake-settings`. It runs only from two start hooks (game launch, priority 41; the "REDmod Deploy Latest Load Order" tool, priority 40). Command: `<game>\tools\redmod\bin\redMod.exe deploy -reportProgress -root <game> -rttiSchemaPath=<game>\tools\redmod\metadata.json -modlist=<game>\V2077\modlist.txt`, cwd `<game>\tools\redmod\bin`, no shell (`cp2077-ext/src/redmod.deploy.ts:46-57, 107-134`). Cyberpunk registers no mod types (2C.5).
- **Generic mechanisms a game extension can use** to run such a tool: a `did-deploy` handler calling `api.runExecutable`, a `registerStartHook` hook, or `serializeLoadOrder` (6.2, 6.7).


---

## 7. Consolidated list: not found in source / not determined

Each item names the section with the details. "External" means the behaviour lives in a package, binary or service whose source is not in either tree.

### 7.1 External code whose behaviour the port must re-specify or test against

1. **7-Zip extraction** (3.6): the exact command line `node-7z` (Nexus fork) builds for `extractFull(..., {ssc: false})`, the bundled 7-Zip version, and its exact error strings. The port only needs "extract everything with relative paths", but the error classification in 3.6 matches 7-Zip message texts.
2. **FOMOD engine** (4.0, 4.11): XML parsing, condition evaluation, file-list generation and preset replay are inside `@nexusmods/fomod-installer-native` / `-ipc` 0.13.4. Not vendored.
3. **`key-tree`** (2A.2.2, 2A.9, 2B.15): the library behind the Cyberpunk extension's `FileTree`. Its value ordering (which drives instruction order), case handling and `null` vs `undefined` for missing nodes are assumed from usage only.
4. **redMod.exe** (2C.12): how it treats an empty `-modlist` file, whether its `-reportProgress` output has a parseable format, and how the game orders archives that `archive\pc\mod\modlist.txt` does not list.
5. **`simple-vdf`** escaping of `\\` in `libraryfolders.vdf`, and `winapi-bindings` registry semantics such as the `"(Default)"` value name (1.9).
6. **Electron userData folder name** (3.5): the default staging root is `<userData>\cyberpunk2077\mods`, but the concrete userData path Electron derives for Vortex is not in source.
7. **BSDIFF40 implementation details** beyond the format name (3.11).

### 7.2 Vortex behaviour not traced to a final answer

1. **Dialog default / close behaviour**: what Vortex does when a dialog is closed without a button, and Enter/Escape handling. The Cyberpunk extension sets no default button and maps every non-proceed result to cancel (2A.9, 2B.15).
2. **Collection session timing**: whether the collection install session is still active when the FBLO parser applies the collection's load orders, which decides whether the order is serialized to disk immediately (6.6, 2C.12).
3. **Order of `did-deploy` listeners** relative to each other (6.7).
4. **Extension load order** between the bundled `dinput` and `enb` mod types, which only affects the order of per-type deploy loops (5.3). Both point at the game folder.
5. **graphlib ordering** of mods without rules between them in the deployment sort (5.5).
6. **Which bundled extensions ship**: `modtype-dinput` and `modtype-enb` are workspace packages (`pnpm-lock.yaml:3129, 3147`); how the build selects bundled plugins was not traced.

### 7.3 Cyberpunk extension: gaps in the recovered source

1. `tools.types.ts` is imported but missing from the extracted sources; its shape is inferred from usage (2C.12).
2. Image assets (`gameart.png`, tool icons) are not in `src` (2C.12).
3. Nested archives inside a Cyberpunk mod archive: no handling found (2A.9).
4. Unknown `info.json` keys for REDmods: whether they are preserved (2B.15).
5. The "giftwrapped archive + file content read" path issue (AMM, presets, Reshade detection, REDmod `info.json`) is derived from code, not verified at runtime (2B.0.3).
6. Whether typical Cyberpunk mods use FOMOD `script.cs` (4.11).
7. Store ids beyond Steam/GOG/Epic AppName (no Xbox, no Epic catalog id), `requiresLauncher` (not set), and the extension's own `info.json` `id`/`name` (1.9, 2C.12).

### 7.4 Behaviours that are derived (follow from the code) but were not observed at runtime

- A user cancel inside a Cyberpunk extension dialog is reported by Vortex as an install **failure**, not a cancel, because the extension rejects with plain `Error`s (2A.1.7, 3.10).
- The extension's blocking dialogs appear during unattended collection installs (2A.1.6).
- Two copy instructions with the same destination race in `extractArchive`; the surviving file depends on completion order (3.8).
- A failed fallback copy in `extractArchive` is silently swallowed (3.8).
- A Cyberpunk mod with a root `dinput8.dll` destination gets the `dinput` type after a confirmation dialog, even inside a collection install (3.9).
