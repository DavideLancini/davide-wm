//! Secret chats: conversations encrypted from end to end, which only the two
//! devices can read. This module is the part that needs no network: the
//! Diffie–Hellman arithmetic, MTProto 2.0's message encryption, the secret
//! layer's TL (written by hand: the library has no secret schema), and what a
//! chat keeps on disk. `lib.rs` runs the dialogue with Telegram.
//!
//! Layer 101 is what we announce: its `decryptedMessage#91cc4674` is the
//! form the other clients send us once they know it. The constructor ids
//! were checked against the CRC-32 of their schema lines (see the tests).

use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use grammers_crypto::aes::{ige_decrypt, ige_encrypt};
use num_bigint::BigUint;
use sha1::{Digest as _, Sha1};
use sha2::Sha256;

/// The layer we announce to the other side.
pub const LAYER: i32 = 101;

// ---- TL --------------------------------------------------------------------

mod id {
    pub const MESSAGE_LAYER: u32 = 0x1be3_1789;
    pub const MESSAGE: u32 = 0x91cc_4674;
    /// The same message as layer 73 sent it.
    pub const MESSAGE_73: u32 = 0x36b0_91de;
    pub const SERVICE: u32 = 0x7316_4160;
    pub const NOTIFY_LAYER: u32 = 0xf304_8883;
    pub const TYPING: u32 = 0xccb2_7641;
    pub const READ: u32 = 0x0c4f_40be;
    pub const DELETE: u32 = 0x6561_4304;
    pub const FLUSH: u32 = 0x6719_e45c;
    pub const MEDIA_EMPTY: u32 = 0x089f_5c4a;
    /// `sendMessageTypingAction` and `sendMessageCancelAction`.
    pub const TYPING_ACTION: u32 = 0x16bf_744e;
    pub const CANCEL_ACTION: u32 = 0xfd5e_c8f5;
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn u32(&mut self, v: u32) {
        self.0.extend(v.to_le_bytes());
    }

    fn i32(&mut self, v: i32) {
        self.0.extend(v.to_le_bytes());
    }

    fn i64(&mut self, v: i64) {
        self.0.extend(v.to_le_bytes());
    }

    /// TL `bytes`/`string`: a length (one byte, or 0xfe and three), the data,
    /// padding to four.
    fn bytes(&mut self, b: &[u8]) {
        if b.len() < 254 {
            self.0.push(b.len() as u8);
        } else {
            self.0.push(254);
            self.0.extend(&(b.len() as u32).to_le_bytes()[..3]);
        }
        self.0.extend(b);
        while !self.0.len().is_multiple_of(4) {
            self.0.push(0);
        }
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }

    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn bytes(&mut self) -> Option<&'a [u8]> {
        let first = *self.take(1)?.first()?;
        let len = if first < 254 {
            first as usize
        } else {
            let l = self.take(3)?;
            l[0] as usize | (l[1] as usize) << 8 | (l[2] as usize) << 16
        };
        let data = self.take(len)?;
        // The padding makes the whole a multiple of four.
        let used = if first < 254 { 1 + len } else { 4 + len };
        self.take((4 - used % 4) % 4)?;
        Some(data)
    }

    fn string(&mut self) -> Option<String> {
        self.bytes().map(|b| String::from_utf8_lossy(b).into_owned())
    }
}

/// What a decrypted layer message carries.
#[derive(Debug, PartialEq)]
pub enum Content {
    Text { random_id: i64, text: String, ttl: i32 },
    /// A message with a file or another kind of media, which we cannot show.
    Media { random_id: i64, text: String },
    /// The other side's layer.
    Layer(i32),
    Typing(bool),
    /// Our messages with these random ids were read.
    Read(Vec<i64>),
    Deleted(Vec<i64>),
    Flushed,
    /// Something else: a service message of no use to us, or a form we do not know.
    Other,
}

/// A decrypted `decryptedMessageLayer`.
#[derive(Debug, PartialEq)]
pub struct Layered {
    pub layer: i32,
    /// The sender's counts: what it sent so far, and what it has received.
    pub out_seq_no: i32,
    pub in_seq_no: i32,
    pub content: Content,
}

fn read_ids(r: &mut Reader) -> Option<Vec<i64>> {
    if r.u32()? != 0x1cb5_c415 {
        return None;
    }
    let n = r.u32()?;
    (0..n.min(10_000)).map(|_| r.i64()).collect()
}

