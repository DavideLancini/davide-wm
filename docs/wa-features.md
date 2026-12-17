# wa and tg: what each has, what WhatsApp allows (audit, 2026-12-17)

The aim: every feature of tg that WhatsApp supports, media first. "Library" is
`whatsapp-rust` 0.8 (a linked device, as WhatsApp Web); wa's code is in
`crates/wa` (back end) and `crates/apps/src/wa` (window). Status: **done**,
**partly**, **todo (N)** (step N of the plan below), **no** (WhatsApp or the
library does not offer it: nothing is faked).

Plan, in order: 1 receive media, 2 send media, 3 message actions, 4 chat actions,
5 emoji and stickers. The anti-ban rules hold throughout: media is downloaded
only for what the person looks at or opens (one or two at a time, never a bulk
prefetch), every call goes through the governor, presence is asked only for the
open chat.

| tg feature | WhatsApp / library API | wa status |
| --- | --- | --- |
| Text messages, day separators, groups' sender names | `Client::send_text`, `Event::Messages` | done |
| Photo preview in the bubble | `ImageMessage` (inline JPEG thumbnail, `jpeg_thumbnail`), `Client::download(&ImageMessage, limits)` decrypts from the CDN | todo (1) |
| Photo opened full size | same download, then JPEG/PNG/WebP decode (`jpeg`, `files::png`, `webp`) | todo (1) |
| Video: poster frame, length, play | `VideoMessage` (thumbnail, `seconds`), download; played by the user's video player as in tg (`xdg-open`) | todo (1) |
| GIF | WhatsApp sends a looping MP4 `VideoMessage` with `gif_playback`; shown as a poster labelled GIF, opened as a video | todo (1) |
| Stickers (received) | `StickerMessage` (WebP, animated flag), download; `webp.rs` decodes static ones | todo (5) |
| Voice messages: play, seek, waveform | `AudioMessage{ptt}` (OGG/Opus, `waveform` bytes), download; `audio.rs` `Player` as tg | todo (1) |
| Audio files, documents | `AudioMessage`, `DocumentMessage` (name, size, mime), download; save through the portal file chooser as tg | todo (1) |
| Location, contact cards | `LocationMessage`, `ContactMessage`: text cards (no map tiles) | partly: a word now, cards in (1) |
| Send files (clip button, drag and drop, paste) | `Client::upload(data, MediaType, UploadOptions)` then `send` an `ImageMessage`/`VideoMessage`/`DocumentMessage` (builders in `media.rs`: caption, mimetype, thumbnail, `gif_playback`); governor `Media` budget | todo (2) |
| Send a picture pasted from the clipboard | same, as an image | todo (2) |
| Record and send a voice message | `Recorder` (OGG/Opus) then upload as `AudioMessage{ptt: true}`; `chatstate().send_recording` | todo (2) |
| Reply (quote) | `ContextInfo{stanza_id, participant, quoted_message}` on the sent message | todo (3) |
| Edit a sent message | `Client::edit_message` (WhatsApp allows 15 minutes) | todo (3) |
| Delete for everyone | `Client::revoke_message` (time limit set by the phone) | todo (3) |
| Delete for me | `chat_actions().delete_message_for_me` (app state) | todo (3) |
| Forward | `Client::forward_message` | todo (3) |
| Copy text | window clipboard | todo (3) |
| Reactions (send, show chips) | `Client::send_reaction`, `Event::Messages` with `reaction_message` | todo (3) |
| Read ticks (sent, delivered, read) | `Event::Receipt` (delivery, read) | todo (3) |
| "typing…" shown for the other side | `Event::ChatPresence`; sending: `chatstate().send_composing` / `send_recording` | partly: we send it; showing theirs todo (3) |
| Online / last seen | `presence().subscribe(jid)`, `Event::Presence`; WhatsApp shows it only if the other side allows it | todo (3), the open chat only, one subscription at a time, behind the Lookup budget |
| Pin a message in a chat | `Client::pin_message` (sends a pin-in-chat message) | todo (3) |
| Search inside a chat | local: our files hold the whole history | todo (3) |
| Drafts | local | partly: kept for a failed send; todo (3) for the rest |
| Open links | local (click opens `xdg-open`) | todo (3) |
| Link previews | `ExtendedTextMessage` carries title, description and thumbnail for received ones; sending needs a page fetch: not done | partly: received only, todo (3) |
| Pin, mute, archive, mark unread a chat | `chat_actions()`: `pin_chat`, `mute_chat_until`, `archive_chat`, `mark_chat_as_read(jid, false)`; they change the phone too | todo (4) |
| Search in the chat list | local | done |
| Folders (Tutte, Non lette, Gruppi, Archiviate) | local | done |
| Emoji panel, colour emoji | local (`emoji.rs` as tg) | todo (5) |
| Choose and send stickers | `StickerMessage` upload, `features/stickers.rs` for packs | todo (5) |
| Profile pictures | `pictures().lookup`: one request per picture, a "lookup" the account is judged by | no, by policy (initials on a colour); maybe the open chat's only, later |
| Secret chats | none: WhatsApp's chats are always end-to-end | no |
| Stars (Telegram's currency) | none | no |
| Channels | `features/newsletter.rs` exists; not wanted here | no |
| Calls | `Event::IncomingCall` exists; no audio/video stack | no |
| Polls | `features/polls.rs` (create, vote); shown as a text line now | partly: shown; voting later |
| Status (stories) | `features/status.rs`; deliberately left out of the chat list | no |
