//! contacts' back end: the one address book (`model`, `store`), the numbers
//! it compares (`phone`), and a thread of its own that keeps it. The window
//! sends `Cmd`s and reads `Event`s, woken by a byte on a pipe, as with tg and
//! wa.
//!
//! Sources: Google (People API, read and write, on the person's asking), wa
//! and tg (their files, read at start and at each sync). The names the book
//! gives back are written to `export/` (see `export`).
//!
//! Files, in `$XDG_DATA_HOME/davide-apps/contacts` (readable by the owner
//! only): `sources/<source>`, `local`, `synced` (see `store`), `export/`, and
//! `google-client.json` that the person puts there (see `google`).

pub mod google;
pub mod export;
pub mod import;
pub mod model;
pub mod phone;
pub mod secret;
pub mod store;

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

pub use model::{Book, Contact, Fields, Record};
use google::Google;
use secret::Vault;
use store::Store;

/// The data directory, `$XDG_DATA_HOME/davide-apps/contacts`.
pub fn dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    data.join("davide-apps/contacts")
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// What the window asks for.
pub enum Cmd {
    /// A form saved: a new contact (`id` is `None`) or the changes to one.
    Save { id: Option<String>, form: Fields },
    Delete(String),
    /// Read wa's and tg's lists again, and sync with Google if it is set up:
    /// what it has comes in, then the person's own changes go out.
    Sync,
    /// Sign in to Google: gives the address to visit.
    GoogleConnect,
    /// Forget the Google sign-in.
    GoogleDisconnect,
    /// The browser came back (internal).
    #[doc(hidden)]
    Login(Result<String, String>),
}

/// Where Google stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GoogleState {
    /// `google-client.json` is not in the data directory.
    NoClient,
    Idle,
    /// The person has the address to visit.
    Waiting,
    Connected,
}

/// What the window is told.
#[derive(Debug, PartialEq)]
pub enum Event {
    /// The book as it is now, and when each source last gave its list.
    Book { contacts: Vec<Contact>, synced: Vec<(String, i64)> },
    /// The id a `Save` gave its contact.
    Saved(String),
    /// Something the person should know.
    Notice(String),
    /// A sync is running.
    Busy(bool),
    Google(GoogleState),
    /// Google's sign-in page, to open in a browser.
    Auth(String),
}

struct Out {
    tx: Sender<Event>,
    wake: Arc<OwnedFd>,
}

impl Out {
    fn send(&self, e: Event) {
        let _ = self.tx.send(e);
        unsafe { libc::write(self.wake.as_raw_fd(), b"x".as_ptr().cast(), 1) };
    }
}

pub struct Contacts {
    tx: Sender<Cmd>,
    rx: Receiver<Event>,
    wake: OwnedFd,
}

impl Contacts {
    /// Starts the back end; `dir` keeps the book.
    pub fn start(dir: PathBuf) -> std::io::Result<Contacts> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (wake, wake_tx) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        let (tx, cmds) = channel();
        let (events, rx) = channel();
        let out = Out { tx: events, wake: Arc::new(wake_tx) };
        let again = tx.clone();
        std::thread::Builder::new().name("contacts".into()).spawn(move || run(dir, cmds, again, out))?;
        Ok(Contacts { tx, rx, wake })
    }

    pub fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }

    /// Events arrived so far.
    pub fn take(&self) -> Vec<Event> {
        let mut buf = [0u8; 64];
        while unsafe { libc::read(self.wake.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
        self.rx.try_iter().collect()
    }
}

const ACCOUNT: &str = "google";

/// The book and what keeps it: the thread's state.
pub struct Backend {
    dir: PathBuf,
    store: Store,
    pub book: Book,
    vault: Box<dyn Vault>,
    /// For the sign-in's waiting thread to answer on.
    cmds: Sender<Cmd>,
    pub google: Option<Google>,
    state: GoogleState,
}

fn read_google(dir: &Path) -> Option<Google> {
    let text = match std::fs::read_to_string(dir.join("google-client.json")) {
        Ok(t) => t,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!(target: "contacts", "google-client.json not read: {e} ({e:?})");
            }
            return None;
        }
    };
    match Google::parse(&text) {
        Ok(g) => Some(g),
        Err(e) => {
            log::warn!(target: "contacts", "google-client.json does not parse: {e}");
            None
        }
    }
}

