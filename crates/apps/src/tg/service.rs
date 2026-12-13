//! tg's session bus service: its name keeps a single instance (a second
//! `davide-tg` asks the first for its window and exits), and the desktop
//! notifications of the messages that arrive, with their clicks.

use std::collections::HashMap;
use std::os::fd::RawFd;
use std::time::Duration;

use dbus::{Bus, Message, Value};

use super::{Notice, Open, Tg};
use crate::bus::{dict, fallback, option, paths, send, strings, INTROSPECTION_HEAD};
use crate::client::{Client, Service, State};

pub const NAME: &str = "net.lancini.DavideTg";
const PATH: &str = "/net/lancini/DavideTg";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const FILECHOOSER: &str = "org.freedesktop.portal.FileChooser";
const REQUEST: &str = "org.freedesktop.portal.Request";

const INTROSPECTION: &str = r#"<node>
 <interface name="net.lancini.DavideTg">
  <method name="Open"/>
 </interface>
</node>"#;

pub struct TgBus {
    bus: Bus,
    /// Notifications shown: key, the server's id.
    shown: HashMap<u64, u32>,
    /// Notify calls waiting for their id: serial, key.
    sent: HashMap<u32, u64>,
    /// The file chooser, asked for and open.
    pick: Option<Pick>,
}

/// What a message did to the file chooser.
#[derive(Debug, PartialEq)]
enum Chosen {
    /// Nothing: not about the chooser.
    No,
    /// Part of its dialogue.
    Handled,
    /// The files picked, if any.
    Files(Vec<std::path::PathBuf>),
}

/// Where the file chooser is: the call waiting for its request, then the request.
enum Pick {
    Asked(u32),
    Open(String),
}

impl TgBus {
    /// Takes our name; if another instance has it, asks that one for its
    /// window and gives None.
    pub fn start() -> Result<Option<TgBus>, dbus::Error> {
        let mut bus = Bus::session()?;
        if !bus.request_name(NAME, 4)? {
            bus.call(Message::call(NAME, PATH, NAME, "Open", Vec::new()), Duration::from_secs(5))?;
            return Ok(None);
        }
        if let Err(e) = bus.add_match(&format!("type='signal',interface='{NOTIFICATIONS}'")) {
            log!("notifications: {e}");
        }
        Ok(Some(TgBus { bus, shown: HashMap::new(), sent: HashMap::new(), pick: None }))
    }

    /// Shows a notification for `key`, replacing the one before.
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

    /// Takes back `key`'s notification.
    fn withdraw(&mut self, key: u64) {
        if let Some(id) = self.shown.remove(&key) {
            send(&mut self.bus, Message::call(NOTIFICATIONS, NOTIFICATIONS_PATH, NOTIFICATIONS, "CloseNotification", vec![Value::U32(id)]));
        }
    }

    /// Asks the session's file chooser (davide-wm's portal) for files to send.
    fn pick_files(&mut self, c: &mut Client<Tg>) {
        if self.pick.is_some() {
            return;
        }
        let options = dict(vec![("multiple", Value::Bool(true)), ("handle_token", Value::Str("tgattach".into()))]);
        let call = Message::call(PORTAL, PORTAL_PATH, FILECHOOSER, "OpenFile", vec![Value::Str(String::new()), Value::Str("Invia file".into()), options]);
        let serial = self.bus.send(&call);
        let _ = self.bus.flush();
        self.pick = Some(Pick::Asked(serial));
        c.app.chats.note = Some("scegli i file da inviare…".into());
    }

    /// The chooser's answers: its request, then its response.
    fn chooser(&mut self, c: &mut Client<Tg>, m: &Message) -> Chosen {
        match (&self.pick, m.reply_serial) {
            (Some(Pick::Asked(serial)), Some(r)) if *serial == r => {
                self.pick = match m.body.first() {
                    Some(Value::Path(p)) if m.kind == dbus::METHOD_RETURN => Some(Pick::Open(p.clone())),
                    _ => {
                        c.app.chats.note = Some("il selettore di file non risponde".into());
                        None
                    }
                };
                return Chosen::Handled;
            }
            (Some(Pick::Open(handle)), _) if m.is_signal(REQUEST, "Response") && m.path.as_deref() == Some(handle.as_str()) => {
                let chosen = m.body.first().and_then(Value::as_u32) == Some(0);
                let uris = strings(option(m.body.get(1), "uris"));
                self.pick = None;
                c.app.chats.note = None;
                return Chosen::Files(if chosen { paths(&uris) } else { Vec::new() });
            }
            _ => {}
        }
        Chosen::No
    }

