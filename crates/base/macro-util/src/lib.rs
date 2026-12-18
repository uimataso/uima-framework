//! What the framework's proc macro crates share, so that their macros take
//! attributes and report errors the same way.
//!
//! An app has no use for it.
//!
//! A helper belongs here when two macro crates use it, or when it is a convention
//! every macro follows, such as `crate = path`. What only one macro knows stays in
//! its crate.

pub mod attr;
mod error;
pub mod input;

pub use crate::error::Errors;
