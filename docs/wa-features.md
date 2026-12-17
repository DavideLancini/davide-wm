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
| Photo preview in the bubble | `ImageMessage` (inline JPEG thumbnail, `jpeg_thumbnail`), `Client::download(&ImageMessage, limits)` decrypts from the CDN | done |
| Photo opened full size | same download, then JPEG/PNG/WebP decode (`jpeg`, `files::png`, `webp`) | done |
| Video: poster frame, length, play | `VideoMessage` (thumbnail, `seconds`), download; played by the user's video player as in tg (`xdg-open`) | done |
| GIF | WhatsApp sends a looping MP4 `VideoMessage` with `gif_playback`; shown as a poster labelled GIF, opened as a video | done |
| Stickers (received) | `StickerMessage` (WebP, animated flag), download; `webp.rs` decodes static ones | done |
| Voice messages: play, seek, waveform | `AudioMessage{ptt}` (OGG/Opus, `waveform` bytes), download; `audio.rs` `Player` as tg | done |
| Audio files, documents | `AudioMessage`, `DocumentMessage` (name, size, mime), download; save through the portal file chooser as tg | done |
| Location, contact cards | `LocationMessage`, `ContactMessage`: text cards (no map tiles) | partly: a word now, cards in (1) |
| Send files (clip button, drag and drop, paste) | `Client::upload(data, MediaType, UploadOptions)` then `send` an `ImageMessage`/`VideoMessage`/`DocumentMessage` (builders in `media.rs`: caption, mimetype, thumbnail, `gif_playback`); governor `Media` budget | done |
| Send a picture pasted from the clipboard | same, as an image | done |
| Record and send a voice message | `Recorder` (OGG/Opus) then upload as `AudioMessage{ptt: true}`; `chatstate().send_recording` | done |
| Reply (quote) | `ContextInfo{stanza_id, participant, quoted_message}` on the sent message | done |
| Edit a sent message | `Client::edit_message` (WhatsApp allows 15 minutes) | done |
| Delete for everyone | `Client::revoke_message` (time limit set by the phone) | done |
| Delete for me | `chat_actions().delete_message_for_me` (app state) | done |
| Forward | `Client::forward_message` | done |
| Copy text | window clipboard | done |
| Reactions (send, show chips) | `Client::send_reaction`, `Event::Messages` with `reaction_message` | done |
| Read ticks (sent, delivered, read) | `Event::Receipt` (delivery, read) | done |
| "typing…" shown for the other side | `Event::ChatPresence`; sending: `chatstate().send_composing` / `send_recording` | done (theirs in the header; ours as before) |
| Online / last seen | `presence().subscribe(jid)`, `Event::Presence`; WhatsApp shows it only if the other side allows it | done: the open private chat only, one subscription at a time, behind the Lookup budget |
| Pin a message in a chat | `Client::pin_message` (sends a pin-in-chat message) | done |
| Search inside a chat | local: our files hold the whole history | todo (not yet: only the chat list is searched) |
| Drafts | local | done (kept per chat while the program runs, and for a failed send) |
| Open links | local (click opens `xdg-open`) | todo |
| Link previews | `ExtendedTextMessage` carries title, description and thumbnail for received ones; sending needs a page fetch: not done | partly: received only, todo (3) |
| Pin, mute, archive, mark unread a chat | `chat_actions()`: `pin_chat`, `mute_chat`, `archive_chat`, `mark_chat_as_read(jid, false)`; they change the phone too | done |
| Search in the chat list | local | done |
| Folders (Tutte, Non lette, Gruppi, Archiviate) | local | done |
| Emoji panel, colour emoji | local (`emoji.rs` as tg) | done |
| Choose and send stickers | `StickerMessage` upload (`MediaType::Sticker`); WhatsApp has no sticker store for a linked device: the panel offers the stickers received and WebP files put in `stickers/` | done (those only) |
| Profile pictures | `pictures().lookup`: one request per picture, a "lookup" the account is judged by | no, by policy (initials on a colour); maybe the open chat's only, later |
| Secret chats | none: WhatsApp's chats are always end-to-end | no |
| Stars (Telegram's currency) | none | no |
| Channels | `features/newsletter.rs` exists; not wanted here | no |
| Calls | `Event::IncomingCall` exists; no audio/video stack | no |
| Polls | `features/polls.rs` (create, vote); shown as a text line now | partly: shown; voting later |
| Status (stories) | `features/status.rs`; deliberately left out of the chat list | no |
