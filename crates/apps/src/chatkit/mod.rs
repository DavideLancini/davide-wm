//! chatkit: the one chat window of the session (ADR to come). tg, wa and the chat
//! apps after them are this module, dressed by a `ChatSkin` and fed by an
//! `Engine` adapter. Design: `docs/chatkit-design.md`.
#![allow(dead_code)]

pub mod engine;
pub mod model;
pub mod skin;
#[cfg(test)]
pub mod testing;
pub mod app;
pub mod draw;
pub mod service;
pub mod view;
pub mod store;
pub mod emojis;
pub mod strings;
