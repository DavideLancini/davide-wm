//! Pure WFD/RTSP logic: message parsing and payload construction.
//!
//! Everything here is free of I/O so it can be unit-tested; the socket work
//! lives in `main.rs`.

/// The RTP payload type MPEG-TS is carried under (RFC 2250).
pub const PT_MP2T: u8 = 33;

/// An RTSP message split into its first line, headers and body.
#[derive(Debug, PartialEq)]
pub struct Msg {
    pub line: String,
    pub cseq: String,
    /// The full header block: SETUP carries its Transport here, not in the body.
    pub head: String,
    pub body: String,
}

impl Msg {
    pub fn method(&self) -> &str {
        self.line.split(' ').next().unwrap_or("")
    }

    pub fn is_reply(&self) -> bool {
        self.line.starts_with("RTSP/1.0")
    }
}

/// Splits a raw RTSP message. Returns `None` when the header block is absent.
pub fn parse(raw: &str) -> Option<Msg> {
    let (head, body) = raw.split_once("\r\n\r\n")?;
    let line = head.lines().next().unwrap_or("").trim().to_string();
    let cseq = header(head, "CSeq").unwrap_or_else(|| "1".to_string());
    Some(Msg { line, cseq, head: head.to_string(), body: body.to_string() })
}

/// Reads one header value, case-insensitively.
pub fn header(head: &str, name: &str) -> Option<String> {
    let want = name.to_ascii_lowercase();
    head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        (k.trim().to_ascii_lowercase() == want).then(|| v.trim().to_string())
    })
}

/// How many bytes the body of a message should hold, per `Content-Length`.
pub fn content_length(head: &str) -> usize {
    header(head, "Content-Length").and_then(|v| v.trim().parse().ok()).unwrap_or(0)
}

