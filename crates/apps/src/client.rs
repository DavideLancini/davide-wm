//! The Wayland client: one connection for the windows of an app, with the
//! seat (pointer, keyboard, clipboard, drag and drop) and the windows'
//! shared-memory buffers. The app is a `Program`: events for its windows go
//! to it; `Host` is what drives both.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use wire::*;

use crate::canvas::Canvas;
use crate::glyphs::Glyphs;
use crate::keyboard::Keyboard;
use crate::worker::Worker;

/// Pixel format of our buffers: no alpha, the windows are opaque.
const XRGB8888: u32 = 1;

/// Data being read from the clipboard or a drop, and what it is for.
pub struct Paste {
    pub fd: OwnedFd,
    pub surface: u32,
    pub data: Vec<u8>,
    pub kind: PasteKind,
}

pub enum PasteKind {
    /// Files from the clipboard, as this type.
    Files(String),
    /// Text from the clipboard, for a text field.
    Text,
    /// Files dropped on a window.
    Drop { dest: PathBuf, action: u32, offer: u32 },
}

/// Work for the worker's threads, with the result it gives.
pub type Job<D> = Box<dyn FnOnce() -> D + Send>;

/// An app: its windows, and what it does with their events. The handlers
/// take the whole client, which holds the app as `app`; `i` is a window's
/// index in the app.
#[allow(unused_variables)]
pub trait Program: Sized + 'static {
    /// A window someone asked for.
    type Request;
    /// What a worker's job gives back.
    type Done: Send + 'static;

    fn index(&self, surface: u32) -> Option<usize>;
    fn by_xdg(&self, xdg: u32) -> Option<usize>;
    fn by_toplevel(&self, toplevel: u32) -> Option<usize>;
    /// A toplevel's configure: the size to take at the surface's.
    fn set_pending(&mut self, toplevel: u32, size: (i32, i32));
    fn size_of(&self, surface: u32) -> Option<(i32, i32)>;
    /// The point size of the app's text.
    fn font_points() -> f32 {
        crate::glyphs::POINTS
    }
    /// Windows open or work running: the process must stay.
    fn busy(&self) -> bool;

    fn request(c: &mut Client<Self>, r: Self::Request);
    fn configure(c: &mut Client<Self>, s: &mut State, i: usize, serial: u32);
    fn close(c: &mut Client<Self>, s: &mut State, i: usize);
    fn key(c: &mut Client<Self>, s: &mut State, i: usize, code: u32);
    fn button(c: &mut Client<Self>, s: &mut State, i: usize, button: u32, pressed: bool);
    fn motion(c: &mut Client<Self>, s: &mut State, i: usize);
    fn wheel(c: &mut Client<Self>, s: &mut State, i: usize, steps: i32);
    /// The wheel as the pointer reports it, for apps that scroll smoothly
    /// (`chatui::Scroller`). `dy` is positive for scrolling down. With
    /// `precise` (a touchpad, or any source that is not a wheel) it is in
    /// pixels, to follow one to one; else it is in wheel notches (a high
    /// resolution wheel sends fractions of one). Return true when it was
    /// used; false (the default) leaves it to `wheel`, in whole steps.
    fn wheel_px(c: &mut Client<Self>, s: &mut State, i: usize, dy: f64, precise: bool) -> bool {
        false
    }
    fn pointer_left(c: &mut Client<Self>);
    fn draw(c: &Client<Self>, canvas: &mut Canvas, surface: u32, focused: bool);
    /// Window `i` got or lost the keyboard.
    fn active(c: &mut Client<Self>, i: usize, active: bool) {}

    /// What window `i` needs to come back as it is after a live upgrade of
    /// the compositor; `None`: it does not come back.
    fn snapshot(&self, window: usize) -> Option<String> {
        None
    }
    /// Opens a window as `snapshot` described it.
    fn restore(c: &mut Client<Self>, state: &str) {}
    /// Work an upgrade must not cut off (it waits until it is done).
    fn working(&self) -> bool {
        false
    }

    /// Jobs for the worker.
    fn jobs(c: &mut Client<Self>) -> Vec<Job<Self::Done>> {
        Vec::new()
    }
    fn done(c: &mut Client<Self>, s: &mut State, done: Self::Done) {}
    /// How often `tick` wants to run, while it does.
    fn tick_every(&self) -> Option<Duration> {
        None
    }
    fn tick(c: &mut Client<Self>, s: &mut State) {}
    /// More descriptors to wait on, and what to do when one is readable.
    fn fds(&self) -> Vec<RawFd> {
        Vec::new()
    }
    fn fd_ready(c: &mut Client<Self>, s: &mut State, fd: RawFd) {}

    /// A paste or drop read to its end.
    fn pasted(c: &mut Client<Self>, s: &mut State, surface: u32, kind: PasteKind, data: &[u8]) {}
    /// A data source of ours (not the text clipboard's): asked for its
    /// data, told the action chosen, replaced or done.
    fn source_send(c: &mut Client<Self>, source: u32, mime: &str, fd: OwnedFd) {}
    fn source_action(c: &mut Client<Self>, source: u32, action: u32) {}
    fn source_done(c: &mut Client<Self>, s: &mut State, source: u32, op: u16) {}
    /// A drag over our windows.
    fn drag_enter(c: &mut Client<Self>, s: &mut State, serial: u32, surface: u32, pos: (f64, f64), offer: u32) {}
    fn drag_motion(c: &mut Client<Self>, s: &mut State, pos: (f64, f64)) {}
    fn drag_leave(c: &mut Client<Self>, s: &mut State) {}
    fn drag_drop(c: &mut Client<Self>, s: &mut State) {}
}

