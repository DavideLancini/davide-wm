//! Chats and messages as the window sees them: plain data, built from
//! grammers' types on the back end's thread.

use grammers_client::media::{Media, PhotoSize};
use grammers_client::message::Message;
use grammers_client::peer::{Dialog, Peer};
use grammers_client::tl;

pub use grammers_client::session::types::PeerId as ChatId;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    User,
    Group,
    Channel,
}

/// When a user was last on Telegram, as they let it be known.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Unknown,
    Online,
    /// At this Unix time.
    Seen(i64),
    Recently,
    LastWeek,
    LastMonth,
}

pub fn status(s: &tl::enums::UserStatus) -> Status {
    use tl::enums::UserStatus as S;
    match s {
        S::Online(_) => Status::Online,
        S::Offline(o) => Status::Seen(o.was_online as i64),
        S::Recently(_) => Status::Recently,
        S::LastWeek(_) => Status::LastWeek,
        S::LastMonth(_) => Status::LastMonth,
        S::Empty => Status::Unknown,
    }
}

/// What someone is doing in a chat, as it is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Doing {
    Typing,
    Recording,
    Sending,
    /// They stopped.
    Stopped,
}

pub fn doing(a: &tl::enums::SendMessageAction) -> Option<Doing> {
    use tl::enums::SendMessageAction as A;
    match a {
        A::SendMessageTypingAction => Some(Doing::Typing),
        A::SendMessageCancelAction => Some(Doing::Stopped),
        A::SendMessageRecordAudioAction | A::SendMessageRecordVideoAction | A::SendMessageRecordRoundAction => Some(Doing::Recording),
        A::SendMessageUploadAudioAction(_) | A::SendMessageUploadVideoAction(_) | A::SendMessageUploadPhotoAction(_) | A::SendMessageUploadDocumentAction(_) | A::SendMessageUploadRoundAction(_) => Some(Doing::Sending),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub id: ChatId,
    pub name: String,
    pub kind: Kind,
    pub unread: i32,
    pub pinned: bool,
    pub muted: bool,
    /// In the archive.
    pub archived: bool,
    /// A user in the contacts (or the account itself).
    pub contact: bool,
    pub bot: bool,
    /// For a user, when they were last on.
    pub status: Status,
    /// Our messages up to this id were read by the other side.
    pub read_outbox: i32,
    /// The incoming messages up to this id are read (by us, anywhere).
    pub read_inbox: i32,
    /// An end-to-end encrypted chat with a person.
    pub secret: bool,
    pub last: Option<Msg>,
}

/// A chat folder, as set up in the official apps: the chats it holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Folder {
    pub id: i32,
    pub title: String,
    pub contacts: bool,
    pub non_contacts: bool,
    pub groups: bool,
    pub broadcasts: bool,
    pub bots: bool,
    pub exclude_muted: bool,
    pub exclude_read: bool,
    pub exclude_archived: bool,
    /// On top, in this order.
    pub pinned: Vec<ChatId>,
    pub include: Vec<ChatId>,
    pub exclude: Vec<ChatId>,
}

impl Folder {
    pub fn holds(&self, c: &Chat) -> bool {
        if self.exclude.contains(&c.id) {
            return false;
        }
        if self.pinned.contains(&c.id) || self.include.contains(&c.id) {
            return true;
        }
        if (self.exclude_muted && c.muted) || (self.exclude_read && c.unread == 0) || (self.exclude_archived && c.archived) {
            return false;
        }
        match c.kind {
            Kind::User if c.bot => self.bots,
            Kind::User if c.contact => self.contacts,
            Kind::User => self.non_contacts,
            Kind::Group => self.groups,
            Kind::Channel => self.broadcasts,
        }
    }
}

/// The chat of an `InputPeer`; `me` stands for the account itself.
fn input_chat(p: &tl::enums::InputPeer, me: Option<ChatId>) -> Option<ChatId> {
    use tl::enums::InputPeer as P;
    match p {
        P::PeerSelf => me,
        P::Chat(c) => ChatId::chat(c.chat_id),
        P::User(u) => ChatId::user(u.user_id),
        P::Channel(c) => ChatId::channel(c.channel_id),
        P::UserFromMessage(u) => ChatId::user(u.user_id),
        P::ChannelFromMessage(c) => ChatId::channel(c.channel_id),
        P::Empty => None,
    }
}