impl Backend {
    pub fn open(dir: &Path, vault: Box<dyn Vault>, cmds: Sender<Cmd>) -> std::io::Result<Backend> {
        let (store, book) = Store::open(dir)?;
        let google = read_google(dir);
        let state = if google.is_some() { GoogleState::Idle } else { GoogleState::NoClient };
        Ok(Backend { dir: dir.to_path_buf(), store, book, vault, cmds, google, state })
    }

    fn book_event(&self) -> Event {
        Event::Book { contacts: self.book.merged(), synced: self.book.synced.iter().map(|(s, t)| (s.clone(), *t)).collect() }
    }

    fn save_local(&self, out: &mut dyn FnMut(Event)) {
        if let Err(e) = self.store.save_local(&self.book) {
            log::error!(target: "contacts", "local contacts not saved: {e} ({e:?})");
            out(Event::Notice(format!("not saved: {e}")));
        }
    }

    /// What wa and tg wrote; the book keeps what it had of one that wrote nothing.
    pub fn read_apps(&mut self, out: &mut dyn FnMut(Event)) {
        let now = now();
        let (wa, tg) = (import::wa(&import::wa_dir(&self.dir)), import::tg(&import::tg_dir(&self.dir)));
        for (source, records) in [("wa", wa), ("tg", tg)] {
            if let Some(records) = records {
                self.book.replace_source(source, records, now);
                if let Err(e) = self.store.save_source(&self.book, source) {
                    log::error!(target: "contacts", "source {source} not saved ({} records): {e} ({e:?})", self.book.records.len());
                    out(Event::Notice(format!("not saved: {e}")));
                }
            }
        }
    }

    /// The names for the other apps, if they changed.
    fn export(&self, out: &mut dyn FnMut(Event)) {
        let wa = export::wa(&self.book, &import::wa_people(&import::wa_dir(&self.dir)));
        let result = export::write(&self.dir, "wa", &wa).and_then(|_| export::write(&self.dir, "tg", &export::tg(&self.book)));
        if let Err(e) = result {
            log::error!(target: "contacts", "names not exported: {e} ({e:?})");
            out(Event::Notice(format!("names not exported: {e}")));
        }
    }

    fn set_google(&mut self, s: GoogleState, out: &mut dyn FnMut(Event)) {
        self.state = s;
        out(Event::Google(s));
    }

    fn access(&mut self) -> Result<Option<(Google, String)>, String> {
        let Some(g) = self.google.clone() else { return Ok(None) };
        let Some(refresh) = self.vault.get(ACCOUNT)? else { return Ok(None) };
        let access = g.access(&refresh)?;
        Ok(Some((g, access)))
    }

    fn sync_google(&mut self, out: &mut dyn FnMut(Event)) -> Result<(), String> {
        let Some((g, access)) = self.access()? else {
            return if self.google.is_some() { Err("Google non è collegato: Ctrl+G".into()) } else { Ok(()) };
        };
        let records = g.list(&access)?;
        log::info!(target: "contacts", "google: {} contacts listed", records.len());
        self.book.replace_source("google", records, now());
        self.store.save_source(&self.book, "google").map_err(|e| {
            log::error!(target: "contacts", "google source not saved: {e} ({e:?})");
            e.to_string()
        })?;
        self.set_google(GoogleState::Connected, out);
        let pushed = self.push_google(&g, &access)?;
        if pushed > 0 {
            log::info!(target: "contacts", "google: {pushed} contacts pushed");
            self.store.save_source(&self.book, "google").and_then(|_| self.store.save_local(&self.book)).map_err(|e| {
                log::error!(target: "contacts", "after the push, not saved: {e} ({e:?})");
                e.to_string()
            })?;
        }
        Ok(())
    }

