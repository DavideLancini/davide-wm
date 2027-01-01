# chatkit: one chat window for every chat service (design, 2027-01-01)

Status: **proposal, phase 1** (design only, nothing in `tg/` or `wa/` is touched).
Read with: README "Apps inside the compositor" (ADR-059), ADR-060, ADR-063
(live upgrade), `docs/wa-features.md`, `crates/apps/src/chatui.rs`.

The aim: tg, wa and every chat app to come (Instagram messages next) are one
window, drawn and driven by one piece of code, dressed by a **skin** (colour,
names) and fed by an **engine adapter** (the only code a new service writes).
The look and the behaviour of messages, audio, files, pictures, icons, menus,
selection, copy, scrolling, composer and panels are then the same by
construction, not by two people keeping two copies alike.

## 1. Inventory: what tg and wa share, what differs

Sizes today (lines, tests included): tg window 6.2k (`mod` 1.8k, `chats` 2.7k,
`draw` 1.4k, `service` 0.3k), wa window 4.0k (`mod` 3.0k, `draw` 0.7k,
`panels` 0.2k, `service` 0.2k). The shared metrics, `Skin`, `Scroller` are
already in `chatui.rs` (also used by mail, contacts, tasks, notes: it stays
there).

### 1.1 The same function, written twice

| Area | tg | wa | Remark |
| --- | --- | --- | --- |
| Layout: rail, list, header, view, composer, attach, action | `draw::layout` | `draw::layout` | copy with small drift (tg adds `pinned`, `search`, `bar`, `smile`, `sticker`, `cancel`, `stars` rects) |
| Rail of folders with badges | `draw` | `draw_body` | identical drawing, different data |
| Chat list, entry, avatar, search field, smooth scroll | yes | yes | identical but tg adds lock icon, "Tu:" / sender prefix, typing in the entry |
| Header: avatar, name, state line | `about()` | inline | same slots, different priority order of what the line says |
| Message rows, day pills, service pills, bubbles, corners, stamp | `draw::rows` | `draw::rows` | same idea, tg is richer (see 1.3) |
| Reply quote, time, ticks, reactions | yes | yes | different look |
| Audio, files, pictures, video badges, GIF, stickers | yes | yes | different look (see 1.3) |
| Selection across messages, word/line select, copy with attachments as paths and `text/uri-list` | `sel_*`, `CopyJob` | `sel_*`, `CopyJob` | the same algorithm, keyed by `i32` in tg and by `String` in wa |
| Downloads followed by an action (open, show, copy path, copy image) | `Follow` | `Follow` (+Play, Save, View) | wa's is the superset |
| Menus of a message and of a chat, armed delete | `Menu`/`Act` | `Menu`/`Act` | same shortcut letters for chats (Ctrl+U/P/M/E) |
| Composer, attach button, send/mic button, emoji panel, sticker panel, paste, drop | yes | yes | the emoji data is already shared (`tg::emojis`, used by wa); panels are two copies |
| Recording a voice message (`Recorder`), playing (`Player`) | yes | yes | same; the recording strip is drawn by tg, wa shows a text placeholder |
| Drag and drop of files, paste of pictures, file chooser through the portal | yes | yes | |
| Notifications, bus service (`Open`, file chooser), window snapshot/restore | `service.rs` | `service.rs` | two copies of about 250 lines |
| Unread badges, read on activation, typing line, online/last seen | yes | yes | |
| Scroller, `wheel_px`, older history at the top | yes | yes | tg pages by message id, wa by count already shown |

### 1.2 What is really engine-specific

- **Login**: tg walks api_id, api_hash, phone, code, password; wa shows a QR
  code and the words of the pairing steps. Logged-out / stopped states and the
  "Enter starts again" rule are wa's; `Ctrl+Shift+R` (resync) and
  `Ctrl+Shift+L` (log out) are wa's.
- **Transport and ids**: tg `ChatId` (a peer id) and `i32` message ids that are
  per chat (global for private chats and groups), wa JID strings and message id
  strings; wa messages carry a media *descriptor* (`media::Info`), tg's carry
  labels and a `file` flag.
- **Folders**: tg's are the account's own (`Folder` with flags and lists of
  chats) plus the archive; wa's are four fixed local ones. Both are
  *rules over a chat's flags*, so they are data (see `FolderRule`).
- **Telegram only**: secret chats (start/close, the lock, `secret.rs`), the Stars
  page and balance, paid/custom reactions shown as a star, the pinned-message bar,
  server-side search in a chat, the account's sticker packs (the store),
  channels (no ticks), bots, the reaction list the account may use, "visto di
  recente/questa settimana/questo mese" presence buckets.