/// The session bus side of an app: what the event loop needs of it.
#[allow(unused_variables)]
pub trait Service<A: Program> {
    fn fd(&self) -> RawFd;
    /// Messages already read, to dispatch without waiting.
    fn queued(&self) -> bool;
    /// Calls waiting for an answer: the process must stay.
    fn waiting(&self) -> bool {
        false
    }
    fn dispatch(&mut self, c: &mut Client<A>, s: &mut State) -> Result<(), dbus::Error>;
    /// After each pass: what the app has for the bus.
    fn after(&mut self, c: &mut Client<A>) {}
}

/// The pointer: window, position, buttons, last click (for double clicks).
#[derive(Default)]
pub struct Mouse {
    pub surface: u32,
    pub pos: (f64, f64),
    pub clicks: (u32, Option<Instant>),
    pub buttons: u32,
    /// Scrolling not yet worth a whole step.
    wheel: f64,
    /// Where the scroll events in this frame come from (`wl_pointer`'s
    /// axis_source), when the compositor says.
    pub axis_source: Option<u32>,
}

/// Input state the window code reads, and the windows to draw again.
#[derive(Default)]
pub struct State {
    pub keyboard: Option<Keyboard>,
    /// The window with keyboard focus.
    pub focus: Option<u32>,
    pub dirty: HashSet<u32>,
}

impl State {
    /// Shift, Ctrl and Alt held, as `keyboard::mods` bits.
    pub fn mods(&self) -> u32 {
        self.keyboard.as_ref().map_or(0, Keyboard::bind_mods)
    }
}

/// A window's buffer: its own pool over a memfd mapping.
struct Buffer {
    id: u32,
    pool: u32,
    map: *mut u32,
    len: usize,
    size: (i32, i32),
    busy: bool,
}

pub struct Client<A: Program> {
    conn: Connection,
    objects: HashMap<u32, &'static Interface>,
    next_id: u32,
    pub(crate) compositor: u32,
    pub(crate) wm_base: u32,
    pub(crate) shm: u32,
    seat: u32,
    pointer: u32,
    keyboard: u32,
    pub(crate) data_device: u32,
    pub(crate) data_manager: u32,
    /// Offers of the data device: id and types.
    pub(crate) offers: HashMap<u32, Vec<String>>,
    pub(crate) clipboard: Option<u32>,
    pub app: A,
    /// Windows asked for before the globals were bound.
    pub(crate) queued: Vec<A::Request>,
    /// Windows to bring back (`Program::restore`) before the globals were bound.
    restores: Vec<String>,
    pub(crate) mouse: Mouse,
    pub(crate) pastes: Vec<Paste>,
    /// Key repeat: key code, next time; rate (per second) and delay (ms).
    pub(crate) repeat: Option<(u32, Instant)>,
    repeat_info: (i32, i32),
    pub timer: OwnedFd,
    pub(crate) glyphs: RefCell<Option<Glyphs>>,
    buffers: HashMap<u32, Vec<Buffer>>,
    /// Text we put on the clipboard: its source and the text.
    pub(crate) text_clip: Option<(u32, String)>,
    /// A picture we put on the clipboard: its source and bytes.
    blob_clip: Option<(u32, Vec<u8>)>,
    /// Text and, for the same copy, a list of file URIs (`text/uri-list`).
    uri_clip: Option<(u32, String, Vec<u8>)>,
    /// Serial of the last input event, for the clipboard and drags.
    pub(crate) serial: u32,
}

impl<A: Program> Client<A> {
    /// A client of the compositor at the other end of `stream`.
    pub fn with_stream(stream: UnixStream, app: A) -> io::Result<Client<A>> {
        stream.set_nonblocking(true)?;
        let timer = unsafe { libc::timerfd_create(libc::CLOCK_MONOTONIC, libc::TFD_NONBLOCK | libc::TFD_CLOEXEC) };
        if timer < 0 {
            return Err(io::Error::last_os_error());
        }
        let mut objects = HashMap::new();
        objects.insert(1, &wl_display::INTERFACE);
        let mut a = Client {
            conn: Connection::new(OwnedFd::from(stream)),
            objects,
            next_id: 2,
            compositor: 0,
            wm_base: 0,
            shm: 0,
            seat: 0,
            pointer: 0,
            keyboard: 0,
            data_device: 0,
            data_manager: 0,
            offers: HashMap::new(),
            clipboard: None,
            app,
            queued: Vec::new(),
            restores: Vec::new(),
            mouse: Mouse::default(),
            pastes: Vec::new(),
            repeat: None,
            repeat_info: (25, 600),
            timer: unsafe { OwnedFd::from_raw_fd(timer) },
            glyphs: RefCell::new(None),
            buffers: HashMap::new(),
            text_clip: None,
            blob_clip: None,
            uri_clip: None,
            serial: 0,
        };
        let registry = a.new_id(&wl_registry::INTERFACE);
        a.send(Msg::new(1, wl_display::req::GET_REGISTRY).obj(registry));
        a.flush();
        Ok(a)
    }

    pub(crate) fn new_id(&mut self, iface: &'static Interface) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.objects.insert(id, iface);
        id
    }

