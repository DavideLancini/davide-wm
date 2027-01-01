# wa: what to test by hand (2026-12-17)

Needs the phone. The first time takes the QR code; everything after is on this device.

1. `davide-wm msg wa` (or `davide-wa`): a window opens, "Connessione…", then the QR code.
2. Phone → WhatsApp → Impostazioni → Dispositivi collegati → Collega un dispositivo → scan. The window says "Dispositivo collegato", then the chats appear (a few minutes for a long history; the list fills as the phone sends it).
3. The list: names and last messages look right (groups by their subject, people by name or number), the unread counts match the phone, the latest on top.
4. Click a chat: the latest messages show, oldest to newest, the day separators; in a group, the sender's name over each message.
5. Write a message, Enter: it arrives on the other side; Shift+Enter makes a new line. Check the phone shows it as sent from this device.
6. Someone writes to you: it appears in the open chat (and in the list for the others, with the unread count) and the phone still rings (the client never says "online" on its own).
7. Read marks: they go out only when this window has the keyboard and the chat is open; a chat opened in the background stays unread on the phone.
8. The search field is always there: with a chat open click it or press Ctrl+K, type, Esc clears it and goes back to the composer. Alt+Up/Down, Esc, Page Up/Down, the wheel, copy and paste in the composer.
9. Close the window, wait 30 s, open it again: no QR, the chats are there at once.
10. Indicator: no triangle at the end of the search field when all is well. In orange it says something is limited (a message held back by the governor, "invio in corso da N s" if a send is slow), in red that something is wrong; the words are in the header's second line (offline, a number suspended with a countdown, a message that was not sent). Try: switch the network off and send, the text must come back in the composer with the reason.
11. Send many messages quickly (hold Enter with text): after about 20 in a minute the window says to wait; nothing is sent in a burst.
12. Ctrl+Shift+L unlinks the device (the phone's list loses it): the window says "Scollegato", Enter gives a new QR, once; the chats stay. The same when the phone removes the device from its list.

13. Names: a person saved in the phone's address book shows with that name (not the number or the name they chose); the same person never appears twice (once as a number, once as a long id). Look at `journalctl -t davide-wa`: "store: N chats, M of them with only a number".
14. History: scroll to the top of a chat (wheel or Page Up): more stored messages appear; at the very top the window says "cronologia dal telefono" (orange) and, if the phone answers, older ones appear. For the whole history the phone must send it at pairing: Ctrl+Shift+L, close, open again and scan the QR once more (the chats already here stay); the log shows each chunk ("history sync: type …, N conversations, M messages").

Sending was checked on the real account on 2026-12-17 (the log showed verdict Now, call ok, server ack without error); the governor's limits stay as they are.

15. Close the window and leave wa: a message sent to you from the phone makes a notification (not for muted or archived chats), a click opens the window on that chat; `ps -o rss` of davide-wm barely changes with the window closed. After a restart of the compositor wa connects by itself (the log shows `start in` with no window).

16. `davide-wm msg wa-check` prints the counts of the store; `~/.local/share/davide-apps/wa/backup/` has one folder a day (last 7). Open a chat that shows no messages: the header says "cronologia dal telefono" (orange) and `journalctl -t davide-wa` has `call fetch_message_history` and, if the phone answers, `history sync ... type ON_DEMAND`. Tell what the log shows.

17. Pinned chats lead the list with the pin; silenced ones show the bell; the Archiviate folder holds the archived. If they are missing (they came with the first pairing and were not applied then), Ctrl+Shift+R asks the phone again: a few seconds later they appear, and so do the saved names. Right button on a chat: Segna come letta/non letta, Fissa/Non fissare, Silenzia/Attiva le notifiche, Archivia/Estrai (Ctrl+U/P/M/E): the phone follows (tell me if it does not).

18. Media: a photo shows its preview; click: it downloads (header: scarico il file…) and opens in your image viewer, and the bubble shows the whole picture. A voice note: the button plays and pauses, a click on the waveform seeks. A video shows its poster, play button and length; a GIF says GIF; a click opens your video player. A document shows its name and size; a click opens it; right button: Salva con nome… (the chooser), Mostra nella cartella (the file manager opens on `media/<chat>_<id>/` with it selected), Copia percorso. Stickers in view show as pictures. Files are in `~/.local/share/davide-apps/wa/media/`.
19. Selecting: drag over text (also across messages; above or below the view it scrolls), double click a word, triple click a message, Shift+click extends, Ctrl+C copies, Esc clears.

20. Sending media: the paperclip opens the file chooser (several files: one message each; the written text is the first caption); drop files on the window (it says Rilascia i file per inviarli); Ctrl+V a screenshot or files copied in davide-files; the microphone (empty composer) records, "registro 0:07" in the composer, Invio or the plane sends, Esc drops. On the phone: the photo, the file, the voice note (it plays, with its waveform) must arrive. Our own copy shows at once.

21. Right button on a message: Rispondi (the answer shows the quote; Esc cancels), Modifica on one of ours (within 15 minutes), Inoltra (pick the chat), Reagisci… (the chip shows under the message and on the phone), Elimina per tutti / per me (second click confirms). Ticks on ours; "sta scrivendo…" and "online" in the header; a draft comes back when you reopen the chat.

22. The smile (or Ctrl+.) opens the emoji panel: a click inserts the emoji; the sticker button (or Ctrl+,) shows received stickers and the WebP files in `~/.local/share/davide-apps/wa/stickers/`; a click sends one (the phone must show it as a sticker).

23. Profile pictures: in a few minutes the chats in view get their pictures (slowly, one every couple of seconds; `journalctl -t davide-wa` has `avatar … found/none/hidden`); `avatars/` holds them. Photos in view appear without a click; old photos (stored before this) show only after opening the chat, once, when the phone sends the latest 50 messages again (`msg wa-check` first line about media says how many are affected).

24. Scrolling: the wheel glides in short steps; two fingers on the touchpad move the list or the messages exactly as far as the fingers go; the rows at the edges are cut, not jumped; when a message arrives while you read older ones the view does not move; Page Up/Down glide; selecting with the mouse beyond the view scrolls.

25. Scroll the chat list far past the open chat with the wheel or touchpad: it stays where you put it (it only follows when you change the selection with the arrows or open a chat). Scroll back in a chat: older messages appear from our disk without any triangle; at the very top a green line offers to ask the phone, and says the result.

26. Create a group on the phone (or have someone add you to one): the chat appears in the list at once, with a line "… ha creato il gruppo «…»" / "… ti ha aggiunto" and, a moment later, its name and member count; renaming it, adding or removing members, leaving it add lines. A group you are in that has no chat yet appears after Ctrl+Shift+R.

27. Open the window: the pictures of the chats in view appear within a second or two (those already on the disk at once), also with no message coming; Ctrl+Q closes the window and disconnects (the journal says `quit asked`), `msg wa` connects again.
28. Select messages with a photo, a document and a voice note (text too) and press Ctrl+C: pasting in a terminal gives the text with each file's absolute path on its own line under its sender line; files not yet downloaded are fetched first (header: scarico N file…, Esc cancels); one that fails shows `[non scaricato: …]`. Selecting only attachments and pasting in the file manager pastes the files.
29. Select ten files and copy: the header counts `scarico 3 di 10, circa N s` and nothing says "limite file"; Esc stops it. Paste ten lines quickly in a chat: they leave in order, the header says `messaggi: N in coda`. `journalctl -t davide-wa | grep queue` shows enqueued/released/cancelled. Kill the compositor with messages queued: after the restart they go out once.
30. Send a message while scrolled far up: the bubble appears at once and the view glides to it. Open a chat with many unread messages: the view starts at the "N messaggi non letti" pill, not at the end; scroll down and the chat's count in the list falls as messages pass (the phone marks them read); the round arrow button takes you to the bottom; a chat with nothing unread opens at the bottom.

If something does not work, `journalctl -t davide-wa` says what was asked, what the governor and the library answered and how long it took (no message texts).

Known gaps: media (shown as 📷 Foto, 🎤 Messaggio vocale…), replies, reactions, voice, calls, group members, notifications, the profile pictures.