    /// What the person changed by hand, to Google: the fields they set on
    /// contacts Google has, and the contacts they made or changed that
    /// Google does not have yet. Gives how many contacts it touched.
    fn push_google(&mut self, g: &Google, access: &str) -> Result<usize, String> {
        const NAMES: [&str; 4] = ["names", "phoneNumbers", "emailAddresses", "biographies"];
        let mut touched = 0;
        for c in self.book.merged().into_iter().filter(|c| c.edited) {
            let theirs = self.book.records.iter().find(|r| r.source() == "google" && c.links.iter().any(|(k, _)| *k == r.key)).cloned();
            let sorted = |v: &[String]| {
                let mut v = v.to_vec();
                v.sort();
                v
            };
            let rec = match theirs {
                Some(r) => {
                    let set = self.book.overrides(&c.id);
                    let differs = [c.name != r.name, sorted(&c.phones) != sorted(&r.phones), sorted(&c.emails) != sorted(&r.emails), c.notes != r.notes];
                    let mask: Vec<&str> = (0..4).filter(|&k| set[k] && differs[k]).map(|k| NAMES[k]).collect();
                    if mask.is_empty() {
                        continue;
                    }
                    let resource = r.key.strip_prefix("google:").unwrap_or_default();
                    g.push(access, Some((resource, &r.meta)), &c.fields(), &mask)?
                }
                None => g.push(access, None, &c.fields(), &[])?,
            };
            let mut rec = rec;
            rec.clean(&self.book.country);
            rec.seen = now();
            let key = rec.key.clone();
            self.book.records.retain(|r| r.key != key);
            self.book.records.push(rec);
            if let Some(l) = self.book.local.iter_mut().find(|l| l.id == c.id) {
                if !l.links.contains(&key) {
                    l.links.push(key);
                }
            }
            touched += 1;
        }
        Ok(touched)
    }

    pub fn handle(&mut self, cmd: Cmd, out: &mut dyn FnMut(Event)) {
        match cmd {
            Cmd::Save { id, form } => {
                if let Some(id) = self.book.edit(id.as_deref(), form, now()) {
                    out(Event::Saved(id));
                    self.save_local(out);
                }
            }
            Cmd::Delete(id) => {
                self.book.delete(&id, now());
                self.save_local(out);
            }
            Cmd::Sync => {
                out(Event::Busy(true));
                self.read_apps(out);
                let began = std::time::Instant::now();
                if let Err(e) = self.sync_google(out) {
                    log::warn!(target: "contacts", "google sync failed after {} ms: {e}", began.elapsed().as_millis());
                    out(Event::Notice(e));
                }
                out(Event::Busy(false));
            }
            Cmd::GoogleConnect => match self.google.as_ref().map(Google::begin) {
                None => {
                    log::warn!(target: "contacts", "google sign-in asked, no google-client.json");
                    out(Event::Notice(format!("manca {}/google-client.json", self.dir.display())))
                }
                Some(Err(e)) => {
                    log::error!(target: "contacts", "google sign-in not started: {e}");
                    out(Event::Notice(e));
                }
                Some(Ok(login)) => {
                    out(Event::Auth(login.url.clone()));
                    self.set_google(GoogleState::Waiting, out);
                    let (login, cmds) = (Arc::new(login), self.cmds.clone());
                    let g = self.google.clone().unwrap();
                    std::thread::spawn(move || {
                        let r = login.wait(std::time::Duration::from_secs(300)).and_then(|code| login.finish(&g, &code));
                        if cmds.send(Cmd::Login(r)).is_err() {
                            log::warn!(target: "contacts", "google sign-in ended after the back end stopped");
                        }
                    });
                }
            },
            Cmd::Login(Ok(refresh)) => match self.vault.put(ACCOUNT, &refresh) {
                Ok(()) => {
                    self.set_google(GoogleState::Connected, out);
                    return self.handle(Cmd::Sync, out);
                }
                Err(e) => {
                    log::error!(target: "contacts", "refresh token not kept in the keyring: {e}");
                    self.set_google(GoogleState::Idle, out);
                    out(Event::Notice(e));
                }
            },
            Cmd::Login(Err(e)) => {
                log::warn!(target: "contacts", "google sign-in failed: {e}");
                self.set_google(GoogleState::Idle, out);
                out(Event::Notice(e));
            }
            Cmd::GoogleDisconnect => {
                match self.vault.remove(ACCOUNT) {
                    Ok(()) => self.book.records.retain(|r| r.source() != "google"),
                    Err(e) => {
                        log::error!(target: "contacts", "refresh token not removed from the keyring: {e}");
                        out(Event::Notice(e));
                    }
                }
                if let Err(e) = self.store.save_source(&self.book, "google") {
                    log::error!(target: "contacts", "google source not saved after the disconnect: {e} ({e:?})");
                }
                self.set_google(if self.google.is_some() { GoogleState::Idle } else { GoogleState::NoClient }, out);
            }
        }
        self.export(out);
        out(self.book_event());
    }
}

