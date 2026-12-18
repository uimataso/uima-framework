//! [`PostgresConfig`], a pool's size and limits.

use std::error::Error;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use uima_config::{Env, EnvError};
use uima_core::{Invalid, InvalidDuration, Newtype, parse_duration};

use crate::MaxConnections;

/// The longest timeout, `i32::MAX` milliseconds, which Postgres takes for
/// `lock_timeout`, and which keeps the pool's deadlines far from overflowing the
/// clock.
const MAX_TIMEOUT: Duration = Duration::from_millis(2_147_483_647);

uima_core::duration!(
    /// How long a query waits for a free connection, and each step of connecting waits
    /// for the server, within [`AcquireTimeout::MIN`]`..=`[`AcquireTimeout::MAX`].
    ///
    /// Longer than zero, or every acquire would fail, and at most `i32::MAX`
    /// milliseconds, about 24 days, as for [`LockTimeout`].
    pub AcquireTimeout, range = Duration::from_nanos(1)..=MAX_TIMEOUT
);

uima_core::duration!(
    /// How long a statement waits for a row or table lock, within
    /// [`LockTimeout::MIN`]`..=`[`LockTimeout::MAX`].
    ///
    /// Postgres takes it in whole milliseconds, rounded up here, at most `i32::MAX`,
    /// about 24 days. Zero waits forever, as in Postgres.
    pub LockTimeout, range = Duration::ZERO..=MAX_TIMEOUT
);

/// The pool's size and limits.
#[derive(Debug, Clone)]
pub struct PostgresConfig {
    /// How many connections the pool opens at most.
    pub max_connections: MaxConnections,
    /// How long a query waits for a free connection, and each step of connecting waits
    /// for the server.
    pub acquire_timeout: AcquireTimeout,
    /// How long a statement waits for a row or table lock.
    pub lock_timeout: LockTimeout,
}

impl Default for PostgresConfig {
    fn default() -> Self {
        Self {
            max_connections: MaxConnections::new(10).expect("10 is in range"),
            acquire_timeout: AcquireTimeout::from_secs(5),
            lock_timeout: LockTimeout::from_secs(2),
        }
    }
}

impl PostgresConfig {
    /// Reads `{prefix}_MAX_CONNECTIONS`, `{prefix}_ACQUIRE_TIMEOUT` and
    /// `{prefix}_LOCK_TIMEOUT`, each falling back to `self`'s value.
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
                .parse(MaxConnections::from_str)
                .or(self.max_connections)?,
            acquire_timeout: env
                .var(&format!("{prefix}_ACQUIRE_TIMEOUT"))
                .parse(parse_timeout)
                .or(self.acquire_timeout)?,
            lock_timeout: env
                .var(&format!("{prefix}_LOCK_TIMEOUT"))
                .parse(parse_timeout)
                .or(self.lock_timeout)?,
        })
    }
}

/// Reads a length, then takes it as a timeout of type `T`.
fn parse_timeout<T>(s: &str) -> Result<T, InvalidTimeout<T>>
where
    T: Newtype + TryFrom<Duration, Error = Invalid<T>>,
{
    let duration = parse_duration(s).map_err(InvalidTimeout::Duration)?;
    T::try_from(duration).map_err(InvalidTimeout::OutOfRange)
}

/// `duration` in milliseconds, rounded up so a short timeout doesn't become zero.
pub(crate) fn whole_millis(duration: Duration) -> u128 {
    duration.as_nanos().div_ceil(1_000_000)
}

/// Why a timeout of type `T` was refused.
#[derive(Debug)]
enum InvalidTimeout<T: Newtype> {
    Duration(InvalidDuration),
    OutOfRange(Invalid<T>),
}

impl<T: Newtype> fmt::Display for InvalidTimeout<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duration(error) => error.fmt(f),
            Self::OutOfRange(error) => error.fmt(f),
        }
    }
}

