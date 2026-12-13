//! Sound: playing voice messages and music, recording voice messages.
//!
//! The libraries are loaded with `dlopen` the first time a sound plays or
//! records (ADR-056), so the app costs nothing until then: libpulse-simple
//! talks to the sound server (PipeWire answers as PulseAudio), libopusfile
//! decodes Ogg Opus (what voice messages are), libmpg123 decodes MP3 and
//! libopus encodes the recording, which `Ogg` wraps. Each runs on a thread
//! of its own, with commands in, events out and a byte on a pipe to wake the
//! event loop.

use std::ffi::{c_char, c_int, c_long, c_void, CString};
use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Every sound is 48 kHz.
const RATE: u32 = 48_000;
/// Frames the player moves at a time (20 ms): the longest a command waits.
const CHUNK: usize = 960;
/// How often the position or the level is reported.
const REPORT: Duration = Duration::from_millis(100);

// ---- dlopen ----------------------------------------------------------------

/// A library loaded with `dlopen`, kept for the life of the process.
struct Lib(*mut c_void);

unsafe impl Send for Lib {}

impl Lib {
    fn open(names: &[&str]) -> Option<Lib> {
        names.iter().find_map(|n| {
            let name = CString::new(*n).ok()?;
            let h = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
            (!h.is_null()).then_some(Lib(h))
        })
    }

    /// The function `name`, of the type `T` (a function pointer).
    fn sym<T: Copy>(&self, name: &str) -> Option<T> {
        let name = CString::new(name).ok()?;
        let p = unsafe { libc::dlsym(self.0, name.as_ptr()) };
        (!p.is_null()).then(|| unsafe { std::mem::transmute_copy::<*mut c_void, T>(&p) })
    }
}

macro_rules! syms {
    ($lib:expr, $($name:ident),+ $(,)?) => {
        ($($lib.sym(stringify!($name))?),+)
    };
}

// ---- the sound server ------------------------------------------------------

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

const PA_PLAYBACK: c_int = 1;
const PA_RECORD: c_int = 2;
const PA_S16LE: c_int = 3;
const UNSET: u32 = u32::MAX;

type New = unsafe extern "C" fn(*const c_char, *const c_char, c_int, *const c_char, *const c_char, *const SampleSpec, *const c_void, *const BufferAttr, *mut c_int) -> *mut c_void;
type Io = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, *mut c_int) -> c_int;
type Plain = unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int;

struct Pulse {
    _lib: Lib,
    new: New,
    write: Io,
    read: Io,
    drain: Plain,
    flush: Plain,
    latency: unsafe extern "C" fn(*mut c_void, *mut c_int) -> u64,
    free: unsafe extern "C" fn(*mut c_void),
}

impl Pulse {
    fn load() -> Result<Pulse, String> {
        let lib = Lib::open(&["libpulse-simple.so.0"]).ok_or("manca libpulse-simple")?;
        let (new, write, read, drain, flush, latency, free) = (|| {
            Some(syms!(lib, pa_simple_new, pa_simple_write, pa_simple_read, pa_simple_drain, pa_simple_flush, pa_simple_get_latency, pa_simple_free))
        })()
        .ok_or("libpulse-simple incompleta")?;
        Ok(Pulse { _lib: lib, new, write, read, drain, flush, latency, free })
    }

    /// A stream of 16-bit samples at 48 kHz, `latency` long.
    fn open(&self, dir: c_int, channels: u8, name: &str, latency: Duration) -> Result<Stream<'_>, String> {
        let spec = SampleSpec { format: PA_S16LE, rate: RATE, channels };
        let bytes = (latency.as_secs_f64() * RATE as f64) as u32 * 2 * channels as u32;
        let attr = match dir {
            PA_PLAYBACK => BufferAttr { maxlength: UNSET, tlength: bytes, prebuf: UNSET, minreq: UNSET, fragsize: UNSET },
            _ => BufferAttr { maxlength: UNSET, tlength: UNSET, prebuf: UNSET, minreq: UNSET, fragsize: bytes },
        };
        let (app, stream) = (CString::new("davide-tg").unwrap(), CString::new(name).unwrap());
        let mut err = 0;
        let s = unsafe { (self.new)(std::ptr::null(), app.as_ptr(), dir, std::ptr::null(), stream.as_ptr(), &spec, std::ptr::null(), &attr, &mut err) };
        if s.is_null() {
            return Err(format!("audio non disponibile ({err})"));
        }
        Ok(Stream { pulse: self, s })
    }
}

