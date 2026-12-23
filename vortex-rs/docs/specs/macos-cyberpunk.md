# Cyberpunk 2077 on the Mac

Agreed on 2026-12-22. The target is the native Mac version of the game (Steam, 2.5.1).

## Goal

Single mods and collections made for Windows install into the Mac version, as far as the
game can run them. What can't run is listed with the reason. It isn't a failure.

Not part of this: RED4ext and the frameworks on it, changing the game's program, the
Windows version of the game on a Mac (CrossOver, Whisky), and signing the Mac app.

## What the Mac version loads

Tried on 2.5.1 (`2646BB61-7EAA-38DA-953B-95DEBEFAD5C4`) on 2026-12-22, with the game's
program unchanged:

| Part of a mod | On the Mac | How we know |
|---|---|---|
| `archive/pc/mod/*.archive` | loads from `archive/Mac/mod` | the game had the test archive open (`lsof`), and all 65 of two real collections (`devnx1`, `n0nymh`); one earlier start had left one of them closed |
| `modlist.txt` | probably followed | three archives opened in its order, not by name; the game opens archives in parallel, so one run is no proof |
| `r6/scripts/*.reds` | compiled into `r6/cache/final.redscripts` | redscript 1.0.5 compiles against the Mac file, a test script's line showed in the game's main menu, and No Intro Videos (Nexus Mods 533) skips the intro |
| `engine/config/platform/pc/*.ini` | the folder is `platform/mac` | the game's own files; not tried with a mod |
| REDmods | only their archives, from `archive/Mac/mod` | the game has no `tools/redmod`; it had the REDmod's archive open (`lsof`) |
| CET, RED4ext, ArchiveXL, TweakXL, Audioware, Input Loader, `.asi` | no | Windows programs. A RED4ext for the Mac exists, for 2.5.0 only |

## Approaches

| Question | Chosen | Not chosen, and why |
|---|---|---|
| Where paths become Mac paths | when files are deployed | While installing: a collection's patches and file overrides name Windows paths and would miss. |
| Files with no use on the Mac | stay in the mod's own folder, not deployed | Dropping them: they are needed again if frameworks come to the Mac. |
| When scripts are compiled | on Apply | A launcher script, as redscript's Mac download has: Steam's Play button would skip it. |
| A mod whose scripts don't compile | it is left out, the others are compiled | Stopping: one mod that needs Codeware would switch off every script mod. |
| Where the compiler comes from | Vortex RS downloads redscript 1.0.5 from its GitHub releases, checked against a fixed SHA-256 | The redscript mod on Nexus Mods holds the Windows program. |

## Recognising the game (`games/cyberpunk2077/mac.rs`)

A folder is the Mac version when it has `Cyberpunk2077.app/Contents/MacOS/Cyberpunk2077`
and no `bin/x64/Cyberpunk2077.exe`. Its version is the one in the app's `Info.plist`,
with four parts (`2.5.1.0`), as collections record it.

## Deploying

`GameSupport::port` gives a `Port` for the Mac version. Its `place` maps a staged path to
its place in the game:

- `archive/pc/mod/` → `archive/Mac/mod/`
- `engine/config/platform/pc/` → `engine/config/platform/mac/`
- `mods/<Name>/archives/<file>.archive` → `archive/Mac/mod/zz_redmod_<Name>_<file>.archive`.
  REDmods load after other archives, and two of them can use the same file name.
- Windows programs, framework folders and the PC's settings files are not deployed.
- Everything else keeps its path.

## Installing

After the installer ran, `Port::fit` sorts its files into what the Mac version can use and
what needs something it doesn't have.

- Nothing usable: the mod isn't installed. "Doesn't work on the Mac version of the game:
  it needs Cyber Engine Tweaks".
- A RED4ext plugin (`.dll`): the mod isn't installed, even with scripts beside it. They
  declare functions that only the plugin has.
- Some usable: it is installed, with a warning that names what is missing.
- The Windows redscript: not needed.

In a collection such a mod gets the status "Not for Mac". It doesn't make the collection
incomplete, and the collection page lists it with the reason.

## Scripts (`games/cyberpunk2077/mac_scripts.rs`)

On every full Apply:

1. Put the game's own `final.redscripts` back. A compiled file is ours when
   `final.redscripts.ts` holds its modification time. If it doesn't, a game update
   replaced the file: the old backup is dropped.
2. Without scripts, stop here.
3. Copy the scripts to a temporary folder and run `scc -compile <copy>/r6/scripts
   <game>/r6/cache/final.redscripts`. It backs the original up as `final.redscripts.bk`.
   A copy, because `scc` updates old scripts in place and the deployed files are the
   mods' own (hard links).
4. If it fails, take the files its errors name (` --> path:line:column`), leave their
   mods out and compile the others. Repeat until it works. A warning names each mod left
   out with what it imports and isn't there ("needs Codeware"), else its first error.
5. If nothing is left, the original file goes back.

`scc` opens windows through the `osascript` in `PATH` and waits for a click: to report
errors, and to ask whether it may update scripts made for redscript 0.5, which 1.0 refuses
(`new Vector2(…)`; the version on Nexus Mods is still 0.5.32, so most mods are). `PATH` holds
only a stand-in that answers OK without a window. That is safe because of the copy. Without
it, BrowserExtensionFramework 0.9.7 was left out.

Purge does step 1 only.

## Starting the game

Through Steam when the game is in Steam's library, as on Linux. While a game that Vortex RS
started runs, nothing is deployed (as in Vortex); running programs are read with
`proc_pidpath`.

## Mac app

`vortex-rs/scripts/package-mac.mjs` builds `Vortex RS.app` with the `nxm` link type in its
`Info.plist`, signed ad hoc for this Mac. The "Handle nxm links" switch makes it the
default app for those links.

The menu bar (`vortex-app/src/mac_menu.rs`) has the pages, Apply, Install From File, the
text fields' Edit commands, the window commands and Quit. Shortcuts use ⌘ where Windows and
Linux use Ctrl (`ctrl!` in `app.rs`); ⌃Tab turns pages everywhere, and ⌘⌫ removes the
selected mods, as "delete" on a Mac's keyboard is Backspace. ⌘ and a click selects one more
mod or save.

While work runs (downloads, installs, deployments), the app tells macOS so
(`vortex-app/src/full_speed.rs`). Otherwise an app whose window is covered gets the lowest
priority ("App Nap"): with other programs busy, a 7.7 GB collection went from 90 MB/s to a
standstill until the window was in front again. It takes the "latency critical" option too:
"user initiated" alone leaves the priority at 20 instead of 46, and on a busy Mac a covered
test app then got a quarter of the work done or less. The Mac may still go to sleep.

## Later

- 2.5.0 with RED4ext for the Mac. It signs the game's program again, so it needs the
  user's go-ahead.
- Native Stardew Valley and Baldur's Gate 3.
