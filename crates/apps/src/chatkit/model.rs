//! The data every chat window draws, whatever service it comes from: chats,
//! messages, attachments. An engine adapter translates its back end's types
//! into these; nothing here knows a service.

use std::path::PathBuf;
use std::rc::Rc;

use files::png::Image;

/// A decoded picture, shared; equal when it is the same pixels (`Image::id`).
#[derive(Clone)]
pub struct Pic(pub Rc<Image>);

impl Pic {
    pub fn new(image: Image) -> Pic {
        Pic(Rc::new(image))
    }
}

impl std::ops::Deref for Pic {
    type Target = Image;
    fn deref(&self) -> &Image {
        &self.0
    }
}

impl PartialEq for Pic {
    fn eq(&self, o: &Pic) -> bool {
        self.0.id == o.0.id
    }
}

impl std::fmt::Debug for Pic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pic({}x{})", self.0.width, self.0.height)
    }
}

/// The interned names: by number, and by name.
type Names = (Vec<Rc<str>>, std::collections::HashMap<Rc<str>, u32>);

thread_local! {
    static NAMES: std::cell::RefCell<Names> = Default::default();
}

/// A name as a small number: ids are interned, so they are `Copy` and cheap
/// to compare and hash. (One table for the process; the window and the engine
/// share a thread.)
fn intern(s: &str) -> u32 {
    NAMES.with(|n| {
        let (list, map) = &mut *n.borrow_mut();
        if let Some(i) = map.get(s) {
            return *i;
        }
        let rc: Rc<str> = Rc::from(s);
        list.push(rc.clone());
        map.insert(rc, list.len() as u32 - 1);
        list.len() as u32 - 1
    })
}

fn name_of(i: u32) -> Rc<str> {
    NAMES.with(|n| n.borrow().0[i as usize].clone())
}

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(u32);

        impl $name {
            pub fn new(s: impl AsRef<str>) -> $name {
                $name(intern(s.as_ref()))
            }

            pub fn as_str(&self) -> Rc<str> {
                name_of(self.0)
            }
        }

        impl Default for $name {
            fn default() -> $name {
                $name::new("")
            }
        }

        impl From<&str> for $name {
            fn from(s: &str) -> $name {
                $name::new(s)
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> $name {
                $name::new(s)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&name_of(self.0))
            }
        }

        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{}({:?})", stringify!($name), &*name_of(self.0))
            }
        }
    };
}

id!(
    /// A chat, as the engine names it (a peer id, a JID).
    ChatId
);
id!(
    /// A message, as the engine names it. Only the engine gives it a meaning
    /// (order, "read up to"); the window compares for equality.
    MsgId
);
id!(
    /// A person: a sender, a picture to look up.
    PersonId
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatKind {
    Private,
    Group,
    Channel,
    Bot,
    /// The account's own notes.
    Saved,
}

/// When someone was last on, as they let it be known.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Presence {
    #[default]
    Unknown,
    Online,
    /// At this Unix time.
    Seen(i64),
    Recently,
    LastWeek,
    LastMonth,
}

/// What someone is doing in a chat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Doing {
    Typing,
    Recording,
    Sending,
    Stopped,
}

/// A chat's last message, as the list shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Preview {
    /// The text, or the media's label ("[foto]").
    pub text: String,
    pub time: i64,
    /// The message's `sort`.
    pub sort: i64,
    pub mine: bool,
    /// Who wrote it, in a group.
    pub sender: String,
    pub service: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub id: ChatId,
    pub title: String,
    pub kind: ChatKind,
    pub unread: u32,
    pub pinned: bool,
    pub muted: bool,
    pub archived: bool,
    /// End-to-end encrypted chat (the lock).
    pub secret: bool,
    /// For a person in the contacts (folder rules).
    pub contact: bool,
    pub presence: Presence,
    /// The header's second line when there is no presence to tell.
    pub subtitle: String,
    /// A group's members, when known.
    pub members: u32,
    /// Incoming messages up to this `sort` are read, when the engine knows.
    pub read_upto: Option<i64>,
    pub last: Option<Preview>,
    /// Something can be written in it.
    pub can_write: bool,
}

