//! wa as a chatkit engine: `::wa`'s events become `Update`s, the window's
//! `Command`s become `::wa::Cmd`s. Ids are WhatsApp's own strings (JIDs and
//! message ids).

use std::collections::{HashMap, HashSet};
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ::wa::media::{self, Info};
use ::wa::{Chat as WaChat, ChatAct as WaChatAct, Cmd, Event, Msg, MsgAct};
use files::png::Image;

use crate::chatkit::engine::*;
use crate::chatkit::model::*;
use crate::chatkit::skin::{ChatSkin, WHATSAPP};

/// The most stickers the panel offers.
const STICKERS_MAX: usize = 48;
/// The phone not answering, this long after asking.
const PHONE_WAIT: Duration = Duration::from_secs(60);
/// A picture's longest side when fetched whole.
const WHOLE: usize = 1280;

pub const REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

pub fn caps() -> Caps {
    Caps {
        edit: true,
        delete_everyone: true,
        delete_me: true,
        forward: true,
        reactions: Some(REACTIONS.iter().map(|s| s.to_string()).collect()),
        pin_message: true,
        stickers: StickerKind::Single,
        voice: true,
        attach: true,
        mark_unread: true,
        archive: true,
        typing_out: true,
        avatars: AvatarKind::Paced,
        image_up_to: Some(3 << 20),
        backlog: true,
        seek_unread: true,
        top_line: Some(("Carica messaggi più vecchi dal telefono", "ask-phone")),
        maintenance: vec![('r', "resync"), ('l', "logout")],
        ..Caps::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Starting,
    Ready,
    Offline,
    Closed,
}

pub struct WaEngine {
    back: Option<::wa::WhatsApp>,
    caps: Caps,
    dir: PathBuf,
    state: State,
    /// What each message's order is: by time, and in its second by when it was seen.
    sorts: HashMap<String, i64>,
    per_second: HashMap<i64, i64>,
    /// How far our messages got (1 sent, 2 delivered, 3 read).
    acks: HashMap<String, u8>,
    /// The reactions of each chat's messages: target, who, emoji.
    reactions: HashMap<String, HashMap<String, Vec<(String, String)>>>,
    /// Messages handed over and not yet seen back: (id, chat, text).
    pending: Vec<(String, String, String)>,
    next_pending: u64,
    newest: HashMap<String, i64>,
    /// How many messages an older page was asked for, by chat.
    asked: HashMap<String, usize>,
    /// How many the window has, by chat.
    have: HashMap<String, usize>,
    /// Where a message's file is to be copied once it is here.
    saves: HashMap<String, PathBuf>,
    /// What each media message carries, by (chat, id).
    infos: HashMap<(String, String), Info>,
    health: Health,
    queues: HashMap<String, (usize, Duration)>,
    /// The phone was asked for older messages of this chat, when.
    phone: Option<(String, Instant)>,
    folders_sent: bool,
    queued: Vec<Update>,
}

impl Default for WaEngine {
    fn default() -> WaEngine {
        WaEngine::new(::wa::dir())
    }
}

/// A JID's number, for a name we were not given.
pub fn name_of(jid: &str) -> String {
    ::wa::store::user_of(jid).to_string()
}

fn pic(w: u32, h: u32, rgba: Vec<u8>) -> Pic {
    Pic::new(Image::new(w, h, rgba))
}

fn kind(k: media::Kind) -> Kind {
    match k {
        media::Kind::Image => Kind::Image,
        media::Kind::Video => Kind::Video,
        media::Kind::Gif => Kind::Gif,
        media::Kind::Voice => Kind::Voice,
        media::Kind::Audio => Kind::Audio,
        media::Kind::Document => Kind::File,
        media::Kind::Sticker => Kind::Sticker,
    }
}

/// The pictures of the stickers there are: ours and those received, the newest first.
pub fn sticker_files(dir: &Path) -> Vec<PathBuf> {
    let mut all: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let mut take = |d: &Path, own: bool| {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if p.extension().is_some_and(|x| x == "webp") && (own || name.starts_with("sticker-")) {
                if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                    all.push((t, p));
                }
            }
        }
    };
    take(&dir.join("stickers"), true);
    for e in std::fs::read_dir(dir.join("media")).into_iter().flatten().flatten() {
        take(&e.path(), false);
    }
    all.sort_by_key(|a| std::cmp::Reverse(a.0));
    all.into_iter().map(|(_, p)| p).take(STICKERS_MAX).collect()
}

fn delivery(level: u8) -> Delivery {
    match level {
        0 | 1 => Delivery::Sent,
        2 => Delivery::Delivered,
        _ => Delivery::Read,
    }
}