/// Parses a decrypted payload (the TL after the length prefix).
pub fn parse_layer(payload: &[u8]) -> Option<Layered> {
    let mut r = Reader { b: payload, at: 0 };
    if r.u32()? != id::MESSAGE_LAYER {
        return None;
    }
    let _random_bytes = r.bytes()?;
    let (layer, in_seq_no, out_seq_no) = (r.i32()?, r.i32()?, r.i32()?);
    let content = match r.u32()? {
        id::MESSAGE | id::MESSAGE_73 => {
            let flags = r.u32()?;
            let (random_id, ttl, text) = (r.i64()?, r.i32()?, r.string()?);
            if flags & (1 << 9) != 0 {
                match r.u32()? {
                    id::MEDIA_EMPTY => Content::Text { random_id, text, ttl },
                    _ => Content::Media { random_id, text },
                }
            } else {
                Content::Text { random_id, text, ttl }
            }
        }
        id::SERVICE => {
            let _random_id = r.i64()?;
            match r.u32()? {
                id::NOTIFY_LAYER => Content::Layer(r.i32()?),
                id::TYPING => Content::Typing(r.u32()? != id::CANCEL_ACTION),
                id::READ => Content::Read(read_ids(&mut r)?),
                id::DELETE => Content::Deleted(read_ids(&mut r)?),
                id::FLUSH => Content::Flushed,
                _ => Content::Other,
            }
        }
        _ => Content::Other,
    };
    Some(Layered { layer, out_seq_no, in_seq_no, content })
}

fn layer_header(w: &mut Writer, in_seq_no: i32, out_seq_no: i32) {
    w.u32(id::MESSAGE_LAYER);
    // Random bytes of the sender's choice, at least 15.
    w.bytes(&random(16));
    w.i32(LAYER);
    w.i32(in_seq_no);
    w.i32(out_seq_no);
}

/// A text message as a `decryptedMessageLayer`.
pub fn text_layer(random_id: i64, text: &str, in_seq_no: i32, out_seq_no: i32) -> Vec<u8> {
    let mut w = Writer::default();
    layer_header(&mut w, in_seq_no, out_seq_no);
    w.u32(id::MESSAGE);
    // No flags: no media, no entities, no reply.
    w.u32(0);
    w.i64(random_id);
    w.i32(0);
    w.bytes(text.as_bytes());
    w.0
}

/// A service message (`notifyLayer`, typing, read) as a `decryptedMessageLayer`.
pub fn service_layer(random_id: i64, action: Action, in_seq_no: i32, out_seq_no: i32) -> Vec<u8> {
    let mut w = Writer::default();
    layer_header(&mut w, in_seq_no, out_seq_no);
    w.u32(id::SERVICE);
    w.i64(random_id);
    match action {
        Action::NotifyLayer => {
            w.u32(id::NOTIFY_LAYER);
            w.i32(LAYER);
        }
        Action::Typing(on) => {
            w.u32(id::TYPING);
            w.u32(if on { id::TYPING_ACTION } else { id::CANCEL_ACTION });
        }
        Action::Read(ids) => {
            w.u32(id::READ);
            w.u32(0x1cb5_c415);
            w.u32(ids.len() as u32);
            ids.iter().for_each(|i| w.i64(*i));
        }
    }
    w.0
}

/// A service message we send.
pub enum Action {
    NotifyLayer,
    Typing(bool),
    Read(Vec<i64>),
}

// ---- cryptography -------------------------------------------------------------

/// Random bytes from the system.
pub fn random(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    if let Err(e) = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)) {
        // Without randomness there is no secret to keep.
        panic!("no randomness: {e}");
    }
    b
}

/// The key the two sides end up with, as 256 bytes.
pub type Key = [u8; 256];

/// A key's fingerprint: the last 64 bits of its SHA-1.
pub fn fingerprint(key: &Key) -> i64 {
    let sha = Sha1::digest(key);
    i64::from_le_bytes(sha[12..20].try_into().unwrap())
}

/// A big number as exactly 256 bytes, zeros first.
fn pad256(n: &BigUint) -> Vec<u8> {
    let b = n.to_bytes_be();
    let mut out = vec![0u8; 256usize.saturating_sub(b.len())];
    out.extend(b);
    out
}