- **WhatsApp only**: the governor (limits, **queue per kind of call**, the
  orange triangle, the ban state, "invio in corso da N s"), the durable outbox
  of texts with a failed text going back to the composer, asking the phone for
  older messages (the line at the top of a chat), local drafts, paced
  avatars ("one lookup at a time"), pictures fetched only when in view and up
  to 3 MB (anti-ban rules), stickers from local WebP files, linked-device
  maintenance (`Resync`), polls/locations/contacts as text cards.
- **Policies that must stay outside the UI**: how fast avatars and media are
  fetched, what is sent at all (read receipts, presence subscriptions). The
  UI says *what the person looks at*; the engine decides *whether and when* to
  ask the network.

### 1.3 Where tg and wa differ today, and the standard I propose

The user prefers tg's behaviour where they differ, except where wa is newer.
"tg" below means *tg's behaviour and look become the standard*.

| # | Feature | tg | wa | Proposed standard |
| --- | --- | --- | --- | --- |
| 1 | Runs of messages | same sender within 5 minutes: one run, name and gap once | every message apart, name on every row, no gap | tg |
| 2 | Text styles, links | spans (bold, code, strike, underline, spoiler, quote), clickable links | plain text | tg, plus **autolink** of bare URLs for any engine (wa asks for it in `wa-features.md`: "open links: todo") |
| 3 | Reply quote | accent bar + `sender: preview` | `↩ name: text` | tg |
| 4 | Forwarded mark, edited mark | `↪ inoltrato da X`, `✎` | none (wa never shows them) | tg (wa gets them when its adapter fills the fields) |
| 5 | Reactions | chips with count, mine highlighted, clickable to toggle | text line `👍 2  ❤️` | tg chips |
| 6 | Picking a reaction | popup picker over the message, list from the engine | six items inside the message menu | tg picker, list = `Caps::reactions` |
| 7 | Ticks | `✓` / `✓✓` dim | `✓` / `✓✓`, **lit in the accent when read** | wa's lit ticks (a strict improvement, and tg has the read mark as well); **decision D2** |
| 8 | Audio / voice | drawn player: disc button (play, pause, spinner while loading), waveform bars, lit part, time, click to seek | text bars `▶ ▁▂▃ 0:12` with a glyph laid over | tg |
| 9 | Files / documents | a `[name]` label row | two lines `📄 name` / `size · type` | **new design** (see 4.4): round icon, name, `size · type`, download state; neither copy is the standard |
| 10 | Pictures | max 400x300 px, a panel-coloured placeholder with `…` | box by cells, emoji placeholder | tg sizes; one placeholder |
| 11 | Video, GIF | dark disc with play, pill with length or `GIF` | same idea, different sizes | tg sizes |
| 12 | Stickers | no bubble, no time, up to 192 px | inside a bubble | tg |
| 13 | Day pill, service line | pill, blank row before; service shows `who text · time` | pill, no blank row | tg |
| 14 | Header line priority | error, note, key hint, typing, status | alert, note, queue, reply line, typing/online, hint, status | one order (4.5): fault/limit, note, queue, typing, hint, status; the reply/edit line moves to tg's bar above the composer |
| 15 | Reply/edit indicator | bar above the composer | text in the header | tg bar |
| 16 | Recording strip | level bars, red dot, time, cancel button | placeholder text | tg |
| 17 | Drop overlay | accent frame and pill | dark veil and text | tg |
| 18 | Keyboard on messages | `Focus::Messages`: pick a message with the arrows, letters act (r reply, e edit, f forward, c copy, o open, s save, Canc delete) | none | tg |
| 19 | Search in the open chat | Ctrl+K style field, server search | none (local history could answer: `wa-features` "todo") | tg's field; wa's adapter answers from its store |
| 20 | Pinned message bar | yes | only the action | tg bar (capability) |
| 21 | Drafts | none | per chat, kept for a failed send | wa's, for every engine (and saved in the upgrade snapshot) |
| 22 | Queue, limit triangle, ban, "slow send" | none (an `error` line) | yes (newer) | wa's, generalised to a *health line* any engine can feed (4.5): tg's errors use it too |
| 23 | Copy of a selection with attachments | paths, `uri-list`, Esc cancels | same (both done this week) | one implementation |
| 24 | Sticker panel | packs list + grid 4x4, lazily asked | one flat grid 4x3 of local files | tg's panel, wa is a single pack |
| 25 | Emoji panel | 7 tabs, 10 per row | same | shared already, one code path |
| 26 | Avatars | asked for every visible chat | one lookup at a time, by policy | UI asks what is visible; `Caps::avatars` says lazily/paced/none; wa's rate stays in its back end |
| 27 | Open at first unread, unread divider, scroll to bottom after sending | being added today by both agents | being added today by both agents | **one implementation in chatkit**; take whichever lands, then lift it (see risks R6) |
| 28 | Read marks sent | on activation | on activation, paced by the back end | UI says "looked", engine paces |
| 29 | Composer accent outline | theme accent | skin accent (`draw_round_in`) | skin |
| 30 | Selected text mark colour | fixed blue | bubble-selected | skin `mark` |

