//! tg, the Telegram client: the chat window of `chatkit` over tg's back end.
//! `engine.rs` is the adapter; the window, the drawing, the keys and the bus
//! service are chatkit's.

pub mod engine;

pub use engine::TgEngine;

pub use crate::chatkit::app::{ChatApp, Notice, Open, Want};

/// The tg window and its connection.
pub type Tg = ChatApp<TgEngine>;

pub mod service {
    //! tg's place on the session bus.
    pub use crate::chatkit::service::ChatBus;
    pub type TgBus = ChatBus<super::TgEngine>;
    pub const NAME: &str = "net.lancini.DavideTg";
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::chatkit::draw::panels;
    use crate::chatkit::engine::{LoginStep, Session, Update};
    use crate::chatkit::model::*;
    use crate::chatkit::store::{self, Focus};
    use crate::canvas::Canvas;
    use crate::client::{Client, Program, State};
    use crate::keyboard::mods;
    use crate::textedit::Editor;
    use ::tg::Event;
    use engine::chat_id;
    use std::time::{Duration, Instant};

    pub fn msg(chat: ::tg::ChatId, id: i32, out: bool, text: &str) -> ::tg::Msg {
        ::tg::Msg { chat, id, out, sender: if out { "Tu".into() } else { "Anna".into() }, sender_id: None, date: 1_764_590_400 + id as i64 * 60, edited: false, text: text.into(), spans: Vec::new(), links: Vec::new(), media: None, file: false, file_name: None, picture: None, sticker: false, video: None, reply_to: None, forwarded: None, audio: None, reactions: Vec::new(), service: false }
    }

    pub fn chat(id: i64, name: &str, unread: i32) -> ::tg::Chat {
        let id = ::tg::ChatId::user(id).unwrap();
        ::tg::Chat { id, name: name.into(), kind: ::tg::Kind::User, unread, pinned: false, muted: false, archived: false, contact: true, bot: false, status: ::tg::Status::Unknown, read_outbox: 0, read_inbox: 0, secret: false, last: Some(msg(id, 1, false, "ciao")) }
    }

    impl Tg {
        /// Feeds the window what the back end would say.
        pub fn feed(&mut self, e: ::tg::Event) {
            let mut out = Vec::new();
            self.engine.event(e, &mut out);
            for u in out {
                self.chats.apply(u);
            }
        }

    /// Types `text`, then selects its last word.
    pub fn test_type(&mut self, text: &str) {
        let e = self.editor();
        e.insert_text(text);
        e.key(0xff51, None, mods::CTRL | mods::SHIFT);
    }

    /// A few chats, the first open with a conversation, a reply pending,
    /// a message's menu open.
    pub fn test_chats(&mut self) {
        use ::tg::{Anchor, Span, Style};
        
        let mut list = vec![chat(1, "Anna Rossi", 0), chat(2, "Famiglia", 3), chat(3, "Notizie tech", 12), chat(4, "Bruno", 0)];
        list[1].kind = ::tg::Kind::Group;
        list[2].kind = ::tg::Kind::Channel;
        list[2].muted = true;
        list[2].last.as_mut().unwrap().text = "Nuova versione del kernel con il supporto a…".into();
        let a = list[0].id;
        self.feed(Event::Chats(list));
        let work = ::tg::Folder { id: 2, title: "Lavoro".into(), groups: true, ..Default::default() };
        let news = ::tg::Folder { id: 3, title: "Notizie".into(), broadcasts: true, ..Default::default() };
        self.feed(Event::Folders(vec![work, news]));
        self.chats.open_chat(chat_id(a));
        let mut m1 = msg(a, 1, false, "Ciao! Hai visto il documento che ti ho mandato ieri sera? C'è un passaggio in **grassetto** e del codice.");
        let b = m1.text.find("**").unwrap();
        m1.text = m1.text.replace("**", "");
        m1.spans = vec![Span { start: b, end: b + 9, style: Style::Bold }, Span { start: m1.text.find("codice").unwrap(), end: m1.text.find("codice").unwrap() + 6, style: Style::Code }];
        let mut m2 = msg(a, 2, true, "Sì, l'ho letto: va bene così. Lo giro anche a Bruno.");
        m2.reply_to = Some(1);
        m2.edited = true;
        let mut m3 = msg(a, 3, false, "");
        (m3.media, m3.file, m3.picture) = (Some("foto".into()), true, Some((640, 360)));
        let mut m4 = msg(a, 4, false, "Link: https://example.org");
        m4.spans = vec![Span { start: 6, end: 25, style: Style::Link }];
        m4.links = vec![Anchor { start: 6, end: 25, url: "https://example.org".into() }];
        self.feed(Event::History { chat: a, messages: vec![m1, m2, m3, m4], older: false });
        let rgba = (0..160 * 90).flat_map(|p| [(p % 160) as u8, 120, (p / 160 * 2) as u8, 255]).collect();
        self.feed(Event::Picture { chat: a, id: 3, picture: ::tg::Picture { width: 160, height: 90, rgba } });
        self.feed(Event::Status { chat: a, status: ::tg::Status::Online });
        self.feed(Event::ReadOutbox { chat: a, max_id: 1 });
        self.feed(Event::Typing { chat: ::tg::ChatId::user(2).unwrap(), who: None, doing: ::tg::Doing::Typing });
        self.chats.reply = Some(MsgId::new("4"));
        self.chats.open_menu(MsgId::new("4"), (700, 420));
        self.chats.menu.as_mut().unwrap().hover = Some(0);
    }

