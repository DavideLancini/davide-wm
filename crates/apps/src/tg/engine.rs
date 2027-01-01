//! tg as a chatkit engine: `::tg`'s events become `Update`s, the window's
//! `Command`s become `::tg::Cmd`s. Ids are the peer's Bot API dialog id and the
//! message number, as decimal strings.

use std::collections::HashMap;
use std::os::fd::RawFd;

use ::tg::{ChatId as Peer, Cmd, Event, Pack};

use crate::chatkit::engine::*;
use crate::chatkit::model::*;
use crate::chatkit::skin::{ChatSkin, TELEGRAM};

/// Unread messages from this many on are looked for where they are, not in the latest page.
const FAR_UNREAD: i32 = 45;

/// What the adapter needs to remember of a chat.
#[derive(Clone, Copy, Default)]
struct Known {
    unread: i32,
    read_inbox: i32,
    read_outbox: i32,
    secret: bool,
    channel: bool,
    /// A person (not a bot): a secret chat can be asked for.
    person: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Login {
    None,
    ApiId,
    ApiHash(i32),
    Phone,
    Code,
    Password,
}

pub struct TgEngine {
    back: Option<::tg::Tg>,
    caps: Caps,
    known: HashMap<Peer, Known>,
    names: HashMap<Peer, String>,
    custom: Vec<FolderRule>,
    packs: HashMap<String, Pack>,
    login: Login,
    queued: Vec<Update>,
}

pub fn chat_id(c: Peer) -> ChatId {
    ChatId::from(c.bot_api_dialog_id_unchecked().to_string())
}

pub fn peer(c: &ChatId) -> Option<Peer> {
    c.as_str().parse().ok().and_then(Peer::from_bot_api_dialog_id)
}

fn person(c: Peer) -> PersonId {
    PersonId::from(c.bot_api_dialog_id_unchecked().to_string())
}

fn msg_id(id: i32) -> MsgId {
    MsgId::from(id.to_string())
}

fn num(id: &MsgId) -> i32 {
    id.as_str().parse().unwrap_or(0)
}

fn pack_key(p: Pack) -> String {
    match p {
        Pack::Recent => "recent".into(),
        Pack::Faved => "faved".into(),
        Pack::Set { id, access_hash } => format!("set:{id}:{access_hash}"),
    }
}

fn presence(s: ::tg::Status) -> Presence {
    match s {
        ::tg::Status::Unknown => Presence::Unknown,
        ::tg::Status::Online => Presence::Online,
        ::tg::Status::Seen(t) => Presence::Seen(t),
        ::tg::Status::Recently => Presence::Recently,
        ::tg::Status::LastWeek => Presence::LastWeek,
        ::tg::Status::LastMonth => Presence::LastMonth,
    }
}

fn doing(d: ::tg::Doing) -> Doing {
    match d {
        ::tg::Doing::Typing => Doing::Typing,
        ::tg::Doing::Recording => Doing::Recording,
        ::tg::Doing::Sending => Doing::Sending,
        ::tg::Doing::Stopped => Doing::Stopped,
    }
}

fn style(s: ::tg::Style) -> Style {
    match s {
        ::tg::Style::Bold => Style::Bold,
        ::tg::Style::Italic => Style::Italic,
        ::tg::Style::Underline => Style::Underline,
        ::tg::Style::Strike => Style::Strike,
        ::tg::Style::Code => Style::Code,
        ::tg::Style::Link => Style::Link,
        ::tg::Style::Spoiler => Style::Spoiler,
        ::tg::Style::Quote => Style::Quote,
    }
}

fn pic(p: ::tg::Picture) -> Pic {
    Pic::new(files::png::Image::new(p.width, p.height, p.rgba))
}

fn attachment(m: &::tg::Msg) -> Option<Attachment> {
    let label = m.media.clone()?;
    let mut a = if let Some(au) = &m.audio {
        let mut a = Attachment::new(if au.voice { Kind::Voice } else { Kind::Audio });
        // Telegram's waveform is 0 to 31 a sample.
        (a.seconds, a.title, a.waveform) = (au.seconds, au.title.clone(), au.waveform.iter().map(|w| (*w as u32 * 100 / 31).min(100) as u8).collect());
        a
    } else if m.sticker {
        Attachment::new(Kind::Sticker)
    } else if let Some((secs, gif)) = m.video {
        let mut a = Attachment::new(if gif { Kind::Gif } else { Kind::Video });
        a.seconds = secs;
        a
    } else if m.picture.is_some() && (m.file_name.is_none() || label == "foto") {
        Attachment::new(Kind::Image)
    } else if m.file {
        Attachment::new(Kind::File)
    } else {
        Attachment::new(Kind::Other(label.clone()))
    };
    a.label = label;
    a.name = m.file_name.clone().unwrap_or_default();
    a.dims = m.picture.map(|(w, h)| (w.max(0) as u32, h.max(0) as u32));
    Some(a)
}

/// One message as the window draws it. `known` says how far the other side read.
fn message(m: &::tg::Msg, known: Known) -> Message {
    let mut out = Message::new(chat_id(m.chat), msg_id(m.id), m.id as i64, m.date, &m.text);
    out.from = Sender { id: m.sender_id.map(person), name: m.sender.clone(), mine: m.out };
    out.body.spans = m.spans.iter().map(|s| Span { start: s.start, end: s.end, style: style(s.style) }).collect();
    out.body.links = m.links.iter().map(|a| Anchor { start: a.start, end: a.end, url: a.url.clone() }).collect();
    out.attach = attachment(m);
    out.reply = m.reply_to.map(|r| Reply { id: Some(msg_id(r)), who: String::new(), text: String::new() });
    out.forwarded = m.forwarded.clone();
    out.edited = m.edited;
    out.reactions = m.reactions.iter().map(|r| Reaction { emoji: r.emoji.clone(), count: r.count.max(0) as u32, mine: r.mine }).collect();
    out.delivery = (m.out && !known.channel).then_some(if m.id <= known.read_outbox { Delivery::Read } else { Delivery::Sent });
    out.service = m.service;
    out
}

fn chat(c: &::tg::Chat) -> Chat {
    let kind = match c.kind {
        ::tg::Kind::Group => ChatKind::Group,
        ::tg::Kind::Channel => ChatKind::Channel,
        ::tg::Kind::User if c.bot => ChatKind::Bot,
        ::tg::Kind::User => ChatKind::Private,
    };
    let known = Known { channel: c.kind == ::tg::Kind::Channel, ..Known::default() };
    Chat {
        id: chat_id(c.id),
        title: c.name.clone(),
        kind,
        unread: c.unread.max(0) as u32,
        pinned: c.pinned,
        muted: c.muted,
        archived: c.archived,
        secret: c.secret,
        contact: c.contact,
        presence: presence(c.status),
        subtitle: String::new(),
        members: 0,
        read_upto: (c.read_inbox > 0).then_some(c.read_inbox as i64),
        last: c.last.as_ref().map(|m| Preview { text: m.preview(), time: m.date, sort: m.id as i64, mine: m.out, sender: m.sender.clone(), service: m.service }),
        can_write: !known.channel,
    }
}

fn folder(f: &::tg::Folder) -> FolderRule {
    FolderRule {
        id: f.id.to_string(),
        title: f.title.clone(),
        contacts: f.contacts,
        non_contacts: f.non_contacts,
        groups: f.groups,
        channels: f.broadcasts,
        bots: f.bots,
        exclude_muted: f.exclude_muted,
        exclude_read: f.exclude_read,
        exclude_archived: f.exclude_archived,
        only_archived: false,
        hide_when_empty: false,
        pinned: f.pinned.iter().map(|c| chat_id(*c)).collect(),
        include: f.include.iter().map(|c| chat_id(*c)).collect(),
        exclude: f.exclude.iter().map(|c| chat_id(*c)).collect(),
    }
}

/// A number with a space between its thousands: "12 345".
fn thousands(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut s = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            s.push(' ');
        }
        s.push(d);
    }
    if n < 0 { format!("-{s}") } else { s }
}

