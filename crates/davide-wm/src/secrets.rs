//! The Secret Service (`org.freedesktop.secrets`), in place of gnome-keyring.
//!
//! One collection, `login` (alias `default`), kept in
//! `$XDG_DATA_HOME/davide-wm/keyring`: AES-256-GCM under a key derived from
//! the login password with PBKDF2-HMAC-SHA256. The session asks for the
//! password at start through the compositor's prompt; calls that need the
//! secrets wait for it, and fail with `IsLocked` if it is refused. Only
//! "plain" sessions: any process of the user could read the secrets out of
//! this one anyway. No prompts objects are ever needed (every prompt path
//! is "/").

use std::io::{self, Read, Write};
use std::num::NonZeroU32;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use dbus::{Bus, Message, Value};
use ring::aead;
use ring::rand::{SecureRandom, SystemRandom};

const NAME: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const COLLECTION: &str = "/org/freedesktop/secrets/collection/login";
const ALIAS: &str = "/org/freedesktop/secrets/aliases/default";
const SESSIONS: &str = "/org/freedesktop/secrets/session/";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLL: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const SESSION: &str = "org.freedesktop.Secret.Session";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const LABEL: &str = "org.freedesktop.Secret.Item.Label";
const ATTRIBUTES: &str = "org.freedesktop.Secret.Item.Attributes";
const IS_LOCKED: &str = "org.freedesktop.Secret.Error.IsLocked";
const NO_OBJECT: &str = "org.freedesktop.Secret.Error.NoSuchObject";

const MAGIC: &[u8; 8] = b"DWMKEYR1";
/// Magic, salt, iterations.
const HEADER: usize = 8 + 16 + 4;
const NONCE: usize = 12;
const ITERATIONS: u32 = 600_000;

#[derive(Clone)]
struct Item {
    id: u32,
    label: String,
    attributes: Vec<(String, String)>,
    secret: Vec<u8>,
    content_type: String,
    created: u64,
    modified: u64,
}
state::persist_struct!(Item { id, label, attributes, secret, content_type, created, modified });

impl Item {
    fn path(&self) -> String {
        format!("{COLLECTION}/{}", self.id)
    }

    fn matches(&self, query: &[(String, String)]) -> bool {
        query.iter().all(|q| self.attributes.contains(q))
    }

    fn same_attributes(&self, attrs: &[(String, String)]) -> bool {
        self.attributes.len() == attrs.len() && self.matches(attrs)
    }
}

/// The key of the store and what derived it.
#[derive(Clone)]
pub struct Key {
    salt: Vec<u8>,
    iterations: u32,
    key: Vec<u8>,
}
state::persist_struct!(Key { salt, iterations, key });

/// An unlocked store, from the worker.
pub struct Opened {
    key: Key,
    next_id: u32,
    items: Vec<Item>,
}

fn file() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    data.join("davide-wm/keyring")
}

pub fn exists() -> bool {
    file().exists()
}

fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn derive(password: &[u8], salt: &[u8], iterations: u32) -> Vec<u8> {
    let mut key = vec![0u8; 32];
    let n = NonZeroU32::new(iterations.max(1)).unwrap();
    ring::pbkdf2::derive(ring::pbkdf2::PBKDF2_HMAC_SHA256, n, salt, password, &mut key);
    key
}

fn new_key(password: &[u8]) -> io::Result<Key> {
    let mut salt = vec![0u8; 16];
    SystemRandom::new().fill(&mut salt).map_err(|_| io::Error::other("no randomness"))?;
    let key = derive(password, &salt, ITERATIONS);
    Ok(Key { salt, iterations: ITERATIONS, key })
}

fn cipher(key: &Key) -> io::Result<aead::LessSafeKey> {
    let k = aead::UnboundKey::new(&aead::AES_256_GCM, &key.key).map_err(|_| io::Error::other("bad key"))?;
    Ok(aead::LessSafeKey::new(k))
}

