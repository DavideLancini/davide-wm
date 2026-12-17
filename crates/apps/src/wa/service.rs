//! wa's place on the session bus: the notifications for new messages, whose
//! click opens the window on that chat, and `Open`.

use std::collections::HashMap;
use std::os::fd::RawFd;

use dbus::{Bus, Message, Value};

use super::{Notice, Open, Want, Wa};
use crate::bus::{dict, fallback, option, paths, send, strings, INTROSPECTION_HEAD};
use crate::client::{Client, Service, State};

pub const NAME: &str = "net.lancini.DavideWa";
const PATH: &str = "/net/lancini/DavideWa";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const FILECHOOSER: &str = "org.freedesktop.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.portal.Request";

const INTROSPECTION: &str = r#"<node>
 <interface name="net.lancini.DavideWa">
  <method name="Open"/>
 </interface>
</node>"#;

pub struct WaBus {
    bus: Bus,
    /// Notifications shown: key, the server's id.
    shown: HashMap<u64, u32>,
    /// Notify calls waiting for their id: serial, key.
    sent: HashMap<u32, u64>,
    /// The file chooser, asked for and open.
    pick: Option<Pick>,
}

/// Where the file chooser is: the call waiting for its request, then the
/// request, and what for.
enum Pick {
    Asked(u32, Want),
    Open(String, Want),
}

/// What a message did to the file chooser.
enum Chosen {
    No,
    Handled,
    Files(Vec<std::path::PathBuf>),
    Saved { id: String, to: Option<std::path::PathBuf> },
}

impl WaBus {
    /// Takes our name; if another instance has it, asks that one for its
    /// window and gives None.
    pub fn start() -> Result<Option<WaBus>, dbus::Error> {
        let mut bus = Bus::session()?;
        if !bus.request_name(NAME, 4)? {
            bus.call(Message::call(NAME, PATH, NAME, "Open", Vec::new()), std::time::Duration::from_secs(5))?;
            return Ok(None);
        }
        if let Err(e) = bus.add_match(&format!("type='signal',interface='{NOTIFICATIONS}'")) {
            log!("wa notifications: {e}");
        }
        Ok(Some(WaBus { bus, shown: HashMap::new(), sent: HashMap::new(), pick: None }))
    }

    fn notify(&mut self, key: u64, app: &str, entry: &str, title: &str, body: &str) {
        let replaces = self.shown.get(&key).copied().unwrap_or(0);
        let actions = Value::Array("s".into(), vec![Value::Str("default".into()), Value::Str("Apri".into())]);
        let call = Message::call(
            NOTIFICATIONS,
            NOTIFICATIONS_PATH,
            NOTIFICATIONS,
            "Notify",
            vec![Value::Str(app.into()), Value::U32(replaces), Value::Str(String::new()), Value::Str(title.into()), Value::Str(body.into()), actions, dict(vec![("desktop-entry", Value::Str(entry.into()))]), Value::I32(-1)],
        );
        let serial = self.bus.send(&call);
        let _ = self.bus.flush();
        self.sent.insert(serial, key);
    }

    fn withdraw(&mut self, key: u64) {
        if let Some(id) = self.shown.remove(&key) {
            send(&mut self.bus, Message::call(NOTIFICATIONS, NOTIFICATIONS_PATH, NOTIFICATIONS, "CloseNotification", vec![Value::U32(id)]));
        }
    }

    /// Asks the session's file chooser (davide-wm's portal): for files to
    /// send, or for where to save one.
    fn pick_files(&mut self, c: &mut Client<Wa>, want: Want) {
        if self.pick.is_some() {
            return;
        }
        let (member, title, options) = match &want {
            Want::Send => ("OpenFile", "Invia file", vec![("multiple", Value::Bool(true))]),
            Want::Save { name, .. } => ("SaveFile", "Salva il file", vec![("current_name", Value::Str(name.clone()))]),
        };
        let call = Message::call(PORTAL, PORTAL_PATH, FILECHOOSER, member, vec![Value::Str(String::new()), Value::Str(title.into()), dict(options)]);
        let serial = self.bus.send(&call);
        let _ = self.bus.flush();
        c.app.say(if matches!(want, Want::Send) { "scegli i file da inviare…" } else { "scegli dove salvare il file…" });
        self.pick = Some(Pick::Asked(serial, want));
    }

