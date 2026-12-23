//! The desktop portal (`org.freedesktop.portal.Desktop`), in place of
//! xdg-desktop-portal and its document portal and permission store:
//! ScreenCast, Screenshot, Settings, Inhibit, Notification, OpenURI and
//! FileChooser, the last forwarded to davide-chooser (`crates/apps`). A
//! cast source is chosen in the launcher box and streamed by `cast.rs`,
//! settings are fixed (dark theme), inhibitors keep the screen on,
//! notifications go to the compositor's own list, URIs and files open
//! with `xdg-open`.
//!
//! No sandboxed apps run here, so there are no document ids or stored
//! permissions: files are handed over by path, a restore token is the
//! chosen source itself.

use std::collections::HashMap;
use std::os::fd::{OwnedFd, RawFd};

use dbus::{Bus, Message, Value};

const NAME: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const SCREENCAST: &str = "org.freedesktop.portal.ScreenCast";
const SCREENSHOT: &str = "org.freedesktop.portal.Screenshot";
const SETTINGS: &str = "org.freedesktop.portal.Settings";
const INHIBIT: &str = "org.freedesktop.portal.Inhibit";
const NOTIFICATION: &str = "org.freedesktop.portal.Notification";
const OPENURI: &str = "org.freedesktop.portal.OpenURI";
const FILECHOOSER: &str = "org.freedesktop.portal.FileChooser";
/// Asked by Chromium at startup; there is no power-saver mode to report.
const POWERPROFILE: &str = "org.freedesktop.portal.PowerProfileMonitor";
const SESSION: &str = "org.freedesktop.portal.Session";
const REQUEST: &str = "org.freedesktop.portal.Request";
const REGISTRY: &str = "org.freedesktop.host.portal.Registry";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// davide-chooser's name (crates/apps); kept from when it was davide-apps.
const CHOOSER: &str = "org.freedesktop.impl.portal.desktop.davideapps";
const CHOOSER_IFACE: &str = "org.freedesktop.impl.portal.FileChooser";
const CHOOSER_REQUEST: &str = "org.freedesktop.impl.portal.Request";

/// Source types: monitor and window.
pub const MONITOR: u32 = 1;
pub const WINDOW: u32 = 2;
/// Cursor modes: embedded only.
const EMBEDDED: u32 = 2;

/// Portal responses.
const SUCCESS: u32 = 0;
const CANCELLED: u32 = 1;
const FAILED: u32 = 2;

struct Session {
    sender: String,
    types: u32,
    cast: Option<u32>,
    /// The app asked to remember the choice (persist_mode 1 or 2).
    persist: u32,
    /// A choice to reuse: the app's restore token.
    restore: Option<String>,
}

/// How long a choice is reused for the same client without asking again:
/// Chromium opens a second session right after its own picker.
const REUSE_SECS: u64 = 20;

enum Kind {
    /// ScreenCast.Start: waits for a pick, then for the stream's node.
    Start { session: String, cast: Option<u32>, source_type: u32, choice: String },
    Shot,
    /// Forwarded to the file chooser: the serial of our call.
    Chooser(u32),
}

/// A request answered later with a `Response` signal.
struct Pending {
    handle: String,
    sender: String,
    kind: Kind,
}

/// What the compositor has to do for the portal.
pub enum Action {
    /// Ask the user, unless `reuse` (a choice as `CastChoice` encodes it)
    /// still makes sense.
    PickSource { request: u32, types: u32, reuse: Option<String> },
    CancelPick { request: u32 },
    StopCast(u32),
    Screenshot { request: u32, interactive: bool },
    Notify { summary: String, body: String, urgent: bool },
    /// A shell line that opens a URI or a file.
    Open(String),
}

/// Inhibit flag: keep the session from going idle.
const INHIBIT_IDLE: u32 = 8;

/// What Settings reports: a dark session, the fonts and themes in use.
fn settings() -> Vec<(&'static str, Vec<(&'static str, Value)>)> {
    let s = |v: &str| Value::Str(v.into());
    vec![
        ("org.freedesktop.appearance", vec![("color-scheme", Value::U32(1)), ("contrast", Value::U32(0))]),
        (
            "org.gnome.desktop.interface",
            vec![
                ("color-scheme", s("prefer-dark")),
                ("gtk-theme", s("Adwaita")),
                ("icon-theme", s("breeze-dark")),
                ("cursor-theme", s("default")),
                ("cursor-size", Value::I32(24)),
                ("font-name", s("Noto Sans 10")),
                ("document-font-name", s("Adwaita Sans 12")),
                ("monospace-font-name", s("Adwaita Mono 11")),
                ("text-scaling-factor", Value::Double(1.0)),
                ("enable-animations", Value::Bool(false)),
            ],
        ),
    ]
}