    /// A group's conversation: runs of messages from three people, one with
    /// a photo, a day change, a service message, a long one.
    pub fn test_group(&mut self) {
        
        let mut list = vec![chat(1, "Anna Rossi", 0), chat(2, "Famiglia", 3), chat(3, "Notizie tech", 12)];
        list[1].kind = ::tg::Kind::Group;
        (list[0].pinned, list[2].muted, list[2].unread) = (true, true, 0);
        let mut secret = chat(5, "Bruno", 1);
        secret.secret = true;
        list.push(secret);
        let g = list[1].id;
        self.feed(Event::Chats(list));
        self.chats.open_chat(chat_id(g));
        let people = [(11, "Marco Bianchi"), (12, "Giulia"), (13, "Zio Piero")];
        let said = |id: i32, who: Option<usize>, text: &str, t: i64| {
            let mut m = msg(g, id, who.is_none(), text);
            if let Some(w) = who {
                m.sender = people[w].1.into();
                m.sender_id = ::tg::ChatId::user(people[w].0);
            }
            m.date = 1_764_590_400 + t;
            m
        };
        let mut lunch = said(5, Some(2), "Va bene, porto il vino", 90_000);
        lunch.reactions = [("👍", 3, false), ("🔥", 1, true), ("😁", 12, false)].map(|(e, count, mine)| ::tg::Reaction { emoji: e.into(), count, mine }).to_vec();
        let mut messages = vec![
            said(1, Some(0), "Ciao a tutti, domenica pranzo da me?", 0),
            said(2, Some(0), "Porto io il dolce", 30),
            said(3, Some(1), "Io ci sono! A che ora? 😀🎉", 120),
            said(4, None, "Alle 13 va bene per tutti? Così abbiamo il tempo di fare con calma, senza correre.", 400),
            lunch,
        ];
        let mut svc = said(6, None, "ha fissato un messaggio", 90_100);
        (svc.service, svc.sender) = (true, "Giulia".into());
        messages.push(svc);
        let mut voice = said(7, Some(1), "", 90_200);
        voice.media = Some("messaggio vocale".into());
        voice.audio = Some(::tg::Audio { voice: true, seconds: 23, title: String::new(), waveform: (0..63).map(|i| ((i as f32 * 0.7).sin().abs() * 28.0) as u8 + 2).collect() });
        let mut mine = said(8, None, "", 90_260);
        mine.media = Some("messaggio vocale".into());
        mine.audio = Some(::tg::Audio { voice: true, seconds: 8, title: String::new(), waveform: (0..63).map(|i| ((i as f32 * 0.3).cos().abs() * 20.0) as u8 + 4).collect() });
        let mut song = said(9, Some(0), "", 90_300);
        song.media = Some("audio".into());
        song.audio = Some(::tg::Audio { voice: false, seconds: 213, title: "Nuvole — Quartetto".into(), waveform: Vec::new() });
        let mut sticker = said(10, Some(1), "", 90_400);
        (sticker.media, sticker.picture, sticker.sticker) = (Some("sticker 😀".into()), Some((512, 512)), true);
        let mut clip = said(12, Some(0), "Guarda che bel posto!", 90_500);
        (clip.media, clip.picture, clip.file, clip.video) = (Some("video".into()), Some((640, 360)), true, Some((47, false)));
        let mut mine_sticker = said(11, None, "", 90_450);
        (mine_sticker.media, mine_sticker.picture, mine_sticker.sticker) = (Some("sticker 👍".into()), Some((512, 512)), true);
        messages.extend([voice, mine, song, sticker, mine_sticker, clip]);
        self.feed(Event::History { chat: g, messages, older: false });
        let face = |hue: u8| ::tg::Picture { width: 80, height: 80, rgba: (0..80 * 80).flat_map(|p| [hue, (p % 80 * 3) as u8, (p / 80 * 3) as u8, 255]).collect() };
        let blob = |hue: u8| ::tg::Picture { width: 96, height: 96, rgba: (0..96 * 96).flat_map(|p| { let (x, y) = (p % 96 - 48, p / 96 - 48); if x * x + y * y < 2000 { [hue, 180, 90, 255] } else { [0, 0, 0, 0] } }).collect() };
        self.feed(Event::Picture { chat: g, id: 10, picture: blob(240) });
        self.feed(Event::Picture { chat: g, id: 11, picture: blob(60) });
        let scene = ::tg::Picture { width: 160, height: 90, rgba: (0..160 * 90).flat_map(|p| [40, (p / 160 * 2) as u8, 150 + (p % 160 / 3) as u8, 255]).collect() };
        self.feed(Event::Picture { chat: g, id: 12, picture: scene });
        self.feed(Event::Pinned { chat: g, msg: Some(said(1, Some(0), "Ciao a tutti, domenica pranzo da me?", 0)) });
        self.chats.toggle_audio(MsgId::new("7"));
        self.chats.player_event(crate::audio::PlayEvent::Started { total: 23.0 });
        self.chats.player_event(crate::audio::PlayEvent::Position(9.0));
        self.feed(Event::Avatar { chat: ::tg::ChatId::user(11).unwrap(), picture: face(200) });
        self.feed(Event::Avatar { chat: g, picture: face(40) });
    }

