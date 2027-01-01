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

## Presence (2026-12-14)

- [ ] Header, second line: a private chat says "online" (blue) or "visto alle …", "visto ieri alle …", "visto di recente"; a group says "gruppo"; a channel "canale"; a bot "bot".
- [ ] When the other person types, the header (and the chat's line in the list) says "sta scrivendo…" and stops a few seconds after they stop, or when their message arrives.
- [ ] In a group it says "Marco sta scrivendo…"; two people: "Marco e Giulia stanno scrivendo…".
- [ ] Recording a voice message on the phone shows "sta registrando un vocale…".
- [ ] Typing in tg shows "sta scrivendo…" on the phone (once every few seconds, not on every key).
- [ ] Your messages end with ✓ and turn ✓✓ when the phone reads them, without reopening the chat.
- [ ] The key hints still appear when a message is selected, in the filter and in the search.

## Chat actions (2026-12-14)

- [ ] Right button on a chat in the list: menu with read/unread, pin, mute, archive.
- [ ] Pin: the chat jumps to the top and shows a pin; the phone shows it pinned too. Unpin undoes it.
- [ ] Mute: the badge turns grey, a crossed bell shows without one, no notification arrives for it; the phone agrees.
- [ ] Archive: the chat leaves "Tutte" and an "Archivio" tab appears with it; the phone agrees. Extract undoes it.
- [ ] Mark as unread: the chat gets a badge (and shows unread on the phone). Mark as read clears it.
- [ ] Ctrl+P, Ctrl+M, Ctrl+E, Ctrl+U do the same on the open chat, or on the highlighted one with none open.
- [ ] Pinning, muting or archiving a chat on the phone shows up in tg without restarting.

## Reactions, pinned messages, emoji (2026-12-14)

- [ ] Emoji in any message show in colour (not as empty boxes), also in the chat list's previews.
- [ ] A message's reactions show under it as chips with the count; yours is filled.
- [ ] Clicking a chip reacts with that emoji (or takes yours back); the phone agrees. Reactions from the phone appear without reopening the chat.
- [ ] The message menu's "Reagisci…" opens a row of emoji: arrows + Enter, or a click; Esc closes it.
- [ ] "Fissa il messaggio" pins it (the phone shows it pinned; others are not notified); "Non fissare più" unpins.
- [ ] A chat with a pinned message shows a bar under the header with its text; clicking it selects that message when it is loaded, else says to scroll.
- [ ] Pinning or unpinning on the phone changes the bar without restarting.

## Emoji panel, stickers, video (2026-12-14)

- [ ] The smile in the composer's corner (or Ctrl+.) opens the emoji panel: seven tabs, a grid; a click inserts the emoji where the caret is and the panel stays open; Esc or a click elsewhere closes it.
- [ ] A static sticker (a WebP) shows without a bubble, on its side; check one from the phone, and a sticker you sent from the phone.
- [ ] An animated sticker (and a video sticker) shows a text label instead.
- [ ] A video shows its first picture with a play button and its length; a GIF says "GIF"; a click downloads it and opens your video player.
- [ ] The first sticker takes a moment (loading FFmpeg's library once); none crashes tg.
- Not there yet: choosing and sending stickers and GIFs.

## Stars (2026-12-14), read only

- [ ] The foot of the left rail shows a star and your Stars balance once the chats load.
- [ ] Clicking it opens "Stelle di Telegram" in place of the chat: the balance and the latest movements (green in, red out; "rimborso" for refunds).
- [ ] Esc, or opening a chat, closes it; opening it again refreshes the balance.
- Not there: buying or sending Stars, gifts, paid reactions.

## Secret chats (2026-12-14) — the riskiest part: written without a Telegram to try it on

What the tests cover is the cryptography and the formats between two simulated sides; whether
the real clients accept them is what this checks. If something fails, note at which step.

- [ ] Right button on a private chat in the list → "Avvia una chat segreta": the header says you asked; a chat "Nome (in attesa)" with a lock appears.
- [ ] On the phone the secret chat is offered; accept it. In tg the chat loses "(in attesa)" and the header says "chat segreta · cifrata da un capo all'altro".
- [ ] tg → phone: send a text; the phone shows it. If the phone shows nothing or an error, note it (the layer or the numbers are likely wrong).
- [ ] phone → tg: reply; it arrives with the lock chat in tg. A message sent from the phone *before* tg answered the layer message may need a second try.
- [ ] Typing on the phone shows "sta scrivendo…" in tg; typing in tg shows it on the phone.
- [ ] Reading the message on the phone turns the tg message's ✓ into ✓✓; opening the chat in tg is seen as read on the phone.
- [ ] The other way: start a secret chat from the phone to you; tg answers by itself and the chat appears.
- [ ] Quit tg (Ctrl+Q), start it again: the secret chat and its messages are still there, and you can go on writing.
- [ ] Right button on the secret chat → "Chiudi la chat segreta": it disappears here, and the phone says it was closed.
- Known limits: files and pictures arrive as a note, no replies/editing, no self-destruct timer, no key fingerprint to compare, and messages sent while tg is not running are not delivered (leave tg running; closing its window keeps it running).

## Search and stickers (2026-12-17)

- [ ] The list column has no title: the search field is at the top, always visible.
- [ ] With no chat open, typing letters fills the search and filters the list; Enter opens the first match, ↑↓ move the choice.
- [ ] With a chat open, typing goes to the composer; clicking the search or Ctrl+K (Ctrl+F too) focuses it; the list filters as you type.
- [ ] Esc in the search empties it and gives the composer the keys back; Enter opens the chosen chat and empties it.
- [ ] Ctrl+Shift+F still searches inside the chat (second field under the header).
- [ ] An animated sticker received shows a still picture instead of a label.
- [ ] The sticker button (left of the smile) or Ctrl+, opens a panel: Recenti, Preferiti and your sets on the left, stickers on the right; the wheel scrolls the grid (and the list over it).
- [ ] Pictures appear as the rows come into view; reopening the panel does not download them again.
- [ ] Clicking a sticker sends it (the phone shows it, animated if it is); with a reply pending, it answers that message.
- [ ] Esc or a click outside closes the panel; Recenti shows the sticker just sent next time.
- [ ] In a secret chat, sending a sticker says it is not possible yet.
- [ ] After login `~/.local/share/davide-apps/tg/contacts` exists (mode 600) with one line per Telegram contact; it is not rewritten on a restart within a day.

## Selecting, copying, menu, downloads (2026-12-17)

- [ ] Drag over a message's text highlights it; dragging across several messages highlights from the start to the pointer; dragging past the top or bottom of the view scrolls it.
- [ ] Double click selects a word, triple click the whole message, Shift+click extends the selection to the point clicked.
- [ ] Ctrl+C inside one message pastes the plain text; across several, each part has a "Nome, hh:mm" line before it.
- [ ] The highlight stays when scrolling; Esc or a click elsewhere drops it. Ctrl+C with text selected in the composer still copies that.
- [ ] Right button on a message: "Copia" copies the selection when the message is part of it, else its text; "Seleziona" selects the whole message (then Shift+click another to extend).
- [ ] On a photo: "Copia immagine" then paste in an image editor or the file manager; on a sticker the same.
- [ ] On a photo, file, voice note or video: "Apri", "Salva con nome…", "Mostra nella cartella" (the header says "scarico il file…", then the file manager shows the folder with the file under the cursor), "Copia percorso" (paste it in a terminal).
- [ ] `~/.cache/davide-apps/tg/files/<chat>_<id>/` holds files named as in Telegram, voice notes `vocale-<id>.ogg`, videos `video-<id>.mp4`, photos `foto-<id>.jpg`; nothing else is downloaded unasked.

## Smooth scrolling (2026-12-21)

- [ ] The mouse wheel over the messages and over the list glides (about a tenth of a second) instead of jumping by rows; several notches in a row add up.
- [ ] On the touchpad two fingers follow the movement exactly, with no lag, in both views; rows cut by the top or bottom edge are drawn cut, bubble corners and pictures included.
- [ ] PageUp/PageDown in the chat, and the arrows moving the selected message past the edge, glide.
- [ ] Scrolling to the top loads older messages without the view jumping; a new message arrives at the bottom: the view follows if it was at the bottom, stays where it was if scrolled up.
- [ ] Clicks, the right-button menu and text selection by dragging land on the right row while it glides and when it stops half a row up; dragging past the edge scrolls.
- [ ] While scrolling the compositor does not use much CPU (look at `top`).

## Copying attachments (2026-12-29)

- [ ] Select a stretch with text, a photo, a PDF and a voice note and press Ctrl+C: pasted in a terminal or editor, the text is as before and each attachment is an absolute path under its "Mittente, hh:mm" line; the files exist there (the photo is the full picture).
- [ ] "Seleziona" on a photo then Ctrl+C: its path alone; pasting in the file manager (Ctrl+V) takes the file.
- [ ] Attachments not yet downloaded show "scarico N file…" in the header; Esc cancels (nothing opens, nothing copied).
- [ ] With the network off, the copy still ends, with `[non scaricato: nome]` where the file would be, and the error in the header.

## Opening at the first unread (2027-01-01)

- [ ] A chat with a few unread messages opens with "N messaggi non letti" at the top of the view and the first unread message just under it; the messages before it are above (scroll up).
- [ ] A chat with 100+ unread does the same (it loads around that message); scrolling down loads the newer messages as you near the end, without the view jumping.
- [ ] A chat with nothing unread opens at the bottom as before.
- [ ] Opening does not mark the chat read on the phone: only what scrolls into view is, a few at a time (the list's badge drops as you read).
- [ ] With the window out of focus nothing is marked read; focusing it marks what is in view.
- [ ] The round "↓" appears when you are well above the bottom, with the unread count; clicking it glides to the bottom (or loads the latest messages first).
- [ ] A message arriving while you read up the history does not move the view and raises the count; at the bottom it is read at once.
- [ ] Sending a message from above the bottom (or from the middle of a long unread stretch) shows it at the bottom.