impl Chat {
    pub fn new(id: impl Into<ChatId>, title: &str) -> Chat {
        Chat { id: id.into(), title: title.to_string(), kind: ChatKind::Private, unread: 0, pinned: false, muted: false, archived: false, secret: false, contact: true, presence: Presence::Unknown, subtitle: String::new(), members: 0, read_upto: None, last: None, can_write: true }
    }
}

/// A chat folder: the chats whose flags it takes, plus some by name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FolderRule {
    pub id: String,
    pub title: String,
    pub contacts: bool,
    pub non_contacts: bool,
    pub groups: bool,
    pub channels: bool,
    pub bots: bool,
    pub exclude_muted: bool,
    pub exclude_read: bool,
    pub exclude_archived: bool,
    /// Only the archived chats.
    pub only_archived: bool,
    /// The tab shows only when some chat is in it.
    pub hide_when_empty: bool,
    /// On top, in this order.
    pub pinned: Vec<ChatId>,
    pub include: Vec<ChatId>,
    pub exclude: Vec<ChatId>,
}

impl FolderRule {
    /// Every chat that is not archived.
    pub fn all(title: &str) -> FolderRule {
        FolderRule { id: "all".into(), title: title.into(), contacts: true, non_contacts: true, groups: true, channels: true, bots: true, exclude_archived: true, ..FolderRule::default() }
    }

    pub fn holds(&self, c: &Chat) -> bool {
        if self.exclude.contains(&c.id) {
            return false;
        }
        if self.only_archived {
            return c.archived;
        }
        if self.pinned.contains(&c.id) || self.include.contains(&c.id) {
            return true;
        }
        if (self.exclude_muted && c.muted) || (self.exclude_read && c.unread == 0) || (self.exclude_archived && c.archived) {
            return false;
        }
        match c.kind {
            ChatKind::Bot => self.bots,
            ChatKind::Private | ChatKind::Saved if c.contact => self.contacts,
            ChatKind::Private | ChatKind::Saved => self.non_contacts,
            ChatKind::Group => self.groups,
            ChatKind::Channel => self.channels,
        }
    }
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

/// A styled byte range of a message's text.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub style: Style,
}

/// A byte range of a message's text that opens `url`.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    pub start: usize,
    pub end: usize,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Body {
    pub text: String,
    pub spans: Vec<Span>,
    pub links: Vec<Anchor>,
}

impl Body {
    pub fn plain(text: &str) -> Body {
        Body { text: text.to_string(), ..Body::default() }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sender {
    pub id: Option<PersonId>,
    pub name: String,
    pub mine: bool,
}

/// What a message answers, as far as the engine knows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub id: Option<MsgId>,
    pub who: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reaction {
    pub emoji: String,
    pub count: u32,
    pub mine: bool,
}

/// How far one of our messages got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Delivery {
    Sending,
    Sent,
    Delivered,
    Read,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Image,
    Video,
    Gif,
    Sticker,
    /// Music or an audio file.
    Audio,
    /// A voice message.
    Voice,
    File,
    Location,
    Contact,
    Poll,
    /// Something the window cannot show: its label.
    Other(String),
}

/// Where an attachment's file is.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Transfer {
    #[default]
    NotLoaded,
    Queued,
    /// 0 to 1 when the engine knows.
    Downloading(Option<f32>),
    Ready(PathBuf),
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attachment {
    pub kind: Kind,
    /// The file's name.
    pub name: String,
    /// What the service calls it ("foto", "sticker 😀"); else derived from the kind.
    pub label: String,
    pub mime: String,
    pub size: u64,
    /// Audio, voice, video.
    pub seconds: u32,
    pub dims: Option<(u32, u32)>,
    /// A voice message's levels, 0 to 100.
    pub waveform: Vec<u8>,
    /// Music: "title - performer".
    pub title: String,
    pub animated: bool,
    /// The small picture the bubble draws.
    pub preview: Option<Pic>,
    pub state: Transfer,
}

impl Attachment {
    pub fn new(kind: Kind) -> Attachment {
        Attachment { kind, name: String::new(), label: String::new(), mime: String::new(), size: 0, seconds: 0, dims: None, waveform: Vec::new(), title: String::new(), animated: false, preview: None, state: Transfer::NotLoaded }
    }

