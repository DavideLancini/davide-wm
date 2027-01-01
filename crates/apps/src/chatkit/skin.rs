//! What makes one chat app look and be named as its service: the colours and
//! the names. The neutral ground (`theme::BG`, `PANEL`, `LINE`, `FIELD`) is the
//! same in every chat.

use crate::canvas::Color;
use crate::theme::{self, rgb};

#[derive(Clone, Copy)]
pub struct ChatColours {
    /// Badges, the composer's outline, "typing…", the quote's bar.
    pub accent: Color,
    /// The chosen chat and folder.
    pub selected: Color,
    pub bubble_out: Color,
    /// A selected message's bubble.
    pub bubble_selected: Color,
    /// Faint text on an outgoing bubble.
    pub dim_out: Color,
    /// Links on an outgoing bubble.
    pub link_out: Color,
    /// Selected text.
    pub mark: Color,
    /// The ticks of a message that was read.
    pub tick_read: Color,
    /// A reaction chip under an incoming and under an outgoing message.
    pub chip_in: Color,
    pub chip_out: Color,
}

pub struct ChatSkin {
    /// The log target and the short name: "tg", "wa".
    pub id: &'static str,
    /// The Wayland app id.
    pub app_id: &'static str,
    pub title: &'static str,
    /// What notifications are sent under.
    pub notify_name: &'static str,
    /// The session bus name and object path.
    pub bus: (&'static str, &'static str),
    /// The pairing screen's title and its instruction (for engines with a code to scan).
    pub pairing: (&'static str, &'static str),
    pub colours: ChatColours,
}

pub const TELEGRAM: ChatSkin = ChatSkin {
    id: "tg",
    app_id: "davide-tg",
    title: "Telegram",
    notify_name: "Telegram Beta",
    bus: ("net.lancini.DavideTg", "/net/lancini/DavideTg"),
    pairing: ("", ""),
    colours: ChatColours { accent: theme::ACCENT, selected: theme::SELECTED, bubble_out: theme::BUBBLE_OUT, bubble_selected: theme::BUBBLE_SELECTED, dim_out: theme::DIM_OUT, link_out: theme::LINK_OUT, mark: rgb(0x5b8fd6), tick_read: theme::ACCENT, chip_in: theme::CHIP_IN, chip_out: theme::CHIP_OUT },
};

pub const WHATSAPP: ChatSkin = ChatSkin {
    id: "wa",
    app_id: "davide-wa",
    title: "WhatsApp",
    notify_name: "WhatsApp Beta",
    bus: ("net.lancini.DavideWa", "/net/lancini/DavideWa"),
    pairing: ("Collega WhatsApp", "Telefono → Impostazioni → Dispositivi collegati → Collega un dispositivo"),
    colours: ChatColours { accent: rgb(0x25d366), selected: rgb(0x1f4a3c), bubble_out: rgb(0x005c4b), bubble_selected: rgb(0x0a7a63), dim_out: rgb(0x9fd3c3), link_out: rgb(0xdcf8c6), mark: rgb(0x2f9e7d), tick_read: theme::ACCENT, chip_in: theme::CHIP_IN, chip_out: rgb(0x1f7a66) },
};