/// The numbers a key exchange runs on: the group, from the server.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub g: u32,
    pub p: BigUint,
}

impl Group {
    /// Checks the server's `g` and `p` as the protocol asks: a 2048-bit safe
    /// prime and a generator of the right residue class.
    pub fn new(g: i32, p: &[u8]) -> Result<Group, String> {
        let p = BigUint::from_bytes_be(p);
        if p.bits() != 2048 {
            return Err("il numero primo del server non è di 2048 bit".into());
        }
        if !(2..=7).contains(&g) {
            return Err("generatore non valido".into());
        }
        if !grammers_crypto::check_dh_prime(&p, g).map_err(|e| e.to_string())? {
            return Err("il numero del server non è un primo sicuro".into());
        }
        Ok(Group { g: g as u32, p })
    }

    /// A public value of ours is in the range the protocol allows.
    pub fn in_range(&self, x: &BigUint) -> bool {
        let one = BigUint::from(1u8);
        let margin = one.clone() << (2048 - 64);
        *x > one && *x < &self.p - &one && *x > margin && *x < &self.p - &margin
    }

    /// A new secret exponent, from our randomness mixed with the server's.
    pub fn exponent(&self, server_random: &[u8]) -> BigUint {
        let mut a = random(256);
        a.iter_mut().zip(server_random.iter().cycle()).for_each(|(a, s)| *a ^= s);
        BigUint::from_bytes_be(&a)
    }

    /// g^a mod p.
    pub fn public(&self, a: &BigUint) -> BigUint {
        BigUint::from(self.g).modpow(a, &self.p)
    }

    /// The shared key from the other side's public value and our exponent.
    pub fn key(&self, theirs: &[u8], a: &BigUint) -> Result<Key, String> {
        let theirs = BigUint::from_bytes_be(theirs);
        if !self.in_range(&theirs) {
            return Err("il valore pubblico dell'altro lato non è valido".into());
        }
        pad256(&theirs.modpow(a, &self.p)).try_into().map_err(|_| "chiave di lunghezza errata".to_string())
    }

    pub fn public_bytes(&self, a: &BigUint) -> Result<Vec<u8>, String> {
        let public = self.public(a);
        if !self.in_range(&public) {
            return Err("valore pubblico fuori dai limiti".into());
        }
        Ok(pad256(&public))
    }
}

/// The AES key and IV for a message: `x` is 0 for what the chat's creator
/// sends, 8 for what the other side does.
fn keys(key: &Key, msg_key: &[u8], x: usize) -> ([u8; 32], [u8; 32]) {
    let a = Sha256::digest([msg_key, &key[x..x + 36]].concat());
    let b = Sha256::digest([&key[40 + x..40 + x + 36], msg_key].concat());
    let aes_key = [&a[0..8], &b[8..24], &a[24..32]].concat();
    let aes_iv = [&b[0..8], &a[8..24], &b[24..32]].concat();
    (aes_key.try_into().unwrap(), aes_iv.try_into().unwrap())
}

/// Encrypts a payload: the fingerprint, the message key and the sealed
/// length, payload and padding. `from_creator` says whose message it is.
pub fn encrypt(key: &Key, from_creator: bool, payload: &[u8]) -> Vec<u8> {
    let x = if from_creator { 0 } else { 8 };
    let mut plain = (payload.len() as u32).to_le_bytes().to_vec();
    plain.extend(payload);
    // 12 to 1024 bytes of padding, to a multiple of 16.
    let mut pad = 12 + (random(1)[0] as usize % 32);
    while !(plain.len() + pad).is_multiple_of(16) {
        pad += 1;
    }
    plain.extend(random(pad));
    let large = Sha256::digest([&key[88 + x..88 + x + 32], plain.as_slice()].concat());
    let msg_key = &large[8..24];
    let (k, iv) = keys(key, msg_key, x);
    ige_encrypt(&mut plain, &k, &iv);
    let mut out = fingerprint(key).to_le_bytes().to_vec();
    out.extend(msg_key);
    out.extend(plain);
    out
}

