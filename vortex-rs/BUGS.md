# Bugs found in testing

Reported while testing on a real PC, from 2026-12-18. Not investigated unless it says so.

1. **Only one managed game at a time.** With Cyberpunk 2077 managed, selecting
   Skyrim takes over from it instead of adding a second managed game. Expected, as
   in Vortex: both stay managed, and you switch between them. The Games page shows
   it: Skyrim has the MANAGED badge, and Cyberpunk is back to a "Manage" button.

2. **Games page: misaligned header buttons.** "Import from Vortex..." is taller than
   "Scan for missing games" next to it (about 54 px against 40 px in the screenshot),
   so their tops line up but their bottoms don't. Expected: the same height. Seen in
   `a96a2e8e0` or later (the header has the Help button).

3. **Games page: empty space on the right.** The two columns of game cards stop well
   before the right edge (about 270 px unused in the screenshot). Expected: the cards
   fill the width.

4. **Games page: text wraps when there is space.** In a card, the folder path breaks
   over three lines while there is a wide gap between the "Folder" label and the path,
   and unused space beside the cards (#3). "Open Mod Folder" also drops to a second
   row of buttons. Expected: the path and the buttons use the free width first.

5. **A full disk breaks a collection install.** The disk filled up while installing
   Blood and Lust (Skyrim SE, about 1,450 mods). After freeing space, the install
   couldn't be canceled or restarted, so the failed mods couldn't be fetched again.
   Expected: the install pauses with a clear "disk full" message, and Cancel, Resume
   and retrying the failed mods all work once there is space.

   From the log (2026-12-18, local time, build `a96a2e8e0`):
   - 22:05:50 to 22:06:20: saving the game state and the download index failed with
     os error 112 (disk full). The install kept going.
   - 22:06:17: Glenmoril SE failed with "Cannot open output file : Could not create
     file". This wasn't recognized as a full disk, so "Archive damaged" was shown for a
     good archive. It was answered at 22:18:17 with Continue, so the mod is recorded as
     installed with `Glenmoril.bsa` missing, and a resumed install will reuse it as is.
   - 22:21:08: "5 required mods could not be installed", then "Collection install
     cancelled". The cancel only showed once the whole run had ended.
   - Blood and Lust LODGen and Faultier's PBR Skyrim AIO 2k failed on the full disk.
     Both have folders in staging but aren't in the mod list (probably leftovers).

6. **A click can get lost.** From the log, 21:43:15, not reported by the user: "dispatching
   input for window: RefCell already borrowed" (`gpui` `window.rs:2520`).

7. **"Mods need attention" leads nowhere.** The text says mods need attention but not
   which ones. Expected: a link that opens the list of the mods that failed, with the
   reason for each (and ideally a retry).

8. **Removing a collection shows no progress.** The app only says it is applying.
   Expected: progress like during an install, with a progress bar, what is being
   removed and how much is left.

9. **Leftover files after a full disk and after removing a collection.** Found while
   checking disk space on 2026-12-19, not reported by the user. With no Skyrim mods
   left in the app, these were still there:
   - `skyrimse/mods`: one unpacking folder (`GLENMORIL SE … .extract`, 214 MB) and
     three `collection-*` folders (about 3 MB) that the mod list doesn't know.
   - `state.json.*.tmp` and `downloads.json.*.tmp` from the failed saves.