pub fn caps() -> Caps {
    Caps {
        edit: true,
        delete_everyone: true,
        delete_any: true,
        forward: true,
        reactions: Some(Vec::new()),
        reactions_asked: true,
        pin_message: true,
        search: SearchKind::Server,
        stickers: StickerKind::Store,
        voice: true,
        attach: true,
        mark_unread: true,
        archive: true,
        typing_out: true,
        avatars: AvatarKind::Lazy,
        previews_fetched: true,
        folders: true,
        maintenance: vec![('l', "logout")],
        pages: vec![PageDef { id: "stars", title: "Stelle di Telegram", short: "Stelle", icon: '\u{f005}' }],
        ..Caps::default()
    }
}

impl TgEngine {
    pub fn new() -> TgEngine {
        TgEngine { back: None, caps: caps(), known: HashMap::new(), names: HashMap::new(), custom: Vec::new(), packs: HashMap::new(), login: Login::None, queued: Vec::new() }
    }

    fn folders(&self) -> Update {
        let mut all = vec![FolderRule::all("Tutte")];
        all.extend(self.custom.iter().cloned());
        all.push(FolderRule { id: "archive".into(), title: "Archivio".into(), only_archived: true, hide_when_empty: true, ..FolderRule::default() });
        Update::Folders(all)
    }