    pub(crate) fn send(&mut self, m: Msg) {
        self.conn.send(m);
    }

    pub fn flush(&mut self) {
        let _ = self.conn.flush();
    }

    pub fn fd(&self) -> RawFd {
        self.conn.raw_fd()
    }

    pub fn paste_fds(&self) -> Vec<RawFd> {
        self.pastes.iter().map(|p| p.fd.as_raw_fd()).collect()
    }

    pub(crate) fn cell(&self) -> (i32, i32) {
        let mut g = self.glyphs.borrow_mut();
        if g.is_none() {
            *g = Glyphs::sized(A::font_points());
        }
        g.as_ref().map_or((10, 20), |g| g.cell)
    }

    /// Reads and handles the compositor's events.
    pub fn dispatch(&mut self, s: &mut State) -> io::Result<()> {
        loop {
            match self.conn.fill() {
                Ok(0) => return Err(io::Error::other("the compositor closed the connection")),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        while let Some(h) = self.conn.peek() {
            let Some(iface) = self.objects.get(&h.object).copied() else {
                self.conn.skip(&h);
                continue;
            };
            let Some(desc) = iface.events.get(h.opcode as usize) else {
                self.conn.skip(&h);
                continue;
            };
            let args = self.conn.decode(&h, desc).map_err(|e| io::Error::other(format!("{iface:?}: {e}")))?;
            self.event(s, h.object, iface, h.opcode, args);
        }
        self.flush();
        Ok(())
    }

    fn event(&mut self, s: &mut State, id: u32, iface: &'static Interface, op: u16, mut args: Args) {
        match (iface.name, op) {
            ("wl_display", wl_display::evt::ERROR) => log!("protocol error on {}: {}", args.obj(0), args.str(2).unwrap_or("")),
            ("wl_display", wl_display::evt::DELETE_ID) => {
                self.objects.remove(&args.uint(0));
            }
            ("wl_registry", wl_registry::evt::GLOBAL) => self.global(id, args.uint(0), args.str(1).unwrap_or(""), args.uint(2)),
            ("xdg_wm_base", xdg_wm_base::evt::PING) => self.send(Msg::new(id, xdg_wm_base::req::PONG).uint(args.uint(0))),
            ("xdg_toplevel", xdg_toplevel::evt::CONFIGURE) => self.app.set_pending(id, (args.int(0), args.int(1))),
            ("xdg_toplevel", xdg_toplevel::evt::CLOSE) => {
                if let Some(i) = self.app.by_toplevel(id) {
                    A::close(self, s, i);
                }
            }
            ("xdg_surface", xdg_surface::evt::CONFIGURE) => {
                if let Some(i) = self.app.by_xdg(id) {
                    A::configure(self, s, i, args.uint(0));
                }
            }
            ("wl_buffer", wl_buffer::evt::RELEASE) => {
                if let Some(b) = self.buffers.values_mut().flatten().find(|b| b.id == id) {
                    b.busy = false;
                }
            }
            ("wl_keyboard", wl_keyboard::evt::KEYMAP) => {
                let size = args.uint(2) as usize;
                s.keyboard = Keyboard::from_fd(args.take_fd(1), size);
            }
            ("wl_keyboard", wl_keyboard::evt::ENTER) => {
                self.serial = args.uint(0);
                s.focus = Some(args.obj(1));
                s.dirty.insert(args.obj(1));
                if let Some(i) = self.app.index(args.obj(1)) {
                    A::active(self, i, true);
                }
            }
            ("wl_keyboard", wl_keyboard::evt::LEAVE) => {
                if let Some(f) = s.focus.take() {
                    s.dirty.insert(f);
                    if let Some(i) = self.app.index(f) {
                        A::active(self, i, false);
                    }
                }
                self.repeat = None;
            }
            ("wl_keyboard", wl_keyboard::evt::KEY) => {
                self.serial = args.uint(0);
                self.key(s, args.uint(2), args.uint(3) == wl_keyboard::key_state::PRESSED);
            }
            ("wl_keyboard", wl_keyboard::evt::MODIFIERS) => {
                if let Some(k) = &mut s.keyboard {
                    k.update(args.uint(1), args.uint(2), args.uint(3), args.uint(4));
                }
            }
            ("wl_keyboard", wl_keyboard::evt::REPEAT_INFO) => self.repeat_info = (args.int(0), args.int(1)),
            ("wl_pointer", wl_pointer::evt::ENTER) => {
                self.mouse.surface = args.obj(1);
                self.mouse.pos = (args.fixed(2), args.fixed(3));
            }
            ("wl_pointer", wl_pointer::evt::LEAVE) => {
                self.mouse.surface = 0;
                self.mouse.buttons = 0;
                A::pointer_left(self);
            }
            ("wl_pointer", wl_pointer::evt::MOTION) => {
                self.mouse.pos = (args.fixed(1), args.fixed(2));
                if let Some(i) = self.app.index(self.mouse.surface) {
                    A::motion(self, s, i);
                }
            }
            ("wl_pointer", wl_pointer::evt::BUTTON) => {
                self.serial = args.uint(0);
                let (button, pressed) = (args.uint(2), args.uint(3) == wl_pointer::button_state::PRESSED);
                let bit = 1 << button.saturating_sub(0x110).min(31);
                if pressed {
                    self.mouse.buttons |= bit;
                } else {
                    self.mouse.buttons &= !bit;
                }
                if let Some(i) = self.app.index(self.mouse.surface) {
                    A::button(self, s, i, button, pressed);
                }
            }
            ("wl_pointer", wl_pointer::evt::AXIS_SOURCE) => self.mouse.axis_source = Some(args.uint(0)),
            ("wl_pointer", wl_pointer::evt::AXIS) => {
                if args.uint(1) == wl_pointer::axis::VERTICAL_SCROLL {
                    self.wheel(s, args.fixed(2));
                }
            }
            ("wl_data_device", wl_data_device::evt::DATA_OFFER) => {
                let offer = args.obj(0);
                self.objects.insert(offer, &wl_data_offer::INTERFACE);
                self.offers.insert(offer, Vec::new());
            }
            ("wl_data_offer", wl_data_offer::evt::OFFER) => {
                if let Some(m) = self.offers.get_mut(&id) {
                    m.push(args.str(0).unwrap_or("").to_string());
                }
            }
            ("wl_data_device", wl_data_device::evt::ENTER) => {
                let (serial, surface, pos, offer) = (args.uint(0), args.obj(1), (args.fixed(2), args.fixed(3)), args.obj(4));
                A::drag_enter(self, s, serial, surface, pos, offer);
            }
            ("wl_data_device", wl_data_device::evt::MOTION) => A::drag_motion(self, s, (args.fixed(1), args.fixed(2))),
            ("wl_data_device", wl_data_device::evt::LEAVE) => A::drag_leave(self, s),
            ("wl_data_device", wl_data_device::evt::DROP) => A::drag_drop(self, s),
            ("wl_data_device", wl_data_device::evt::SELECTION) => {
                let offer = args.obj(0);
                if let Some(old) = self.clipboard.take().filter(|o| *o != offer) {
                    self.offers.remove(&old);
                    self.send(Msg::new(old, wl_data_offer::req::DESTROY));
                }
                self.clipboard = (offer != 0).then_some(offer);
            }
            ("wl_data_source", wl_data_source::evt::SEND) => {
                let mime = args.str(0).unwrap_or("").to_string();
                let fd = args.take_fd(1);
                match &self.text_clip {
                    _ if self.uri_clip.as_ref().is_some_and(|(src, ..)| *src == id) => {
                        let (_, text, uris) = self.uri_clip.clone().unwrap_or_default();
                        let data = if mime == "text/uri-list" { uris } else { text.into_bytes() };
                        std::thread::spawn(move || {
                            let mut f = std::fs::File::from(fd);
                            let _ = io::Write::write_all(&mut f, &data);
                        });
                    }
                    _ if self.blob_clip.as_ref().is_some_and(|(src, _)| *src == id) => {
                        let data = self.blob_clip.as_ref().map(|c| c.1.clone()).unwrap_or_default();
                        std::thread::spawn(move || {
                            let mut f = std::fs::File::from(fd);
                            let _ = io::Write::write_all(&mut f, &data);
                        });
                    }
                    Some((src, text)) if *src == id => {
                        let text = text.clone();
                        std::thread::spawn(move || {
                            let mut f = std::fs::File::from(fd);
                            let _ = io::Write::write_all(&mut f, text.as_bytes());
                        });
                    }
                    _ => A::source_send(self, id, &mime, fd),
                }
            }
            ("wl_data_source", wl_data_source::evt::ACTION) => A::source_action(self, id, args.uint(0)),
            ("wl_data_source", wl_data_source::evt::CANCELLED | wl_data_source::evt::DND_FINISHED) => {
                if self.uri_clip.as_ref().is_some_and(|(src, ..)| *src == id) {
                    self.uri_clip = None;
                    self.send(Msg::new(id, wl_data_source::req::DESTROY));
                } else if self.blob_clip.as_ref().is_some_and(|(src, _)| *src == id) {
                    self.blob_clip = None;
                    self.send(Msg::new(id, wl_data_source::req::DESTROY));
                } else if self.text_clip.as_ref().is_some_and(|(src, _)| *src == id) {
                    self.text_clip = None;
                    self.send(Msg::new(id, wl_data_source::req::DESTROY));
                } else {
                    A::source_done(self, s, id, op);
                }
            }
            _ => {}
        }
    }

    fn global(&mut self, registry: u32, name: u32, iface: &str, version: u32) {
        let want: Option<(&'static Interface, u32)> = match iface {
            "wl_compositor" => Some((&wl_compositor::INTERFACE, 4)),
            "xdg_wm_base" => Some((&xdg_wm_base::INTERFACE, 1)),
            "wl_shm" => Some((&wl_shm::INTERFACE, 1)),
            "wl_seat" => Some((&wl_seat::INTERFACE, 5)),
            "wl_data_device_manager" => Some((&wl_data_device_manager::INTERFACE, 3)),
            _ => None,
        };
        let Some((i, v)) = want else { return };
        let id = self.new_id(i);
        self.send(Msg::new(registry, wl_registry::req::BIND).uint(name).str(i.name).uint(v.min(version)).obj(id));
        match i.name {
            "wl_compositor" => self.compositor = id,
            "xdg_wm_base" => self.wm_base = id,
            "wl_shm" => self.shm = id,
            "wl_seat" => {
                self.seat = id;
                self.pointer = self.new_id(&wl_pointer::INTERFACE);
                self.send(Msg::new(id, wl_seat::req::GET_POINTER).obj(self.pointer));
                self.keyboard = self.new_id(&wl_keyboard::INTERFACE);
                self.send(Msg::new(id, wl_seat::req::GET_KEYBOARD).obj(self.keyboard));
            }
            _ => self.data_manager = id,
        }
        if self.data_manager != 0 && self.seat != 0 && self.data_device == 0 {
            self.data_device = self.new_id(&wl_data_device::INTERFACE);
            self.send(Msg::new(self.data_manager, wl_data_device_manager::req::GET_DATA_DEVICE).obj(self.data_device).obj(self.seat));
        }
        if self.ready() {
            for r in std::mem::take(&mut self.queued) {
                A::request(self, r);
            }
            for state in std::mem::take(&mut self.restores) {
                A::restore(self, &state);
            }
        }
    }

    /// A window for the app, once the globals are bound.
    pub fn request(&mut self, r: A::Request) {
        if !self.ready() {
            self.queued.push(r);
            return;
        }
        A::request(self, r);
        self.flush();
    }

    /// A window as `Program::snapshot` described it, once the globals are bound.
    pub fn reopen(&mut self, state: String) {
        if !self.ready() {
            self.restores.push(state);
            return;
        }
        A::restore(self, &state);
        self.flush();
    }

    /// A new toplevel window, its surface, xdg surface and toplevel, with
    /// its app id and, for a dialog, a fixed size (equal minimum and
    /// maximum: it floats). The caller sets the title and commits.
    pub(crate) fn new_toplevel(&mut self, app_id: &str, fixed: Option<(i32, i32)>) -> (u32, u32, u32) {
        let surface = self.new_id(&wl_surface::INTERFACE);
        self.send(Msg::new(self.compositor, wl_compositor::req::CREATE_SURFACE).obj(surface));
        let xdg = self.new_id(&xdg_surface::INTERFACE);
        self.send(Msg::new(self.wm_base, xdg_wm_base::req::GET_XDG_SURFACE).obj(xdg).obj(surface));
        let toplevel = self.new_id(&xdg_toplevel::INTERFACE);
        self.send(Msg::new(xdg, xdg_surface::req::GET_TOPLEVEL).obj(toplevel));
        self.send(Msg::new(toplevel, xdg_toplevel::req::SET_APP_ID).str(app_id));
        if let Some((w, h)) = fixed {
            self.send(Msg::new(toplevel, xdg_toplevel::req::SET_MIN_SIZE).int(w).int(h));
            self.send(Msg::new(toplevel, xdg_toplevel::req::SET_MAX_SIZE).int(w).int(h));
        }
        (surface, xdg, toplevel)
    }

    /// Answers a configure; the window is drawn at its new size.
    pub(crate) fn ack_configure(&mut self, s: &mut State, xdg: u32, surface: u32, serial: u32) {
        s.dirty.insert(surface);
        self.send(Msg::new(xdg, xdg_surface::req::ACK_CONFIGURE).uint(serial));
        self.send(Msg::new(surface, wl_surface::req::COMMIT));
    }

    /// Destroys a window's objects and buffers, and the input state that
    /// pointed at it.
    pub(crate) fn destroy_toplevel(&mut self, s: &mut State, (surface, xdg, toplevel): (u32, u32, u32)) {
        self.send(Msg::new(toplevel, xdg_toplevel::req::DESTROY));
        self.send(Msg::new(xdg, xdg_surface::req::DESTROY));
        self.send(Msg::new(surface, wl_surface::req::DESTROY));
        // The compositor is done with the buffers once the surface is gone.
        for b in self.buffers.remove(&surface).unwrap_or_default() {
            self.drop_buffer(b);
        }
        self.flush();
        s.dirty.remove(&surface);
        if s.focus == Some(surface) {
            s.focus = None;
            self.repeat = None;
        }
    }

    /// The globals a window needs are bound.
    pub(crate) fn ready(&self) -> bool {
        self.compositor != 0 && self.wm_base != 0 && self.shm != 0
    }

    // ---- keyboard --------------------------------------------------------

    fn key(&mut self, s: &mut State, code: u32, pressed: bool) {
        if !pressed {
            if self.repeat.is_some_and(|(c, _)| c == code) {
                self.repeat = None;
            }
            return;
        }
        let Some(k) = &s.keyboard else { return };
        let sym = k.sym(code);
        if (0xffe1..=0xffee).contains(&sym) || sym == 0xfe03 {
            return;
        }
        let repeats = k.repeats(code) && self.repeat_info.0 > 0;
        self.focused_key(s, code);
        self.repeat = repeats.then(|| (code, Instant::now() + Duration::from_millis(self.repeat_info.1.max(0) as u64)));
        self.arm();
    }

    /// Key repeat and the progress of file operations.
    pub fn timer_fired(&mut self, s: &mut State) {
        let mut buf = [0u8; 8];
        unsafe { libc::read(self.timer.as_raw_fd(), buf.as_mut_ptr().cast(), 8) };
        if self.app.tick_every().is_some() {
            A::tick(self, s);
        }
        if let Some((code, at)) = self.repeat {
            if Instant::now() >= at {
                self.focused_key(s, code);
                let every = Duration::from_millis(1000 / self.repeat_info.0.max(1) as u64);
                self.repeat = self.repeat.map(|(c, _)| (c, Instant::now() + every));
            }
        }
        self.arm();
    }

    /// A key for the window with the keyboard focus.
    fn focused_key(&mut self, s: &mut State, code: u32) {
        if let Some(i) = s.focus.and_then(|f| self.app.index(f)) {
            A::key(self, s, i, code);
        }
    }

    pub(crate) fn arm(&self) {
        let mut next: Option<Instant> = self.repeat.map(|(_, t)| t);
        if let Some(every) = self.app.tick_every() {
            let t = Instant::now() + every;
            next = Some(next.map_or(t, |n| n.min(t)));
        }
        let Some(t) = next else { return };
        let d = t.saturating_duration_since(Instant::now()).max(Duration::from_millis(1));
        let spec = libc::itimerspec {
            it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 },
            it_value: libc::timespec { tv_sec: d.as_secs() as libc::time_t, tv_nsec: d.subsec_nanos() as libc::c_long },
        };
        unsafe { libc::timerfd_settime(self.timer.as_raw_fd(), 0, &spec, std::ptr::null_mut()) };
    }

    fn wheel(&mut self, s: &mut State, value: f64) {
        let Some(i) = self.app.index(self.mouse.surface) else { return };
        // The wheel sends 15 per notch; anything else (a touchpad, a smooth
        // wheel) is in pixels.
        let precise = self.mouse.axis_source.is_some_and(|src| src != wl_pointer::axis_source::WHEEL);
        if A::wheel_px(self, s, i, if precise { value } else { value / 15.0 }, precise) {
            // The app may have started a glide that wants the timer.
            self.arm();
            return;
        }
        // 15 per wheel detent; high-resolution wheels and touchpads send
        // fractions of it, which add up.
        if self.mouse.wheel.signum() != value.signum() {
            self.mouse.wheel = 0.0;
        }
        self.mouse.wheel += value;
        let steps = (self.mouse.wheel / 15.0).trunc() as i32;
        if steps == 0 {
            return;
        }
        self.mouse.wheel -= steps as f64 * 15.0;
        A::wheel(self, s, i, steps);
    }

    // ---- clipboard -------------------------------------------------------

    /// Puts text on the clipboard.
    pub(crate) fn set_text_clipboard(&mut self, text: String) {
        if self.data_manager == 0 || self.data_device == 0 {
            return;
        }
        for old in self.blob_clip.take().map(|c| c.0).into_iter().chain(self.uri_clip.take().map(|c| c.0)) {
            self.send(Msg::new(old, wl_data_source::req::DESTROY));
        }
        let source = self.new_id(&wl_data_source::INTERFACE);
        self.send(Msg::new(self.data_manager, wl_data_device_manager::req::CREATE_DATA_SOURCE).obj(source));
        for m in ["text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"] {
            self.send(Msg::new(source, wl_data_source::req::OFFER).str(m));
        }
        self.send(Msg::new(self.data_device, wl_data_device::req::SET_SELECTION).obj(source).uint(self.serial));
        self.text_clip = Some((source, text));
        self.flush();
    }

    /// Puts `text` on the clipboard and, as a second type, `uris` as a
    /// `text/uri-list` (the files a paste into a file manager takes).
    pub(crate) fn set_files_clipboard(&mut self, text: String, uris: Vec<u8>) {
        if self.data_manager == 0 || self.data_device == 0 {
            return;
        }
        for old in self.blob_clip.take().map(|c| c.0).into_iter().chain(self.text_clip.take().map(|c| c.0)).chain(self.uri_clip.take().map(|c| c.0)) {
            self.send(Msg::new(old, wl_data_source::req::DESTROY));
        }
        let source = self.new_id(&wl_data_source::INTERFACE);
        self.send(Msg::new(self.data_manager, wl_data_device_manager::req::CREATE_DATA_SOURCE).obj(source));
        for m in ["text/uri-list", "text/plain;charset=utf-8", "text/plain", "UTF8_STRING", "STRING", "TEXT"] {
            self.send(Msg::new(source, wl_data_source::req::OFFER).str(m));
        }
        self.send(Msg::new(self.data_device, wl_data_device::req::SET_SELECTION).obj(source).uint(self.serial));
        self.uri_clip = Some((source, text, uris));
        self.flush();
    }

    /// Puts `data` on the clipboard, offered as each of `mimes` (a picture).
    pub(crate) fn set_blob_clipboard(&mut self, mimes: &[&str], data: Vec<u8>) {
        if self.data_manager == 0 || self.data_device == 0 {
            return;
        }
        for (old, _) in self.blob_clip.take().into_iter().chain(self.text_clip.take().map(|(s, _)| (s, Vec::new()))).chain(self.uri_clip.take().map(|c| (c.0, Vec::new()))) {
            self.send(Msg::new(old, wl_data_source::req::DESTROY));
        }
        let source = self.new_id(&wl_data_source::INTERFACE);
        self.send(Msg::new(self.data_manager, wl_data_device_manager::req::CREATE_DATA_SOURCE).obj(source));
        for m in mimes {
            self.send(Msg::new(source, wl_data_source::req::OFFER).str(m));
        }
        self.send(Msg::new(self.data_device, wl_data_device::req::SET_SELECTION).obj(source).uint(self.serial));
        self.blob_clip = Some((source, data));
        self.flush();
    }

    /// More of a paste or drop arrived; at its end the data is used.
    pub fn paste_ready(&mut self, s: &mut State, fd: RawFd) {
        let Some(i) = self.pastes.iter().position(|p| p.fd.as_raw_fd() == fd) else { return };
        let mut buf = [0u8; 16 << 10];
        loop {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n > 0 {
                self.pastes[i].data.extend_from_slice(&buf[..n as usize]);
                continue;
            }
            if n < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EAGAIN) {
                return;
            }
            break;
        }
        let Paste { surface, data, kind, .. } = self.pastes.remove(i);
        A::pasted(self, s, surface, kind, &data);
    }