fn seal(key: &Key, next_id: u32, items: &[Item]) -> io::Result<Vec<u8>> {
    use state::Persist;
    let mut e = state::Enc::default();
    (next_id, items.to_vec()).save(&mut e);
    let mut buf = e.buf;
    let mut nonce = [0u8; NONCE];
    SystemRandom::new().fill(&mut nonce).map_err(|_| io::Error::other("no randomness"))?;
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&key.salt);
    out.extend_from_slice(&key.iterations.to_le_bytes());
    cipher(key)?
        .seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(&out[..HEADER]), &mut buf)
        .map_err(|_| io::Error::other("cannot encrypt"))?;
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&buf);
    Ok(out)
}

/// Salt and iterations from the file's header.
fn header(b: &[u8]) -> io::Result<(Vec<u8>, u32)> {
    if b.len() < HEADER + NONCE || &b[..8] != MAGIC {
        return Err(io::Error::other("not a davide-wm keyring"));
    }
    Ok((b[8..24].to_vec(), u32::from_le_bytes(b[24..28].try_into().unwrap())))
}

/// None: wrong key (or a damaged file).
fn open(b: &[u8], key: &Key) -> io::Result<Option<(u32, Vec<Item>)>> {
    use state::Persist;
    let nonce: [u8; NONCE] = b[HEADER..HEADER + NONCE].try_into().unwrap();
    let mut buf = b[HEADER + NONCE..].to_vec();
    let Ok(plain) = cipher(key)?.open_in_place(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(&b[..HEADER]), &mut buf) else {
        return Ok(None);
    };
    let mut d = state::Dec::new(plain);
    let store = <(u32, Vec<Item>)>::load(&mut d).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(Some(store))
}

fn write(key: &Key, next_id: u32, items: &[Item]) -> io::Result<()> {
    let data = seal(key, next_id, items)?;
    let path = file();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(&data)?;
    f.sync_all()?;
    std::fs::rename(&tmp, &path)
}

/// Opens the store with `password`, or creates it if there is none (then
/// the password must be the login one). None: wrong password. Blocking
/// (the key derivation takes a moment): for the worker.
pub fn unlock(password: String) -> Result<Option<Opened>, String> {
    let mut pw = password.into_bytes();
    let result = (|| -> io::Result<Option<Opened>> {
        let data = match std::fs::read(file()) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !crate::lock::authenticate(String::from_utf8_lossy(&pw).into_owned()) {
                    return Ok(None);
                }
                let key = new_key(&pw)?;
                write(&key, 1, &[])?;
                return Ok(Some(Opened { key, next_id: 1, items: Vec::new() }));
            }
            Err(e) => return Err(e),
        };
        let (salt, iterations) = header(&data)?;
        let key = Key { key: derive(&pw, &salt, iterations), salt, iterations };
        Ok(open(&data, &key)?.map(|(next_id, items)| Opened { key, next_id, items }))
    })();
    pw.fill(0);
    result.map_err(|e| e.to_string())
}

/// What the compositor has to do.
pub enum Action {
    /// Ask for the password.
    Ask,
}

pub struct Secrets {
    bus: Option<Bus>,
    key: Option<Key>,
    items: Vec<Item>,
    next_id: u32,
    sessions: u32,
    /// Calls that need the secrets, waiting for the password.
    held: Vec<Message>,
    /// The password is being asked for or checked.
    asking: bool,
    /// Started with the session, not by a live upgrade.
    fresh: bool,
}

fn paths(p: impl IntoIterator<Item = String>) -> Value {
    Value::Array("o".into(), p.into_iter().map(Value::Path).collect())
}

fn attributes_value(a: &[(String, String)]) -> Value {
    Value::Array("{ss}".into(), a.iter().map(|(k, v)| Value::DictEntry(Box::new(Value::Str(k.clone())), Box::new(Value::Str(v.clone())))).collect())
}

