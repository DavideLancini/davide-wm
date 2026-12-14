//! The desktop apps of the davide-wm session, each its own binary and
//! process (`src/bin`): davide-files, the file manager; davide-chooser, the
//! file chooser behind davide-wm's portal; davide-tg, the Telegram client.
//! They share the Wayland client (`client`, a `Program` per app), drawing
//! (`canvas`, `glyphs`, `theme`), the keyboard, the text field and the
//! worker.

/// A line on stderr, after the program's name.
#[macro_export]
macro_rules! log {
    ($($t:tt)*) => { eprintln!("{}: {}", $crate::program(), format_args!($($t)*)) };
}

/// The name this program was started as.
pub fn program() -> String {
    let arg = std::env::args_os().next().unwrap_or_default();
    std::path::Path::new(&arg).file_name().map_or_else(|| "apps".into(), |n| n.to_string_lossy().into_owned())
}

pub mod audio;
pub mod bus;
pub mod canvas;
pub mod emoji;
pub mod client;
pub mod files;
pub mod glyphs;
pub mod keyboard;
pub mod textedit;
pub mod tg;
pub mod theme;
pub mod webp;
pub mod worker;