impl WaEngine {
    pub fn new(dir: PathBuf) -> WaEngine {
        WaEngine {
            back: None,
            caps: caps(),
            dir,
            state: State::Starting,
            sorts: HashMap::new(),
            per_second: HashMap::new(),
            acks: HashMap::new(),
            reactions: HashMap::new(),
            pending: Vec::new(),
            next_pending: 0,
            newest: HashMap::new(),
            asked: HashMap::new(),
            have: HashMap::new(),
            saves: HashMap::new(),
            infos: HashMap::new(),
            health: Health::default(),
            queues: HashMap::new(),
            phone: None,
            folders_sent: false,
            queued: Vec::new(),
        }
    }

    fn sort_of(&mut self, id: &str, time: i64) -> i64 {
        if let Some(s) = self.sorts.get(id) {
            return *s;
        }
        let n = self.per_second.entry(time).or_insert(0);
        *n += 1;
        let s = time * 1000 + (*n).min(999);
        self.sorts.insert(id.to_string(), s);
        s
    }

    fn file_of(&self, chat: &str, id: &str, info: &Info) -> PathBuf {
        ::wa::media_path(&self.dir, chat, id, info)
    }

    fn attachment(&mut self, m: &Msg) -> Option<(Attachment, String)> {
        let info = media::info(&m.media)?;
        let mut a = Attachment::new(kind(info.kind));
        a.name = info.name.clone();
        if info.kind == media::Kind::Document && info.name.is_empty() {
            a.label = "documento".into();
        }
        (a.mime, a.size, a.seconds, a.waveform, a.animated) = (info.mime.clone(), info.size, info.seconds, info.waveform.clone(), info.animated);
        if matches!(info.kind, media::Kind::Image | media::Kind::Video | media::Kind::Gif | media::Kind::Sticker) {
            a.dims = Some(if info.width > 0 && info.height > 0 { (info.width, info.height) } else { (4, 3) });
        }
        a.preview = (!info.thumb.is_empty()).then(|| media::jpeg_rgba(&info.thumb, 512)).flatten().map(|(w, h, rgba)| pic(w, h, rgba));
        let path = self.file_of(&m.chat, &m.id, &info);
        if path.exists() {
            a.state = Transfer::Ready(path);
        }
        let caption = info.caption.clone();
        self.infos.insert((m.chat.clone(), m.id.clone()), info);
        Some((a, caption))
    }

    /// One message as the window draws it.
    pub fn message(&mut self, m: &Msg) -> Message {
        let sort = self.sort_of(&m.id, m.time);
        let newest = self.newest.entry(m.chat.clone()).or_insert(0);
        *newest = (*newest).max(sort);
        let service = ::wa::store::is_service(m);
        let (attach, caption) = if service { (None, String::new()) } else { self.attachment(m).map_or((None, String::new()), |(a, c)| (Some(a), c)) };
        let text = if attach.is_some() { caption } else { m.text.clone() };
        let mut out = Message::new(ChatId::new(&m.chat), MsgId::new(&m.id), sort, m.time, &text);
        let name = if m.mine { "Tu".to_string() } else if m.name.is_empty() { name_of(&m.from) } else { m.name.clone() };
        out.from = Sender { id: (!m.from.is_empty()).then(|| PersonId::new(&m.from)), name, mine: m.mine };
        out.attach = attach;
        out.service = service;
        if !m.reply.is_empty() {
            let mut f = m.reply.split('\u{1f}');
            let (qid, who, text) = (f.next().unwrap_or(""), f.next().unwrap_or(""), f.next().unwrap_or(""));
            out.reply = Some(Reply { id: Some(MsgId::new(qid)), who: name_of(who), text: text.replace('\n', " ") });
        }
        if m.mine {
            out.delivery = Some(delivery(self.acks.get(&m.id).copied().unwrap_or(1)));
        }
        out.reactions = self.chips(&m.chat, &m.id);
        out
    }

    fn chips(&self, chat: &str, id: &str) -> Vec<Reaction> {
        let mut counts: Vec<Reaction> = Vec::new();
        for (who, emoji) in self.reactions.get(chat).and_then(|r| r.get(id)).into_iter().flatten() {
            match counts.iter_mut().find(|c| c.emoji == *emoji) {
                Some(c) => (c.count, c.mine) = (c.count + 1, c.mine || who == "me"),
                None => counts.push(Reaction { emoji: emoji.clone(), count: 1, mine: who == "me" }),
            }
        }
        counts
    }