/// Namespace patterns of `ReadAll`: exact, or a prefix ending in `*`;
/// none (or an empty one) means all.
fn wanted(ns: &str, patterns: &[String]) -> bool {
    patterns.is_empty() || patterns.iter().any(|p| p.is_empty() || p == ns || p.strip_suffix('*').is_some_and(|pre| ns.starts_with(pre)))
}

pub struct Portal {
    /// The last choice: client, choice, when.
    last: Option<(String, String, std::time::Instant)>,
    bus: Option<Bus>,
    sessions: HashMap<String, Session>,
    pending: HashMap<u32, Pending>,
    next: u32,
    /// Inhibit requests in force: handle and flags.
    inhibits: HashMap<String, u32>,
}

fn connect() -> Option<Bus> {
    match Bus::session_owning(NAME, 4) {
        Ok(Some(bus)) => Some(bus),
        Ok(None) => {
            log_warn!("portal: {NAME} is taken");
            None
        }
        Err(e) => {
            log_warn!("portal: {e}");
            None
        }
    }
}

fn dict(entries: Vec<(&str, Value)>) -> Value {
    Value::dict(entries)
}

fn option<'a>(opts: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    opts?.get(key)
}

fn path(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").to_string()
}

/// A unique bus name as it appears in request and session paths.
fn escape(sender: &str) -> String {
    sender.trim_start_matches(':').replace('.', "_")
}

/// A token for an object path: what the app chose if usable.
fn token(opts: Option<&Value>, key: &str, fallback: u32) -> String {
    match option(opts, key).and_then(Value::as_str) {
        Some(t) if !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => t.to_string(),
        _ => format!("davidewm{fallback}"),
    }
}

/// The path behind a file descriptor the app handed over.
fn fd_path(fd: OwnedFd) -> Option<std::path::PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", fd.as_raw_fd())).ok()
}

fn pipewire_socket() -> std::io::Result<OwnedFd> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let name = std::env::var("PIPEWIRE_REMOTE").unwrap_or_else(|_| "pipewire-0".into());
    let path = if name.starts_with('/') { name } else { format!("{runtime}/{name}") };
    Ok(OwnedFd::from(std::os::unix::net::UnixStream::connect(path)?))
}

const INTROSPECTION: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
 <interface name="org.freedesktop.portal.ScreenCast">
  <method name="CreateSession"><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="SelectSources"><arg type="o" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="Start"><arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="OpenPipeWireRemote"><arg type="o" direction="in"/><arg type="a{sv}" direction="in"/><arg type="h" direction="out"/></method>
  <property name="AvailableSourceTypes" type="u" access="read"/>
  <property name="AvailableCursorModes" type="u" access="read"/>
  <property name="version" type="u" access="read"/>
 </interface>
 <interface name="org.freedesktop.portal.Screenshot">
  <method name="Screenshot"><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="PickColor"><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <property name="version" type="u" access="read"/>
 </interface>
 <interface name="org.freedesktop.portal.Settings">
  <method name="ReadAll"><arg type="as" direction="in"/><arg type="a{sa{sv}}" direction="out"/></method>
  <method name="Read"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
  <method name="ReadOne"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="v" direction="out"/></method>
  <signal name="SettingChanged"><arg type="s"/><arg type="s"/><arg type="v"/></signal>
  <property name="version" type="u" access="read"/>
 </interface>
 <interface name="org.freedesktop.portal.Inhibit">
  <method name="Inhibit"><arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="CreateMonitor"><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="QueryEndResponse"><arg type="o" direction="in"/></method>
  <signal name="StateChanged"><arg type="o"/><arg type="a{sv}"/></signal>
  <property name="version" type="u" access="read"/>
 </interface>
 <interface name="org.freedesktop.portal.Notification">
  <method name="AddNotification"><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/></method>
  <method name="RemoveNotification"><arg type="s" direction="in"/></method>
  <signal name="ActionInvoked"><arg type="s"/><arg type="s"/><arg type="av"/></signal>
  <property name="SupportedOptions" type="a{sv}" access="read"/>
  <property name="version" type="u" access="read"/>
 </interface>
 <interface name="org.freedesktop.portal.OpenURI">
  <method name="OpenURI"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="OpenFile"><arg type="s" direction="in"/><arg type="h" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="OpenDirectory"><arg type="s" direction="in"/><arg type="h" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="SchemeSupported"><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="b" direction="out"/></method>
  <property name="version" type="u" access="read"/>
 </interface>
 <interface name="org.freedesktop.portal.FileChooser">
  <method name="OpenFile"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="SaveFile"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <method name="SaveFiles"><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="o" direction="out"/></method>
  <property name="version" type="u" access="read"/>
 </interface>
 <interface name="org.freedesktop.portal.PowerProfileMonitor">
  <property name="power-saver-enabled" type="b" access="read"/>
  <property name="version" type="u" access="read"/>
 </interface>
 <interface name="org.freedesktop.host.portal.Registry">
  <method name="Register"><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/></method>
  <property name="version" type="u" access="read"/>
 </interface>
