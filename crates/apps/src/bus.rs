//! What the apps' session bus services share: reading and building the
//! values of calls, and the answers every object owes (introspection,
//! unknown methods).

use std::path::PathBuf;

use dbus::{Bus, Message, Value};

pub fn dict(entries: Vec<(&str, Value)>) -> Value {
    Value::Array("{sv}".into(), entries.into_iter().map(|(k, v)| Value::DictEntry(Box::new(Value::Str(k.into())), Box::new(Value::Variant(Box::new(v))))).collect())
}

/// The entry `key` of an `a{sv}`.
pub fn option<'a>(opts: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    let Some(Value::Array(_, entries)) = opts else { return None };
    entries.iter().find_map(|e| match e {
        Value::DictEntry(k, v) if k.as_str() == Some(key) => match &**v {
            Value::Variant(inner) => Some(&**inner),
            v => Some(v),
        },
        _ => None,
    })
}

/// A NUL-terminated `ay` path.
pub fn byte_path(v: Option<&Value>) -> Option<PathBuf> {
    let mut b = v?.bytes()?;
    while b.last() == Some(&0) {
        b.pop();
    }
    (!b.is_empty()).then(|| PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(b)))
}

pub fn strings(v: Option<&Value>) -> Vec<String> {
    match v.map(Value::unwrap_variant) {
        Some(Value::Array(_, items)) => items.iter().filter_map(|s| s.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    }
}

pub fn path(v: Option<&Value>) -> String {
    match v {
        Some(Value::Path(p) | Value::Str(p)) => p.clone(),
        _ => String::new(),
    }
}

/// Paths from `file://` URIs (or plain absolute paths).
pub fn paths(uris: &[String]) -> Vec<PathBuf> {
    uris.iter().filter_map(|u| files::uri::from_uri(u).or_else(|| u.starts_with('/').then(|| PathBuf::from(u)))).collect()
}

pub fn send(bus: &mut Bus, m: Message) {
    bus.send(&m);
    let _ = bus.flush();
}

/// The answer to a call no service took: the introspection data for
/// Introspect, an error for other methods, nothing for the rest.
pub fn fallback(bus: &mut Bus, m: &Message, introspection: &str) {
    if m.is_call("org.freedesktop.DBus.Introspectable", "Introspect") {
        send(bus, m.reply(vec![Value::Str(introspection.into())]));
    } else if m.is_call("org.freedesktop.DBus.Peer", "Ping") {
        send(bus, m.reply(Vec::new()));
    } else if m.kind == dbus::METHOD_CALL && !m.no_reply() {
        send(bus, m.error_reply("org.freedesktop.DBus.Error.UnknownMethod", "unknown method"));
    }
}

pub const INTROSPECTION_HEAD: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">"#;