/// The folders of `messages.getDialogFilters`, without "all chats".
pub fn folders(list: Vec<tl::enums::DialogFilter>, me: Option<ChatId>) -> Vec<Folder> {
    use tl::enums::DialogFilter as F;
    let chats = |v: &[tl::enums::InputPeer]| v.iter().filter_map(|p| input_chat(p, me)).collect::<Vec<_>>();
    let title = |t: &tl::enums::TextWithEntities| {
        let tl::enums::TextWithEntities::Entities(t) = t;
        t.text.clone()
    };
    list.iter()
        .filter_map(|f| match f {
            F::Filter(f) => Some(Folder {
                id: f.id,
                title: title(&f.title),
                contacts: f.contacts,
                non_contacts: f.non_contacts,
                groups: f.groups,
                broadcasts: f.broadcasts,
                bots: f.bots,
                exclude_muted: f.exclude_muted,
                exclude_read: f.exclude_read,
                exclude_archived: f.exclude_archived,
                pinned: chats(&f.pinned_peers),
                include: chats(&f.include_peers),
                exclude: chats(&f.exclude_peers),
            }),
            F::Chatlist(f) => Some(Folder { id: f.id, title: title(&f.title), pinned: chats(&f.pinned_peers), include: chats(&f.include_peers), ..Folder::default() }),
            F::Default => None,
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Style {
    Bold,
    Italic,
    Underline,
    Strike,
    Code,
    Link,
    Spoiler,
    Quote,
}

/// A byte range of a message's text that opens `url`.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    pub start: usize,
    pub end: usize,
    pub url: String,
}

/// A styled byte range of a message's text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub style: Style,
}

/// One entry of the account's Telegram Stars history.
#[derive(Clone, Debug, PartialEq)]
pub struct StarTx {
    /// Unix time.
    pub date: i64,
    /// Stars in (positive) or out (negative).
    pub amount: i64,
    /// What it was for: the title, else who it was with.
    pub what: String,
    pub refund: bool,
    pub pending: bool,
}

/// The Stars status as the window shows it: the balance and the latest entries.
pub fn stars(s: &tl::enums::payments::StarsStatus) -> (i64, Vec<StarTx>) {
    let tl::enums::payments::StarsStatus::Status(s) = s;
    let tl::enums::StarsAmount::Amount(balance) = &s.balance else { return (0, Vec::new()) };
    let name = |peer: &tl::enums::Peer| -> String {
        match peer {
            tl::enums::Peer::User(p) => s.users.iter().find_map(|u| match u {
                tl::enums::User::User(u) if u.id == p.user_id => Some([u.first_name.clone(), u.last_name.clone()].into_iter().flatten().collect::<Vec<_>>().join(" ")),
                _ => None,
            }),
            tl::enums::Peer::Chat(p) => s.chats.iter().find_map(|c| match c {
                tl::enums::Chat::Chat(c) if c.id == p.chat_id => Some(c.title.clone()),
                _ => None,
            }),
            tl::enums::Peer::Channel(p) => s.chats.iter().find_map(|c| match c {
                tl::enums::Chat::Channel(c) if c.id == p.channel_id => Some(c.title.clone()),
                _ => None,
            }),
        }
        .unwrap_or_default()
    };
    let history = s
        .history
        .iter()
        .flatten()
        .filter_map(|t| {
            let tl::enums::StarsTransaction::Transaction(t) = t;
            let tl::enums::StarsAmount::Amount(a) = &t.amount else { return None };
            let who = match &t.peer {
                tl::enums::StarsTransactionPeer::Peer(p) => name(&p.peer),
                tl::enums::StarsTransactionPeer::AppStore => "App Store".into(),
                tl::enums::StarsTransactionPeer::PlayMarket => "Google Play".into(),
                tl::enums::StarsTransactionPeer::PremiumBot => "@PremiumBot".into(),
                tl::enums::StarsTransactionPeer::Fragment => "Fragment".into(),
                tl::enums::StarsTransactionPeer::Ads => "annunci".into(),
                _ => String::new(),
            };
            let kind = if t.gift { "regalo" } else if t.reaction { "reazione" } else { "" };
            let what = [t.title.clone().unwrap_or_default(), kind.to_string(), who].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · ");
            Some(StarTx { date: t.date as i64, amount: a.amount, what, refund: t.refund, pending: t.pending })
        })
        .collect();
    (balance.amount, history)
}

/// One reaction under a message: an emoji, how many chose it, whether we did.
#[derive(Clone, Debug, PartialEq)]
pub struct Reaction {
    pub emoji: String,
    pub count: i32,
    pub mine: bool,
}

/// The reactions of a message, in the order Telegram counts them. Custom
/// and paid ones show as a star: they have no emoji of their own.
pub fn reactions_of(r: &tl::enums::MessageReactions) -> Vec<Reaction> {
    let tl::enums::MessageReactions::Reactions(r) = r;
    r.results
        .iter()
        .map(|rc| {
            let tl::enums::ReactionCount::Count(rc) = rc;
            let emoji = match &rc.reaction {
                tl::enums::Reaction::Emoji(e) => e.emoticon.clone(),
                _ => "⭐".to_string(),
            };
            Reaction { emoji, count: rc.count, mine: rc.chosen_order.is_some() }
        })
        .collect()
}

/// What an audio message or file carries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Audio {
    /// A voice message, not a music file.
    pub voice: bool,
    pub seconds: u32,
    /// "title — performer", or the file's name.
    pub title: String,
    /// A voice message's waveform, 0–31 a sample.
    pub waveform: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub chat: ChatId,
    pub id: i32,
    /// Sent by this account.
    pub out: bool,
    pub sender: String,
    /// Who sent it, for the picture beside it.
    pub sender_id: Option<ChatId>,
    /// Unix time.
    pub date: i64,
    pub edited: bool,
    pub text: String,
    pub spans: Vec<Span>,
    pub links: Vec<Anchor>,
    /// What the message carries besides text, as a label ("foto", a file's name…).
    pub media: Option<String>,
    /// The media is a photo or a file, which can be downloaded.
    pub file: bool,
    /// The name to save it under.
    pub file_name: Option<String>,
    /// Width and height of the media's picture (a photo, a video's frame…).
    pub picture: Option<(i32, i32)>,
    /// The picture is a static sticker (a WebP), shown without a bubble.
    pub sticker: bool,
    /// The media is a video: its length in seconds, and whether it is a GIF.
    pub video: Option<(u32, bool)>,
    pub reply_to: Option<i32>,
    /// Whose message this one forwards.
    pub forwarded: Option<String>,
    pub audio: Option<Audio>,
    pub reactions: Vec<Reaction>,
    /// A service message (joined, pinned, …): `text` describes it.
    pub service: bool,
}

