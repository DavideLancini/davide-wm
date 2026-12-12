//! Mirror the screen to a Miracast (WFD) sink over Wi-Fi Direct.
//!
//! The sink expects the *source* to drive the capability handshake (M1..M5)
//! before it issues its own SETUP, so the RTSP conversation is written out
//! here rather than delegated to a generic RTSP server.
//!
//! Two external programs do the work this process cannot:
//!   * `nmcli` forms the Wi-Fi Direct group. Driving wpa_supplicant directly
//!     gets as far as WPS but the sink never re-associates, and NetworkManager
//!     already runs the DHCP server the sink needs.
//!   * `wf-recorder` captures the screen through wlr-screencopy, which needs
//!     no desktop portal and so never prompts for authorisation.
//!
//! Note the group lands on 2.4 GHz: in the IT regulatory domain the 5 GHz
//! channels this card may start a GO on (149-173) are not offered by the sink,
//! and the ones the sink offers (36-64) are `no IR`. Forcing the issue with
//! `p2p_no_go_freq` fails GO negotiation with status=7, NO_COMMON_CHANNELS.

mod wfd;

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// NetworkManager connection that forms the Wi-Fi Direct group.
const NM_CONN: &str = "wfd-tv";
/// Address NetworkManager gives the group owner.
const GO_IP: &str = "10.42.0.1";
/// The port WFD reserves for the source's RTSP service.
const RTSP_PORT: u16 = 7236;
/// Port we send RTP from; the sink dictates where it goes.
const SERVER_RTP: u16 = 15550;
/// How long to wait for the sink to open its RTSP session once the group is up.
const SINK_WAIT: Duration = Duration::from_secs(45);
/// 7 TS packets, the standard RTP/MP2T datagram payload.
const TS_CHUNK: usize = 1316;
/// MPEG-TS runs on a 90 kHz clock.
const CLOCK_HZ: u64 = 90_000;

fn cache_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(home).join(".cache")
}

fn logfile() -> PathBuf {
    cache_dir().join("cast.log")
}

fn log(msg: &str) {
    let _ = std::fs::create_dir_all(cache_dir());
    let stamp = run("date", &["+%F %T"]).unwrap_or_default();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(logfile()) {
        let _ = writeln!(f, "{} {}", stamp.trim(), msg);
    }
    println!("{msg}");
}

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