</node>"#;

impl Portal {
    /// The bus came back (dbus-broker restarted): the name again. Requests
    /// and inhibitors belonged to the old connections; casts go on.
    pub fn reconnect(&mut self) -> bool {
        self.bus = connect();
        self.pending.clear();
        self.inhibits.clear();
        self.bus.is_some()
    }

    pub fn off() -> Portal {
        Portal { last: None, bus: None, sessions: HashMap::new(), pending: HashMap::new(), next: 0, inhibits: HashMap::new() }
    }

    pub fn bus_fd(&self) -> Option<RawFd> {
        self.bus.as_ref().map(|b| b.raw_fd())
    }

    fn send(&mut self, m: Message) -> u32 {
        let Some(bus) = &mut self.bus else { return 0 };
        let serial = bus.send(&m);
        let _ = bus.flush();
        serial
    }

    fn properties(iface: &str) -> Vec<(&'static str, Value)> {
        match iface {
            SCREENCAST => vec![("AvailableSourceTypes", Value::U32(MONITOR | WINDOW)), ("AvailableCursorModes", Value::U32(EMBEDDED)), ("version", Value::U32(5))],
            SCREENSHOT | SETTINGS => vec![("version", Value::U32(2))],
            INHIBIT => vec![("version", Value::U32(3))],
            NOTIFICATION => vec![("version", Value::U32(2)), ("SupportedOptions", dict(Vec::new()))],
            OPENURI => vec![("version", Value::U32(5))],
            FILECHOOSER => vec![("version", Value::U32(4))],
            SESSION | REGISTRY => vec![("version", Value::U32(1))],
            POWERPROFILE => vec![("power-saver-enabled", Value::Bool(false)), ("version", Value::U32(1))],
            _ => Vec::new(),
        }
    }

    pub fn dispatch(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        loop {
            let Some(bus) = &mut self.bus else { return actions };
            if let Err(e) = bus.read() {
                log_warn!("portal: {e}");
                self.bus = None;
                return actions;
            }
            let mut msgs = Vec::new();
            while let Some(m) = self.bus.as_mut().unwrap().pop() {
                msgs.push(m);
            }
            if msgs.is_empty() {
                return actions;
            }
            for m in msgs {
                self.message(m, &mut actions);
            }
        }
    }

    /// Answers a call with a new request handle; the `Response` follows.
    fn begin(&mut self, m: &Message, opts: Option<&Value>) -> (String, String) {
        self.next += 1;
        let sender = m.sender.clone().unwrap_or_default();
        let handle = format!("{PATH}/request/{}/{}", escape(&sender), token(opts, "handle_token", self.next));
        self.send(m.reply(vec![Value::Path(handle.clone())]));
        (handle, sender)
    }

    fn respond(&mut self, sender: &str, handle: &str, response: u32, results: Vec<(&str, Value)>) {
        let mut s = Message::signal(handle, REQUEST, "Response", vec![Value::U32(response), dict(results)]);
        s.destination = Some(sender.to_string());
        self.send(s);
    }