fn connect() -> Option<Bus> {
    match Bus::session_owning(NAME, 4) {
        Ok(Some(bus)) => Some(bus),
        Ok(None) => {
            log_warn!("secrets: {NAME} is taken");
            None
        }
        Err(e) => {
            log_warn!("secrets: {e}");
            None
        }
    }
}

fn attributes_of(v: Option<&Value>) -> Vec<(String, String)> {
    let Some(Value::Array(_, entries)) = v.map(Value::unwrap_variant) else { return Vec::new() };
    entries
        .iter()
        .filter_map(|e| match e {
            Value::DictEntry(k, v) => Some((k.as_str()?.to_string(), v.as_str()?.to_string())),
            _ => None,
        })
        .collect()
}

fn path_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(_, p)) => p.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

fn is_collection(path: &str) -> bool {
    path == COLLECTION || path == ALIAS
}

/// The item id in a path under the collection or its alias.
fn item_id(path: &str) -> Option<u32> {
    path.strip_prefix(COLLECTION).or_else(|| path.strip_prefix(ALIAS))?.strip_prefix('/')?.parse().ok()
}

fn secret_value(session: &str, item: &Item) -> Value {
    Value::Struct(vec![Value::Path(session.into()), Value::byte_array(&[]), Value::byte_array(&item.secret), Value::Str(item.content_type.clone())])
}

/// Value and content type of a `(oayays)` secret.
fn secret_of(v: Option<&Value>) -> Option<(Vec<u8>, String)> {
    let Some(Value::Struct(f)) = v else { return None };
    Some((f.get(2)?.bytes()?, f.get(3).and_then(Value::as_str).unwrap_or("text/plain").to_string()))
}

impl Secrets {
    /// Takes the name; without a session bus or the name (gnome-keyring
    /// still running), the service stays off.
    pub fn start() -> Secrets {
        Secrets { bus: connect(), key: None, items: Vec::new(), next_id: 1, sessions: 0, held: Vec::new(), asking: false, fresh: true }
    }

    /// The bus came back (dbus-broker restarted): the name again, the store
    /// still open. Calls held for the old connection have no one to answer.
    pub fn reconnect(&mut self) -> bool {
        self.bus = connect();
        self.held.clear();
        self.bus.is_some()
    }

    pub fn bus_fd(&self) -> Option<std::os::fd::RawFd> {
        self.bus.as_ref().map(|b| b.raw_fd())
    }

    /// At the start of the session: ask for the password straight away
    /// when there is a store to open.
    pub fn ask_at_start(&mut self) -> bool {
        let ask = std::mem::take(&mut self.fresh) && self.bus.is_some() && self.key.is_none() && !self.asking && exists();
        self.asking |= ask;
        ask
    }

    fn send(&mut self, m: Message) {
        if let Some(bus) = &mut self.bus {
            bus.send(&m);
            let _ = bus.flush();
        }
    }

    pub fn dispatch(&mut self) -> Vec<Action> {
        let Some(bus) = &mut self.bus else { return Vec::new() };
        if let Err(e) = bus.read() {
            log_warn!("secrets: {e}");
            self.bus = None;
            return Vec::new();
        }
        let mut calls = Vec::new();
        while let Some(m) = self.bus.as_mut().unwrap().pop() {
            calls.push(m);
        }
        let mut actions = Vec::new();
        for m in calls {
            self.call(m, &mut actions);
        }
        actions
    }

    /// The store was opened: the waiting calls go through.
    pub fn unlocked(&mut self, o: Opened) {
        (self.key, self.next_id, self.items, self.asking) = (Some(o.key), o.next_id, o.items, false);
        log!("secrets: unlocked, {} items", self.items.len());
        let mut ignored = Vec::new();
        for m in std::mem::take(&mut self.held) {
            self.call(m, &mut ignored);
        }
    }