    /// The chooser's answers: its request, then its response.
    fn chooser(&mut self, c: &mut Client<Wa>, m: &Message) -> Chosen {
        match (&self.pick, m.reply_serial) {
            (Some(Pick::Asked(serial, want)), Some(r)) if *serial == r => {
                self.pick = match m.body.first() {
                    Some(Value::Path(p)) if m.kind == dbus::METHOD_RETURN => Some(Pick::Open(p.clone(), want.clone())),
                    _ => {
                        c.app.say("il selettore di file non risponde");
                        None
                    }
                };
                return Chosen::Handled;
            }
            (Some(Pick::Open(handle, want)), _) if m.is_signal(REQUEST, "Response") && m.path.as_deref() == Some(handle.as_str()) => {
                let chosen = m.body.first().and_then(Value::as_u32) == Some(0);
                let files = if chosen { paths(&strings(option(m.body.get(1), "uris"))) } else { Vec::new() };
                let out = match want {
                    Want::Send => Chosen::Files(files),
                    Want::Save { id, .. } => Chosen::Saved { id: id.clone(), to: files.into_iter().next() },
                };
                self.pick = None;
                c.app.say("");
                return out;
            }
            _ => {}
        }
        Chosen::No
    }

    fn message(&mut self, c: &mut Client<Wa>, s: &mut State, m: Message) {
        match self.chooser(c, &m) {
            Chosen::No => {}
            Chosen::Handled => return,
            Chosen::Files(files) => return c.wa_attached(s, files),
            Chosen::Saved { id, to } => return if let Some(to) = to { c.wa_saved(s, &id, to) },
        }
        let id = m.body.first().and_then(Value::as_u32);
        let key = self.shown.iter().find(|(_, v)| Some(**v) == id).map(|(k, _)| *k);
        if m.is_call(NAME, "Open") {
            c.request(Open { window: true });
            send(&mut self.bus, m.reply(Vec::new()));
        } else if let Some(serial) = m.reply_serial {
            if let (Some(key), Some(id)) = (self.sent.remove(&serial), id.filter(|_| m.kind == dbus::METHOD_RETURN)) {
                self.shown.insert(key, id);
            }
        } else if m.is_signal(NOTIFICATIONS, "ActionInvoked") {
            if let Some(key) = key {
                c.wa_notice(s, key);
            }
        } else if m.is_signal(NOTIFICATIONS, "NotificationClosed") {
            if let Some(key) = key {
                self.shown.remove(&key);
            }
        } else {
            fallback(&mut self.bus, &m, &format!("{INTROSPECTION_HEAD}\n{INTROSPECTION}"));
        }
    }
}

impl Service<Wa> for WaBus {
    fn fd(&self) -> RawFd {
        self.bus.raw_fd()
    }

    fn queued(&self) -> bool {
        self.bus.pending()
    }

    fn dispatch(&mut self, c: &mut Client<Wa>, s: &mut State) -> Result<(), dbus::Error> {
        self.bus.read()?;
        while let Some(m) = self.bus.pop() {
            self.message(c, s, m);
        }
        Ok(())
    }

    fn after(&mut self, c: &mut Client<Wa>) {
        if let Some(want) = c.app.take_chooser() {
            self.pick_files(c, want);
        }
        for n in c.app.take_notices() {
            match n {
                Notice::Show { key, title, body } => self.notify(key, super::APP_NAME, super::APP_ID, &title, &body),
                Notice::Withdraw(key) => self.withdraw(key),
            }
        }
    }
}