    /// A recording under way in the open chat.
    pub fn test_recording(&mut self) {
        let chat = self.chats.open.unwrap();
        let levels = (0..60).map(|i| ((i as f32 * 0.4).sin().abs() * 0.8).max(0.05)).collect();
        self.chats.recording = Some(store::Recording { chat, reply_to: None, secs: 7.3, levels });
    }

    /// Esc until no chat is open.
    pub fn test_close(&mut self) {
        while self.chats.open.is_some() {
            self.chats.key(0xff1b, Some(0xff1b), None, 0);
        }
    }

    pub fn test_step(&mut self, step: Session, error: Option<&str>) {
        self.set_step(step);
        self.error = error.map(str::to_string);
    }
    }

    /// Draws the tg window offscreen, as PNGs under `DAVIDE_APPS_SNAPSHOTS`
    /// (skipped when it is not set): the login, the chats, no chat open.
    #[test]
    fn snapshots() {
        let Some(out) = std::env::var_os("DAVIDE_APPS_SNAPSHOTS").map(std::path::PathBuf::from) else { return };
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Tg::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        let mut gpu = render::Renderer::new("/dev/dri/renderD128").ok();
        let mut shapes = ui::Shapes::new();
        a.request(Open { window: true });
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel(), (1100, 760));
        a.chat_configure(&mut s, 0, 1);
        let shots = [
            ("tg-login", Session::Login(LoginStep { prompt: "Password della verifica in due passaggi".into(), hint: "suggerimento: il gatto; Esc per cambiare numero".into(), secret: true }), Some("password errata"), "segreta 123"),
            ("tg", Session::Ready { name: "Davide Lancini".into() }, None, "Perfetto, ci vediamo"),
            ("tg-none", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-group", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-rec", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-drop", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-react", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-emoji", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-stars", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-search", Session::Ready { name: "Davide Lancini".into() }, None, "a"),
            ("tg-stickers", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-select", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-menu", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-scrolled", Session::Ready { name: "Davide Lancini".into() }, None, ""),
            ("tg-unread", Session::Ready { name: "Davide Lancini".into() }, None, ""),
        ];
        for (name, step, error, text) in shots {
            a.app.test_step(step, error);
            if name == "tg" {
                a.app.test_chats();
            }
            if name == "tg-none" {
                a.app.test_close();
            }
            if name == "tg-group" || name == "tg-rec" || name == "tg-drop" || name == "tg-react" || name == "tg-emoji" || name == "tg-stars" || name == "tg-search" || name == "tg-stickers" || name == "tg-select" || name == "tg-menu" || name == "tg-scrolled" || name == "tg-unread" {
                a.app.test_close();
                a.app.test_group();
            }
            if name == "tg-rec" {
                a.app.test_recording();
            }
            if name == "tg-react" {
                a.app.chats.picker = Some(store::Picker { msg: MsgId::new("5"), at: (640, 330), hover: 1 });
                a.app.chats.dropping = false;
                a.app.chats.note = None;
                a.app.chats.scroll = 4;
            }
            if name == "tg-search" {
                a.app.chats.stars_open = false;
                a.app.chats.dropping = false;
                a.app.chats.note = None;
                a.app.chats.focus_filter();
            }
            if name == "tg-select" {
                let c = &mut a.app.chats;
                (c.stars_open, c.dropping, c.note, c.focus, c.filter, c.stickers) = (false, false, None, Focus::Composer, Editor::new(), None);
                c.sel = Some(store::Sel { anchor: (MsgId::new("1"), 9), head: (MsgId::new("4"), 21) });
                c.scroll = 999;
            }
            if name == "tg-unread" {
                let c = &mut a.app.chats;
                (c.stars_open, c.dropping, c.note, c.focus, c.filter, c.stickers, c.sel, c.menu) = (false, false, None, Focus::Composer, Editor::new(), None, None, None);
                let g = c.open.unwrap();
                if let Some(h) = c.history.get_mut(&g) {
                    (h.unread_from, h.unread_n) = (Some(MsgId::new("3")), 3);
                }
                if let Some(x) = c.list.iter_mut().find(|x| x.id == g) {
                    x.unread = 3;
                }
                c.jump_unread = true;
            }
            if name == "tg-scrolled" {
                let c = &mut a.app.chats;
                (c.stars_open, c.dropping, c.note, c.focus, c.filter, c.stickers, c.sel, c.menu) = (false, false, None, Focus::Composer, Editor::new(), None, None, None);
                c.list.extend((10..24).map(|k| {
                    let mut x = crate::chatkit::model::Chat::new(k.to_string(), &format!("Chat {k}"));
                    x.last = Some(Preview { text: "ciao".into(), time: 1_764_590_460, sort: 1, mine: false, sender: "Anna".into(), service: false });
                    x
                }));
                c.scroll = 3;
                c.list_top = 1;
            }
            if name == "tg-menu" {
                let c = &mut a.app.chats;
                (c.stars_open, c.dropping, c.note, c.focus, c.filter, c.stickers, c.sel) = (false, false, None, Focus::Composer, Editor::new(), None, None);
                let g = c.open.unwrap();
                if let Some(m) = c.history.get_mut(&g).and_then(|h| h.messages.iter_mut().find(|m| m.id == MsgId::new("12"))) {
                    if let Some(a) = m.attach.as_mut() {
                        (a.name, a.label) = ("foto-12.jpg".into(), "foto".into());
                    }
                }
                c.open_menu(MsgId::new("12"), (560, 250));
                c.menu.as_mut().unwrap().hover = Some(4);
            }
            if name == "tg-stickers" {
                let c = &mut a.app.chats;
                (c.stars_open, c.dropping, c.note, c.focus, c.filter) = (false, false, None, Focus::Composer, Editor::new());
                a.app.feed(Event::StickerSets(vec![(::tg::Pack::Set { id: 1, access_hash: 1 }, "Gatti buffi".into()), (::tg::Pack::Set { id: 2, access_hash: 2 }, "Pepe the Frog".into())]));
                let c = &mut a.app.chats;
                c.toggle_stickers();
                let stickers: Vec<::tg::Sticker> = (0..11).map(|id| ::tg::Sticker { id, emoji: ["😀", "👍", "🔥"][id as usize % 3].into() }).collect();
                a.app.feed(Event::Stickers { pack: ::tg::Pack::Recent, stickers });
                let c = &mut a.app.chats;
                for id in 0..8 {
                    let (w, h) = (96u32, 96u32);
                    let rgba = (0..w * h).flat_map(|p| { let (x, y) = ((p % w) as i32 - 48, (p / w) as i32 - 48); if x * x + y * y < 2000 { [(id * 30) as u8, 180, 90, 255] } else { [0, 0, 0, 0] } }).collect();
                    c.sticker_pics.insert(id.to_string(), Pic::new(files::png::Image::new(w, h, rgba)));
                }
            }
            if name == "tg-stars" {
                a.app.chats.dropping = false;
                a.app.chats.note = None;
                let tx = |days: i64, amount: i64, what: &str, refund: bool| ::tg::StarTx { date: 1_764_590_400 - days * 86_400, amount, what: what.into(), refund, pending: false };
                let history = vec![tx(0, 500, "Acquisto · @PremiumBot", false), tx(1, -25, "reazione · Notizie tech", false), tx(3, -100, "regalo · Anna Rossi", false), tx(4, 100, "regalo · Anna Rossi", true), tx(9, 1000, "Acquisto · App Store", false)];
                a.app.feed(Event::Stars { balance: 1250, history });
                a.app.chats.stars_open = true;
            }
            if name == "tg-emoji" {
                a.app.chats.dropping = false;
                a.app.chats.note = None;
                a.app.chats.emojis = Some(panels::EmojiPanel { tab: 2, hover: 5 });
            }
            if name == "tg-drop" {
                a.app.chats.dropping = true;
                a.app.chats.note = Some("invio di relazione.pdf…".into());
            }
            a.chat_configure(&mut s, 0, 1);
            a.app.test_type(text);
            if name == "tg-scrolled" {
                // Half a row (and half an entry) past a whole one: both views cut a row at their edges.
                let c = &mut a.app.chats;
                let (h, e) = ((c.row_px / 2) as f32, (c.entry_px / 2) as f32);
                c.msgs.set(c.msgs.pos() + h);
                c.listed.set(c.listed.pos() + e);
                c.mirror_scroll();
                assert!(c.msgs_px().fract() == 0.0 && c.msgs_px() as i32 % c.row_px != 0, "scrolled by a part of a row");
            }
            let mut px = vec![0u32; 1100 * 760];
            a.draw_chat(&mut Canvas::new(&mut px, 1100, 760), surface, true);
            let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            std::fs::write(out.join(format!("{name}.png")), files::png::encode(1100, 760, &rgba, &[])).unwrap();
            // The GPU draws the same window: close to the CPU's, edge for edge.
            if let Some(r) = gpu.as_mut() {
                let target = r.create_target(1100, 760, 0).expect("target");
                r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
                a.draw_chat(&mut Canvas::gpu(ui::Brush::new(r, &mut shapes, 0, 0, 1100, 760), 1100, 760), surface, true);
                r.finish();
                let on_gpu = r.read_target(&target);
                r.destroy_target(target);
                let far = px.iter().zip(on_gpu.chunks(4)).filter(|(c, g)| (0..3).any(|k| (((**c >> (16 - 8 * k)) & 0xff) as i32 - g[k] as i32).abs() > 48)).count();
                let shot: Vec<u8> = on_gpu.chunks(4).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
                std::fs::write(out.join(format!("{name}-gpu.png")), files::png::encode(1100, 760, &shot, &[])).unwrap();
                assert!(far * 50 < px.len(), "{name}: {far} pixels differ a lot on the GPU");
            }
        }
    }

    fn t0_text() -> i64 {
        1_764_590_400 + 91_000
    }

    /// The file card, as it would be (`DAVIDE_APPS_SNAPSHOTS`): every state of the button.
    #[test]
    fn file_card_snapshot() {
        let Some(out) = std::env::var_os("DAVIDE_APPS_SNAPSHOTS").map(std::path::PathBuf::from) else { return };
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Tg::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        a.request(Open { window: true });
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel(), (1100, 760));
        a.chat_configure(&mut s, 0, 1);
        a.app.test_step(Session::Ready { name: "Davide Lancini".into() }, None);
        a.app.test_group();
        let g = a.app.chats.open.unwrap();
        a.app.chats.history.get_mut(&g).unwrap().messages.clear();
        a.app.chats.history.get_mut(&g).unwrap().unread_from = None;
        a.app.chats.jump_unread = false;
        a.app.chats.apply(Update::Message({ let mut m = Message::new(g, MsgId::new("100"), 99, t0_text(), "Ecco i documenti di cui parlavamo"); m.from = Sender { id: None, name: "Marco Bianchi".into(), mine: false }; m }));
        let t0 = t0_text() + 60;
        let card = |id: i32, out: bool, name: &str, mime: &str, size: u64, state: Transfer| {
            let mut m = Message::new(g, MsgId::new(id.to_string()), 100 + id as i64, t0 + id as i64 * 60, "");
            m.from = Sender { id: None, name: if out { "Tu".into() } else { "Marco Bianchi".into() }, mine: out };
            let mut f = Attachment::new(Kind::File);
            (f.name, f.mime, f.size, f.state) = (name.into(), mime.into(), size, state);
            m.attach = Some(f);
            m
        };
        for m in [
            card(101, false, "relazione-finale.pdf", "application/pdf", 1_300_000, Transfer::NotLoaded),
            card(102, true, "bilancio 2026.xlsx", "application/vnd.ms-excel", 48_000, Transfer::Ready("/x".into())),
            card(103, false, "registrazione-riunione-del-primo-dicembre-duemilaventicinque.mp4", "video/mp4", 84 << 20, Transfer::Downloading(Some(0.4))),
            card(104, false, "archivio.zip", "application/zip", 0, Transfer::Failed("rete".into())),
        ] {
            a.app.chats.apply(Update::Message(m));
        }
        a.app.chats.file_cards = true;
        let c = &mut a.app.chats;
        (c.stars_open, c.dropping, c.note, c.focus, c.filter, c.stickers, c.sel, c.menu) = (false, false, None, Focus::Composer, Editor::new(), None, None, None);
        a.chat_configure(&mut s, 0, 1);
        let mut px = vec![0u32; 1100 * 760];
        a.draw_chat(&mut Canvas::new(&mut px, 1100, 760), surface, true);
        let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
        std::fs::write(out.join("tg-card.png"), files::png::encode(1100, 760, &rgba, &[])).unwrap();
    }