    /// The password was refused: the waiting calls fail.
    pub fn refused(&mut self) {
        self.asking = false;
        for m in std::mem::take(&mut self.held) {
            let reply = m.error_reply(IS_LOCKED, "the keyring is locked");
            self.send(reply);
        }
    }

    fn lock(&mut self) {
        for i in &mut self.items {
            i.secret.fill(0);
        }
        (self.key, self.items) = (None, Vec::new());
    }

    fn save(&self) {
        let Some(key) = &self.key else { return };
        if let Err(e) = write(key, self.next_id, &self.items) {
            log_warn!("secrets: cannot save: {e}");
        }
    }

    fn item_paths(&self, query: &[(String, String)]) -> Vec<String> {
        self.items.iter().filter(|i| i.matches(query)).map(Item::path).collect()
    }

    fn item(&self, path: &str) -> Option<&Item> {
        let id = item_id(path)?;
        self.items.iter().find(|i| i.id == id)
    }

    fn properties(&self, path: &str, iface: &str) -> Option<Vec<(&'static str, Value)>> {
        match iface {
            SERVICE if path == SERVICE_PATH => Some(vec![("Collections", paths([COLLECTION.to_string()]))]),
            COLL if is_collection(path) => Some(vec![
                ("Items", paths(self.item_paths(&[]))),
                ("Label", Value::Str("Login".into())),
                ("Locked", Value::Bool(self.key.is_none())),
                ("Created", Value::U64(0)),
                ("Modified", Value::U64(0)),
            ]),
            ITEM => self.item(path).map(|i| {
                vec![
                    ("Locked", Value::Bool(false)),
                    ("Attributes", attributes_value(&i.attributes)),
                    ("Label", Value::Str(i.label.clone())),
                    ("Created", Value::U64(i.created)),
                    ("Modified", Value::U64(i.modified)),
                ]
            }),
            _ => None,
        }
    }

    fn call(&mut self, m: Message, actions: &mut Vec<Action>) {
        if m.kind != 1 {
            return;
        }
        let path = m.path.clone().unwrap_or_default();
        let b = &m.body;
        let none = || Value::Path("/".into());
        if m.is_call(PROPERTIES, "Get") {
            let (iface, prop) = (b.first().and_then(Value::as_str).unwrap_or(""), b.get(1).and_then(Value::as_str).unwrap_or(""));
            let reply = match self.properties(&path, iface).and_then(|p| p.into_iter().find(|(k, _)| *k == prop)) {
                Some((_, v)) => m.reply(vec![Value::Variant(Box::new(v))]),
                None => m.error_reply("org.freedesktop.DBus.Error.UnknownProperty", prop),
            };
            self.send(reply);
        } else if m.is_call(PROPERTIES, "GetAll") {
            let props = self.properties(&path, b.first().and_then(Value::as_str).unwrap_or("")).unwrap_or_default();
            self.send(m.reply(vec![Value::dict(props)]));
        } else if m.is_call(SERVICE, "OpenSession") {
            let reply = match b.first().and_then(Value::as_str) {
                Some("plain") => {
                    self.sessions += 1;
                    m.reply(vec![Value::Variant(Box::new(Value::Str(String::new()))), Value::Path(format!("{SESSIONS}{}", self.sessions))])
                }
                _ => m.error_reply("org.freedesktop.DBus.Error.NotSupported", "only plain sessions"),
            };
            self.send(reply);
        } else if m.is_call(SESSION, "Close") || m.is_call(SERVICE, "SetAlias") {
            self.send(m.reply(Vec::new()));
        } else if m.is_call(SERVICE, "ReadAlias") {
            let p = match b.first().and_then(Value::as_str) {
                Some("default" | "login") => Value::Path(COLLECTION.into()),
                _ => none(),
            };
            self.send(m.reply(vec![p]));
        } else if m.is_call(SERVICE, "CreateCollection") {
            self.send(m.reply(vec![Value::Path(COLLECTION.into()), none()]));
        } else if m.is_call(SERVICE, "Lock") {
            let objects = b.first().cloned().unwrap_or_else(|| paths([]));
            self.lock();
            self.send(m.reply(vec![objects, none()]));
        } else if m.is_call(COLL, "Delete") {
            self.send(m.error_reply("org.freedesktop.DBus.Error.NotSupported", "the login collection stays"));
        } else if self.key.is_none() && matches!(m.interface.as_deref(), Some(SERVICE | COLL | ITEM | PROPERTIES)) {
            self.held.push(m);
            if !self.asking {
                self.asking = true;
                actions.push(Action::Ask);
            }
        } else {
            self.unlocked_call(m, &path);
        }
    }