/// Decrypts what `encrypt` makes, from the creator or from the other side.
pub fn decrypt(key: &Key, from_creator: bool, data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 8 + 16 + 16 || !(data.len() - 24).is_multiple_of(16) {
        return Err("messaggio cifrato troppo corto".into());
    }
    if i64::from_le_bytes(data[..8].try_into().unwrap()) != fingerprint(key) {
        return Err("impronta della chiave diversa".into());
    }
    let x = if from_creator { 0 } else { 8 };
    let (msg_key, body) = (&data[8..24], &data[24..]);
    let (k, iv) = keys(key, msg_key, x);
    let mut plain = body.to_vec();
    ige_decrypt(&mut plain, &k, &iv);
    let large = Sha256::digest([&key[88 + x..88 + x + 32], plain.as_slice()].concat());
    if &large[8..24] != msg_key {
        return Err("messaggio alterato: la chiave del messaggio non corrisponde".into());
    }
    let len = u32::from_le_bytes(plain[..4].try_into().unwrap()) as usize;
    let padding = plain.len().checked_sub(4 + len).ok_or("lunghezza del messaggio errata")?;
    if !(12..=1024).contains(&padding) {
        return Err("riempimento del messaggio errato".into());
    }
    Ok(plain[4..4 + len].to_vec())
}

// ---- what a chat keeps ----------------------------------------------------------

/// Where a chat is in its life.
#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Phase {
    /// We asked; the other side has not answered. Holds our secret exponent.
    Waiting(Vec<u8>),
    Ready(Key),
}

/// A secret chat's state, kept in `secret/<id>.state`.
#[derive(Clone, Debug, PartialEq)]
pub struct Chat {
    pub id: i32,
    pub access_hash: i64,
    /// The other person's user id and name.
    pub partner: i64,
    pub name: String,
    /// We started it.
    pub creator: bool,
    pub phase: Phase,
    /// What we received and what we sent, counted as the protocol asks.
    pub raw_in: i32,
    pub raw_out: i32,
    /// The next id to give a message, for the window's sake.
    pub next_id: i32,
    /// The group's `g` and `p` (while waiting).
    pub group: Option<(u32, Vec<u8>)>,
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::new(), |mut s, x| {
        let _ = write!(s, "{x:02x}");
        s
    })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect()
}

impl Chat {
    /// Our `out_seq_no` for the next message and the `in_seq_no` to go with
    /// it: twice the counts, with the creator odd on the way out.
    pub fn seq(&self) -> (i32, i32) {
        let x = i32::from(self.creator);
        (2 * self.raw_in + (1 - x), 2 * self.raw_out + x)
    }

    /// The sender's side of a seq number we received: whether `out_seq_no`
    /// has the parity of the other side's messages.
    pub fn fits_parity(&self, out_seq_no: i32) -> bool {
        (out_seq_no & 1) == i32::from(!self.creator)
    }

    pub fn key(&self) -> Option<&Key> {
        match &self.phase {
            Phase::Ready(k) => Some(k),
            Phase::Waiting(_) => None,
        }
    }

    pub fn encode(&self) -> String {
        let mut s = format!("id={}\naccess_hash={}\npartner={}\nname={}\ncreator={}\nin={}\nout={}\nnext={}\n", self.id, self.access_hash, self.partner, self.name.replace('\n', " "), u8::from(self.creator), self.raw_in, self.raw_out, self.next_id);
        match &self.phase {
            Phase::Waiting(a) => {
                let _ = writeln!(s, "phase=waiting\na={}", hex(a));
                if let Some((g, p)) = &self.group {
                    let _ = writeln!(s, "g={g}\np={}", hex(p));
                }
            }
            Phase::Ready(k) => {
                let _ = writeln!(s, "phase=ready\nkey={}", hex(k));
            }
        }
        s
    }

    pub fn decode(text: &str) -> Option<Chat> {
        let field = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('='));
        let phase = match field("phase")? {
            "ready" => Phase::Ready(unhex(field("key")?)?.try_into().ok()?),
            _ => Phase::Waiting(unhex(field("a")?)?),
        };
        Some(Chat {
            id: field("id")?.parse().ok()?,
            access_hash: field("access_hash")?.parse().ok()?,
            partner: field("partner")?.parse().ok()?,
            name: field("name")?.to_string(),
            creator: field("creator")? == "1",
            phase,
            raw_in: field("in")?.parse().ok()?,
            raw_out: field("out")?.parse().ok()?,
            next_id: field("next")?.parse().ok()?,
            group: field("g").and_then(|g| Some((g.parse().ok()?, unhex(field("p")?)?))),
        })
    }
}

