//! Secrets (the Google refresh token) live in the session's Secret Service
//! (`org.freedesktop.secrets`, the compositor's own), never in a file here.

use std::time::Duration;

use dbus::{Bus, Message, Value};

const NAME: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "/org/freedesktop/secrets/aliases/default";
const COLL: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
/// The store may wait for the login password before it answers.
const WAIT: Duration = Duration::from_secs(120);

/// Where the secrets go; the Secret Service, or memory in tests.
pub trait Vault: Send {
    fn get(&mut self, account: &str) -> Result<Option<String>, String>;
    fn put(&mut self, account: &str, secret: &str) -> Result<(), String>;
    fn remove(&mut self, account: &str) -> Result<(), String>;
}

pub struct SecretService;

fn attributes(account: &str) -> Value {
    let pair = |k: &str, v: &str| Value::DictEntry(Box::new(Value::Str(k.into())), Box::new(Value::Str(v.into())));
    Value::Array("{ss}".into(), vec![pair("account", account), pair("application", "davide-contacts")])
}

fn search_call(account: &str) -> Message {
    Message::call(NAME, SERVICE_PATH, SERVICE, "SearchItems", vec![attributes(account)])
}

fn create_call(account: &str, session: &str, secret: &str) -> Message {
    let props = Value::dict(vec![
        ("org.freedesktop.Secret.Item.Label", Value::Str(format!("Contatti: {account}"))),
        ("org.freedesktop.Secret.Item.Attributes", attributes(account)),
    ]);
    let value = Value::Struct(vec![Value::Path(session.into()), Value::byte_array(&[]), Value::byte_array(secret.as_bytes()), Value::Str("text/plain".into())]);
    Message::call(NAME, COLLECTION, COLL, "CreateItem", vec![props, value, Value::Bool(true)])
}

fn paths(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(_, p)) => p.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

/// The paths a `SearchItems` reply gives: unlocked, then locked.
fn found(reply: &Message) -> Vec<String> {
    let mut p = paths(reply.body.first());
    p.extend(paths(reply.body.get(1)));
    p
}

/// The text of a `(oayays)` secret.
fn text_of(v: Option<&Value>) -> Option<String> {
    let Some(Value::Struct(f)) = v else { return None };
    String::from_utf8(f.get(2)?.bytes()?).ok()
}

impl SecretService {
    fn open() -> Result<(Bus, String), String> {
        let err = |e: dbus::Error| format!("Secret Service: {e}");
        let mut bus = Bus::session().map_err(err)?;
        let r = bus
            .call(Message::call(NAME, SERVICE_PATH, SERVICE, "OpenSession", vec![Value::Str("plain".into()), Value::Variant(Box::new(Value::Str(String::new())))]), WAIT)
            .map_err(err)?;
        let session = r.body.get(1).and_then(Value::as_str).ok_or("Secret Service: no session")?.to_string();
        Ok((bus, session))
    }
}

impl Vault for SecretService {
    fn get(&mut self, account: &str) -> Result<Option<String>, String> {
        let err = |e: dbus::Error| format!("Secret Service: {e}");
        let (mut bus, session) = SecretService::open()?;
        let reply = bus.call(search_call(account), WAIT).map_err(err)?;
        let Some(item) = found(&reply).into_iter().next() else { return Ok(None) };
        let r = bus.call(Message::call(NAME, &item, ITEM, "GetSecret", vec![Value::Path(session)]), WAIT).map_err(err)?;
        Ok(text_of(r.body.first()))
    }

    fn put(&mut self, account: &str, secret: &str) -> Result<(), String> {
        let (mut bus, session) = SecretService::open()?;
        bus.call(create_call(account, &session, secret), WAIT).map(|_| ()).map_err(|e| format!("Secret Service: {e}"))
    }

    fn remove(&mut self, account: &str) -> Result<(), String> {
        let err = |e: dbus::Error| format!("Secret Service: {e}");
        let (mut bus, _) = SecretService::open()?;
        let reply = bus.call(search_call(account), WAIT).map_err(err)?;
        for item in found(&reply) {
            bus.call(Message::call(NAME, &item, ITEM, "Delete", Vec::new()), WAIT).map_err(err)?;
        }
        Ok(())
    }
}

/// A vault in memory, for tests.
#[derive(Default)]
pub struct Memory(pub std::collections::HashMap<String, String>);

impl Vault for Memory {
    fn get(&mut self, account: &str) -> Result<Option<String>, String> {
        Ok(self.0.get(account).cloned())
    }

    fn put(&mut self, account: &str, secret: &str) -> Result<(), String> {
        self.0.insert(account.into(), secret.into());
        Ok(())
    }

    fn remove(&mut self, account: &str) -> Result<(), String> {
        self.0.remove(account);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_calls_are_the_ones_the_service_takes() {
        let m = create_call("google", "/org/freedesktop/secrets/session/1", "tok");
        assert_eq!((m.member.as_deref(), m.path.as_deref()), (Some("CreateItem"), Some(COLLECTION)));
        assert_eq!(m.body.iter().map(Value::signature).collect::<Vec<_>>(), vec!["a{sv}", "(oayays)", "b"]);
        assert_eq!(text_of(m.body.get(1)).as_deref(), Some("tok"));
        let s = search_call("google");
        assert_eq!(s.body[0].signature(), "a{ss}");
    }

    #[test]
    fn a_search_reply_gives_unlocked_and_locked_items() {
        let p = |s: &str| Value::Path(s.into());
        let reply = Message::call("x", "/", "i", "m", vec![]).reply(vec![Value::Array("o".into(), vec![p("/a/1")]), Value::Array("o".into(), vec![p("/a/2")])]);
        assert_eq!(found(&reply), vec!["/a/1", "/a/2"]);
    }
}