    /// The cost of one frame of a glide: the whole window drawn, CPU target
    /// (the GPU's is batched shapes, cheaper still). Prints the mean.
    #[test]
    fn a_scrolling_frame_is_cheap() {
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Tg::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        a.request(Open { window: true });
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel(), (1100, 760));
        a.chat_configure(&mut s, 0, 1);
        a.app.test_step(Session::Ready { name: "Davide Lancini".into() }, None);
        a.app.test_group();
        a.chat_configure(&mut s, 0, 1);
        let mut px = vec![0u32; 1100 * 760];
        let frames = 60;
        let start = Instant::now();
        for f in 0..frames {
            a.app.chats.msgs.set((f * 3) as f32);
            a.app.chats.mirror_scroll();
            a.draw_chat(&mut Canvas::new(&mut px, 1100, 760), surface, true);
        }
        let mean = start.elapsed() / frames;
        let t = Instant::now();
        for _ in 0..frames {
            let _ = crate::chatkit::view::rows(&a.app.chats, 60, a.cell());
        }
        eprintln!("tg: of which laying the rows out {:?}", t.elapsed() / frames);
        eprintln!("tg: a frame of a scroll takes {mean:?} on the CPU");
        assert!(mean < Duration::from_millis(250), "{mean:?} a frame");
    }
}