    /// Queues a request answered later; returns its id.
    fn hold(&mut self, handle: String, sender: String, kind: Kind) -> u32 {
        self.next += 1;
        self.pending.insert(self.next, Pending { handle, sender, kind });
        self.next
    }

    fn message(&mut self, mut m: Message, actions: &mut Vec<Action>) {
        if m.kind == dbus::METHOD_RETURN || m.kind == dbus::ERROR {
            self.chooser_answered(m);
            return;
        }
        if m.kind != dbus::METHOD_CALL {
            return;
        }
        let empty = || dict(Vec::new());
        let b = m.body.clone();
        let b = &b;
        if m.is_call(PROPERTIES, "Get") {
            let (iface, prop) = (b.first().and_then(Value::as_str).unwrap_or(""), b.get(1).and_then(Value::as_str).unwrap_or(""));
            let props = Portal::properties(iface);
            let reply = match props.iter().find(|(k, _)| *k == prop) {
                Some((_, v)) => m.reply(vec![Value::Variant(Box::new(v.clone()))]),
                None if props.is_empty() => m.error_reply("org.freedesktop.DBus.Error.UnknownInterface", iface),
                None => m.error_reply("org.freedesktop.DBus.Error.UnknownProperty", prop),
            };
            self.send(reply);
        } else if m.is_call(PROPERTIES, "GetAll") {
            let props = Portal::properties(b.first().and_then(Value::as_str).unwrap_or(""));
            self.send(m.reply(vec![dict(props)]));
        } else if m.is_call("org.freedesktop.DBus.Introspectable", "Introspect") {
            self.send(m.reply(vec![Value::Str(INTROSPECTION.into())]));
        } else if m.is_call(SCREENCAST, "CreateSession") {
            let (handle, sender) = self.begin(&m, b.first());
            let session = format!("{PATH}/session/{}/{}", escape(&sender), token(b.first(), "session_handle_token", self.next));
            self.sessions.insert(session.clone(), Session { sender: sender.clone(), types: MONITOR, cast: None, persist: 0, restore: None });
            self.respond(&sender, &handle, SUCCESS, vec![("session_handle", Value::Str(session))]);
        } else if m.is_call(SCREENCAST, "SelectSources") {
            let opts = b.get(1);
            let types = option(opts, "types").and_then(Value::as_u32).filter(|t| t & (MONITOR | WINDOW) != 0).unwrap_or(MONITOR);
            let persist = option(opts, "persist_mode").and_then(Value::as_u32).unwrap_or(0);
            let restore = option(opts, "restore_token").and_then(Value::as_str).map(str::to_string);
            let (handle, sender) = self.begin(&m, opts);
            let response = match self.sessions.get_mut(&path(b.first())) {
                Some(s) => {
                    (s.types, s.persist, s.restore) = (types, persist, restore);
                    SUCCESS
                }
                None => FAILED,
            };
            self.respond(&sender, &handle, response, Vec::new());
        } else if m.is_call(SCREENCAST, "Start") {
            let session = path(b.first());
            let (handle, sender) = self.begin(&m, b.get(2));
            let Some((types, restore)) = self.sessions.get(&session).map(|s| (s.types, s.restore.clone())) else {
                self.respond(&sender, &handle, FAILED, Vec::new());
                return;
            };
            let recent = self.last.as_ref().filter(|(who, _, at)| *who == sender && at.elapsed().as_secs() < REUSE_SECS).map(|(_, c, _)| c.clone());
            let request = self.hold(handle, sender, Kind::Start { session, cast: None, source_type: MONITOR, choice: String::new() });
            actions.push(Action::PickSource { request, types, reuse: restore.or(recent) });
        } else if m.is_call(SCREENCAST, "OpenPipeWireRemote") {
            match pipewire_socket() {
                Ok(fd) => {
                    let reply = m.reply(vec![Value::Fd(0)]);
                    if let Some(bus) = &mut self.bus {
                        bus.send_with_fds(&reply, vec![fd]);
                        let _ = bus.flush();
                    }
                }
                Err(e) => {
                    self.send(m.error_reply("org.freedesktop.portal.Error.Failed", &format!("PipeWire: {e}")));
                }
            }
        } else if m.is_call(SCREENSHOT, "Screenshot") {
            let interactive = option(b.get(1), "interactive").and_then(Value::as_bool).unwrap_or(false);
            let (handle, sender) = self.begin(&m, b.get(1));
            let request = self.hold(handle, sender, Kind::Shot);
            actions.push(Action::Screenshot { request, interactive });
        } else if m.is_call(SCREENSHOT, "PickColor") {
            let (handle, sender) = self.begin(&m, b.get(1));
            self.respond(&sender, &handle, FAILED, Vec::new());
        } else if m.is_call(SESSION, "Close") {
            let p = m.path.clone().unwrap_or_default();
            if let Some(cast) = self.sessions.remove(&p).and_then(|s| s.cast) {
                actions.push(Action::StopCast(cast));
            }
            self.send(m.reply(Vec::new()));
        } else if m.is_call(SETTINGS, "ReadAll") {
            let patterns: Vec<String> = match b.first() {
                Some(Value::Array(_, v)) => v.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
                _ => Vec::new(),
            };
            let all = settings()
                .into_iter()
                .filter(|(ns, _)| wanted(ns, &patterns))
                .map(|(ns, keys)| Value::DictEntry(Box::new(Value::Str(ns.into())), Box::new(dict(keys))))
                .collect();
            self.send(m.reply(vec![Value::Array("{sa{sv}}".into(), all)]));
        } else if m.is_call(SETTINGS, "Read") || m.is_call(SETTINGS, "ReadOne") {
            let (ns, key) = (b.first().and_then(Value::as_str).unwrap_or(""), b.get(1).and_then(Value::as_str).unwrap_or(""));
            let found = settings().into_iter().find(|(n, _)| *n == ns).and_then(|(_, keys)| keys.into_iter().find(|(k, _)| *k == key)).map(|(_, v)| v);
            // The old Read wraps the value in one more variant.
            let reply = match (found, m.member.as_deref() == Some("Read")) {
                (Some(v), true) => m.reply(vec![Value::Variant(Box::new(Value::Variant(Box::new(v))))]),
                (Some(v), false) => m.reply(vec![Value::Variant(Box::new(v))]),
                (None, _) => m.error_reply("org.freedesktop.portal.Error.NotFound", "no such setting"),
            };
            self.send(reply);
        } else if m.is_call(INHIBIT, "Inhibit") {
            let flags = b.get(1).and_then(Value::as_u32).unwrap_or(0);
            let (handle, _) = self.begin(&m, b.get(2));
            self.inhibits.insert(handle, flags);
        } else if m.is_call(INHIBIT, "CreateMonitor") {
            let (handle, sender) = self.begin(&m, b.get(1));
            let session = format!("{PATH}/session/{}/{}", escape(&sender), token(b.get(1), "session_handle_token", self.next));
            self.respond(&sender, &handle, SUCCESS, vec![("session_handle", Value::Str(session.clone()))]);
            let mut s = Message::signal(PATH, INHIBIT, "StateChanged", vec![Value::Path(session), dict(vec![("screensaver-active", Value::Bool(false)), ("session-state", Value::U32(1))])]);
            s.destination = Some(sender);
            self.send(s);
        } else if m.is_call(INHIBIT, "QueryEndResponse") || m.is_call(NOTIFICATION, "RemoveNotification") || m.is_call(REGISTRY, "Register") {
            self.send(m.reply(Vec::new()));
        } else if m.is_call(NOTIFICATION, "AddNotification") {
            let n = b.get(1);
            let text = |k: &str| option(n, k).and_then(Value::as_str).unwrap_or("").to_string();
            let urgent = matches!(text("priority").as_str(), "urgent");
            actions.push(Action::Notify { summary: text("title"), body: text("body"), urgent });
            self.send(m.reply(Vec::new()));
        } else if m.is_call(OPENURI, "OpenURI") {
            let uri = b.get(1).and_then(Value::as_str).unwrap_or("").to_string();
            let (handle, sender) = self.begin(&m, b.get(2));
            let response = if uri.contains(':') {
                actions.push(Action::Open(format!("xdg-open {}", crate::terminal::shell_quote(&uri))));
                SUCCESS
            } else {
                FAILED
            };
            self.respond(&sender, &handle, response, Vec::new());
        } else if m.is_call(OPENURI, "OpenFile") || m.is_call(OPENURI, "OpenDirectory") {
            let directory = m.member.as_deref() == Some("OpenDirectory");
            let target = m.take_fd(1).and_then(fd_path).map(|p| match directory && !p.is_dir() {
                true => p.parent().map(|d| d.to_path_buf()).unwrap_or(p),
                false => p,
            });
            let (handle, sender) = self.begin(&m, b.get(2));
            let response = match target {
                Some(p) => {
                    actions.push(Action::Open(format!("xdg-open {}", crate::terminal::shell_quote(&p.to_string_lossy()))));
                    SUCCESS
                }
                None => FAILED,
            };
            self.respond(&sender, &handle, response, Vec::new());
        } else if m.is_call(OPENURI, "SchemeSupported") {
            self.send(m.reply(vec![Value::Bool(true)]));
        } else if m.is_call(FILECHOOSER, "OpenFile") || m.is_call(FILECHOOSER, "SaveFile") || m.is_call(FILECHOOSER, "SaveFiles") {
            let member = m.member.clone().unwrap_or_default();
            let opts = b.get(2).cloned().unwrap_or_else(empty);
            let (handle, sender) = self.begin(&m, Some(&opts));
            let call = Message::call(
                CHOOSER,
                PATH,
                CHOOSER_IFACE,
                &member,
                vec![Value::Path(handle.clone()), Value::Str(String::new()), Value::Str(path(b.first())), Value::Str(path(b.get(1))), opts],
            );
            let serial = self.send(call);
            self.hold(handle, sender, Kind::Chooser(serial));
        } else if m.is_call(REQUEST, "Close") {
            let p = m.path.clone().unwrap_or_default();
            self.inhibits.remove(&p);
            let found = self.pending.iter().find(|(_, v)| v.handle == p).map(|(k, _)| *k);
            if let Some(request) = found {
                match self.pending.get(&request).map(|p| &p.kind) {
                    Some(Kind::Chooser(_)) => {
                        self.send(Message::call(CHOOSER, &p, CHOOSER_REQUEST, "Close", Vec::new()));
                    }
                    _ => {
                        self.pending.remove(&request);
                        actions.push(Action::CancelPick { request });
                    }
                }
            }
            self.send(m.reply(Vec::new()));
        } else if !m.no_reply() {
            self.send(m.error_reply("org.freedesktop.DBus.Error.UnknownMethod", "unknown method"));
        }
    }