/// One message of a chat's log.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: i32,
    pub date: i64,
    pub out: bool,
    pub random_id: i64,
    pub text: String,
}

impl Entry {
    fn encode(&self) -> String {
        let text = self.text.replace('\\', "\\\\").replace('\n', "\\n").replace('\t', "\\t");
        format!("{}\t{}\t{}\t{}\t{text}\n", self.id, self.date, u8::from(self.out), self.random_id)
    }

    fn decode(line: &str) -> Option<Entry> {
        let mut f = line.splitn(5, '\t');
        let (id, date, out, random_id, text) = (f.next()?, f.next()?, f.next()?, f.next()?, f.next()?);
        let mut plain = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            match (c, c == '\\') {
                (_, true) => match chars.next()? {
                    'n' => plain.push('\n'),
                    't' => plain.push('\t'),
                    other => plain.push(other),
                },
                _ => plain.push(c),
            }
        }
        Some(Entry { id: id.parse().ok()?, date: date.parse().ok()?, out: out == "1", random_id: random_id.parse().ok()?, text: plain })
    }
}

/// The secret chats' directory under `dir`, private to the owner.
pub fn store(dir: &Path) -> PathBuf {
    dir.join("secret")
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    std::io::Write::write_all(&mut f, text.as_bytes())?;
    std::fs::rename(&tmp, path)
}

pub fn save_chat(dir: &Path, chat: &Chat) -> std::io::Result<()> {
    write_private(&store(dir).join(format!("{}.state", chat.id)), &chat.encode())
}

/// The chats saved, not the ones the other side closed.
pub fn load_chats(dir: &Path) -> Vec<Chat> {
    let Ok(read) = std::fs::read_dir(store(dir)) else { return Vec::new() };
    let mut chats: Vec<Chat> = read.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "state")).filter_map(|e| Chat::decode(&std::fs::read_to_string(e.path()).ok()?)).collect();
    chats.sort_by_key(|c| c.id);
    chats
}

pub fn forget_chat(dir: &Path, id: i32) {
    let _ = std::fs::remove_file(store(dir).join(format!("{id}.state")));
}

/// Appends a message to a chat's log.
pub fn append(dir: &Path, chat: i32, e: &Entry) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::create_dir_all(store(dir))?;
    let mut f = std::fs::OpenOptions::new().append(true).create(true).mode(0o600).open(store(dir).join(format!("{chat}.log")))?;
    f.write_all(e.encode().as_bytes())
}

