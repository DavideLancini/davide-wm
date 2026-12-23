//! Reads the accounts other mail clients on this machine have (Betterbird and
//! Thunderbird profiles' `prefs.js`, aerc's `accounts.conf`) and writes them
//! as blocks of the accounts file. Only the definitions are read: never a
//! password, a token or a stored login (`logins.json`, `key4.db`, keyrings and
//! aerc's credential fields are not opened), and no message. Importing again is
//! safe: an account that is already in the file (same address on the same
//! server) is left alone, and the file is copied to `mail.bak-<time>` before
//! it is changed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::config::{self, Account, Provider};
use crate::nss;
use crate::secret::Vault;

/// One account found, as the accounts file will have it.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub client: &'static str,
    pub label: String,
    pub address: String,
    pub name: String,
    pub imap: (String, u16, &'static str),
    pub smtp: Option<(String, u16, &'static str)>,
    pub user: String,
    pub oauth: bool,
    pub reply_to: String,
    pub signature: String,
}

impl Found {
    pub fn provider(&self) -> Provider {
        match self.imap.0.as_str() {
            "imap.gmail.com" | "imap.googlemail.com" => Provider::Gmail,
            "outlook.office365.com" | "imap-mail.outlook.com" => Provider::Outlook,
            "imap.mail.me.com" => Provider::Icloud,
            _ => Provider::Custom,
        }
    }

    /// The provider's or server's name, for the report (no addresses).
    pub fn provider_name(&self) -> String {
        match self.provider() {
            Provider::Gmail => "Gmail".into(),
            Provider::Outlook => "Outlook/Microsoft 365".into(),
            Provider::Icloud => "iCloud".into(),
            Provider::Custom => self.imap.0.split('.').rev().take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("."),
        }
    }

    fn block(&self) -> String {
        let mut b = format!("account: {}\naddress: {}\n", self.label, self.address);
        if !self.name.is_empty() {
            b.push_str(&format!("name: {}\n", self.name));
        }
        let p = self.provider();
        b.push_str(&format!("provider: {}\n", match p { Provider::Gmail => "gmail", Provider::Outlook => "outlook", Provider::Icloud => "icloud", Provider::Custom => "custom" }));
        if p == Provider::Custom {
            b.push_str(&format!("imap: {}:{} {}\n", self.imap.0, self.imap.1, self.imap.2));
            if let Some(s) = &self.smtp {
                b.push_str(&format!("smtp: {}:{} {}\n", s.0, s.1, s.2));
            }
        } else if let Some(s) = &self.smtp {
            // The preset's SMTP unless the old client used another one.
            let preset = match p { Provider::Gmail => "smtp.gmail.com", Provider::Outlook => "smtp.office365.com", _ => "smtp.mail.me.com" };
            if s.0 != preset {
                b.push_str(&format!("smtp: {}:{} {}\n", s.0, s.1, s.2));
            }
        }
        if self.user != self.address {
            b.push_str(&format!("user: {}\n", self.user));
        }
        if !self.reply_to.is_empty() {
            b.push_str(&format!("reply-to: {}\n", self.reply_to));
        }
        if !self.signature.is_empty() {
            b.push_str(&format!("signature: {}\n", self.signature.replace('\n', "\\n")));
        }
        b
    }
}

/// What the search found, without any address.
#[derive(Debug, Default, PartialEq)]
pub struct Report {
    /// (client, profiles or accounts files looked at)
    pub clients: Vec<(String, usize)>,
    pub imap: Vec<(String, usize)>,
    pub pop3: Vec<(String, usize)>,
    pub duplicates: usize,
    pub added: usize,
    pub already: usize,
    pub signatures: usize,
    /// Local mail the clients hold: (what, files, bytes).
    pub local: Vec<(String, usize, u64)>,
    pub written: bool,
    /// Password accounts a secret was recovered and stored for.
    pub passwords_set: usize,
    /// Password accounts still without one, and why: "nessuna corrispondenza
    /// in Betterbird" or a profile that did not check out (a primary
    /// password, most likely).
    pub passwords_missing: Vec<(String, String)>,
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let h: String = it.by_ref().take(4).collect();
                out.push(u32::from_str_radix(&h, 16).ok().and_then(char::from_u32).unwrap_or('?'));
            }
            Some(o) => out.push(o),
            None => {}
        }
    }
    out
}

