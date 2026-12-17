//! wa's place on the session bus: the notifications for new messages, whose
//! click opens the window on that chat, and `Open`.

use std::collections::HashMap;
use std::os::fd::RawFd;

use dbus::{Bus, Message, Value};

use super::{Notice, Open, Wa};
use crate::bus::{dict, fallback, send, INTROSPECTION_HEAD};
use crate::client::{Client, Service, State};

pub const NAME: &str = "net.lancini.DavideWa";
const PATH: &str = "/net/lancini/DavideWa";
const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";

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
        Ok(Some(WaBus { bus, shown: HashMap::new(), sent: HashMap::new() }))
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

    fn message(&mut self, c: &mut Client<Wa>, s: &mut State, m: Message) {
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
        for n in c.app.take_notices() {
            match n {
                Notice::Show { key, title, body } => self.notify(key, super::APP_NAME, super::APP_ID, &title, &body),
                Notice::Withdraw(key) => self.withdraw(key),
            }
        }
    }
}