/// A chat's messages, oldest first.
pub fn read_log(dir: &Path, chat: i32) -> Vec<Entry> {
    std::fs::read_to_string(store(dir).join(format!("{chat}.log"))).map(|t| t.lines().filter_map(Entry::decode).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// TL's id for a constructor: the CRC-32 of its line, `bytes` written
    /// `string` and `Vector<x>` as `Vector x`.
    fn crc(line: &str) -> u32 {
        let mut s = line.replace(":bytes", ":string");
        while let (Some(a), Some(b)) = (s.find("Vector<"), s.find('>')) {
            let inner = s[a + 7..b].to_string();
            s.replace_range(a..=b, &format!("Vector {inner}"));
        }
        // CRC-32 (IEEE), bit by bit.
        let mut crc = 0xffff_ffffu32;
        for byte in s.bytes() {
            crc ^= byte as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    #[test]
    fn the_constructor_ids_are_those_of_the_secret_schema() {
        let lines = [
            (id::MESSAGE_LAYER, "decryptedMessageLayer random_bytes:bytes layer:int in_seq_no:int out_seq_no:int message:DecryptedMessage = DecryptedMessageLayer"),
            (id::MESSAGE, "decryptedMessage flags:# random_id:long ttl:int message:string media:flags.9?DecryptedMessageMedia entities:flags.7?Vector<MessageEntity> via_bot_name:flags.11?string reply_to_random_id:flags.3?long grouped_id:flags.17?long = DecryptedMessage"),
            (id::MESSAGE_73, "decryptedMessage flags:# random_id:long ttl:int message:string media:flags.9?DecryptedMessageMedia entities:flags.7?Vector<MessageEntity> via_bot_name:flags.11?string reply_to_random_id:flags.3?long = DecryptedMessage"),
            (id::SERVICE, "decryptedMessageService random_id:long action:DecryptedMessageAction = DecryptedMessage"),
            (id::NOTIFY_LAYER, "decryptedMessageActionNotifyLayer layer:int = DecryptedMessageAction"),
            (id::TYPING, "decryptedMessageActionTyping action:SendMessageAction = DecryptedMessageAction"),
            (id::READ, "decryptedMessageActionReadMessages random_ids:Vector<long> = DecryptedMessageAction"),
            (id::DELETE, "decryptedMessageActionDeleteMessages random_ids:Vector<long> = DecryptedMessageAction"),
            (id::FLUSH, "decryptedMessageActionFlushHistory = DecryptedMessageAction"),
            (id::MEDIA_EMPTY, "decryptedMessageMediaEmpty = DecryptedMessageMedia"),
            (id::TYPING_ACTION, "sendMessageTypingAction = SendMessageAction"),
            (id::CANCEL_ACTION, "sendMessageCancelAction = SendMessageAction"),
        ];
        for (id, line) in lines {
            assert_eq!(crc(line), id, "{line}");
        }
    }

    #[test]
    fn tl_bytes_round_trip_at_the_length_limits() {
        for n in [0usize, 1, 3, 4, 253, 254, 255, 1000] {
            let data = vec![7u8; n];
            let mut w = Writer::default();
            w.bytes(&data);
            assert_eq!(w.0.len() % 4, 0);
            w.i32(99);
            let mut r = Reader { b: &w.0, at: 0 };
            assert_eq!(r.bytes().unwrap(), &data[..], "{n}");
            assert_eq!(r.i32(), Some(99));
        }
    }

    #[test]
    fn layer_messages_round_trip() {
        let text = text_layer(1234, "ciao è tutto ok 😀", 5, 3);
        let l = parse_layer(&text).unwrap();
        assert_eq!((l.layer, l.in_seq_no, l.out_seq_no), (LAYER, 5, 3));
        assert_eq!(l.content, Content::Text { random_id: 1234, text: "ciao è tutto ok 😀".into(), ttl: 0 });
        for (action, want) in [
            (Action::NotifyLayer, Content::Layer(LAYER)),
            (Action::Typing(true), Content::Typing(true)),
            (Action::Typing(false), Content::Typing(false)),
            (Action::Read(vec![1, -2, 3]), Content::Read(vec![1, -2, 3])),
        ] {
            assert_eq!(parse_layer(&service_layer(9, action, 0, 1)).unwrap().content, want);
        }
        assert!(parse_layer(b"not a layer message").is_none());
        // The layer-73 form of a message parses too, and media is told from text.
        let mut w = Writer::default();
        layer_header(&mut w, 0, 1);
        w.u32(id::MESSAGE_73);
        w.u32(1 << 9);
        w.i64(5);
        w.i32(0);
        w.bytes(b"con foto");
        w.u32(0xf1fa_8d78);
        assert_eq!(parse_layer(&w.0).unwrap().content, Content::Media { random_id: 5, text: "con foto".into() });
    }

    /// A small group stands in for the server's 2048-bit one in the tests
    /// that only need the arithmetic.
    fn session_keys() -> (Key, Key) {
        // The real group of the protocol would take seconds to find a safe prime
        // for: the 2048-bit MODP group of RFC 3526 is one.
        let p = unhex(concat!(
            "ffffffffffffffffc90fdaa22168c234c4c6628b80dc1cd129024e088a67cc74020bbea63b139b22514a08798e3404dd",
            "ef9519b3cd3a431b302b0a6df25f14374fe1356d6d51c245e485b576625e7ec6f44c42e9a637ed6b0bff5cb6f406b7ed",
            "ee386bfb5a899fa5ae9f24117c4b1fe649286651ece45b3dc2007cb8a163bf0598da48361c55d39a69163fa8fd24cf5f",
            "83655d23dca3ad961c62f356208552bb9ed529077096966d670c354e4abc9804f1746c08ca18217c32905e462e36ce3b",
            "e39e772c180e86039b2783a2ec07a28fb5c55df06f4c52c9de2bcbf6955817183995497cea956ae515d2261898fa0510",
            "15728e5a8aacaa68ffffffffffffffff"
        ))
        .unwrap();
        // The group passes the checks the server's must pass.
        let group = Group::new(2, &p).expect("RFC 3526 group 14");
        let (a, b) = (group.exponent(&random(256)), group.exponent(&random(256)));
        let (ga, gb) = (group.public_bytes(&a).unwrap(), group.public_bytes(&b).unwrap());
        (group.key(&gb, &a).unwrap(), group.key(&ga, &b).unwrap())
    }

    #[test]
    fn both_sides_reach_the_same_key_and_fingerprint() {
        let (ka, kb) = session_keys();
        assert_eq!(ka, kb);
        assert_eq!(fingerprint(&ka), fingerprint(&kb));
        assert_ne!(ka, [0u8; 256]);
    }

    #[test]
    fn messages_decrypt_on_the_other_side_and_only_there() {
        let (key, _) = session_keys();
        let payload = text_layer(77, "segreto", 0, 1);
        // The creator's message opens as the creator's, not as the other side's.
        let sealed = encrypt(&key, true, &payload);
        assert_eq!(decrypt(&key, true, &sealed).unwrap(), payload);
        assert!(decrypt(&key, false, &sealed).is_err());
        let back = encrypt(&key, false, &payload);
        assert_eq!(decrypt(&key, false, &back).unwrap(), payload);
        // Altered, truncated, another key: refused.
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(decrypt(&key, true, &bad).is_err());
        assert!(decrypt(&key, true, &sealed[..sealed.len() - 16]).is_err());
        let mut other = key;
        other[0] ^= 1;
        assert!(decrypt(&other, true, &sealed).is_err());
        // The layout: fingerprint, message key, a multiple of 16 sealed.
        assert_eq!((sealed.len() - 24) % 16, 0);
        assert_eq!(&sealed[..8], &fingerprint(&key).to_le_bytes());
    }

    #[test]
    fn the_group_checks_what_the_server_sends() {
        assert!(Group::new(2, &[1, 2, 3]).is_err());
        let group = Group { g: 2, p: BigUint::from(23u8) };
        // Small values are out of range: the exchange refuses them.
        assert!(!group.in_range(&BigUint::from(5u8)));
    }

    #[test]
    fn sequence_numbers_have_the_parity_of_their_side() {
        let mut c = Chat { id: 1, access_hash: 2, partner: 3, name: "Anna".into(), creator: true, phase: Phase::Ready([1; 256]), raw_in: 2, raw_out: 4, next_id: 1, group: None };
        // The creator sends odd, counting its own messages, and says how many it got (even).
        assert_eq!(c.seq(), (4, 9));
        assert!(c.fits_parity(6) && !c.fits_parity(7));
        c.creator = false;
        assert_eq!(c.seq(), (5, 8));
        assert!(c.fits_parity(7) && !c.fits_parity(6));
    }

    #[test]
    fn chats_and_logs_survive_the_disk() {
        let dir = std::env::temp_dir().join(format!("dwm-secret-{}", std::process::id()));
        let ready = Chat { id: 12, access_hash: -5, partner: 99, name: "Anna Rossi".into(), creator: false, phase: Phase::Ready([9; 256]), raw_in: 3, raw_out: 2, next_id: 7, group: None };
        let waiting = Chat { id: 13, access_hash: 6, partner: 98, name: "Bruno".into(), creator: true, phase: Phase::Waiting(vec![1, 2, 3]), raw_in: 0, raw_out: 0, next_id: 1, group: Some((3, vec![0xab, 0xcd])) };
        save_chat(&dir, &ready).unwrap();
        save_chat(&dir, &waiting).unwrap();
        assert_eq!(load_chats(&dir), vec![ready.clone(), waiting.clone()]);
        let e = Entry { id: 4, date: 1_764_590_400, out: true, random_id: -77, text: "riga uno\nriga\tdue \\ fine".into() };
        append(&dir, 12, &e).unwrap();
        append(&dir, 12, &Entry { id: 5, text: "ok".into(), ..e.clone() }).unwrap();
        assert_eq!(read_log(&dir, 12)[0], e);
        assert_eq!(read_log(&dir, 12).len(), 2);
        assert!(read_log(&dir, 99).is_empty());
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(store(&dir).join("12.state")).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);
        forget_chat(&dir, 13);
        assert_eq!(load_chats(&dir), vec![ready]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
