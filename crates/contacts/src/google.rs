//! Google Contacts through the People API, for one personal account: OAuth
//! 2.0 for installed apps (authorization code with PKCE, redirected to a
//! loopback port), then plain HTTPS calls. The user brings their own client
//! (`google-client.json`, as the Cloud console downloads it); the refresh
//! token is kept by the caller, in the Secret Service.
//!
//! Every URL comes from a `Google` value, so tests run against a local server.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::model::{Fields, Record};

pub const SCOPE: &str = "https://www.googleapis.com/auth/contacts";
const PERSON_FIELDS: &str = "names,phoneNumbers,emailAddresses,biographies";

pub type Result<T> = std::result::Result<T, String>;

/// The client the user created in the Cloud console, and where to reach
/// Google.
#[derive(Clone, Debug, PartialEq)]
pub struct Google {
    pub client_id: String,
    pub client_secret: String,
    pub auth_uri: String,
    pub token_uri: String,
    pub people: String,
}

impl Google {
    /// Reads the JSON the console downloads ("Desktop app" client).
    pub fn parse(json: &str) -> Result<Google> {
        let v: Value = serde_json::from_str(json).map_err(|e| format!("google-client.json: {e}"))?;
        let c = v.get("installed").ok_or("google-client.json: not a \"Desktop app\" client (no \"installed\")")?;
        let field = |k: &str| c.get(k).and_then(Value::as_str).map(str::to_string);
        Ok(Google {
            client_id: field("client_id").ok_or("google-client.json: no client_id")?,
            client_secret: field("client_secret").ok_or("google-client.json: no client_secret")?,
            auth_uri: field("auth_uri").unwrap_or_else(|| "https://accounts.google.com/o/oauth2/v2/auth".into()),
            token_uri: field("token_uri").unwrap_or_else(|| "https://oauth2.googleapis.com/token".into()),
            people: "https://people.googleapis.com".into(),
        })
    }

    fn agent() -> ureq::Agent {
        ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).build()
    }
}

fn b64url(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

fn random(n: usize) -> Result<Vec<u8>> {
    let mut b = vec![0u8; n];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|e| format!("no randomness: {e}"))?;
    Ok(b)
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

fn dec(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() && std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()).is_some() => {
                out.push(u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap(), 16).unwrap());
                i += 2;
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A sign-in under way: what the browser is sent to, and what the
/// exchange needs after.
pub struct Login {
    pub url: String,
    pub listener: TcpListener,
    pub redirect: String,
    verifier: String,
    state: String,
}

impl Google {
    /// Opens the loopback port and builds the address the person visits.
    pub fn begin(&self) -> Result<Login> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("no port to listen on: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let redirect = format!("http://127.0.0.1:{port}");
        let verifier = b64url(&random(32)?);
        let state = b64url(&random(12)?);
        let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
        let url = format!(
            "{}?client_id={}&redirect_uri={}&response_type=code&scope={}&code_challenge={challenge}&code_challenge_method=S256&state={state}&access_type=offline&prompt=consent",
            self.auth_uri,
            enc(&self.client_id),
            enc(&redirect),
            enc(SCOPE)
        );
        Ok(Login { url, listener, redirect, verifier, state })
    }
}

impl Login {
    /// Waits for the browser to come back with the code.
    pub fn wait(&self, timeout: Duration) -> Result<String> {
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
            let query: Vec<(String, String)> = target.split_once('?').map_or("", |q| q.1).split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (dec(k), dec(v))).collect();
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
                return Err(format!("Google: {e}"));
            }
            if let Some(code) = get("code") {
                answer(&mut s, "<p>Fatto: puoi chiudere questa scheda e tornare ai Contatti.</p>");
                return Ok(code);
            }
            answer(&mut s, "<p>?</p>");
        }
        Err("nessuna risposta da Google entro 5 minuti".into())
    }

    /// Trades the code for the refresh token.
    pub fn finish(&self, g: &Google, code: &str) -> Result<String> {
        let v = post_form(
            &g.token_uri,
            &[("code", code), ("client_id", &g.client_id), ("client_secret", &g.client_secret), ("redirect_uri", &self.redirect), ("grant_type", "authorization_code"), ("code_verifier", &self.verifier)],
        )?;
        v.get("refresh_token").and_then(Value::as_str).map(str::to_string).ok_or_else(|| "Google gave no refresh token".into())
    }
}

