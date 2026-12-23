//! The back end: the accounts' connections and caches behind `Cmd`s from the
//! window and `Event`s back. `Backend::handle` does one command at a time on
//! the back end's thread (see `lib.rs`); the only other threads are the IDLE
//! watchers (one connection per account, only while a window is open) and the
//! sign-in's wait for the browser.

use std::collections::{HashMap, HashSet};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::compose::{self, Draft};
use crate::config::{self, Account, Auth, Provider};
use crate::imap::{self, header_of, Imap};
use crate::mime;
use crate::model::{sort_folders, Addr, Flags, Folder, Header, Role};
use crate::oauth::Oauth;
use crate::secret::Vault;
use crate::smtp;
use crate::store::{FolderCache, Store};
use crate::util::now;

/// How long one IDLE lasts before it is renewed (servers drop it after 30 minutes).
const IDLE_FOR: Duration = Duration::from_secs(20 * 60);
/// Headers fetched per request.
const CHUNK: u32 = 100;

#[derive(Clone, Debug, PartialEq)]
pub struct AccountInfo {
    pub id: String,
    pub label: String,
    pub address: String,
    pub oauth: bool,
    pub signature: String,
    /// Gmail: an app password (2-step verification on the Google account)
    /// is an alternative to the OAuth client, offered in its own prompt.
    pub gmail: bool,
}

/// What an account lacks before it can be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    Ready,
    /// A password account without its password.
    Password,
    /// An OAuth account without a refresh token.
    SignIn,
    /// An OAuth account whose client id is not in the file.
    Client,
}

/// Where a reply starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Reply,
    ReplyAll,
    Forward,
    /// A draft, to go on writing.
    Edit,
}

/// Where a message goes with one key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum To {
    Trash,
    Archive,
    Junk,
    Inbox,
}

pub enum Cmd {
    /// A folder was chosen: its cache at once, then the server's news.
    Open { account: String, folder: String },
    /// The folder list and the open folder again.
    Refresh { account: String, folder: String },
    Show { account: String, folder: String, uid: u32 },
    Flag { account: String, folder: String, uid: u32, flag: u8, on: bool },
    Move { account: String, folder: String, uid: u32, to: To },
    /// For good (a message of the trash).
    Delete { account: String, folder: String, uid: u32 },
    Compose { account: String, folder: String, uid: u32, kind: Kind },
    Send { account: String, draft: Draft },
    SaveDraft { account: String, draft: Draft },
    Save { account: String, folder: String, uid: u32, index: usize, dir: PathBuf },
    Password { account: String, password: String },
    SignIn { account: String },
    SignOut { account: String },
    /// The window is open (IDLE may run) or gone.
    Live(bool),
    /// The address book changed.
    Addresses,
    /// Looks for the accounts of other mail clients and adds them.
    Import,
    /// The window is gone for good: let go of everything.
    Quit,
    #[doc(hidden)]
    Login { account: String, result: Result<String, String> },
    #[doc(hidden)]
    Idled { account: String, folder: String, generation: u64, changed: bool },
}

/// A message as the window reads it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    pub from: String,
    pub to: String,
    pub cc: String,
    pub subject: String,
    pub date: i64,
    pub text: String,
    pub from_html: bool,
    /// Name, type and size of each attachment.
    pub attachments: Vec<(String, String, usize)>,
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Accounts(Vec<AccountInfo>),
    Folders { account: String, folders: Vec<Folder> },
    Headers { account: String, folder: String, headers: Vec<Header> },
    Shown { account: String, folder: String, uid: u32, shown: Box<Shown> },
    /// A reply, a forward or a draft to write on.
    Draft { account: String, draft: Draft },
    DraftSaved { account: String, uid: Option<u32> },
    Sent { account: String },
    SendFailed { account: String, why: String },
    Saved(PathBuf),
    Notice(String),
    Busy(bool),
    /// The account needs its password (`wrong`: the one it had was refused).
    NeedPassword { account: String, wrong: bool },
    NeedSignIn { account: String, why: String },
    /// The sign-in page to open in a browser.
    Auth { account: String, url: String },
    Addresses(Vec<Addr>),
    /// What each account lacks (account id, need).
    Needs(Vec<(String, Need)>),
}

#[derive(Debug)]
enum Fail {
    Password(bool),
    SignIn(String),
    Msg(String),
}

impl Fail {
    fn msg(e: impl std::fmt::Display) -> Fail {
        Fail::Msg(e.to_string())
    }
}

type Res<T> = Result<T, Fail>;

enum Secret {
    Password(String),
    Token(String),
}

struct Idler {
    generation: u64,
    folder: String,
    stop: Arc<AtomicBool>,
    /// The watcher's connection, once it has one, for `stop` to cut.
    cut: Arc<Mutex<Option<TcpStream>>>,
}

impl Idler {
    fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(c) = self.cut.lock().ok().and_then(|g| g.as_ref().map(TcpStream::try_clone)).and_then(Result::ok) {
            crate::net::cut(&c);
        }
    }
}

struct Acct {
    cfg: Account,
    store: Store,
    imap: Option<Imap>,
    token: Option<(String, Instant)>,
    /// The folder the window last asked for.
    open: String,
    idler: Option<Idler>,
}

pub struct Backend {
    accounts: Vec<Acct>,
    vault: Box<dyn Vault>,
    cmds: Sender<Cmd>,
    contacts: PathBuf,
    data: PathBuf,
    live: bool,
    generation: u64,
    /// The OAuth endpoints, for tests to point at a local server.
    pub oauth: HashMap<String, Oauth>,
    notices: Vec<String>,
}