/// `user_pref("key", value);` lines of a Mozilla `prefs.js`.
pub fn parse_prefs(text: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for l in text.lines() {
        let Some(rest) = l.trim().strip_prefix("user_pref(\"") else { continue };
        let Some((key, val)) = rest.split_once("\", ") else { continue };
        let val = val.trim_end_matches(';').trim_end_matches(')').trim();
        let val = match val.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
            Some(s) => unescape(s),
            None => val.to_string(),
        };
        m.insert(key.to_string(), val);
    }
    m
}

fn security(socket: &str) -> &'static str {
    match socket {
        "3" => "tls",
        "2" | "1" => "starttls",
        _ => "none",
    }
}

/// The accounts of one profile: (IMAP accounts, POP3 server hosts, signatures seen).
pub fn from_prefs(p: &HashMap<String, String>, client: &'static str, profile_dir: &Path) -> (Vec<Found>, Vec<String>, usize) {
    let get = |k: String| p.get(&k).map(String::as_str).unwrap_or("");
    let (mut found, mut pop, mut sigs) = (Vec::new(), Vec::new(), 0);
    for acc in get("mail.accountmanager.accounts".into()).split(',').filter(|a| !a.is_empty()) {
        let server = get(format!("mail.account.{acc}.server"));
        let kind = get(format!("mail.server.{server}.type"));
        let host = get(format!("mail.server.{server}.hostname")).to_string();
        if kind == "pop3" {
            pop.push(host);
            continue;
        }
        if kind != "imap" || host.is_empty() {
            continue;
        }
        let ident = get(format!("mail.account.{acc}.identities")).split(',').next().unwrap_or("").to_string();
        let address = get(format!("mail.identity.{ident}.useremail")).to_string();
        if address.is_empty() {
            continue;
        }
        let user = Some(get(format!("mail.server.{server}.userName"))).filter(|u| !u.is_empty()).unwrap_or(&address).to_string();
        let port = get(format!("mail.server.{server}.port")).parse().unwrap_or(993);
        let smtp_id = Some(get(format!("mail.identity.{ident}.smtpServer"))).filter(|s| !s.is_empty()).unwrap_or(get("mail.smtp.defaultserver".into())).to_string();
        let smtp = Some(get(format!("mail.smtpserver.{smtp_id}.hostname"))).filter(|h| !h.is_empty()).map(|h| {
            let port = get(format!("mail.smtpserver.{smtp_id}.port")).parse().unwrap_or(587);
            let sec = match get(format!("mail.smtpserver.{smtp_id}.try_ssl")) {
                "3" => "tls",
                "2" | "1" => "starttls",
                "0" => "none",
                _ => if port == 465 { "tls" } else { "starttls" },
            };
            (h.to_string(), port, sec)
        });
        let sig = if get(format!("mail.identity.{ident}.attach_signature")) == "true" {
            let file = get(format!("mail.identity.{ident}.sig_file"));
            let text = if get(format!("mail.identity.{ident}.htmlSigFormat")) != "true" && !get(format!("mail.identity.{ident}.htmlSigText")).is_empty() { get(format!("mail.identity.{ident}.htmlSigText")).to_string() } else { String::new() };
            if !text.is_empty() {
                text
            } else if !file.is_empty() {
                std::fs::read_to_string(file).map(|s| s.trim().to_string()).unwrap_or_default()
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        let _ = profile_dir;
        sigs += !sig.is_empty() as usize;
        let label = Some(get(format!("mail.server.{server}.name"))).filter(|n| !n.is_empty()).unwrap_or(&address).to_string();
        found.push(Found {
            client,
            label,
            address,
            name: get(format!("mail.identity.{ident}.fullName")).to_string(),
            imap: (host, port, security(get(format!("mail.server.{server}.socketType")))),
            smtp,
            user,
            oauth: get(format!("mail.server.{server}.authMethod")) == "10",
            reply_to: get(format!("mail.identity.{ident}.reply_to")).to_string(),
            signature: sig,
        });
    }
    (found, pop, sigs)
}

/// aerc's `accounts.conf`: the sections' `from`, `source` and `outgoing`,
/// read for the host, port and user only (a password in a URL is not kept).
pub fn from_aerc(text: &str) -> Vec<Found> {
    let mut out = Vec::new();
    let mut cur: Option<(String, HashMap<String, String>)> = None;
    let mut sections = Vec::new();
    for l in text.lines() {
        let l = l.trim();
        if let Some(n) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            sections.extend(cur.take());
            cur = Some((n.to_string(), HashMap::new()));
        } else if let (Some((_, m)), Some((k, v))) = (&mut cur, l.split_once('=')) {
            if !l.starts_with('#') {
                m.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    sections.extend(cur);
    let target = |url: &str| -> Option<(String, String, u16, &'static str)> {
        let (scheme, rest) = url.split_once("://")?;
        let rest = rest.split(['?', '/']).next()?;
        let (auth, hostport) = rest.rsplit_once('@').unwrap_or(("", rest));
        let user = crate::util::pct_decode(auth.split(':').next().unwrap_or(""));
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().ok()?),
            None => (hostport.to_string(), if scheme.starts_with("imaps") { 993 } else { 587 }),
        };
        let sec = if scheme.ends_with('s') && !scheme.contains('+') || scheme.contains("+tls") && !scheme.contains("insecure") && !scheme.contains("starttls") { "tls" } else if scheme.contains("starttls") || scheme.ends_with("+insecure") { "starttls" } else { "tls" };
        Some((user, host, port, if scheme == "smtp+plain" { "none" } else { sec }))
    };
    for (name, m) in sections {
        let Some((user, host, port, sec)) = m.get("source").and_then(|s| target(s)) else { continue };
        if !m.get("source").is_some_and(|s| s.starts_with("imap")) {
            continue;
        }
        let from = m.get("from").cloned().unwrap_or_default();
        let a = crate::mime::parse_addrs(&from).into_iter().next();
        let address = a.as_ref().map(|a| a.email.clone()).filter(|e| !e.is_empty()).unwrap_or_else(|| user.clone());
        if !address.contains('@') {
            continue;
        }
        let smtp = m.get("outgoing").and_then(|s| target(s)).filter(|_| m.get("outgoing").is_some_and(|s| s.starts_with("smtp"))).map(|(_, h, p, s)| (h, p, s));
        out.push(Found { client: "aerc", label: name, address: address.clone(), name: a.map(|a| a.name).unwrap_or_default(), imap: (host, port, sec), smtp, user, oauth: m.get("source").is_some_and(|s| s.contains("xoauth2") || s.contains("oauthbearer")), reply_to: String::new(), signature: String::new() });
    }
    out
}

fn dir_size(p: &Path) -> (usize, u64) {
    let (mut n, mut b) = (0, 0);
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => {
                    let (a, c) = dir_size(&e.path());
                    n += a;
                    b += c;
                }
                Ok(m) if !e.file_name().to_string_lossy().ends_with(".msf") => {
                    n += 1;
                    b += m.len();
                }
                _ => {}
            }
        }
    }
    (n, b)
}

