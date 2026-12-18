//! [`SqliteConfig`], a pool's size and limits.

use std::error::Error;
use std::fmt;
use std::time::Duration;

use uima_config::{Env, EnvError};
use uima_core::{Invalid, InvalidDuration, Newtype, parse_duration};

/// The longest timeout, `i32::MAX` milliseconds, which SQLite takes for
/// `busy_timeout`, and which keeps the pool's deadlines far from overflowing the
/// clock.
const MAX_TIMEOUT: Duration = Duration::from_millis(2_147_483_647);

uima_core::number!(
    /// How many connections a pool opens at most, from 1 to 1000.
    ///
    /// Reads run side by side on the pool's connections, and writes take turns, one at
    /// a time.
    pub MaxConnections, u32, range = 1..=1000
);

uima_core::duration!(
    /// How long a query waits for a free connection, within
    /// [`AcquireTimeout::MIN`]`..=`[`AcquireTimeout::MAX`].
    ///
    /// Longer than zero, or every acquire would fail, and at most `i32::MAX`
    /// milliseconds, about 24 days, as for [`BusyTimeout`].
    pub AcquireTimeout, range = Duration::from_nanos(1)..=MAX_TIMEOUT
);

uima_core::duration!(
    /// How long a write waits for another connection's write to end, within
    /// [`BusyTimeout::MIN`]`..=`[`BusyTimeout::MAX`].
    ///
    /// SQLite takes it in whole milliseconds, rounded up here, at most `i32::MAX`,
    /// about 24 days. Not zero, which SQLite takes as failing at once.
    pub BusyTimeout, range = Duration::from_nanos(1)..=MAX_TIMEOUT
);

/// The pool's size and limits.
#[derive(Debug, Clone)]
pub struct SqliteConfig {
    /// How many connections the pool opens at most.
    pub max_connections: MaxConnections,
    /// How long a query waits for a free connection.
    pub acquire_timeout: AcquireTimeout,
    /// How long a write, or a transaction's begin, waits for another connection's write
    /// to end.
    pub busy_timeout: BusyTimeout,
}

impl Default for SqliteConfig {
    fn default() -> Self {
        Self {
            max_connections: MaxConnections::new(10).expect("10 is in range"),
            acquire_timeout: AcquireTimeout::from_secs(5),
            busy_timeout: BusyTimeout::from_secs(5),
        }
    }
}

impl SqliteConfig {
    /// Reads `{prefix}_MAX_CONNECTIONS`, `{prefix}_ACQUIRE_TIMEOUT` and
    /// `{prefix}_BUSY_TIMEOUT`, each falling back to `self`'s value.
    ///
    /// The timeouts are lengths such as `5s`.
    ///
    /// # Errors
    ///
    /// Fails with [`EnvError`] when a variable is set to a value that doesn't parse.
    pub fn with_env(self, env: &Env, prefix: &str) -> Result<Self, EnvError> {
        Ok(Self {
            max_connections: env
                .var(&format!("{prefix}_MAX_CONNECTIONS"))
                .parse(parse_max_connections)
                .or(self.max_connections)?,
            acquire_timeout: env
                .var(&format!("{prefix}_ACQUIRE_TIMEOUT"))
                .parse(parse_timeout)
                .or(self.acquire_timeout)?,
            busy_timeout: env
                .var(&format!("{prefix}_BUSY_TIMEOUT"))
                .parse(parse_timeout)
                .or(self.busy_timeout)?,
        })
    }
}

/// `duration` in milliseconds, rounded up so a short timeout doesn't become zero.
pub(crate) fn whole_millis(duration: Duration) -> Duration {
    Duration::from_millis(
        u64::try_from(duration.as_nanos().div_ceil(1_000_000))
            .expect("a timeout is at most i32::MAX milliseconds"),
    )
}

/// Reads a whole number, then takes it as a [`MaxConnections`].
fn parse_max_connections(s: &str) -> Result<MaxConnections, InvalidValue<MaxConnections>> {
    let number: i64 = s.trim().parse().map_err(|_| InvalidValue::NotANumber)?;
    MaxConnections::try_from(number).map_err(InvalidValue::OutOfRange)
}

/// Reads a length, then takes it as a timeout of type `T`.
fn parse_timeout<T>(s: &str) -> Result<T, InvalidValue<T>>
where
    T: Newtype + TryFrom<Duration, Error = Invalid<T>>,
{
    let duration = parse_duration(s).map_err(InvalidValue::Duration)?;
    T::try_from(duration).map_err(InvalidValue::OutOfRange)
}

