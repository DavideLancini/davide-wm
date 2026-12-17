//! The accounts, from `~/.config/davide-apps/mail`, parsed by hand: blocks of
//! `key: value` lines, a blank line between blocks, `#` starts a comment.
//!
//! ```text
//! account: Personale          # the name shown (and the folder of its cache)
//! address: me@gmail.com
//! name: Davide Lancini        # sender name (optional)
//! provider: gmail             # gmail, outlook, icloud or custom
//! client-id: ...              # OAuth (gmail, outlook)
//! client-secret: ...          # Google only
//! tenant: common              # Microsoft only (default common)
//! imap: host:993 tls          # custom, or to override the provider's
//! smtp: host:587 starttls
//! user: login                 # if it is not the address
//! auth: password              # custom only: password or oauth
//! save-sent: yes              # append sent mail to Sent (default: not on gmail, outlook)
//! fetch: 500                  # headers kept per folder
//! reply-to: other@example.org # optional
//! signature: Name\nRole      # optional, \n is a line break
//! ```

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Gmail,
    Outlook,
    Icloud,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    /// TLS from the first byte.
    Tls,
    /// Plain, then STARTTLS (SMTP).
    Starttls,
    /// No encryption: for the tests and for a server on this machine only.
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub host: String,
    pub port: u16,
    pub security: Security,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    Password,
    Oauth,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    /// The folder name of its cache and the Secret Service key.
    pub id: String,
    pub label: String,
    pub address: String,
    /// The sender's name.
    pub name: String,
    pub provider: Provider,
    pub user: String,
    pub imap: Server,
    pub smtp: Server,
    pub auth: Auth,
    pub client_id: String,
    pub client_secret: String,
    pub tenant: String,
    pub save_sent: bool,
    pub fetch: usize,
    pub reply_to: String,
    /// Added under new messages; `\n` in the file is a line break.
    pub signature: String,
}

pub fn path() -> PathBuf {
    let conf = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))).unwrap_or_else(|| PathBuf::from("/tmp"));
    conf.join("davide-apps/mail")
}

/// The data directory, `$XDG_DATA_HOME/davide-apps/mail`.
pub fn dir() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share"))).unwrap_or_else(|| PathBuf::from("/tmp"));
    data.join("davide-apps/mail")
}

pub fn slug(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    t.trim_matches('-').to_string()
}

fn server(value: &str, default: Security) -> Result<Server, String> {
    let mut it = value.split_whitespace();
    let hp = it.next().ok_or("empty server")?;
    let (host, port) = hp.rsplit_once(':').ok_or_else(|| format!("\"{hp}\": host:port expected"))?;
    let port: u16 = port.parse().map_err(|_| format!("\"{hp}\": bad port"))?;
    let security = match it.next() {
        None => default,
        Some("tls") | Some("ssl") => Security::Tls,
        Some("starttls") => Security::Starttls,
        Some("none") | Some("plain") => Security::None,
        Some(o) => return Err(format!("\"{o}\": tls, starttls or none expected")),
    };
    Ok(Server { host: host.to_string(), port, security })
}

fn build(b: &[(String, String)]) -> Result<Account, String> {
    let get = |k: &str| b.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let label = get("account").ok_or("a block without \"account:\"")?.to_string();
    let err = |m: String| format!("{label}: {m}");
    let address = get("address").ok_or_else(|| err("no address".into()))?.to_string();
    let provider = match get("provider").unwrap_or("custom") {
        "gmail" | "google" => Provider::Gmail,
        "outlook" | "microsoft" | "office365" => Provider::Outlook,
        "icloud" | "apple" => Provider::Icloud,
        "custom" => Provider::Custom,
        p => return Err(err(format!("provider \"{p}\": gmail, outlook, icloud or custom"))),
    };
    let (imap, smtp) = match provider {
        Provider::Gmail => ("imap.gmail.com:993 tls", "smtp.gmail.com:465 tls"),
        Provider::Outlook => ("outlook.office365.com:993 tls", "smtp.office365.com:587 starttls"),
        Provider::Icloud => ("imap.mail.me.com:993 tls", "smtp.mail.me.com:587 starttls"),
        Provider::Custom => ("", ""),
    };
    let imap = server(get("imap").unwrap_or(imap), Security::Tls).map_err(|e| err(format!("imap: {e}")))?;
    let smtp = server(get("smtp").unwrap_or(smtp), Security::Starttls).map_err(|e| err(format!("smtp: {e}")))?;
    let auth = match (provider, get("auth")) {
        (_, Some("oauth")) | (Provider::Gmail | Provider::Outlook, None) => Auth::Oauth,
        (_, Some("password")) | (_, None) => Auth::Password,
        (_, Some(a)) => return Err(err(format!("auth \"{a}\": password or oauth"))),
    };
    let tenant = get("tenant").unwrap_or("common").to_string();
    Ok(Account {
        id: slug(&label),
        name: get("name").unwrap_or("").to_string(),
        user: get("user").unwrap_or(&address).to_string(),
        client_id: get("client-id").unwrap_or("").to_string(),
        client_secret: get("client-secret").unwrap_or("").to_string(),
        save_sent: match get("save-sent") {
            Some(v) => matches!(v, "yes" | "true" | "1"),
            None => !matches!(provider, Provider::Gmail | Provider::Outlook),
        },
        reply_to: get("reply-to").unwrap_or("").to_string(),
        signature: get("signature").unwrap_or("").replace("\\n", "\n"),
        fetch: get("fetch").and_then(|v| v.parse().ok()).unwrap_or(500).clamp(20, 5000),
        label,
        address,
        provider,
        imap,
        smtp,
        auth,
        tenant,
    })
}