/// Extracts the RTP port the sink wants from `wfd_client_rtp_ports`.
///
/// The sink reports it as `RTP/AVP/UDP;unicast <rtp> <rtcp> mode=play`, and
/// this TV sends `0` for the RTCP port.
pub fn rtp_port(body: &str) -> Option<u16> {
    let line = body.lines().find(|l| l.starts_with("wfd_client_rtp_ports"))?;
    let rest = line.split_once(':')?.1;
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Extracts `client_port` from a SETUP's Transport header.
pub fn setup_port(head: &str) -> Option<u16> {
    let t = header(head, "Transport")?;
    let at = t.find("client_port=")? + "client_port=".len();
    let digits: String = t[at..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Length of one MPEG-TS packet.
pub const TS_PACKET: usize = 188;
/// TS sync byte that opens every packet.
pub const TS_SYNC: u8 = 0x47;

/// Reads the PCR out of a TS packet, in 90 kHz units.
///
/// RFC 2250 wants the RTP timestamp for MP2T derived from the stream's own
/// clock rather than from the wall clock at send time: a single video frame
/// spans roughly 25 datagrams, and stamping each with its send time tells the
/// sink they are 25 distinct presentation instants, which it renders as
/// stutter even when the packet rate is perfectly even.
///
/// The PCR lives in the adaptation field as a 33-bit base on the 90 kHz clock
/// plus a 9-bit 27 MHz extension, which is dropped here.
pub fn pcr_90khz(pkt: &[u8]) -> Option<u32> {
    if pkt.len() < TS_PACKET || pkt[0] != TS_SYNC {
        return None;
    }
    // adaptation_field_control occupies bits 5-4 of byte 3; bit 5 means the
    // adaptation field is present.
    if pkt[3] & 0x20 == 0 {
        return None;
    }
    let af_len = pkt[4] as usize;
    if af_len < 7 {
        return None; // too short to hold a PCR
    }
    // PCR_flag is bit 4 of the adaptation field's own flags byte.
    if pkt[5] & 0x10 == 0 {
        return None;
    }
    let b = &pkt[6..12];
    let base = (u64::from(b[0]) << 25)
        | (u64::from(b[1]) << 17)
        | (u64::from(b[2]) << 9)
        | (u64::from(b[3]) << 1)
        | u64::from(b[4] >> 7);
    Some((base & 0xFFFF_FFFF) as u32)
}

/// Finds the newest PCR in a datagram, scanning its TS packets in order.
pub fn last_pcr(buf: &[u8]) -> Option<u32> {
    buf.chunks(TS_PACKET).filter_map(pcr_90khz).next_back()
}

/// Builds a 12-byte RTP header.
///
/// `seq` wraps at 16 bits and `ts` runs on the 90 kHz clock MPEG-TS uses.
pub fn rtp_header(seq: u16, ts: u32, ssrc: u32) -> [u8; 12] {
    let mut h = [0u8; 12];
    h[0] = 0x80; // version 2, no padding, no extension, no CSRCs
    h[1] = PT_MP2T;
    h[2..4].copy_from_slice(&seq.to_be_bytes());
    h[4..8].copy_from_slice(&ts.to_be_bytes());
    h[8..12].copy_from_slice(&ssrc.to_be_bytes());
    h
}

/// The mode pinned in M4: CEA bit 7, 1920x1080p30.
pub const SINK_W: u32 = 1920;
pub const SINK_H: u32 = 1080;

/// VAAPI filter that fits a `w`x`h` output into the sink's 16:9 mode with
/// black bars, instead of letting the sink stretch it; `None` when it already
/// matches. Both stages stay on the GPU, and `format=nv12` is what the encoder
/// needs: without it avcodec_open2 finds no usable profile.
pub fn letterbox_filter(w: u32, h: u32) -> Option<String> {
    if (w, h) == (SINK_W, SINK_H) || w == 0 || h == 0 {
        return None;
    }
    // Largest even size with the output's aspect that fits the sink mode.
    let (w, h) = (w as u64, h as u64);
    let (fw, fh) = if w * SINK_H as u64 > h * SINK_W as u64 {
        (SINK_W, (SINK_W as u64 * h / w) as u32 & !1)
    } else {
        ((SINK_H as u64 * w / h) as u32 & !1, SINK_H)
    };
    let (x, y) = ((SINK_W - fw) / 2, (SINK_H - fh) / 2);
    Some(format!(
        "scale_vaapi=w={fw}:h={fh}:format=nv12,pad_vaapi=w={SINK_W}:h={SINK_H}:x={x}:y={y}"
    ))
}

/// The capability set we pin for the session (M4).
///
/// `presentation_URL` must carry the path the sink will then SETUP. Announcing
/// a URL whose path is not actually served is what makes
/// gnome-network-displays hang: it serves `/wfd1.0` while announcing
/// `/wfd1.0/streamid=0`, so gst-rtsp-server answers "media not found" and
/// then stays silent until the sink times out.
pub fn m4_params(go_ip: &str, rtsp_port: u16, rtp: u16) -> String {
    format!(
        "wfd_video_formats: 00 00 01 08 00000080 00000000 00000000 00 0000 0000 00 none none\r\n\
         wfd_audio_codecs: AAC 00000001 00\r\n\
         wfd_presentation_URL: rtsp://{go_ip}:{rtsp_port}/wfd1.0/streamid=0 none\r\n\
         wfd_client_rtp_ports: RTP/AVP/UDP;unicast {rtp} 0 mode=play\r\n"
    )
}

/// The Transport header we answer a SETUP with.
pub fn setup_transport(client: u16, server: u16) -> String {
    format!(
        "Transport: RTP/AVP/UDP;unicast;client_port={}-{};server_port={}-{}\r\n",
        client,
        client + 1,
        server,
        server + 1
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterbox_keeps_the_aspect_ratio() {
        // The 3:2 panel: pillarboxed, 150 px each side.
        assert_eq!(
            letterbox_filter(2160, 1440).unwrap(),
            "scale_vaapi=w=1620:h=1080:format=nv12,pad_vaapi=w=1920:h=1080:x=150:y=0"
        );
        // Wider than 16:9: letterboxed top and bottom.
        assert_eq!(
            letterbox_filter(3440, 1440).unwrap(),
            "scale_vaapi=w=1920:h=802:format=nv12,pad_vaapi=w=1920:h=1080:x=0:y=139"
        );
        // Already 16:9 at another size: scaled, no bars.
        assert_eq!(
            letterbox_filter(2560, 1440).unwrap(),
            "scale_vaapi=w=1920:h=1080:format=nv12,pad_vaapi=w=1920:h=1080:x=0:y=0"
        );
        assert_eq!(letterbox_filter(1920, 1080), None);
    }

    #[test]
    fn parses_a_request() {
        let raw = "SETUP rtsp://10.42.0.1/wfd1.0/streamid=0 RTSP/1.0\r\n\
                   CSeq: 2\r\nTransport: RTP/AVP;unicast;client_port=15550-15551\r\n\r\n";
        let m = parse(raw).unwrap();
        assert_eq!(m.method(), "SETUP");
        assert_eq!(m.cseq, "2");
        assert!(!m.is_reply());
        // The Transport header must survive parsing: the sink's RTP port is
        // read from it, and reading the body instead silently keeps the default.
        assert_eq!(setup_port(&m.head), Some(15550));
    }

    #[test]
    fn parses_a_reply_with_body() {
        let raw = "RTSP/1.0 200 OK\r\nCSeq: 3\r\nContent-Length: 12\r\n\r\nhello world!";
        let m = parse(raw).unwrap();
        assert!(m.is_reply());
        assert_eq!(m.body, "hello world!");
    }

    #[test]
    fn headers_are_case_insensitive() {
        let head = "SETUP x RTSP/1.0\r\ncseq: 9\r\nTRANSPORT: RTP/AVP";
        assert_eq!(header(head, "CSeq").as_deref(), Some("9"));
        assert_eq!(header(head, "transport").as_deref(), Some("RTP/AVP"));
        assert_eq!(header(head, "Missing"), None);
    }

    #[test]
    fn reads_content_length() {
        assert_eq!(content_length("X\r\nContent-Length: 205"), 205);
        assert_eq!(content_length("X\r\nCSeq: 1"), 0);
    }

    #[test]
    fn reads_the_sinks_rtp_port() {
        // Verbatim from this TV; note the RTCP port of 0.
        let body = "wfd_client_rtp_ports: RTP/AVP/UDP;unicast 15550 0 mode=play\r\n\
                    wfd_audio_codecs: AAC 00000007 00\r\n";
        assert_eq!(rtp_port(body), Some(15550));
    }

    #[test]
    fn missing_rtp_port_is_none() {
        assert_eq!(rtp_port("wfd_audio_codecs: AAC 00000007 00\r\n"), None);
    }

    #[test]
    fn reads_setup_client_port() {
        let head = "SETUP x RTSP/1.0\r\nTransport: RTP/AVP;unicast;client_port=15550-15551";
        assert_eq!(setup_port(head), Some(15550));
        assert_eq!(setup_port("SETUP x RTSP/1.0\r\nCSeq: 1"), None);
    }

    #[test]
    fn rtp_header_is_well_formed() {
        let h = rtp_header(0x1234, 0xDEADBEEF, 0x4D495241);
        assert_eq!(h[0], 0x80);
        assert_eq!(h[1], PT_MP2T);
        assert_eq!(&h[2..4], &[0x12, 0x34]);
        assert_eq!(&h[4..8], &[0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(&h[8..12], &[0x4D, 0x49, 0x52, 0x41]);
    }

    #[test]
    fn m4_announces_the_path_the_sink_will_setup() {
        let p = m4_params("10.42.0.1", 7236, 15550);
        assert!(p.contains("rtsp://10.42.0.1:7236/wfd1.0/streamid=0"));
        assert!(p.contains("unicast 15550 0 mode=play"));
    }

    /// Builds a TS packet carrying `pcr` in its adaptation field.
    fn ts_with_pcr(pcr: u64) -> Vec<u8> {
        let mut p = vec![0u8; TS_PACKET];
        p[0] = TS_SYNC;
        p[3] = 0x20; // adaptation field present
        p[4] = 7; // adaptation field length
        p[5] = 0x10; // PCR_flag
        p[6] = (pcr >> 25) as u8;
        p[7] = (pcr >> 17) as u8;
        p[8] = (pcr >> 9) as u8;
        p[9] = (pcr >> 1) as u8;
        p[10] = ((pcr & 1) << 7) as u8;
        p
    }

    #[test]
    fn reads_a_pcr() {
        assert_eq!(pcr_90khz(&ts_with_pcr(123_456)), Some(123_456));
        assert_eq!(pcr_90khz(&ts_with_pcr(0)), Some(0));
    }

    #[test]
    fn ignores_packets_without_a_pcr() {
        let mut p = ts_with_pcr(99);
        p[5] = 0; // clear PCR_flag
        assert_eq!(pcr_90khz(&p), None);

        let mut q = ts_with_pcr(99);
        q[3] = 0x10; // no adaptation field
        assert_eq!(pcr_90khz(&q), None);

        let mut r = ts_with_pcr(99);
        r[0] = 0x00; // lost sync
        assert_eq!(pcr_90khz(&r), None);

        assert_eq!(pcr_90khz(&[TS_SYNC; 10]), None); // truncated
    }

    #[test]
    fn last_pcr_takes_the_newest_in_the_datagram() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&ts_with_pcr(1000));
        buf.extend_from_slice(&vec![0u8; TS_PACKET]); // no PCR here
        buf.extend_from_slice(&ts_with_pcr(4000));
        assert_eq!(last_pcr(&buf), Some(4000));
    }

    #[test]
    fn last_pcr_is_none_without_any() {
        assert_eq!(last_pcr(&vec![0u8; TS_PACKET * 3]), None);
    }

    #[test]
    fn setup_transport_pairs_the_ports() {
        let t = setup_transport(15550, 15550);
        assert!(t.contains("client_port=15550-15551"));
        assert!(t.contains("server_port=15550-15551"));
    }
}