    /// Calls that need the store open.
    fn unlocked_call(&mut self, m: Message, path: &str) {
        let b = &m.body;
        let none = || Value::Path("/".into());
        if m.is_call(SERVICE, "SearchItems") {
            let found = self.item_paths(&attributes_of(b.first()));
            self.send(m.reply(vec![paths(found), paths([])]));
        } else if m.is_call(COLL, "SearchItems") {
            let found = self.item_paths(&attributes_of(b.first()));
            self.send(m.reply(vec![paths(found)]));
        } else if m.is_call(SERVICE, "Unlock") {
            let objects = b.first().cloned().unwrap_or_else(|| paths([]));
            self.send(m.reply(vec![objects, none()]));
        } else if m.is_call(SERVICE, "GetSecrets") {
            let session = b.get(1).and_then(Value::as_str).unwrap_or("/").to_string();
            let entries = path_list(b.first())
                .into_iter()
                .filter_map(|p| self.item(&p).map(|i| Value::DictEntry(Box::new(Value::Path(p.clone())), Box::new(secret_value(&session, i)))))
                .collect();
            self.send(m.reply(vec![Value::Array("{o(oayays)}".into(), entries)]));
        } else if m.is_call(COLL, "CreateItem") && is_collection(path) {
            let Some((secret, content_type)) = secret_of(b.get(1)) else {
                self.send(m.error_reply("org.freedesktop.DBus.Error.InvalidArgs", "bad secret"));
                return;
            };
            let props = b.first();
            let label = props.and_then(|p| p.get(LABEL)).and_then(Value::as_str).unwrap_or("").to_string();
            let attributes = attributes_of(props.and_then(|p| p.get(ATTRIBUTES)));
            let replace = b.get(2).and_then(Value::as_bool).unwrap_or(false);
            let t = now();
            let existing = replace.then(|| self.items.iter_mut().find(|i| i.same_attributes(&attributes))).flatten();
            let (item_path, created) = match existing {
                Some(i) => {
                    i.secret.fill(0);
                    (i.label, i.secret, i.content_type, i.modified) = (label, secret, content_type, t);
                    (i.path(), false)
                }
                None => {
                    let i = Item { id: self.next_id, label, attributes, secret, content_type, created: t, modified: t };
                    self.next_id += 1;
                    let p = i.path();
                    self.items.push(i);
                    (p, true)
                }
            };
            self.save();
            self.send(m.reply(vec![Value::Path(item_path.clone()), none()]));
            let member = if created { "ItemCreated" } else { "ItemChanged" };
            self.send(Message::signal(COLLECTION, COLL, member, vec![Value::Path(item_path)]));
        } else if m.is_call(ITEM, "GetSecret") {
            let session = b.first().and_then(Value::as_str).unwrap_or("/").to_string();
            let reply = match self.item(path) {
                Some(i) => m.reply(vec![secret_value(&session, i)]),
                None => m.error_reply(NO_OBJECT, "no such item"),
            };
            self.send(reply);
        } else if m.is_call(ITEM, "SetSecret") {
            let new = secret_of(b.first());
            let id = item_id(path);
            let Some(i) = self.items.iter_mut().find(|i| Some(i.id) == id) else {
                self.send(m.error_reply(NO_OBJECT, "no such item"));
                return;
            };
            if let Some((secret, content_type)) = new {
                i.secret.fill(0);
                (i.secret, i.content_type, i.modified) = (secret, content_type, now());
            }
            let p = i.path();
            self.save();
            self.send(m.reply(Vec::new()));
            self.send(Message::signal(COLLECTION, COLL, "ItemChanged", vec![Value::Path(p)]));
        } else if m.is_call(ITEM, "Delete") {
            let id = item_id(path);
            let Some(at) = self.items.iter().position(|i| Some(i.id) == id) else {
                self.send(m.error_reply(NO_OBJECT, "no such item"));
                return;
            };
            let mut gone = self.items.remove(at);
            gone.secret.fill(0);
            self.save();
            self.send(m.reply(vec![none()]));
            self.send(Message::signal(COLLECTION, COLL, "ItemDeleted", vec![Value::Path(gone.path())]));
        } else if m.is_call(PROPERTIES, "Set") {
            let (iface, prop) = (b.first().and_then(Value::as_str).unwrap_or(""), b.get(1).and_then(Value::as_str).unwrap_or(""));
            let value = b.get(2);
            let id = item_id(path);
            if let (ITEM, Some(i)) = (iface, self.items.iter_mut().find(|i| Some(i.id) == id)) {
                match prop {
                    "Label" => i.label = value.and_then(Value::as_str).unwrap_or("").to_string(),
                    "Attributes" => i.attributes = attributes_of(value),
                    _ => {}
                }
                i.modified = now();
                self.save();
            }
            self.send(m.reply(Vec::new()));
        } else if !m.no_reply() {
            self.send(m.error_reply("org.freedesktop.DBus.Error.UnknownMethod", "unknown method"));
        }
    }
}

