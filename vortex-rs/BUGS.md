# Bugs found in testing

Reported while testing on a real PC, from 2026-12-18. All nine were fixed on
2026-12-20, with tests where a test can show it. Not checked yet: the fixes to #5 with
a disk that is really full during a large download from Nexus Mods (the tests make the
installs fail with Windows' "disk full" error instead).

1. **Only one managed game at a time.** With Cyberpunk 2077 managed, selecting
   Skyrim took over from it instead of adding a second managed game.

   Fixed: a game stays managed once it was chosen, and all managed games are in the
   bar on the left. Switching waits for what is running (an install, a deployment, a
   removal) and says so. A first start no longer chooses Cyberpunk by itself.
   `managed_games.rs`.

2. **Games page: misaligned header buttons.** "Import from Vortex..." was taller than
   "Scan for missing games" next to it. Fixed: both are the same size.

3. **Games page: empty space on the right.** The cards had a fixed width. Fixed: as many
   columns as fit, and the cards fill the width.

4. **Games page: text wraps when there is space.** The label column was too wide. Fixed:
   the folder path stays on one line (cut off at the end, whole in its tooltip), and the
   buttons stay in one row.

5. **A full disk breaks a collection install.** The disk filled up while installing
   Blood and Lust (Skyrim SE, about 1,450 mods). After freeing space, the install
   couldn't be canceled or restarted, so the failed mods couldn't be fetched again.

   Causes, from the log (2026-12-18, build `a96a2e8e0`) and the code:
   - UnRAR doesn't say why it can't write a file, so a full disk was taken for a
     damaged archive. "Archive damaged" stayed open for 12 minutes and was answered with
     Continue: Glenmoril SE was recorded as installed with `Glenmoril.bsa` missing.
   - Cancel was only looked at between phases, and not while a question was open.
   - A download whose write failed counted bytes that never reached the disk. Going on
     from there left a hole in the file.
   - The state couldn't be saved, and nobody was told.

   Fixed: the install pauses with the name of the full drive and goes on with Resume.
   Cancel works at any time, also while paused or while a mod is asking something.
   Resume fetches archives again that are damaged or aren't the collection's file. A
   failed save is shown, and tried again until it works.

   A later resume ended with two failed mods (Sharp teeth Full SkyPatcher, Save and Load
   Accelerator For SKSE Cosaves). Why is unknown: the reason wasn't logged. It is now.

6. **The window drops input when it is brought to the front.** Found in the log
   ("dispatching input for window: RefCell already borrowed"), not reported by the user.
   It wasn't a click: starting Vortex RS a second time raised the window in the middle of
   an update, and the key state Windows sends at that moment was dropped. Fixed: the
   window is raised after the update.

7. **"Mods need attention" leads nowhere.** Fixed: it is a link to the mods that failed,
   each with its whole reason, also after a restart. "Retry failed mods" tries them again.

8. **Removing a collection shows no progress.** Fixed: the Collections page shows the
   step, a progress bar, how much is left and the time. The Apply button shows a
   percentage while it deploys.

9. **Leftover files after a full disk and after removing a collection.** Unpacking
   folders, `collection-*` folders and `*.json.*.tmp` files stayed behind. Fixed:
   deleting waits for files that are briefly in use, and what is still left is removed
   the next time the game is opened. Folders Vortex RS doesn't know stay if there are
   files in them. `leftovers.rs`.
