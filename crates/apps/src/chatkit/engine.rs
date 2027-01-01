//! The seam between the chat window and a service: the window speaks
//! `Command`s and hears `Update`s, both in the model's terms; an engine adapter
//! translates to and from its back end. What the service cannot do is said in
//! `Caps`, and the window hides it.

use std::os::fd::RawFd;
use std::path::PathBuf;
use std::time::Duration;

use super::model::*;
use super::skin::ChatSkin;

/// Where a chat is opened.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum At {
    /// At the newest message.
    Latest,
    /// At the first unread one: the engine loads the page that holds it.
    FirstUnread,
}

/// Why a file is fetched: what the window will do with it once it is there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Why {
    /// The small picture of a bubble.
    Preview,
    /// The picture larger, or only to have the file.
    View,
    Open,
    Save,
    Play,
    Copy,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scope {
    Me,
    Everyone,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChatAct {
    Pin(bool),
    Mute(bool),
    Archive(bool),
    /// Read (true) or marked as unread (false).
    Read(bool),
}

/// What a menu entry or an extra action is about.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Chat(ChatId),
    Message(ChatId, MsgId),
}

/// What the window asks of an engine.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Chats,
    Folders,
    Open { chat: ChatId, at: At },
    /// The page before message `before`; `have` messages are shown.
    Older { chat: ChatId, before: MsgId, have: usize },
    /// The page after message `after`.
    Newer { chat: ChatId, after: MsgId },
    /// The messages of the chat up to this one have been seen by the person.
    ReadTo { chat: ChatId, msg: MsgId },
    Typing(ChatId),
    Send { chat: ChatId, text: String, reply: Option<MsgId> },
    Edit { chat: ChatId, msg: MsgId, text: String },
    Delete { chat: ChatId, msgs: Vec<MsgId>, scope: Scope },
    Forward { from: ChatId, msgs: Vec<MsgId>, to: ChatId },
    SendFiles { chat: ChatId, files: Vec<PathBuf>, caption: String, reply: Option<MsgId> },
    SendVoice { chat: ChatId, path: PathBuf, seconds: u32, waveform: Vec<u8>, reply: Option<MsgId> },
    SendSticker { chat: ChatId, sticker: String, reply: Option<MsgId> },
    React { chat: ChatId, msg: MsgId, emoji: Option<String> },
    PinMessage { chat: ChatId, msg: MsgId, on: bool },
    Pinned(ChatId),
    ChatAct { chat: ChatId, act: ChatAct },
    Fetch { chat: ChatId, msg: MsgId, why: Why, urgent: bool },
    /// A message's file copied to a path (fetched first).
    SaveTo { chat: ChatId, msg: MsgId, to: PathBuf },
    Cancel { chat: ChatId, msgs: Vec<MsgId> },
    Search { chat: ChatId, query: String },
    Avatars(Vec<PersonId>),
    StickerPacks,
    Stickers(String),
    StickerPicture(String),
    /// The reactions the account may use.
    Reactions,
    Page(String),
    LogOut,
    /// An action of the engine's own (`ExtraAct`, `Caps::maintenance`).
    Custom { id: &'static str, target: Option<Target> },
}

/// A login field, or the pairing code.
#[derive(Clone, Debug, PartialEq)]
pub struct LoginStep {
    pub prompt: String,
    pub hint: String,
    pub secret: bool,
}

/// Where the session is.
#[derive(Clone, Debug, PartialEq)]
pub enum Session {
    Starting,
    /// A field to fill; `submit` gives the text back.
    Login(LoginStep),
    /// A code to scan from the phone.
    Qr(String),
    /// A screen of lines in place of the chats (paired, stopped, logged out): with
    /// `restart`, Enter asks the engine for a new connection.
    Screen { lines: Vec<String>, restart: bool },
    Ready { name: String },
    /// Chats are shown, the connection is down.
    Offline,
    LoggedOut,
}

/// What holds the engine back or is wrong, as the indicator says it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Health {
    pub ban: Option<Duration>,
    /// A call held back: what, for how long, and whether it was refused.
    pub limit: Option<(String, Duration, bool)>,
    /// What waits in each queue: what, how many, roughly how long.
    pub queues: Vec<(String, usize, Duration)>,
    pub notice: Option<String>,
}

/// One more kind of page at the foot of the rail.
#[derive(Clone, Debug, PartialEq)]
pub struct PageDef {
    pub id: &'static str,
    /// The page's title, and the short word on the rail's button.
    pub title: &'static str,
    pub short: &'static str,
    pub icon: char,
}