    /// The file chooser's answer to a forwarded request.
    fn chooser_answered(&mut self, m: Message) {
        let Some(serial) = m.reply_serial else { return };
        let Some(request) = self.pending.iter().find(|(_, p)| matches!(p.kind, Kind::Chooser(s) if s == serial)).map(|(k, _)| *k) else { return };
        let p = self.pending.remove(&request).unwrap();
        let (response, results) = match (m.kind, m.body.first().and_then(Value::as_u32), m.body.get(1)) {
            (dbus::METHOD_RETURN, Some(r), Some(Value::Array(_, entries))) => (r, entries.clone()),
            _ => {
                log_warn!("portal: file chooser: {}", m.body.first().and_then(Value::as_str).unwrap_or("no answer"));
                (FAILED, Vec::new())
            }
        };
        let mut s = Message::signal(&p.handle, REQUEST, "Response", vec![Value::U32(response), Value::Array("{sv}".into(), results)]);
        s.destination = Some(p.sender);
        self.send(s);
    }

    /// An app asked the session not to go idle.
    pub fn idle_inhibited(&self) -> bool {
        self.inhibits.values().any(|f| f & INHIBIT_IDLE != 0)
    }

    /// Answers a pending request.
    fn finish(&mut self, request: u32, response: u32, results: Vec<(&str, Value)>) {
        let Some(p) = self.pending.remove(&request) else { return };
        self.respond(&p.sender, &p.handle, response, results);
    }