/// The error of a call to `what` in words, and a line in the journal (the
/// server's message, no contact data).
fn explain(e: ureq::Error, what: &str) -> String {
    let told = match e {
        ureq::Error::Status(code, r) => {
            let body: Value = r.into_json().unwrap_or(Value::Null);
            let msg = body.pointer("/error/message").or_else(|| body.get("error_description")).or_else(|| body.get("error")).and_then(Value::as_str).unwrap_or("");
            if code == 401 || code == 403 {
                log::error!(target: "contacts", "google {what}: refused, status {code} {msg}");
            } else {
                log::warn!(target: "contacts", "google {what}: status {code} {msg}");
            }
            format!("Google: {code} {msg}")
        }
        e => {
            log::warn!(target: "contacts", "google {what}: no answer: {e} ({e:?})");
            format!("Google: {e}")
        }
    };
    told
}

/// A body that did not parse.
fn bad_body(what: &str, e: std::io::Error) -> String {
    log::warn!(target: "contacts", "google {what}: unreadable answer: {e} ({e:?})");
    e.to_string()
}

fn post_form(url: &str, form: &[(&str, &str)]) -> Result<Value> {
    Google::agent().post(url).send_form(form).map_err(|e| explain(e, "token"))?.into_json().map_err(|e| bad_body("token", e))
}

impl Google {
    /// A short-lived access token for the refresh token.
    pub fn access(&self, refresh: &str) -> Result<String> {
        let v = post_form(&self.token_uri, &[("client_id", &self.client_id), ("client_secret", &self.client_secret), ("refresh_token", refresh), ("grant_type", "refresh_token")])?;
        v.get("access_token").and_then(Value::as_str).map(str::to_string).ok_or_else(|| {
            log::error!(target: "contacts", "google token: the answer holds no access token");
            "Google gave no access token".into()
        })
    }

    /// Every contact of the account.
    pub fn list(&self, access: &str) -> Result<Vec<Record>> {
        let mut out = Vec::new();
        let mut page = String::new();
        loop {
            let url = format!("{}/v1/people/me/connections?personFields={PERSON_FIELDS}&pageSize=1000{page}", self.people);
            let v: Value = Google::agent().get(&url).set("Authorization", &format!("Bearer {access}")).call().map_err(|e| explain(e, "list"))?.into_json().map_err(|e| bad_body("list", e))?;
            out.extend(v.get("connections").and_then(Value::as_array).into_iter().flatten().filter_map(record));
            match v.get("nextPageToken").and_then(Value::as_str) {
                Some(t) if !t.is_empty() => page = format!("&pageToken={}", enc(t)),
                _ => return Ok(out),
            }
        }
    }

    /// Changes the fields of `mask` (`names`, `phoneNumbers`, `emailAddresses`,
    /// `biographies`) of the contact `resource` (the etag must be the one last
    /// read), or makes a new one with all of them. Gives the record as Google
    /// now has it. A field sent whole loses the labels (mobile, home) of what
    /// it replaces, so only the fields that changed are sent.
    pub fn push(&self, access: &str, resource: Option<(&str, &str)>, f: &Fields, mask: &[&str]) -> Result<Record> {
        let all = json!({
            "names": [{"unstructuredName": f.name}],
            "phoneNumbers": f.phones.iter().map(|p| json!({"value": p})).collect::<Vec<_>>(),
            "emailAddresses": f.emails.iter().map(|e| json!({"value": e})).collect::<Vec<_>>(),
            "biographies": if f.notes.is_empty() { vec![] } else { vec![json!({"value": f.notes, "contentType": "TEXT_PLAIN"})] },
        });
        let agent = Google::agent();
        let auth = format!("Bearer {access}");
        let r = match resource {
            Some((name, etag)) => {
                let mut body = json!({ "etag": etag });
                for k in mask {
                    body[*k] = all[*k].clone();
                }
                agent.request("PATCH", &format!("{}/v1/{name}:updateContact?updatePersonFields={}", self.people, mask.join(","))).set("Authorization", &auth).send_json(body)
            }
            None => agent.post(&format!("{}/v1/people:createContact", self.people)).set("Authorization", &auth).send_json(all),
        };
        let v: Value = r.map_err(|e| explain(e, "push"))?.into_json().map_err(|e| bad_body("push", e))?;
        record(&v).ok_or_else(|| {
            log::warn!(target: "contacts", "google push: the answer holds no contact");
            "Google answered with no contact".into()
        })
    }

    pub fn delete(&self, access: &str, resource: &str) -> Result<()> {
        Google::agent().request("DELETE", &format!("{}/v1/{resource}:deleteContact", self.people)).set("Authorization", &format!("Bearer {access}")).call().map(|_| ()).map_err(|e| explain(e, "delete"))
    }
}