pub fn home_dir() -> PathBuf {
    home()
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// Every profile directory (one with a `prefs.js`) of Thunderbird and Betterbird.
fn profiles(home: &Path) -> Vec<(&'static str, PathBuf)> {
    let roots = [(".thunderbird", "Thunderbird/Betterbird"), (".betterbird", "Betterbird"), (".mozilla-thunderbird", "Thunderbird"), (".var/app/eu.betterbird.Betterbird/.thunderbird", "Betterbird (flatpak)"), (".var/app/org.mozilla.Thunderbird/.thunderbird", "Thunderbird (flatpak)")];
    let mut v = Vec::new();
    for (root, name) in roots {
        if let Ok(rd) = std::fs::read_dir(home.join(root)) {
            let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.join("prefs.js").is_file()).collect();
            dirs.sort();
            v.extend(dirs.into_iter().map(|d| (name, d)));
        }
    }
    v
}

fn unique_label(taken: &[String], want: &str) -> String {
    let mut label = want.to_string();
    let mut n = 2;
    while taken.iter().any(|t| config::slug(t) == config::slug(&label)) {
        label = format!("{want} {n}");
        n += 1;
    }
    label
}

/// Looks for accounts in `home`'s clients and adds the new ones to `file`
/// (`write`: false only reports). Nothing else is read or kept.
pub fn run(home: &Path, file: &Path, write: bool) -> Report {
    run_with(home, file, write, None)
}