/// An entry an engine adds to a chat's or a message's menu.
#[derive(Clone, Debug, PartialEq)]
pub struct ExtraAct {
    pub id: &'static str,
    pub label: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SearchKind {
    None,
    Local,
    Server,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum StickerKind {
    None,
    /// One set of our own.
    Single,
    /// The account's packs.
    Store,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AvatarKind {
    None,
    /// Every visible chat at once.
    Lazy,
    /// One at a time, by policy.
    Paced,
}

/// What the service can do. The window offers nothing that is missing.
#[derive(Clone, Debug)]
pub struct Caps {
    pub edit: bool,
    pub delete_everyone: bool,
    pub delete_me: bool,
    pub forward: bool,
    /// The reactions that can be picked, or none.
    pub reactions: Option<Vec<String>>,
    /// Asks the engine for the list (`Command::Reactions`).
    pub reactions_asked: bool,
    pub pin_message: bool,
    pub search: SearchKind,
    pub stickers: StickerKind,
    pub voice: bool,
    pub attach: bool,
    pub mark_unread: bool,
    pub archive: bool,
    pub typing_out: bool,
    pub avatars: AvatarKind,
    /// Fetch a bubble's small picture by `Command::Fetch` (else it comes by itself).
    pub previews_fetched: bool,
    /// Pictures up to this many bytes are fetched whole when they come into view.
    pub image_up_to: Option<u64>,
    /// A message still sending after this long is shown as slow.
    pub slow_send: Duration,
    pub folders: bool,
    /// Messages may come from a backlog (not fresh: no notification) and the engine counts the
    /// unread ones itself.
    pub backlog: bool,
    /// At most this many pictures are fetched by themselves at a time.
    pub auto_parallel: usize,
    /// The window looks for the first unread message by asking older pages.
    pub seek_unread: bool,
    /// Anyone's message can be deleted for everyone, not only ours.
    pub delete_any: bool,
    /// The line at the top of a chat that holds all there is (text, action), when the engine can get more.
    pub top_line: Option<(&'static str, &'static str)>,
    pub pages: Vec<PageDef>,
    /// Keys of the engine's own: (Ctrl+Shift+letter, id).
    pub maintenance: Vec<(char, &'static str)>,
    /// The engine keeps running when the window closes, until asked to stop.
    pub background: bool,
}

impl Default for Caps {
    fn default() -> Caps {
        Caps { edit: false, delete_everyone: false, delete_me: false, forward: false, reactions: None, reactions_asked: false, pin_message: false, search: SearchKind::None, stickers: StickerKind::None, voice: false, attach: false, mark_unread: false, archive: false, typing_out: false, avatars: AvatarKind::None, previews_fetched: false, image_up_to: None, slow_send: Duration::from_secs(3), folders: false, backlog: false, auto_parallel: 2, seek_unread: false, delete_any: false, top_line: None, pages: Vec::new(), maintenance: Vec::new(), background: true }
    }
}

/// What an engine tells the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    Session(Session),
    Chats(Vec<Chat>),
    Folders(Vec<FolderRule>),
    /// A page of a chat's history, oldest first.
    History { chat: ChatId, msgs: Vec<Message>, page: Paging },
    /// A message, new or changed.
    Message(Message),
    /// Messages gone: in `chat`, or in whichever chat has them.
    Deleted { chat: Option<ChatId>, ids: Vec<MsgId> },
    /// The chat's unread count, told from elsewhere.
    Unread { chat: ChatId, count: u32 },
    /// Our messages up to this `sort` were read by the other side.
    OutboxRead { chat: ChatId, upto: i64 },
    Delivery { chat: ChatId, ids: Vec<MsgId>, delivery: Delivery },
    Reactions { chat: ChatId, msg: MsgId, reactions: Vec<Reaction> },
    Transfer { chat: ChatId, msg: MsgId, state: Transfer },
    Preview { chat: ChatId, msg: MsgId, image: Pic },
    Avatar { id: PersonId, image: Pic },
    Typing { chat: ChatId, who: Option<PersonId>, doing: Doing },
    Presence { chat: ChatId, presence: Presence },
    Found { chat: ChatId, query: String, msgs: Vec<Message> },
    Pinned { chat: ChatId, msg: Option<Message> },
    StickerPacks(Vec<StickerPack>),
    Stickers { pack: String, items: Vec<Sticker> },
    StickerPicture { id: String, image: Pic },
    Reactable(Vec<String>),
    Health(Health),
    /// The chat may hold older messages than the window thought: ask again.
    More(ChatId),
    /// The last command failed; the indicator says why until the next command.
    Error(String),
    /// A line at the top of a chat that can be clicked for more from the source.
    TopLine { chat: ChatId, text: Option<String>, action: Option<&'static str> },
    /// The text was not sent: it goes back to the composer.
    SendFailed { chat: ChatId, text: String, reason: String },
    Page { id: String, page: Page },
    /// A line for the header ("scarico il file…"); empty takes it away.
    Note(String),
}

/// Which page of a chat's history came.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paging {
    pub how: PageHow,
    /// The newest message of the chat is among them.
    pub at_end: bool,
    /// The chat has nothing older.
    pub at_start: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PageHow {
    /// The latest, replacing what the window had.
    Latest,
    Older,
    Newer,
    /// Around a point, replacing what the window had.
    Around,
}

pub trait Engine: Sized + 'static {
    const SKIN: &'static ChatSkin;

    fn caps(&self) -> &Caps;
    /// Connects (again, when it is already running: nothing).
    fn start(&mut self) -> std::io::Result<()>;
    /// Ends the connection.
    fn stop(&mut self);
    fn running(&self) -> bool;
    /// The back end's wake-up descriptors.
    fn fds(&self) -> Vec<RawFd>;
    /// What arrived, translated.
    fn poll(&mut self, out: &mut Vec<Update>);
    fn send(&mut self, cmd: Command);
    /// What the engine answered at once to the last command, without the back end.
    fn local(&mut self, _out: &mut Vec<Update>) {}
    /// Where the window keeps what it fetches for the service (pasted pictures, voice messages).
    fn cache_dir(&self) -> std::path::PathBuf;
    /// The answer to a login field; an error is shown under it.
    fn login_submit(&mut self, _step: &LoginStep, _text: &str) -> Result<(), String> {
        Ok(())
    }
    /// When the engine wants `poll` again without news (a timeout of its own).
    fn tick_due(&self) -> Option<std::time::Duration> {
        None
    }
    /// What the engine adds to the menu of `target`.
    fn extra_acts(&self, _target: &Target) -> Vec<ExtraAct> {
        Vec::new()
    }
}
