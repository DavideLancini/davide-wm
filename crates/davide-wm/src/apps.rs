//! The apps that run inside the compositor: the file manager and the file
//! chooser, one in-process Wayland client of our own server (as the
//! terminal is). They have no pixel buffers: a window is a surface with
//! `Content::App`, and `State::draw_tree` asks `Apps::draw` for it, which
//! has the app draw itself with the GPU straight into the frame.
//!
//! The app's descriptors (its connection, its worker's, its timer, the bus
//! names it serves) are watched by the compositor's own loop. A panic in the
//! app drops it and its windows; it starts again at the next request.

use std::io;
use std::os::fd::{OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use apps::client::{Client, Host, Service};
use apps::files::service::{show, Chooser, Manager};
use apps::files::Files;
use render::Renderer;

use crate::server::{ClientId, SKey, State};

pub struct Apps {
    pub files: Host<Files>,
    /// Our id as a client of the server.
    pub client: ClientId,
    /// An app panicked while drawing: to be dropped by the main loop.
    pub poisoned: std::cell::Cell<bool>,
}

impl Apps {
    /// Connects the apps' client to the server and takes the bus names.
    pub fn start(s: &mut State) -> io::Result<Apps> {
        Apps::start_with(s, true)
    }

    /// `Apps::start`, with or without the bus names (tests go without).
    pub fn start_with(s: &mut State, bus: bool) -> io::Result<Apps> {
        let (ours, theirs) = UnixStream::pair()?;
        ours.set_nonblocking(true)?;
        theirs.set_nonblocking(true)?;
        let client = s.add_client(OwnedFd::from(theirs));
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
        let files = Host::new(Client::with_stream(ours, Files::default())?, services, true)?;
        Ok(Apps { files, client, poisoned: std::cell::Cell::new(false) })
    }

    /// Windows on these folders (a file shows in its folder, selected).
    pub fn show(&mut self, paths: Vec<PathBuf>) {
        for r in show(paths, false) {
            self.files.client.request(r);
        }
    }

    /// The descriptors to watch: the connection, the worker, the timer, the bus names.
    pub fn fds(&self) -> Vec<RawFd> {
        self.files.fds()
    }

    /// What is ready among `fd`, and what changed on screen: the windows to
    /// show, their sizes taken by the server.
    pub fn ready(&mut self, s: &mut State, fd: Option<RawFd>) -> io::Result<()> {
        self.files.ready(&|f| Some(f) == fd)?;
        self.pump(s);
        Ok(())
    }

    /// The jobs, the bus, the windows to show.
    pub fn pump(&mut self, s: &mut State) {
        let changed = self.files.pump();
        for (surface, (w, h)) in self.files.shown.drain(..) {
            let key = SKey { client: self.client, id: surface };
            s.set_app_content(key, w, h);
            s.damage_surface(key);
        }
        if changed {
            s.needs_redraw = true;
        }
    }

    pub fn draw(&self, r: &mut Renderer, shapes: &mut ui::Shapes, surface: u32, x: i32, y: i32, focused: bool) {
        let drawn = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.files.draw(r, shapes, surface, x, y, focused)));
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
            s.dispatch_client(apps.client);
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
        let find = |s: &State| s.surfaces.iter().find(|(k, sf)| Some(k.client) == s.apps.as_ref().map(|a| a.client) && matches!(sf.content, Content::App)).map(|(k, sf)| (*k, sf.size));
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
