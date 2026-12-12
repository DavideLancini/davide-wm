//! tg's session bus service: its name keeps a single instance (a second
//! `davide-tg` asks the first for its window and exits), and the desktop
//! notifications of the messages that arrive, with their clicks.

use std::collections::HashMap;
use std::os::fd::RawFd;
use std::time::Duration;

use dbus::{Bus, Message, Value};

use super::{Notice, Open, Tg};
use crate::bus::{dict, fallback, send, INTROSPECTION_HEAD};
use crate::client::{Client, Service, State};

pub const NAME: &str = "net.lancini.DavideTg";
const PATH: &str = "/net/lancini/DavideTg";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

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
        Ok(Some(TgBus { bus, shown: HashMap::new(), sent: HashMap::new() }))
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

    fn message(&mut self, c: &mut Client<Tg>, s: &mut State, m: Message) {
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
        for n in c.app.take_notices() {
            match n {
                Notice::Show { key, app, entry, title, body } => self.notify(key, app, entry, &title, &body),
                Notice::Withdraw(key) => self.withdraw(key),
            }
        }
    }
}