struct Stream<'a> {
    pulse: &'a Pulse,
    s: *mut c_void,
}

impl Stream<'_> {
    fn write(&self, pcm: &[i16]) -> bool {
        let mut err = 0;
        unsafe { (self.pulse.write)(self.s, pcm.as_ptr() as *mut c_void, std::mem::size_of_val(pcm), &mut err) >= 0 }
    }

    fn read(&self, pcm: &mut [i16]) -> bool {
        let mut err = 0;
        unsafe { (self.pulse.read)(self.s, pcm.as_mut_ptr().cast(), std::mem::size_of_val(pcm), &mut err) >= 0 }
    }

    fn drain(&self) {
        let mut err = 0;
        unsafe { (self.pulse.drain)(self.s, &mut err) };
    }

    fn flush(&self) {
        let mut err = 0;
        unsafe { (self.pulse.flush)(self.s, &mut err) };
    }

    /// Seconds of sound written and not yet heard.
    fn latency(&self) -> f64 {
        let mut err = 0;
        let us = unsafe { (self.pulse.latency)(self.s, &mut err) };
        if us == u64::MAX { 0.0 } else { us as f64 / 1e6 }
    }
}

impl Drop for Stream<'_> {
    fn drop(&mut self) {
        unsafe { (self.pulse.free)(self.s) };
    }
}

// ---- decoding --------------------------------------------------------------

/// A file's sound as 48 kHz stereo 16-bit.
trait Source {
    /// Fills `out` with whole frames; returns how many (0 at the end).
    fn read(&mut self, out: &mut [i16]) -> usize;
    /// Seconds in all, 0 when unknown.
    fn total(&self) -> f64;
    fn seek(&mut self, secs: f64);
    /// Seconds decoded so far.
    fn pos(&self) -> f64;
}

struct Opus {
    _lib: Lib,
    file: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, *mut i16, c_int) -> c_int,
    total: unsafe extern "C" fn(*mut c_void, c_int) -> i64,
    seek: unsafe extern "C" fn(*mut c_void, i64) -> c_int,
    tell: unsafe extern "C" fn(*mut c_void) -> i64,
    free: unsafe extern "C" fn(*mut c_void),
}

impl Opus {
    fn open(path: &Path) -> Result<Opus, String> {
        let lib = Lib::open(&["libopusfile.so.0"]).ok_or("manca libopusfile")?;
        let (open, read, total, seek, tell, free): (unsafe extern "C" fn(*const c_char, *mut c_int) -> *mut c_void, _, _, _, _, _) =
            (|| Some(syms!(lib, op_open_file, op_read_stereo, op_pcm_total, op_pcm_seek, op_pcm_tell, op_free)))().ok_or("libopusfile incompleta")?;
        let name = CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
        let mut err = 0;
        let file = unsafe { open(name.as_ptr(), &mut err) };
        if file.is_null() {
            return Err(format!("non è un file Opus ({err})"));
        }
        Ok(Opus { _lib: lib, file, read, total, seek, tell, free })
    }
}

impl Source for Opus {
    fn read(&mut self, out: &mut [i16]) -> usize {
        let n = unsafe { (self.read)(self.file, out.as_mut_ptr(), out.len() as c_int) };
        n.max(0) as usize
    }

    fn total(&self) -> f64 {
        let n = unsafe { (self.total)(self.file, -1) };
        n.max(0) as f64 / RATE as f64
    }

    fn seek(&mut self, secs: f64) {
        unsafe { (self.seek)(self.file, (secs.max(0.0) * RATE as f64) as i64) };
    }

