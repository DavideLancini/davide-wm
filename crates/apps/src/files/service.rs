//! The file manager's and the file chooser's session bus services.
//! `Manager` (davide-files) owns `org.freedesktop.FileManager1`, which also
//! keeps it a single instance: a second `davide-files` hands its folders
//! over and exits. `Chooser` (davide-chooser) owns the portal backend name
//! that davide-wm's portal forwards FileChooser calls to.

use std::collections::HashMap;
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::time::Duration;

use dbus::{Bus, Message, Value};

use super::{Files, Request};
use crate::bus::{byte_path, dict, fallback, option, path, paths, send, strings, INTROSPECTION_HEAD};
use crate::client::{Client, Service, State};

const FILEMANAGER: &str = "org.freedesktop.FileManager1";
const FILEMANAGER_PATH: &str = "/org/freedesktop/FileManager1";
/// The name davide-wm's portal forwards FileChooser calls to.
const PORTAL: &str = "org.freedesktop.impl.portal.desktop.davideapps";
const FILECHOOSER: &str = "org.freedesktop.impl.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.impl.portal.Request";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Portal responses.
const SUCCESS: u32 = 0;
const CANCELLED: u32 = 1;

/// Windows on folders, or on the folders of items with those under the
/// cursor (a file is always shown that way).
pub fn show(paths: Vec<PathBuf>, items: bool) -> Vec<Request> {
    paths
        .into_iter()
        .map(|p| match (p.parent(), p.file_name()) {
            (Some(dir), Some(name)) if items || !p.is_dir() => Request::Show(dir.to_path_buf(), Some(name.to_os_string())),
            _ => Request::Show(p, None),
        })
        .collect()
}

const MANAGER_INTROSPECTION: &str = r#"<node>
 <interface name="org.freedesktop.FileManager1">
  <method name="ShowFolders"><arg type="as" direction="in"/><arg type="s" direction="in"/></method>
  <method name="ShowItems"><arg type="as" direction="in"/><arg type="s" direction="in"/></method>
  <method name="ShowItemProperties"><arg type="as" direction="in"/><arg type="s" direction="in"/></method>
 </interface>
</node>"#;

pub struct Manager {
    bus: Bus,
}

impl Manager {
    /// Takes FileManager1; if another instance has it, asks that one to
    /// show `uris` and gives None.
    pub fn start(uris: &[String]) -> Result<Option<Manager>, dbus::Error> {
        let mut bus = Bus::session()?;
        if bus.request_name(FILEMANAGER, 4)? {
            return Ok(Some(Manager { bus }));
        }
        let call = Message::call(FILEMANAGER, FILEMANAGER_PATH, FILEMANAGER, "ShowFolders", vec![Value::Array("s".into(), uris.iter().map(|u| Value::Str(u.clone())).collect()), Value::Str(String::new())]);
        bus.call(call, Duration::from_secs(5))?;
        Ok(None)
    }
}

impl Service<Files> for Manager {
    fn fd(&self) -> RawFd {
        self.bus.raw_fd()
    }

    fn queued(&self) -> bool {
        self.bus.pending()
    }

    fn dispatch(&mut self, c: &mut Client<Files>, _s: &mut State) -> Result<(), dbus::Error> {
        self.bus.read()?;
        while let Some(m) = self.bus.pop() {
            if m.is_call(FILEMANAGER, "ShowFolders") || m.is_call(FILEMANAGER, "ShowItems") || m.is_call(FILEMANAGER, "ShowItemProperties") {
                let items = m.member.as_deref() != Some("ShowFolders");
                for r in show(paths(&strings(m.body.first())), items) {
                    c.request(r);
                }
                send(&mut self.bus, m.reply(Vec::new()));
            } else {
                fallback(&mut self.bus, &m, &format!("{INTROSPECTION_HEAD}\n{MANAGER_INTROSPECTION}"));
            }
        }
        Ok(())
    }
}

