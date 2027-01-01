//! wa, the WhatsApp client: the chat window of `chatkit` over the `wa` crate's
//! connection, behind its governor. `engine.rs` is the adapter; the window,
//! the drawing, the keys and the bus service are chatkit's.

pub mod engine;

pub use ::wa::autostart;
pub use engine::WaEngine;

pub use crate::chatkit::app::{ChatApp, Notice, Open, Want};

/// What `davide-wm msg wa-check` prints: whether the store is whole.
pub fn check_report() -> String {
    ::wa::check::report(&::wa::dir())
}

/// The wa window and its connection.
pub type Wa = ChatApp<WaEngine>;

pub mod service {
    //! wa's place on the session bus.
    pub use crate::chatkit::service::ChatBus;
    pub type WaBus = ChatBus<super::WaEngine>;
    pub const NAME: &str = "net.lancini.DavideWa";
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canvas::Canvas;
    use crate::chatkit::draw::panels;
    use crate::chatkit::engine::{Health, Paging, PageHow, Session, Update};
    use crate::chatkit::model::*;
    use crate::chatkit::store::{self, Focus};
    use crate::chatui::Scroller;
    use crate::client::{Client, Program, State};
    use std::time::Duration;

    fn chat(id: &str, name: &str, time: i64, last: &str, unread: u32) -> Chat {
        let mut c = Chat::new(id, name);
        c.kind = if id.ends_with("@g.us") { ChatKind::Group } else { ChatKind::Private };
        c.unread = unread;
        c.subtitle = if c.kind == ChatKind::Group { "gruppo".into() } else { engine::name_of(id) };
        c.last = Some(Preview { text: last.into(), time, sort: time * 1000, mine: false, sender: String::new(), service: false });
        c
    }

    fn msg(id: &str, chat: &str, from: &str, name: &str, time: i64, text: &str, mine: bool) -> Message {
        let mut m = Message::new(chat, id, time * 1000, time, text);
        m.from = Sender { id: (!from.is_empty()).then(|| PersonId::new(from)), name: if mine { "Tu".into() } else { name.into() }, mine };
        if mine {
            m.delivery = Some(Delivery::Sent);
        }
        m
    }

    fn history(chat: &str, msgs: Vec<Message>) -> Update {
        Update::History { chat: ChatId::new(chat), msgs, page: Paging { how: PageHow::Latest, at_end: true, at_start: true } }
    }

