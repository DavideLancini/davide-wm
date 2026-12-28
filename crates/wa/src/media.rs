//! What a message carries besides text: a picture, a video, a voice note, a
//! file. The store keeps the descriptor (the media message as the sender made
//! it, with the keys and the address to download it later and the small JPEG
//! preview); the file itself is fetched only when somebody looks at it, and
//! kept under `media/`.

use base64::Engine as _;
use whatsapp_rust::waproto::protobuf::Message as _;
use whatsapp_rust::waproto::whatsapp as proto;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Video,
    /// WhatsApp sends a GIF as a looping video.
    Gif,
    Voice,
    Audio,
    Document,
    Sticker,
}

/// What the window needs to draw a media message, read from the descriptor.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub kind: Kind,
    pub size: u64,
    pub mime: String,
    /// The file's own name (documents); empty otherwise.
    pub name: String,
    pub seconds: u32,
    pub width: u32,
    pub height: u32,
    /// The inline JPEG preview.
    pub thumb: Vec<u8>,
    /// The voice note's levels, one byte each (0..=100).
    pub waveform: Vec<u8>,
    pub animated: bool,
    /// What the sender wrote under it.
    pub caption: String,
}

/// A JPEG as RGBA, at most `max` pixels on a side: decoded already shrunk
/// (by 2, 4 or 8, as far as `max` allows) and halved if still larger. A file
/// that does not decode is said so in the log.
pub fn jpeg_rgba(data: &[u8], max: usize) -> Option<(u32, u32, Vec<u8>)> {
    let mut img = jpeg::decode_min(data, max)
        .inspect_err(|e| {
            if data.starts_with(&[0xff, 0xd8]) {
                log::warn!(target: "wa", "JPEG of {} bytes not decoded: {e}", data.len());
            }
        })
        .ok()?;
    while img.width > max || img.height > max {
        img = jpeg::halve(&img);
    }
    Some((img.width as u32, img.height as u32, img.pixels))
}

/// The descriptor to store for `m`'s media, if it has one: the media message
/// alone, protobuf in base64.
pub fn extract(m: &proto::Message) -> String {
    use whatsapp_rust::wacore::proto_helpers::MessageExt;
    let m = m.get_base_message();
    let mut only = proto::Message::default();
    if m.image_message.is_set() {
        only.image_message = m.image_message.clone();
    } else if m.video_message.is_set() {
        only.video_message = m.video_message.clone();
    } else if m.ptv_message.is_set() {
        only.video_message = m.ptv_message.clone();
    } else if m.audio_message.is_set() {
        only.audio_message = m.audio_message.clone();
    } else if m.document_message.is_set() {
        only.document_message = m.document_message.clone();
    } else if m.sticker_message.is_set() {
        only.sticker_message = m.sticker_message.clone();
    } else {
        return String::new();
    }
    base64::engine::general_purpose::STANDARD_NO_PAD.encode(only.encode_to_vec())
}

fn decode(desc: &str) -> Option<proto::Message> {
    let bytes = base64::engine::general_purpose::STANDARD_NO_PAD.decode(desc).ok()?;
    proto::Message::decode_from_slice(&bytes).ok()
}

