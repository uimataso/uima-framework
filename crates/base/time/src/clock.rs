use jiff::{RoundMode, Timestamp, TimestampRound, Unit};

/// Where the app gets the current time.
///
/// The app reads it from its context, so a test can set the time with a
/// `testing::SimulatedClock`.
///
/// ```
/// use uima_time::jiff::Timestamp;
/// use uima_time::{Clock as _, HasClock, SystemClock};
///
/// #[derive(uima_port_macro::HasPort)]
/// struct Ctx {
///     #[has_port(Clock)]
///     clock: SystemClock,
/// }
///
/// fn stamp(ctx: &impl HasClock) -> Timestamp {
///     ctx.clock().now()
/// }
///
/// assert!(stamp(&Ctx { clock: SystemClock }) <= Timestamp::now());
/// ```
///
/// `now` is to the microsecond, the precision Postgres stores, so a time saved and
/// read back is equal to the one the app has.
#[uima_port_macro::has_port]
pub trait Clock: Send + Sync {
    /// The current time, to the microsecond.
    ///
    /// # Panics
    ///
    /// An implementation may panic, as [`SystemClock`] does for a system clock outside
    /// jiff's range.
    fn now(&self) -> Timestamp;
}

/// The system's clock.
///
/// # Panics
///
/// Its `now` panics when the system clock is set outside jiff's range, past the
/// year 9999.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    #[expect(
        clippy::disallowed_methods,
        reason = "U-CLOCK: SystemClock is the Clock that reads the system's time"
    )]
    fn now(&self) -> Timestamp {
        to_micros(Timestamp::now())
    }
}

/// `ts` without what's below a microsecond, toward the past, before 1970 too.
pub(crate) fn to_micros(ts: Timestamp) -> Timestamp {
    let micros = TimestampRound::new()
        .smallest(Unit::Microsecond)
        .mode(RoundMode::Floor);
    ts.round(micros)
        .expect("flooring to a microsecond stays in range")
}

/// The cases a [`Clock`] passes, run by each adapter.
#[cfg(feature = "testing")]
pub mod contract {
    use uima_testing::{Cases, Report, check};

    use super::*;

    /// How many times a case reads the clock, so a clock that keeps nanoseconds shows
    /// them on some read, even one that lands on a whole microsecond now and then.
    const READS: usize = 100;

    /// Runs every case, each on its own clock from `isolated`.
    ///
    /// # Panics
    ///
    /// When any case fails, once every case has run, listing each failed one.
    pub async fn run_all<C: HasClock>(isolated: impl AsyncFn() -> C) {
        report_all(isolated).await.assert_all_passed();
    }

    /// Runs every case as [`run_all`] does, and reports each one's outcome rather than
    /// failing.
    pub(crate) async fn report_all<C: HasClock>(isolated: impl AsyncFn() -> C) -> Report {
        let mut cases = Cases::new(&isolated);
        cases.run(now_is_to_the_microsecond).await;
        cases.into_report()
    }

    async fn now_is_to_the_microsecond<C: HasClock>(ctx: &C) {
        let finer = (0..READS)
            .map(|_| ctx.clock().now())
            .find(|now| now.subsec_nanosecond() % 1000 != 0);

        check!(finer == None);
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;

    #[test]
    fn a_clock_can_be_shared_across_threads() {
        fn shareable<T: Send + Sync + ?Sized>() {}

        shareable::<dyn Clock>();
    }

    #[test]
    #[expect(
        clippy::disallowed_methods,
        reason = "U-CLOCK: SystemClock's test compares it with the system's time"
    )]
    fn system_now_is_to_the_microsecond() {
        let now = SystemClock.now();

        check!(now.subsec_nanosecond() % 1000 == 0);
        check!(now.duration_until(Timestamp::now()).as_secs() < 5);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn the_system_clock_passes_the_contract() {
        contract::run_all(async || SystemClock).await;
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn the_contract_fails_a_clock_finer_than_a_microsecond() {
        struct Nanos;

        impl Clock for Nanos {
            fn now(&self) -> Timestamp {
                SystemClock.now() + std::time::Duration::from_nanos(1)
            }
        }

        let report = contract::report_all(async || Nanos).await;

        check!(report.failed() == ["now_is_to_the_microsecond"]);
    }

    #[cfg(feature = "testing")]
    #[tokio::test]
    async fn run_all_panics_on_a_clock_finer_than_a_microsecond() {
        struct Nanos;

        impl Clock for Nanos {
            fn now(&self) -> Timestamp {
                SystemClock.now() + std::time::Duration::from_nanos(1)
            }
        }

        let ran = tokio::spawn(contract::run_all(async || Nanos)).await;

        check!(ran.is_err_and(|error| error.is_panic()));
    }

    #[test]
    fn to_micros_drops_only_the_nanoseconds() {
        let ts = Timestamp::new(1_767_225_600, 123_456_789).unwrap();

        check!(to_micros(ts) == Timestamp::new(1_767_225_600, 123_456_000).unwrap());
        check!(to_micros(Timestamp::MIN) == Timestamp::MIN);
        check!(
            to_micros(Timestamp::new(-1, -1_999).unwrap()) == Timestamp::new(-1, -2_000).unwrap()
        );
        check!(
            to_micros(Timestamp::MAX)
                == Timestamp::new(Timestamp::MAX.as_second(), 999_999_000).unwrap()
        );
    }

    #[test]
    fn a_context_gets_the_clock_through_has_clock() {
        #[derive(uima_port_macro::HasPort)]
        struct Ctx {
            #[has_port(Clock)]
            clock: SystemClock,
        }
        fn now_of(ctx: &impl HasClock) -> Timestamp {
            ctx.clock().now()
        }

        check!(now_of(&Ctx { clock: SystemClock }).subsec_nanosecond() % 1000 == 0);
    }
}
