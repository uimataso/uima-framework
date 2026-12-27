//! Test helpers any crate can use.
//!
//! # Examples
//!
//! Assertions; see [`Cases`] for a port's contract.
//!
//! ```
//! use uima_testing::{assert, check};
//!
//! let names = ["uima", "sowah"];
//! check!(names.len() == 2);
//! assert!(let [first, ..] = names);
//! check!(first == "uima");
//! ```
//!
//! # Clippy
//!
//! A failed `std::assert_eq!` prints the two values but not the expressions. So a
//! project bans `std::assert_eq!` and `std::assert_ne!` in its `clippy.toml`, as
//! U-CLIPPY-TOML in the framework's rules asks:
//!
//! ```toml
//! disallowed-macros = [
//!   { path = "std::assert_eq", reason = "U-CHECK: use uima_testing::check" },
//!   { path = "std::assert_ne", reason = "U-CHECK: use uima_testing::check" },
//! ]
//! ```
//!
//! `std::assert!` stays allowed, since code checks invariants with it and the lint
//! can't tell a test from the code. Tests still assert with this crate's `assert!`,
//! as U-CHECK asks.

mod case;

pub use assert2::{assert, check};

pub use crate::case::{CaseOutcome, Cases, Report};