    fn pos(&self) -> f64 {
        unsafe { (self.tell)(self.file) }.max(0) as f64 / RATE as f64
    }
}

impl Drop for Opus {
    fn drop(&mut self) {
        unsafe { (self.free)(self.file) };
    }
}

const MPG123_STEREO: c_int = 2;
const MPG123_ENC_SIGNED_16: c_int = 0xd0;
const MPG123_DONE: c_int = -12;

struct Mp3 {
    _lib: Lib,
    h: *mut c_void,
    read: unsafe extern "C" fn(*mut c_void, *mut u8, usize, *mut usize) -> c_int,
    length: unsafe extern "C" fn(*mut c_void) -> i64,
    seek: unsafe extern "C" fn(*mut c_void, i64, c_int) -> i64,
    tell: unsafe extern "C" fn(*mut c_void) -> i64,
    close: unsafe extern "C" fn(*mut c_void) -> c_int,
    delete: unsafe extern "C" fn(*mut c_void),
}

impl Mp3 {
    fn open(path: &Path) -> Result<Mp3, String> {
        let lib = Lib::open(&["libmpg123.so.0"]).ok_or("manca libmpg123")?;
        type Init = unsafe extern "C" fn() -> c_int;
        type NewH = unsafe extern "C" fn(*const c_char, *mut c_int) -> *mut c_void;
        type OpenH = unsafe extern "C" fn(*mut c_void, *const c_char) -> c_int;
        type None_ = unsafe extern "C" fn(*mut c_void) -> c_int;
        type Format = unsafe extern "C" fn(*mut c_void, c_long, c_int, c_int) -> c_int;
        let (init, new, open, format_none, format, scan, read, length, seek, tell, close, delete): (Init, NewH, OpenH, None_, Format, None_, _, _, _, _, _, _) = (|| {
            Some(syms!(lib, mpg123_init, mpg123_new, mpg123_open, mpg123_format_none, mpg123_format, mpg123_scan, mpg123_read, mpg123_length, mpg123_seek, mpg123_tell, mpg123_close, mpg123_delete))
        })()
        .ok_or("libmpg123 incompleta")?;
        let name = CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
        let mut err = 0;
        unsafe {
            init();
            let h = new(std::ptr::null(), &mut err);
            if h.is_null() {
                return Err(format!("mpg123 ({err})"));
            }
            let mp3 = Mp3 { _lib: lib, h, read, length, seek, tell, close, delete };
            format_none(h);
            format(h, RATE as c_long, MPG123_STEREO, MPG123_ENC_SIGNED_16);
            if open(h, name.as_ptr()) != 0 {
                return Err("non è un MP3".into());
            }
            scan(h);
            Ok(mp3)
        }
    }
}

impl Source for Mp3 {
    fn read(&mut self, out: &mut [i16]) -> usize {
        let mut done = 0usize;
        let r = unsafe { (self.read)(self.h, out.as_mut_ptr().cast(), std::mem::size_of_val(out), &mut done) };
        if r != 0 && r != MPG123_DONE && done == 0 {
            return 0;
        }
        done / 4
    }

    fn total(&self) -> f64 {
        unsafe { (self.length)(self.h) }.max(0) as f64 / RATE as f64
    }

    fn seek(&mut self, secs: f64) {
        unsafe { (self.seek)(self.h, (secs.max(0.0) * RATE as f64) as i64, libc::SEEK_SET) };
    }

    fn pos(&self) -> f64 {
        unsafe { (self.tell)(self.h) }.max(0) as f64 / RATE as f64
    }
}

impl Drop for Mp3 {
    fn drop(&mut self) {
        unsafe {
            (self.close)(self.h);
            (self.delete)(self.h);
        }
    }
}