    fn pending_echo(&mut self, chat: &str, id: &str, text: &str) -> Message {
        let sort = self.newest.get(chat).copied().unwrap_or(0) + 1;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let mut m = Message::new(ChatId::new(chat), MsgId::new(id), sort, now, text);
        m.from = Sender { id: None, name: "Tu".into(), mine: true };
        m.delivery = Some(Delivery::Sending);
        m
    }

    fn chat(&self, c: &WaChat) -> Chat {
        let mut out = Chat::new(c.id.as_str(), &c.name);
        out.kind = if c.group { ChatKind::Group } else { ChatKind::Private };
        (out.unread, out.pinned, out.muted, out.archived, out.members) = (c.unread, c.pinned, c.muted, c.archived, c.members);
        out.subtitle = if c.group { if c.members > 0 { format!("gruppo · {} partecipanti", c.members) } else { "gruppo".to_string() } } else { name_of(&c.id) };
        if !c.last.is_empty() || c.time > 0 {
            out.last = Some(Preview { text: c.last.replace('\n', " "), time: c.time, sort: c.time * 1000, mine: false, sender: String::new(), service: false });
        }
        out
    }

    fn health(&mut self, out: &mut Vec<Update>) {
        self.health.queues = self.queues.iter().map(|(w, (n, eta))| (w.clone(), *n, *eta)).collect();
        out.push(Update::Health(self.health.clone()));
    }

    fn folders() -> Update {
        let base = FolderRule::all("Tutte");
        Update::Folders(vec![
            base.clone(),
            FolderRule { id: "unread".into(), title: "Non lette".into(), exclude_read: true, ..base.clone() },
            FolderRule { id: "groups".into(), title: "Gruppi".into(), contacts: false, non_contacts: false, channels: false, bots: false, ..base },
            FolderRule { id: "archived".into(), title: "Archiviate".into(), only_archived: true, ..FolderRule::default() },
        ])
    }

    /// The picture of a file that came: whole, for what shows whole.
    fn show_file(&self, chat: &str, id: &str, path: &Path) -> Option<Pic> {
        let data = std::fs::read(path).ok()?;
        let k = self.infos.get(&(chat.to_string(), id.to_string()))?.kind;
        match k {
            media::Kind::Image => media::jpeg_rgba(&data, WHOLE).map(|(w, h, rgba)| pic(w, h, rgba)).or_else(|| files::png::decode(&data).ok().map(Pic::new)),
            media::Kind::Sticker => crate::webp::decode(&data, 256).map(Pic::new),
            _ => None,
        }
    }