## 2. Architecture

### 2.1 A module of `apps`, not a crate

`Canvas`, `Glyphs`, `Editor`, `Program`/`Client`, `Player`/`Recorder`, `theme`
live in `crates/apps`. A crate would need them moved out first, which is a
second refactor with no user-visible gain. So: **`crates/apps/src/chatkit/`**.
The pure half (model, engine trait, store, rows) has no Wayland or drawing
dependencies and can move to its own crate later if a back end crate ever
wants to implement the trait directly.

```
chatkit/
  model.rs      normalised data: Chat, Message, Attachment, Reaction, FolderRule ...
  engine.rs     trait Engine, enum Command, enum Update, Caps, Health
  skin.rs       ChatSkin (colours, identity, strings)
  store.rs      the state machine (tg's `Chats`, generalised): lists, histories,
                selection, follow, copy job, focus, menus, panels, drafts, scroll
  keys.rs       keysym -> Effects (pure)
  rows.rs       messages -> rows (tg's `draw::rows`, generalised), hit testing
  draw/         frame (layout, rail, list, header, composer), bubble, audio, card,
                picture, chips, menu, picker, panels, recording, login, health
  app.rs        ChatApp<E>: impl Program, clipboard, paste, drop, player, recorder,
                follow-downloads, copy, notifications, snapshot/restore
  service.rs    ChatBus<E>: notifications, Open, file chooser (from tg/wa service.rs)
  strings.rs    every Italian UI string, in one place
  testing.rs    FakeEngine and fixtures (cfg(test))
tg/engine.rs    TgEngine: impl Engine over ::tg::Tg        (about 800 lines)
wa/engine.rs    WaEngine: impl Engine over ::wa::WhatsApp  (about 800 lines)
```

`chatui.rs` keeps the metrics, `Skin`, `Scroller` (mail, contacts, notes, tasks
use them). `tg::Tg` and `wa::Wa` become **type aliases**
`ChatApp<TgEngine>` / `ChatApp<WaEngine>`, so `davide-wm/src/apps.rs` changes
by a few lines (`Host<ChatApp<TgEngine>>`, `Service<ChatApp<E>>`).

Design choice that carries the most: **the base is tg's code**, not a new
design. tg already has the right shape (a pure `Chats` state machine that
returns a `Reaction { cmds, copy, open, paste, play, record, attach, save,
uris, image }` for every key, with no Wayland in it, 30 tests), and it is
richer. wa mixes state and Wayland glue in `Client<Wa>` methods (13 tests). chatkit
= tg's structure with tg's types replaced by the model, plus wa's additions.

### 2.2 The normalised model (`model.rs`)

Ids are opaque, cheap to clone, and serialisable: `ChatId(Rc<str>)`,
`MsgId(Rc<str>)`, `PersonId(Rc<str>)` (tg: decimal strings of its numbers; wa:
JIDs and message ids). The store never compares them numerically; ordering and
"read up to" are decided by the adapter (see `sort`, `Delivery`).