    /// The user chose a source and its cast started; the answer waits for
    /// the stream's node.
    pub fn picked(&mut self, request: u32, cast_id: u32, window: bool, encoded: String) {
        if let Some(Pending { kind: Kind::Start { cast, source_type, session, choice }, .. }) = self.pending.get_mut(&request) {
            *cast = Some(cast_id);
            *source_type = if window { WINDOW } else { MONITOR };
            *choice = encoded;
            if let Some(s) = self.sessions.get_mut(session) {
                s.cast = Some(cast_id);
            }
        }
    }

    /// The picker closed without a choice, or the cast could not start.
    pub fn cancelled(&mut self, request: u32, failed: bool) {
        self.finish(request, if failed { FAILED } else { CANCELLED }, Vec::new());
    }

    fn casting(&self, cast_id: u32) -> Option<u32> {
        self.pending.iter().find(|(_, p)| matches!(p.kind, Kind::Start { cast: Some(c), .. } if c == cast_id)).map(|(k, _)| *k)
    }

    pub fn cast_ready(&mut self, cast_id: u32, node: u32, size: (i32, i32)) {
        let Some(request) = self.casting(cast_id) else { return };
        let Some(Pending { kind: Kind::Start { source_type, choice, session, .. }, .. }) = self.pending.get(&request) else { return };
        let (choice, session) = (choice.clone(), session.clone());
        let props = dict(vec![
            ("position", Value::Struct(vec![Value::I32(0), Value::I32(0)])),
            ("size", Value::Struct(vec![Value::I32(size.0), Value::I32(size.1)])),
            ("source_type", Value::U32(*source_type)),
        ]);
        let streams = Value::Array("(ua{sv})".into(), vec![Value::Struct(vec![Value::U32(node), props])]);
        let mut results = vec![("streams", streams)];
        if let Some(s) = self.sessions.get(&session) {
            self.last = Some((s.sender.clone(), choice.clone(), std::time::Instant::now()));
            if s.persist > 0 {
                results.push(("persist_mode", Value::U32(s.persist)));
                results.push(("restore_token", Value::Str(choice)));
            }
        }
        self.finish(request, SUCCESS, results);
    }