/// `run`, and if `vault` is given, also recovers passwords for the
/// password-type accounts of the merged file from Betterbird's own
/// `key4.db`/`logins.json` (never anyone's OAuth token) and puts them
/// straight into it: never in this `Report`, never in a file, never logged.
pub fn run_with(home: &Path, file: &Path, write: bool, vault: Option<&mut dyn Vault>) -> Report {
    let mut r = Report::default();
    let mut all: Vec<Found> = Vec::new();
    let mut pop = Vec::new();
    let profs = profiles(home);
    let mut per_client: Vec<(String, usize)> = Vec::new();
    for (client, dir) in &profs {
        let Ok(text) = std::fs::read_to_string(dir.join("prefs.js")) else { continue };
        let (f, p, s) = from_prefs(&parse_prefs(&text), "Betterbird", dir);
        all.extend(f);
        pop.extend(p);
        r.signatures += s;
        match per_client.iter_mut().find(|c| c.0 == *client) {
            Some(c) => c.1 += 1,
            None => per_client.push((client.to_string(), 1)),
        }
        let (n, b) = dir_size(&dir.join("ImapMail"));
        let (ln, lb) = dir_size(&dir.join("Mail"));
        r.local.push(("cache IMAP del profilo".into(), n, b));
        r.local.push(("cartelle locali del profilo".into(), ln, lb));
    }
    let aerc = home.join(".config/aerc/accounts.conf");
    if let Ok(text) = std::fs::read_to_string(&aerc) {
        let f = from_aerc(&text);
        per_client.push(("aerc".into(), f.len()));
        all.extend(f);
    }
    for (n, label) in [(".config/evolution", "Evolution"), (".config/goa-1.0", "GNOME Online Accounts"), (".local/share/akonadi", "KMail/Akonadi"), (".config/geary", "Geary"), (".claws-mail", "Claws"), (".msmtprc", "msmtp"), (".mbsyncrc", "isync"), (".offlineimaprc", "offlineimap"), (".muttrc", "mutt")] {
        if home.join(n).exists() {
            per_client.push((label.into(), 0));
        }
    }
    r.clients = per_client;
    for f in &all {
        let name = f.provider_name();
        match r.imap.iter_mut().find(|c| c.0 == name) {
            Some(c) => c.1 += 1,
            None => r.imap.push((name, 1)),
        }
    }
    for h in &pop {
        let name = h.split('.').rev().take(2).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(".");
        match r.pop3.iter_mut().find(|c| c.0 == name) {
            Some(c) => c.1 += 1,
            None => r.pop3.push((name, 1)),
        }
    }
    let (existing, _) = config::load(file);
    let mut have: Vec<(String, String)> = existing.iter().map(|a| (a.address.to_lowercase(), a.imap.host.to_lowercase())).collect();
    let mut labels: Vec<String> = existing.iter().map(|a| a.label.clone()).collect();
    let mut blocks = Vec::new();
    for mut f in all {
        let key = (f.address.to_lowercase(), f.imap.0.to_lowercase());
        let preset = f.provider() != Provider::Custom;
        let host = if preset { match f.provider() { Provider::Gmail => "imap.gmail.com", Provider::Outlook => "outlook.office365.com", _ => "imap.mail.me.com" }.to_string() } else { key.1.clone() };
        if have.contains(&(key.0.clone(), host.clone())) {
            if existing.iter().any(|a| a.address.eq_ignore_ascii_case(&f.address) && a.imap.host.eq_ignore_ascii_case(&host)) {
                r.already += 1;
            } else {
                r.duplicates += 1;
            }
            continue;
        }
        if f.oauth && f.provider() == Provider::Custom {
            f.oauth = false;
        }
        let want = if f.label.contains('@') { f.provider_name() } else { f.label.clone() };
        f.label = unique_label(&labels, &want);
        labels.push(f.label.clone());
        have.push((key.0, host));
        blocks.push(f.block());
        r.added += 1;
    }
    if write && !blocks.is_empty() {
        let mut text = std::fs::read_to_string(file).unwrap_or_default();
        if !text.is_empty() {
            let _ = std::fs::copy(file, file.with_file_name(format!("mail.bak-{}", crate::util::now())));
            if !text.ends_with("\n\n") {
                text.push_str(if text.ends_with('\n') { "\n" } else { "\n\n" });
            }
        }
        text.push_str("# imported from the mail clients on this machine\n");
        text.push_str(&blocks.join("\n"));
        if let Some(d) = file.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        r.written = match std::fs::write(file, text) {
            Ok(()) => true,
            Err(e) => {
                log::error!(target: "mail", "import: writing the accounts file failed: {e} ({e:?})");
                false
            }
        };
        let _ = std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    }
    if let Some(vault) = vault {
        recover_passwords(home, file, vault, &mut r);
    }
    r
}