/// The descriptor's facts.
pub fn info(desc: &str) -> Option<Info> {
    let m = decode(desc)?;
    if m.image_message.is_set() {
        let i = &m.image_message;
        return Some(Info { caption: i.caption.clone().unwrap_or_default(), kind: Kind::Image, size: i.file_length.unwrap_or(0), mime: i.mimetype.clone().unwrap_or_default(), name: String::new(), seconds: 0, width: i.width.unwrap_or(0), height: i.height.unwrap_or(0), thumb: i.jpeg_thumbnail.clone().unwrap_or_default(), waveform: Vec::new(), animated: false });
    }
    if m.video_message.is_set() {
        let v = &m.video_message;
        let kind = if v.gif_playback.unwrap_or(false) { Kind::Gif } else { Kind::Video };
        return Some(Info { caption: v.caption.clone().unwrap_or_default(), kind, size: v.file_length.unwrap_or(0), mime: v.mimetype.clone().unwrap_or_default(), name: String::new(), seconds: v.seconds.unwrap_or(0), width: v.width.unwrap_or(0), height: v.height.unwrap_or(0), thumb: v.jpeg_thumbnail.clone().unwrap_or_default(), waveform: Vec::new(), animated: true });
    }
    if m.audio_message.is_set() {
        let a = &m.audio_message;
        let kind = if a.ptt.unwrap_or(false) { Kind::Voice } else { Kind::Audio };
        return Some(Info { kind, size: a.file_length.unwrap_or(0), mime: a.mimetype.clone().unwrap_or_default(), name: String::new(), seconds: a.seconds.unwrap_or(0), width: 0, height: 0, thumb: Vec::new(), waveform: a.waveform.clone().unwrap_or_default(), animated: false, caption: String::new() });
    }
    if m.document_message.is_set() {
        let d = &m.document_message;
        return Some(Info { caption: d.caption.clone().unwrap_or_default(), kind: Kind::Document, size: d.file_length.unwrap_or(0), mime: d.mimetype.clone().unwrap_or_default(), name: d.file_name.clone().unwrap_or_default(), seconds: 0, width: 0, height: 0, thumb: d.jpeg_thumbnail.clone().unwrap_or_default(), waveform: Vec::new(), animated: false });
    }
    if m.sticker_message.is_set() {
        let s = &m.sticker_message;
        return Some(Info { kind: Kind::Sticker, size: s.file_length.unwrap_or(0), mime: s.mimetype.clone().unwrap_or_default(), name: String::new(), seconds: 0, width: s.width.unwrap_or(0), height: s.height.unwrap_or(0), thumb: Vec::new(), waveform: Vec::new(), animated: s.is_animated.unwrap_or(false), caption: String::new() });
    }
    None
}

/// The extension a file of this kind and type gets in the cache.
pub fn extension(info: &Info) -> &'static str {
    let mime = info.mime.split(';').next().unwrap_or("").trim();
    match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "audio/ogg" | "audio/ogg; codecs=opus" => "ogg",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/aac" => "m4a",
        "application/pdf" => "pdf",
        _ => match info.kind {
            Kind::Image => "jpg",
            Kind::Video | Kind::Gif => "mp4",
            Kind::Voice | Kind::Audio => "ogg",
            Kind::Sticker => "webp",
            Kind::Document => "bin",
        },
    }
}

/// The name of the file in the cache: its own, else made from what it is.
pub fn file_name(info: &Info, id: &str) -> String {
    let clean = |s: &str| -> String { s.chars().map(|c| if c == '/' || c == '\0' || c.is_control() { '_' } else { c }).collect() };
    if !info.name.is_empty() && info.name != "." && info.name != ".." {
        return clean(&info.name);
    }
    let what = match info.kind {
        Kind::Image => "immagine",
        Kind::Video => "video",
        Kind::Gif => "gif",
        Kind::Voice => "vocale",
        Kind::Audio => "audio",
        Kind::Document => "file",
        Kind::Sticker => "sticker",
    };
    format!("{what}-{}.{}", clean(&id.chars().take(10).collect::<String>()), extension(info))
}

/// The media message of a descriptor, to download.
pub(crate) fn message(desc: &str) -> Option<proto::Message> {
    decode(desc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_descriptor_keeps_what_the_window_and_the_download_need() {
        let mut m = proto::Message::default();
        let mut img = proto::message::ImageMessage::default();
        img.mimetype = Some("image/jpeg".into());
        img.file_length = Some(1234);
        img.width = Some(640);
        img.height = Some(480);
        img.jpeg_thumbnail = Some(vec![1, 2, 3]);
        img.media_key = Some(vec![9; 32]);
        m.image_message = img.into();
        let d = extract(&m);
        let i = info(&d).unwrap();
        assert_eq!((i.kind, i.size, i.width, i.height, i.thumb.as_slice()), (Kind::Image, 1234, 640, 480, &[1u8, 2, 3][..]));
        assert_eq!(message(&d).unwrap().image_message.media_key.as_deref(), Some(&[9u8; 32][..]));
        assert_eq!(file_name(&i, "ABCDEFGHIJKLMN"), "immagine-ABCDEFGHIJ.jpg");
        assert_eq!(extract(&proto::Message::default()), "");
    }
}