/// The decoder for a file, by what it starts with.
fn source(path: &Path) -> Result<Box<dyn Source>, String> {
    let mut head = [0u8; 4];
    std::fs::File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut head)).map_err(|e| e.to_string())?;
    match &head {
        b"OggS" => Opus::open(path).map(|s| Box::new(s) as Box<dyn Source>),
        h if h.starts_with(b"ID3") || (h[0] == 0xff && h[1] & 0xe0 == 0xe0) => Mp3::open(path).map(|s| Box::new(s) as Box<dyn Source>),
        _ => Err("formato non supportato".into()),
    }
}

// ---- the thread's plumbing --------------------------------------------------

/// A pipe whose read end the event loop waits on.
struct Wake(OwnedFd, OwnedFd);

impl Wake {
    fn new() -> std::io::Result<Wake> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(unsafe { Wake(OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
    }

    fn drain(&self) {
        let mut buf = [0u8; 64];
        while unsafe { libc::read(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
    }
}

/// Where a thread sends its events. It shares the pipe, so that a thread
/// outliving its handle never writes to a descriptor reused for something else.
struct Out<E> {
    tx: Sender<E>,
    wake: Arc<Wake>,
}

impl<E> Out<E> {
    fn send(&self, e: E) {
        let _ = self.tx.send(e);
        unsafe { libc::write(self.wake.1.as_raw_fd(), b"x".as_ptr().cast(), 1) };
    }
}

// ---- playing ---------------------------------------------------------------

enum PlayCmd {
    Play(PathBuf),
    Pause,
    Resume,
    Seek(f64),
    Stop,
}

#[derive(Debug, PartialEq)]
pub enum PlayEvent {
    /// A file plays: its length in seconds (0 when unknown).
    Started { total: f64 },
    Position(f64),
    Paused(bool),
    Ended,
    Failed(String),
}

/// Plays one file at a time on a thread of its own, started on first use.
pub struct Player {
    tx: Option<Sender<PlayCmd>>,
    rx: Receiver<PlayEvent>,
    events: Sender<PlayEvent>,
    wake: Arc<Wake>,
}

impl Player {
    pub fn new() -> std::io::Result<Player> {
        let (events, rx) = channel();
        Ok(Player { tx: None, rx, events, wake: Arc::new(Wake::new()?) })
    }

    /// The descriptor that is readable when events wait.
    pub fn fd(&self) -> RawFd {
        self.wake.0.as_raw_fd()
    }

    fn command(&mut self, cmd: PlayCmd) {
        if self.tx.is_none() {
            let (tx, rx) = channel();
            let out = Out { tx: self.events.clone(), wake: Arc::clone(&self.wake) };
            match std::thread::Builder::new().name("player".into()).spawn(move || player(rx, out)) {
                Ok(_) => self.tx = Some(tx),
                Err(e) => return self.events.send(PlayEvent::Failed(e.to_string())).unwrap_or(()),
            }
        }
        if let Some(tx) = &self.tx {
            let _ = tx.send(cmd);
        }
    }

    pub fn play(&mut self, path: PathBuf) {
        self.command(PlayCmd::Play(path));
    }

    pub fn pause(&mut self) {
        self.command(PlayCmd::Pause);
    }

    pub fn resume(&mut self) {
        self.command(PlayCmd::Resume);
    }

    pub fn seek(&mut self, secs: f64) {
        self.command(PlayCmd::Seek(secs));
    }

    pub fn stop(&mut self) {
        if self.tx.is_some() {
            self.command(PlayCmd::Stop);
        }
    }

    pub fn take(&self) -> Vec<PlayEvent> {
        self.wake.drain();
        self.rx.try_iter().collect()
    }
}

fn player(rx: Receiver<PlayCmd>, out: Out<PlayEvent>) {
    let pulse = match Pulse::load() {
        Ok(p) => p,
        Err(e) => return out.send(PlayEvent::Failed(e)),
    };
    let mut next = rx.recv().ok();
    while let Some(cmd) = next.take() {
        match cmd {
            PlayCmd::Play(path) => next = play_file(&pulse, &path, &rx, &out),
            // Nothing plays: the other commands have nothing to act on.
            _ => next = rx.recv().ok(),
        }
    }
}

/// Plays `path` to its end; returns the command that interrupted it, if any.
fn play_file(pulse: &Pulse, path: &Path, rx: &Receiver<PlayCmd>, out: &Out<PlayEvent>) -> Option<PlayCmd> {
    let mut src = match source(path) {
        Ok(s) => s,
        Err(e) => {
            out.send(PlayEvent::Failed(e));
            return rx.recv().ok();
        }
    };
    let stream = match pulse.open(PA_PLAYBACK, 2, "voce", Duration::from_millis(150)) {
        Ok(s) => s,
        Err(e) => {
            out.send(PlayEvent::Failed(e));
            return rx.recv().ok();
        }
    };
    out.send(PlayEvent::Started { total: src.total() });
    let mut pcm = vec![0i16; CHUNK * 2];
    let mut last = Instant::now();
    loop {
        match rx.try_recv() {
            Ok(PlayCmd::Pause) => {
                let at = (src.pos() - stream.latency()).max(0.0);
                stream.flush();
                src.seek(at);
                out.send(PlayEvent::Paused(true));
                out.send(PlayEvent::Position(at));
                // Held until told otherwise; a seek moves it without playing.
                loop {
                    match rx.recv() {
                        Ok(PlayCmd::Resume) => break,
                        Ok(PlayCmd::Seek(t)) => {
                            src.seek(t);
                            out.send(PlayEvent::Position(t));
                        }
                        Ok(PlayCmd::Pause) => {}
                        Ok(other) => return Some(other),
                        Err(_) => return None,
                    }
                }
                out.send(PlayEvent::Paused(false));
            }
            Ok(PlayCmd::Seek(t)) => {
                stream.flush();
                src.seek(t);
                out.send(PlayEvent::Position(t));
            }
            Ok(PlayCmd::Resume) => {}
            Ok(other) => return Some(other),
            Err(TryRecvError::Disconnected) => return None,
            Err(TryRecvError::Empty) => {}
        }
        let frames = src.read(&mut pcm);
        if frames == 0 {
            stream.drain();
            out.send(PlayEvent::Ended);
            return rx.recv().ok();
        }
        if !stream.write(&pcm[..frames * 2]) {
            out.send(PlayEvent::Failed("audio interrotto".into()));
            return rx.recv().ok();
        }
        if last.elapsed() >= REPORT {
            last = Instant::now();
            out.send(PlayEvent::Position((src.pos() - stream.latency()).max(0.0)));
        }
    }
}

// ---- recording -------------------------------------------------------------

enum RecordCmd {
    /// Stop and keep the recording.
    Finish,
    /// Stop and throw it away.
    Cancel,
}

#[derive(Debug, PartialEq)]
pub enum RecordEvent {
    /// Seconds recorded and how loud the last moment was, 0–1.
    Level { secs: f64, level: f32 },
    Done { path: PathBuf, seconds: u32, waveform: Vec<u8> },
    Cancelled,
    Failed(String),
}

/// A voice message being recorded, on a thread of its own.
pub struct Recorder {
    tx: Sender<RecordCmd>,
    rx: Receiver<RecordEvent>,
    wake: Arc<Wake>,
}

impl Recorder {
    /// Starts recording into a new Ogg Opus file in `dir`.
    pub fn start(dir: &Path) -> std::io::Result<Recorder> {
        let (events, rx) = channel();
        let (tx, cmds) = channel();
        let wake = Arc::new(Wake::new()?);
        let out = Out { tx: events, wake: Arc::clone(&wake) };
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let path = dir.join(format!("voce-{stamp}.ogg"));
        std::fs::create_dir_all(dir)?;
        std::thread::Builder::new().name("recorder".into()).spawn(move || record(path, cmds, out))?;
        Ok(Recorder { tx, rx, wake })
    }

    pub fn fd(&self) -> RawFd {
        self.wake.0.as_raw_fd()
    }

    pub fn finish(&self) {
        let _ = self.tx.send(RecordCmd::Finish);
    }

    pub fn cancel(&self) {
        let _ = self.tx.send(RecordCmd::Cancel);
    }

    pub fn take(&self) -> Vec<RecordEvent> {
        self.wake.drain();
        self.rx.try_iter().collect()
    }
}

fn record(path: PathBuf, cmds: Receiver<RecordCmd>, out: Out<RecordEvent>) {
    let pulse = match Pulse::load() {
        Ok(p) => p,
        Err(e) => return out.send(RecordEvent::Failed(e)),
    };
    let mut voice = match Voice::create(&path) {
        Ok(v) => v,
        Err(e) => return out.send(RecordEvent::Failed(e)),
    };
    let stream = match pulse.open(PA_RECORD, 1, "registrazione", Duration::from_millis(20)) {
        Ok(s) => s,
        Err(e) => return out.send(RecordEvent::Failed(e)),
    };
    let mut pcm = vec![0i16; CHUNK];
    let mut last = Instant::now();
    let mut peak = 0f32;
    loop {
        match cmds.try_recv() {
            Ok(RecordCmd::Finish) => break,
            Ok(RecordCmd::Cancel) | Err(TryRecvError::Disconnected) => {
                drop(voice);
                let _ = std::fs::remove_file(&path);
                return out.send(RecordEvent::Cancelled);
            }
            Err(TryRecvError::Empty) => {}
        }
        if !stream.read(&mut pcm) {
            let _ = std::fs::remove_file(&path);
            return out.send(RecordEvent::Failed("microfono non disponibile".into()));
        }
        let rms = (pcm.iter().map(|s| (*s as f32).powi(2)).sum::<f32>() / CHUNK as f32).sqrt() / 32768.0;
        peak = peak.max(rms);
        voice.push(&pcm, rms);
        if last.elapsed() >= REPORT {
            last = Instant::now();
            out.send(RecordEvent::Level { secs: voice.seconds(), level: (rms * 6.0).sqrt().min(1.0) });
        }
    }
    match voice.finish() {
        Ok((seconds, waveform)) => out.send(RecordEvent::Done { path, seconds, waveform }),
        Err(e) => out.send(RecordEvent::Failed(e)),
    }
}

/// libopus's encoder, and the Ogg file its packets go to.
struct Voice {
    _lib: Lib,
    enc: *mut c_void,
    encode: unsafe extern "C" fn(*mut c_void, *const i16, c_int, *mut u8, i32) -> i32,
    destroy: unsafe extern "C" fn(*mut c_void),
    ogg: Ogg,
    /// Frames pushed, and the loudness of each 100 ms.
    frames: u64,
    levels: Vec<f32>,
    block: (f32, usize),
}

/// Samples of pre-skip libopus asks for at 48 kHz (its look-ahead).
const PRE_SKIP: u16 = 312;
const OPUS_APPLICATION_VOIP: c_int = 2048;
const OPUS_SET_BITRATE: c_int = 4002;

impl Voice {
    fn create(path: &Path) -> Result<Voice, String> {
        let lib = Lib::open(&["libopus.so.0"]).ok_or("manca libopus")?;
        type Create = unsafe extern "C" fn(i32, c_int, c_int, *mut c_int) -> *mut c_void;
        type Ctl = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
        let (create, ctl, encode, destroy): (Create, Ctl, _, _) = (|| Some(syms!(lib, opus_encoder_create, opus_encoder_ctl, opus_encode, opus_encoder_destroy)))().ok_or("libopus incompleta")?;
        let mut err = 0;
        let enc = unsafe { create(RATE as i32, 1, OPUS_APPLICATION_VOIP, &mut err) };
        if enc.is_null() {
            return Err(format!("codifica non disponibile ({err})"));
        }
        unsafe { ctl(enc, OPUS_SET_BITRATE, 32_000i32) };
        let ogg = Ogg::create(path, PRE_SKIP).map_err(|e| e.to_string())?;
        Ok(Voice { _lib: lib, enc, encode, destroy, ogg, frames: 0, levels: Vec::new(), block: (0.0, 0) })
    }

    /// 20 ms of mono sound, `level` the loudness (RMS, 0–1).
    fn push(&mut self, pcm: &[i16], level: f32) {
        let mut packet = [0u8; 1275];
        let n = unsafe { (self.encode)(self.enc, pcm.as_ptr(), pcm.len() as c_int, packet.as_mut_ptr(), packet.len() as i32) };
        if n > 0 {
            self.frames += pcm.len() as u64;
            self.ogg.packet(packet[..n as usize].to_vec(), pcm.len() as u64);
        }
        self.block = (self.block.0.max(level), self.block.1 + 1);
        if self.block.1 == 5 {
            self.levels.push(self.block.0);
            self.block = (0.0, 0);
        }
    }

    fn seconds(&self) -> f64 {
        self.frames as f64 / RATE as f64
    }

    /// Closes the file: its length in seconds and the waveform (63 samples
    /// of 0–31, as Telegram shows them).
    fn finish(mut self) -> Result<(u32, Vec<u8>), String> {
        self.ogg.finish().map_err(|e| e.to_string())?;
        let seconds = self.seconds().ceil().max(1.0) as u32;
        Ok((seconds, waveform(&self.levels, 63)))
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.enc) };
    }
}

/// `levels` (0–1 each) as `n` samples of 0–31: the loudest of each part,
/// relative to the loudest of all, lifted so quiet voices still show.
pub fn waveform(levels: &[f32], n: usize) -> Vec<u8> {
    let peak = levels.iter().cloned().fold(0.0f32, f32::max).max(1e-4);
    (0..n)
        .map(|i| {
            let (a, b) = (i * levels.len() / n, ((i + 1) * levels.len() / n).max(i * levels.len() / n + 1));
            let part = levels.get(a..b.min(levels.len())).unwrap_or(&[]);
            let v = part.iter().cloned().fold(0.0f32, f32::max) / peak;
            (v.sqrt() * 31.0).round().clamp(0.0, 31.0) as u8
        })
        .collect()
}

// ---- Ogg -------------------------------------------------------------------

/// A mono Ogg Opus file written a packet at a time.
struct Ogg {
    file: std::io::BufWriter<std::fs::File>,
    serial: u32,
    seq: u32,
    /// Packets waiting for their page, and the sound up to the last one.
    packets: Vec<Vec<u8>>,
    granule: u64,
}

fn crc_table() -> &'static [u32; 256] {
    static T: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut r = (i as u32) << 24;
            for _ in 0..8 {
                r = if r & 0x8000_0000 != 0 { (r << 1) ^ 0x04c1_1db7 } else { r << 1 };
            }
            *e = r;
        }
        t
    })
}