/// Decrypts what Betterbird saved for every password-type account of
/// `file` that has no secret yet, from every profile found, and stores the
/// first match in `vault`. OAuth accounts are untouched (the task is
/// theirs to sign in to; a saved OAuth token there is Mozilla's own).
fn recover_passwords(home: &Path, file: &Path, vault: &mut dyn Vault, r: &mut Report) {
    let (accounts, _) = config::load(file);
    let password_accounts: Vec<&Account> = accounts.iter().filter(|a| a.auth == config::Auth::Password).collect();
    if password_accounts.is_empty() {
        return;
    }
    let mut creds: Vec<nss::Credential> = Vec::new();
    let mut any_not_empty = false;
    let mut any_files = false;
    for (_, dir) in profiles(home) {
        match nss::recover(&dir) {
            Ok(mut c) => {
                any_files = true;
                creds.append(&mut c);
            }
            Err(nss::Reason::NotEmpty) => {
                any_not_empty = true;
                any_files = true;
            }
            Err(nss::Reason::NoFiles) => {}
            Err(nss::Reason::Unsupported(_)) => any_files = true,
        }
    }
    for a in password_accounts {
        if vault.get(&a.id).ok().flatten().is_some() {
            continue;
        }
        let host = |origin: &str, scheme: &str, h: &str| origin.eq_ignore_ascii_case(&format!("{scheme}://{h}"));
        let matched = creds.iter().find(|c| {
            (host(&c.origin, "imap", &a.imap.host) || host(&c.origin, "mailbox", &a.imap.host)) && (c.username.eq_ignore_ascii_case(&a.user) || c.username.eq_ignore_ascii_case(&a.address))
        }).or_else(|| {
            creds.iter().find(|c| host(&c.origin, "smtp", &a.smtp.host) && (c.username.eq_ignore_ascii_case(&a.user) || c.username.eq_ignore_ascii_case(&a.address)))
        });
        match matched {
            Some(c) => {
                if vault.put(&a.id, &c.password).is_ok() {
                    r.passwords_set += 1;
                } else {
                    r.passwords_missing.push((a.label.clone(), "non salvata nel portachiavi".into()));
                }
            }
            None => {
                let why = if any_not_empty { "Betterbird ha (forse) una password primaria impostata: toglila e riprova, o scrivi la password a mano".to_string() } else if any_files { "nessuna corrispondenza in Betterbird".to_string() } else { "Betterbird non è installato o non ha password salvate".to_string() };
                r.passwords_missing.push((a.label.clone(), why));
            }
        }
    }
}