    /// One back end event as updates.
    pub fn event(&mut self, e: Event, out: &mut Vec<Update>) {
        match e {
            Event::Connecting => {
                self.state = State::Starting;
                out.push(Update::Session(Session::Starting));
            }
            Event::Qr(code) => out.push(Update::Session(Session::Qr(code))),
            Event::Paired => out.push(Update::Session(Session::Screen { lines: vec!["Dispositivo collegato".into(), "Il telefono sta inviando le chat…".into()], restart: false })),
            Event::Ready => {
                self.state = State::Ready;
                (self.health.notice, self.health.ban) = (None, None);
                out.push(Update::Session(Session::Ready { name: String::new() }));
                self.health(out);
            }
            Event::Offline => {
                self.state = State::Offline;
                out.push(Update::Session(Session::Offline));
            }
            Event::LoggedOut => {
                self.state = State::Closed;
                out.push(Update::Session(Session::Screen {
                    lines: vec!["Scollegato".into(), "Questo dispositivo non è più collegato a WhatsApp; le chat salvate restano qui".into(), "Premi Invio per collegarlo di nuovo (codice QR)".into()],
                    restart: true,
                }));
            }
            Event::Stopped => {
                self.state = State::Closed;
                out.push(Update::Session(Session::Screen {
                    lines: vec!["Connessione chiusa".into(), "Il codice QR è scaduto o WhatsApp ha chiuso la connessione".into(), "Premi Invio per un nuovo codice".into()],
                    restart: true,
                }));
            }
            Event::Banned { seconds } => {
                self.health.ban = Some(Duration::from_secs(seconds));
                self.health(out);
            }
            Event::Notice(n) => {
                self.health.notice = Some(n);
                self.health(out);
            }
            Event::Queue { what, waiting, eta_ms } => {
                if waiting == 0 {
                    self.queues.remove(&what);
                } else {
                    self.queues.insert(what, (waiting, Duration::from_millis(eta_ms)));
                }
                self.health(out);
            }
            Event::Limit { what, wait_ms, refused } => {
                self.health.limit = Some((what, Duration::from_millis(wait_ms), refused));
                self.health(out);
            }
            Event::PhoneAnswer { chat, text } => {
                let waiting = text.contains("attendo");
                if !waiting {
                    self.phone = None;
                }
                let action = (!waiting).then_some("ask-phone");
                out.push(Update::TopLine { chat: ChatId::new(&chat), text: Some(if waiting { text } else { format!("{text} · clicca per riprovare") }), action });
            }
            Event::Fresh(chat) => {
                self.phone = None;
                out.push(Update::TopLine { chat: ChatId::new(&chat), text: Some("ricevuti dal telefono altri messaggi".into()), action: Some("ask-phone") });
                out.push(Update::More(ChatId::new(&chat)));
            }
            Event::Avatar { jid, path } => match std::fs::read(&path).ok().and_then(|d| media::jpeg_rgba(&d, 160)) {
                Some((w, h, rgba)) => out.push(Update::Avatar { id: PersonId::new(&jid), image: pic(w, h, rgba) }),
                None => log::info!(target: "wa", "window: avatar of {jid} not decoded ({})", path.display()),
            },
            Event::Amended(m) => {
                self.infos.remove(&(m.chat.clone(), m.id.clone()));
                out.push(Update::Message(self.message(&m)));
            }
            Event::Reactions { chat, list } => {
                let mut now: HashMap<String, Vec<(String, String)>> = HashMap::new();
                for (target, who, emoji) in list {
                    now.entry(target).or_default().push((who, emoji));
                }
                let before = self.reactions.insert(chat.clone(), now.clone()).unwrap_or_default();
                let targets: HashSet<&String> = before.keys().chain(now.keys()).collect();
                for t in targets {
                    if before.get(t) != now.get(t) {
                        out.push(Update::Reactions { chat: ChatId::new(&chat), msg: MsgId::new(t), reactions: self.chips(&chat, t) });
                    }
                }
            }
            Event::Ack { chat, ids, level } => {
                for id in &ids {
                    let e = self.acks.entry(id.clone()).or_insert(1);
                    *e = (*e).max(level);
                }
                out.push(Update::Delivery { chat: ChatId::new(&chat), ids: ids.iter().map(MsgId::new).collect(), delivery: delivery(level) });
            }
            Event::Typing { chat, typing } => {
                let private = !chat.ends_with("@g.us");
                out.push(Update::Typing { chat: ChatId::new(&chat), who: private.then(|| PersonId::new(&chat)), doing: if typing { Doing::Typing } else { Doing::Stopped } });
            }
            Event::Online { chat, online, last_seen } => {
                let presence = if online { Presence::Online } else if last_seen > 0 { Presence::Seen(last_seen) } else { Presence::Unknown };
                out.push(Update::Presence { chat: ChatId::new(&chat), presence });
            }
            Event::Sent => {}
            Event::SendFailed { chat, text, reason } => {
                if let Some(k) = self.pending.iter().position(|p| p.1 == chat && p.2 == text) {
                    let (id, ..) = self.pending.remove(k);
                    out.push(Update::Deleted { chat: Some(ChatId::new(&chat)), ids: vec![MsgId::new(id)] });
                }
                out.push(Update::SendFailed { chat: ChatId::new(&chat), text, reason });
            }
            Event::Media { chat, id, path } => {
                if let Some(to) = self.saves.remove(&id) {
                    if let Err(e) = std::fs::copy(&path, &to) {
                        out.push(Update::Transfer { chat: ChatId::new(&chat), msg: MsgId::new(&id), state: Transfer::Failed(format!("{}: {e}", to.display())) });
                    }
                    out.push(Update::Note(String::new()));
                    return;
                }
                if let Some(image) = self.show_file(&chat, &id, &path) {
                    out.push(Update::Preview { chat: ChatId::new(&chat), msg: MsgId::new(&id), image });
                }
                out.push(Update::Transfer { chat: ChatId::new(&chat), msg: MsgId::new(&id), state: Transfer::Ready(path) });
            }
            Event::MediaFailed { chat, id, reason } => {
                self.saves.remove(&id);
                out.push(Update::Transfer { chat: ChatId::new(&chat), msg: MsgId::new(&id), state: Transfer::Failed(reason) });
            }
            Event::Chats(list) => {
                if !self.folders_sent {
                    self.folders_sent = true;
                    out.push(WaEngine::folders());
                }
                out.push(Update::Chats(list.iter().map(|c| self.chat(c)).collect()));
                if !matches!(self.state, State::Offline | State::Closed) {
                    self.state = State::Ready;
                    out.push(Update::Session(Session::Ready { name: String::new() }));
                }
            }
            Event::Unread { chat, count } => out.push(Update::Unread { chat: ChatId::new(&chat), count: count as u32 }),
            Event::History { chat, msgs } => {
                let asked = self.asked.remove(&chat);
                let want = asked.map_or(::wa::PAGE, |h| h + ::wa::LOCAL_PAGE);
                let mut list: Vec<Message> = msgs.iter().map(|m| self.message(m)).collect();
                let held = list.len();
                for (id, c, text) in self.pending.clone().iter().filter(|p| p.1 == chat) {
                    list.push(self.pending_echo(c, id, text));
                }
                self.have.insert(chat.clone(), held);
                let page = Paging { how: if asked.is_some() { PageHow::Older } else { PageHow::Latest }, at_end: true, at_start: held < want };
                out.push(Update::History { chat: ChatId::new(&chat), msgs: list, page });
            }
            Event::Message(m) => {
                if m.mine {
                    if let Some(k) = self.pending.iter().position(|p| p.1 == m.chat && p.2 == m.text) {
                        let (id, ..) = self.pending.remove(k);
                        out.push(Update::Deleted { chat: Some(ChatId::new(&m.chat)), ids: vec![MsgId::new(id)] });
                    }
                }
                out.push(Update::Message(self.message(&m)));
            }
        }
    }