impl Msg {
    /// A line for previews: the text, else the media's label.
    pub fn preview(&self) -> String {
        let text = self.text.split_whitespace().collect::<Vec<_>>().join(" ");
        match (&self.media, text.is_empty()) {
            (Some(m), true) => format!("[{m}]"),
            (Some(m), false) => format!("[{m}] {text}"),
            (None, _) => text,
        }
    }
}

fn kind(p: &Peer) -> Kind {
    match p {
        Peer::User(_) => Kind::User,
        Peer::Channel(_) => Kind::Channel,
        _ => Kind::Group,
    }
}

/// Longer side of the pictures downloaded to show, in pixels.
pub const PICTURE: i32 = 600;
/// Wanted side of the still of an animated sticker.
pub const STICKER: i32 = 192;

pub fn peer_name(p: &Peer) -> String {
    match p {
        Peer::User(u) if u.is_self() => "Messaggi salvati".into(),
        Peer::User(u) if u.deleted() => "Account eliminato".into(),
        Peer::User(u) => u.full_name(),
        p => p.name().unwrap_or("").to_string(),
    }
}

pub fn chat(d: &Dialog) -> Chat {
    let (unread, pinned, muted, archived, read_outbox, read_inbox) = match &d.raw {
        tl::enums::Dialog::Dialog(r) => {
            let tl::enums::PeerNotifySettings::Settings(n) = &r.notify_settings;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            (r.unread_count.max(r.unread_mark as i32), r.pinned, n.mute_until.is_some_and(|t| t as i64 > now), r.folder_id == Some(1), r.read_outbox_max_id, r.read_inbox_max_id)
        }
        _ => (0, false, false, false, 0, 0),
    };
    let (contact, bot) = match d.peer() {
        Peer::User(u) => (u.contact() || u.is_self(), u.is_bot()),
        _ => (false, false),
    };
    let status = match d.peer() {
        Peer::User(u) => status(u.status()),
        _ => Status::Unknown,
    };
    Chat { id: d.peer_id(), name: peer_name(d.peer()), kind: kind(d.peer()), unread, pinned, muted, archived, contact, bot, status, read_outbox, read_inbox, secret: false, last: d.last_message.as_ref().map(msg) }
}