```rust
pub struct Chat {
    pub id: ChatId,
    pub title: String,
    pub kind: ChatKind,            // Private, Group, Channel, Bot, Saved
    pub unread: u32,
    pub first_unread: Option<MsgId>,   // the anchor for "open at the first unread"
    pub pinned: bool, pub muted: bool, pub archived: bool,
    pub secret: bool,              // the lock; only tg ever sets it
    pub presence: Presence,        // Unknown, Online, Seen(t), Recently, LastWeek, LastMonth
    pub subtitle: String,          // static second line when there is no presence (wa: number, "gruppo · 5 partecipanti")
    pub avatar: Option<Rc<Image>>, // decoded by the adapter when it has one
    pub last: Option<Preview>,     // text, time, from_me, sender first name, service flag
    pub can_write: bool,           // false in a channel we do not admin
    pub members: u32,
}

pub struct Message {
    pub chat: ChatId, pub id: MsgId,
    pub sort: i64,                 // stable order: tg id, wa (time, counter)
    pub time: i64,
    pub from: Sender,              // { id: Option<PersonId>, name: String, mine: bool }
    pub body: Body,                // text + spans + links (+ link preview later)
    pub attach: Option<Attachment>,
    pub reply: Option<Reply>,      // { id: Option<MsgId>, who: String, text: String }: the quote as far as the engine knows
    pub forwarded: Option<String>,
    pub edited: bool,
    pub reactions: Vec<Reaction>,  // { emoji, count, mine }
    pub delivery: Option<Delivery>,// our messages: Sending, Sent, Delivered, Read, Failed
    pub service: bool,             // "X joined", "pinned": body.text is the line
}

pub struct Body { pub text: String, pub spans: Vec<Span>, pub links: Vec<Anchor> }
// Span { start, end, style: Bold|Italic|Underline|Strike|Code|Link|Spoiler|Quote } (byte ranges, as tg's)

pub struct Attachment {
    pub kind: Kind,                // Image, Video, Gif, Sticker, Audio, Voice, File, Location, Contact, Poll, Other(String)
    pub name: String, pub mime: String, pub size: u64,
    pub seconds: u32,              // audio, voice, video
    pub dims: Option<(u32, u32)>,
    pub waveform: Vec<u8>,         // normalised 0..=100 (tg's 0..31 is scaled by the adapter)
    pub title: String,             // music: "title - performer"
    pub animated: bool,
    pub preview: Option<Rc<Image>>,// the small picture the bubble draws (tg: after Picture; wa: the inline JPEG)
    pub state: Transfer,           // NotLoaded, Queued, Downloading(Option<f32>), Ready(PathBuf), Failed(String)
}
```

Location, contact and poll have no engine that feeds them properly yet: the UI
draws them as the file card's sibling "info card" (icon, first line, second
line) and nothing else, so that engines can start filling them without a UI
change.