/// The bus keeps the name through a live upgrade; the key comes along so
/// that the store opens again without asking.
impl state::Persist for Secrets {
    fn save(&self, e: &mut state::Enc) {
        self.bus.save(e);
        self.key.save(e);
    }
    fn load(d: &mut state::Dec) -> state::Result<Self> {
        let bus: Option<Bus> = state::Persist::load(d)?;
        let key: Option<Key> = state::Persist::load(d)?;
        let mut s = Secrets { bus, key: None, items: Vec::new(), next_id: 1, sessions: 0, held: Vec::new(), asking: false, fresh: false };
        if let Some(key) = key {
            match std::fs::read(file()).map_err(|e| e.to_string()).and_then(|data| open(&data, &key).map_err(|e| e.to_string())) {
                Ok(Some((next_id, items))) => (s.key, s.next_id, s.items) = (Some(key), next_id, items),
                Ok(None) => log_warn!("secrets: the key no longer opens the store"),
                Err(e) => log_warn!("secrets: {e}"),
            }
        }
        Ok(s)
    }
}

/// Reads a line from the terminal without echo.
fn read_password(prompt: &str) -> io::Result<String> {
    let mut tty = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    write!(tty, "{prompt}")?;
    tty.flush()?;
    let fd = std::os::fd::AsRawFd::as_raw_fd(&tty);
    let mut old: libc::termios = unsafe { std::mem::zeroed() };
    unsafe { libc::tcgetattr(fd, &mut old) };
    let mut quiet = old;
    quiet.c_lflag &= !libc::ECHO;
    unsafe { libc::tcsetattr(fd, libc::TCSANOW, &quiet) };
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    let read = loop {
        match tty.read(&mut b) {
            Ok(0) => break Ok(()),
            Ok(_) if b[0] == b'\n' => break Ok(()),
            Ok(_) => line.push(b[0]),
            Err(e) => break Err(e),
        }
    };
    unsafe { libc::tcsetattr(fd, libc::TCSANOW, &old) };
    writeln!(tty)?;
    read?;
    String::from_utf8(line).map_err(|_| io::Error::other("the password is not UTF-8"))
}

