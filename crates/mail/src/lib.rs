//! mail's back end.

pub mod html;
pub mod mime;
pub mod model;
pub mod util;
pub mod config;
pub mod log;
pub mod secret;
pub mod store;
pub mod imap;
pub mod net;
#[cfg(test)]
mod mock;
pub mod smtp;
pub mod oauth;
pub mod compose;