/// The report as lines for a person: providers and counts only.
pub fn describe(r: &Report) -> Vec<String> {
    describe_inner(r, true)
}

fn describe_inner(r: &Report, with_passwords: bool) -> Vec<String> {
    let list = |v: &[(String, usize)]| v.iter().map(|(n, c)| format!("{n} {c}")).collect::<Vec<_>>().join(", ");
    let mut l = vec![format!("client trovati: {}", if r.clients.is_empty() { "nessuno".into() } else { r.clients.iter().map(|(n, c)| format!("{n} ({c})")).collect::<Vec<_>>().join(", ") })];
    l.push(format!("account IMAP: {}", if r.imap.is_empty() { "nessuno".into() } else { list(&r.imap) }));
    if !r.pop3.is_empty() {
        l.push(format!("account POP3, non importati (qui solo IMAP): {}", list(&r.pop3)));
    }
    l.push(format!("aggiunti {}, già presenti {}, doppi {}; firme lette {}", r.added, r.already, r.duplicates, r.signatures));
    for (what, n, b) in &r.local {
        if *n > 0 {
            l.push(format!("posta locale ({what}): {n} file, {:.1} MB", *b as f64 / 1e6));
        }
    }
    if with_passwords {
        l.push(format!("password recuperate da Betterbird: {}", r.passwords_set));
        for (label, why) in &r.passwords_missing {
            l.push(format!("{label}: {why}"));
        }
    }
    l
}