    /// One command as back end commands.
    pub fn commands(&mut self, cmd: Command, out: &mut Vec<Update>) -> Vec<Cmd> {
        let s = |c: &ChatId| c.to_string();
        match cmd {
            Command::Chats | Command::Folders | Command::Newer { .. } | Command::Pinned(_) | Command::Search { .. } | Command::Reactions | Command::Page(_) | Command::StickerPicture(_) => {
                if let Command::StickerPicture(id) = &cmd {
                    let file = std::fs::read(id).ok().and_then(|d| crate::webp::decode(&d, 128));
                    if let Some(img) = file {
                        out.push(Update::StickerPicture { id: id.clone(), image: Pic::new(img) });
                    }
                }
                Vec::new()
            }
            Command::Open { chat, .. } => vec![Cmd::Open(s(&chat))],
            Command::Older { chat, have, .. } => {
                self.asked.insert(s(&chat), have);
                vec![Cmd::Older { chat: s(&chat), have }]
            }
            Command::ReadTo { chat, msg } => vec![Cmd::ReadTo { chat: s(&chat), id: s_m(&msg) }],
            Command::Typing(c) => vec![Cmd::Typing(s(&c))],
            Command::Send { chat, text, reply } => {
                self.next_pending += 1;
                let id = format!("pending-{}", self.next_pending);
                self.pending.push((id.clone(), s(&chat), text.clone()));
                let echo = self.pending_echo(&s(&chat), &id, &text);
                out.push(Update::Message(echo));
                vec![Cmd::Send { chat: s(&chat), text, reply: reply.map(|r| s_m(&r)) }]
            }
            Command::Edit { chat, msg, text } => vec![Cmd::Msg { chat: s(&chat), id: s_m(&msg), act: MsgAct::Edit(text) }],
            Command::Delete { chat, msgs, scope } => msgs.iter().map(|m| Cmd::Msg { chat: s(&chat), id: s_m(m), act: if scope == Scope::Me { MsgAct::DeleteForMe } else { MsgAct::Revoke } }).collect(),
            Command::Forward { from, msgs, to } => msgs.iter().map(|m| Cmd::Msg { chat: s(&from), id: s_m(m), act: MsgAct::Forward(s(&to)) }).collect(),
            Command::SendFiles { chat, files, caption, .. } => files.into_iter().enumerate().map(|(k, path)| Cmd::SendFile { chat: s(&chat), path, caption: if k == 0 { caption.clone() } else { String::new() }, voice: None }).collect(),
            Command::SendVoice { chat, path, seconds, waveform, .. } => vec![Cmd::SendFile { chat: s(&chat), path, caption: String::new(), voice: Some((seconds, waveform)) }],
            Command::SendSticker { chat, sticker, .. } => vec![Cmd::SendSticker { chat: s(&chat), path: PathBuf::from(sticker) }],
            Command::React { chat, msg, emoji } => vec![Cmd::Msg { chat: s(&chat), id: s_m(&msg), act: MsgAct::React(emoji.unwrap_or_default()) }],
            Command::PinMessage { chat, msg, on } => vec![Cmd::Msg { chat: s(&chat), id: s_m(&msg), act: MsgAct::Pin(on) }],
            Command::ChatAct { chat, act } => vec![Cmd::Chat {
                chat: s(&chat),
                act: match act {
                    ChatAct::Pin(on) => WaChatAct::Pin(on),
                    ChatAct::Mute(on) => WaChatAct::Mute(on),
                    ChatAct::Archive(on) => WaChatAct::Archive(on),
                    ChatAct::Read(on) => WaChatAct::Read(on),
                },
            }],
            Command::Fetch { chat, msg, urgent, why } => {
                let (c, id) = (s(&chat), s_m(&msg));
                // A file kept from before needs no asking.
                if let Some(path) = self.infos.get(&(c.clone(), id.clone())).map(|i| self.file_of(&c, &id, i)).filter(|p| p.exists()) {
                    if why != Why::Preview {
                        self.queued.extend(self.file_update(&c, &id, path));
                        return Vec::new();
                    }
                }
                vec![Cmd::Fetch { chat: c, id, urgent }]
            }
            Command::SaveTo { chat, msg, to } => {
                let (c, id) = (s(&chat), s_m(&msg));
                self.saves.insert(id.clone(), to);
                vec![Cmd::Fetch { chat: c, id, urgent: true }]
            }
            Command::Cancel { chat, msgs } => vec![Cmd::Cancel { chat: s(&chat), ids: msgs.iter().map(s_m).collect() }],
            Command::Avatars(ids) => vec![Cmd::Avatars(ids.iter().map(|i| i.to_string()).collect())],
            Command::StickerPacks => {
                out.push(Update::StickerPacks(vec![StickerPack { id: "mine".into(), title: "Ricevuti".into() }]));
                Vec::new()
            }
            Command::Stickers(_) => {
                let items = sticker_files(&self.dir).into_iter().map(|p| Sticker { id: p.to_string_lossy().into_owned(), emoji: String::new() }).collect();
                out.push(Update::Stickers { pack: "mine".into(), items });
                Vec::new()
            }
            Command::LogOut => vec![Cmd::LogOut],
            Command::Custom { id: "resync", .. } => vec![Cmd::Resync],
            Command::Custom { id: "logout", .. } => vec![Cmd::LogOut],
            Command::Custom { id: "ask-phone", target } => {
                let chat = match target {
                    Some(Target::Chat(c)) | Some(Target::Message(c, _)) => s(&c),
                    None => return Vec::new(),
                };
                if self.phone.is_some() {
                    return Vec::new();
                }
                self.phone = Some((chat.clone(), Instant::now()));
                out.push(Update::TopLine { chat: ChatId::new(&chat), text: Some("Richiesta al telefono: attendo la risposta…".into()), action: None });
                vec![Cmd::Phone(chat)]
            }
            Command::Custom { .. } => Vec::new(),
        }
    }