fn crc(data: &[u8]) -> u32 {
    let t = crc_table();
    data.iter().fold(0u32, |c, b| (c << 8) ^ t[((c >> 24) as u8 ^ b) as usize])
}

impl Ogg {
    fn create(path: &Path, pre_skip: u16) -> std::io::Result<Ogg> {
        let mut ogg = Ogg { file: std::io::BufWriter::new(std::fs::File::create(path)?), serial: std::process::id() ^ 0x5a5a_a5a5, seq: 0, packets: Vec::new(), granule: 0 };
        let mut head = b"OpusHead".to_vec();
        head.extend([1, 1]);
        head.extend(pre_skip.to_le_bytes());
        head.extend(RATE.to_le_bytes());
        head.extend([0, 0, 0]);
        ogg.page(0x02, 0, &[head])?;
        let vendor = b"davide-tg";
        let mut tags = b"OpusTags".to_vec();
        tags.extend((vendor.len() as u32).to_le_bytes());
        tags.extend(vendor);
        tags.extend(0u32.to_le_bytes());
        ogg.page(0, 0, &[tags])?;
        Ok(ogg)
    }

    fn page(&mut self, flags: u8, granule: u64, packets: &[Vec<u8>]) -> std::io::Result<()> {
        let mut lacing = Vec::new();
        for p in packets {
            lacing.extend(std::iter::repeat_n(255u8, p.len() / 255));
            lacing.push((p.len() % 255) as u8);
        }
        let mut page = b"OggS".to_vec();
        page.extend([0, flags]);
        page.extend(granule.to_le_bytes());
        page.extend(self.serial.to_le_bytes());
        page.extend(self.seq.to_le_bytes());
        page.extend([0; 4]);
        page.push(lacing.len() as u8);
        page.extend(&lacing);
        for p in packets {
            page.extend(p);
        }
        let sum = crc(&page);
        page[22..26].copy_from_slice(&sum.to_le_bytes());
        self.seq += 1;
        self.file.write_all(&page)
    }