    fn step(&mut self, login: Login, out: &mut Vec<Update>) {
        self.login = login.clone();
        let (prompt, hint, secret) = match login {
            Login::None => return,
            Login::ApiId => ("api_id dell'app", "da my.telegram.org → API development tools, una volta sola".to_string(), false),
            Login::ApiHash(_) => ("api_hash dell'app", "Esc per tornare all'api_id".into(), false),
            Login::Phone => ("Numero di telefono", "con il prefisso, es. +39 333 1234567".into(), false),
            Login::Code => ("Codice di accesso", "arrivato su Telegram (o per SMS); Esc per cambiare numero".into(), false),
            Login::Password => ("Password della verifica in due passaggi", "Esc per cambiare numero".into(), true),
        };
        out.push(Update::Session(Session::Login(LoginStep { prompt: prompt.into(), hint, secret })));
    }

    /// One back end event as updates.
    pub fn event(&mut self, e: Event, out: &mut Vec<Update>) {
        match e {
            Event::NeedApi => self.step(Login::ApiId, out),
            Event::Connecting => out.push(Update::Session(Session::Starting)),
            Event::NeedPhone => self.step(Login::Phone, out),
            Event::NeedCode => self.step(Login::Code, out),
            Event::NeedPassword { hint } => {
                self.step(Login::Password, out);
                if let (Some(h), Some(Update::Session(Session::Login(s)))) = (hint, out.last_mut()) {
                    s.hint = format!("suggerimento: {h}; {}", s.hint);
                }
            }
            Event::Ready { name } => {
                self.login = Login::None;
                out.push(Update::Session(Session::Ready { name }));
            }
            Event::Error(e) => out.push(Update::Error(e)),
            Event::Chats(list) => {
                for c in &list {
                    let old = self.known.get(&c.id).copied().unwrap_or_default();
                    self.known.insert(c.id, Known { unread: c.unread, read_inbox: c.read_inbox, read_outbox: c.read_outbox.max(old.read_outbox), secret: c.secret, channel: c.kind == ::tg::Kind::Channel, person: c.kind == ::tg::Kind::User && !c.bot });
                    self.names.insert(c.id, c.name.clone());
                }
                out.push(Update::Chats(list.iter().map(chat).collect()));
                out.push(self.folders());
            }
            Event::Folders(list) => {
                self.custom = list.iter().map(folder).collect();
                out.push(self.folders());
            }
            Event::History { chat, messages, older } => {
                let k = self.known.get(&chat).copied().unwrap_or_default();
                let page = Paging { how: if older { PageHow::Older } else { PageHow::Latest }, at_end: true, at_start: if older { messages.is_empty() } else { messages.len() < 50 } };
                out.push(Update::History { chat: chat_id(chat), msgs: messages.iter().map(|m| message(m, k)).collect(), page });
            }
            Event::Around { chat, messages, at_end } => {
                let k = self.known.get(&chat).copied().unwrap_or_default();
                out.push(Update::History { chat: chat_id(chat), msgs: messages.iter().map(|m| message(m, k)).collect(), page: Paging { how: PageHow::Around, at_end, at_start: false } });
            }
            Event::Newer { chat, messages, at_end } => {
                let k = self.known.get(&chat).copied().unwrap_or_default();
                out.push(Update::History { chat: chat_id(chat), msgs: messages.iter().map(|m| message(m, k)).collect(), page: Paging { how: PageHow::Newer, at_end, at_start: false } });
            }
            Event::Message(m) => {
                let k = self.known.get(&m.chat).copied().unwrap_or_default();
                out.push(Update::Message(message(&m, k)));
            }
            Event::Deleted { chat, ids } => out.push(Update::Deleted { chat: chat.map(chat_id), ids: ids.into_iter().map(msg_id).collect() }),
            Event::Unread { chat, count } => {
                self.known.entry(chat).or_default().unread = count;
                out.push(Update::Unread { chat: chat_id(chat), count: count.max(0) as u32 });
            }
            Event::Found { chat, query, messages } => {
                let k = self.known.get(&chat).copied().unwrap_or_default();
                out.push(Update::Found { chat: chat_id(chat), query, msgs: messages.iter().map(|m| message(m, k)).collect() });
            }
            Event::Picture { chat, id, picture } => out.push(Update::Preview { chat: chat_id(chat), msg: msg_id(id), image: pic(picture) }),
            Event::Webp { chat, id, data } => {
                if let Some(img) = crate::webp::decode(&data, 192) {
                    out.push(Update::Preview { chat: chat_id(chat), msg: msg_id(id), image: Pic::new(img) });
                }
            }
            Event::StickerSets(sets) => {
                let mut packs = Vec::new();
                let sets = [(Pack::Recent, "Recenti".to_string()), (Pack::Faved, "Preferiti".to_string())].into_iter().chain(sets);
                for (p, title) in sets {
                    let id = pack_key(p);
                    self.packs.insert(id.clone(), p);
                    packs.push(StickerPack { id, title });
                }
                out.push(Update::StickerPacks(packs));
            }
            Event::Stickers { pack, stickers } => out.push(Update::Stickers { pack: pack_key(pack), items: stickers.into_iter().map(|s| Sticker { id: s.id.to_string(), emoji: s.emoji }).collect() }),
            Event::StickerWebp { id, data } => {
                if let Some(img) = crate::webp::decode(&data, 128) {
                    out.push(Update::StickerPicture { id: id.to_string(), image: Pic::new(img) });
                }
            }
            Event::Note(t) => out.push(Update::Note(t)),
            Event::Typing { chat, who, doing: d } => out.push(Update::Typing { chat: chat_id(chat), who: who.map(person), doing: doing(d) }),
            Event::Reactions { chat, id, reactions } => out.push(Update::Reactions { chat: chat_id(chat), msg: msg_id(id), reactions: reactions.iter().map(|r| Reaction { emoji: r.emoji.clone(), count: r.count.max(0) as u32, mine: r.mine }).collect() }),
            Event::Pinned { chat, msg } => {
                let k = self.known.get(&chat).copied().unwrap_or_default();
                out.push(Update::Pinned { chat: chat_id(chat), msg: msg.as_ref().map(|m| message(m, k)) });
            }
            Event::Stars { balance, history } => {
                let rows = history
                    .iter()
                    .map(|t| PageRow {
                        time: t.date,
                        what: if t.refund { format!("{} (rimborso)", t.what) } else if t.pending { format!("{} (in corso)", t.what) } else { t.what.clone() },
                        amount: format!("{}{}", if t.amount > 0 { "+" } else { "" }, thousands(t.amount)),
                        positive: t.amount > 0,
                    })
                    .collect();
                out.push(Update::Page { id: "stars".into(), page: Page { title: "Stelle di Telegram".into(), figure: thousands(balance), rows } });
            }
            Event::ReactionList(list) => out.push(Update::Reactable(list)),
            Event::Status { chat, status } => out.push(Update::Presence { chat: chat_id(chat), presence: presence(status) }),
            Event::ReadOutbox { chat, max_id } => {
                let k = self.known.entry(chat).or_default();
                k.read_outbox = k.read_outbox.max(max_id);
                out.push(Update::OutboxRead { chat: chat_id(chat), upto: max_id as i64 });
            }
            Event::Avatar { chat, picture } => out.push(Update::Avatar { id: person(chat), image: pic(picture) }),
            Event::Downloaded { chat, id, path } => out.push(Update::Transfer { chat: chat_id(chat), msg: msg_id(id), state: Transfer::Ready(path) }),
        }
    }

