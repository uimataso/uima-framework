//! [`Ttl`], how long a lock is held unless extended.

use std::time::Duration;

uima_core::duration!(
    /// How long a lock is held unless extended, within [`Ttl::MIN`]`..=`[`Ttl::MAX`].
    ///
    /// The shortest is a second, long enough to extend a lease, through a slow store,
    /// before most of it passes. The longest is a year, so a lease's expiry can't
    /// overflow.
    ///
    /// A constant one comes from [`from_secs`](Self::from_secs), and one read from
    /// config from
    /// [`new`](Self::new).
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use uima_lock::Ttl;
    ///
    /// const PURGE_TTL: Ttl = Ttl::from_secs(30);
    ///
    /// assert_eq!(PURGE_TTL.get(), Duration::from_secs(30));
    /// assert!(Ttl::new(Duration::from_millis(10)).is_err());
    /// ```
    ///
    /// A constant out of range doesn't compile:
    ///
    /// ```compile_fail
    /// const TTL: uima_lock::Ttl = uima_lock::Ttl::from_secs(0);
    /// # let _ = TTL;
    /// ```
    pub Ttl, range = Duration::from_secs(1)..=Duration::from_secs(365 * 24 * 60 * 60)
);

#[cfg(test)]
mod tests {
    use uima_core::DurationErrorKind;
    use uima_testing::{assert, check};

    use super::*;

    #[test]
    fn new_takes_a_ttl_within_its_range_only() {
        let nanosecond = Duration::from_nanos(1);
        for ttl in [Ttl::MIN.get(), Ttl::MAX.get()] {
            assert!(let Ok(_) = Ttl::new(ttl), "{ttl:?}");
        }
        for ttl in [
            Duration::ZERO,
            Ttl::MIN.get() - nanosecond,
            Ttl::MAX.get() + nanosecond,
            Duration::MAX,
        ] {
            let error = Ttl::new(ttl).unwrap_err();
            check!(
                error.kind()
                    == &DurationErrorKind::OutOfRange {
                        received: ttl,
                        min: Ttl::MIN.get(),
                        max: Ttl::MAX.get(),
                    }
            );
        }

        check!(
            Ttl::new(Duration::ZERO).unwrap_err().to_string()
                == "Ttl must be between 1s and 365d, received: 0s"
        );
    }

    #[test]
    fn from_secs_takes_a_ttl_within_its_range_only() {
        const DAY: Ttl = Ttl::from_secs(24 * 60 * 60);
        check!(DAY.get() == Duration::from_secs(24 * 60 * 60));

        check!(std::panic::catch_unwind(|| Ttl::from_secs(0)).is_err());
    }
}