    /// A file that can be fetched, opened, saved.
    pub fn is_file(&self) -> bool {
        !matches!(self.kind, Kind::Location | Kind::Contact | Kind::Poll | Kind::Other(_))
    }

    /// The label a chat list or a quote gives it.
    pub fn label(&self) -> String {
        if !self.label.is_empty() {
            return self.label.clone();
        }
        if !self.name.is_empty() {
            return self.name.clone();
        }
        match &self.kind {
            Kind::Image => "foto",
            Kind::Video => "video",
            Kind::Gif => "gif",
            Kind::Sticker => "sticker",
            Kind::Audio => "audio",
            Kind::Voice => "messaggio vocale",
            Kind::File => "file",
            Kind::Location => "posizione",
            Kind::Contact => "contatto",
            Kind::Poll => "sondaggio",
            Kind::Other(s) => s,
        }
        .to_string()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub chat: ChatId,
    pub id: MsgId,
    /// Total order in a chat, ascending with time.
    pub sort: i64,
    pub time: i64,
    pub from: Sender,
    pub body: Body,
    pub attach: Option<Attachment>,
    pub reply: Option<Reply>,
    pub forwarded: Option<String>,
    pub edited: bool,
    pub reactions: Vec<Reaction>,
    /// For our own messages.
    pub delivery: Option<Delivery>,
    /// A line of the service ("X joined"): `body.text` says it.
    pub service: bool,
}

impl Message {
    pub fn new(chat: impl Into<ChatId>, id: impl Into<MsgId>, sort: i64, time: i64, text: &str) -> Message {
        Message { chat: chat.into(), id: id.into(), sort, time, from: Sender::default(), body: Body::plain(text), attach: None, reply: None, forwarded: None, edited: false, reactions: Vec::new(), delivery: None, service: false }
    }

    /// A line for previews: the text, else the attachment's label.
    pub fn preview(&self) -> String {
        let text = self.body.text.split_whitespace().collect::<Vec<_>>().join(" ");
        match (&self.attach, text.is_empty()) {
            (Some(a), true) => format!("[{}]", a.label()),
            (Some(a), false) => format!("[{}] {text}", a.label()),
            (None, _) => text,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StickerPack {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sticker {
    pub id: String,
    pub emoji: String,
}

/// A statement page (tg's Stars): a title, one big figure, dated rows.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub title: String,
    pub figure: String,
    pub rows: Vec<PageRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageRow {
    pub time: i64,
    pub what: String,
    /// "+12" or "-3".
    pub amount: String,
    pub positive: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_takes_chats_by_flags_and_by_name() {
        let mut g = Chat::new("g", "Famiglia");
        g.kind = ChatKind::Group;
        let mut archived = Chat::new("a", "Vecchia");
        archived.archived = true;
        let all = FolderRule::all("Tutte");
        assert!(all.holds(&g) && !all.holds(&archived));
        let unread = FolderRule { exclude_read: true, ..FolderRule::all("Non lette") };
        assert!(!unread.holds(&g));
        g.unread = 2;
        assert!(unread.holds(&g));
        let groups = FolderRule { groups: true, ..FolderRule::default() };
        assert!(groups.holds(&g) && !groups.holds(&Chat::new("p", "Anna")));
        let named = FolderRule { include: vec!["p".into()], exclude: vec!["g".into()], groups: true, ..FolderRule::default() };
        assert!(named.holds(&Chat::new("p", "Anna")) && !named.holds(&g));
        let only = FolderRule { only_archived: true, ..FolderRule::default() };
        assert!(only.holds(&archived) && !only.holds(&g));
    }

    #[test]
    fn a_preview_gives_the_label_of_the_attachment() {
        let mut m = Message::new("c", "1", 1, 0, "guarda");
        assert_eq!(m.preview(), "guarda");
        m.attach = Some(Attachment::new(Kind::Image));
        assert_eq!(m.preview(), "[foto] guarda");
        m.body.text.clear();
        assert_eq!(m.preview(), "[foto]");
    }
}
