# GPU interface (scenes): what to test by hand

The bar can be painted by the GPU instead of the CPU. It is off by default; nothing changes until
you switch it on. Close nothing: `davide-wm msg gpu-ui on` is enough, and `off` undoes it at once.
(The switch is forgotten when the compositor upgrades itself: run it again after `run.sh`.)

## The bar (2026-12-16)

- [ ] `davide-wm msg gpu-ui` says `off`; `davide-wm msg gpu-ui on` says `on`.
- [ ] The bar looks exactly as before: same text, same colours, same icons, the same widths.
- [ ] Clicking widgets still works (workspaces, volume, clock…): the layout is the same code.
- [ ] Things that change (clock, CPU, Wi-Fi, a workspace turning urgent) show up.
- [ ] With the lid closed and an external monitor, the bar is right on it; a resolution or monitor change redraws it.
- [ ] `davide-wm msg gpu-ui off` goes back, with no flicker worth noting.
- [ ] A screenshot (`davide-wm msg screenshot x.png`) shows the bar in both modes.
- If a frame is wrong (garbled text, missing icon): note which glyph; the atlas is the likely place.

## The launcher's box (2026-12-16), with `gpu-ui on`

- [ ] Main+Space (or your launcher key): the box looks as before (the search row with its cursor, the rows, the highlighted one).
- [ ] Typing filters; the arrows move the highlight; the list scrolls when it is longer than the box.
- [ ] The pickers (clipboard, notifications, power menu, Wi-Fi, Bluetooth…) look and work the same.
- [ ] Emoji and `=` calculations (the launcher's modes) still show their rows.
- Cards (notifications, volume indicator, calendar, mixer, password prompt) are still drawn by the CPU: they should not change.

## The cards (2026-12-16), with `gpu-ui on`

(`gpu-ui` is on by default now; `davide-wm msg gpu-ui off` goes back to pixels for the bar, the launcher and the cards.)

(A card already on screen when you switch keeps its old look until it is made again.)

- [ ] A notification popup (`notify-send "Titolo" "un corpo abbastanza lungo da andare a capo"`; a critical one with `-u critical`): border, title, wrapped body.
- [ ] The volume and brightness indicator (the keys): label and level bar.
- [ ] The calendar (click the clock): month, weekdays, today highlighted, weekends red.
- [ ] The mixer (Main+A or the volume widget): tabs, rows, bars, the key help at the foot.
- [ ] The password prompts (polkit, the keyring at the start of the session) and the lock screen's: title, message, dots, error line.
- [ ] Nothing is blurry or shifted by a pixel against the CPU look (`gpu-ui off`).

## The apps inside the compositor (2026-12-16)

The file manager, the file chooser and tg are no longer programs of their own: `ps` shows no `davide-files`, `davide-chooser` or `davide-tg`. After `run.sh`, once: `dist/install-apps.sh` (the two scripts, the desktop entries).

- [ ] Main+F: a file manager window opens on the focused terminal's folder (home elsewhere), tiled like any window, drawn as before (sidebar, breadcrumb, columns, icons, thumbnails of images).
- [ ] Keyboard (arrows, Enter, Backspace, Ctrl+C/X/V, F2, Delete, typing to find), mouse (click, double click, rubber band, wheel, context menu), drag and drop between two windows and onto a terminal.
- [ ] A second window (Main+F again, or `davide-files /tmp`) opens beside the first; closing both: `msg debug` shows the memory of the compositor going back down.
- [ ] `xdg-open ~` and "show in folder" from Chromium or 64gram open a window (FileManager1).
- [ ] The picker: Telegram's paperclip in 64gram, Chromium's "save as", "upload" in a page. Same window as the file manager with the OK/Cancel row; the answer reaches the app.
- [ ] `davide-wm msg tg` (or the launcher entry): the login or the chats; typing, sending, voice recording, playing, drag and drop of files, the emoji panel, notifications and a click on one. Closing the window and waiting 30 s ends it; opening it again logs in with the saved session.
- [ ] Nothing in the frame lags while a big folder loads or tg downloads (the compositor only draws; the work is on threads).
- [ ] A live upgrade (`run.sh`) closes the apps' windows (they do not survive it); Main+F opens them again.
- [ ] Compare the CPU use of the compositor with a maximised file manager against the old process (`top`): lower or equal; GPU load low.