    /// One command as back end commands.
    pub fn commands(&mut self, cmd: Command) -> Vec<Cmd> {
        let p = |c: &ChatId| peer(c);
        let reply = |r: &Option<MsgId>| r.as_ref().map(num);
        let one = |c: Option<Cmd>| c.into_iter().collect::<Vec<_>>();
        match cmd {
            Command::Chats => vec![Cmd::Chats],
            Command::Folders => vec![Cmd::Folders],
            Command::Open { chat, at } => {
                let Some(id) = p(&chat) else { return Vec::new() };
                let k = self.known.get(&id).copied().unwrap_or_default();
                vec![if at == At::FirstUnread && k.unread >= FAR_UNREAD && k.read_inbox > 0 && !k.secret { Cmd::OpenAt { chat: id, after: k.read_inbox } } else { Cmd::Open(id) }]
            }
            Command::Older { chat, before, .. } => one(p(&chat).map(|chat| Cmd::Older { chat, before: num(&before) })),
            Command::Newer { chat, after } => one(p(&chat).map(|chat| Cmd::Newer { chat, after: num(&after) })),
            Command::ReadTo { chat, msg } => one(p(&chat).map(|chat| Cmd::ReadUpTo { chat, max_id: num(&msg) })),
            Command::Typing(c) => one(p(&c).map(Cmd::Typing)),
            Command::Send { chat, text, reply: r } => one(p(&chat).map(|chat| Cmd::Send { chat, text, reply_to: reply(&r) })),
            Command::Edit { chat, msg, text } => one(p(&chat).map(|chat| Cmd::Edit { chat, id: num(&msg), text })),
            Command::Delete { chat, msgs, .. } => one(p(&chat).map(|chat| Cmd::Delete { chat, ids: msgs.iter().map(num).collect() })),
            Command::Forward { from, msgs, to } => one(p(&from).zip(p(&to)).map(|(from, to)| Cmd::Forward { from, ids: msgs.iter().map(num).collect(), to })),
            Command::SendFiles { chat, files, caption, reply: r } => one(p(&chat).map(|chat| Cmd::SendFiles { chat, files, caption, reply_to: reply(&r) })),
            Command::SendVoice { chat, path, seconds, waveform, reply: r } => one(p(&chat).map(|chat| Cmd::SendVoice { chat, path, seconds, waveform, reply_to: reply(&r) })),
            Command::SendSticker { chat, sticker, reply: r } => one(p(&chat).zip(sticker.parse().ok()).map(|(chat, id)| Cmd::SendSticker { chat, id, reply_to: reply(&r) })),
            Command::React { chat, msg, emoji } => one(p(&chat).map(|chat| Cmd::React { chat, id: num(&msg), emoji })),
            Command::PinMessage { chat, msg, on } => one(p(&chat).map(|chat| Cmd::PinMessage { chat, id: num(&msg), on })),
            Command::Pinned(c) => one(p(&c).map(Cmd::Pinned)),
            Command::ChatAct { chat, act } => one(p(&chat).map(|chat| match act {
                ChatAct::Pin(on) => Cmd::Pin { chat, on },
                ChatAct::Mute(on) => Cmd::Mute { chat, on },
                ChatAct::Archive(on) => Cmd::Archive { chat, on },
                ChatAct::Read(true) => Cmd::Read(chat),
                ChatAct::Read(false) => Cmd::MarkUnread(chat),
            })),
            Command::Fetch { chat, msg, why, .. } => one(p(&chat).map(|chat| if why == Why::Preview { Cmd::Picture { chat, id: num(&msg) } } else { Cmd::Download { chat, id: num(&msg) } })),
            Command::SaveTo { chat, msg, to } => one(p(&chat).map(|chat| Cmd::Save { chat, id: num(&msg), to })),
            Command::Cancel { .. } => Vec::new(),
            Command::Search { chat, query } => one(p(&chat).map(|chat| Cmd::Search { chat, query })),
            Command::Avatars(ids) => ids.iter().filter_map(|i| i.as_str().parse().ok().and_then(Peer::from_bot_api_dialog_id)).map(Cmd::Avatar).collect(),
            Command::StickerPacks => vec![Cmd::StickerSets],
            Command::Stickers(pack) => one(self.packs.get(&pack).map(|p| Cmd::Stickers(*p))),
            Command::StickerPicture(id) => one(id.parse().ok().map(Cmd::StickerPicture)),
            Command::Reactions => vec![Cmd::ReactionList],
            Command::Page(_) => vec![Cmd::Stars],
            Command::LogOut => vec![Cmd::LogOut],
            Command::Custom { id: "logout", .. } => vec![Cmd::LogOut],
            Command::Custom { id: "secret-start", target: Some(Target::Chat(c)) } => one(p(&c).map(|user| Cmd::SecretStart { user, name: self.names.get(&user).cloned().unwrap_or_default() })),
            Command::Custom { id: "secret-close", target: Some(Target::Chat(c)) } => one(p(&c).map(Cmd::SecretClose)),
            Command::Custom { id: "login-back", .. } => match self.login {
                Login::ApiHash(_) => {
                    let mut up = Vec::new();
                    self.step(Login::ApiId, &mut up);
                    self.queued.extend(up);
                    Vec::new()
                }
                Login::Code | Login::Password => vec![Cmd::Restart],
                _ => Vec::new(),
            },
            Command::Custom { .. } => Vec::new(),
        }
    }
}

