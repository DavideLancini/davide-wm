//! contacts' back end: the one address book (`model`, `store`), the numbers
//! it compares (`phone`).

pub mod model;
pub mod phone;
pub mod store;

pub use model::{Book, Contact, Fields, Record};
