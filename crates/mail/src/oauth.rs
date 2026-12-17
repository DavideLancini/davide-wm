//! OAuth 2.0 for installed apps, for the providers that need it (Gmail and
//! Outlook): authorization code with PKCE on a loopback port, as the
//! contacts app's Google sign-in does, then access tokens from the refresh
//! token for XOAUTH2. The person brings their own client id (Google's
//! "Desktop app", Microsoft's public client); the refresh token is kept by
//! the caller, in the Secret Service.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config::{Account, Provider};
use crate::util::{b64url, pct_decode, pct_encode, random};

pub type Result<T> = std::result::Result<T, String>;

pub const GOOGLE_SCOPE: &str = "https://mail.google.com/";
pub const MICROSOFT_SCOPE: &str = "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send offline_access";

#[derive(Clone, Debug, PartialEq)]
pub struct Oauth {
    pub name: &'static str,
    pub auth_uri: String,
    pub token_uri: String,
    pub client_id: String,
    pub client_secret: String,
    pub scope: String,
    /// What the redirect names: Microsoft wants `localhost`, Google takes 127.0.0.1.
    pub redirect_host: &'static str,
    /// Extra parameters of the authorization address.
    pub extra: Vec<(&'static str, &'static str)>,
}

/// What a token request gave.
#[derive(Debug, PartialEq)]
pub struct Tokens {
    pub access: String,
    /// A new refresh token, when the provider rotates them (Microsoft).
    pub refresh: Option<String>,
    pub expires_in: u64,
}

impl Oauth {
    pub fn for_account(a: &Account) -> Option<Oauth> {
        match a.provider {
            Provider::Gmail => Some(Oauth {
                name: "Google",
                auth_uri: "https://accounts.google.com/o/oauth2/v2/auth".into(),
                token_uri: "https://oauth2.googleapis.com/token".into(),
                client_id: a.client_id.clone(),
                client_secret: a.client_secret.clone(),
                scope: GOOGLE_SCOPE.into(),
                redirect_host: "127.0.0.1",
                extra: vec![("access_type", "offline"), ("prompt", "consent"), ("login_hint", "")],
            }),
            Provider::Outlook => Some(Oauth {
                name: "Microsoft",
                auth_uri: format!("https://login.microsoftonline.com/{}/oauth2/v2.0/authorize", a.tenant),
                token_uri: format!("https://login.microsoftonline.com/{}/oauth2/v2.0/token", a.tenant),
                client_id: a.client_id.clone(),
                client_secret: String::new(),
                scope: MICROSOFT_SCOPE.into(),
                redirect_host: "localhost",
                extra: vec![("response_mode", "query"), ("prompt", "select_account")],
            }),
            _ => None,
        }
    }

    pub fn configured(&self) -> bool {
        !self.client_id.is_empty()
    }
}

/// A sign-in under way: what the browser is sent to, and what the exchange
/// needs after.
pub struct Login {
    pub url: String,
    listener: TcpListener,
    redirect: String,
    verifier: String,
    state: String,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build()
}

fn explain(name: &str, e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => {
            let body: Value = r.into_json().unwrap_or(Value::Null);
            let msg = body.get("error_description").or_else(|| body.get("error")).and_then(Value::as_str).unwrap_or("");
            format!("{name}: {code} {}", msg.lines().next().unwrap_or(""))
        }
        e => format!("{name}: {e}"),
    }
}

impl Oauth {
    /// Opens the loopback port and builds the address the person visits.
    pub fn begin(&self, login_hint: &str) -> Result<Login> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("no port to listen on: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let redirect = format!("http://{}:{port}", self.redirect_host);
        let verifier = b64url(&random(32)?);
        let state = b64url(&random(12)?);
        let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
        let mut url = format!(
            "{}?client_id={}&redirect_uri={}&response_type=code&scope={}&code_challenge={challenge}&code_challenge_method=S256&state={state}",
            self.auth_uri,
            pct_encode(&self.client_id),
            pct_encode(&redirect),
            pct_encode(&self.scope)
        );
        for (k, v) in &self.extra {
            let v = if *k == "login_hint" { login_hint } else { v };
            if !v.is_empty() {
                url.push_str(&format!("&{k}={}", pct_encode(v)));
            }
        }
        Ok(Login { url, listener, redirect, verifier, state })
    }

