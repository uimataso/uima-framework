//! Timestamps, lengths of time and a clock for every app, on jiff.
//!
//! # Examples
//!
//! ```
//! use std::time::Duration;
//!
//! use uima_time::TimestampExt as _;
//! use uima_time::jiff::Timestamp;
//!
//! let joined: Timestamp = "2026-01-01T00:00:00Z".parse()?;
//! let now = joined + Duration::from_secs(90);
//! assert_eq!(now.saturating_duration_since(joined), Duration::from_secs(90));
//! assert_eq!(joined.checked_duration_since(now), None);
//! # Ok::<_, uima_time::jiff::Error>(())
//! ```
//!
//! # Timestamps and durations
//!
//! A point in time is a [`jiff::Timestamp`] and a length of time is a
//! [`std::time::Duration`]. A timestamp plus or minus a `Duration` is jiff's own;
//! [`TimestampExt`] gives the `Duration` between two timestamps.
//!
//! # Features
//!
//! - `testing`: adds the `testing` module and the `contract` every [`Clock`]
//!   passes.
//! - `serde`: turns on jiff's, and adds the `serde` module.
//! - `tzdb-bundle-always`: turns on jiff's, for an image without
//!   `/usr/share/zoneinfo`.
//!
//! # Clippy
//!
//! The time rules hold only if code can't go around this crate, so a project bans
//! reading the time other than from a [`Clock`], waiting or measuring other than on
//! tokio's clock, and a point or length of time in another type, in its
//! `clippy.toml`, as U-CLIPPY-TOML in the framework's rules asks:
//!
//! ```toml
//! disallowed-methods = [
//!   { path = "jiff::Timestamp::now", reason = "U-CLOCK: read the time from a Clock" },
//!   { path = "jiff::ZonedDateTime::now", reason = "U-CLOCK: read the time from a Clock" },
//!   { path = "std::time::SystemTime::now", reason = "U-CLOCK: read the time from a Clock" },
//!   { path = "std::time::SystemTime::elapsed", reason = "U-CLOCK: read the time from a Clock" },
//!   { path = "std::thread::sleep", reason = "U-TOKIO-TIME: wait with tokio::time::sleep" },
//! ]
//!
//! disallowed-types = [
//!   { path = "std::time::Instant", reason = "U-TOKIO-TIME: measure with tokio::time::Instant" },
//!   { path = "std::time::SystemTime", reason = "U-TIME-TYPES: use jiff::Timestamp for a point in time" },
//!   { path = "jiff::SignedDuration", reason = "U-TIME-TYPES: use std::time::Duration for a length" },
//!   { path = "jiff::Span", reason = "U-TIME-TYPES: use std::time::Duration for a length" },
//! ]
//! ```

mod clock;
#[cfg(feature = "serde")]
pub mod serde;
#[cfg(feature = "testing")]
pub mod testing;
mod timestamp;
mod zone;

pub use jiff;

#[cfg(feature = "testing")]
pub use crate::clock::contract;
pub use crate::clock::{Clock, HasClock, SystemClock};
pub use crate::timestamp::TimestampExt;
pub use crate::zone::{InvalidTimeZone, NamedTimeZone};

#[cfg(all(test, feature = "tzdb-bundle-always"))]
mod tests {
    use jiff::tz::TimeZoneDatabase;
    use uima_testing::check;

    // For an image without `/usr/share/zoneinfo`.
    #[test]
    fn the_tzdb_bundle_feature_puts_the_zones_in_the_binary() {
        check!(TimeZoneDatabase::bundled().get("Asia/Taipei").is_ok());
    }
}