    /// The cast stopped on our side (window closed, stream error).
    pub fn cast_ended(&mut self, cast_id: u32) {
        if let Some(request) = self.casting(cast_id) {
            self.finish(request, FAILED, Vec::new());
        }
        let sessions: Vec<(String, String)> = self.sessions.iter().filter(|(_, s)| s.cast == Some(cast_id)).map(|(k, s)| (k.clone(), s.sender.clone())).collect();
        for (p, sender) in sessions {
            self.sessions.remove(&p);
            self.session_closed(&p, sender);
        }
    }

    fn session_closed(&mut self, session: &str, sender: String) {
        let mut s = Message::signal(session, SESSION, "Closed", vec![dict(Vec::new())]);
        s.destination = Some(sender);
        self.send(s);
    }

    pub fn screenshot_done(&mut self, request: u32, file: Option<&str>) {
        match file {
            Some(f) => self.finish(request, SUCCESS, vec![("uri", Value::Str(format!("file://{f}")))]),
            None => self.finish(request, FAILED, Vec::new()),
        }
    }

    /// Before a live upgrade: streams and pickers do not survive it.
    pub fn close_all(&mut self) {
        let ours: Vec<u32> = self.pending.iter().filter(|(_, p)| !matches!(p.kind, Kind::Chooser(_))).map(|(k, _)| *k).collect();
        for request in ours {
            self.finish(request, FAILED, Vec::new());
        }
        for (p, s) in self.sessions.drain().collect::<Vec<_>>() {
            self.session_closed(&p, s.sender);
        }
    }
}