/// A file chooser request, as the file manager needs it.
pub struct ChooseFiles {
    pub request: u32,
    pub title: String,
    pub save: bool,
    pub multiple: bool,
    pub directory: bool,
    pub folder: Option<PathBuf>,
    pub name: String,
    /// Filter names and patterns: globs, or `mime:` and a MIME type.
    pub filters: Vec<(String, Vec<String>)>,
    pub current: Option<usize>,
    pub accept: String,
}

/// A chooser waiting: the call, its handle, the app's filters (to name the
/// one in use) and, for SaveFiles, the names to save in the chosen folder.
struct Pending {
    call: Message,
    handle: String,
    filters: Vec<Value>,
    names: Option<Vec<String>>,
}

/// `a(sa(us))` filters: names and patterns.
fn filters(v: Option<&Value>) -> (Vec<Value>, Vec<(String, Vec<String>)>) {
    let Some(Value::Array(_, list)) = v.map(Value::unwrap_variant) else { return (Vec::new(), Vec::new()) };
    let parsed = list
        .iter()
        .filter_map(|f| {
            let Value::Struct(fields) = f else { return None };
            let name = fields.first()?.as_str()?.to_string();
            let Some(Value::Array(_, pats)) = fields.get(1) else { return None };
            let pats = pats
                .iter()
                .filter_map(|p| match p {
                    Value::Struct(pf) => match (pf.first().and_then(Value::as_u32), pf.get(1).and_then(Value::as_str)) {
                        (Some(0), Some(g)) => Some(g.to_lowercase()),
                        (Some(1), Some(m)) => Some(format!("mime:{}", m.to_lowercase())),
                        _ => None,
                    },
                    _ => None,
                })
                .collect();
            Some((name, pats))
        })
        .collect();
    (list.clone(), parsed)
}

const CHOOSER_INTROSPECTION: &str = r#"<node>
 <interface name="org.freedesktop.impl.portal.FileChooser">
  <method name="OpenFile"><arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="u" direction="out"/><arg type="a{sv}" direction="out"/></method>
  <method name="SaveFile"><arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="u" direction="out"/><arg type="a{sv}" direction="out"/></method>
  <method name="SaveFiles"><arg type="o" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/><arg type="u" direction="out"/><arg type="a{sv}" direction="out"/></method>
  <property name="version" type="u" access="read"/>
 </interface>
</node>"#;

pub struct Chooser {
    bus: Bus,
    pending: HashMap<u32, Pending>,
    next: u32,
}

impl Chooser {
    /// Takes the portal backend name; None when another instance has it.
    pub fn start() -> Result<Option<Chooser>, dbus::Error> {
        Ok(Bus::session_owning(PORTAL, 4)?.map(|bus| Chooser { bus, pending: HashMap::new(), next: 0 }))
    }