    /// A file that is on the disk already, as updates.
    fn file_update(&self, chat: &str, id: &str, path: PathBuf) -> Vec<Update> {
        let mut v = Vec::new();
        if let Some(image) = self.show_file(chat, id, &path) {
            v.push(Update::Preview { chat: ChatId::new(chat), msg: MsgId::new(id), image });
        }
        v.push(Update::Transfer { chat: ChatId::new(chat), msg: MsgId::new(id), state: Transfer::Ready(path) });
        v
    }
}

fn s_m(m: &MsgId) -> String {
    m.to_string()
}

impl Engine for WaEngine {
    const SKIN: &'static ChatSkin = &WHATSAPP;

    fn caps(&self) -> &Caps {
        &self.caps
    }

    #[cfg(not(test))]
    fn start(&mut self) -> std::io::Result<()> {
        if self.back.is_none() {
            self.back = Some(::wa::WhatsApp::start(self.dir.clone())?);
        }
        Ok(())
    }

    /// Offline in tests.
    #[cfg(test)]
    fn start(&mut self) -> std::io::Result<()> {
        Ok(())
    }

    fn stop(&mut self) {
        self.back = None;
        self.state = State::Starting;
    }

    fn running(&self) -> bool {
        self.back.is_some()
    }

    fn fds(&self) -> Vec<RawFd> {
        self.back.iter().map(::wa::WhatsApp::fd).collect()
    }

    fn poll(&mut self, out: &mut Vec<Update>) {
        out.append(&mut self.queued);
        let events = self.back.as_ref().map(::wa::WhatsApp::take).unwrap_or_default();
        for e in events {
            self.event(e, out);
        }
        if self.phone.as_ref().is_some_and(|(_, t)| t.elapsed() > PHONE_WAIT) {
            if let Some((chat, _)) = self.phone.take() {
                out.push(Update::TopLine { chat: ChatId::new(&chat), text: Some("il telefono non ha risposto (o non ha altro) · clicca per riprovare".into()), action: Some("ask-phone") });
            }
        }
    }

