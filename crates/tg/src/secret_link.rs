//! The secret chats' dialogue with Telegram: asking for one, answering a
//! request, the key exchange, sending and receiving encrypted messages. The
//! arithmetic and the formats are in `secret.rs`.
//!
//! A secret chat has no `ChatId` of Telegram's: the window knows it by a
//! basic-group id far above any real one (`secret_chat_id`), so that every
//! map and command keyed by chat keeps working.

use std::path::Path;

use grammers_client::session::types::PeerKind;

use super::*;
use secret::{Action, Content, Entry, Phase};

/// Basic group ids go up to 999 999 999 999 and today's are near five billion.
const SECRET_BASE: i64 = 900_000_000_000;

/// The id the window knows a secret chat by.
pub fn secret_chat_id(id: i32) -> ChatId {
    ChatId::chat(SECRET_BASE + id as i64).expect("a chat id")
}

/// The secret chat's own id, if `chat` is one.
pub fn secret_of(chat: ChatId) -> Option<i32> {
    let bare = chat.bare_id()?;
    (chat.kind() == PeerKind::Chat && bare >= SECRET_BASE).then(|| (bare - SECRET_BASE) as i32)
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// A logged message as the window shows it.
fn message(chat: ChatId, name: &str, e: &Entry) -> Msg {
    Msg {
        chat,
        id: e.id,
        out: e.out,
        sender: if e.out { "Tu".into() } else { name.into() },
        sender_id: None,
        date: e.date,
        edited: false,
        text: e.text.clone(),
        spans: Vec::new(),
        links: Vec::new(),
        media: None,
        file: false,
        file_name: None,
        picture: None,
        sticker: false,
        video: None,
        reply_to: None,
        forwarded: None,
        audio: None,
        reactions: Vec::new(),
        service: false,
    }
}

/// Encrypts what `build` makes from the next sequence numbers (in, out),
/// and counts it as sent.
fn seal(c: &mut secret::Chat, build: impl FnOnce((i32, i32)) -> Vec<u8>) -> Result<Vec<u8>, String> {
    let key = *c.key().ok_or("la chat segreta non è ancora pronta")?;
    let payload = build(c.seq());
    c.raw_out += 1;
    Ok(secret::encrypt(&key, c.creator, &payload))
}

/// What arrived on the wire for `c`: decrypted, checked, logged under
/// `dir`, and what the window is to be told.
fn open(c: &mut secret::Chat, dir: &Path, data: &[u8], date: i64) -> Result<Vec<Event>, String> {
    let key = *c.key().ok_or("messaggio prima della chiave")?;
    // What the creator sent is read as the creator's.
    let payload = secret::decrypt(&key, !c.creator, data)?;
    let layered = secret::parse_layer(&payload).ok_or("messaggio cifrato che non si capisce")?;
    if !c.fits_parity(layered.out_seq_no) {
        return Err("numero di sequenza con la parità sbagliata: ignorato".into());
    }
    let theirs = layered.out_seq_no / 2;
    if theirs < c.raw_in {
        // Already seen.
        return Ok(Vec::new());
    }
    c.raw_in = theirs + 1;
    let chat = secret_chat_id(c.id);
    let mut events = Vec::new();
    match layered.content {
        Content::Text { random_id, text, .. } | Content::Media { random_id, text } => {
            let text = if text.is_empty() { "[allegato cifrato: non ancora supportato]".to_string() } else { text };
            let e = Entry { id: c.next_id, date, out: false, random_id, text };
            c.next_id += 1;
            if let Err(err) = secret::append(dir, c.id, &e) {
                log::error!(target: "tg", "secret chat {}: the received message was not stored: {err} ({err:?})", c.id);
            }
            events.push(Event::Message(message(chat, &c.name, &e)));
        }
        Content::Typing(on) => events.push(Event::Typing { chat, who: Some(chat), doing: if on { Doing::Typing } else { Doing::Stopped } }),
        Content::Read(ids) => {
            let read = secret::read_log(dir, c.id).into_iter().filter(|e| e.out && ids.contains(&e.random_id)).map(|e| e.id).max();
            events.extend(read.map(|max_id| Event::ReadOutbox { chat, max_id }));
        }
        Content::Layer(_) | Content::Deleted(_) | Content::Flushed | Content::Other => {}
    }
    Ok(events)
}

fn input_chat(c: &secret::Chat) -> tl::enums::InputEncryptedChat {
    tl::enums::InputEncryptedChat::Chat(tl::types::InputEncryptedChat { chat_id: c.id, access_hash: c.access_hash })
}

impl Link {
    fn secret(&self, id: i32) -> Option<secret::Chat> {
        self.secrets.lock().unwrap().get(&id).cloned()
    }

    fn secret_put(&self, c: secret::Chat) {
        if let Err(e) = secret::save_chat(&self.dir, &c) {
            self.out.send(Event::Error(format!("chat segreta: {e}")));
        }
        self.secrets.lock().unwrap().insert(c.id, c);
    }

    /// The group of numbers the key exchange runs on, checked, and the
    /// server's randomness to mix into ours.
    async fn dh(&self) -> Result<(secret::Group, Vec<u8>), String> {
        let config = self.client.invoke(&tl::functions::messages::GetDhConfig { version: 0, random_length: 256 }).await.map_err(|e| describe(&e))?;
        match config {
            tl::enums::messages::DhConfig::Config(c) => Ok((secret::Group::new(c.g, &c.p)?, c.random)),
            tl::enums::messages::DhConfig::NotModified(_) => Err("il server non ha mandato i numeri per la chiave".into()),
        }
    }

    /// Our secret chats, as entries of the chat list.
    pub(crate) fn secret_list(&self) -> Vec<chat::Chat> {
        let mut out: Vec<chat::Chat> = self
            .secrets
            .lock()
            .unwrap()
            .values()
            .map(|c| {
                let id = secret_chat_id(c.id);
                let last = secret::read_log(&self.dir, c.id).last().map(|e| message(id, &c.name, e));
                let name = if matches!(c.phase, Phase::Waiting(_)) { format!("{} (in attesa)", c.name) } else { c.name.clone() };
                chat::Chat { id, name, kind: Kind::User, unread: 0, pinned: false, muted: false, archived: false, contact: true, bot: false, status: Status::Unknown, read_outbox: 0, read_inbox: 0, secret: true, last }
            })
            .collect();
        out.sort_by_key(|c| std::cmp::Reverse(c.last.as_ref().map_or(0, |m| m.date)));
        out
    }

    /// Asks `user` for a secret chat.
    pub(crate) async fn secret_start(&self, user: ChatId, name: String) -> Result<(), String> {
        let (group, random) = self.dh().await?;
        let a = group.exponent(&random);
        let g_a = group.public_bytes(&a)?;
        let peer = self.peer(user).await?;
        let user_id = match tl::enums::InputPeer::from(peer) {
            tl::enums::InputPeer::User(u) => tl::enums::InputUser::User(tl::types::InputUser { user_id: u.user_id, access_hash: u.access_hash }),
            _ => return Err("le chat segrete si fanno con una persona".into()),
        };
        let random_id = i32::from_le_bytes(secret::random(4).try_into().unwrap());
        let chat = self.client.invoke(&tl::functions::messages::RequestEncryption { user_id, random_id, g_a }).await.map_err(|e| describe(&e))?;
        let tl::enums::EncryptedChat::Waiting(w) = chat else { return Err("il server non ha avviato la chat segreta".into()) };
        let p = group.p.to_bytes_be();
        self.secret_put(secret::Chat {
            id: w.id,
            access_hash: w.access_hash,
            partner: user.bare_id().unwrap_or(w.participant_id),
            name,
            creator: true,
            phase: Phase::Waiting(a.to_bytes_be()),
            raw_in: 0,
            raw_out: 0,
            next_id: 1,
            group: Some((group.g, p)),
        });
        self.out.send(Event::Note("chat segreta richiesta: aspetto che l'altro accetti".into()));
        self.chats().await;
        Ok(())
    }

    /// A change of a secret chat's state: a request to answer, the answer
    /// to ours (the key), or its end.
    pub(crate) async fn secret_update(&self, chat: tl::enums::EncryptedChat) {
        let result = match chat {
            tl::enums::EncryptedChat::Requested(r) => self.secret_accept(r).await,
            tl::enums::EncryptedChat::Chat(c) => self.secret_finish(c).await,
            tl::enums::EncryptedChat::Discarded(d) => {
                self.secret_forget(d.id);
                Ok(())
            }
            _ => Ok(()),
        };
        match result {
            Ok(()) => self.chats().await,
            Err(e) => self.out.send(Event::Error(format!("chat segreta: {e}"))),
        }
    }

    fn secret_forget(&self, id: i32) {
        self.secrets.lock().unwrap().remove(&id);
        secret::forget_chat(&self.dir, id);
        self.out.send(Event::Note("una chat segreta è stata chiusa dall'altro lato".into()));
    }

    /// The other side asked: answer with our half of the key.
    async fn secret_accept(&self, r: tl::types::EncryptedChatRequested) -> Result<(), String> {
        if self.secret(r.id).is_some() {
            return Ok(());
        }
        let me = self.me.get().and_then(|m| m.bare_id()).unwrap_or(0);
        let partner = if r.admin_id == me { r.participant_id } else { r.admin_id };
        let (group, random) = self.dh().await?;
        let b = group.exponent(&random);
        let g_b = group.public_bytes(&b)?;
        let key = group.key(&r.g_a, &b)?;
        let fingerprint = secret::fingerprint(&key);
        let accepted = self
            .client
            .invoke(&tl::functions::messages::AcceptEncryption { peer: tl::enums::InputEncryptedChat::Chat(tl::types::InputEncryptedChat { chat_id: r.id, access_hash: r.access_hash }), g_b, key_fingerprint: fingerprint })
            .await
            .map_err(|e| describe(&e))?;
        let tl::enums::EncryptedChat::Chat(c) = accepted else { return Err("il server non ha confermato la chat segreta".into()) };
        if c.key_fingerprint != fingerprint {
            return Err("l'impronta della chiave non corrisponde".into());
        }
        let name = match ChatId::user(partner) {
            Some(user) => match self.peer(user).await {
                Ok(p) => self.client.resolve_peer(p).await.map_err(|e| log::warn!(target: "tg", "secret chat: partner lookup failed: {e}")).ok().map(|p| chat::peer_name(&p)),
                Err(e) => {
                    log::warn!(target: "tg", "secret chat: partner not found: {e}");
                    None
                }
            },
            None => None,
        };
        let state = secret::Chat { id: r.id, access_hash: r.access_hash, partner, name: name.unwrap_or_else(|| format!("utente {partner}")), creator: false, phase: Phase::Ready(key), raw_in: 0, raw_out: 0, next_id: 1, group: None };
        let name = state.name.clone();
        self.secret_put(state);
        self.secret_notify_layer(r.id).await?;
        self.out.send(Event::Note(format!("chat segreta con {name}")));
        Ok(())
    }

    /// The other side answered ours: the key is ours too.
    async fn secret_finish(&self, c: tl::types::EncryptedChat) -> Result<(), String> {
        let Some(mut state) = self.secret(c.id) else { return Ok(()) };
        let Phase::Waiting(a) = state.phase.clone() else { return Ok(()) };
        let Some((g, p)) = state.group.clone() else { return Err("mancano i numeri della chiave".into()) };
        let group = secret::Group { g, p: num_bigint::BigUint::from_bytes_be(&p) };
        let key = group.key(&c.g_a_or_b, &num_bigint::BigUint::from_bytes_be(&a))?;
        if secret::fingerprint(&key) != c.key_fingerprint {
            self.secret_forget(c.id);
            return Err("l'impronta della chiave non corrisponde: chat chiusa".into());
        }
        (state.phase, state.group, state.access_hash) = (Phase::Ready(key), None, c.access_hash);
        self.secret_put(state);
        self.secret_notify_layer(c.id).await?;
        self.out.send(Event::Note("chat segreta pronta".into()));
        Ok(())
    }

    async fn secret_notify_layer(&self, id: i32) -> Result<(), String> {
        let random_id = i64::from_le_bytes(secret::random(8).try_into().unwrap());
        self.secret_send(id, random_id, true, |seq| secret::service_layer(random_id, Action::NotifyLayer, seq.0, seq.1)).await
    }

    /// Encrypts and sends what `build` makes from the sequence numbers
    /// (in, out), counting it as sent.
    async fn secret_send(&self, id: i32, random_id: i64, service: bool, build: impl FnOnce((i32, i32)) -> Vec<u8>) -> Result<(), String> {
        let (data, peer) = {
            let mut chats = self.secrets.lock().unwrap();
            let c = chats.get_mut(&id).ok_or("chat segreta sconosciuta")?;
            let data = seal(c, build)?;
            if let Err(e) = secret::save_chat(&self.dir, c) {
                log::error!(target: "tg", "secret chat {id}: the state was not saved: {e} ({e:?})");
            }
            (data, input_chat(c))
        };
        if service {
            self.client.invoke(&tl::functions::messages::SendEncryptedService { peer, random_id, data }).await.map_err(|e| describe(&e))?;
        } else {
            self.client.invoke(&tl::functions::messages::SendEncrypted { silent: false, peer, random_id, data }).await.map_err(|e| describe(&e))?;
        }
        Ok(())
    }

    /// Sends a text to a secret chat, and logs it.
    pub(crate) async fn secret_text(&self, chat: ChatId, text: String) -> Result<(), String> {
        let id = secret_of(chat).ok_or("non è una chat segreta")?;
        let random_id = i64::from_le_bytes(secret::random(8).try_into().unwrap());
        let entry = {
            let mut chats = self.secrets.lock().unwrap();
            let c = chats.get_mut(&id).ok_or("chat segreta sconosciuta")?;
            let e = Entry { id: c.next_id, date: now(), out: true, random_id, text: text.clone() };
            c.next_id += 1;
            e
        };
        self.secret_send(id, random_id, false, |seq| secret::text_layer(random_id, &text, seq.0, seq.1)).await?;
        let name = self.secret(id).map_or_else(String::new, |c| c.name);
        if let Err(e) = secret::append(&self.dir, id, &entry) {
            log::error!(target: "tg", "secret chat {id}: the sent message was not stored: {e} ({e:?})");
        }
        if let Some(c) = self.secrets.lock().unwrap().get(&id) {
            if let Err(e) = secret::save_chat(&self.dir, c) {
                log::error!(target: "tg", "secret chat {id}: the state was not saved: {e} ({e:?})");
            }
        }
        self.out.send(Event::Message(message(chat, &name, &entry)));
        Ok(())
    }

    /// A page of a secret chat's log: the last, or the one before `before`.
    pub(crate) fn secret_history(&self, chat: ChatId, before: Option<i32>) {
        let Some(id) = secret_of(chat) else { return };
        let name = self.secret(id).map_or_else(String::new, |c| c.name);
        let log: Vec<Entry> = secret::read_log(&self.dir, id).into_iter().filter(|e| before.is_none_or(|b| e.id < b)).collect();
        let page = log[log.len().saturating_sub(PAGE)..].iter().map(|e| message(chat, &name, e)).collect();
        self.out.send(Event::History { chat, messages: page, older: before.is_some() });
    }

    /// What arrived on the wire: decrypt, check, log, tell the window.
    pub(crate) async fn secret_incoming(&self, id: i32, data: Vec<u8>, date: i32) {
        if let Err(e) = self.secret_receive(id, &data, date as i64) {
            self.out.send(Event::Error(format!("chat segreta: {e}")));
        }
    }

    fn secret_receive(&self, id: i32, data: &[u8], date: i64) -> Result<(), String> {
        let mut state = self.secret(id).ok_or("messaggio per una chat segreta sconosciuta")?;
        let events = open(&mut state, &self.dir, data, date)?;
        self.secret_put(state);
        events.into_iter().for_each(|e| self.out.send(e));
        Ok(())
    }

    /// The other side read up to `max_date`: our messages by then are read.
    pub(crate) fn secret_read_marked(&self, id: i32, max_date: i64) {
        let read = secret::read_log(&self.dir, id).into_iter().filter(|e| e.out && e.date <= max_date).map(|e| e.id).max();
        if let Some(max_id) = read {
            self.out.send(Event::ReadOutbox { chat: secret_chat_id(id), max_id });
        }
    }

    pub(crate) async fn secret_read(&self, chat: ChatId) -> Result<(), String> {
        let Some(c) = secret_of(chat).and_then(|id| self.secret(id)) else { return Ok(()) };
        self.client.invoke(&tl::functions::messages::ReadEncryptedHistory { peer: input_chat(&c), max_date: now() as i32 }).await.map_err(|e| describe(&e))?;
        Ok(())
    }

    pub(crate) async fn secret_typing(&self, chat: ChatId) -> Result<(), String> {
        let Some(c) = secret_of(chat).and_then(|id| self.secret(id)) else { return Ok(()) };
        if c.key().is_some() {
            self.client.invoke(&tl::functions::messages::SetEncryptedTyping { peer: input_chat(&c), typing: true }).await.map_err(|e| describe(&e))?;
        }
        Ok(())
    }

    /// Ends a secret chat on both sides and forgets it here.
    pub(crate) async fn secret_close(&self, chat: ChatId) -> Result<(), String> {
        let Some(id) = secret_of(chat) else { return Ok(()) };
        if let Err(e) = self.client.invoke(&tl::functions::messages::DiscardEncryption { delete_history: true, chat_id: id }).await {
            log::warn!(target: "tg", "secret chat {id}: discard failed on the server: {e} ({e:?})");
        }
        self.secrets.lock().unwrap().remove(&id);
        secret::forget_chat(&self.dir, id);
        if let Err(e) = std::fs::remove_file(secret::store(&self.dir).join(format!("{id}.log"))) {
            log::warn!(target: "tg", "secret chat {id}: its history was not removed: {e}");
        }
        self.chats().await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (secret::Chat, secret::Chat) {
        let key = [7u8; 256];
        let chat = |creator| secret::Chat { id: 5, access_hash: 1, partner: 2, name: if creator { "Bruno".into() } else { "Anna".into() }, creator, phase: Phase::Ready(key), raw_in: 0, raw_out: 0, next_id: 1, group: None };
        (chat(true), chat(false))
    }

    fn send_text(from: &mut secret::Chat, text: &str, random_id: i64) -> Vec<u8> {
        seal(from, |seq| secret::text_layer(random_id, text, seq.0, seq.1)).unwrap()
    }

    #[test]
    fn two_sides_talk_in_turn_with_the_right_numbers() {
        let dir = std::env::temp_dir().join(format!("dwm-secret-link-{}", std::process::id()));
        let (mut creator, mut other) = pair();
        // The creator writes twice; the other reads both, in order.
        let (m1, m2) = (send_text(&mut creator, "uno", 1), send_text(&mut creator, "due è più lungo
e a capo", 2));
        let e1 = open(&mut other, &dir, &m1, 1_764_590_400).unwrap();
        let e2 = open(&mut other, &dir, &m2, 1_764_590_401).unwrap();
        let text = |e: &Event| match e {
            Event::Message(m) => (m.id, m.out, m.text.clone(), m.sender.clone()),
            _ => panic!("not a message"),
        };
        assert_eq!(text(&e1[0]), (1, false, "uno".into(), "Anna".into()));
        assert_eq!(text(&e2[0]).2, "due è più lungo
e a capo");
        assert_eq!((other.raw_in, creator.raw_out), (2, 2));
        // Numbers on the wire: the creator is odd, counting up; the other answers even, saying 2 were read.
        assert_eq!(creator.seq(), (0, 5));
        assert_eq!(other.seq(), (5, 0));
        let reply = send_text(&mut other, "ricevuto", 3);
        let e3 = open(&mut creator, &dir, &reply, 1_764_590_402).unwrap();
        assert_eq!(text(&e3[0]).2, "ricevuto");
        assert_eq!((creator.raw_in, other.raw_out), (1, 1));
        // A message seen twice counts once; what the sender wrote as itself is not read back as the other's.
        assert!(open(&mut other, &dir, &m1, 1_764_590_403).unwrap().is_empty());
        assert_eq!(secret::read_log(&dir, 5).len(), 2 + 1);
        assert!(open(&mut creator, &dir, &m1, 0).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn typing_and_read_marks_pass_between_the_sides() {
        let dir = std::env::temp_dir().join(format!("dwm-secret-link-r-{}", std::process::id()));
        let (mut creator, mut other) = pair();
        // The creator's message is logged as ours on its side: id and random id match the read mark.
        let sent = Entry { id: 1, date: 10, out: true, random_id: 42, text: "ciao".into() };
        secret::append(&dir, 5, &sent).unwrap();
        let typing = seal(&mut other, |s| secret::service_layer(1, Action::Typing(true), s.0, s.1)).unwrap();
        assert!(matches!(open(&mut creator, &dir, &typing, 0).unwrap()[..], [Event::Typing { doing: Doing::Typing, .. }]));
        let read = seal(&mut other, |s| secret::service_layer(2, Action::Read(vec![42, 43]), s.0, s.1)).unwrap();
        assert!(matches!(open(&mut creator, &dir, &read, 0).unwrap()[..], [Event::ReadOutbox { max_id: 1, .. }]));
        let layer = seal(&mut other, |s| secret::service_layer(3, Action::NotifyLayer, s.0, s.1)).unwrap();
        assert!(open(&mut creator, &dir, &layer, 0).unwrap().is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_chat_is_not_ready_before_its_key() {
        let (mut waiting, _) = pair();
        waiting.phase = Phase::Waiting(vec![1]);
        assert!(seal(&mut waiting, |_| Vec::new()).is_err());
        assert!(open(&mut waiting, Path::new("/nonexistent"), &[0; 64], 0).is_err());
    }

    #[test]
    fn secret_chats_have_their_own_ids() {
        let id = secret_chat_id(1234);
        assert_eq!(secret_of(id), Some(1234));
        assert_eq!(secret_of(ChatId::chat(1234).unwrap()), None);
        assert_eq!(secret_of(ChatId::user(1234).unwrap()), None);
        assert_eq!(secret_of(ChatId::channel(SECRET_BASE + 5).unwrap()), None);
    }
}