fn quiet(cmd: &str, args: &[&str]) -> bool {
    Command::new(cmd)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

// ----------------------------------------------------------------------------
// Wi-Fi Direct group
// ----------------------------------------------------------------------------

/// Asks NetworkManager to re-scan for Wi-Fi Direct peers.
///
/// NetworkManager drops peers from its cache after a while and then refuses
/// to activate with "The Wi-Fi P2P peer could not be found", so a cold start
/// has to repopulate it first. The scan must finish before a group exists:
/// scanning with a GO already up walks into a NULL dereference in
/// `iwl_mvm_scan_respect_p2p_go_iter` and takes the driver down with it.
fn discover_peers(dwell: Duration) {
    let Some(dev) = p2p_device_path() else {
        log("cast: no Wi-Fi P2P device on NetworkManager");
        return;
    };
    let call = |method: &str| {
        let mut args = vec![
            "--system", "call", "org.freedesktop.NetworkManager", &dev,
            "org.freedesktop.NetworkManager.Device.WifiP2P", method,
        ];
        if method == "StartFind" {
            args.extend_from_slice(&["a{sv}", "0"]);
        }
        quiet("busctl", &args)
    };
    if !call("StartFind") {
        log("cast: StartFind failed");
        return;
    }
    std::thread::sleep(dwell);
    call("StopFind");
}

/// Resolves NetworkManager's object path for the Wi-Fi P2P device.
fn p2p_device_path() -> Option<String> {
    let out = run(
        "busctl",
        &["--system", "call", "org.freedesktop.NetworkManager",
          "/org/freedesktop/NetworkManager", "org.freedesktop.NetworkManager",
          "GetAllDevices"],
    )?;
    for path in out.split('"').filter(|t| t.starts_with("/org/freedesktop/NetworkManager/Devices/")) {
        let name = run(
            "busctl",
            &["--system", "get-property", "org.freedesktop.NetworkManager", path,
              "org.freedesktop.NetworkManager.Device", "Interface"],
        )?;
        if name.contains("p2p-dev-") {
            return Some(path.to_string());
        }
    }
    None
}

/// True once the group owner address is configured on some interface.
fn go_up() -> bool {
    run("ip", &["-brief", "addr", "show"])
        .map(|s| s.contains(&format!("{GO_IP}/")))
        .unwrap_or(false)
}

fn group_iface() -> Option<String> {
    let out = run("ip", &["-brief", "link", "show"])?;
    out.lines()
        .find(|l| l.starts_with("p2p-wlp"))
        .and_then(|l| l.split_whitespace().next())
        .map(str::to_string)
}

/// Brings the group up and waits for the GO address to appear.
///
/// Retried, because forming the group is genuinely flaky: under identical
/// conditions the activation fails outright ("The Wi-Fi P2P peer could not be
/// found") about as often as it succeeds, and the sink sometimes never
/// associates even once the group exists. A fresh scan between attempts is
/// what repopulates NetworkManager's peer cache, and it is safe only here,
/// before any group owner is up.
fn group_up(timeout: Duration, attempts: u32) -> bool {
    for attempt in 1..=attempts {
        if attempt > 1 {
            log(&format!("cast: retrying group formation ({attempt}/{attempts})"));
            group_down();
            std::thread::sleep(Duration::from_secs(2));
            discover_peers(Duration::from_secs(10));
        }
        if !quiet("nmcli", &["connection", "up", NM_CONN]) {
            log(&format!("cast: `nmcli connection up {NM_CONN}` failed"));
            continue;
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if go_up() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        log("cast: the group owner address never appeared");
    }
    false
}

fn group_down() {
    quiet("nmcli", &["connection", "down", NM_CONN]);
    // NetworkManager leaves the group interface behind often enough that the
    // next GO negotiation fails with "Device or resource busy".
    if let Some(ifc) = group_iface() {
        quiet("ip", &["link", "set", &ifc, "down"]);
        quiet("iw", &["dev", &ifc, "del"]);
    }
}

// ----------------------------------------------------------------------------
// Virtual output
// ----------------------------------------------------------------------------

/// The argument that asks for a virtual output instead of mirroring a panel.
const VIRTUAL: &str = "virtual";

/// Names of the monitors Hyprland currently knows, headless or not.
fn monitor_names() -> Vec<String> {
    let Some(out) = run("hyprctl", &["monitors", "all", "-j"]) else {
        return Vec::new();
    };
    // Avoiding a JSON dependency: the name is the first string after each key.
    out.split("\"name\":")
        .skip(1)
        .filter_map(|t| t.split('"').nth(1))
        .map(str::to_string)
        .collect()
}

/// Pixel size of an output's current mode, from `hyprctl monitors -j`.
fn output_size(name: &str) -> Option<(u32, u32)> {
    let out = run("hyprctl", &["monitors", "all", "-j"])?;
    let obj = out
        .split("\"name\":")
        .skip(1)
        .find(|t| t.split('"').nth(1) == Some(name))?;
    let field = |key: &str| -> Option<u32> {
        let rest = obj.split(&format!("\"{key}\":")).nth(1)?;
        rest.trim_start().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
    };
    Some((field("width")?, field("height")?))
}

fn headless_names() -> Vec<String> {
    monitor_names().into_iter().filter(|n| n.starts_with("HEADLESS-")).collect()
}

/// Creates a headless output and returns the name Hyprland gave it.
///
/// The name cannot be assumed: the counter keeps climbing across a session, so
/// the second output of the day is HEADLESS-2, and hard-coding HEADLESS-1
/// silently leaves an orphan monitor holding real windows. Hyprland also
/// defaults it to scale 2, which would halve the usable area, so the mode is
/// set explicitly. The sink only accepts p30 modes while the output itself
/// runs at 60, and we capture every other frame.
fn headless_add() -> Option<String> {
    let before = headless_names();
    if !quiet("hyprctl", &["output", "create", "headless"]) {
        return None;
    }
    for _ in 0..20 {
        if let Some(name) = headless_names().into_iter().find(|n| !before.contains(n)) {
            let rule = format!(
                r#"hl.monitor({{ output = "{name}", mode = "1920x1080@60", position = "auto", scale = 1 }})"#
            );
            quiet("hyprctl", &["eval", &rule]);
            return Some(name);
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    None
}

/// Removes a headless output, so no windows are left on a desktop that is no
/// longer displayed anywhere.
fn headless_remove(name: &str) {
    quiet("hyprctl", &["output", "remove", name]);
}

// ----------------------------------------------------------------------------
// Screen capture
// ----------------------------------------------------------------------------

/// Starts `wf-recorder` writing MPEG-TS to its stdout.
///
/// VAAPI holds this at roughly 4% CPU where libx264 costs about 170%. An
/// output that is not 1920x1080 is fitted into it on the GPU with black bars
/// (`wfd::letterbox_filter`); left to the sink, the 3:2 panel came out
/// stretched.
///
/// Rate control is constant-quality rather than constant-bitrate, so the
/// stream costs what the picture needs: an idle desktop measured 1.8 Mbps
/// against the 8 Mbps CBR would have spent regardless, and the headroom is
/// what keeps 2.4 GHz retries near zero. The quality-driven modes the AMD
/// driver rejects outright (QVBR, AVBR, ICQ all fail avcodec_open2) are why
/// this is CQP and not one of those.
fn encoder(output: &str, fps: u32, gop: u32, qp: u32) -> Option<Child> {
    let filter = output_size(output).and_then(|(w, h)| wfd::letterbox_filter(w, h));
    Command::new("wf-recorder")
        .args([
            "-y",
            "-o",
            output,
            "-f",
            "/dev/stdout",
            "-c",
            "h264_vaapi",
            "-d",
            "/dev/dri/renderD128",
            "-r",
            &fps.to_string(),
            "-m",
            "mpegts",
            "-p",
            "rc_mode=CQP",
            "-p",
            &format!("qp={qp}"),
            "-p",
            &format!("g={gop}"),
            "-p",
            "bf=0",
            "-p",
            "async_depth=1",
        ])
        .args(filter.iter().flat_map(|f| ["-F", f.as_str()]))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
}

// ----------------------------------------------------------------------------
// RTSP session
// ----------------------------------------------------------------------------

struct Rtsp {
    sock: TcpStream,
    buf: Vec<u8>,
    cseq: u32,
}

impl Rtsp {
    fn new(sock: TcpStream) -> Self {
        Self { sock, buf: Vec::new(), cseq: 1 }
    }

    /// Reads one complete RTSP message, body included.
    fn read_msg(&mut self) -> Option<wfd::Msg> {
        loop {
            if let Some(at) = find(&self.buf, b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&self.buf[..at]).to_string();
                let need = wfd::content_length(&head);
                let total = at + 4 + need;
                if self.buf.len() >= total {
                    let raw = String::from_utf8_lossy(&self.buf[..total]).to_string();
                    self.buf.drain(..total);
                    return wfd::parse(&raw);
                }
            }
            let mut chunk = [0u8; 4096];
            match self.sock.read(&mut chunk) {
                Ok(0) | Err(_) => return None,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
            }
        }
    }

    fn send(&mut self, data: &str) -> bool {
        self.sock.write_all(data.as_bytes()).is_ok()
    }

    fn request(&mut self, method: &str, url: &str, body: &str) -> bool {
        self.cseq += 1;
        let mut msg = format!("{method} {url} RTSP/1.0\r\nCSeq: {}\r\n", self.cseq);
        if !body.is_empty() {
            msg.push_str("Content-Type: text/parameters\r\n");
            msg.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        msg.push_str("\r\n");
        msg.push_str(body);
        self.send(&msg)
    }

    fn reply(&mut self, cseq: &str, extra: &str) -> bool {
        self.send(&format!("RTSP/1.0 200 OK\r\nCSeq: {cseq}\r\n{extra}\r\n"))
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Waits for the sink to open its RTSP connection, giving up after `limit`.
///
/// The group forming is no guarantee the sink will associate, so this polls a
/// non-blocking listener rather than blocking on accept forever.
fn accept_within(listener: &TcpListener, limit: Duration) -> Option<TcpStream> {
    if listener.set_nonblocking(true).is_err() {
        // Without non-blocking mode a blocking accept is still better than
        // refusing to serve at all.
        return listener.incoming().next().and_then(Result::ok);
    }
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        match listener.accept() {
            Ok((sock, _)) => {
                let _ = sock.set_nonblocking(false);
                return Some(sock);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(_) => return None,
        }
    }
    None
}

/// Streams the encoder's MPEG-TS to `peer:port` as RTP until it stops.
fn pump(mut enc: Child, peer: Ipv4Addr, port: u16, stop: Arc<AtomicBool>) {
    let Some(mut out) = enc.stdout.take() else { return };
    let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) else { return };
    let dst = SocketAddr::V4(SocketAddrV4::new(peer, port));
    let mut buf = [0u8; TS_CHUNK];
    let (mut seq, ssrc) = (0u16, 0x4D49_5241u32);
    let (start, mut sent, mut logged) = (Instant::now(), 0u64, 0u64);
    // Repeated for every datagram of the same frame, so they share a timestamp.
    let mut last_ts = 0u32;

    while !stop.load(Ordering::Relaxed) {
        // Fill the datagram: a partial read would desynchronise the TS.
        let mut got = 0;
        while got < TS_CHUNK {
            match out.read(&mut buf[got..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
        }
        if got == 0 {
            break;
        }
        // Prefer the stream's own clock: every datagram of one frame then
        // carries that frame's single presentation time, which is what stops
        // the sink rendering a steady packet flow as stutter. Fall back to the
        // wall clock only until the first PCR shows up.
        let ts = match wfd::last_pcr(&buf[..got]) {
            Some(pcr) => {
                last_ts = pcr;
                pcr
            }
            None => {
                if last_ts != 0 {
                    last_ts
                } else {
                    (start.elapsed().as_nanos() as u64 * CLOCK_HZ / 1_000_000_000) as u32
                }
            }
        };
        let hdr = wfd::rtp_header(seq, ts, ssrc);
        let mut pkt = Vec::with_capacity(12 + got);
        pkt.extend_from_slice(&hdr);
        pkt.extend_from_slice(&buf[..got]);
        if sock.send_to(&pkt, dst).is_err() {
            break;
        }
        seq = seq.wrapping_add(1);
        sent += got as u64;
        if sent - logged >= 16 << 20 {
            logged = sent;
            let mbps = sent as f64 * 8.0 / start.elapsed().as_secs_f64() / 1e6;
            log(&format!("cast: {} MiB sent, {mbps:.1} Mbps", sent >> 20));
        }
    }
    let _ = enc.kill();
    let _ = enc.wait();
    log(&format!("cast: stream ended after {} MiB", sent >> 20));
}

/// Runs the WFD handshake, then streams until the sink tears down.
fn session(sock: TcpStream, peer: Ipv4Addr, opts: &Opts) {
    let mut r = Rtsp::new(sock);
    let mut rtp = SERVER_RTP;
    let stop = Arc::new(AtomicBool::new(false));
    log(&format!("cast: sink connected from {peer}"));

    // M1: announce ourselves and ask what the sink speaks.
    r.request("OPTIONS", "*", "");

    while let Some(m) = r.read_msg() {
        match m.method() {
            "OPTIONS" => {
                r.reply(
                    &m.cseq,
                    "Public: org.wfa.wfd1.0, OPTIONS, DESCRIBE, SETUP, PLAY, \
                     TEARDOWN, GET_PARAMETER, SET_PARAMETER\r\n",
                );
                // M3: ask for the sink's capabilities.
                r.request(
                    "GET_PARAMETER",
                    "rtsp://localhost/wfd1.0",
                    "wfd_client_rtp_ports\r\nwfd_video_formats\r\nwfd_audio_codecs\r\n",
                );
            }
            "SETUP" => {
                // The sink's own port wins over whatever it reported earlier.
                if let Some(p) = wfd::setup_port(&m.head) {
                    rtp = p;
                }
                r.reply(
                    &m.cseq,
                    &format!(
                        "Session: 1234abcd;timeout=60\r\n{}",
                        wfd::setup_transport(rtp, SERVER_RTP)
                    ),
                );
                log(&format!("cast: SETUP answered, rtp -> {peer}:{rtp}"));
            }
            "PLAY" => {
                r.reply(&m.cseq, "Session: 1234abcd\r\n");
                match encoder(&opts.output, opts.fps, opts.gop, opts.qp) {
                    Some(enc) => {
                        log(&format!(
                            "cast: streaming {} at {}fps, gop {}, qp {}",
                            opts.output, opts.fps, opts.gop, opts.qp
                        ));
                        let (p, s) = (peer, stop.clone());
                        std::thread::spawn(move || pump(enc, p, rtp, s));
                    }
                    None => log("cast: wf-recorder failed to start"),
                }
            }
            "TEARDOWN" => {
                r.reply(&m.cseq, "");
                stop.store(true, Ordering::Relaxed);
                log("cast: sink sent TEARDOWN");
                return;
            }
            "GET_PARAMETER" | "SET_PARAMETER" => {
                r.reply(&m.cseq, "");
            }
            _ if m.is_reply() => {
                // The reply to M3 carries the ports; pin the format and
                // trigger the sink's SETUP (M4, M5).
                if let Some(p) = wfd::rtp_port(&m.body) {
                    rtp = p;
                    log(&format!("cast: sink wants rtp on {rtp}"));
                    let params = wfd::m4_params(GO_IP, RTSP_PORT, rtp);
                    r.request("SET_PARAMETER", "rtsp://localhost/wfd1.0", &params);
                    r.request(
                        "SET_PARAMETER",
                        "rtsp://localhost/wfd1.0",
                        "wfd_trigger_method: SETUP\r\n",
                    );
                }
            }
            _ => {}
        }
    }
    stop.store(true, Ordering::Relaxed);
    log("cast: sink disconnected");
}

// ----------------------------------------------------------------------------
// Commands
// ----------------------------------------------------------------------------

struct Opts {
    output: String,
    fps: u32,
    gop: u32,
    /// H.264 quantiser: lower is better looking and costlier. 24 measured
    /// 1.8 Mbps idle and climbs with motion.
    qp: u32,
}

impl Default for Opts {
    fn default() -> Self {
        Self { output: "eDP-1".into(), fps: 30, gop: 15, qp: 24 }
    }
}

fn on(mut opts: Opts) -> i32 {
    // `cast on virtual` makes the sink a second desktop; naming a real output
    // mirrors that panel instead.
    let mut created: Option<String> = None;
    if opts.output == VIRTUAL {
        match headless_add() {
            Some(name) => {
                log(&format!("cast: created virtual output {name}"));
                opts.output = name.clone();
                created = Some(name);
            }
            None => {
                log("cast: could not create the headless output");
                return 1;
            }
        }
    }

    if !go_up() {
        // Scan before the group exists, never after: see discover_peers.
        discover_peers(Duration::from_secs(12));
        log("cast: forming the Wi-Fi Direct group");
        if !group_up(Duration::from_secs(20), 3) {
            log("cast: the group never came up");
            if let Some(n) = &created {
                headless_remove(n);
            }
            return 1;
        }
    }
    log(&format!("cast: group ready, RTSP on {GO_IP}:{RTSP_PORT}"));

    // Binding must wait for the group: the GO address does not exist before.
    let listener = match TcpListener::bind((GO_IP, RTSP_PORT)) {
        Ok(l) => l,
        Err(e) => {
            log(&format!("cast: cannot bind {GO_IP}:{RTSP_PORT}: {e}"));
            if let Some(n) = &created {
                headless_remove(n);
            }
            return 1;
        }
    };

    // One sink per run: when the TV goes away the session is over, and
    // lingering would leave both the group and a headless output behind.
    // A group can form without the sink ever associating, so the accept is
    // bounded: hanging here would leave a group and a headless output up with
    // nothing ever connecting to them.
    if let Some(sock) = accept_within(&listener, SINK_WAIT) {
        if let Ok(SocketAddr::V4(a)) = sock.peer_addr() {
            session(sock, *a.ip(), &opts);
        }
    } else {
        log(&format!("cast: no sink connected within {}s", SINK_WAIT.as_secs()));
    }

    log("cast: shutting down");
    group_down();
    if let Some(n) = &created {
        headless_remove(n);
    }
    0
}

fn off() -> i32 {
    group_down();
    // Clear every headless output: an interrupted run leaves one behind, and a
    // monitor nothing displays swallows whatever windows sit on it.
    for n in headless_names() {
        headless_remove(&n);
    }
    log("cast: group down");
    0
}

fn status() -> i32 {
    let group = if go_up() { "up" } else { "down" };
    let ifc = group_iface().unwrap_or_else(|| "-".into());
    let chan = group_iface()
        .and_then(|i| run("iw", &["dev", &i, "info"]))
        .and_then(|s| {
            s.lines().find(|l| l.trim_start().starts_with("channel")).map(|l| l.trim().to_string())
        })
        .unwrap_or_else(|| "channel -".into());
    println!("group:   {group}");
    println!("iface:   {ifc}");
    println!("{chan}");
    i32::from(!go_up())
}

fn usage() -> i32 {
    eprintln!("usage: cast on [virtual|<output>] [fps] [gop] [qp] | off | status");
    2
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("on") => {
            let d = Opts::default();
            on(Opts {
                output: args.get(1).cloned().unwrap_or(d.output),
                fps: args.get(2).and_then(|s| s.parse().ok()).unwrap_or(d.fps),
                gop: args.get(3).and_then(|s| s.parse().ok()).unwrap_or(d.gop),
                qp: args.get(4).and_then(|s| s.parse().ok()).unwrap_or(d.qp),
            })
        }
        Some("off") => off(),
        Some("status") => status(),
        _ => usage(),
    };
    std::process::exit(code);
}