/// A People API `Person` as a record.
fn record(p: &Value) -> Option<Record> {
    let name = p.get("resourceName")?.as_str()?;
    let values = |k: &str, prefer: &str| -> Vec<String> {
        p.get(k)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| x.get(prefer).or_else(|| x.get("value")).and_then(Value::as_str).map(str::to_string))
            .collect()
    };
    let display = p.get("names").and_then(Value::as_array).and_then(|n| n.first()).and_then(|n| n.get("displayName")).and_then(Value::as_str).unwrap_or("").to_string();
    let r = Record {
        key: format!("google:{name}"),
        name: display,
        phones: values("phoneNumbers", "canonicalForm"),
        emails: values("emailAddresses", "value"),
        notes: values("biographies", "value").into_iter().next().unwrap_or_default(),
        seen: 0,
        meta: p.get("etag").and_then(Value::as_str).unwrap_or("").to_string(),
    };
    (!r.name.is_empty() || !r.phones.is_empty() || !r.emails.is_empty()).then_some(r)
}

#[cfg(test)]
pub mod mock {
    //! A server on a local port that answers what Google would, recording
    //! what it was asked.

    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    pub type Log = Arc<Mutex<Vec<(String, String, String)>>>;

    /// Serves `routes` (method + path prefix, status, body) on its own thread;
    /// gives the base URL and what was asked (method, path, body).
    pub fn serve(routes: Vec<(&'static str, &'static str, u16, String)>) -> (String, Log) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log: Log = Arc::default();
        let seen = log.clone();
        std::thread::spawn(move || {
            for s in listener.incoming() {
                let Ok(mut s) = s else { break };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                if r.read_line(&mut first).unwrap_or(0) == 0 {
                    continue;
                }
                let (mut len, mut line) = (0usize, String::new());
                while r.read_line(&mut line).unwrap_or(0) > 0 && line.trim() != "" {
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body = vec![0u8; len];
                let _ = r.read_exact(&mut body);
                let mut p = first.split(' ');
                let (method, path) = (p.next().unwrap_or("").to_string(), p.next().unwrap_or("").to_string());
                seen.lock().unwrap().push((method.clone(), path.clone(), String::from_utf8_lossy(&body).into_owned()));
                let (code, out) = routes.iter().find(|(m, pre, _, _)| *m == method && path.starts_with(pre)).map_or((404, "{}".to_string()), |(_, _, c, b)| (*c, b.clone()));
                let _ = write!(s, "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{out}", out.len());
            }
        });
        (base, log)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn google(base: &str) -> Google {
        Google { client_id: "id".into(), client_secret: "secret".into(), auth_uri: format!("{base}/auth"), token_uri: format!("{base}/token"), people: base.into() }
    }

    #[test]
    fn the_console_json_is_read() {
        let g = Google::parse(r#"{"installed":{"client_id":"a.apps.googleusercontent.com","client_secret":"s","auth_uri":"https://x/auth","token_uri":"https://x/token","redirect_uris":["http://localhost"]}}"#).unwrap();
        assert_eq!((g.client_id.as_str(), g.token_uri.as_str()), ("a.apps.googleusercontent.com", "https://x/token"));
        assert!(Google::parse(r#"{"web":{}}"#).unwrap_err().contains("Desktop app"));
        assert!(Google::parse("nope").is_err());
    }

    #[test]
    fn base64_url_matches_the_rfc_vector() {
        // RFC 7636 appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(b64url(&Sha256::digest(verifier.as_bytes())), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(b64url(b"\xff\xfe"), "__4");
        assert_eq!(dec("a%20b+c%2F"), "a b c/");
    }

    #[test]
    fn a_sign_in_goes_from_the_browser_to_a_refresh_token() {
        let (base, log) = mock::serve(vec![("POST", "/token", 200, r#"{"access_token":"at","refresh_token":"rt","expires_in":3600}"#.into())]);
        let g = google(&base);
        let login = g.begin().unwrap();
        assert!(login.url.starts_with(&format!("{base}/auth?client_id=id&redirect_uri=http%3A%2F%2F127.0.0.1%3A")));
        assert!(login.url.contains("code_challenge_method=S256") && login.url.contains(&enc(SCOPE)));
        let state = login.url.split("state=").nth(1).unwrap().split('&').next().unwrap().to_string();
        let back = format!("{}/?state={state}&code=4%2Fabc", login.redirect);
        let t = std::thread::spawn(move || {
            // The browser: a stray request first, then the redirect.
            let _ = ureq::get(&format!("{}/favicon.ico", back.split("/?").next().unwrap())).call();
            ureq::get(&back).call().map(|r| r.status())
        });
        let code = login.wait(Duration::from_secs(10)).unwrap();
        assert_eq!(code, "4/abc");
        assert_eq!(t.join().unwrap().unwrap(), 200);
        assert_eq!(login.finish(&g, &code).unwrap(), "rt");
        let asked = log.lock().unwrap();
        let body = &asked[0].2;
        assert!(body.contains("code=4%2Fabc") && body.contains("grant_type=authorization_code") && body.contains("code_verifier="), "{body}");
    }

    #[test]
    fn a_wrong_state_is_not_taken() {
        let login = google("http://x").begin().unwrap();
        let url = format!("{}/?state=other&code=evil", login.redirect);
        std::thread::spawn(move || ureq::get(&url).call().map(|r| r.status()));
        assert!(login.wait(Duration::from_millis(800)).is_err());
    }

    const PEOPLE: &str = r#"{"connections":[
        {"resourceName":"people/c1","etag":"e1","names":[{"displayName":"Anna Rossi"}],"phoneNumbers":[{"value":"333 111 2222","canonicalForm":"+393331112222"}],"emailAddresses":[{"value":"anna@example.com"}],"biographies":[{"value":"amica"}]},
        {"resourceName":"people/c2","etag":"e2","emailAddresses":[{"value":"solo@example.com"}]},
        {"resourceName":"people/c3","etag":"e3"}],"nextPageToken":"t2"}"#;

    #[test]
    fn the_contacts_come_page_by_page() {
        let page2 = r#"{"connections":[{"resourceName":"people/c4","etag":"e4","names":[{"displayName":"Bruno"}],"phoneNumbers":[{"value":"06 1234 5678"}]}]}"#;
        let (base, log) = mock::serve(vec![("POST", "/token", 200, r#"{"access_token":"at"}"#.into()), ("GET", "/v1/people/me/connections?personFields=names,phoneNumbers,emailAddresses,biographies&pageSize=1000&pageToken=t2", 200, page2.into()), ("GET", "/v1/people/me/connections", 200, PEOPLE.into())]);
        let g = google(&base);
        let at = g.access("rt").unwrap();
        assert_eq!(at, "at");
        let all = g.list(&at).unwrap();
        assert_eq!(all.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), vec!["google:people/c1", "google:people/c2", "google:people/c4"]);
        assert_eq!((all[0].name.as_str(), all[0].phones[0].as_str(), all[0].notes.as_str(), all[0].meta.as_str()), ("Anna Rossi", "+393331112222", "amica", "e1"));
        assert_eq!(all[2].phones, vec!["06 1234 5678"]);
        assert_eq!(log.lock().unwrap().len(), 3);
    }

    #[test]
    fn a_contact_is_made_changed_and_deleted() {
        let created = r#"{"resourceName":"people/c9","etag":"n1","names":[{"displayName":"Dino"}],"phoneNumbers":[{"value":"+393405556666","canonicalForm":"+393405556666"}]}"#;
        let (base, log) = mock::serve(vec![("POST", "/v1/people:createContact", 200, created.into()), ("PATCH", "/v1/people/c9:updateContact", 200, created.replace("n1", "n2")), ("DELETE", "/v1/people/c9:deleteContact", 200, "{}".into())]);
        let g = google(&base);
        let f = Fields { name: "Dino".into(), phones: vec!["+393405556666".into()], emails: vec![], notes: String::new() };
        let r = g.push("at", None, &f, &[]).unwrap();
        assert_eq!((r.key.as_str(), r.meta.as_str()), ("google:people/c9", "n1"));
        let r = g.push("at", Some(("people/c9", "n1")), &f, &["names", "phoneNumbers"]).unwrap();
        assert_eq!(r.meta, "n2");
        g.delete("at", "people/c9").unwrap();
        let asked = log.lock().unwrap();
        assert!(asked[1].2.contains(r#""etag":"n1""#) && asked[1].1.contains("updatePersonFields=names,phoneNumbers"), "{:?}", asked[1]);
        assert!(!asked[1].2.contains("emailAddresses"), "only the fields that changed are sent");
        assert!(asked[0].2.contains("unstructuredName") && !asked[0].2.contains("etag"));
        assert_eq!(asked[2].0, "DELETE");
    }

    #[test]
    fn google_errors_are_told_in_words() {
        let (base, _) = mock::serve(vec![("GET", "/v1/people/me/connections", 403, r#"{"error":{"code":403,"message":"People API has not been used in project 1 before"}}"#.into())]);
        let e = google(&base).list("at").unwrap_err();
        assert!(e.contains("403") && e.contains("People API has not been used"), "{e}");
    }
}