fn run(dir: PathBuf, cmds: Receiver<Cmd>, again: Sender<Cmd>, out: Out) {
    let mut b = match Backend::open(&dir, Box::new(secret::SecretService), again) {
        Ok(b) => b,
        Err(e) => {
            log::error!(target: "contacts", "the book does not open: {e} ({e:?})");
            return out.send(Event::Notice(format!("the book does not open: {e}")));
        }
    };
    let mut emit = |e: Event| out.send(e);
    b.read_apps(&mut emit);
    emit(Event::Google(b.state));
    b.export(&mut emit);
    emit(b.book_event());
    while let Ok(cmd) = cmds.recv() {
        b.handle(cmd, &mut emit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const PEOPLE: &str = r#"{"connections":[
        {"resourceName":"people/c1","etag":"e1","names":[{"displayName":"Anna Rossi"}],"phoneNumbers":[{"value":"333 111 2222","canonicalForm":"+393331112222"}]},
        {"resourceName":"people/c2","etag":"e2","names":[{"displayName":"Bruno"}],"emailAddresses":[{"value":"bruno@example.com"}]}]}"#;

    struct Rig {
        b: Backend,
        dir: PathBuf,
        log: google::mock::Log,
        rx: Receiver<Cmd>,
        events: Vec<Event>,
    }

    impl Rig {
        fn new(name: &str, extra: Vec<(&'static str, &'static str, u16, String)>) -> Rig {
            let root = std::env::temp_dir().join(format!("contacts-backend-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let dir = root.join("contacts");
            std::fs::create_dir_all(root.join("wa")).unwrap();
            std::fs::create_dir_all(root.join("tg")).unwrap();
            std::fs::write(root.join("wa/names"), "393331112222@s.whatsapp.net\tAnna WA\n393338889999@s.whatsapp.net\tDora\n").unwrap();
            std::fs::write(root.join("wa/chats"), "393331112222@s.whatsapp.net\tAnna WA\t1\t0\t0\t\n393334445555@s.whatsapp.net\t393334445555\t1\t0\t0\t\n").unwrap();
            let mut routes = vec![("POST", "/token", 200, r#"{"access_token":"at","refresh_token":"rt"}"#.to_string()), ("GET", "/v1/people/me/connections", 200, PEOPLE.to_string())];
            routes.extend(extra);
            let (base, log) = google::mock::serve(routes);
            let (tx, rx) = channel();
            let mut vault = secret::Memory::default();
            vault.put(ACCOUNT, "rt").unwrap();
            let mut b = Backend::open(&dir, Box::new(vault), tx).unwrap();
            b.google = Some(Google { client_id: "id".into(), client_secret: "s".into(), auth_uri: format!("{base}/auth"), token_uri: format!("{base}/token"), people: base });
            Rig { b, dir, log, rx, events: Vec::new() }
        }

        fn run(&mut self, cmd: Cmd) {
            let mut ev = Vec::new();
            self.b.handle(cmd, &mut |e| ev.push(e));
            self.events.extend(ev);
        }

        fn asked(&self) -> Vec<(String, String)> {
            self.log.lock().unwrap().iter().map(|(m, p, _)| (m.clone(), p.clone())).collect()
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.dir.parent().unwrap());
        }
    }

    #[test]
    fn a_sync_brings_google_wa_and_tg_into_one_book_and_names_wa_chats() {
        let mut r = Rig::new("sync", vec![]);
        r.run(Cmd::Sync);
        let book = r.b.book.merged();
        assert_eq!(book.len(), 3, "Anna (google+wa), Bruno, Dora");
        let anna = book.iter().find(|c| c.has("google")).unwrap();
        assert_eq!((anna.name.as_str(), anna.has("wa")), ("Anna Rossi", true));
        assert!(r.events.iter().any(|e| matches!(e, Event::Google(GoogleState::Connected))));
        let wa = std::fs::read_to_string(r.dir.join("export/wa")).unwrap();
        assert_eq!(wa, "393331112222@s.whatsapp.net\tAnna Rossi\n");
        assert!(r.asked().iter().all(|(m, _)| m == "GET" || m == "POST"), "a plain sync writes nothing to Google");
    }

    #[test]
    fn the_persons_edits_and_new_contacts_go_to_google_once() {
        let created = r#"{"resourceName":"people/c9","etag":"n1","names":[{"displayName":"Dino"}],"phoneNumbers":[{"value":"+393405556666","canonicalForm":"+393405556666"}]}"#;
        let patched = r#"{"resourceName":"people/c1","etag":"e5","names":[{"displayName":"Anna R."}],"phoneNumbers":[{"value":"333 111 2222","canonicalForm":"+393331112222"}]}"#;
        let mut r = Rig::new("push", vec![("POST", "/v1/people:createContact", 200, created.into()), ("PATCH", "/v1/people/c1:updateContact", 200, patched.into())]);
        r.run(Cmd::Sync);
        let anna = r.b.book.merged().into_iter().find(|c| c.has("google") && c.phones.contains(&"+393331112222".to_string())).unwrap();
        let mut form = anna.fields();
        form.name = "Anna R.".into();
        r.run(Cmd::Save { id: Some(anna.id.clone()), form });
        r.run(Cmd::Save { id: None, form: Fields { name: "Dino".into(), phones: vec!["340 555 6666".into()], ..Default::default() } });
        let before = r.asked().len();
        r.run(Cmd::Sync);
        let writes: Vec<(String, String)> = r.asked()[before..].iter().filter(|(m, _)| m == "PATCH" || m == "POST").cloned().collect();
        assert_eq!(writes.iter().filter(|(m, p)| m == "PATCH" && p.ends_with("updatePersonFields=names")).count(), 1, "{writes:?}");
        assert_eq!(writes.iter().filter(|(_, p)| p.contains("createContact")).count(), 1, "{writes:?}");
        let sent = r.log.lock().unwrap().iter().find(|(m, _, _)| m == "PATCH").map(|(_, _, b)| b.clone()).unwrap();
        assert!(sent.contains("Anna R.") && sent.contains(r#""etag":"e1""#) && !sent.contains("phoneNumbers"), "{sent}");
        // Google now says what the person says: the next sync writes nothing.
        let after = r#"{"connections":[
            {"resourceName":"people/c1","etag":"e5","names":[{"displayName":"Anna R."}],"phoneNumbers":[{"value":"333 111 2222","canonicalForm":"+393331112222"}]},
            {"resourceName":"people/c2","etag":"e2","names":[{"displayName":"Bruno"}],"emailAddresses":[{"value":"bruno@example.com"}]},
            {"resourceName":"people/c9","etag":"n1","names":[{"displayName":"Dino"}],"phoneNumbers":[{"value":"+393405556666","canonicalForm":"+393405556666"}]}]}"#;
        let (base, log) = google::mock::serve(vec![("POST", "/token", 200, r#"{"access_token":"at"}"#.into()), ("GET", "/v1/people/me/connections", 200, after.into())]);
        let g = r.b.google.as_mut().unwrap();
        (g.token_uri, g.people) = (format!("{base}/token"), base);
        r.run(Cmd::Sync);
        assert!(log.lock().unwrap().iter().all(|(m, p, _)| m == "GET" || p == "/token"), "{:?}", log.lock().unwrap());
        assert_eq!(r.b.book.merged().iter().filter(|c| c.name == "Dino").count(), 1);
    }

    #[test]
    fn the_sign_in_ends_with_the_token_in_the_vault_and_a_sync() {
        let mut r = Rig::new("login", vec![]);
        r.b.vault.remove(ACCOUNT).unwrap();
        r.run(Cmd::Sync);
        assert!(r.events.iter().any(|e| matches!(e, Event::Notice(n) if n.contains("Ctrl+G"))), "not connected yet");
        r.run(Cmd::GoogleConnect);
        let url = r.events.iter().find_map(|e| if let Event::Auth(u) = e { Some(u.clone()) } else { None }).unwrap();
        let param = |k: &str| url.split(&format!("{k}=")).nth(1).unwrap().split('&').next().unwrap().to_string();
        let redirect = param("redirect_uri").replace("%3A", ":").replace("%2F", "/");
        ureq::get(&format!("{redirect}/?state={}&code=thecode", param("state"))).call().unwrap();
        let Ok(Cmd::Login(l)) = r.rx.recv_timeout(Duration::from_secs(10)) else { panic!("no answer from the waiting thread") };
        assert_eq!(l, Ok("rt".to_string()));
        r.run(Cmd::Login(l));
        assert_eq!(r.b.vault.get(ACCOUNT).unwrap().as_deref(), Some("rt"));
        assert!(r.b.book.merged().iter().any(|c| c.name == "Bruno"));
        r.run(Cmd::GoogleDisconnect);
        assert_eq!(r.b.vault.get(ACCOUNT).unwrap(), None);
        assert!(r.b.book.merged().iter().all(|c| c.name != "Bruno"));
    }
}