/// Why a value of type `T` was refused.
#[derive(Debug)]
enum InvalidValue<T: Newtype> {
    NotANumber,
    Duration(InvalidDuration),
    OutOfRange(Invalid<T>),
}

impl<T: Newtype> fmt::Display for InvalidValue<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotANumber => write!(f, "{} isn't a number", T::NAME),
            Self::Duration(error) => error.fmt(f),
            Self::OutOfRange(error) => error.fmt(f),
        }
    }
}

impl<T: Newtype + fmt::Debug> Error for InvalidValue<T> {}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;

    #[test]
    fn keeps_its_values_when_unset() {
        let start = SqliteConfig {
            max_connections: MaxConnections::new(3).unwrap(),
            acquire_timeout: AcquireTimeout::from_secs(9),
            busy_timeout: BusyTimeout::from_secs(7),
        };

        let config = start.clone().with_env(&Env::new(|_| None), "DB").unwrap();
        check!(config.max_connections == start.max_connections);
        check!(config.acquire_timeout == start.acquire_timeout);
        check!(config.busy_timeout == start.busy_timeout);
    }

    #[test]
    fn reads_each_value() {
        let env = Env::from_pairs([
            ("DB_MAX_CONNECTIONS", " 20 "),
            ("DB_ACQUIRE_TIMEOUT", "30s"),
            ("DB_BUSY_TIMEOUT", "500ms"),
        ]);

        let config = SqliteConfig::default().with_env(&env, "DB").unwrap();
        check!(config.max_connections.get() == 20);
        check!(config.acquire_timeout.get() == Duration::from_secs(30));
        check!(config.busy_timeout.get() == Duration::from_millis(500));
    }

    #[test]
    fn a_timeout_is_longer_than_zero_and_at_most_i32_max_milliseconds() {
        let longest = Duration::from_millis(2_147_483_647);
        for (min, max) in [
            (AcquireTimeout::MIN.get(), AcquireTimeout::MAX.get()),
            (BusyTimeout::MIN.get(), BusyTimeout::MAX.get()),
        ] {
            check!(min == Duration::from_nanos(1));
            check!(max == longest);
        }
    }

    #[test]
    fn rejects_a_value_out_of_its_range_or_that_doesnt_parse() {
        for (name, value, reason) in [
            (
                "DB_BUSY_TIMEOUT",
                "0",
                "BusyTimeout must be between 1ns and 24d 20h 31m 23s 647ms, received: 0s",
            ),
            (
                "DB_ACQUIRE_TIMEOUT",
                "24d 20h 31m 23s 648ms",
                "AcquireTimeout must be between 1ns and 24d 20h 31m 23s 647ms, received: 24d 20h 31m 23s 648ms",
            ),
            (
                "DB_MAX_CONNECTIONS",
                "0",
                "MaxConnections must be between 1 and 1000, received: 0",
            ),
            (
                "DB_MAX_CONNECTIONS",
                "1001",
                "MaxConnections must be between 1 and 1000, received: 1001",
            ),
            (
                "DB_MAX_CONNECTIONS",
                "many",
                "MaxConnections isn't a number",
            ),
            ("DB_MAX_CONNECTIONS", "1.5", "MaxConnections isn't a number"),
        ] {
            let error = SqliteConfig::default()
                .with_env(&Env::from_pairs([(name, value)]), "DB")
                .unwrap_err();
            check!(error.name() == name, "{value}");
            let refused = std::error::Error::source(&error).unwrap().to_string();
            check!(refused == reason, "{name} {value}");
        }

        for (name, value) in [("DB_ACQUIRE_TIMEOUT", "soon"), ("DB_BUSY_TIMEOUT", "-1s")] {
            let error = SqliteConfig::default()
                .with_env(&Env::from_pairs([(name, value)]), "DB")
                .unwrap_err();
            check!(error.name() == name);
        }
    }

    #[test]
    fn a_timeout_rounds_up_to_whole_milliseconds() {
        check!(whole_millis(Duration::from_nanos(1)) == Duration::from_millis(1));
        check!(whole_millis(Duration::from_micros(1500)) == Duration::from_millis(2));
        check!(whole_millis(Duration::from_millis(3)) == Duration::from_millis(3));
        check!(whole_millis(BusyTimeout::MAX.get()) == BusyTimeout::MAX.get());
    }

    #[test]
    fn defaults() {
        let config = SqliteConfig::default();
        check!(config.max_connections.get() == 10);
        check!(config.acquire_timeout.get() == Duration::from_secs(5));
        check!(config.busy_timeout.get() == Duration::from_secs(5));
    }
}