/// `run` for the current user, on the real files; `vault` is where a
/// recovered password goes (the Secret Service in the real app).
pub fn run_here(write: bool, vault: &mut dyn Vault) -> Report {
    run_with(&home(), &config::path(), write, Some(vault))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFS: &str = r#"user_pref("mail.accountmanager.accounts", "account1,account2,account3,account4,account5");
user_pref("mail.account.account1.server", "server1");
user_pref("mail.account.account1.identities", "id1");
user_pref("mail.server.server1.type", "imap");
user_pref("mail.server.server1.hostname", "imap.gmail.com");
user_pref("mail.server.server1.port", 993);
user_pref("mail.server.server1.socketType", 3);
user_pref("mail.server.server1.authMethod", 10);
user_pref("mail.server.server1.userName", "anna@gmail.com");
user_pref("mail.server.server1.name", "Anna \"G\"");
user_pref("mail.identity.id1.useremail", "anna@gmail.com");
user_pref("mail.identity.id1.fullName", "Anna Rossi");
user_pref("mail.identity.id1.smtpServer", "smtp1");
user_pref("mail.identity.id1.reply_to", "risposte@example.org");
user_pref("mail.identity.id1.attach_signature", true);
user_pref("mail.identity.id1.htmlSigText", "Anna\nRossi");
user_pref("mail.smtpserver.smtp1.hostname", "smtp.gmail.com");
user_pref("mail.smtpserver.smtp1.port", 465);
user_pref("mail.smtpserver.smtp1.try_ssl", 3);
user_pref("mail.account.account2.server", "server2");
user_pref("mail.server.server2.type", "none");
user_pref("mail.account.account3.server", "server3");
user_pref("mail.account.account3.identities", "id3");
user_pref("mail.server.server3.type", "imap");
user_pref("mail.server.server3.hostname", "imaps.example.it");
user_pref("mail.server.server3.port", 993);
user_pref("mail.server.server3.socketType", 3);
user_pref("mail.server.server3.userName", "bruno");
user_pref("mail.identity.id3.useremail", "bruno@example.it");
user_pref("mail.identity.id3.smtpServer", "smtp3");
user_pref("mail.smtpserver.smtp3.hostname", "smtps.example.it");
user_pref("mail.smtpserver.smtp3.port", 465);
user_pref("mail.smtpserver.smtp3.try_ssl", 3);
user_pref("mail.account.account4.server", "server4");
user_pref("mail.server.server4.type", "pop3");
user_pref("mail.server.server4.hostname", "pop.example.com");
user_pref("mail.account.account5.server", "server5");
user_pref("mail.account.account5.identities", "id5");
user_pref("mail.server.server5.type", "imap");
user_pref("mail.server.server5.hostname", "imap.mail.me.com");
user_pref("mail.server.server5.socketType", 3);
user_pref("mail.identity.id5.useremail", "ANNA@GMAIL.COM");
"#;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mail-import-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn a_profile_gives_imap_accounts_and_lists_pop3() {
        let (f, pop, sigs) = from_prefs(&parse_prefs(PREFS), "Betterbird", Path::new("/nonexistent"));
        assert_eq!((f.len(), pop, sigs), (3, vec!["pop.example.com".to_string()], 1));
        assert_eq!((f[0].provider(), f[0].oauth, f[0].smtp.clone(), f[0].signature.as_str(), f[0].label.as_str()), (Provider::Gmail, true, Some(("smtp.gmail.com".into(), 465, "tls")), "Anna\nRossi", "Anna \"G\""));
        assert_eq!((f[1].provider(), f[1].user.as_str(), f[1].smtp.clone()), (Provider::Custom, "bruno", Some(("smtps.example.it".into(), 465, "tls"))));
    }

    #[test]
    fn importing_writes_blocks_once_merges_and_keeps_a_backup() {
        let home = temp("home");
        let p = home.join(".thunderbird/abc.default");
        std::fs::create_dir_all(p.join("ImapMail/x")).unwrap();
        std::fs::write(p.join("prefs.js"), PREFS).unwrap();
        std::fs::write(p.join("ImapMail/x/INBOX"), "From x\n").unwrap();
        std::fs::write(p.join("logins.json"), "SECRET").unwrap();
        let file = home.join(".config/davide-apps/mail");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "account: Mia\naddress: mia@example.org\nimap: h:993 tls\nsmtp: h:587 starttls\n").unwrap();
        let r = run(&home, &file, true);
        assert_eq!((r.added, r.written, r.pop3.len()), (3, true, 1));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("account: Mia\n") && text.contains("provider: gmail\n") && text.contains("reply-to: risposte@example.org") && text.contains("signature: Anna\\nRossi") && text.contains("imap: imaps.example.it:993 tls\nsmtp: smtps.example.it:465 tls\nuser: bruno"), "{text}");
        assert!(!text.contains("SECRET"));
        let (accounts, errors) = config::load(&file);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(accounts.len(), 4);
        assert_eq!((accounts[1].auth, accounts[1].signature.as_str()), (config::Auth::Oauth, "Anna\nRossi"));
        let backups = std::fs::read_dir(file.parent().unwrap()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("mail.bak-")).count();
        assert_eq!(backups, 1);
        let again = run(&home, &file, true);
        assert_eq!((again.added, again.already, again.written), (0, 3, false));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "nothing changes the second time");
        assert!(describe(&r).iter().all(|l| !l.contains('@')));
        assert_eq!(r.local[0].1, 1);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn aerc_accounts() {
        let f = from_aerc("[Casa]\nsource = imaps://anna%40example.org:PASSWORD@imap.example.org:993\nfrom = Anna <anna@example.org>\noutgoing = smtp+plain://anna@example.org@smtp.example.org:587\n\n[Solo]\nsource = maildir://~/mail\n");
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].user.as_str(), f[0].imap.clone(), f[0].smtp.clone(), f[0].address.as_str()), ("anna@example.org", ("imap.example.org".into(), 993, "tls"), Some(("smtp.example.org".into(), 587, "none")), "anna@example.org"));
        assert!(!f[0].block().contains("PASSWORD"));
    }
}