    /// Reads an offer through a pipe; `paste_ready` gets the data.
    pub(crate) fn receive(&mut self, offer: u32, mime: &str, surface: u32, kind: PasteKind) {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return;
        }
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        self.send(Msg::new(offer, wl_data_offer::req::RECEIVE).str(mime).fd(write));
        self.flush();
        self.pastes.push(Paste { fd: read, surface, data: Vec::new(), kind });
    }

    // ---- programs ----------------------------------------------------------

    /// Runs a shell command line, detached from us.
    pub(crate) fn spawn(&self, line: &str) {
        let line = format!("({line}) >/dev/null 2>&1 &");
        // The shell exits at once, leaving the program to init; the thread
        // only reaps the shell.
        let _ = std::thread::Builder::new().name("spawn".into()).spawn(move || {
            let _ = std::process::Command::new("sh").arg("-c").arg(line).stdin(std::process::Stdio::null()).status();
        });
    }

    /// A terminal of davide-wm in `dir`, running `cmd` if given.
    pub(crate) fn terminal(&self, dir: &std::path::Path, cmd: Option<&str>) {
        let dir = quote(&dir.to_string_lossy());
        match cmd {
            Some(c) => self.spawn(&format!("davide-wm msg term-run {}", quote(&format!("cd {dir} && {c}")))),
            None => self.spawn(&format!("davide-wm msg term {dir}")),
        }
    }

    // ---- drawing ---------------------------------------------------------

    /// Draws the windows marked dirty that have a free buffer.
    pub fn render(&mut self, s: &mut State) {
        if self.shm == 0 {
            return;
        }
        let dirty: Vec<u32> = s.dirty.iter().copied().collect();
        for surface in dirty {
            let Some(size) = self.app.size_of(surface) else {
                s.dirty.remove(&surface);
                continue;
            };
            if size.0 <= 0 || size.1 <= 0 {
                continue;
            }
            let Some(k) = self.free_buffer(surface, size) else { continue };
            let b = &self.buffers[&surface][k];
            let (id, map, len) = (b.id, b.map, b.len);
            // The mapping is ours alone until the buffer is attached.
            let px = unsafe { std::slice::from_raw_parts_mut(map, len / 4) };
            let mut c = Canvas::new(px, size.0, size.1);
            let focused = s.focus == Some(surface);
            A::draw(self, &mut c, surface, focused);
            if let Some(b) = self.buffers.get_mut(&surface).and_then(|v| v.get_mut(k)) {
                b.busy = true;
            }
            self.send(Msg::new(surface, wl_surface::req::ATTACH).obj(id).int(0).int(0));
            self.send(Msg::new(surface, wl_surface::req::DAMAGE_BUFFER).int(0).int(0).int(size.0).int(size.1));
            self.send(Msg::new(surface, wl_surface::req::COMMIT));
            s.dirty.remove(&surface);
        }
        self.flush();
    }

    /// A buffer of `size` not held by the compositor: an idle one of that
    /// size, else a new one (two at most per window).
    fn free_buffer(&mut self, surface: u32, size: (i32, i32)) -> Option<usize> {
        let list = self.buffers.entry(surface).or_default();
        let (stale, kept): (Vec<Buffer>, Vec<Buffer>) = std::mem::take(list).into_iter().partition(|b| !b.busy && b.size != size);
        *list = kept;
        for b in stale {
            self.drop_buffer(b);
        }
        let list = self.buffers.entry(surface).or_default();
        if let Some(k) = list.iter().position(|b| !b.busy) {
            return Some(k);
        }
        if list.len() >= 2 {
            return None;
        }
        let b = self.new_buffer(size)?;
        let list = self.buffers.entry(surface).or_default();
        list.push(b);
        Some(list.len() - 1)
    }

    fn new_buffer(&mut self, size: (i32, i32)) -> Option<Buffer> {
        let stride = size.0 * 4;
        let len = (stride * size.1) as usize;
        let fd = unsafe { libc::memfd_create(c"davide-apps".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        if unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) } != 0 {
            return None;
        }
        let map = unsafe { libc::mmap(std::ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if map == libc::MAP_FAILED {
            return None;
        }
        let pool = self.new_id(&wl_shm_pool::INTERFACE);
        self.send(Msg::new(self.shm, wl_shm::req::CREATE_POOL).obj(pool).fd(fd).int(len as i32));
        let id = self.new_id(&wl_buffer::INTERFACE);
        self.send(Msg::new(pool, wl_shm_pool::req::CREATE_BUFFER).obj(id).int(0).int(size.0).int(size.1).int(stride).uint(XRGB8888));
        Some(Buffer { id, pool, map: map.cast(), len, size, busy: false })
    }

    fn drop_buffer(&mut self, b: Buffer) {
        self.send(Msg::new(b.id, wl_buffer::req::DESTROY));
        self.send(Msg::new(b.pool, wl_shm_pool::req::DESTROY));
        unsafe { libc::munmap(b.map.cast(), b.len) };
    }
}

/// A word for `sh`, quoted when it needs to be.
pub fn quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// With no window and nothing running, the process waits this long for
/// more work before it exits.
const LINGER: Duration = Duration::from_secs(30);

/// An app, its connection, its worker threads and its bus services: what
/// `run` loops over, and what the compositor drives from its own loop when
/// the app runs inside it (no buffers then: it draws itself, see `draw`).
pub struct Host<A: Program> {
    pub client: Client<A>,
    pub state: State,
    worker: Worker<A::Done>,
    services: Vec<Box<dyn Service<A>>>,
    idle_since: Option<Instant>,
    /// Inside the compositor: windows are drawn by it, from the app.
    embedded: bool,
    /// Windows to show: surface and size, for the compositor to take.
    pub shown: Vec<(u32, (i32, i32))>,
    /// Sizes already committed (embedded).
    committed: HashMap<u32, (i32, i32)>,
}

impl<A: Program> Host<A> {
    pub fn new(client: Client<A>, services: Vec<Box<dyn Service<A>>>, embedded: bool) -> io::Result<Host<A>> {
        Ok(Host { client, state: State::default(), worker: Worker::new()?, services, idle_since: None, embedded, shown: Vec::new(), committed: HashMap::new() })
    }

    /// Work to do before waiting: the jobs, what the bus has to send, the
    /// windows to draw. True when something on screen changed (embedded).
    pub fn pump(&mut self) -> bool {
        for job in A::jobs(&mut self.client) {
            self.worker.run(job);
        }
        for b in &mut self.services {
            b.after(&mut self.client);
        }
        let changed = if self.embedded {
            self.show()
        } else {
            self.client.render(&mut self.state);
            false
        };
        self.client.flush();
        changed
    }

    /// Embedded: the windows marked dirty are to be shown at their sizes;
    /// a commit tells the server a new size took.
    fn show(&mut self) -> bool {
        let dirty: Vec<u32> = self.state.dirty.drain().collect();
        let mut changed = false;
        for surface in dirty {
            let Some(size) = self.client.app.size_of(surface) else {
                self.committed.remove(&surface);
                continue;
            };
            if size.0 <= 0 || size.1 <= 0 {
                continue;
            }
            changed = true;
            self.shown.push((surface, size));
            if self.committed.insert(surface, size) != Some(size) {
                self.client.send(Msg::new(surface, wl_surface::req::COMMIT));
            }
        }
        changed
    }

    /// Windows or work: the app must stay.
    pub fn busy(&self) -> bool {
        self.client.app.busy() || self.services.iter().any(|b| b.waiting())
    }

    /// True once nothing has kept the app busy for `LINGER`.
    pub fn expired(&mut self) -> bool {
        if self.busy() {
            self.idle_since = None;
            return false;
        }
        self.idle_since.get_or_insert_with(Instant::now).elapsed() >= LINGER
    }

    /// Messages the services already read.
    pub fn queued(&self) -> bool {
        self.services.iter().any(|b| b.queued())
    }

    /// Every descriptor to wait on.
    pub fn fds(&self) -> Vec<RawFd> {
        let mut fds = vec![self.client.fd(), self.worker.fd(), self.client.timer.as_raw_fd()];
        fds.extend(self.services.iter().map(|b| b.fd()));
        fds.extend(self.client.app.fds());
        fds.extend(self.client.paste_fds());
        fds
    }

    /// Handles what is ready among `fds` (and the services' queued messages).
    pub fn ready(&mut self, ready: &dyn Fn(RawFd) -> bool) -> io::Result<()> {
        let queued = self.queued();
        let own = self.client.app.fds();
        let pastes = self.client.paste_fds();
        let services: Vec<RawFd> = self.services.iter().map(|b| b.fd()).collect();
        if ready(self.client.fd()) {
            self.client.dispatch(&mut self.state)?;
        }
        if ready(self.worker.fd()) {
            for done in self.worker.take() {
                A::done(&mut self.client, &mut self.state, done);
            }
        }
        if ready(self.client.timer.as_raw_fd()) {
            self.client.timer_fired(&mut self.state);
        }
        for fd in own.into_iter().filter(|fd| ready(*fd)) {
            A::fd_ready(&mut self.client, &mut self.state, fd);
        }
        for fd in pastes.into_iter().filter(|fd| ready(*fd)) {
            self.client.paste_ready(&mut self.state, fd);
        }
        for (b, fd) in self.services.iter_mut().zip(services) {
            if queued || ready(fd) {
                // A bus gone (dbus-broker restarted) would leave our names to
                // another instance: end rather than run twice.
                b.dispatch(&mut self.client, &mut self.state).map_err(|e| io::Error::other(format!("session bus: {e}")))?;
            }
        }
        self.client.flush();
        Ok(())
    }

    /// Draws window `surface` with its corner at (`ox`, `oy`) of the frame.
    pub fn draw(&self, r: &mut render::Renderer, shapes: &mut ui::Shapes, surface: u32, ox: i32, oy: i32, focused: bool) {
        let Some((w, h)) = self.client.app.size_of(surface).filter(|s| s.0 > 0 && s.1 > 0) else { return };
        let mut canvas = Canvas::gpu(ui::Brush::new(r, shapes, ox, oy, w, h), w, h);
        A::draw(&self.client, &mut canvas, surface, focused);
    }
}