    fn message(&mut self, c: &mut Client<Tg>, s: &mut State, m: Message) {
        match self.chooser(c, &m) {
            Chosen::No => {}
            Chosen::Handled => return,
            Chosen::Files(files) => return c.tg_attached(s, files),
        }
        let id = m.body.first().and_then(Value::as_u32);
        let key = self.shown.iter().find(|(_, v)| Some(**v) == id).map(|(k, _)| *k);
        if m.is_call(NAME, "Open") {
            c.request(Open);
            send(&mut self.bus, m.reply(Vec::new()));
        } else if let Some(serial) = m.reply_serial {
            if let (Some(key), Some(id)) = (self.sent.remove(&serial), id.filter(|_| m.kind == dbus::METHOD_RETURN)) {
                self.shown.insert(key, id);
            }
        } else if m.is_signal(NOTIFICATIONS, "ActionInvoked") {
            if let Some(key) = key {
                c.tg_notice(s, key);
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

impl Service<Tg> for TgBus {
    fn fd(&self) -> RawFd {
        self.bus.raw_fd()
    }

    fn queued(&self) -> bool {
        self.bus.pending()
    }

    fn dispatch(&mut self, c: &mut Client<Tg>, s: &mut State) -> Result<(), dbus::Error> {
        self.bus.read()?;
        while let Some(m) = self.bus.pop() {
            self.message(c, s, m);
        }
        Ok(())
    }

    fn after(&mut self, c: &mut Client<Tg>) {
        if c.app.take_attach() {
            self.pick_files(c);
        }
        for n in c.app.take_notices() {
            match n {
                Notice::Show { key, app, entry, title, body } => self.notify(key, app, entry, &title, &body),
                Notice::Withdraw(key) => self.withdraw(key),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// The paperclip's dialogue on a private bus with a stand-in portal:
    /// the call, the request's handle, the response with the files.
    /// Run with `cargo test -p apps portal -- --ignored`.
    #[test]
    #[ignore]
    fn file_chooser_dialogue() {
        let dir = std::env::temp_dir().join(format!("dwm-tgbus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let addr = format!("unix:path={}/bus", dir.display());
        let mut daemon = Command::new("dbus-daemon").args(["--session", "--nofork", &format!("--address={addr}")]).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(300));
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &addr);
        let mut portal = Bus::session().unwrap();
        assert!(portal.request_name(PORTAL, 4).unwrap());
        let handle = "/org/freedesktop/portal/desktop/request/1_9/tgattach";
        let stand_in = std::thread::spawn(move || loop {
            portal.read().unwrap();
            while let Some(m) = portal.pop() {
                if m.is_call(FILECHOOSER, "OpenFile") {
                    assert_eq!(m.body[1].as_str(), Some("Invia file"));
                    assert_eq!(option(m.body.get(2), "multiple").and_then(Value::as_bool), Some(true));
                    portal.send(&m.reply(vec![Value::Path(handle.into())]));
                    let mut signal = Message::signal(handle, REQUEST, "Response", vec![Value::U32(0), dict(vec![("uris", Value::Array("s".into(), vec![Value::Str("file:///tmp/a%20b.txt".into())]))])]);
                    signal.destination = m.sender.clone();
                    portal.send(&signal);
                    portal.flush().unwrap();
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        });
        let (ours, _theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut c = Client::with_stream(ours, Tg::default()).unwrap();
        let mut tg = TgBus::start().unwrap().unwrap();
        tg.pick_files(&mut c);
        let mut got = Chosen::No;
        for _ in 0..200 {
            tg.bus.read().unwrap();
            while let Some(m) = tg.bus.pop() {
                if let Chosen::Files(f) = tg.chooser(&mut c, &m) {
                    got = Chosen::Files(f);
                }
            }
            if got != Chosen::No {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        stand_in.join().unwrap();
        assert_eq!(got, Chosen::Files(vec!["/tmp/a b.txt".into()]));
        assert!(tg.pick.is_none());
        daemon.kill().unwrap();
        daemon.wait().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