/// `davide-wm keyring-import`: copies every item of the running Secret
/// Service (gnome-keyring) into a new store, under the login password.
pub fn import() -> io::Result<()> {
    if exists() {
        return Err(io::Error::other(format!("{} already exists", file().display())));
    }
    let err = |e: dbus::Error| io::Error::other(e.to_string());
    let mut bus = Bus::session().map_err(err)?;
    let call = |bus: &mut Bus, path: &str, iface: &str, member: &str, body: Vec<Value>| {
        bus.call(Message::call(NAME, path, iface, member, body), Duration::from_secs(10)).map_err(err)
    };
    let get = |bus: &mut Bus, path: &str, iface: &str, prop: &str| -> io::Result<Value> {
        let r = bus
            .call(Message::call(NAME, path, PROPERTIES, "Get", vec![Value::Str(iface.into()), Value::Str(prop.into())]), Duration::from_secs(10))
            .map_err(err)?;
        Ok(r.body.first().map(|v| v.unwrap_variant().clone()).unwrap_or(Value::Bool(false)))
    };
    let r = call(&mut bus, SERVICE_PATH, SERVICE, "OpenSession", vec![Value::Str("plain".into()), Value::Variant(Box::new(Value::Str(String::new())))])?;
    let session = r.body.get(1).and_then(Value::as_str).unwrap_or("/").to_string();
    let collections = path_list(Some(&get(&mut bus, SERVICE_PATH, SERVICE, "Collections")?));
    let mut items = Vec::new();
    for c in collections.iter().filter(|c| !c.ends_with("/session")) {
        let r = call(&mut bus, SERVICE_PATH, SERVICE, "Unlock", vec![paths([c.clone()])])?;
        let prompt = r.body.get(1).and_then(Value::as_str).unwrap_or("/").to_string();
        if prompt != "/" {
            println!("Sblocca il portachiavi \"{c}\" nella finestra di gnome-keyring…");
            bus.add_match(&format!("type='signal',interface='{PROMPT}',member='Completed',path='{prompt}'")).map_err(err)?;
            call(&mut bus, &prompt, PROMPT, "Prompt", vec![Value::Str(String::new())])?;
            let deadline = Instant::now() + Duration::from_secs(300);
            let dismissed = 'wait: loop {
                while let Some(m) = bus.pop() {
                    if m.is_signal(PROMPT, "Completed") && m.path.as_deref() == Some(prompt.as_str()) {
                        break 'wait m.body.first().and_then(Value::as_bool).unwrap_or(true);
                    }
                }
                if Instant::now() > deadline {
                    break true;
                }
                let mut pfd = libc::pollfd { fd: bus.raw_fd(), events: libc::POLLIN, revents: 0 };
                unsafe { libc::poll(&mut pfd, 1, 1000) };
                bus.read().map_err(err)?;
            };
            if dismissed {
                return Err(io::Error::other(format!("{c} stayed locked")));
            }
        }
        for p in path_list(Some(&get(&mut bus, c, COLL, "Items")?)) {
            let label = get(&mut bus, &p, ITEM, "Label")?.as_str().unwrap_or("").to_string();
            let attributes = attributes_of(Some(&get(&mut bus, &p, ITEM, "Attributes")?));
            let time = |v: Value| match v {
                Value::U64(t) => t,
                _ => now(),
            };
            let created = time(get(&mut bus, &p, ITEM, "Created")?);
            let modified = time(get(&mut bus, &p, ITEM, "Modified")?);
            let r = call(&mut bus, &p, ITEM, "GetSecret", vec![Value::Path(session.clone())])?;
            let Some((secret, content_type)) = secret_of(r.body.first()) else {
                println!("  saltato (segreto illeggibile): {label}");
                continue;
            };
            println!("  {label}");
            items.push(Item { id: items.len() as u32 + 1, label, attributes, secret, content_type, created, modified });
        }
    }
    let mut tries = 0;
    let password = loop {
        let p = read_password("Password di login (diventa quella del portachiavi): ")?;
        if crate::lock::authenticate(p.clone()) {
            break p;
        }
        tries += 1;
        if tries == 3 {
            return Err(io::Error::other("wrong password"));
        }
        println!("Password errata");
    };
    let key = new_key(password.as_bytes())?;
    write(&key, items.len() as u32 + 1, &items)?;
    println!("{} elementi in {}", items.len(), file().display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn store_roundtrip() {
        let key = new_key(b"pw").unwrap();
        let item = Item { id: 1, label: "l".into(), attributes: vec![("a".into(), "b".into())], secret: b"s".to_vec(), content_type: "text/plain".into(), created: 1, modified: 2 };
        let data = seal(&key, 2, &[item]).unwrap();
        let (salt, iterations) = header(&data).unwrap();
        let (next, items) = open(&data, &Key { key: derive(b"pw", &salt, iterations), salt: salt.clone(), iterations }).unwrap().unwrap();
        assert_eq!((next, items[0].secret.as_slice()), (2, &b"s"[..]));
        assert!(open(&data, &Key { key: derive(b"no", &salt, iterations), salt, iterations }).unwrap().is_none());
    }

    /// Runs `secret-tool` against the service on a private bus.
    #[test]
    #[ignore]
    fn libsecret() {
        let dir = std::env::temp_dir().join(format!("dwm-secrets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let addr = format!("unix:path={}/bus", dir.display());
        let mut daemon = Command::new("dbus-daemon").args(["--session", "--nofork", &format!("--address={addr}")]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &addr);
        std::env::set_var("XDG_DATA_HOME", &dir);
        let mut s = Secrets::start();
        assert!(s.bus.is_some());
        let run = |s: &mut Secrets, args: &[&str], input: &str| -> (bool, String, bool) {
            let mut child = Command::new("secret-tool").args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
            let mut asked = false;
            loop {
                for a in s.dispatch() {
                    let Action::Ask = a;
                    asked = true;
                    s.unlocked(Opened { key: new_key(b"pw").unwrap(), next_id: 1, items: Vec::new() });
                }
                if let Some(status) = child.try_wait().unwrap() {
                    let mut out = String::new();
                    child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
                    return (status.success(), out, asked);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let (ok, _, asked) = run(&mut s, &["store", "--label=Test", "app", "dwm"], "s3cret");
        assert!(ok && asked);
        assert_eq!(run(&mut s, &["lookup", "app", "dwm"], "").1, "s3cret");
        assert!(run(&mut s, &["store", "--label=Test", "app", "dwm"], "other").0);
        assert_eq!(s.items.len(), 1);
        let (ok, out, _) = run(&mut s, &["search", "--all", "app", "dwm"], "");
        assert!(ok && out.contains("secret = other"), "{out}");
        let opened = unlock("pw".into()).unwrap().unwrap();
        assert_eq!(opened.items[0].secret, b"other");
        assert!(unlock("no".into()).unwrap().is_none());
        // The bus restarts (dbus-broker killed): the name comes back, still open.
        daemon.kill().unwrap();
        daemon.wait().unwrap();
        let _ = std::fs::remove_file(dir.join("bus"));
        daemon = Command::new("dbus-daemon").args(["--session", "--nofork", &format!("--address={addr}")]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(s.dispatch().is_empty() && s.bus.is_none());
        assert!(s.reconnect());
        let (ok, out, asked) = run(&mut s, &["lookup", "app", "dwm"], "");
        assert!(ok && !asked && out == "other", "{out}");
        assert!(run(&mut s, &["clear", "app", "dwm"], "").0);
        assert!(!run(&mut s, &["lookup", "app", "dwm"], "").0);
        daemon.kill().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