    fn token(&self, form: &[(&str, &str)]) -> Result<Tokens> {
        let mut form = form.to_vec();
        form.push(("client_id", &self.client_id));
        if !self.client_secret.is_empty() {
            form.push(("client_secret", &self.client_secret));
        }
        let v: Value = agent().post(&self.token_uri).send_form(&form).map_err(|e| explain(self.name, e))?.into_json().map_err(|e| e.to_string())?;
        Ok(Tokens {
            access: v.get("access_token").and_then(Value::as_str).map(str::to_string).ok_or_else(|| format!("{} gave no access token", self.name))?,
            refresh: v.get("refresh_token").and_then(Value::as_str).map(str::to_string),
            expires_in: v.get("expires_in").and_then(Value::as_u64).unwrap_or(3600),
        })
    }

    /// A short-lived access token for the refresh token.
    pub fn access(&self, refresh: &str) -> Result<Tokens> {
        let scope = if self.name == "Microsoft" { self.scope.as_str() } else { "" };
        let mut form = vec![("refresh_token", refresh), ("grant_type", "refresh_token")];
        if !scope.is_empty() {
            form.push(("scope", scope));
        }
        self.token(&form)
    }
}

impl Login {
    /// Waits for the browser to come back with the code.
    pub fn wait(&self, timeout: Duration, who: &str) -> Result<String> {
        self.listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            let Ok((mut s, _)) = self.listener.accept() else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let _ = s.set_nonblocking(false);
            let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
            let mut req = Vec::new();
            let mut buf = [0u8; 1024];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") && req.len() < 8192 {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => req.extend_from_slice(&buf[..n]),
                }
            }
            let line = String::from_utf8_lossy(&req);
            let target = line.lines().next().unwrap_or("").split(' ').nth(1).unwrap_or("");
            let query: Vec<(String, String)> = target.split_once('?').map_or("", |q| q.1).split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (pct_decode(k), pct_decode(v))).collect();
            let get = |k: &str| query.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
            let answer = |s: &mut std::net::TcpStream, body: &str| {
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len());
            };
            if get("state").as_deref() != Some(self.state.as_str()) {
                answer(&mut s, "<p>?</p>");
                continue;
            }
            if let Some(e) = get("error") {
                answer(&mut s, "<p>Accesso negato. Puoi chiudere questa scheda.</p>");
                return Err(format!("{who}: {e}"));
            }
            if let Some(code) = get("code") {
                answer(&mut s, "<p>Fatto: puoi chiudere questa scheda e tornare alla Posta.</p>");
                return Ok(code);
            }
            answer(&mut s, "<p>?</p>");
        }
        Err(format!("nessuna risposta da {who} entro 5 minuti"))
    }

    /// Trades the code for the tokens; the refresh token is what is kept.
    pub fn finish(&self, o: &Oauth, code: &str) -> Result<(String, Tokens)> {
        let t = o.token(&[("code", code), ("redirect_uri", &self.redirect), ("grant_type", "authorization_code"), ("code_verifier", &self.verifier)])?;
        let refresh = t.refresh.clone().ok_or_else(|| format!("{} gave no refresh token", o.name))?;
        Ok((refresh, t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Auth, Security, Server};
    use std::net::TcpStream;
    use std::sync::{Arc, Mutex};

    /// A token endpoint on a local port; the form bodies it got.
    pub fn token_server() -> (String, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}/token", l.local_addr().unwrap().port());
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let lg = log.clone();
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut req = Vec::new();
                let mut buf = [0u8; 2048];
                let body = loop {
                    let n = s.read(&mut buf).unwrap_or(0);
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let len: usize = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))).unwrap_or(0);
                        if body.len() >= len || n == 0 {
                            break body.to_string();
                        }
                    } else if n == 0 {
                        break String::new();
                    }
                };
                let reply = if body.contains("grant_type=authorization_code") { r#"{"access_token":"at1","refresh_token":"rt1","expires_in":3600}"# } else if body.contains("refresh_token=bad") { "" } else { r#"{"access_token":"at2","expires_in":3599}"# };
                lg.lock().unwrap().push(body);
                let (status, reply) = if reply.is_empty() { ("400 Bad Request", r#"{"error":"invalid_grant","error_description":"Token has been expired or revoked."}"#) } else { ("200 OK", reply) };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{reply}", reply.len());
            }
        });
        (url, log)
    }

    fn account(provider: Provider) -> Account {
        let s = Server { host: "h".into(), port: 1, security: Security::Tls };
        Account { id: "a".into(), label: "A".into(), address: "me@example.org".into(), name: String::new(), provider, user: "me@example.org".into(), imap: s.clone(), smtp: s, auth: Auth::Oauth, client_id: "cid.apps".into(), client_secret: "csec".into(), tenant: "common".into(), save_sent: false, fetch: 500 }
    }

    #[test]
    fn google_and_microsoft_authorization_addresses() {
        let g = Oauth::for_account(&account(Provider::Gmail)).unwrap().begin("me@example.org").unwrap();
        assert!(g.url.starts_with("https://accounts.google.com/o/oauth2/v2/auth?client_id=cid.apps&redirect_uri=http%3A%2F%2F127.0.0.1%3A"), "{}", g.url);
        assert!(g.url.contains("scope=https%3A%2F%2Fmail.google.com%2F&") && g.url.contains("code_challenge_method=S256") && g.url.contains("access_type=offline") && g.url.contains("login_hint=me%40example.org"), "{}", g.url);
        let m = Oauth::for_account(&account(Provider::Outlook)).unwrap().begin("").unwrap();
        assert!(m.url.starts_with("https://login.microsoftonline.com/common/oauth2/v2.0/authorize?") && m.url.contains("redirect_uri=http%3A%2F%2Flocalhost%3A"), "{}", m.url);
        assert!(m.url.contains("IMAP.AccessAsUser.All") && m.url.contains("SMTP.Send") && m.url.contains("offline_access") && !m.url.contains("login_hint"), "{}", m.url);
        assert!(Oauth::for_account(&account(Provider::Icloud)).is_none());
    }

    #[test]
    fn the_browser_comes_back_and_the_code_becomes_tokens() {
        let (token_uri, log) = token_server();
        let mut o = Oauth::for_account(&account(Provider::Gmail)).unwrap();
        o.token_uri = token_uri;
        let login = o.begin("").unwrap();
        let param = |k: &str| login.url.split(&format!("{k}=")).nth(1).unwrap().split('&').next().unwrap().to_string();
        let port = login.redirect.rsplit(':').next().unwrap().to_string();
        let (state, wrong) = (param("state"), "nope");
        let t = std::thread::spawn(move || {
            for st in [wrong, state.as_str()] {
                let mut c = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
                write!(c, "GET /?state={st}&code=thecode HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
                let mut r = String::new();
                let _ = c.read_to_string(&mut r);
            }
        });
        let code = login.wait(Duration::from_secs(10), "Google").unwrap();
        t.join().unwrap();
        assert_eq!(code, "thecode");
        let (refresh, tokens) = login.finish(&o, &code).unwrap();
        assert_eq!((refresh.as_str(), tokens.access.as_str()), ("rt1", "at1"));
        let a = o.access("rt1").unwrap();
        assert_eq!((a.access.as_str(), a.refresh, a.expires_in), ("at2", None, 3599));
        let sent = log.lock().unwrap();
        assert!(sent[0].contains("code_verifier=") && sent[0].contains("client_secret=csec") && sent[0].contains("code=thecode"), "{}", sent[0]);
        assert!(sent[1].contains("grant_type=refresh_token") && !sent[1].contains("scope="));
    }

    #[test]
    fn a_revoked_refresh_token_says_so_and_microsoft_sends_no_secret() {
        let (token_uri, log) = token_server();
        let mut o = Oauth::for_account(&account(Provider::Outlook)).unwrap();
        o.token_uri = token_uri;
        let e = o.access("bad").unwrap_err();
        assert!(e.contains("Microsoft: 400 Token has been expired or revoked"), "{e}");
        let body = log.lock().unwrap()[0].clone();
        assert!(!body.contains("client_secret") && body.contains("scope=https%3A%2F%2Foutlook.office.com"), "{body}");
    }
}