`FolderRule` is tg's `Folder` made generic: `{ id, title, kinds: set of
ChatKind, contacts/non-contacts flags, exclude_muted, exclude_read,
exclude_archived, pinned, include, exclude, only_unread }`. wa's four folders
are four presets (`all`, `unread`, `groups`, `archived`). `holds(&Chat)` is
tg's `Folder::holds`. Badges and the visible list are computed by the store.

Pickers and panels are data too: `StickerPack { id, title }` and
`Sticker { id, webp: Rc<[u8]> }` (or a decoded image), `Vec<String>` of
reactions, emoji tabs (the shared table).

### 2.3 The engine (`engine.rs`)

`ChatApp<E: Engine>` is generic, so there is no dynamic dispatch and no boxing;
the engine is a field. The traffic is two enums, so an adapter is a pair of
translations and nothing else.

```rust
pub trait Engine: Sized + 'static {
    const SKIN: &'static ChatSkin;
    fn caps(&self) -> &Caps;

    fn start(&mut self) -> io::Result<()>;      // connect (idempotent); wa: also reads the session dir
    fn stop(&mut self);                         // Ctrl+Q ends the connection
    fn running(&self) -> bool;
    fn fds(&self) -> Vec<RawFd>;                // the back end's wake-up pipe(s), as `Program::fds`
    fn poll(&mut self, out: &mut Vec<Update>);  // drain the back end's events, translated
    fn send(&mut self, cmd: Command);           // translate and hand to the back end

    // Only what a generic UI cannot know:
    fn login_submit(&mut self, step: &LoginStep, text: &str) -> Result<(), String>; // tg: validates and sends; wa: no fields
    fn extra_acts(&self, target: Target) -> Vec<ExtraAct>;   // tg: "Avvia una chat segreta"; wa: "Chiedi al telefono"
    fn run_extra(&mut self, id: &'static str, target: Target);
}
```

**Commands** (UI to engine; each carries ids only, never UI state):
`Open(chat)`, `Older{chat, before, have}`, `Around{chat, msg}` (for jumping to
a message; tg can, wa answers from its store), `Read(chat)`, `Typing(chat)`,
`Send{chat, body, reply}`, `Edit{..}`, `Delete{chat, ids, scope: Me|All}`,
`Forward{from, ids, to}`, `SendFiles{chat, paths, caption, reply}`,
`SendVoice{chat, path, seconds, waveform, reply}`, `SendSticker{chat, sticker,
reply}`, `React{chat, msg, emoji: Option}`, `PinMessage{..}`,
`ChatAct{chat, Pin|Mute|Archive|MarkUnread|MarkRead(bool)}`,
`Fetch{chat, msg, why: Preview|View|Open|Save|Play|Copy, urgent}`,
`Cancel{chat, msgs}`, `Search{chat, query}`, `Avatars(ids)`,
`StickerPacks`, `Stickers(pack)`, `Chats`, `Folders`, `LogOut`, `Custom(id,
target)`.

**Updates** (engine to UI):
`Session(Session)` with `Starting | Login(LoginStep) | Qr(String) | Paired |
Ready{name} | Offline | LoggedOut | Stopped | Notice(String)`;
`Chats(Vec<Chat>)`, `Folders(Vec<FolderRule>)`, `ChatChanged(Chat)`,
`History{chat, msgs, older: bool}`, `Message(Message)` (new or changed),
`Deleted{chat: Option<ChatId>, ids}`, `Delivery{chat, ids, Delivery}`,
`Reactions{chat, msg, Vec<Reaction>}`, `Transfer{chat, msg, Transfer}`,
`Preview{chat, msg, Rc<Image>}`, `Avatar{id, Rc<Image>}`,
`Typing{chat, who, Doing}`, `Presence{chat, Presence}`,
`Found{chat, query, msgs}`, `Pinned{chat, Option<Message>}`,
`Stickers{..}`, `Health(Health)`, `TopLine{chat, text, action}` (wa's "ask the
phone" line, generic "more from the source"), `SendFailed{chat, text, reason}`
(the text returns to the composer: both engines), `Page(PageId, Page)` (see
below), `Note(String)`.

**Health** replaces wa's `Held`, `ban`, `failure`, `notice`, `queues`:
`Health { ban_until, limit: Option<{what, ready, refused}>, queues:
Vec<{what, waiting, eta}>, offline, notice }`. The UI owns the *slow send*
clock (messages in `Delivery::Sending` for longer than `Caps::slow_send`) and
builds the indicator exactly as wa's `indicator()`/`queue_line()` do today.
tg's `Error(String)` becomes `Health::notice`.

**Capabilities** (`Caps`) are plain data; the UI hides what is missing:
`edit`, `delete_for_all`, `delete_for_me`, `forward`, `react: Option<Vec<String>>`
(the emoji the account may use), `pin_message`, `search: None|Local|Server`,
`stickers: None|Pack|Store`, `voice`, `attach`, `mark_unread`, `archive`,
`presence`, `typing_out`, `avatars: None|Lazy|Paced`, `auto_fetch:
{preview: bool, image_up_to: Option<u64>}`, `slow_send: Duration`,
`first_unread`, `custom_folders`, `pages: Vec<PageDef>`, `maintenance:
Vec<(keys, label, id)>` (wa's resync/log out).

**Extension points for the genuinely engine-specific** (so that tg's secret
chats and Stars, wa's "ask the phone" need no UI `if tg`):
- `ExtraAct { id, label }` added to a chat's or a message's menu
  (`extra_acts(target)`), run by `run_extra`.
- `PageDef { id, title, icon }` gives a button at the foot of the rail; the
  engine fills `Update::Page` with a generic statement page (a title, a big
  figure with an icon, and dated rows with an amount): this is the Stars page,
  drawn by chatkit's `draw/page.rs`.
- `Chat.secret` (the lock) is a model flag; only tg sets it.
- The login is a list of `LoginStep { prompt, secret, hint, error }` (tg) or a
  QR (wa); both drawn by `draw/login.rs`.

### 2.4 Skin (`skin.rs`)

```rust
pub struct ChatSkin {
    pub id: &'static str,          // "tg": the log target, the window app id "davide-tg"
    pub app_id: &'static str,      // "davide-tg"
    pub title: &'static str,       // "Telegram"
    pub notify_name: &'static str, // "Telegram Beta"
    pub bus: (&'static str, &'static str),   // name and object path
    pub colours: ChatColours,      // accent, selected, bubble_out, bubble_selected, dim_out,
                                   // + link_out, mark, chip_in, chip_out (tg's theme constants, now per skin)
    pub strings: Overrides,        // words that name the service ("Collega WhatsApp", the QR steps)
    pub icons: IconOverrides,      // Font Awesome glyphs, default from chatui
}
```
Skins stay inside `chatkit::skin` (`TELEGRAM`, `WHATSAPP`, later `INSTAGRAM`);
`chatui::Skin` keeps serving the non-chat apps. The neutral ground (`theme::BG`,
`PANEL`, `LINE`, `FIELD`...) is not skinned: all chats sit on the same dark
ground, as today. Today tg draws `theme::ACCENT` and friends in 34 places; those
become `skin.*`.

### 2.5 The window, the event loop, persistence, logs

- **Program glue**: `impl<E: Engine> Program for ChatApp<E>`, and
  `impl<E: Engine> Client<ChatApp<E>>` for the `tg_*` / `wa_*` methods that are
  the same in both (they are: clipboard, paste, drop, follow-download, copy job,
  player, recorder, notifications, damage, editor sizes). The two `Program`
  impls disappear.
- **Fds and timers**: `fds()` = `engine.fds()` + the player's + the recorder's.
  `fd_ready` polls the engine when its fd is readable, applies the `Update`s to
  the store (`Store::apply(update) -> Effects`), and sends the resulting
  commands. `tick_every()` is the smallest of the `Scroller` frame (16 ms while
  it glides), the typing/health expiry (250 ms while something is timed), and
  the engine's. Nothing blocks, as in ADR-052.
- **Effects pattern** (tg's `Reaction`, renamed `Effects`): the store never
  touches Wayland; it returns `{cmds, copy, open, paste, play, record, attach,
  save, uris, image, notices, note}` and `ChatApp` performs them.
- **Snapshot/restore (ADR-063)**: `snapshot` returns
  `v2\n<folder id>\n<chat id>\n<drafts escaped>`; `restore` opens the chat with
  `Command::Open(ChatId)` and reselects the folder **by id** (tg stores an index
  today). It **also accepts the two old formats** (`"<tab>\n<bot_api_id>"` for tg,
  `"<folder index>\n<jid>"` for wa): the new process reads a state string the *old*
  process wrote during an upgrade, so the parser must stay one release behind.
  Engine login state is not restored: the new process connects anew.
- **Logs** go to journald only. The target stays the service's own (`"tg"`,
  `"wa"`: `log::info!(target: E::SKIN.id, ...)`), so existing `journalctl`
  filters keep working. Content is never logged, only kinds, ids and lengths
  (as wa's `note!` does today). No log file anywhere. Agent briefs for phase 2
  say so explicitly.
- **Tests**: the store is pure, so tests run on a `FakeEngine` (records the
  commands, replays scripted updates): tg's 30 store tests (44 in all) and wa's 13 move
  there, written against the model. What was engine-specific stays in the
  adapter's own tests: **translation tests** (a canned `::tg::Event` gives the
  expected `Update`, and a `Command` gives the expected `::tg::Cmd`; the same for
  wa, including the descriptor decoding). Snapshot PNGs: one test draws the
  same fixture with both skins (CPU, then GPU, compared as `tg/mod.rs` and
  `wa/mod.rs` do now, within 48 per channel on under 2 % of pixels), under
  `DAVIDE_APPS_SNAPSHOTS`. The per-frame cost test (`a_scrolling_frame_is_cheap`)
  moves along.

### 2.6 What a new chat app writes

1. `XEngine` (about 800 lines): a struct owning the back end, `impl Engine`.
2. A `ChatSkin` constant: colours, ids, names.
3. A line in `davide-wm/src/apps.rs` (`Kind`, `msg x`) and the launcher entry, as
   wa had in ADR-060.
4. A translation test file fed with canned events of its service.

Everything else (every pixel, key, menu, selection, copy, drop, scroll) is
already there and already identical.

## 3. Migration plan (both apps work at every commit)

**The order I propose differs from the brief's hint** ("wa first, it is the newer
copy"): **tg goes first.** chatkit is tg's code generalised, so when tg moves,
*nothing visible changes* and the oracle is exact: the tg snapshots must
remain **pixel-identical**. If wa went first it would have to stay pixel-identical
against a chatkit that looks like tg, which is impossible (row 1.3 lists 30
places where wa becomes tg). So wa's move is the deliberate visual change: it
is reviewed by eye, with a diff image, against the list in 1.3. The wa code is
newer, but its *features* (health line, drafts, outbox failure, phone line, local
stickers, copy with paths, autoplay policy) are lifted into chatkit during its
migration, not before. (Decision D1.)

### The regression oracle

- **Baseline**: once the other agents have finished, run
  `DAVIDE_APPS_SNAPSHOTS=/tmp/chatkit-before nice cargo test -p apps snapshots`
  on the untouched tree (14 tg PNGs + about 9 wa PNGs, 1100x760, CPU; GPU compared to
  CPU inside the test). `/tmp` is on disk and not cleaned; copy to
  `docs/snapshots-before/` only if you want them in git (about 2 MB). I tried
  this today: the tree currently does not compile (`wa::Event::Unread` is new and
  unhandled in `wa/mod.rs`: another agent is mid-edit), so the baseline must wait.
- **Diff tool**: a test helper `snapshots::compare(dir_before, dir_after)`,
  enabled by `DAVIDE_APPS_BASELINE=dir`, which decodes both PNGs
  (`files::png::decode` exists), counts pixels that differ by more than 2 in any
  channel, fails above 0.02 % for a tg snapshot, and writes a red-on-grey diff PNG
  for the ones that fail (and for every wa one, for review). The tolerance exists
  only for the GPU/CPU rounding of scaled images; text and fills must match
  exactly.
- **Tests**: every existing unit test of both apps (tg about 44, wa 13, textedit 8,
  chatui 6) is ported, not deleted: a test may change its fixture, never its
  assertion, unless the behaviour changed on purpose (then the commit says which row of
  1.3).

### Stages

| # | Stage | What moves | Visible change | tg oracle | Effort |
| --- | --- | --- | --- | --- | --- |
| 0 | Baseline and diff tool | PNGs, `compare`, the test list | none | defines it | 0.5 d |
| 1 | Model, `Engine`, `Command`/`Update`, `ChatSkin`, `FakeEngine`; **`TgEngine` translations** with round-trip tests (not wired) | new files only | none | untouched | 1 d |
| 2 | **Leaf widgets**: avatar, list entry, rail tab, pills, bubble chrome, audio player, picture/video badges, chips, menu, picker, emoji and sticker panels, composer chrome, recording strip, health line. Inputs are small value structs (`AudioView`, `EntryView`...), not messages. tg's `draw.rs` calls them; wa's `draw.rs` keeps its own for now | `draw/*` | none | pixel-identical | 1.5 d |
| 3 | **Messages into the model**: the tg store keeps `model::Message`; `rows()` generalised (runs, spans, quotes, stickers, stamps) and moved with its hit-testing; the tg adapter converts at arrival | `rows.rs`, `tg/chats.rs` edits | none | pixel-identical | 2 d |
| 4 | **Store, keys, effects, `ChatApp<E>`**: `Chats` becomes `chatkit::Store` (tg types gone); the generic `Program`, clipboard/paste/drop/follow/copy/player/recorder glue, `ChatBus<E>`; `tg::Tg` is the alias; old tg files deleted; snapshot format v2 with the old-format reader | `store.rs`, `keys.rs`, `app.rs`, `service.rs` | none | pixel-identical; about 44 tests ported | 3 d |
| 5 | **wa on chatkit**: `WaEngine`; `Health`, drafts, outbox failure, phone line (`TopLine`), local sticker pack, paced avatars, auto-fetch policy as `Caps`; `wa/mod.rs`, `draw.rs`, `panels.rs`, `service.rs` deleted | `wa/engine.rs` | **wa takes tg's look and keyboard** (1.3) | tg still pixel-identical; wa reviewed against 1.3 | 3 d |
| 6 | New shared behaviour that neither has: the **file card** (4.4), unread divider and first-unread anchor (lift the two agents' work), links in every engine, in-chat search through `Caps::search` for wa | chatkit only | both gain | tg snapshots change only where listed | 1 d |
| 7 | Docs: README (ADR for chatkit, sections 4, 5, 8, 9), `docs/wa-features.md` turned into a capability matrix per engine, "how to add a chat app", and the live **deploy** (yours to approve) | docs | none | | 0.5 d |

About **12 working days of one agent**; stages 4 and 5 can overlap after stage 4
settles the trait (one subagent per app, in parallel, as the standing
preference says), so roughly 9 to 10 calendar days. The estimates are by
the size of what moves (about 10k lines today become about 7k of chatkit plus two
adapters of about 0.8k each), not measured. The saving in lines is modest
because wa also *gains* tg's features; the point is that a third app costs about
800 lines where wa cost about 4000, and that the next feature is written once.

Each stage ends with: `nice cargo clippy -p apps`, `nice cargo test -p apps`
(one run at a time), the snapshot comparison, a commit and a push. A stage is
never left half-done across commits: stage 2 is one commit per widget, stage 5 is
one commit per converged row of 1.3 (so each look change is reviewable and
revertible alone).

### Risks

- **R1, Telegram-only features** (secret chats, Stars, paid reactions, pinned bar,
  server search, stickers store): not special-cased in the UI; they are `Caps`
  flags, `ExtraAct`, `PageDef` and the `secret` flag. The secret-chat crypto
  (`tg/src/secret*.rs`) is entirely engine-side and untouched. Forum topics do not
  exist in tg today; when they do, a `Chat` with `kind: Topic` plus a parent is
  the extension.
- **R2, wa's look changes** because it becomes tg's (30 rows in 1.3). Mitigation:
  one commit per row and a before/after image for each. You may veto a row.
- **R3, anti-ban rules**: no UI path may start asking the network by itself. chatkit
  asks only for what is in view or clicked, and `Caps::auto_fetch`/`avatars` gate
  even that; a `FakeEngine` test with wa's caps asserts that opening a chat, scrolling
  and drawing emit **no** `Fetch`, `Avatars` or `Search` beyond the allowed
  set. The governor and the outbox stay in `crates/wa`, untouched.
- **R4, ids as strings** (tg `i32` per chat, global for private chats; wa strings):
  the adapter owns the mapping, including `Deleted{chat: None}`; a string id costs a
  clone per lookup, affordable at 80 messages a chat and `rows()` per frame (the
  existing cheap-frame test guards it; if it ever matters, ids become interned `u32`).
- **R5, live upgrade**: the snapshot parser must read the old strings (2.5).
- **R6, the other agents' work in flight**: "open at first unread", "scroll to the
  bottom after sending", the unread divider. Phase 2 starts only when they are
  committed; their code is the seed of the shared version (the model already has
  `first_unread`). If they overlap with stage 3/4 files, stage order absorbs it.
- **R7, big generic surface**: `ChatApp<E>` monomorphised twice increases build time a
  little; accepted. The `Engine` trait is kept small on purpose (no per-feature
  methods; features ride in `Command`/`Update`/`Caps`).
- **R8, model completeness**: the first cut is what tg and wa have today; location,
  contact, poll, link previews are typed but drawn plainly until an engine feeds them.
  Instagram's needs (stories, shared posts, disappearing messages, read-only
  threads) are expected to be new `Kind`s and `Caps`, not new UI code paths; I cannot
  be sure before I see its back end.

## 4. Detailed decisions worth recording

### 4.1 Ticks and delivery
`Delivery` is set by the engine (tg derives it from `read_outbox` and message
id; wa from `Ack` levels 1..3). The UI draws `✓`, `✓✓`, lit when read (D2), and a red
`!` for `Failed` with the text returned to the composer.

### 4.2 Selection and copy
One `Sel { anchor: (MsgId, byte), head: (MsgId, byte) }`, word and line select,
the block assembler and `CopyJob` of tg, with wa's `Copied { text, files, notes,
has_text }` result type. Attachments copy as absolute paths, fetched first, Esc
cancels; `text/uri-list` when there is no text. One set of tests.

### 4.3 Scrolling
One `Scroller` per list and one for the messages, pixel offsets, partial rows
clipped at the edges, keys glide, content inserted above keeps the view still
(`shift`), the view follows only when at the bottom. Paging older history: the
store asks `Older{chat, before, have}` when within two screens of the top,
once per amount shown; `Around` for jumps. After sending, the view glides to the
bottom. Open at the first unread when `Chat::first_unread` is set, else at the bottom.

### 4.4 The file card (new, standard for every engine)
A document is a card of `PICTURE_W/2` width inside the bubble: a round icon
button (file glyph by mime class; download arrow when `NotLoaded`; spinner with
percent when `Downloading`; check/open when `Ready`; a warning when `Failed`),
the name (bold, clipped with an ellipsis in the middle, extension kept), and a dim
line `size · type`. Click opens (downloads first, with the state shown on the
button); the menu has Open, Show in folder, Save as, Copy path. It matches the
audio player (same disc button, same colours for in/out), which is the point.
Sizes are decided once a snapshot exists; **D3**: I will produce a snapshot of the
card before stage 6 for your approval.

### 4.5 The header line and the health line
Order, one place: fault/limit/queue (from `Health`, coloured red/orange/dim; a
triangle at the end of the list's search field when a limit or fault is on, wa's
today), then `note`, then typing, then the keyboard hint of the focus, then the
chat's status (presence or `subtitle`). The reply/edit indicator is the bar above
the composer.

### 4.6 Strings
All the UI words are Italian constants in `strings.rs` (plus the skin's
overrides for the service's own words: pairing, login). One place to translate
later; none scattered in drawing code.

## 5. Decisions needed

- **D1** tg first, wa second (recommended, 3) or wa first.
- **D2** Lit read ticks for every engine (wa's, recommended) or tg's dim ones.
- **D3** The file card: approve the design (4.4) when the snapshot exists; until
  then wa keeps its two-line card and tg its label, no third look is shipped early.
- **D4** wa takes tg's look and the message keyboard (letters on a selected message,
  30 rows of 1.3): all of it, or a list of rows to leave as they are.
- **D5** A module in `apps` (recommended), not a crate.
- **D6** The snapshot format change (v2 with ids, old format still read).
- **D7** When the other agents have finished (the baseline needs a tree that compiles).
- **D8** The PNG baseline in git (`docs/snapshots-before/`, about 2 MB) or in `/tmp`.