/// The bus keeps the name through a live upgrade, with the inhibitors and
/// the file chooser requests still waiting for davide-apps.
impl state::Persist for Portal {
    fn save(&self, e: &mut state::Enc) {
        self.bus.save(e);
        self.inhibits.save(e);
        let choosers: Vec<(String, String, u32)> = self
            .pending
            .values()
            .filter_map(|p| match p.kind {
                Kind::Chooser(serial) => Some((p.handle.clone(), p.sender.clone(), serial)),
                _ => None,
            })
            .collect();
        choosers.save(e);
    }
    fn load(d: &mut state::Dec) -> state::Result<Self> {
        let bus = state::Persist::load(d)?;
        let inhibits = state::Persist::load(d)?;
        let choosers: Vec<(String, String, u32)> = state::Persist::load(d)?;
        let mut p = Portal { bus, inhibits, ..Portal::off() };
        for (handle, sender, serial) in choosers {
            p.hold(handle, sender, Kind::Chooser(serial));
        }
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::Duration;

    fn call(bus: &mut Bus, iface: &str, member: &str, body: Vec<Value>) -> Message {
        bus.call(Message::call(NAME, PATH, iface, member, body), Duration::from_secs(3)).unwrap()
    }

    /// Waits for the `Response` of `handle`.
    fn response(bus: &mut Bus, handle: &str) -> (u32, Value) {
        for _ in 0..300 {
            bus.read().unwrap();
            while let Some(m) = bus.pop() {
                if m.is_signal(REQUEST, "Response") && m.path.as_deref() == Some(handle) {
                    return (m.body[0].as_u32().unwrap(), m.body[1].clone());
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no response on {handle}");
    }

    /// The public API on a private bus, with a stand-in file chooser.
    #[test]
    #[ignore]
    fn frontend() {
        let dir = std::env::temp_dir().join(format!("dwm-portal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let addr = format!("unix:path={}/bus", dir.display());
        let mut daemon = Command::new("dbus-daemon").args(["--session", "--nofork", &format!("--address={addr}")]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &addr);
        let mut portal = Portal::off();
        assert!(portal.reconnect());
        assert!(portal.bus.is_some());
        let server = std::thread::spawn(move || {
            let mut actions = 0;
            for _ in 0..400 {
                actions += portal.dispatch().len();
                std::thread::sleep(Duration::from_millis(5));
            }
            actions
        });
        let mut chooser = Bus::session().unwrap();
        assert!(chooser.request_name(CHOOSER, 4).unwrap());
        let chooser = std::thread::spawn(move || loop {
            chooser.read().unwrap();
            while let Some(m) = chooser.pop() {
                if m.is_call(CHOOSER_IFACE, "OpenFile") {
                    assert!(m.body[0].as_str().unwrap().starts_with(&format!("{PATH}/request/")));
                    let uris = Value::Array("s".into(), vec![Value::Str("file:///tmp/x".into())]);
                    chooser.send(&m.reply(vec![Value::U32(0), Value::dict(vec![("uris", uris)])]));
                    chooser.flush().unwrap();
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        });
        let mut app = Bus::session().unwrap();
        app.add_match(&format!("type='signal',interface='{REQUEST}',member='Response'")).unwrap();
        let r = call(&mut app, SETTINGS, "ReadOne", vec![Value::Str("org.freedesktop.appearance".into()), Value::Str("color-scheme".into())]);
        assert_eq!(r.body[0].as_u32(), Some(1));
        let r = call(&mut app, PROPERTIES, "Get", vec![Value::Str(SCREENCAST.into()), Value::Str("version".into())]);
        assert_eq!(r.body[0].as_u32(), Some(5));
        let opts = Value::dict(vec![("handle_token", Value::Str("t1".into())), ("session_handle_token", Value::Str("s1".into()))]);
        let handle = call(&mut app, SCREENCAST, "CreateSession", vec![opts]).body[0].as_str().unwrap().to_string();
        assert!(handle.ends_with("/t1"));
        let (code, results) = response(&mut app, &handle);
        assert_eq!(code, 0);
        assert!(results.get("session_handle").and_then(Value::as_str).unwrap().ends_with("/s1"));
        let handle = call(&mut app, FILECHOOSER, "OpenFile", vec![Value::Str(String::new()), Value::Str("Apri".into()), Value::dict(Vec::new())]).body[0].as_str().unwrap().to_string();
        let (code, results) = response(&mut app, &handle);
        assert_eq!(code, 0);
        assert_eq!(results.get("uris").map(|u| matches!(u, Value::Array(_, v) if v.len() == 1)), Some(true));
        chooser.join().unwrap();
        if std::path::Path::new(&format!("{}/pipewire-0", std::env::var("XDG_RUNTIME_DIR").unwrap_or_default())).exists() {
            let r = call(&mut app, SCREENCAST, "OpenPipeWireRemote", vec![Value::Path(format!("{PATH}/session/x/s1")), Value::dict(Vec::new())]);
            assert!(r.fds.first().is_some_and(Option::is_some));
        }
        let handle = call(&mut app, INHIBIT, "Inhibit", vec![Value::Str(String::new()), Value::U32(8), Value::dict(Vec::new())]).body[0].as_str().unwrap().to_string();
        app.call(Message::call(NAME, &handle, REQUEST, "Close", Vec::new()), Duration::from_secs(3)).unwrap();
        assert_eq!(server.join().unwrap(), 0);
        daemon.kill().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
