//! [`duration!`](crate::duration!), a newtype for a length of time within a range.

use std::fmt;
use std::time::Duration;

mod text;

pub use text::{InvalidDuration, display_duration, parse_duration};

/// Defines a newtype over [`Duration`] for a length of time within a range, such as
/// a lock's ttl or a job's period.
///
/// ```
/// use std::time::Duration;
///
/// uima_core::duration!(
///     /// How long a lock is held unless extended.
///     pub Ttl, range = Duration::from_secs(1)..=Duration::from_secs(60)
/// );
///
/// const PURGE_TTL: Ttl = Ttl::from_secs(30);
///
/// assert_eq!(PURGE_TTL.get(), Duration::from_secs(30));
/// assert_eq!(
///     Ttl::new(Duration::ZERO).unwrap_err().to_string(),
///     "Ttl must be between 1s and 1m, received: 0s",
/// );
/// ```
///
/// `range` is an inclusive range of const expressions, such as
/// `Duration::from_secs(1)..=Duration::from_secs(60)` or `MIN_TTL..=MAX_TTL`. The
/// type is `Copy`, ordered, and hashable. It has:
///
/// - `MIN` and `MAX`, of the type itself.
/// - `new`, which rejects a length outside `MIN..=MAX`, and `from_secs`, which
///   panics there, so a constant out of range doesn't compile.
/// - `get`.
/// - `TryFrom<Duration>` and `From<Name> for Duration`.
///
/// Its errors are [`Invalid<Name>`](crate::Invalid), whose kind is a
/// [`DurationErrorKind`].
///
/// With serde, `try_from = "Duration"` reads serde's `{ "secs": 30, "nanos": 0 }`.
/// For a length in config, such as `30s`, read a `Duration` with [`parse_duration`]
/// first, then call `new`.
///
/// # Limits
///
/// An empty range doesn't compile:
///
/// ```compile_fail
/// use std::time::Duration;
///
/// // error: Ttl's range is empty
/// uima_core::duration!(Ttl, range = Duration::from_secs(2)..=Duration::from_secs(1));
/// ```
///
/// Nor does a constant out of range:
///
/// ```compile_fail
/// use std::time::Duration;
///
/// uima_core::duration!(Ttl, range = Duration::from_secs(1)..=Duration::from_secs(60));
///
/// const TTL: Ttl = Ttl::from_secs(0); // error: Ttl::from_secs is out of range
/// # let _ = TTL;
/// ```
///
/// Nor does a range that isn't inclusive:
///
/// ```compile_fail
/// use std::time::Duration;
///
/// // error: expected `RangeInclusive`
/// uima_core::duration!(Ttl, range = Duration::from_secs(1)..Duration::from_secs(60));
/// ```
#[macro_export]
macro_rules! duration {
    ($(#[$meta:meta])* $vis:vis $name:ident, range = $range:expr $(,)?) => {
        $(#[$meta])*
        #[derive(
            ::core::fmt::Debug,
            ::core::clone::Clone,
            ::core::marker::Copy,
            ::core::cmp::PartialEq,
            ::core::cmp::Eq,
            ::core::cmp::PartialOrd,
            ::core::cmp::Ord,
            ::core::hash::Hash,
        )]
        $vis struct $name(::core::time::Duration);

        impl $name {
            /// The shortest length it takes.
            pub const MIN: Self =
                Self(*::core::ops::RangeInclusive::<::core::time::Duration>::start(&$range));
            /// The longest length it takes.
            pub const MAX: Self =
                Self(*::core::ops::RangeInclusive::<::core::time::Duration>::end(&$range));

            /// The length `duration`, checked against `MIN` and `MAX`.
            ///
            /// # Errors
            ///
            /// Fails with an `Invalid` of `OutOfRange` outside `MIN..=MAX`.
            pub const fn new(
                duration: ::core::time::Duration,
            ) -> ::core::result::Result<Self, $crate::Invalid<Self>> {
                let nanos = duration.as_nanos();
                if nanos < Self::MIN.0.as_nanos() || nanos > Self::MAX.0.as_nanos() {
                    return ::core::result::Result::Err($crate::Invalid::new(
                        $crate::DurationErrorKind::OutOfRange {
                            received: duration,
                            min: Self::MIN.0,
                            max: Self::MAX.0,
                        },
                    ));
                }
                ::core::result::Result::Ok(Self(duration))
            }

            /// `secs` seconds.
            ///
            /// # Panics
            ///
            /// Panics outside `MIN..=MAX`, so a constant out of range doesn't compile.
            #[track_caller]
            pub const fn from_secs(secs: ::core::primitive::u64) -> Self {
                match Self::new(::core::time::Duration::from_secs(secs)) {
                    ::core::result::Result::Ok(duration) => duration,
                    ::core::result::Result::Err(_) => ::core::panic!(::core::concat!(
                        ::core::stringify!($name),
                        "::from_secs is out of range"
                    )),
                }
            }

            /// The length itself.
            pub const fn get(self) -> ::core::time::Duration {
                self.0
            }
        }

        const _: () = ::core::assert!(
            $name::MIN.0.as_nanos() <= $name::MAX.0.as_nanos(),
            ::core::concat!(::core::stringify!($name), "'s range is empty"),
        );

        impl ::core::convert::TryFrom<::core::time::Duration> for $name {
            type Error = $crate::Invalid<Self>;

            fn try_from(
                duration: ::core::time::Duration,
            ) -> ::core::result::Result<Self, Self::Error> {
                Self::new(duration)
            }
        }

        impl ::core::convert::From<$name> for ::core::time::Duration {
            fn from(duration: $name) -> Self {
                duration.0
            }
        }

        impl $crate::Newtype for $name {
            const NAME: &'static ::core::primitive::str = ::core::stringify!($name);
            type Kind = $crate::DurationErrorKind;
        }
    };
}

