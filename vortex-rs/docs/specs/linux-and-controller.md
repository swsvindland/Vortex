# Linux, Proton and controller support

Agreed on 2026-12-20. The target is the Steam Deck (SteamOS 3.9), in Desktop Mode and
in Gaming Mode.

## Goal

Vortex RS runs natively on Linux and manages two kinds of game: native Linux games,
and Windows games that run in Proton. The whole app can be used with a controller, on
Windows too.

Not part of this: a packaged Linux download, automatic updates on Linux, and GOG and
Epic games on Linux.

## Approaches

| Question | Chosen | Not chosen, and why |
|---|---|---|
| Where to build | a Debian 12 container on the Deck, in the home folder | Compilers on SteamOS itself: its system partition is read-only and updates replace it. Cross-compiling from Windows: the C and C++ libraries make that fragile. |
| Finding a Windows game's user folders | per game, from the game's folder | One set of folders for the app: every Proton game has its own. |
| Which Proton to use | the one the game last ran with, which its Proton folder records | Matching names in Steam's settings (what Vortex does) misses games without a setting of their own. It stays as the fallback. |
| Controller | the app reads the controller and moves a highlight | Steam Input mapping buttons to keys: only standard buttons can be reached by keyboard, tiles and rows can't. |

## Games on Linux (`runtime.rs`)

`Runtime::of(game_dir)` says how a game runs. On Windows it is always `Native`.

- The game folder is `<library>/steamapps/common/<installdir>`. The app id comes from
  the `appmanifest_*.acf` with that `installdir`.
- A folder with a Linux program (ELF) in its top two levels is a native game. A folder
  with an `.exe` and no Linux program is a Windows game.
- A Windows game's prefix is `<library>/steamapps/compatdata/<app id>/pfx`. Its user
  folders are in `drive_c/users/steamuser`.
- Proton is the folder named in `compatdata/<app id>/config_info`. Without that file:
  Steam's `CompatToolMapping`, then the newest installed Proton.
- Without a prefix the game never ran. Anything that needs it says: start the game
  once from Steam.

`UserDirs::of(game_dir)` gives Documents, AppData and My Games for that game. The
`VORTEX_RS_*` test variables still come first.

Games Vortex supports natively on Linux: Stardew Valley, Starbound, Prison Architect,
Legend of Grimrock and Torchlight II. Other games need their Windows version.

## Upper and lower case

Windows games ignore case; Linux file systems don't. For Windows games on Linux:

- Deploying treats `Textures/a.dds` and `textures/A.dds` as one file. A folder or file
  that exists already keeps its spelling; otherwise the first mod's spelling is used.
- Looking up a file the game or a tool needs ignores case.

Native games keep exact names.

## Starting games and tools

- A game starts through Steam, so the overlay, cloud saves and the controller layout
  work, when its folder is the one in Steam's own library. Any other folder (set by
  hand, or a copy with its manifest beside it) runs directly: Steam would start its
  own install instead.
- A Windows game starts directly in Proton when it needs something Steam wouldn't
  pass on: DLL overrides for loaders next to its program (`version.dll`, `winmm.dll`,
  `dinput8.dll`…), which Cyberpunk's mod loaders need.
- A Windows tool (SKSE, FNIS) runs in the game's Proton and prefix, inside the runtime
  that Proton asks for (`toolmanifest.vdf`).
- What runs is found in `/proc`.

## Controller (`nav.rs`, `gamepad.rs`)

- Every clickable element reports its place while the window is drawn. A dialog hides
  what is behind it.
- D-pad and left stick move the highlight to the nearest element in that direction.
  At the edge of a list, the list scrolls.
- A clicks, B goes back or closes, Menu opens the options (a right click), X applies,
  Y searches, L1/R1 change the page, L2/R2 scroll a page and the right stick scrolls.
- On a page of cards (the Games page) the buttons of one card are reached before
  those of the next.
- A list that moves only a few pixels when scrolled (its padding) is at its end: the
  same push leaves it.
- An open menu or drop-down list gets the controller first. What is pushed next waits
  until the last push is done and drawn, so it can't reach the page behind a menu that
  is just opening.
- The highlight and the button hints show from the first controller input until the
  mouse moves.
- Choosing a text field opens Steam's keyboard on Linux.
- Input counts only while the window is active.

## Desktop and Gaming Mode (`desktop.rs`)

- Settings → Interface has "Add to the application menu" and "Add to Steam". Both write
  `vortex-rs.desktop`; the second asks Steam to add it to its library, as SteamOS does.
- Links and starting with the computer use desktop entries as well. Nothing is
  registered until the user asks for it.
- On a screen smaller than the normal window the app opens maximized. In Gaming Mode
  it is drawn at 1.25 times the size, for reading on the Deck's screen.
- Gaming Mode has no system file dialog (no `FileChooser` portal). Every "choose a
  file or folder" then opens the app's own, which a controller can use: places (Home,
  Downloads, Documents, drives), Up, and the folder's list.
- Managing a game whose folder wasn't found asks for its folder first, as Vortex does.

## Steps

Each step ends with its tests passing on Windows and on the Deck.

1. Build on Linux: container, all tests, the app opens on the Deck.
2. `runtime.rs`: libraries, native or Windows, prefix, Proton and its runtime.
3. `UserDirs::of` used everywhere a user folder is looked up.
4. Case: lookups and deploying.
5. Starting games and tools, and noticing when they end.
6. The five native games, with SMAPI's Linux files.
7. `nav.rs` and `gamepad.rs`, the highlight, hints and scrolling.
8. Gaming Mode: a desktop entry that can be added to Steam, the window's size, links.
9. Stardew Valley and Skyrim SE on copies of their folders.

## What could go wrong, each with a test

1. A native game that once ran in Proton still has a prefix: it must count as native.
2. Two mods spell a folder differently: one folder in the game, and removing one mod
   leaves the other's files.
3. A mod replaces a game file spelled differently: the original is backed up and comes
   back.
4. The game never ran, so it has no prefix: a clear message, nothing written elsewhere.
5. A Steam library on the SD card: staging suggests that card.
6. A copy of a Steam game with its manifest beside it: Play runs the copy, never
   Steam's install (`steam_starts_only_the_folder_in_its_own_library`).