impl<T: Newtype + fmt::Debug> Error for InvalidTimeout<T> {}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;

    #[test]
    fn keeps_its_values_when_unset() {
        let start = PostgresConfig {
            max_connections: MaxConnections::new(3).unwrap(),
            acquire_timeout: AcquireTimeout::from_secs(9),
            lock_timeout: LockTimeout::from_secs(7),
        };

        let config = start.clone().with_env(&Env::new(|_| None), "DB").unwrap();
        check!(config.max_connections == start.max_connections);
        check!(config.acquire_timeout == start.acquire_timeout);
        check!(config.lock_timeout == start.lock_timeout);
    }

    #[test]
    fn reads_each_value() {
        let env = Env::from_pairs([
            ("DB_MAX_CONNECTIONS", "20"),
            ("DB_ACQUIRE_TIMEOUT", "30s"),
            ("DB_LOCK_TIMEOUT", "500ms"),
        ]);

        let config = PostgresConfig::default().with_env(&env, "DB").unwrap();
        check!(config.max_connections.get() == 20);
        check!(config.acquire_timeout.get() == Duration::from_secs(30));
        check!(config.lock_timeout.get() == Duration::from_millis(500));
    }

    #[test]
    fn a_timeout_is_at_most_i32_max_milliseconds_and_only_a_lock_timeout_can_be_zero() {
        let longest = Duration::from_millis(2_147_483_647);
        check!(AcquireTimeout::MIN.get() == Duration::from_nanos(1));
        check!(AcquireTimeout::MAX.get() == longest);
        check!(LockTimeout::MIN.get() == Duration::ZERO);
        check!(LockTimeout::MAX.get() == longest);
    }

    #[test]
    fn takes_a_zero_lock_timeout() {
        let env = Env::from_pairs([("DB_LOCK_TIMEOUT", "0")]);

        let config = PostgresConfig::default().with_env(&env, "DB").unwrap();
        check!(config.lock_timeout.get() == Duration::ZERO);
    }

    #[test]
    fn rejects_a_timeout_out_of_its_range() {
        for (name, value, reason) in [
            (
                "DB_ACQUIRE_TIMEOUT",
                "0",
                "AcquireTimeout must be between 1ns and 24d 20h 31m 23s 647ms, received: 0s",
            ),
            (
                "DB_ACQUIRE_TIMEOUT",
                "24d 20h 31m 23s 648ms",
                "AcquireTimeout must be between 1ns and 24d 20h 31m 23s 647ms, received: 24d 20h 31m 23s 648ms",
            ),
            (
                "DB_LOCK_TIMEOUT",
                "25d",
                "LockTimeout must be between 0s and 24d 20h 31m 23s 647ms, received: 25d",
            ),
        ] {
            let error = PostgresConfig::default()
                .with_env(&Env::from_pairs([(name, value)]), "DB")
                .unwrap_err();
            check!(error.name() == name, "{value}");
            let refused = std::error::Error::source(&error).unwrap().to_string();
            check!(refused == reason, "{name} {value}");
        }

        let env = Env::from_pairs([
            ("DB_ACQUIRE_TIMEOUT", "24d 20h 31m 23s 647ms"),
            ("DB_LOCK_TIMEOUT", "24d 20h 31m 23s 647ms"),
        ]);
        let config = PostgresConfig::default().with_env(&env, "DB").unwrap();
        check!(config.acquire_timeout == AcquireTimeout::MAX);
        check!(config.lock_timeout == LockTimeout::MAX);
    }

    #[test]
    fn rejects_a_value_that_doesnt_parse() {
        for (name, value) in [
            ("DB_MAX_CONNECTIONS", "many"),
            ("DB_MAX_CONNECTIONS", "0"),
            ("DB_ACQUIRE_TIMEOUT", "soon"),
            ("DB_LOCK_TIMEOUT", "-1s"),
        ] {
            let error = PostgresConfig::default()
                .with_env(&Env::from_pairs([(name, value)]), "DB")
                .unwrap_err();
            check!(error.name() == name);
        }
    }

    #[test]
    fn defaults() {
        let config = PostgresConfig::default();
        check!(config.max_connections.get() == 10);
        check!(config.acquire_timeout.get() == Duration::from_secs(5));
        check!(config.lock_timeout.get() == Duration::from_secs(2));
    }
}