/// The accounts the text defines, and what is wrong with the blocks that
/// could not be read.
pub fn parse(text: &str) -> (Vec<Account>, Vec<String>) {
    let (mut accounts, mut errors) = (Vec::new(), Vec::new());
    let mut blocks: Vec<Vec<(String, String)>> = vec![Vec::new()];
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            if !blocks.last().is_some_and(Vec::is_empty) {
                blocks.push(Vec::new());
            }
        } else if let Some((k, v)) = line.split_once(':') {
            let b = blocks.last_mut().unwrap();
            if k.trim() == "account" && b.iter().any(|(n, _)| n == "account") {
                blocks.push(vec![("account".into(), v.trim().into())]);
            } else {
                b.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
        }
    }
    for b in blocks.iter().filter(|b| !b.is_empty()) {
        match build(b) {
            Ok(a) if accounts.iter().any(|x: &Account| x.id == a.id) => errors.push(format!("{}: the name is used twice", a.label)),
            Ok(a) => accounts.push(a),
            Err(e) => errors.push(e),
        }
    }
    (accounts, errors)
}

pub fn load(path: &Path) -> (Vec<Account>, Vec<String>) {
    match std::fs::read_to_string(path) {
        Ok(t) => parse(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Vec::new(), Vec::new()),
        Err(e) => (Vec::new(), vec![format!("{}: {e}", path.display())]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn providers_fill_in_servers_and_authentication() {
        let (a, e) = parse("# mine\naccount: Personale\naddress: me@gmail.com\nname: Me Self\nprovider: gmail\nclient-id: id1\nclient-secret: s1\n\naccount: iCloud\naddress: me@icloud.com\nprovider: icloud\n\n\naccount: Lavoro\naddress: me@work.example\nprovider: outlook\ntenant: contoso.onmicrosoft.com\nsave-sent: yes\n");
        assert!(e.is_empty(), "{e:?}");
        assert_eq!(a.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), vec!["personale", "icloud", "lavoro"]);
        assert_eq!((a[0].auth, a[0].imap.host.as_str(), a[0].smtp.port, a[0].smtp.security, a[0].save_sent), (Auth::Oauth, "imap.gmail.com", 465, Security::Tls, false));
        assert_eq!((a[1].auth, a[1].smtp.security, a[1].save_sent, a[1].user.as_str()), (Auth::Password, Security::Starttls, true, "me@icloud.com"));
        assert_eq!((a[2].auth, a[2].tenant.as_str(), a[2].save_sent), (Auth::Oauth, "contoso.onmicrosoft.com", true));
    }

    #[test]
    fn custom_accounts_and_mistakes() {
        let (a, e) = parse("account: Casa\naddress: me@example.org\nimap: 127.0.0.1:1143 none\nsmtp: 127.0.0.1:1025 none\nuser: me\n\naccount: Rotto\naddress: x@y.z\n\naccount: Strano\naddress: x@y.z\nprovider: yahoo\naccount: Casa\naddress: other@example.org\nimap: h:1\nsmtp: h:2\n");
        assert_eq!(a.len(), 1);
        assert_eq!((a[0].imap.security, a[0].user.as_str(), a[0].auth), (Security::None, "me", Auth::Password));
        assert_eq!(e.len(), 3, "{e:?}");
        assert!(e[0].starts_with("Rotto") && e[1].contains("yahoo") && e[2].contains("twice"), "{e:?}");
    }
}