/// UTF-16 offsets, as Telegram counts them, to byte offsets of `text`.
fn byte_offsets(text: &str) -> Vec<usize> {
    let mut map = Vec::with_capacity(text.len() + 1);
    for (i, c) in text.char_indices() {
        for _ in 0..c.len_utf16() {
            map.push(i);
        }
    }
    map.push(text.len());
    map
}

fn spans(text: &str, entities: &[tl::enums::MessageEntity]) -> (Vec<Span>, Vec<Anchor>) {
    use tl::enums::MessageEntity as E;
    let map = byte_offsets(text);
    let at = |u: i32| map.get(u.max(0) as usize).copied().unwrap_or(text.len());
    let mut spans = Vec::new();
    let mut links = Vec::new();
    for e in entities {
        let (offset, length, style) = match e {
            E::Bold(e) => (e.offset, e.length, Style::Bold),
            E::Italic(e) => (e.offset, e.length, Style::Italic),
            E::Underline(e) => (e.offset, e.length, Style::Underline),
            E::Strike(e) => (e.offset, e.length, Style::Strike),
            E::Code(e) => (e.offset, e.length, Style::Code),
            E::Pre(e) => (e.offset, e.length, Style::Code),
            E::Url(e) => (e.offset, e.length, Style::Link),
            E::TextUrl(e) => (e.offset, e.length, Style::Link),
            E::Email(e) => (e.offset, e.length, Style::Link),
            E::Mention(e) => (e.offset, e.length, Style::Link),
            E::MentionName(e) => (e.offset, e.length, Style::Link),
            E::Spoiler(e) => (e.offset, e.length, Style::Spoiler),
            E::Blockquote(e) => (e.offset, e.length, Style::Quote),
            _ => continue,
        };
        let (start, end) = (at(offset), at(offset + length));
        spans.push(Span { start, end, style });
        let shown = &text[start..end];
        let url = match e {
            E::Url(_) if shown.contains("://") => shown.to_string(),
            E::Url(_) => format!("https://{shown}"),
            E::TextUrl(e) => e.url.clone(),
            E::Email(_) => format!("mailto:{shown}"),
            _ => continue,
        };
        links.push(Anchor { start, end, url });
    }
    (spans, links)
}

fn sizes(m: &Media) -> Vec<PhotoSize> {
    match m {
        Media::Photo(p) => p.thumbs(),
        Media::Document(d) => d.thumbs(),
        Media::Sticker(s) => s.document.thumbs(),
        _ => Vec::new(),
    }
}

fn dims(s: &PhotoSize) -> Option<(i32, i32)> {
    match s {
        PhotoSize::Size(s) => Some((s.width, s.height)),
        _ => None,
    }
}

/// The size of the media's picture to show: the smallest at least
/// `want` pixels on its longer side, else the largest.
pub fn thumb(m: &Media, want: i32) -> Option<PhotoSize> {
    thumb_of(sizes(m), want)
}

/// The same, among `sizes`.
pub fn thumb_of(sizes: Vec<PhotoSize>, want: i32) -> Option<PhotoSize> {
    let mut sized: Vec<(i32, PhotoSize)> = sizes.into_iter().filter_map(|s| dims(&s).map(|(w, h)| (w.max(h), s))).collect();
    sized.sort_by_key(|(side, _)| *side);
    let at = sized.iter().position(|(side, _)| *side >= want).unwrap_or(sized.len().checked_sub(1)?);
    Some(sized.swap_remove(at).1)
}

