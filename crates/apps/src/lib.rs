//! The desktop apps of the davide-wm session, which run inside the
//! compositor (`davide-wm`'s `apps.rs`) and draw with its GPU: the file
//! manager and the file chooser behind its portal (`files`), and tg, the
//! Telegram client. They share the Wayland client (`client`, a `Program` per app), drawing
//! (`canvas`, `glyphs`, `theme`), the keyboard, the text field and the
//! worker.

/// A warning in the journal, after the program's name.
#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { ::log::warn!(target: "apps", "{}: {}", $crate::program(), format_args!($($t)*)) };
}

/// The name this program was started as.
pub fn program() -> String {
    let arg = std::env::args_os().next().unwrap_or_default();
    std::path::Path::new(&arg).file_name().map_or_else(|| "apps".into(), |n| n.to_string_lossy().into_owned())
}

pub mod audio;
pub mod bus;
pub mod canvas;
pub mod chatkit;
pub mod chatui;
pub mod emoji;
pub mod client;
pub mod contacts;
pub mod files;
pub mod glyphs;
pub mod keyboard;
pub mod mail;
pub mod notes;
pub mod textedit;
pub mod tasks;
#[cfg(test)]
mod snapshots;
pub mod tg;
pub mod theme;
pub mod wa;
pub mod webp;
pub mod worker;
