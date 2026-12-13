# tg: what to test by hand

Everything below was written and unit-tested offscreen (snapshots, a private
bus, a fake sound server's absence aside); none of it was run against the live
session or Telegram. Close the old `davide-tg` (Ctrl+Q) and start the new one
(`~/7Scripts/davide-tg`, rebuilt with `dist/install-apps.sh`) before testing.
Tick a line when it works, note what does not.

## Look (2026-12-13)

- [ ] Three columns: folders (left), the chats of the folder, the open chat.
- [ ] At start "Tutte" is selected and lists the non-archived chats; no chat is open.
- [ ] Clicking a folder changes the list; Ctrl+Tab and Alt+←/→ move between folders.
- [ ] Profile pictures show in the list and the chat header (an initial on a colour when there is none).
- [ ] In a group, each run of messages from one person has their picture and name.
- [ ] Bubbles: yours on the right, theirs on the left, the time inside, day separators.

## Sound (2026-12-13)

- [ ] A received voice message shows a player; the button plays and pauses (Space too, with it selected).
- [ ] The waveform lights as it plays; clicking it moves the position.
- [ ] A finished voice message is followed by the next incoming one.
- [ ] An MP3 plays; a FLAC opens in its own application.
- [ ] Empty composer: the round button is a microphone (Ctrl+R too); recording shows time and level.
- [ ] Enter or the plane sends the recording; the phone shows a voice message that plays.
- [ ] Esc or the cross drops a recording; closing the window while recording drops it.
- [ ] With text in the composer the round button is a plane and sends it.

## Files

- [ ] The paperclip opens the file chooser; choosing several files sends one message each.
- [ ] Text in the composer becomes the first file's caption; a pending reply goes with it.
- [ ] A picture up to 10 MB arrives as a photo, anything else as a file (try a PDF and a ZIP).
- [ ] While uploading the header says "invio di …"; the chat stays usable.
- [ ] Dragging files over the window shows "Rilascia i file per inviarli"; dropping sends them.
- [ ] Ctrl+V sends files copied in `davide-files`, and an image copied alone (a screenshot).
- [ ] A received file: right button → "Salva con nome…" (or `s` with it selected) opens the chooser with the file's name; the file lands where chosen and the header says "salvato in …".