    /// Draws the window offscreen, as PNGs under `DAVIDE_APPS_SNAPSHOTS`
    /// (skipped when it is not set): the QR code, the chats, a group.
    #[test]
    fn snapshots() {
        let Some(out) = std::env::var_os("DAVIDE_APPS_SNAPSHOTS").map(std::path::PathBuf::from) else { return };
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = Client::with_stream(ours, Wa::default()).unwrap();
        (a.compositor, a.wm_base, a.shm) = (100, 101, 102);
        let mut s = State::default();
        a.request(Open { window: true });
        let surface = a.app.windows[0].surface;
        a.app.set_pending(a.app.windows[0].toplevel(), (1100, 760));
        a.chat_configure(&mut s, 0, 1);
        let now = 1_764_590_400;
        let mut anna = chat("39333111@s.whatsapp.net", "Anna Rossi", now - 60, "ci vediamo alle otto", 2);
        anna.pinned = true;
        let mut bruno = chat("39333222@s.whatsapp.net", "Bruno", now - 86400 * 3, "📷 Foto", 0);
        bruno.muted = true;
        let chats = vec![anna, chat("1203@g.us", "Famiglia", now - 3600, "Marco: domenica pranzo da me?", 0), bruno];
        let group = "1203@g.us";
        let mut face = Vec::new();
        for y in 0..48u32 {
            for x in 0..48u32 {
                face.extend_from_slice(&[(x * 5) as u8, 140, (y * 5) as u8, 255]);
            }
        }
        let picture = |w: u32, h: u32, hue: u8| {
            let mut rgba = Vec::new();
            for y in 0..h {
                for x in 0..w {
                    rgba.extend_from_slice(&[(x * 255 / w) as u8, (y * 255 / h) as u8, hue, 255]);
                }
            }
            Pic::new(files::png::Image::new(w, h, rgba))
        };
        let msgs = vec![
            msg("1", group, "39333111@s.whatsapp.net", "Anna", now - 90000, "Ciao a tutti!", false),
            msg("2", group, "39333444@s.whatsapp.net", "Marco", now - 3700, "domenica pranzo da me? Porto io il dolce, voi pensate al resto, ma sappiate che il forno è rotto", false),
            msg("3", group, "39333000@s.whatsapp.net", "", now - 3650, "Io ci sono 👍", true),
            msg("4", group, "39333111@s.whatsapp.net", "Anna", now - 3600, "Anch'io", false),
        ];
        let qr = Session::Qr("2@abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ,kkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkkk,yyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyyy,1".into());
        let shots = [("wa-qr", qr), ("wa-chats", Session::Ready { name: String::new() }), ("wa-group", Session::Ready { name: String::new() }), ("wa-limit", Session::Ready { name: String::new() }), ("wa-fault", Session::Ready { name: String::new() }), ("wa-menu", Session::Ready { name: String::new() }), ("wa-media", Session::Ready { name: String::new() }), ("wa-rec", Session::Ready { name: String::new() }), ("wa-panels", Session::Ready { name: String::new() }), ("wa-half", Session::Ready { name: String::new() })];
        let mut gpu = render::Renderer::new("/dev/dri/renderD128").ok();
        let mut shapes = ui::Shapes::new();
        for (name, step) in shots {
            a.app.step = step;
            let fresh = a.app.fresh_store_for_test();
            a.app.chats = fresh;
            let now_i = std::time::Instant::now();
            a.app.chats.apply(Update::Folders(engine::folders_for_test()));
            a.app.chats.apply(Update::Chats(chats.clone()));
            a.app.chats.apply(Update::Avatar { id: PersonId::new("39333111@s.whatsapp.net"), image: Pic::new(files::png::Image::new(48, 48, face.clone())) });
            if name == "wa-limit" {
                a.app.chats.apply(Update::Health(Health { limit: Some(("messaggi".into(), Duration::from_secs(40), true)), ..Health::default() }));
            }
            if name == "wa-fault" {
                a.app.chats.failure = Some(("limite messaggi: riprova tra 41 s".to_string(), now_i + Duration::from_secs(30)));
            }
            let open = !["wa-qr", "wa-chats"].contains(&name);
            if open {
                a.app.chats.open_chat(ChatId::new(group));
                a.app.chats.focus = Focus::Composer;
                a.app.chats.apply(history(group, msgs.clone()));
            }
            if name == "wa-menu" {
                a.app.chats.open_chat_menu(ChatId::new(group), (260, 150));
                a.app.chats.menu.as_mut().unwrap().hover = Some(1);
            }
            if name == "wa-rec" {
                a.app.chats.recording = Some(store::Recording { chat: ChatId::new(group), reply_to: None, secs: 7.0, levels: (0..60).map(|i| ((i as f32 * 0.4).sin().abs() * 0.8).max(0.05)).collect() });
                a.app.chats.dropping = true;
            }
            if name == "wa-half" {
                a.app.chats.list.extend((10..40).map(|k| chat(&format!("{k}@s.whatsapp.net"), &format!("Chat {k}"), now - 86400 * k as i64, "x", 0)));
            }
            if name == "wa-panels" {
                a.app.chats.emojis = Some(panels::EmojiPanel { tab: 0, hover: 3 });
                a.app.chats.apply(Update::StickerPacks(vec![StickerPack { id: "mine".into(), title: "Ricevuti".into() }]));
                let items: Vec<Sticker> = (0..5).map(|k| Sticker { id: format!("s{k}.webp"), emoji: String::new() }).collect();
                a.app.chats.apply(Update::Stickers { pack: "mine".into(), items });
                for k in 0..5 {
                    let mut rgba = Vec::new();
                    for y in 0..64u32 {
                        for x in 0..64u32 {
                            let inside = (x as i32 - 32).pow(2) + (y as i32 - 32).pow(2) < 900;
                            rgba.extend_from_slice(&if inside { [200, (k * 50) as u8, 80, 255] } else { [0, 0, 0, 0] });
                        }
                    }
                    a.app.chats.sticker_pics.insert(format!("s{k}.webp"), Pic::new(files::png::Image::new(64, 64, rgba)));
                }
                a.app.chats.stickers = Some(panels::StickerPanel { pack: 0, hover: 1, scroll: 0, list_top: 0 });
            }
            if name == "wa-media" {
                let t0 = 1_764_590_400i64;
                let attach = |kind: Kind, size: u64, mime: &str, name: &str, seconds: u32, dims: Option<(u32, u32)>, pic: Option<Pic>| {
                    let mut at = Attachment::new(kind);
                    (at.size, at.mime, at.name, at.seconds, at.dims, at.preview) = (size, mime.into(), name.into(), seconds, dims, pic);
                    at.waveform = (0..40).map(|i| ((i * 37) % 100) as u8).collect();
                    if at.name.is_empty() && at.kind == Kind::File {
                        at.label = "documento".into();
                    }
                    at
                };
                let mut ms = vec![
                    msg("m1", group, "39333111@s.whatsapp.net", "Anna", t0 - 900, "Il tramonto di ieri", false),
                    msg("m2", group, "39333444@s.whatsapp.net", "Marco", t0 - 800, "", false),
                    msg("m3", group, "39333000@s.whatsapp.net", "", t0 - 700, "", true),
                    msg("m4", group, "39333111@s.whatsapp.net", "Anna", t0 - 600, "", false),
                    msg("m5", group, "39333444@s.whatsapp.net", "Marco", t0 - 500, "una gif", false),
                    msg("m6", group, "39333000@s.whatsapp.net", "", t0 - 400, "ok, selezionato questo testo", true),
                ];
                ms[0].attach = Some(attach(Kind::Image, 245_000, "image/jpeg", "", 0, Some((1280, 720)), Some(picture(160, 90, 90))));
                ms[1].attach = Some(attach(Kind::Video, 4_500_000, "video/mp4", "", 23, Some((720, 1280)), Some(picture(90, 160, 200))));
                ms[2].attach = Some(attach(Kind::Voice, 31_000, "audio/ogg", "", 23, None, None));
                ms[3].attach = Some(attach(Kind::File, 1_300_000, "application/pdf", "relazione-finale.pdf", 0, None, None));
                ms[4].attach = Some(attach(Kind::Gif, 800_000, "video/mp4", "", 3, Some((320, 240)), Some(picture(80, 60, 30))));
                ms[5].reply = Some(Reply { id: Some(MsgId::new("m1")), who: "Anna".into(), text: "Il tramonto di ieri".into() });
                ms[5].delivery = Some(Delivery::Read);
                ms[4].reactions = vec![Reaction { emoji: "👍".into(), count: 2, mine: false }, Reaction { emoji: "❤️".into(), count: 1, mine: true }];
                a.app.chats.apply(history(group, ms));
                let m3 = MsgId::new("m3");
                a.app.chats.toggle_audio(m3);
                a.app.chats.player_event(crate::audio::PlayEvent::Started { total: 23.0 });
                a.app.chats.player_event(crate::audio::PlayEvent::Position(9.0));
                a.app.chats.sel = Some(store::Sel { anchor: (MsgId::new("m6"), 3), head: (MsgId::new("m6"), 14) });
                a.app.chats.note = Some("scarico il file…".into());
            }
            if name == "wa-half" {
                let ch = a.cell().1 as f32;
                a.app.chats.msgs = Scroller::new();
                a.app.chats.msgs.set_max(100.0 * ch);
                a.app.chats.msgs.set(1.5 * ch);
                a.app.chats.listed.set_max(300.0);
                a.app.chats.listed.set(30.0);
                a.app.chats.mirror_scroll();
            }
            a.chat_configure(&mut s, 0, 1);
            let mut px = vec![0u32; 1100 * 760];
            a.draw_chat(&mut Canvas::new(&mut px, 1100, 760), surface, true);
            let rgba: Vec<u8> = px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, 255]).collect();
            std::fs::write(out.join(format!("{name}.png")), files::png::encode(1100, 760, &rgba, &[])).unwrap();
            if let Some(r) = gpu.as_mut() {
                let target = r.create_target(1100, 760, 0).expect("target");
                r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
                a.draw_chat(&mut Canvas::gpu(ui::Brush::new(r, &mut shapes, 0, 0, 1100, 760), 1100, 760), surface, true);
                r.finish();
                let on_gpu = r.read_target(&target);
                r.destroy_target(target);
                let far = px.iter().zip(on_gpu.chunks(4)).filter(|(c, g)| (0..3).any(|k| (((**c >> (16 - 8 * k)) & 0xff) as i32 - g[k] as i32).abs() > 48)).count();
                assert!(far * 50 < px.len(), "{name}: {far} pixels differ a lot on the GPU");
            }
        }
    }
}