    /// Adds a packet of `samples` samples; a page goes out every second.
    fn packet(&mut self, data: Vec<u8>, samples: u64) {
        self.packets.push(data);
        self.granule += samples;
        let segments: usize = self.packets.iter().map(|p| p.len() / 255 + 1).sum();
        if segments >= 200 {
            let packets = std::mem::take(&mut self.packets);
            let _ = self.page(0, self.granule + PRE_SKIP as u64, &packets);
        }
    }

    fn finish(&mut self) -> std::io::Result<()> {
        let packets = std::mem::take(&mut self.packets);
        self.page(0x04, self.granule + PRE_SKIP as u64, &packets)?;
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_the_ogg_check_value() {
        // CRC-32 with Ogg's polynomial and no reflection or final xor.
        assert_eq!(crc(b"123456789"), 0x89a1_897f);
    }

    #[test]
    fn waveform_follows_the_loudness() {
        let w = waveform(&[0.0, 0.0, 1.0, 1.0], 4);
        assert_eq!(w, vec![0, 0, 31, 31]);
        assert!(waveform(&[], 63).iter().all(|v| *v == 0));
        assert_eq!(waveform(&[0.01; 10], 63).len(), 63);
    }

    /// A second of silence played through the sound server: the events come
    /// in order and the end arrives (needs PipeWire or PulseAudio).
    #[test]
    #[ignore]
    fn silence_plays_to_its_end() {
        let dir = std::env::temp_dir().join(format!("dwm-audio-play-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("silence.ogg");
        let mut voice = Voice::create(&path).unwrap();
        for _ in 0..25 {
            voice.push(&[0i16; CHUNK], 0.0);
        }
        voice.finish().unwrap();
        let mut p = Player::new().unwrap();
        p.play(path);
        let mut events = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !matches!(events.last(), Some(PlayEvent::Ended | PlayEvent::Failed(_))) {
            let mut pfd = libc::pollfd { fd: p.fd(), events: libc::POLLIN, revents: 0 };
            unsafe { libc::poll(&mut pfd, 1, 500) };
            events.extend(p.take());
        }
        assert!(matches!(events.first(), Some(PlayEvent::Started { total }) if (*total - 0.5).abs() < 0.05), "{events:?}");
        assert_eq!(events.last(), Some(&PlayEvent::Ended), "{events:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Encodes a second of a tone and reads it back with the player's decoder
    /// (skipped without libopus and libopusfile).
    #[test]
    fn a_recording_plays_back() {
        let dir = std::env::temp_dir().join(format!("dwm-audio-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.ogg");
        let Ok(mut voice) = Voice::create(&path) else { return };
        for k in 0..50 {
            let pcm: Vec<i16> = (0..CHUNK).map(|i| ((((k * CHUNK + i) as f32) * 0.05).sin() * 8000.0) as i16).collect();
            voice.push(&pcm, 0.2);
        }
        let (seconds, wave) = voice.finish().unwrap();
        assert_eq!((seconds, wave.len()), (1, 63));
        let Ok(mut src) = Opus::open(&path) else { return };
        assert!((src.total() - 1.0).abs() < 0.05, "{}", src.total());
        let mut pcm = vec![0i16; CHUNK * 2];
        let mut frames = 0;
        loop {
            let n = src.read(&mut pcm);
            if n == 0 {
                break;
            }
            frames += n;
        }
        assert!((frames as i64 - 48_000).abs() < 1000, "{frames}");
        if std::env::var_os("KEEP_AUDIO").is_none() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }
}
