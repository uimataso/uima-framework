use std::fmt;

use croner::Cron;
use croner::errors::CronError;
use croner::parser::{CronParser, FixedTimeRule, Seconds, Year};
use uima_time::NamedTimeZone;
use uima_time::jiff::Timestamp;

/// A pattern of standard cron's five fields, matched on the wall clock of a time
/// zone.
///
/// The fields are minute, hour, day of month, month and day of week, each taking
/// `*`, `,`, `-` and `/`, months and days also by name, such as `JAN` and `MON`;
/// `@hourly`, `@daily`, `@weekly`, `@monthly` and `@yearly` stand for their
/// patterns. A day of month and a day of week both given match either, as in Vixie
/// cron.
///
/// Across a daylight saving shift, a pattern with no `*` or `/` in its minute and
/// hour runs once in an hour that happens twice, and at the end of a gap for a time
/// in it; any other runs on both passes of a repeated hour and skips the times in a
/// gap, as in Vixie cron.
///
/// ```
/// use uima_time::NamedTimeZone;
/// use uima_worker::periodic::CronSchedule;
///
/// let taipei: NamedTimeZone = "Asia/Taipei".parse()?;
/// let nightly = CronSchedule::new("0 3 * * *", taipei)?;
/// # Ok::<_, Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug)]
pub struct CronSchedule(Box<Schedule>);

/// The parts of a [`CronSchedule`], boxed so a [`Behavior`](super::Behavior) stays
/// small.
#[derive(Clone, Debug)]
struct Schedule {
    cron: Cron,
    zone: NamedTimeZone,
}

impl CronSchedule {
    /// `pattern` matched in `zone`.
    ///
    /// # Errors
    ///
    /// Fails with [`InvalidCronSchedule`] when `pattern` isn't a valid one of five
    /// fields, such as one with seconds or a minute of 61. A valid pattern that matches
    /// no time, such as `0 0 30 2 *`, isn't an error here, but makes a
    /// [`Runner`](crate::periodic::Runner) on it fail.
    pub fn new(pattern: &str, zone: NamedTimeZone) -> Result<Self, InvalidCronSchedule> {
        let cron = CronParser::builder()
            .seconds(Seconds::Disallowed)
            .year(Year::Disallowed)
            .fixed_time_rule(FixedTimeRule::NoWildcard)
            .build()
            .parse(pattern)
            .map_err(|error| InvalidCronSchedule {
                pattern: pattern.to_owned(),
                error,
            })?;
        Ok(Self(Box::new(Schedule { cron, zone })))
    }

    /// The first time after `now` that the pattern matches.
    pub(crate) fn next_after(&self, now: Timestamp) -> Result<Timestamp, CronError> {
        let Schedule { cron, zone } = &*self.0;
        let now = now.to_zoned_datetime(zone.zone().clone());
        let next = cron.find_next_occurrence(&now, false)?;
        Ok(next.timestamp())
    }
}

/// The error [`CronSchedule::new`] gives for a pattern that isn't a valid one of
/// standard cron's five fields.
///
/// Its source says why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidCronSchedule {
    pattern: String,
    error: CronError,
}