/// What is wrong with a length of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationErrorKind {
    /// Outside `min..=max`.
    OutOfRange {
        received: Duration,
        min: Duration,
        max: Duration,
    },
}

impl fmt::Display for DurationErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfRange { received, min, max } => {
                write!(
                    f,
                    "must be between {} and {}, received: {}",
                    display_duration(*min),
                    display_duration(*max),
                    display_duration(*received),
                )
            }
        }
    }
}

#[cfg(test)]
#[expect(
    dead_code,
    reason = "a type needn't use every method the macro defines"
)]
mod tests {
    use std::panic::PanicHookInfo;
    use std::sync::{Arc, mpsc};

    use uima_testing::check;

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);
    const NANOSECOND: Duration = Duration::from_nanos(1);
    const LONGEST: Duration = Duration::from_secs(60);

    crate::duration!(Ttl, range = SECOND..=LONGEST);
    crate::duration!(Any, range = Duration::ZERO..=Duration::MAX);
    crate::duration!(Fixed, range = SECOND..=SECOND);

    fn out_of_range(received: Duration) -> DurationErrorKind {
        DurationErrorKind::OutOfRange {
            received,
            min: SECOND,
            max: LONGEST,
        }
    }

    #[test]
    fn takes_its_bounds_from_the_range() {
        check!((Ttl::MIN.get(), Ttl::MAX.get()) == (SECOND, LONGEST));
        check!((Any::MIN.get(), Any::MAX.get()) == (Duration::ZERO, Duration::MAX));
    }

    #[test]
    fn new_accepts_the_bounds_and_rejects_past_them() {
        for duration in [SECOND, LONGEST] {
            check!(Ttl::new(duration).map(Ttl::get) == Ok(duration));
        }
        for duration in [
            Duration::ZERO,
            SECOND - NANOSECOND,
            LONGEST + NANOSECOND,
            Duration::MAX,
        ] {
            check!(Ttl::new(duration).unwrap_err().into_kind() == out_of_range(duration));
        }
    }

    #[test]
    fn a_range_of_one_length_takes_that_length_only() {
        check!(Fixed::new(SECOND).map(Fixed::get) == Ok(SECOND));
        check!(Fixed::new(SECOND + NANOSECOND).is_err());
    }

    #[test]
    fn from_secs_takes_a_length_within_the_range_only() {
        const HALF_A_MINUTE: Ttl = Ttl::from_secs(30);
        check!(HALF_A_MINUTE.get() == Duration::from_secs(30));

        let panic = std::panic::catch_unwind(|| Ttl::from_secs(0)).unwrap_err();
        check!(panic.downcast_ref::<&str>() == Some(&"Ttl::from_secs is out of range"));
    }

    #[test]
    fn from_secs_panics_at_its_caller() {
        // The hook is the process's, and under `cargo test` other tests panic on other threads
        // meanwhile, so it takes this thread's panic only and leaves theirs to the earlier hook.
        let this = std::thread::current().id();
        let earlier: Arc<dyn Fn(&PanicHookInfo<'_>) + Send + Sync> =
            Arc::from(std::panic::take_hook());
        let others = Arc::clone(&earlier);
        let (sender, receiver) = mpsc::channel();
        std::panic::set_hook(Box::new(move |info| {
            if std::thread::current().id() == this {
                let _ = sender.send(info.location().map(|at| at.line()));
            } else {
                others(info);
            }
        }));
        let line = line!() + 1;
        let _ = std::panic::catch_unwind(|| Ttl::from_secs(0));
        std::panic::set_hook(Box::new(move |info| earlier(info)));

        check!(receiver.recv() == Ok(Some(line)));
    }

    #[test]
    fn converts_from_and_to_a_duration() {
        check!(Ttl::try_from(SECOND).map(Duration::from) == Ok(SECOND));
        check!(
            Ttl::try_from(Duration::ZERO).unwrap_err().into_kind() == out_of_range(Duration::ZERO)
        );
    }

    #[test]
    fn orders_as_the_length() {
        check!(Ttl::MIN < Ttl::MAX);
        check!(Ttl::MAX.cmp(&Ttl::MIN) == std::cmp::Ordering::Greater);
    }

    #[test]
    fn error_names_its_type() {
        check!(
            Ttl::new(Duration::ZERO).unwrap_err().to_string()
                == "Ttl must be between 1s and 1m, received: 0s"
        );
    }
}

/// Compiles only if the macro uses none of the caller's names.
#[cfg(test)]
#[expect(
    dead_code,
    unused_macros,
    non_camel_case_types,
    reason = "only here to shadow names"
)]
mod shadowed {
    use std::time::Duration as StdDuration;

    struct u64;
    struct str;
    struct Duration;
    struct Invalid;
    struct DurationErrorKind;
    trait Newtype {}
    type Result<T> = core::result::Result<T, ()>;
    macro_rules! panic {
        ($($t:tt)*) => {
            compile_error!("the macros must not use the caller's panic!")
        };
    }
    macro_rules! assert {
        ($($t:tt)*) => {
            compile_error!("the macros must not use the caller's assert!")
        };
    }

    crate::duration!(
        pub(crate) ShadowDuration,
        range = StdDuration::from_secs(1)..=StdDuration::from_secs(3)
    );
}
