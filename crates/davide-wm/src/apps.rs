//! The apps that run inside the compositor: the file manager and the file
//! chooser, one in-process Wayland client of our own server (as the
//! terminal is). They have no pixel buffers: a window is a surface with
//! `Content::App`, and `State::draw_tree` asks `Apps::draw` for it, which
//! has the app draw itself with the GPU straight into the frame.
//!
//! The app's descriptors (its connection, its worker's, its timer, the bus
//! names it serves) are watched by the compositor's own loop. A panic in the
//! app drops it and its windows; it starts again at the next request.

use std::cell::Cell;
use std::io;
use std::os::fd::{OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use apps::client::{Client, Host, Program, Service};
use apps::files::service::{show, Chooser, Manager};
use apps::files::Files;
use apps::tg::service::TgBus;
use apps::tg::{Open, Tg};
use apps::contacts::{Contacts, Open as OpenContacts};
use apps::mail::{Mail, Open as OpenMail};
use apps::wa::service::WaBus;
use apps::wa::{Open as OpenWa, Wa};
use render::Renderer;

use crate::server::{ClientId, SKey, State};

/// What the compositor asks of an app, whatever it is.
trait Embedded {
    fn fds(&self) -> Vec<RawFd>;
    fn ready(&mut self, fd: Option<RawFd>) -> io::Result<()>;
    fn pump(&mut self) -> bool;
    fn take_shown(&mut self) -> Vec<(u32, (i32, i32))>;
    fn draw(&self, r: &mut Renderer, shapes: &mut ui::Shapes, surface: u32, x: i32, y: i32, focused: bool);
}

impl<A: Program> Embedded for Host<A> {
    fn fds(&self) -> Vec<RawFd> {
        Host::fds(self)
    }

    fn ready(&mut self, fd: Option<RawFd>) -> io::Result<()> {
        Host::ready(self, &|f| Some(f) == fd)
    }

    fn pump(&mut self) -> bool {
        Host::pump(self)
    }

    fn take_shown(&mut self) -> Vec<(u32, (i32, i32))> {
        std::mem::take(&mut self.shown)
    }

    fn draw(&self, r: &mut Renderer, shapes: &mut ui::Shapes, surface: u32, x: i32, y: i32, focused: bool) {
        Host::draw(self, r, shapes, surface, x, y, focused)
    }
}

/// A host and its connection's id on the server.
struct Slot<A: Program> {
    host: Host<A>,
    client: ClientId,
}

pub struct Apps {
    files: Slot<Files>,
    tg: Option<Slot<Tg>>,
    wa: Option<Slot<Wa>>,
    contacts: Option<Slot<Contacts>>,
    mail: Option<Slot<Mail>>,
    /// tg and wa after they ended, kept open until the event loop stopped watching it
    /// (its descriptors' numbers must not be reused before).
    buried: Vec<Box<dyn std::any::Any>>,
    /// An app panicked while drawing: to be dropped by the main loop.
    pub poisoned: Cell<bool>,
}

/// A connection to the server for an app, and its end for the server.
fn connect(s: &mut State) -> io::Result<(UnixStream, ClientId)> {
    let (ours, theirs) = UnixStream::pair()?;
    ours.set_nonblocking(true)?;
    theirs.set_nonblocking(true)?;
    Ok((ours, s.add_client(OwnedFd::from(theirs))))
}

impl Apps {
    /// The file manager, with the bus names it serves.
    pub fn start(s: &mut State) -> io::Result<Apps> {
        Apps::start_with(s, true)
    }

    /// `Apps::start`, with or without the bus names (tests go without).
    pub fn start_with(s: &mut State, bus: bool) -> io::Result<Apps> {
        let (ours, client) = connect(s)?;
        let mut services: Vec<Box<dyn Service<Files>>> = Vec::new();
        if bus {
            match Manager::start(&[]) {
                Ok(Some(m)) => services.push(Box::new(m)),
                Ok(None) => {}
                Err(e) => log!("file manager: no session bus ({e})"),
            }
            match Chooser::start() {
                Ok(Some(c)) => services.push(Box::new(c)),
                Ok(None) => {}
                Err(e) => log!("file chooser: no session bus ({e})"),
            }
        }
        let host = Host::new(Client::with_stream(ours, Files::default())?, services, true)?;
        let mut apps = Apps { files: Slot { host, client }, tg: None, wa: None, contacts: None, mail: None, buried: Vec::new(), poisoned: Cell::new(false) };
        if bus && apps::wa::autostart() {
            if let Err(e) = apps.open_wa(s, false) {
                log!("wa: {e}");
            }
        }
        Ok(apps)
    }

    /// Starts tg if it is not running, and asks it for its window.
    pub fn open_tg(&mut self, s: &mut State) -> io::Result<()> {
        if self.tg.is_none() {
            let (ours, client) = connect(s)?;
            let mut services: Vec<Box<dyn Service<Tg>>> = Vec::new();
            match TgBus::start() {
                Ok(Some(b)) => services.push(Box::new(b)),
                Ok(None) => {}
                Err(e) => log!("tg: no session bus ({e})"),
            }
            let host = Host::new(Client::with_stream(ours, Tg::default())?, services, true)?;
            self.tg = Some(Slot { host, client });
        }
        if let Some(t) = &mut self.tg {
            t.host.client.request(Open);
        }
        Ok(())
    }

    /// Starts wa if it is not running (its connection stays up with no
    /// window), and asks it for its window if `window`.
    pub fn open_wa(&mut self, s: &mut State, window: bool) -> io::Result<()> {
        if self.wa.is_none() {
            let (ours, client) = connect(s)?;
            let mut services: Vec<Box<dyn Service<Wa>>> = Vec::new();
            match WaBus::start() {
                Ok(Some(b)) => services.push(Box::new(b)),
                Ok(None) => {}
                Err(e) => log!("wa: no session bus ({e})"),
            }
            let host = Host::new(Client::with_stream(ours, Wa::default())?, services, true)?;
            self.wa = Some(Slot { host, client });
        }
        if let Some(w) = &mut self.wa {
            w.host.client.request(OpenWa { window });
        }
        Ok(())
    }

    /// Starts contacts if it is not running, and asks it for its window.
    pub fn open_contacts(&mut self, s: &mut State) -> io::Result<()> {
        if self.contacts.is_none() {
            let (ours, client) = connect(s)?;
            let host = Host::new(Client::with_stream(ours, Contacts::default())?, Vec::new(), true)?;
            self.contacts = Some(Slot { host, client });
        }
        if let Some(c) = &mut self.contacts {
            c.host.client.request(OpenContacts);
        }
        Ok(())
    }

    /// Starts mail if it is not running, and asks it for its window.
    pub fn open_mail(&mut self, s: &mut State, import: bool) -> io::Result<()> {
        if self.mail.is_none() {
            let (ours, client) = connect(s)?;
            let host = Host::new(Client::with_stream(ours, Mail::default())?, Vec::new(), true)?;
            self.mail = Some(Slot { host, client });
        }
        if let Some(m) = &mut self.mail {
            m.host.client.request(OpenMail { import });
        }
        Ok(())
    }

    /// Windows on these folders (a file shows in its folder, selected).
    pub fn show(&mut self, paths: Vec<PathBuf>) {
        for r in show(paths, false) {
            self.files.host.client.request(r);
        }
    }

    /// Their ids as clients of the server.
    pub fn clients(&self) -> Vec<ClientId> {
        std::iter::once(self.files.client).chain(self.tg.as_ref().map(|t| t.client)).chain(self.wa.as_ref().map(|w| w.client)).chain(self.contacts.as_ref().map(|c| c.client)).chain(self.mail.as_ref().map(|m| m.client)).collect()
    }

    fn hosts(&mut self) -> Vec<(ClientId, &mut dyn Embedded)> {
        let mut v: Vec<(ClientId, &mut dyn Embedded)> = vec![(self.files.client, &mut self.files.host)];
        if let Some(t) = &mut self.tg {
            v.push((t.client, &mut t.host));
        }
        if let Some(w) = &mut self.wa {
            v.push((w.client, &mut w.host));
        }
        if let Some(c) = &mut self.contacts {
            v.push((c.client, &mut c.host));
        }
        if let Some(m) = &mut self.mail {
            v.push((m.client, &mut m.host));
        }
        v
    }

    /// The descriptors to watch: the connections, the workers, the timers,
    /// the bus names.
    pub fn fds(&self) -> Vec<RawFd> {
        let mut fds = self.files.host.fds();
        if let Some(t) = &self.tg {
            fds.extend(t.host.fds());
        }
        if let Some(w) = &self.wa {
            fds.extend(w.host.fds());
        }
        if let Some(c) = &self.contacts {
            fds.extend(c.host.fds());
        }
        if let Some(m) = &self.mail {
            fds.extend(m.host.fds());
        }
        fds
    }

    /// What is ready on `fd`, and what changed on screen.
    pub fn ready(&mut self, s: &mut State, fd: Option<RawFd>) -> io::Result<()> {
        let mut result = Ok(());
        for (_, h) in self.hosts() {
            if fd.is_none_or(|fd| h.fds().contains(&fd)) {
                result = result.and(h.ready(fd));
            }
        }
        self.pump(s);
        result
    }

    /// The jobs, the bus, the windows to show; tg's end, once it has no
    /// window for a while.
    pub fn pump(&mut self, s: &mut State) {
        let mut redraw = false;
        for (client, h) in self.hosts() {
            redraw |= h.pump();
            for (surface, (w, h)) in h.take_shown() {
                let key = SKey { client, id: surface };
                s.set_app_content(key, w, h);
                s.damage_surface(key);
            }
        }
        if self.tg.as_mut().is_some_and(|t| t.host.expired()) {
            if let Some(t) = self.tg.take() {
                if let Some(c) = s.clients.get_mut(&t.client) {
                    c.dead = true;
                }
                self.buried.push(Box::new(t));
                redraw = true;
            }
        }
        if self.wa.as_mut().is_some_and(|w| w.host.expired()) {
            if let Some(w) = self.wa.take() {
                if let Some(c) = s.clients.get_mut(&w.client) {
                    c.dead = true;
                }
                self.buried.push(Box::new(w));
                redraw = true;
            }
        }
        if self.mail.as_mut().is_some_and(|m| m.host.expired()) {
            if let Some(m) = self.mail.take() {
                if let Some(cl) = s.clients.get_mut(&m.client) {
                    cl.dead = true;
                }
                self.buried.push(Box::new(m));
                redraw = true;
            }
        }
        if self.contacts.as_mut().is_some_and(|c| c.host.expired()) {
            if let Some(c) = self.contacts.take() {
                if let Some(cl) = s.clients.get_mut(&c.client) {
                    cl.dead = true;
                }
                self.buried.push(Box::new(c));
                redraw = true;
            }
        }
        if redraw {
            s.needs_redraw = true;
        }
    }

    /// Lets go of what ended, once the event loop stopped watching it.
    pub fn bury(&mut self) {
        self.buried.clear();
    }

    pub fn draw(&self, r: &mut Renderer, shapes: &mut ui::Shapes, key: SKey, x: i32, y: i32, focused: bool) {
        let host: &dyn Embedded = match (&self.tg, key.client) {
            (Some(t), c) if c == t.client => &t.host,
            _ if self.wa.as_ref().is_some_and(|w| w.client == key.client) => &self.wa.as_ref().unwrap().host,
            _ if self.contacts.as_ref().is_some_and(|c| c.client == key.client) => &self.contacts.as_ref().unwrap().host,
            _ if self.mail.as_ref().is_some_and(|m| m.client == key.client) => &self.mail.as_ref().unwrap().host,
            (_, c) if c == self.files.client => &self.files.host,
            _ => return,
        };
        let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| host.draw(r, shapes, key.id, x, y, focused)));
        if drawn.is_err() {
            self.poisoned.set(true);
        }
    }
}