impl fmt::Display for InvalidCronSchedule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{}` isn't a valid cron pattern of five fields, such as `0 3 * * *`",
            self.pattern
        )
    }
}

impl std::error::Error for InvalidCronSchedule {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::{assert, check};

    use super::*;

    fn zone(name: &str) -> NamedTimeZone {
        name.parse().unwrap()
    }

    /// `text`, a time with its offset, as a timestamp.
    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn a_pattern_of_five_fields_matches_on_its_zone_s_wall_clock() {
        let nightly = CronSchedule::new("0 3 * * *", zone("Asia/Taipei")).unwrap();

        check!(
            nightly.next_after(at("2026-01-01T00:00:00+08:00")).unwrap()
                == at("2026-01-01T03:00:00+08:00")
        );
        check!(
            nightly.next_after(at("2026-01-01T03:00:00+08:00")).unwrap()
                == at("2026-01-02T03:00:00+08:00"),
            "a time the pattern matches isn't after itself"
        );
        check!(
            nightly
                .next_after(at("2026-01-01T02:59:59.999999+08:00"))
                .unwrap()
                == at("2026-01-01T03:00:00+08:00")
        );
    }

    #[test]
    fn names_nicknames_and_either_day_field_match_as_in_vixie_cron() {
        let utc = || zone("UTC");
        // 2026-01-01 is a Thursday.
        let thursday = at("2026-01-01T00:00:00Z");

        let weekdays = CronSchedule::new("30 9 * JAN MON-FRI", utc()).unwrap();
        check!(weekdays.next_after(thursday).unwrap() == at("2026-01-01T09:30:00Z"));
        let daily = CronSchedule::new("@daily", utc()).unwrap();
        check!(daily.next_after(thursday).unwrap() == at("2026-01-02T00:00:00Z"));
        let first_or_monday = CronSchedule::new("0 0 1 * MON", utc()).unwrap();
        check!(first_or_monday.next_after(thursday).unwrap() == at("2026-01-05T00:00:00Z"));
    }

    #[test]
    fn a_pattern_that_isn_t_valid_five_fields_fails_saying_why() {
        for (pattern, why) in [
            (
                "0 0 3 * * *",
                "Pattern must have 5 fields when seconds are disallowed",
            ),
            (
                "0 3 * * * 2026",
                "Pattern must have 5 fields when seconds are disallowed",
            ),
            (
                "0 3 * *",
                "Pattern must have 5 fields when seconds are disallowed",
            ),
            ("61 3 * * *", "Number out of bounds"),
            (
                "nightly",
                "Pattern must have 5 fields when seconds are disallowed",
            ),
            ("", "cannot be an empty string"),
        ] {
            let error = CronSchedule::new(pattern, zone("UTC")).unwrap_err();
            check!(
                error.to_string()
                    == format!(
                        "`{pattern}` isn't a valid cron pattern of five fields, such as `0 3 * * *`"
                    )
            );
            assert!(let Some(source) = std::error::Error::source(&error));
            check!(source.to_string().contains(why), "{pattern}: {source}");
        }
    }

    #[test]
    fn a_fixed_time_runs_once_across_a_daylight_saving_shift() {
        let new_york = || zone("America/New_York");

        // On 2026-03-08, 02:00 jumps to 03:00.
        let in_gap = CronSchedule::new("30 2 * * *", new_york()).unwrap();
        check!(
            in_gap.next_after(at("2026-03-08T00:00:00-05:00")).unwrap()
                == at("2026-03-08T03:00:00-04:00")
        );
        // On 2026-11-01, 02:00 falls back to 01:00; a list is a fixed time too.
        let repeated = CronSchedule::new("30 1,13 * * *", new_york()).unwrap();
        let first = repeated
            .next_after(at("2026-11-01T00:00:00-04:00"))
            .unwrap();
        check!(first == at("2026-11-01T01:30:00-04:00"));
        check!(repeated.next_after(first).unwrap() == at("2026-11-01T13:30:00-05:00"));
    }

    #[test]
    fn an_interval_runs_on_both_passes_of_a_repeated_hour() {
        let every_half_hour = CronSchedule::new("*/30 * * * *", zone("America/New_York")).unwrap();

        let mut runs = vec![at("2026-11-01T00:45:00-04:00")];
        for _ in 0..4 {
            let next = every_half_hour.next_after(*runs.last().unwrap()).unwrap();
            runs.push(next);
        }

        check!(
            runs[1..]
                == [
                    at("2026-11-01T01:00:00-04:00"),
                    at("2026-11-01T01:30:00-04:00"),
                    at("2026-11-01T01:00:00-05:00"),
                    at("2026-11-01T01:30:00-05:00"),
                ]
        );
    }
}