fn media(m: &Media) -> String {
    match m {
        Media::Photo(_) => "foto".into(),
        Media::Sticker(s) => match s.document.mime_type() {
            Some("image/webp") => format!("sticker {}", s.emoji()),
            _ => format!("sticker animato {}", s.emoji()),
        },
        Media::Document(d) => match (d.name(), d.mime_type()) {
            (Some(n), _) if !n.is_empty() => n.to_string(),
            (_, Some(t)) if t.starts_with("video/") => "video".into(),
            (_, Some(t)) if t.starts_with("audio/ogg") => "messaggio vocale".into(),
            (_, Some(t)) if t.starts_with("audio/") => "audio".into(),
            _ => "file".into(),
        },
        Media::Contact(_) => "contatto".into(),
        Media::Poll(_) => "sondaggio".into(),
        Media::Geo(_) | Media::GeoLive(_) | Media::Venue(_) => "posizione".into(),
        Media::Dice(_) => "dado".into(),
        Media::WebPage(_) => String::new(),
        _ => "contenuto".into(),
    }
}

fn service(a: &tl::enums::MessageAction) -> &'static str {
    use tl::enums::MessageAction as A;
    match a {
        A::ChatCreate(_) => "gruppo creato",
        A::ChatEditTitle(_) => "nome del gruppo cambiato",
        A::ChatEditPhoto(_) | A::ChatDeletePhoto => "foto del gruppo cambiata",
        A::ChatAddUser(_) | A::ChatJoinedByLink(_) | A::ChatJoinedByRequest => "è entrato nel gruppo",
        A::ChatDeleteUser(_) => "è uscito dal gruppo",
        A::PinMessage => "ha fissato un messaggio",
        A::PhoneCall(_) => "chiamata",
        A::ContactSignUp => "si è iscritto a Telegram",
        _ => "azione",
    }
}

/// A voice message's waveform: 5-bit samples, packed.
fn unpack_waveform(bytes: &[u8]) -> Vec<u8> {
    (0..bytes.len() * 8 / 5)
        .map(|i| {
            let (byte, bit) = (i * 5 / 8, i * 5 % 8);
            let word = bytes[byte] as u16 | bytes.get(byte + 1).map_or(0, |b| (*b as u16) << 8);
            ((word >> bit) & 31) as u8
        })
        .collect()
}

/// The audio a document carries, if it is one.
fn audio(m: &Media) -> Option<Audio> {
    let Media::Document(d) = m else { return None };
    let Some(tl::enums::Document::Document(doc)) = d.raw.document.as_ref() else { return None };
    let a = doc.attributes.iter().find_map(|a| match a {
        tl::enums::DocumentAttribute::Audio(a) => Some(a),
        _ => None,
    });
    let audio_type = d.mime_type().is_some_and(|t| t.starts_with("audio/"));
    if a.is_none() && !audio_type {
        return None;
    }
    let title = match a {
        Some(a) => match (a.title.as_deref(), a.performer.as_deref()) {
            (Some(t), Some(p)) => format!("{t} — {p}"),
            (Some(t), None) => t.to_string(),
            _ => d.name().unwrap_or_default().to_string(),
        },
        None => d.name().unwrap_or_default().to_string(),
    };
    Some(Audio {
        voice: a.is_some_and(|a| a.voice),
        seconds: a.map_or(0, |a| a.duration.max(0) as u32),
        title,
        waveform: a.and_then(|a| a.waveform.as_deref()).map(unpack_waveform).unwrap_or_default(),
    })
}

/// The extension programs know a type of file by.
fn extension(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "audio/ogg" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => "m4a",
        "audio/flac" => "flac",
        "audio/wav" | "audio/x-wav" => "wav",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "application/pdf" => "pdf",
        "application/zip" => "zip",
        "text/plain" => "txt",
        "application/x-tgsticker" => "tgs",
        _ => return None,
    })
}

/// The name a photo or file is saved and cached under: its own, else one
/// that says what it is and has the extension other programs look for.
pub fn file_name(m: &Media, id: i32) -> Option<String> {
    match m {
        Media::Photo(_) => Some(format!("foto-{id}.jpg")),
        Media::Document(d) => {
            if let Some(n) = d.name().filter(|n| !n.is_empty()) {
                return Some(n.to_string());
            }
            let mime = d.mime_type().unwrap_or("");
            let kind = if audio(m).is_some_and(|a| a.voice) {
                "vocale"
            } else if mime.starts_with("audio/") {
                "audio"
            } else if mime.starts_with("video/") {
                "video"
            } else {
                "file"
            };
            Some(match extension(mime) {
                Some(ext) => format!("{kind}-{id}.{ext}"),
                None => format!("{kind}-{id}"),
            })
        }
        _ => None,
    }
}