impl Default for TgEngine {
    fn default() -> TgEngine {
        TgEngine::new()
    }
}

impl Engine for TgEngine {
    const SKIN: &'static ChatSkin = &TELEGRAM;

    fn caps(&self) -> &Caps {
        &self.caps
    }

    #[cfg(not(test))]
    fn start(&mut self) -> std::io::Result<()> {
        if self.back.is_none() {
            self.back = Some(::tg::Tg::start(::tg::dir())?);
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
    }

    fn running(&self) -> bool {
        self.back.is_some()
    }

    fn fds(&self) -> Vec<RawFd> {
        self.back.iter().map(::tg::Tg::fd).collect()
    }

    fn poll(&mut self, out: &mut Vec<Update>) {
        out.append(&mut self.queued);
        let events = self.back.as_ref().map(::tg::Tg::take).unwrap_or_default();
        for e in events {
            self.event(e, out);
        }
    }

    fn send(&mut self, cmd: Command) {
        for c in self.commands(cmd) {
            if let Some(b) = &self.back {
                b.send(c);
            }
        }
    }

    fn local(&mut self, out: &mut Vec<Update>) {
        out.append(&mut self.queued);
    }

    fn cache_dir(&self) -> std::path::PathBuf {
        ::tg::cache()
    }

    fn login_submit(&mut self, _step: &LoginStep, text: &str) -> Result<(), String> {
        let raw = text;
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        let cmd = match self.login {
            Login::ApiId => {
                let id = text.parse().map_err(|_| "l'api_id è un numero".to_string())?;
                let mut up = Vec::new();
                self.step(Login::ApiHash(id), &mut up);
                self.queued.extend(up);
                return Ok(());
            }
            Login::ApiHash(id) => {
                if text.len() != 32 || !text.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err("l'api_hash ha 32 cifre esadecimali".into());
                }
                Cmd::Api { id, hash: text.to_string() }
            }
            Login::Phone => {
                let phone: String = text.chars().filter(|c| !c.is_whitespace() && *c != '-').collect();
                if !phone.starts_with('+') || phone.len() < 6 || !phone[1..].chars().all(|c| c.is_ascii_digit()) {
                    return Err("il numero va scritto con il prefisso, es. +39…".into());
                }
                Cmd::Phone(phone)
            }
            Login::Code => Cmd::Code(text.chars().filter(char::is_ascii_digit).collect()),
            // Spaces may be part of a password: not trimmed.
            Login::Password => Cmd::Password(raw.to_string()),
            Login::None => return Ok(()),
        };
        if let Some(b) = &self.back {
            b.send(cmd);
        }
        Ok(())
    }