    fn local(&mut self, out: &mut Vec<Update>) {
        out.append(&mut self.queued);
    }

    fn tick_due(&self) -> Option<Duration> {
        self.phone.as_ref().map(|_| Duration::from_secs(1))
    }

    fn send(&mut self, cmd: Command) {
        let mut ups = Vec::new();
        let cmds = self.commands(cmd, &mut ups);
        self.queued.extend(ups);
        for c in cmds {
            if let Some(b) = &self.back {
                b.send(c);
            }
        }
    }

    fn cache_dir(&self) -> PathBuf {
        self.dir.clone()
    }
}

/// The folders, for the window's tests.
#[cfg(test)]
pub fn folders_for_test() -> Vec<FolderRule> {
    let Update::Folders(f) = WaEngine::folders() else { unreachable!() };
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wa_chat(id: &str, name: &str) -> WaChat {
        WaChat { id: id.into(), name: name.into(), group: id.ends_with("@g.us"), time: 1_764_590_400, last: "ciao".into(), unread: 2, pinned: false, muted: false, archived: false, members: 0 }
    }

    fn wa_msg(id: &str, chat: &str, text: &str, time: i64, mine: bool) -> Msg {
        Msg { id: id.into(), chat: chat.into(), from: if mine { String::new() } else { "39333@s.whatsapp.net".into() }, name: if mine { String::new() } else { "Anna".into() }, text: text.into(), time, mine, media: String::new(), reply: String::new() }
    }

    fn engine() -> WaEngine {
        WaEngine::new(std::env::temp_dir().join("wa-engine-test"))
    }

    #[test]
    fn messages_are_ordered_by_time_and_by_when_they_were_seen_in_a_second() {
        let mut e = engine();
        let a = e.message(&wa_msg("a", "c@s.whatsapp.net", "uno", 100, false));
        let b = e.message(&wa_msg("b", "c@s.whatsapp.net", "due", 100, false));
        let c = e.message(&wa_msg("c", "c@s.whatsapp.net", "tre", 101, false));
        assert!(a.sort < b.sort && b.sort < c.sort);
        assert_eq!(e.message(&wa_msg("a", "c@s.whatsapp.net", "uno", 100, false)).sort, a.sort);
        assert_eq!((a.from.name.as_str(), a.delivery), ("Anna", None));
    }

    #[test]
    fn our_text_shows_at_once_and_is_replaced_by_the_sent_one() {
        let mut e = engine();
        let chat = "c@s.whatsapp.net";
        let mut up = Vec::new();
        let cmds = e.commands(Command::Send { chat: ChatId::new(chat), text: "ciao".into(), reply: None }, &mut up);
        assert!(matches!(&cmds[..], [Cmd::Send { text, .. }] if text == "ciao"));
        let Update::Message(echo) = &up[0] else { panic!() };
        assert_eq!((echo.delivery, echo.body.text.as_str()), (Some(Delivery::Sending), "ciao"));
        let mut out = Vec::new();
        e.event(Event::Message(wa_msg("real", chat, "ciao", 200, true)), &mut out);
        assert!(matches!(&out[0], Update::Deleted { ids, .. } if ids[0] == echo.id));
        assert!(matches!(&out[1], Update::Message(m) if m.delivery == Some(Delivery::Sent)));
        // A failure takes it back and gives the text back.
        e.commands(Command::Send { chat: ChatId::new(chat), text: "no".into(), reply: None }, &mut up);
        out.clear();
        e.event(Event::SendFailed { chat: chat.into(), text: "no".into(), reason: "limite".into() }, &mut out);
        assert!(matches!(&out[..], [Update::Deleted { .. }, Update::SendFailed { .. }]));
    }

    #[test]
    fn a_page_asked_for_is_an_older_one_and_a_short_one_is_the_last() {
        let mut e = engine();
        let chat = "c@s.whatsapp.net";
        let mut out = Vec::new();
        e.event(Event::History { chat: chat.into(), msgs: vec![wa_msg("a", chat, "x", 1, false)], }, &mut out);
        let Update::History { page, .. } = &out[0] else { panic!() };
        assert_eq!((page.how, page.at_start), (PageHow::Latest, true));
        let mut up = Vec::new();
        assert!(matches!(&e.commands(Command::Older { chat: ChatId::new(chat), before: MsgId::new("a"), have: 80 }, &mut up)[..], [Cmd::Older { have: 80, .. }]));
        out.clear();
        e.event(Event::History { chat: chat.into(), msgs: (0..280).map(|i| wa_msg(&format!("m{i}"), chat, "x", i, false)).collect() }, &mut out);
        let Update::History { page, .. } = &out[0] else { panic!() };
        assert_eq!((page.how, page.at_start), (PageHow::Older, false));
    }

    #[test]
    fn the_folders_are_four_local_rules_and_the_health_is_gathered() {
        let mut e = engine();
        let mut out = Vec::new();
        e.event(Event::Chats(vec![wa_chat("1@s.whatsapp.net", "Anna"), wa_chat("2@g.us", "Famiglia")]), &mut out);
        let Update::Folders(f) = &out[0] else { panic!("{out:?}") };
        assert_eq!(f.iter().map(|f| f.title.as_str()).collect::<Vec<_>>(), ["Tutte", "Non lette", "Gruppi", "Archiviate"]);
        let Update::Chats(list) = &out[1] else { panic!() };
        assert_eq!((list[1].kind, list[1].subtitle.as_str(), list[0].subtitle.as_str()), (ChatKind::Group, "gruppo", "1"));
        assert!(f[2].holds(&list[1]) && !f[2].holds(&list[0]) && f[1].holds(&list[0]));
        out.clear();
        e.event(Event::Queue { what: "messaggi".into(), waiting: 3, eta_ms: 4000 }, &mut out);
        e.event(Event::Limit { what: "file".into(), wait_ms: 5000, refused: true }, &mut out);
        let Some(Update::Health(h)) = out.last() else { panic!() };
        assert_eq!((h.queues.len(), h.limit.as_ref().map(|l| l.2)), (1, Some(true)));
    }

    #[test]
    fn reactions_are_counted_per_emoji_and_cleared_when_gone() {
        let mut e = engine();
        let chat = "c@s.whatsapp.net";
        let mut out = Vec::new();
        e.event(Event::Reactions { chat: chat.into(), list: vec![("m1".into(), "x".into(), "👍".into()), ("m1".into(), "me".into(), "👍".into()), ("m1".into(), "y".into(), "🔥".into())] }, &mut out);
        let Update::Reactions { reactions, .. } = &out[0] else { panic!() };
        assert_eq!(reactions.iter().map(|r| (r.emoji.as_str(), r.count, r.mine)).collect::<Vec<_>>(), [("👍", 2, true), ("🔥", 1, false)]);
        out.clear();
        e.event(Event::Reactions { chat: chat.into(), list: Vec::new() }, &mut out);
        assert!(matches!(&out[0], Update::Reactions { reactions, .. } if reactions.is_empty()));
    }

    #[test]
    fn commands_map_to_the_back_ends() {
        let mut e = engine();
        let (c, m) = (ChatId::new("c@s.whatsapp.net"), MsgId::new("m1"));
        let mut up = Vec::new();
        assert!(matches!(&e.commands(Command::Delete { chat: c, msgs: vec![m], scope: Scope::Me }, &mut up)[..], [Cmd::Msg { act: MsgAct::DeleteForMe, .. }]));
        assert!(matches!(&e.commands(Command::Delete { chat: c, msgs: vec![m], scope: Scope::Everyone }, &mut up)[..], [Cmd::Msg { act: MsgAct::Revoke, .. }]));
        assert!(matches!(&e.commands(Command::React { chat: c, msg: m, emoji: None }, &mut up)[..], [Cmd::Msg { act: MsgAct::React(x), .. }] if x.is_empty()));
        assert!(matches!(&e.commands(Command::ReadTo { chat: c, msg: m }, &mut up)[..], [Cmd::ReadTo { id, .. }] if id == "m1"));
        assert!(matches!(&e.commands(Command::Custom { id: "ask-phone", target: Some(Target::Chat(c)) }, &mut up)[..], [Cmd::Phone(_)]));
        assert!(matches!(&up[..], [Update::TopLine { action: None, .. }]));
        assert!(e.commands(Command::Custom { id: "ask-phone", target: Some(Target::Chat(c)) }, &mut up).is_empty());
        assert!(matches!(&e.commands(Command::ChatAct { chat: c, act: ChatAct::Read(false) }, &mut up)[..], [Cmd::Chat { act: WaChatAct::Read(false), .. }]));
    }

    #[test]
    fn a_logged_out_session_is_a_screen_that_asks_for_enter() {
        let mut e = engine();
        let mut out = Vec::new();
        e.event(Event::LoggedOut, &mut out);
        assert!(matches!(&out[0], Update::Session(Session::Screen { restart: true, .. })));
        out.clear();
        e.event(Event::Offline, &mut out);
        e.event(Event::Chats(vec![wa_chat("1@s.whatsapp.net", "Anna")]), &mut out);
        assert!(!out.iter().any(|u| matches!(u, Update::Session(Session::Ready { .. }))));
    }
}