impl State {
    /// An app's window took its size: it draws its own content.
    pub fn set_app_content(&mut self, key: SKey, w: i32, h: i32) {
        if let Some(sf) = self.surfaces.get_mut(&key) {
            sf.size = (w, h);
            sf.content = crate::server::Content::App;
            sf.opaque = true;
            sf.damage = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::Keyboard;
    use crate::server::{Content, Output};

    /// Runs the server and the apps against each other for a while.
    fn settle(s: &mut State, rounds: usize) {
        for _ in 0..rounds {
            let mut apps = s.apps.take().expect("apps");
            apps.pump(s);
            for id in apps.clients() {
                s.dispatch_client(id);
            }
            s.flush_clients();
            for fd in apps.fds() {
                apps.ready(s, Some(fd)).expect("apps");
            }
            s.apps = Some(apps);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn shot(r: &mut Renderer, s: &State, key: SKey, w: i32, h: i32) -> Vec<u8> {
        let target = r.create_target(w, h, 0).expect("target");
        r.begin(&target, [0.0, 0.0, 0.0, 1.0]);
        s.draw_tree(r, key, (0, 0));
        r.finish();
        let px = r.read_target(&target);
        r.destroy_target(target);
        px
    }

    /// A file manager window opens in a compositor of its own, takes the
    /// size the layout gives it and is drawn by the GPU (skipped without a
    /// render node).
    #[test]
    fn the_file_manager_shows_in_the_compositor() {
        let Ok(mut r) = Renderer::new("/dev/dri/renderD128") else { return eprintln!("apps: no render node, skipped") };
        let dir = std::env::temp_dir().join(format!("davide-wm-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for name in ["alpha.txt", "beta.rs", "gamma.png"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let keyboard = Keyboard::new("us").expect("keyboard");
        let mut s = State::new(keyboard, Output { name: "test".into(), width: 1000, height: 700 }, r.dmabuf_formats());
        s.bar.visible = false;
        let mut apps = Apps::start_with(&mut s, false).expect("apps");
        apps.show(vec![dir.clone()]);
        s.apps = Some(apps);
        let find = |s: &State| s.surfaces.iter().find(|(k, sf)| s.apps.as_ref().is_some_and(|a| a.clients().contains(&k.client)) && matches!(sf.content, Content::App)).map(|(k, sf)| (*k, sf.size));
        let mut shown = None;
        for _ in 0..300 {
            settle(&mut s, 1);
            shown = find(&s);
            if shown.is_some() {
                break;
            }
        }
        let (key, (w, h)) = shown.expect("a window with the app's content");
        assert!(w > 100 && h > 100, "the window has a size: {w}x{h}");
        // The folder's listing comes from the worker a moment later.
        settle(&mut s, 150);
        let before = shot(&mut r, &s, key, w, h);
        let colours: std::collections::HashSet<[u8; 3]> = before.chunks(4).map(|p| [p[0], p[1], p[2]]).collect();
        assert!(colours.len() > 3, "something was drawn: {} colours", colours.len());
        if let Some(out) = std::env::var_os("DAVIDE_APPS_SNAPSHOTS") {
            let rgba: Vec<u8> = before.chunks(4).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
            let _ = std::fs::create_dir_all(&out);
            let _ = std::fs::write(std::path::Path::new(&out).join("files-in-the-compositor.png"), crate::png::encode(w as u32, h as u32, &rgba));
        }

        // The window has the keyboard: Down moves the cursor to the next row.
        assert_eq!(s.focus, Some(key), "the new window is focused");
        for pressed in [true, false] {
            crate::server::seat::key(&mut s, 108, pressed, false);
            settle(&mut s, 20);
        }
        let after = shot(&mut r, &s, key, w, h);
        let row = |px: &[u8], y: i32| px[((y * w + 600) * 4) as usize..][..3].to_vec();
        assert_ne!(row(&before, 115), row(&after, 115), "the first row lost its highlight");
        assert_ne!(row(&before, 155), row(&after, 155), "the second row got it");
        std::fs::remove_dir_all(&dir).ok();
    }
}
