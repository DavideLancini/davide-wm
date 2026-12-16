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