/// A video's length and whether it is a GIF (a short one that loops).
fn video(m: &Media) -> Option<(u32, bool)> {
    let Media::Document(d) = m else { return None };
    if !d.mime_type().is_some_and(|t| t.starts_with("video/")) {
        return None;
    }
    let Some(tl::enums::Document::Document(doc)) = d.raw.document.as_ref() else { return None };
    let gif = doc.attributes.iter().any(|a| matches!(a, tl::enums::DocumentAttribute::Animated));
    Some((d.duration().unwrap_or(0.0).ceil() as u32, gif))
}

/// The size of a sticker's picture: a static one is a WebP of its own; an
/// animated one (TGS, WebM) shows its thumbnail, a still of it.
fn sticker_size(m: &Media) -> Option<(i32, i32)> {
    match m {
        Media::Sticker(s) if s.document.mime_type() == Some("image/webp") || thumb(m, STICKER).is_some() => Some(s.document.resolution().unwrap_or((512, 512))),
        _ => None,
    }
}

fn forwarded(m: &Message) -> Option<String> {
    let tl::enums::MessageFwdHeader::Header(h) = m.forward_header()?;
    Some(h.from_name.or(h.post_author).unwrap_or_else(|| "inoltrato".into()))
}

pub fn msg(m: &Message) -> Msg {
    let (text, (spans, links), service) = match m.action() {
        Some(a) => (service(a).to_string(), Default::default(), true),
        None => (m.text().to_string(), m.fmt_entities().map_or_else(Default::default, |e| spans(m.text(), e)), false),
    };
    let content = m.media();
    let pictured = content.as_ref().filter(|x| !matches!(x, Media::Sticker(_)));
    Msg {
        chat: m.peer_id(),
        id: m.id(),
        out: m.outgoing(),
        sender: if m.outgoing() { "Tu".into() } else { m.sender().map(peer_name).unwrap_or_default() },
        sender_id: m.sender_id(),
        audio: content.as_ref().and_then(audio),
        reactions: match &m.raw {
            tl::enums::Message::Message(r) => r.reactions.as_ref().map(reactions_of).unwrap_or_default(),
            _ => Vec::new(),
        },
        date: m.date().as_second(),
        edited: m.edit_date().is_some() && !m.edit_hide(),
        text,
        spans,
        links,
        file: matches!(content, Some(Media::Photo(_) | Media::Document(_))),
        file_name: content.as_ref().and_then(|c| file_name(c, m.id())),
        picture: content.as_ref().and_then(sticker_size).or_else(|| pictured.and_then(|x| thumb(x, PICTURE)).as_ref().and_then(dims)),
        sticker: content.as_ref().and_then(sticker_size).is_some(),
        video: content.as_ref().and_then(video),
        media: content.as_ref().map(media).filter(|s| !s.is_empty()),
        reply_to: m.reply_to_message_id(),
        forwarded: forwarded(m),
        service,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_get_the_extension_programs_look_for() {
        assert_eq!(extension("audio/ogg"), Some("ogg"));
        assert_eq!(extension("video/mp4"), Some("mp4"));
        assert_eq!(extension("application/x-unknown"), None);
    }

    #[test]
    fn waveform_unpacks_five_bits_a_sample() {
        // 31, 0, 17 and 5 packed little-endian, then padding.
        let samples = [31u16, 0, 17, 5];
        let mut bits = 0u32;
        for (i, s) in samples.iter().enumerate() {
            bits |= (*s as u32) << (i * 5);
        }
        let bytes = bits.to_le_bytes();
        assert_eq!(&unpack_waveform(&bytes[..3])[..4], &[31, 0, 17, 5]);
    }

    #[test]
    fn utf16_offsets_to_bytes() {
        let text = "è 😀 ok";
        let e = [tl::enums::MessageEntity::Bold(tl::types::MessageEntityBold { offset: 5, length: 2 })];
        let (s, _) = spans(text, &e);
        assert_eq!(&text[s[0].start..s[0].end], "ok");
    }
}