fn download_name(dir: &Path, name: &str) -> PathBuf {
    let clean: String = name.chars().map(|c| if c.is_control() || c == '/' { '_' } else { c }).collect();
    let clean = clean.trim_start_matches('.');
    let clean = if clean.is_empty() { "allegato" } else { clean };
    let (stem, ext) = match clean.rfind('.') {
        Some(i) if i > 0 => (&clean[..i], &clean[i..]),
        _ => (clean, ""),
    };
    let mut p = dir.join(clean);
    let mut n = 1;
    while p.exists() {
        p = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    p
}

impl Backend {
    /// The accounts of `config`, caches in `data`, the book in `contacts`.
    pub fn open(config: &Path, data: &Path, vault: Box<dyn Vault>, contacts: PathBuf, cmds: Sender<Cmd>) -> std::io::Result<Backend> {
        let (cfgs, notices) = config::load(config);
        crate::store::private_dir(data)?;
        let mut accounts = Vec::new();
        for cfg in cfgs {
            let store = Store::open(data, &cfg.id)?;
            accounts.push(Acct { cfg, store, imap: None, token: None, open: "INBOX".into(), idler: None });
        }
        Ok(Backend { accounts, vault, cmds, contacts, data: data.to_path_buf(), live: false, generation: 0, oauth: HashMap::new(), notices })
    }

    /// What each account lacks, from the file and the secret store.
    fn needs(&mut self, out: &mut dyn FnMut(Event)) {
        let mut v = Vec::new();
        for i in 0..self.accounts.len() {
            let id = self.accounts[i].cfg.id.clone();
            let need = if self.accounts[i].cfg.auth == Auth::Oauth && !self.oauth_of(i).is_some_and(|o| o.configured()) {
                Need::Client
            } else {
                match self.vault.get(&id) {
                    Ok(Some(_)) => Need::Ready,
                    Ok(None) if self.accounts[i].cfg.auth == Auth::Oauth => Need::SignIn,
                    Ok(None) => Need::Password,
                    Err(e) => {
                        log::warn!(target: "mail", "vault: reading the secret of {id} failed: {e} ({e:?})");
                        Need::Ready
                    }
                }
            };
            v.push((id, need));
        }
        out(Event::Needs(v));
    }

    /// Adds the accounts of the other clients to the file, and the new ones to the running set.
    fn import(&mut self, out: &mut dyn FnMut(Event)) {
        let r = crate::import::run_here(true, self.vault.as_mut());
        for l in crate::import::describe(&r) {
            note!("import: {l}");
        }
        let (cfgs, errors) = config::load(&config::path());
        let data = self.data.clone();
        let mut added = 0;
        for cfg in cfgs {
            if self.accounts.iter().any(|a| a.cfg.id == cfg.id) {
                continue;
            }
            if let Ok(store) = Store::open(&data, &cfg.id) {
                self.accounts.push(Acct { cfg, store, imap: None, token: None, open: "INBOX".into(), idler: None });
                added += 1;
            }
        }
        for e in errors {
            out(Event::Notice(e));
        }
        out(Event::Notice(if r.added == 0 { "nessun account nuovo da importare".to_string() } else { format!("importati {} account: serve la password o l'accesso di ognuno", r.added) }));
        out(Event::Accounts(self.infos()));
        for a in &self.accounts {
            let mut folders = a.store.load_folders();
            sort_folders(&mut folders);
            out(Event::Folders { account: a.cfg.id.clone(), folders });
        }
        let _ = added;
        self.needs(out);
    }

    fn find(&self, id: &str) -> Option<usize> {
        self.accounts.iter().position(|a| a.cfg.id == id)
    }

    pub fn infos(&self) -> Vec<AccountInfo> {
        self.accounts.iter().map(|a| AccountInfo { id: a.cfg.id.clone(), label: a.cfg.label.clone(), address: a.cfg.address.clone(), oauth: a.cfg.auth == Auth::Oauth, signature: a.cfg.signature.clone(), gmail: a.cfg.provider == Provider::Gmail }).collect()
    }

    /// What the window shows at start: the accounts, their folders and the addresses, from disk.
    pub fn start(&mut self, out: &mut dyn FnMut(Event)) {
        for n in std::mem::take(&mut self.notices) {
            out(Event::Notice(n));
        }
        out(Event::Accounts(self.infos()));
        for a in &self.accounts {
            let mut folders = a.store.load_folders();
            sort_folders(&mut folders);
            out(Event::Folders { account: a.cfg.id.clone(), folders });
        }
        self.addresses(out);
        self.needs(out);
    }

    fn oauth_of(&self, i: usize) -> Option<Oauth> {
        self.oauth.get(&self.accounts[i].cfg.id).cloned().or_else(|| Oauth::for_account(&self.accounts[i].cfg))
    }

    fn secret(&mut self, i: usize) -> Res<Secret> {
        let id = self.accounts[i].cfg.id.clone();
        let stored = self.vault.get(&id).map_err(Fail::msg)?;
        if self.accounts[i].cfg.auth == Auth::Password {
            return stored.map(Secret::Password).ok_or(Fail::Password(false));
        }
        if let Some((t, until)) = &self.accounts[i].token {
            if *until > Instant::now() {
                return Ok(Secret::Token(t.clone()));
            }
        }
        let refresh = stored.ok_or_else(|| Fail::SignIn(String::new()))?;
        let o = self.oauth_of(i).filter(Oauth::configured).ok_or_else(|| Fail::Msg(format!("{}: manca client-id nel file degli account", self.accounts[i].cfg.label)))?;
        let t = std::time::Instant::now();
        let tokens = o.access(&refresh).map_err(|e| {
            log::warn!(target: "mail", "oauth: access token for {id} refused or failed after {} ms: {e}", t.elapsed().as_millis());
            e
        }).map_err(|e| if e.contains("invalid_grant") || e.contains("expired or revoked") || e.contains(" 400 ") || e.contains(" 401 ") { Fail::SignIn(e) } else { Fail::Msg(e) })?;
        note!("oauth: access token for {} in {} ms", self.accounts[i].cfg.id, t.elapsed().as_millis());
        if let Some(r) = &tokens.refresh {
            self.vault.put(&id, r).map_err(Fail::msg)?;
        }
        self.accounts[i].token = Some((tokens.access.clone(), Instant::now() + Duration::from_secs(tokens.expires_in.saturating_sub(60))));
        Ok(Secret::Token(tokens.access))
    }

    fn login(&mut self, i: usize, c: &mut Imap) -> Res<()> {
        let user = self.accounts[i].cfg.user.clone();
        let secret = self.secret(i)?;
        let r = match &secret {
            Secret::Password(p) => c.login(&user, p),
            Secret::Token(t) => c.login_xoauth2(&user, t),
        };
        match (r, secret) {
            (Ok(()), _) => Ok(()),
            (Err(imap::Error::Auth(_)), Secret::Password(_)) => Err(Fail::Password(true)),
            (Err(imap::Error::Auth(t)), Secret::Token(_)) => {
                self.accounts[i].token = None;
                Err(Fail::Msg(format!("{}: l'accesso è stato rifiutato dal server ({t})", self.accounts[i].cfg.label)))
            }
            (Err(e), _) => Err(Fail::msg(e)),
        }
    }

    fn ensure(&mut self, i: usize) -> Res<()> {
        if self.accounts[i].imap.is_some() {
            return Ok(());
        }
        let server = self.accounts[i].cfg.imap.clone();
        let label = self.accounts[i].cfg.label.clone();
        let had_token = self.accounts[i].token.is_some();
        let mut c = Imap::connect(&server).map_err(|e| Fail::Msg(format!("{label}: {e}")))?;
        if let Err(f) = self.login(i, &mut c) {
            // A token we kept may have been revoked early: once more with a fresh one.
            if !(had_token && matches!(f, Fail::Msg(_))) {
                return Err(f);
            }
            c = Imap::connect(&server).map_err(|e| Fail::Msg(format!("{label}: {e}")))?;
            self.login(i, &mut c)?;
        }
        self.accounts[i].imap = Some(c);
        Ok(())
    }

    /// Runs `f` on the account's connection, connecting first and once more
    /// if the connection broke.
    fn with_imap<T>(&mut self, i: usize, mut f: impl FnMut(&mut Imap) -> imap::Result<T>) -> Res<T> {
        for attempt in 0..2 {
            self.ensure(i)?;
            match f(self.accounts[i].imap.as_mut().unwrap()) {
                Ok(v) => return Ok(v),
                Err(imap::Error::Io(e)) if attempt == 0 => {
                    log::warn!(target: "mail", "imap: {} broke ({e}; {e:?}), connecting again", self.accounts[i].cfg.id);
                    self.accounts[i].imap = None;
                }
                Err(imap::Error::Io(e)) => {
                    log::error!(target: "mail", "imap: {} broke again ({e}; {e:?}), giving up", self.accounts[i].cfg.id);
                    self.accounts[i].imap = None;
                    return Err(Fail::Msg(format!("{}: {e}", self.accounts[i].cfg.label)));
                }
                Err(e) => {
                    log::warn!(target: "mail", "imap: {} command failed: {e:?}", self.accounts[i].cfg.id);
                    return Err(Fail::Msg(format!("{}: {e}", self.accounts[i].cfg.label)));
                }
            }
        }
        unreachable!()
    }

    /// A cache write that failed: the window still has the data, the next start does not.
    fn saved(&self, i: usize, what: &str, folder: &str, r: std::io::Result<()>) {
        if let Err(e) = r {
            log::error!(target: "mail", "store: writing the {what} of {} {folder} failed: {e} ({e:?})", self.accounts[i].cfg.id);
        }
    }

    fn report(&mut self, i: usize, f: Fail, out: &mut dyn FnMut(Event)) {
        let account = self.accounts[i].cfg.id.clone();
        match f {
            Fail::Password(wrong) => {
                log::warn!(target: "mail", "auth: {account} needs its password (wrong one: {wrong})");
                out(Event::NeedPassword { account, wrong });
            }
            Fail::SignIn(why) => {
                log::warn!(target: "mail", "auth: {account} needs a new sign-in ({} chars of reason)", why.len());
                out(Event::NeedSignIn { account, why })
            }
            Fail::Msg(m) => {
                log::error!(target: "mail", "error shown for {account}: {m}");
                out(Event::Notice(m));
            }
        }
    }

    fn headers_event(&self, i: usize, folder: &str, c: &FolderCache) -> Event {
        Event::Headers { account: self.accounts[i].cfg.id.clone(), folder: folder.to_string(), headers: c.headers.clone() }
    }

    fn set_counts(&mut self, i: usize, folder: &str, total: u32, unread: u32, out: &mut dyn FnMut(Event)) {
        let mut folders = self.accounts[i].store.load_folders();
        if let Some(f) = folders.iter_mut().find(|f| f.name == folder) {
            (f.total, f.unread) = (total, unread);
            self.saved(i, "folders", "", self.accounts[i].store.save_folders(&folders));
            sort_folders(&mut folders);
            out(Event::Folders { account: self.accounts[i].cfg.id.clone(), folders });
        }
    }

    fn refresh_folders(&mut self, i: usize, out: &mut dyn FnMut(Event)) -> Res<()> {
        let listed = self.with_imap(i, |c| {
            let mut v = Vec::new();
            for l in c.list()? {
                if l.attrs.iter().any(|a| a.eq_ignore_ascii_case("\\Noselect") || a.eq_ignore_ascii_case("\\NonExistent")) {
                    continue;
                }
                let (total, unread) = c.status(&l.name).unwrap_or((0, 0));
                v.push(Folder { role: Role::from_attrs(&l.name, &l.attrs), name: l.name, unread, total });
            }
            Ok(v)
        })?;
        let mut folders = listed;
        sort_folders(&mut folders);
        let keep: HashSet<&str> = folders.iter().map(|f| f.name.as_str()).collect();
        for old in self.accounts[i].store.load_folders() {
            if !keep.contains(old.name.as_str()) {
                self.accounts[i].store.clear(&old.name);
            }
        }
        self.saved(i, "folders", "", self.accounts[i].store.save_folders(&folders));
        note!("folders: {} for {}", folders.len(), self.accounts[i].cfg.id);
        out(Event::Folders { account: self.accounts[i].cfg.id.clone(), folders });
        Ok(())
    }

    /// Brings a folder's cache up to date with the server.
    fn sync_folder(&mut self, i: usize, folder: &str, out: &mut dyn FnMut(Event)) -> Res<()> {
        let started = Instant::now();
        let cache = self.accounts[i].store.load(folder);
        let limit = self.accounts[i].cfg.fetch as u32;
        let known: Vec<u32> = cache.headers.iter().map(|h| h.uid).collect();
        let (old_validity, account) = (cache.uidvalidity, self.accounts[i].cfg.id.clone());
        struct Got {
            validity: u32,
            uidnext: u32,
            reset: bool,
            flags: Option<HashMap<u32, Flags>>,
            fresh: Vec<Header>,
            counts: (u32, u32),
        }
        let got = self.with_imap(i, |c| {
            let sel = c.select(folder)?;
            let reset = old_validity != 0 && old_validity != sel.uidvalidity;
            let known: &[u32] = if reset { &[] } else { &known };
            let mut flags = None;
            if let Some(min) = known.first() {
                let mut m = HashMap::new();
                for f in c.uid_fetch(&format!("{min}:*"), "UID FLAGS")? {
                    if f.uid != 0 {
                        m.insert(f.uid, Flags::from_imap(f.flags.as_deref().unwrap_or(&[])));
                    }
                }
                flags = Some(m);
            }
            let mut fresh = Vec::new();
            let items = Imap::header_items();
            match known.last() {
                None if sel.exists > 0 => {
                    let first = sel.exists.saturating_sub(limit - 1).max(1);
                    let mut end = sel.exists;
                    while end >= first {
                        let start = end.saturating_sub(CHUNK - 1).max(first);
                        fresh.extend(c.seq_fetch(&format!("{start}:{end}"), &items)?.iter().map(header_of));
                        if end == start {
                            break;
                        }
                        end = start - 1;
                    }
                }
                Some(&max) if sel.uidnext == 0 || sel.uidnext > max + 1 => {
                    fresh.extend(c.uid_fetch(&format!("{}:*", max + 1), &items)?.iter().filter(|f| f.uid > max).map(header_of));
                }
                _ => {}
            }
            let counts = c.status(folder).unwrap_or((sel.exists, 0));
            Ok(Got { validity: sel.uidvalidity, uidnext: sel.uidnext, reset, flags, fresh, counts })
        })?;
        let store = &self.accounts[i].store;
        let mut cache = if got.reset {
            note!("sync: {account} {folder}: UIDVALIDITY changed, cache dropped");
            store.clear(folder);
            FolderCache::default()
        } else {
            cache
        };
        let (before, mut dropped, mut changed) = (cache.headers.len(), 0, 0);
        if let Some(flags) = &got.flags {
            cache.headers.retain(|h| {
                let keep = flags.contains_key(&h.uid);
                if !keep {
                    store.remove(folder, h.uid);
                    dropped += 1;
                }
                keep
            });
            for h in &mut cache.headers {
                if let Some(f) = flags.get(&h.uid) {
                    if *f != h.flags {
                        h.flags = *f;
                        store.set_flags(folder, h.uid, *f);
                        changed += 1;
                    }
                }
            }
        }
        let have: HashSet<u32> = cache.headers.iter().map(|h| h.uid).collect();
        let added = got.fresh.iter().filter(|h| !have.contains(&h.uid)).count();
        cache.headers.extend(got.fresh.into_iter().filter(|h| !have.contains(&h.uid)));
        cache.headers.sort_by_key(|h| h.uid);
        let keep = (limit as usize) * 2;
        if cache.headers.len() > keep {
            let cut = cache.headers.len() - keep;
            for h in cache.headers.drain(..cut) {
                store.remove(folder, h.uid);
            }
        }
        cache.uidvalidity = got.validity;
        cache.uidnext = got.uidnext;
        store.save(folder, &cache).map_err(Fail::msg)?;
        note!("sync: {account} {folder}: {before} known, {added} new, {dropped} gone, {changed} flags changed, {} ms", started.elapsed().as_millis());
        out(self.headers_event(i, folder, &cache));
        let counts = got.counts;
        self.set_counts(i, folder, counts.0, counts.1, out);
        Ok(())
    }

    fn open_folder(&mut self, i: usize, folder: &str, full: bool, out: &mut dyn FnMut(Event)) {
        self.accounts[i].open = folder.to_string();
        let cache = self.accounts[i].store.load(folder);
        out(self.headers_event(i, folder, &cache));
        out(Event::Busy(true));
        let r = (|| {
            if full || self.accounts[i].store.load_folders().is_empty() {
                self.refresh_folders(i, out)?;
            }
            self.sync_folder(i, folder, out)
        })();
        if let Err(f) = r {
            self.report(i, f, out);
        }
        out(Event::Busy(false));
        if self.live {
            self.watch(i);
        }
    }

    /// The message as text for display and the raw bytes (fetched and cached if need be).
    fn raw(&mut self, i: usize, folder: &str, uid: u32) -> Res<Vec<u8>> {
        if let Some(b) = self.accounts[i].store.body(folder, uid) {
            return Ok(b);
        }
        let t = Instant::now();
        let raw = self.with_imap(i, |c| {
            c.select(folder)?;
            c.body(uid)
        })?;
        let raw = raw.ok_or_else(|| Fail::Msg("il messaggio non c'è più sul server".into()))?;
        let flags = self.accounts[i].store.load(folder).headers.iter().find(|h| h.uid == uid).map_or(Flags::default(), |h| h.flags);
        note!("body: {} {folder} uid {uid}: {} bytes in {} ms", self.accounts[i].cfg.id, raw.len(), t.elapsed().as_millis());
        self.accounts[i].store.put_body(folder, uid, flags, &raw).map_err(Fail::msg)?;
        Ok(raw)
    }

    fn show(&mut self, i: usize, folder: &str, uid: u32, out: &mut dyn FnMut(Event)) {
        out(Event::Busy(true));
        match self.raw(i, folder, uid) {
            Ok(raw) => {
                let m = mime::parse(&raw);
                let h = &m.headers;
                let shown = Shown {
                    from: h.text("from"),
                    to: h.text("to"),
                    cc: h.text("cc"),
                    subject: h.text("subject"),
                    date: crate::util::parse_date(&h.text("date")),
                    text: m.text.clone(),
                    from_html: m.from_html,
                    attachments: m.attachments.iter().map(|a| (a.name.clone(), a.content_type.clone(), a.data.len())).collect(),
                };
                let account = self.accounts[i].cfg.id.clone();
                out(Event::Shown { account, folder: folder.to_string(), uid, shown: Box::new(shown) });
                let unseen = self.accounts[i].store.load(folder).headers.iter().any(|h| h.uid == uid && h.unread());
                if unseen {
                    self.flag(i, folder, uid, Flags::SEEN, true, out);
                }
            }
            Err(f) => self.report(i, f, out),
        }
        out(Event::Busy(false));
    }

    fn flag(&mut self, i: usize, folder: &str, uid: u32, flag: u8, on: bool, out: &mut dyn FnMut(Event)) {
        let mut cache = self.accounts[i].store.load(folder);
        if let Some(h) = cache.headers.iter_mut().find(|h| h.uid == uid) {
            let was = h.flags;
            h.flags = h.flags.with(flag, on);
            self.accounts[i].store.set_flags(folder, uid, h.flags);
            let moved = flag == Flags::SEEN && was.has(Flags::SEEN) != on;
            self.saved(i, "headers", folder, self.accounts[i].store.save(folder, &cache));
            out(self.headers_event(i, folder, &cache));
            if moved {
                // The server counts every message, the cache only what it holds: move its count by one.
                if let Some(f) = self.accounts[i].store.load_folders().iter().find(|f| f.name == folder) {
                    let (t, u) = (f.total, if on { f.unread.saturating_sub(1) } else { f.unread + 1 });
                    self.set_counts(i, folder, t, u, out);
                }
            }
        }
        if let Err(f) = self.with_imap(i, |c| {
            c.select(folder)?;
            c.set_flag(uid, flag, on)
        }) {
            self.report(i, f, out);
        }
    }

    fn folder_of(&mut self, i: usize, role: Role) -> Option<String> {
        self.accounts[i].store.load_folders().into_iter().find(|f| f.role == role).map(|f| f.name)
    }

    fn move_msg(&mut self, i: usize, folder: &str, uid: u32, to: To, out: &mut dyn FnMut(Event)) {
        let role = match to {
            To::Trash => Role::Trash,
            To::Archive => Role::Archive,
            To::Junk => Role::Junk,
            To::Inbox => Role::Inbox,
        };
        let Some(dest) = self.folder_of(i, role) else {
            return out(Event::Notice(format!("{}: manca la cartella di destinazione", self.accounts[i].cfg.label)));
        };
        out(Event::Busy(true));
        let r = self.with_imap(i, |c| {
            c.select(folder)?;
            c.move_to(uid, &dest)
        });
        match r {
            Ok(()) => self.forget(i, folder, uid, out),
            Err(f) => self.report(i, f, out),
        }
        out(Event::Busy(false));
    }

    /// Drops a message from a folder's cache (it left the folder).
    fn forget(&mut self, i: usize, folder: &str, uid: u32, out: &mut dyn FnMut(Event)) {
        let mut cache = self.accounts[i].store.load(folder);
        let unread = cache.headers.iter().any(|h| h.uid == uid && h.unread());
        cache.headers.retain(|h| h.uid != uid);
        self.accounts[i].store.remove(folder, uid);
        self.saved(i, "headers", folder, self.accounts[i].store.save(folder, &cache));
        out(self.headers_event(i, folder, &cache));
        let folders = self.accounts[i].store.load_folders();
        if let Some(f) = folders.iter().find(|f| f.name == folder) {
            let (t, u) = (f.total.saturating_sub(1), f.unread.saturating_sub(unread as u32));
            self.set_counts(i, folder, t, u, out);
        }
    }

    fn delete(&mut self, i: usize, folder: &str, uid: u32, out: &mut dyn FnMut(Event)) {
        out(Event::Busy(true));
        match self.with_imap(i, |c| {
            c.select(folder)?;
            c.expunge_uid(uid)
        }) {
            Ok(()) => self.forget(i, folder, uid, out),
            Err(f) => self.report(i, f, out),
        }
        out(Event::Busy(false));
    }

    fn compose(&mut self, i: usize, folder: &str, uid: u32, kind: Kind, out: &mut dyn FnMut(Event)) {
        match self.raw(i, folder, uid) {
            Ok(raw) => {
                let m = mime::parse(&raw);
                let me = &self.accounts[i].cfg.address;
                let mut draft = match kind {
                    Kind::Reply => compose::reply(&m, me, false),
                    Kind::ReplyAll => compose::reply(&m, me, true),
                    Kind::Forward => compose::forward(&m),
                    Kind::Edit => Draft { resume: Some(uid), ..compose::from_message(&m) },
                };
                if kind == Kind::Edit {
                    draft.resume = Some(uid);
                }
                out(Event::Draft { account: self.accounts[i].cfg.id.clone(), draft });
            }
            Err(f) => self.report(i, f, out),
        }
    }

    fn sender(&self, i: usize) -> Addr {
        let c = &self.accounts[i].cfg;
        Addr { name: c.name.clone(), email: c.address.clone() }
    }

    fn append_to(&mut self, i: usize, role: Role, flags: Flags, raw: &[u8]) -> Res<Option<u32>> {
        let folder = match self.folder_of(i, role) {
            Some(f) => f,
            None => {
                self.refresh_folders(i, &mut |_| {})?;
                self.folder_of(i, role).ok_or_else(|| Fail::Msg("manca la cartella sul server".into()))?
            }
        };
        let uid = self.with_imap(i, |c| c.append(&folder, flags, raw))?;
        // A message that is in the folder now shows in its list at the next look.
        Ok(uid)
    }

    fn discard_draft(&mut self, i: usize, uid: u32) {
        let Some(folder) = self.folder_of(i, Role::Drafts) else { return };
        if let Err(e) = self.with_imap(i, |c| {
            c.select(&folder)?;
            c.expunge_uid(uid)
        }) {
            log::warn!(target: "mail", "draft: removing the old one from {} {folder} uid {uid} failed: {e:?}", self.accounts[i].cfg.id);
        }
        let mut cache = self.accounts[i].store.load(&folder);
        cache.headers.retain(|h| h.uid != uid);
        self.accounts[i].store.remove(&folder, uid);
        self.saved(i, "headers", &folder, self.accounts[i].store.save(&folder, &cache));
    }

    fn save_draft(&mut self, i: usize, draft: Draft, out: &mut dyn FnMut(Event)) {
        out(Event::Busy(true));
        let raw = compose::build(&self.sender(i), &draft, now());
        let account = self.accounts[i].cfg.id.clone();
        match self.append_to(i, Role::Drafts, Flags(Flags::DRAFT | Flags::SEEN), &raw) {
            Ok(uid) => {
                if let Some(old) = draft.resume {
                    self.discard_draft(i, old);
                }
                note!("draft: saved for {account}");
                out(Event::DraftSaved { account: account.clone(), uid });
                if let Some(f) = self.folder_of(i, Role::Drafts) {
                    if let Err(e) = self.sync_folder(i, &f, out) {
                        log::warn!(target: "mail", "sync: {account} {f} after saving a draft failed: {e:?}");
                    }
                }
            }
            Err(f) => self.report(i, f, out),
        }
        out(Event::Busy(false));
    }

    fn send(&mut self, i: usize, draft: Draft, out: &mut dyn FnMut(Event)) {
        let account = self.accounts[i].cfg.id.clone();
        let rcpts = compose::recipients(&draft);
        if rcpts.is_empty() {
            return out(Event::SendFailed { account, why: "manca il destinatario".into() });
        }
        out(Event::Busy(true));
        let fail = |out: &mut dyn FnMut(Event), why: String| {
            log::error!(target: "mail", "send: failed: {why}");
            out(Event::SendFailed { account: account.clone(), why });
        };
        let from = self.sender(i);
        let draft = Draft { reply_to: self.accounts[i].cfg.reply_to.clone(), ..draft };
        let raw = compose::build(&from, &draft, now());
        let cfg = self.accounts[i].cfg.clone();
        let cred = match self.secret(i) {
            Ok(Secret::Password(password)) => smtp::Cred::Password { user: cfg.user.clone(), password },
            Ok(Secret::Token(token)) => smtp::Cred::Token { user: cfg.address.clone(), token },
            Err(Fail::Password(_)) => {
                fail(out, "manca la password dell'account".into());
                out(Event::NeedPassword { account: account.clone(), wrong: false });
                return out(Event::Busy(false));
            }
            Err(Fail::SignIn(w)) => {
                fail(out, "l'accesso è scaduto: Ctrl+G".into());
                out(Event::NeedSignIn { account: account.clone(), why: w });
                return out(Event::Busy(false));
            }
            Err(Fail::Msg(m)) => {
                fail(out, m);
                return out(Event::Busy(false));
            }
        };
        let helo = std::env::var("HOSTNAME").ok().filter(|h| h.is_ascii() && !h.is_empty()).unwrap_or_else(|| "localhost".into());
        let r = smtp::send(&cfg.smtp, &helo, &cred, &cfg.address, &rcpts, &raw);
        if let Err(e) = r {
            fail(out, format!("{}: {e}", cfg.label));
            return out(Event::Busy(false));
        }
        out(Event::Sent { account: account.clone() });
        if cfg.save_sent {
            if let Err(f) = self.append_to(i, Role::Sent, Flags(Flags::SEEN), &raw) {
                self.report(i, f, out);
            }
        }
        if let Some(old) = draft.resume {
            self.discard_draft(i, old);
        }
        let people: Vec<Addr> = [&draft.to, &draft.cc, &draft.bcc].iter().flat_map(|f| compose::addresses(f)).filter(|a| !a.email.eq_ignore_ascii_case(&cfg.address)).collect();
        if let Err(e) = self.remember(&people) {
            log::warn!(target: "mail", "contacts: remembering the recipients failed: {e}");
        }
        out(Event::Busy(false));
    }

    /// The people written to become the address book's source `mail`.
    fn remember(&mut self, people: &[Addr]) -> std::io::Result<()> {
        use ::contacts::{store::Store as Book, Record};
        let (store, mut book) = Book::open(&self.contacts)?;
        let mut records: Vec<Record> = book.source("mail").into_iter().cloned().collect();
        let t = now();
        for p in people {
            let key = format!("mail:{}", p.email.to_lowercase());
            match records.iter_mut().find(|r| r.key == key) {
                Some(r) => {
                    r.seen = t;
                    if r.name.is_empty() {
                        r.name = p.name.clone();
                    }
                }
                None => records.push(Record { key, name: p.name.clone(), emails: vec![p.email.to_lowercase()], seen: t, ..Default::default() }),
            }
        }
        book.replace_source("mail", records, t);
        store.save_source(&book, "mail")
    }

    fn addresses(&mut self, out: &mut dyn FnMut(Event)) {
        let Ok((_, book)) = ::contacts::store::Store::open(&self.contacts) else { return };
        let mut seen = HashSet::new();
        let mut v = Vec::new();
        for c in book.merged() {
            for e in &c.emails {
                if seen.insert(e.to_lowercase()) {
                    v.push(Addr { name: c.name.clone(), email: e.clone() });
                }
            }
        }
        v.sort_by_key(|a| (a.name.to_lowercase(), a.email.clone()));
        out(Event::Addresses(v));
    }

    fn save_attachment(&mut self, i: usize, folder: &str, uid: u32, index: usize, dir: &Path, out: &mut dyn FnMut(Event)) {
        out(Event::Busy(true));
        match self.raw(i, folder, uid) {
            Ok(raw) => {
                let m = mime::parse(&raw);
                match m.attachments.get(index) {
                    Some(a) => {
                        let result = std::fs::create_dir_all(dir).and_then(|_| {
                            let path = download_name(dir, &a.name);
                            std::fs::write(&path, &a.data).map(|_| path)
                        });
                        match result {
                            Ok(p) => {
                                note!("attachment: saved {} bytes", a.data.len());
                                out(Event::Saved(p));
                            }
                            Err(e) => {
                                log::error!(target: "mail", "attachment: saving uid {uid} of {folder} failed: {e} ({e:?})");
                                out(Event::Notice(format!("non salvato: {e}")));
                            }
                        }
                    }
                    None => {
                        log::warn!(target: "mail", "attachment: no part {index} in uid {uid} of {folder}");
                        out(Event::Notice("allegato non trovato".into()));
                    }
                }
            }
            Err(f) => self.report(i, f, out),
        }
        out(Event::Busy(false));
    }

    fn sign_in(&mut self, i: usize, out: &mut dyn FnMut(Event)) {
        let label = self.accounts[i].cfg.label.clone();
        let Some(o) = self.oauth_of(i) else { return out(Event::Notice(format!("{label}: l'accesso con password non ha un accesso web"))) };
        if !o.configured() {
            return out(Event::Notice(format!("{label}: manca client-id nel file degli account ({})", config::path().display())));
        }
        match o.begin(&self.accounts[i].cfg.address) {
            Err(e) => out(Event::Notice(e)),
            Ok(login) => {
                let account = self.accounts[i].cfg.id.clone();
                out(Event::Auth { account: account.clone(), url: login.url.clone() });
                let cmds = self.cmds.clone();
                let name = o.name;
                std::thread::spawn(move || {
                    let r = login.wait(Duration::from_secs(300), name).and_then(|code| login.finish(&o, &code)).map(|(refresh, _)| refresh);
                    let _ = cmds.send(Cmd::Login { account, result: r });
                });
            }
        }
    }

    fn watch(&mut self, i: usize) {
        let folder = self.accounts[i].open.clone();
        if self.accounts[i].idler.as_ref().is_some_and(|d| d.folder == folder && !d.stop.load(Ordering::SeqCst)) {
            return;
        }
        self.stop_idle(i);
        let cfg = self.accounts[i].cfg.clone();
        let secret = match self.secret(i) {
            Ok(s) => s,
            Err(e) => {
                log::warn!(target: "mail", "idle: no secret for {}, not watching: {e:?}", cfg.id);
                return;
            }
        };
        self.generation += 1;
        let (generation, stop) = (self.generation, Arc::new(AtomicBool::new(false)));
        let (cmds, flag) = (self.cmds.clone(), stop.clone());
        let (f2, id) = (folder.clone(), cfg.id.clone());
        let known_next = self.accounts[i].store.load(&folder).uidnext;
        let cut: Arc<Mutex<Option<TcpStream>>> = Arc::default();
        let slot = cut.clone();
        let spawned = std::thread::Builder::new().name("idle".into()).spawn(move || {
            let r = (|| -> imap::Result<bool> {
                let mut c = Imap::connect(&cfg.imap)?;
                if let Ok(s) = c.cutter() {
                    if let Ok(mut g) = slot.lock() {
                        *g = Some(s);
                    }
                }
                if flag.load(Ordering::SeqCst) {
                    return Ok(false);
                }
                match &secret {
                    Secret::Password(p) => c.login(&cfg.user, p)?,
                    Secret::Token(t) => c.login_xoauth2(&cfg.user, t)?,
                }
                if !c.has("IDLE") {
                    return Err(imap::Error::No("the server has no IDLE".into()));
                }
                let sel = c.select(&f2)?;
                // Mail that came between the last sync and now.
                if sel.uidnext != known_next {
                    c.logout();
                    return Ok(true);
                }
                let changed = c.idle(IDLE_FOR)?;
                c.logout();
                Ok(changed)
            })();
            if flag.load(Ordering::SeqCst) {
                return;
            }
            let changed = match r {
                Ok(c) => c,
                Err(e) => {
                    log::warn!(target: "mail", "idle: {id}: {e}; {e:?}; again in 30 s");
                    for _ in 0..30 {
                        std::thread::sleep(Duration::from_secs(1));
                        if flag.load(Ordering::SeqCst) {
                            return;
                        }
                    }
                    false
                }
            };
            let _ = cmds.send(Cmd::Idled { account: id, folder: f2, generation, changed });
        });
        if spawned.is_err() {
            return;
        }
        self.accounts[i].idler = Some(Idler { generation, folder, stop, cut });
    }

    fn stop_idle(&mut self, i: usize) {
        if let Some(d) = self.accounts[i].idler.take() {
            d.stop();
        }
    }

    pub fn handle(&mut self, cmd: Cmd, out: &mut dyn FnMut(Event)) {
        let started = Instant::now();
        let name = match &cmd {
            Cmd::Open { .. } => "open",
            Cmd::Refresh { .. } => "refresh",
            Cmd::Show { .. } => "show",
            Cmd::Flag { .. } => "flag",
            Cmd::Move { .. } => "move",
            Cmd::Delete { .. } => "delete",
            Cmd::Compose { .. } => "compose",
            Cmd::Send { draft, .. } => {
                note!("cmd: send ({} chars)", draft.body.len());
                "send"
            }
            Cmd::SaveDraft { .. } => "save-draft",
            Cmd::Save { .. } => "save-attachment",
            Cmd::Password { .. } => "password",
            Cmd::SignIn { .. } => "sign-in",
            Cmd::SignOut { .. } => "sign-out",
            Cmd::Live(_) => "live",
            Cmd::Addresses => "addresses",
            Cmd::Quit => "quit",
            Cmd::Import => "import",
            Cmd::Login { .. } => "login",
            Cmd::Idled { .. } => "idled",
        };
        let account = match &cmd {
            Cmd::Open { account, .. } | Cmd::Refresh { account, .. } | Cmd::Show { account, .. } | Cmd::Flag { account, .. } | Cmd::Move { account, .. } | Cmd::Delete { account, .. } | Cmd::Compose { account, .. } | Cmd::Send { account, .. } | Cmd::SaveDraft { account, .. } | Cmd::Save { account, .. } | Cmd::Password { account, .. } | Cmd::SignIn { account } | Cmd::SignOut { account } | Cmd::Login { account, .. } | Cmd::Idled { account, .. } => self.find(account),
            _ => None,
        };
        note!("cmd: {name}{}", account.map_or(String::new(), |i| format!(" ({})", self.accounts[i].cfg.id)));
        match (cmd, account) {
            (Cmd::Live(on), _) => {
                self.live = on;
                for i in 0..self.accounts.len() {
                    if on {
                        if self.accounts[i].imap.is_some() {
                            self.watch(i);
                        }
                    } else {
                        self.stop_idle(i);
                        if let Some(mut c) = self.accounts[i].imap.take() {
                            c.logout();
                        }
                    }
                }
            }
            (Cmd::Addresses, _) => self.addresses(out),
            (Cmd::Import, _) => self.import(out),
            (Cmd::Quit, _) => self.handle(Cmd::Live(false), out),
            (Cmd::Open { folder, .. }, Some(i)) => self.open_folder(i, &folder, false, out),
            (Cmd::Refresh { folder, .. }, Some(i)) => self.open_folder(i, &folder, true, out),
            (Cmd::Show { folder, uid, .. }, Some(i)) => self.show(i, &folder, uid, out),
            (Cmd::Flag { folder, uid, flag, on, .. }, Some(i)) => self.flag(i, &folder, uid, flag, on, out),
            (Cmd::Move { folder, uid, to, .. }, Some(i)) => self.move_msg(i, &folder, uid, to, out),
            (Cmd::Delete { folder, uid, .. }, Some(i)) => self.delete(i, &folder, uid, out),
            (Cmd::Compose { folder, uid, kind, .. }, Some(i)) => self.compose(i, &folder, uid, kind, out),
            (Cmd::Send { draft, .. }, Some(i)) => self.send(i, draft, out),
            (Cmd::SaveDraft { draft, .. }, Some(i)) => self.save_draft(i, draft, out),
            (Cmd::Save { folder, uid, index, dir, .. }, Some(i)) => self.save_attachment(i, &folder, uid, index, &dir, out),
            (Cmd::Password { password, .. }, Some(i)) => {
                let id = self.accounts[i].cfg.id.clone();
                match self.vault.put(&id, &password) {
                    Ok(()) => {
                        self.accounts[i].imap = None;
                        self.needs(out);
                        let folder = self.accounts[i].open.clone();
                        self.open_folder(i, &folder, true, out);
                    }
                    Err(e) => out(Event::Notice(e)),
                }
            }
            (Cmd::SignIn { .. }, Some(i)) => self.sign_in(i, out),
            (Cmd::SignOut { .. }, Some(i)) => {
                let id = self.accounts[i].cfg.id.clone();
                self.stop_idle(i);
                self.accounts[i].imap = None;
                self.accounts[i].token = None;
                if let Err(e) = self.vault.remove(&id) {
                    out(Event::Notice(e));
                }
                self.needs(out);
            }
            (Cmd::Login { result, .. }, Some(i)) => match result {
                Ok(refresh) => {
                    let id = self.accounts[i].cfg.id.clone();
                    match self.vault.put(&id, &refresh) {
                        Ok(()) => {
                            self.accounts[i].token = None;
                            self.accounts[i].imap = None;
                            self.needs(out);
                            let folder = self.accounts[i].open.clone();
                            self.open_folder(i, &folder, true, out);
                        }
                        Err(e) => {
                            log::error!(target: "mail", "login: keeping the refresh token of {id} failed: {e}");
                            out(Event::Notice(e));
                        }
                    }
                }
                Err(e) => {
                    log::error!(target: "mail", "login: sign-in of {} failed: {e}", self.accounts[i].cfg.id);
                    out(Event::Notice(e));
                }
            },
            (Cmd::Idled { folder, generation, changed, .. }, Some(i)) => {
                if self.accounts[i].idler.as_ref().is_some_and(|d| d.generation == generation) {
                    self.accounts[i].idler = None;
                    if changed && self.accounts[i].open == folder {
                        out(Event::Busy(true));
                        if let Err(f) = self.sync_folder(i, &folder, out) {
                            self.report(i, f, out);
                        }
                        out(Event::Busy(false));
                    }
                    if self.live {
                        self.watch(i);
                    }
                }
            }
            (_, None) => note!("cmd: {name}: no such account"),
        }
        note!("cmd: {name} done in {} ms", started.elapsed().as_millis());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{message, token_server, ImapMock, SmtpMock};
    use crate::secret::Memory;
    use std::sync::mpsc::{channel, Receiver};

    struct Rig {
        b: Backend,
        imap: ImapMock,
        smtp: SmtpMock,
        root: PathBuf,
        rx: Receiver<Cmd>,
        events: Vec<Event>,
    }

    const FOLDERS: [(&str, &[&str]); 5] = [("INBOX", &[]), ("Sent", &["\\Sent"]), ("Drafts", &["\\Drafts"]), ("Trash", &["\\Trash"]), ("Archive", &["\\Archive"])];

    fn rig(name: &str, extra: &str, secret: Option<&str>) -> Rig {
        let root = std::env::temp_dir().join(format!("mail-backend-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let imap = ImapMock::start(FOLDERS.to_vec());
        let smtp = SmtpMock::start();
        let conf = format!("account: Casa\naddress: me@example.org\nname: Davide\nimap: 127.0.0.1:{} none\nsmtp: 127.0.0.1:{} none\nuser: me\nsave-sent: yes\n{extra}\n", imap.server.port, smtp.server.port);
        std::fs::write(root.join("config"), conf).unwrap();
        let mut vault = Memory::default();
        if let Some(s) = secret {
            vault.put("casa", s).unwrap();
        }
        let (tx, rx) = channel();
        let b = Backend::open(&root.join("config"), &root.join("data"), Box::new(vault), root.join("contacts"), tx).unwrap();
        Rig { b, imap, smtp, root, rx, events: Vec::new() }
    }

    impl Rig {
        fn run(&mut self, cmd: Cmd) -> Vec<Event> {
            let mut ev = Vec::new();
            self.b.handle(cmd, &mut |e| ev.push(e));
            let copy: Vec<Event> = ev.iter().map(clone_event).collect();
            self.events.extend(copy);
            ev
        }

        fn open(&mut self) -> Vec<Event> {
            self.run(Cmd::Open { account: "casa".into(), folder: "INBOX".into() })
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn clone_event(e: &Event) -> Event {
        match e {
            Event::Notice(n) => Event::Notice(n.clone()),
            Event::Busy(b) => Event::Busy(*b),
            _ => Event::Busy(false),
        }
    }

    fn headers(ev: &[Event], folder: &str) -> Vec<Header> {
        ev.iter().rev().find_map(|e| match e {
            Event::Headers { folder: f, headers, .. } if f == folder => Some(headers.clone()),
            _ => None,
        }).unwrap_or_default()
    }

    fn folders(ev: &[Event]) -> Vec<Folder> {
        ev.iter().rev().find_map(|e| if let Event::Folders { folders, .. } = e { Some(folders.clone()) } else { None }).unwrap_or_default()
    }

    fn notice(ev: &[Event]) -> Option<String> {
        ev.iter().find_map(|e| if let Event::Notice(n) = e { Some(n.clone()) } else { None })
    }

    #[test]
    fn the_first_open_lists_folders_and_headers_and_the_next_is_incremental() {
        let mut r = rig("sync", "fetch: 20", Some("secret"));
        for k in 1..=3 {
            r.imap.deliver("INBOX", if k == 1 { &["\\Seen"] } else { &[] }, message("Anna <anna@example.com>", &format!("Messaggio {k}"), &format!("<{k}@x>"), "", "corpo"));
        }
        let ev = r.open();
        let f = folders(&ev);
        assert_eq!(f.iter().map(|f| (f.role, f.unread, f.total)).collect::<Vec<_>>(), vec![(Role::Inbox, 2, 3), (Role::Drafts, 0, 0), (Role::Sent, 0, 0), (Role::Archive, 0, 0), (Role::Trash, 0, 0)]);
        let h = headers(&ev, "INBOX");
        assert_eq!(h.iter().map(|h| (h.uid, h.subject.as_str(), h.unread())).collect::<Vec<_>>(), vec![(1, "Messaggio 1", false), (2, "Messaggio 2", true), (3, "Messaggio 3", true)]);
        assert!(h.iter().all(|h| h.sender() == "Anna" && h.date == 1_797_498_000));
        // The server changes: one read elsewhere, one deleted, one new.
        r.imap.state.lock().unwrap().boxes[0].msgs.iter_mut().find(|m| m.uid == 2).unwrap().flags.push("\\Seen".into());
        r.imap.state.lock().unwrap().boxes[0].msgs.retain(|m| m.uid != 1);
        r.imap.deliver("INBOX", &[], message("Bruno <b@example.com>", "Quarto", "<4@x>", "<3@x>", "x"));
        let before = r.imap.commands().len();
        let ev = r.run(Cmd::Open { account: "casa".into(), folder: "INBOX".into() });
        let h = headers(&ev, "INBOX");
        assert_eq!(h.iter().map(|h| (h.uid, h.unread())).collect::<Vec<_>>(), vec![(2, false), (3, true), (4, true)]);
        let asked: Vec<String> = r.imap.commands()[before..].to_vec();
        assert!(asked.iter().any(|c| c == "UID FETCH 1:* (UID FLAGS)") && asked.iter().any(|c| c.starts_with("UID FETCH 4:* (")), "{asked:?}");
        assert!(!asked.iter().any(|c| c.starts_with("FETCH")), "no full fetch the second time");
        // A new UIDVALIDITY drops the cache.
        r.imap.state.lock().unwrap().boxes[0].uidvalidity = 999;
        let ev = r.run(Cmd::Open { account: "casa".into(), folder: "INBOX".into() });
        assert_eq!(headers(&ev, "INBOX").len(), 3);
        assert_eq!(r.b.accounts[0].store.load("INBOX").uidvalidity, 999);
    }

    #[test]
    fn only_the_newest_headers_come_the_first_time() {
        let mut r = rig("limit", "fetch: 20", Some("secret"));
        for k in 1..=130 {
            r.imap.deliver("INBOX", &["\\Seen"], message("a@x.it", &format!("m{k}"), &format!("<{k}@x>"), "", "x"));
        }
        let h = headers(&r.open(), "INBOX");
        assert_eq!((h.len(), h[0].uid, h.last().unwrap().uid), (20, 111, 130));
    }

    #[test]
    fn opening_a_message_fetches_it_once_files_it_and_marks_it_read() {
        let mut r = rig("show", "", Some("secret"));
        let raw = "From: Anna <anna@example.com>\r\nTo: me@example.org\r\nSubject: Foto\r\nDate: Thu, 17 Dec 2026 10:00:00 +0100\r\nMessage-ID: <1@x>\r\nContent-Type: multipart/mixed; boundary=B\r\n\r\n--B\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nGuarda la foto\r\n--B\r\nContent-Type: image/png; name=\"f.png\"\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0K\r\n--B--\r\n";
        let uid = r.imap.deliver("INBOX", &[], raw.as_bytes().to_vec());
        let h = headers(&r.open(), "INBOX");
        assert!(h[0].attach && !h[0].cached);
        let ev = r.run(Cmd::Show { account: "casa".into(), folder: "INBOX".into(), uid });
        let Some(Event::Shown { shown, .. }) = ev.iter().find(|e| matches!(e, Event::Shown { .. })) else { panic!("{ev:?}") };
        assert_eq!((shown.subject.as_str(), shown.text.as_str(), shown.attachments.clone()), ("Foto", "Guarda la foto", vec![("f.png".to_string(), "image/png".to_string(), 6)]));
        assert_eq!(r.imap.flags("INBOX", uid).unwrap(), vec!["\\Seen"], "read on the server too");
        let h = headers(&ev, "INBOX");
        assert!(!h[0].unread() && h[0].cached);
        assert!(folders(&ev).iter().any(|f| f.role == Role::Inbox && f.unread == 0));
        let bodies = |r: &Rig| r.imap.commands().iter().filter(|c| c.contains("BODY.PEEK[]")).count();
        assert_eq!(bodies(&r), 1);
        r.run(Cmd::Show { account: "casa".into(), folder: "INBOX".into(), uid });
        assert_eq!(bodies(&r), 1, "the second time it comes from the Maildir");
        let saved = r.run(Cmd::Save { account: "casa".into(), folder: "INBOX".into(), uid, index: 0, dir: r.root.join("dl") });
        let again = r.run(Cmd::Save { account: "casa".into(), folder: "INBOX".into(), uid, index: 0, dir: r.root.join("dl") });
        let paths: Vec<&PathBuf> = saved.iter().chain(&again).filter_map(|e| if let Event::Saved(p) = e { Some(p) } else { None }).collect();
        assert_eq!(paths.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>(), vec!["f.png", "f (1).png"]);
        assert_eq!(std::fs::read(paths[0]).unwrap().len(), 6);
    }

    #[test]
    fn flags_moves_and_deletes_reach_the_server_and_the_cache() {
        let mut r = rig("flags", "", Some("secret"));
        let u1 = r.imap.deliver("INBOX", &[], message("a@x.it", "Uno", "<1@x>", "", "x"));
        let u2 = r.imap.deliver("INBOX", &[], message("b@x.it", "Due", "<2@x>", "", "y"));
        r.open();
        let ev = r.run(Cmd::Flag { account: "casa".into(), folder: "INBOX".into(), uid: u1, flag: Flags::FLAGGED, on: true });
        assert!(headers(&ev, "INBOX")[0].flags.has(Flags::FLAGGED));
        assert_eq!(r.imap.flags("INBOX", u1).unwrap(), vec!["\\Flagged"]);
        let ev = r.run(Cmd::Flag { account: "casa".into(), folder: "INBOX".into(), uid: u1, flag: Flags::SEEN, on: true });
        assert_eq!(folders(&ev).iter().find(|f| f.role == Role::Inbox).unwrap().unread, 1);
        let ev = r.run(Cmd::Move { account: "casa".into(), folder: "INBOX".into(), uid: u1, to: To::Archive });
        assert_eq!((headers(&ev, "INBOX").len(), r.imap.count("INBOX"), r.imap.count("Archive")), (1, 1, 1));
        r.run(Cmd::Move { account: "casa".into(), folder: "INBOX".into(), uid: u2, to: To::Trash });
        let ev = r.run(Cmd::Open { account: "casa".into(), folder: "Trash".into() });
        let t = headers(&ev, "Trash");
        assert_eq!(t.len(), 1);
        let ev = r.run(Cmd::Delete { account: "casa".into(), folder: "Trash".into(), uid: t[0].uid });
        assert_eq!((headers(&ev, "Trash").len(), r.imap.count("Trash")), (0, 0));
    }

    #[test]
    fn a_reply_is_sent_filed_in_sent_and_its_people_go_to_the_address_book() {
        let mut r = rig("send", "", Some("secret"));
        // The book already knows Anna.
        let dir = r.root.join("contacts");
        let (store, mut book) = ::contacts::store::Store::open(&dir).unwrap();
        book.replace_source("google", vec![::contacts::Record { key: "google:people/1".into(), name: "Anna Rossi".into(), emails: vec!["anna@example.com".into()], ..Default::default() }], 1);
        store.save_source(&book, "google").unwrap();
        let ev = r.run(Cmd::Addresses);
        assert_eq!(ev, vec![Event::Addresses(vec![Addr { name: "Anna Rossi".into(), email: "anna@example.com".into() }])]);
        let uid = r.imap.deliver("INBOX", &[], message("Anna Rossi <anna@example.com>", "Pranzo?", "<1@x>", "", "Ci vediamo?"));
        r.open();
        let ev = r.run(Cmd::Compose { account: "casa".into(), folder: "INBOX".into(), uid, kind: Kind::Reply });
        let Some(Event::Draft { draft, .. }) = ev.into_iter().find(|e| matches!(e, Event::Draft { .. })) else { panic!() };
        assert_eq!((draft.to.as_str(), draft.subject.as_str(), draft.in_reply_to.as_str()), ("Anna Rossi <anna@example.com>", "Re: Pranzo?", "<1@x>"));
        let mut draft = draft;
        draft.body = format!("Volentieri.{}", draft.body);
        draft.cc = "Nuovo Amico <nuovo@example.net>".into();
        let ev = r.run(Cmd::Send { account: "casa".into(), draft });
        assert!(ev.iter().any(|e| matches!(e, Event::Sent { .. })), "{ev:?}");
        let sent = r.smtp.sent.lock().unwrap();
        assert_eq!((sent.len(), sent[0].from.as_str(), sent[0].to.clone()), (1, "me@example.org", vec!["anna@example.com".to_string(), "nuovo@example.net".to_string()]));
        assert!(sent[0].data.contains("Subject: Re: Pranzo?") && sent[0].data.contains("In-Reply-To: <1@x>") && sent[0].data.contains("> Ci vediamo?"));
        drop(sent);
        assert_eq!(r.imap.count("Sent"), 1, "the copy");
        let (_, book) = ::contacts::store::Store::open(&dir).unwrap();
        let mail = book.source("mail");
        assert_eq!(mail.iter().map(|m| (m.key.as_str(), m.name.as_str())).collect::<Vec<_>>(), vec![("mail:anna@example.com", "Anna Rossi"), ("mail:nuovo@example.net", "Nuovo Amico")]);
        assert_eq!(book.merged().len(), 2, "Anna is one contact for google and mail");
    }

    #[test]
    fn a_failed_send_says_why_and_files_nothing() {
        let mut r = rig("sendfail", "", Some("wrong"));
        let ev = r.run(Cmd::Send { account: "casa".into(), draft: Draft { to: "a@x.it".into(), subject: "x".into(), body: "y".into(), ..Default::default() } });
        assert!(ev.iter().any(|e| matches!(e, Event::SendFailed { why, .. } if why.contains("sign-in refused"))), "{ev:?}");
        assert_eq!(r.imap.count("Sent"), 0);
        let ev = r.run(Cmd::Send { account: "casa".into(), draft: Draft { subject: "x".into(), ..Default::default() } });
        assert!(ev.iter().any(|e| matches!(e, Event::SendFailed { why, .. } if why.contains("destinatario"))));
    }

    #[test]
    fn drafts_are_saved_resumed_and_replaced() {
        let mut r = rig("drafts", "", Some("secret"));
        r.open();
        let draft = Draft { to: "a@x.it".into(), subject: "Bozza".into(), body: "primo".into(), ..Default::default() };
        let ev = r.run(Cmd::SaveDraft { account: "casa".into(), draft });
        let Some(Event::DraftSaved { uid: Some(uid), .. }) = ev.iter().find(|e| matches!(e, Event::DraftSaved { .. })) else { panic!("{ev:?}") };
        assert_eq!((r.imap.count("Drafts"), r.imap.flags("Drafts", *uid).unwrap().contains(&"\\Draft".to_string())), (1, true));
        let ev = r.run(Cmd::Compose { account: "casa".into(), folder: "Drafts".into(), uid: *uid, kind: Kind::Edit });
        let Some(Event::Draft { draft, .. }) = ev.into_iter().find(|e| matches!(e, Event::Draft { .. })) else { panic!() };
        assert_eq!((draft.to.as_str(), draft.subject.as_str(), draft.body.trim_end(), draft.resume), ("a@x.it", "Bozza", "primo", Some(*uid)));
        let mut d2 = draft;
        d2.body = "secondo".into();
        r.run(Cmd::SaveDraft { account: "casa".into(), draft: d2.clone() });
        assert_eq!(r.imap.count("Drafts"), 1, "the old one was replaced");
        r.run(Cmd::Send { account: "casa".into(), draft: Draft { resume: Some(*uid + 1), ..d2 } });
        assert_eq!(r.imap.count("Drafts"), 0, "a sent draft is gone from Drafts");
    }

    #[test]
    fn a_password_is_asked_for_checked_and_kept() {
        let mut r = rig("password", "", None);
        r.imap.deliver("INBOX", &[], message("a@x.it", "Uno", "<1@x>", "", "x"));
        let ev = r.open();
        assert!(ev.iter().any(|e| matches!(e, Event::NeedPassword { wrong: false, .. })), "{ev:?}");
        let ev = r.run(Cmd::Password { account: "casa".into(), password: "nope".into() });
        assert!(ev.iter().any(|e| matches!(e, Event::NeedPassword { wrong: true, .. })), "{ev:?}");
        let ev = r.run(Cmd::Password { account: "casa".into(), password: "secret".into() });
        assert_eq!(headers(&ev, "INBOX").len(), 1);
        assert_eq!(r.b.vault.get("casa").unwrap().as_deref(), Some("secret"));
        r.run(Cmd::SignOut { account: "casa".into() });
        assert_eq!(r.b.vault.get("casa").unwrap(), None);
    }

    #[test]
    fn an_oauth_account_signs_in_with_a_token_from_its_refresh_token() {
        let (token_uri, log) = token_server();
        let mut r = rig("oauth", "auth: oauth\nclient-id: cid\n", None);
        r.imap.state.lock().unwrap().token = "at2".into();
        *r.smtp.token.lock().unwrap() = "at2".into();
        r.imap.deliver("INBOX", &[], message("a@x.it", "Uno", "<1@x>", "", "x"));
        r.b.oauth.insert("casa".into(), Oauth { name: "Google", auth_uri: "http://127.0.0.1:1/auth".into(), token_uri, client_id: "cid".into(), client_secret: String::new(), scope: "s".into(), redirect_host: "127.0.0.1", extra: vec![] });
        let ev = r.open();
        assert!(ev.iter().any(|e| matches!(e, Event::NeedSignIn { .. })), "no refresh token yet: {ev:?}");
        let ev = r.run(Cmd::SignIn { account: "casa".into() });
        let Some(Event::Auth { url, .. }) = ev.iter().find(|e| matches!(e, Event::Auth { .. })) else { panic!("{ev:?}") };
        assert!(url.starts_with("http://127.0.0.1:1/auth?client_id=cid&"));
        let ev = r.run(Cmd::Login { account: "casa".into(), result: Ok("rt1".into()) });
        assert_eq!(headers(&ev, "INBOX").len(), 1, "the sign-in ends with the folder open");
        assert_eq!(r.b.vault.get("casa").unwrap().as_deref(), Some("rt1"));
        let ev = r.run(Cmd::Send { account: "casa".into(), draft: Draft { to: "a@x.it".into(), subject: "x".into(), body: "y".into(), ..Default::default() } });
        assert!(ev.iter().any(|e| matches!(e, Event::Sent { .. })), "SMTP took the token too: {ev:?}");
        assert_eq!(log.lock().unwrap().iter().filter(|b| b.contains("grant_type=refresh_token")).count(), 1, "one refresh, the token is kept");
        // A refresh token the provider no longer accepts: ask for the sign-in again.
        r.b.vault.put("casa", "bad").unwrap();
        r.b.accounts[0].token = None;
        r.b.accounts[0].imap = None;
        let ev = r.open();
        assert!(ev.iter().any(|e| matches!(e, Event::NeedSignIn { .. })), "{ev:?}");
        let _ = notice(&ev);
    }

    #[test]
    fn a_lost_connection_is_made_again() {
        let mut r = rig("reconnect", "", Some("secret"));
        r.imap.deliver("INBOX", &[], message("a@x.it", "Uno", "<1@x>", "", "x"));
        r.open();
        if let Some(c) = r.b.accounts[0].imap.as_ref() {
            crate::net::cut(&c.cutter().unwrap());
        }
        let ev = r.run(Cmd::Refresh { account: "casa".into(), folder: "INBOX".into() });
        assert_eq!(headers(&ev, "INBOX").len(), 1);
        assert_eq!(r.imap.state.lock().unwrap().logins, 2);
        assert!(notice(&ev).is_none());
    }

    #[test]
    fn idle_brings_new_mail_while_the_window_is_open() {
        let mut r = rig("idle", "", Some("secret"));
        r.imap.deliver("INBOX", &[], message("a@x.it", "Uno", "<1@x>", "", "x"));
        r.run(Cmd::Live(true));
        r.open();
        assert!(r.b.accounts[0].idler.is_some());
        r.imap.deliver("INBOX", &[], message("b@x.it", "Due", "<2@x>", "", "y"));
        let cmd = r.rx.recv_timeout(Duration::from_secs(10)).expect("the watcher reports");
        assert!(matches!(&cmd, Cmd::Idled { changed: true, .. }));
        let ev = r.run(cmd);
        assert_eq!(headers(&ev, "INBOX").len(), 2);
        assert!(r.b.accounts[0].idler.is_some(), "watching again");
        r.run(Cmd::Live(false));
        assert!(r.b.accounts[0].idler.is_none() && r.b.accounts[0].imap.is_none());
    }

    #[test]
    fn nothing_the_log_gets_is_private() {
        jlog::memory();
        let mut r = rig("journal", "", Some("secret"));
        r.imap.deliver("INBOX", &[], message("Anna Segreta <anna.segreta@example.com>", "Oggetto riservato", "<1@x>", "", "Testo riservato"));
        r.open();
        r.run(Cmd::Show { account: "casa".into(), folder: "INBOX".into(), uid: 1 });
        r.run(Cmd::Send { account: "casa".into(), draft: Draft { to: "dest.privato@example.com".into(), subject: "Altro oggetto".into(), body: "Altro testo".into(), ..Default::default() } });
        std::thread::sleep(Duration::from_millis(100));
        let log: String = jlog::memory().into_iter().filter(|(t, _)| t == "mail").map(|(_, m)| m + "\n").collect();
        if !log.is_empty() {
            for secret in ["secret", "segreta", "riservato", "privato", "Altro", "me@example.org"] {
                assert!(!log.to_lowercase().contains(&secret.to_lowercase()), "{secret} is in the log:\n{log}");
            }
            assert!(log.contains("imap C:") && log.contains("smtp S: 250"), "{log}");
        }
    }
}