    fn extra_acts(&self, target: &Target) -> Vec<ExtraAct> {
        let Target::Chat(c) = target else { return Vec::new() };
        let Some(id) = peer(c) else { return Vec::new() };
        let k = self.known.get(&id).copied().unwrap_or_default();
        if k.secret {
            vec![ExtraAct { id: "secret-close", label: "Chiudi la chat segreta".into() }]
        } else if k.person {
            vec![ExtraAct { id: "secret-start", label: "Avvia una chat segreta".into() }]
        } else {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tg::tests::{chat as tg_chat, msg as tg_msg};

    fn peer_of(n: i64) -> Peer {
        Peer::from_bot_api_dialog_id(n).unwrap()
    }

    #[test]
    fn numbers_get_a_space_between_thousands() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1250), "1 250");
        assert_eq!(thousands(-1_234_567), "-1 234 567");
    }

    #[test]
    fn ids_round_trip_through_strings() {
        let c = peer_of(-100123456);
        assert_eq!(peer(&chat_id(c)), Some(c));
        assert_eq!(chat_id(peer_of(42)), ChatId::new("42"));
    }

    #[test]
    fn a_message_keeps_its_text_sender_order_and_read_state() {
        let mut m = tg_msg(peer_of(5), 17, true, "ciao");
        m.sender = "Davide".into();
        m.reply_to = Some(9);
        m.edited = true;
        m.media = Some("foto".into());
        m.picture = Some((400, 300));
        let k = Known { read_outbox: 17, ..Known::default() };
        let out = message(&m, k);
        assert_eq!((out.id, out.sort, out.body.text.as_str(), out.edited), (MsgId::new("17"), 17, "ciao", true));
        assert_eq!(out.delivery, Some(Delivery::Read));
        assert_eq!(out.reply.as_ref().and_then(|r| r.id), Some(MsgId::from("9")));
        let a = out.attach.unwrap();
        assert_eq!((a.kind.clone(), a.label(), a.dims), (Kind::Image, "foto".to_string(), Some((400, 300))));
        assert_eq!(message(&m, Known::default()).delivery, Some(Delivery::Sent));
        let theirs = tg_msg(peer_of(5), 18, false, "x");
        assert_eq!(message(&theirs, k).delivery, None);
        assert_eq!(message(&m, Known { channel: true, ..Known::default() }).delivery, None);
    }

    #[test]
    fn audio_and_video_become_attachments_with_a_scaled_waveform() {
        let mut m = tg_msg(peer_of(5), 1, false, "");
        m.media = Some("messaggio vocale".into());
        m.audio = Some(::tg::Audio { voice: true, seconds: 12, title: String::new(), waveform: vec![0, 31, 15] });
        let a = message(&m, Known::default()).attach.unwrap();
        assert_eq!((a.kind, a.seconds, a.waveform), (Kind::Voice, 12, vec![0, 100, 48]));
        let mut v = tg_msg(peer_of(5), 2, false, "");
        v.media = Some("video".into());
        v.video = Some((7, true));
        v.picture = Some((320, 240));
        assert_eq!(message(&v, Known::default()).attach.unwrap().kind, Kind::Gif);
        let mut s = tg_msg(peer_of(5), 3, false, "");
        (s.media, s.sticker, s.picture) = (Some("sticker 😀".into()), true, Some((512, 512)));
        assert_eq!(message(&s, Known::default()).attach.unwrap().kind, Kind::Sticker);
        let mut f = tg_msg(peer_of(5), 4, false, "");
        (f.media, f.file, f.file_name) = (Some("a.pdf".into()), true, Some("a.pdf".into()));
        let a = message(&f, Known::default()).attach.unwrap();
        assert_eq!((a.kind, a.name.as_str()), (Kind::File, "a.pdf"));
    }

    #[test]
    fn the_preview_of_a_chat_is_the_one_tg_gave() {
        let mut c = tg_chat(7, "Anna", 3);
        c.last = Some(tg_msg(peer_of(7), 2, false, "a presto"));
        let out = chat(&c);
        assert_eq!((out.title.as_str(), out.unread, out.last.unwrap().text.as_str()), ("Anna", 3, "a presto"));
    }

    #[test]
    fn folders_come_as_rules_with_all_first_and_the_archive_last() {
        let mut e = TgEngine::new();
        let mut out = Vec::new();
        e.event(Event::Folders(vec![::tg::Folder { id: 4, title: "Lavoro".into(), groups: true, ..::tg::Folder::default() }]), &mut out);
        let Update::Folders(f) = &out[0] else { panic!("{out:?}") };
        assert_eq!(f.iter().map(|f| f.title.as_str()).collect::<Vec<_>>(), ["Tutte", "Lavoro", "Archivio"]);
        assert!(f[2].only_archived && f[2].hide_when_empty && f[1].groups);
    }

    #[test]
    fn opening_far_from_the_newest_unread_asks_where_they_are() {
        let mut e = TgEngine::new();
        let mut c = tg_chat(7, "Anna", 60);
        c.read_inbox = 100;
        let mut out = Vec::new();
        e.event(Event::Chats(vec![c]), &mut out);
        let id = chat_id(peer_of(7));
        assert_eq!(e.commands(Command::Open { chat: id, at: At::FirstUnread }), vec![Cmd::OpenAt { chat: peer_of(7), after: 100 }]);
        assert_eq!(e.commands(Command::Open { chat: id, at: At::Latest }), vec![Cmd::Open(peer_of(7))]);
        let near = tg_chat(8, "Bruno", 3);
        e.event(Event::Chats(vec![near]), &mut out);
        assert_eq!(e.commands(Command::Open { chat: chat_id(peer_of(8)), at: At::FirstUnread }), vec![Cmd::Open(peer_of(8))]);
    }

    #[test]
    fn commands_map_to_the_back_ends_and_read_marks_move_outbox_ticks() {
        let mut e = TgEngine::new();
        let c = chat_id(peer_of(5));
        assert_eq!(e.commands(Command::Send { chat: c, text: "hi".into(), reply: Some("9".into()) }), vec![Cmd::Send { chat: peer_of(5), text: "hi".into(), reply_to: Some(9) }]);
        assert_eq!(e.commands(Command::Fetch { chat: c, msg: "3".into(), why: Why::Preview, urgent: false }), vec![Cmd::Picture { chat: peer_of(5), id: 3 }]);
        assert_eq!(e.commands(Command::Fetch { chat: c, msg: "3".into(), why: Why::Open, urgent: true }), vec![Cmd::Download { chat: peer_of(5), id: 3 }]);
        assert_eq!(e.commands(Command::ChatAct { chat: c, act: ChatAct::Read(false) }), vec![Cmd::MarkUnread(peer_of(5))]);
        assert_eq!(e.commands(Command::ReadTo { chat: c, msg: "12".into() }), vec![Cmd::ReadUpTo { chat: peer_of(5), max_id: 12 }]);
        let mut out = Vec::new();
        e.event(Event::ReadOutbox { chat: peer_of(5), max_id: 20 }, &mut out);
        assert_eq!(out, vec![Update::OutboxRead { chat: c, upto: 20 }]);
        e.event(Event::Message(tg_msg(peer_of(5), 15, true, "x")), &mut out);
        let Some(Update::Message(m)) = out.last() else { panic!() };
        assert_eq!(m.delivery, Some(Delivery::Read));
    }

    #[test]
    fn the_login_walks_api_phone_code_and_checks_what_it_can() {
        let mut e = TgEngine::new();
        let mut out = Vec::new();
        e.event(Event::NeedApi, &mut out);
        let Update::Session(Session::Login(step)) = out.remove(0) else { panic!() };
        assert_eq!(e.login_submit(&step, "abc"), Err("l'api_id è un numero".into()));
        assert_eq!(e.login_submit(&step, "123"), Ok(()));
        e.poll(&mut out);
        assert!(matches!(&out[0], Update::Session(Session::Login(s)) if s.prompt.starts_with("api_hash")));
        assert_eq!(e.login, Login::ApiHash(123));
        assert!(e.login_submit(&step, "zz").is_err());
        e.commands(Command::Custom { id: "login-back", target: None });
        assert_eq!(e.login, Login::ApiId);
        e.event(Event::NeedPhone, &mut out);
        assert!(e.login_submit(&step, "333 123").is_err());
    }

    #[test]
    fn a_person_can_be_asked_for_a_secret_chat_and_a_secret_one_closed() {
        let mut e = TgEngine::new();
        let mut out = Vec::new();
        let mut secret = tg_chat(9, "Bruno", 0);
        secret.secret = true;
        e.event(Event::Chats(vec![tg_chat(7, "Anna", 0), secret]), &mut out);
        assert_eq!(e.extra_acts(&Target::Chat(chat_id(peer_of(7)))).iter().map(|a| a.id).collect::<Vec<_>>(), ["secret-start"]);
        assert_eq!(e.extra_acts(&Target::Chat(chat_id(peer_of(9)))).iter().map(|a| a.id).collect::<Vec<_>>(), ["secret-close"]);
        assert_eq!(e.commands(Command::Custom { id: "secret-start", target: Some(Target::Chat(chat_id(peer_of(7)))) }), vec![Cmd::SecretStart { user: peer_of(7), name: "Anna".into() }]);
    }

    #[test]
    fn older_history_ends_when_a_page_comes_empty() {
        let mut e = TgEngine::new();
        let mut out = Vec::new();
        e.event(Event::History { chat: peer_of(5), messages: Vec::new(), older: true }, &mut out);
        let Update::History { page, .. } = &out[0] else { panic!() };
        assert_eq!((page.how, page.at_start), (PageHow::Older, true));
    }
}