    fn call(&mut self, c: &mut Client<Files>, s: &mut State, m: Message) {
        let b = &m.body;
        if m.is_call(PROPERTIES, "Get") {
            let reply = match (b.first().and_then(Value::as_str), b.get(1).and_then(Value::as_str)) {
                (Some(FILECHOOSER), Some("version")) => m.reply(vec![Value::Variant(Box::new(Value::U32(4)))]),
                (_, prop) => m.error_reply("org.freedesktop.DBus.Error.UnknownProperty", prop.unwrap_or("")),
            };
            send(&mut self.bus, reply);
        } else if m.is_call(PROPERTIES, "GetAll") {
            let props = if b.first().and_then(Value::as_str) == Some(FILECHOOSER) { vec![("version", Value::U32(4))] } else { Vec::new() };
            send(&mut self.bus, m.reply(vec![dict(props)]));
        } else if m.is_call(FILECHOOSER, "OpenFile") || m.is_call(FILECHOOSER, "SaveFile") || m.is_call(FILECHOOSER, "SaveFiles") {
            let member = m.member.clone().unwrap_or_default();
            let opts = b.get(4);
            let save = member != "OpenFile";
            let many = member == "SaveFiles";
            let (raw, parsed) = filters(option(opts, "filters"));
            let current = option(opts, "current_filter").and_then(|f| raw.iter().position(|x| x == f.unwrap_variant()));
            let file = byte_path(option(opts, "current_file"));
            let names = many.then(|| {
                let Some(Value::Array(_, list)) = option(opts, "files") else { return Vec::new() };
                list.iter().filter_map(|v| byte_path(Some(v))).map(|p| p.to_string_lossy().into_owned()).collect()
            });
            self.next += 1;
            let request = self.next;
            let choose = ChooseFiles {
                request,
                title: b.get(3).and_then(Value::as_str).unwrap_or("").to_string(),
                save: save && !many,
                multiple: option(opts, "multiple").and_then(Value::as_bool).unwrap_or(false),
                directory: many || option(opts, "directory").and_then(Value::as_bool).unwrap_or(false),
                folder: byte_path(option(opts, "current_folder")).or_else(|| file.as_ref().and_then(|f| f.parent().map(|p| p.to_path_buf()))),
                name: option(opts, "current_name").and_then(Value::as_str).map(str::to_string).or_else(|| file.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned())).unwrap_or_default(),
                filters: parsed,
                current,
                accept: option(opts, "accept_label").and_then(Value::as_str).unwrap_or("").replace('_', ""),
            };
            let handle = path(b.first());
            let dir = choose.folder.clone().unwrap_or_else(super::home);
            let title = (!choose.title.is_empty()).then(|| choose.title.clone());
            c.request(Request::Choose(dir, Box::new(super::Chooser::from_portal(&choose)), title));
            self.pending.insert(request, Pending { call: m, handle, filters: raw, names });
        } else if m.is_call(REQUEST, "Close") {
            let p = m.path.clone().unwrap_or_default();
            if let Some(request) = self.pending.iter().find(|(_, v)| v.handle == p).map(|(k, _)| *k) {
                c.cancel_chooser(s, request);
                self.finish(request, CANCELLED, Vec::new());
            }
            send(&mut self.bus, m.reply(Vec::new()));
        } else {
            fallback(&mut self.bus, &m, &format!("{INTROSPECTION_HEAD}\n{CHOOSER_INTROSPECTION}"));
        }
    }

    fn finish(&mut self, request: u32, response: u32, results: Vec<(&str, Value)>) {
        let Some(p) = self.pending.remove(&request) else { return };
        send(&mut self.bus, p.call.reply(vec![Value::U32(response), dict(results)]));
    }

    /// The file chooser closed: the files picked, or None.
    fn chosen(&mut self, request: u32, paths: Option<Vec<PathBuf>>, filter: Option<usize>) {
        let Some(p) = self.pending.get(&request) else { return };
        let Some(mut paths) = paths else { return self.finish(request, CANCELLED, Vec::new()) };
        if let (Some(names), Some(dir)) = (&p.names, paths.first().cloned()) {
            paths = names.iter().map(|n| dir.join(n)).collect();
        }
        let uris = Value::Array("s".into(), paths.iter().map(|p| Value::Str(files::uri::to_uri(p))).collect());
        let mut results = vec![("uris", uris)];
        if let Some(f) = filter.and_then(|k| p.filters.get(k)).cloned() {
            results.push(("current_filter", f));
        }
        self.finish(request, SUCCESS, results);
    }
}

impl Service<Files> for Chooser {
    fn fd(&self) -> RawFd {
        self.bus.raw_fd()
    }

    fn queued(&self) -> bool {
        self.bus.pending()
    }

    fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    fn dispatch(&mut self, c: &mut Client<Files>, s: &mut State) -> Result<(), dbus::Error> {
        self.bus.read()?;
        while let Some(m) = self.bus.pop() {
            self.call(c, s, m);
        }
        Ok(())
    }

    fn after(&mut self, c: &mut Client<Files>) {
        for (request, paths, filter) in std::mem::take(&mut c.app.chosen) {
            self.chosen(request, paths, filter);
        }
    }
}
