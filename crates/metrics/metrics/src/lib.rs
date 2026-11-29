//! Metrics, each declared once with its name, help, labels and buckets, and recorded through the
//! [`metrics`](mod@metrics) facade.
//!
//! # Examples
//!
//! [`metrics`](macro@metrics) turns a struct listing the metrics into a function for each, which
//! gives the [`metrics`](mod@metrics) handle to record on, and [`ALL`](Description), their
//! descriptions for the exporter.
//!
//! ```
//! use uima_metrics::{Counter, Gauge, LabelValue, metrics};
//!
//! /// The metrics of a job's runs.
//! #[metrics(labels(job_name: &str))]
//! pub struct JobMetrics {
//!     /// When the last run ended.
//!     #[metric(name = "job_last_run_timestamp_seconds")]
//!     pub last_run: Gauge,
//!
//!     /// Runs, by how each ended.
//!     #[metric(name = "job_runs_total", labels(outcome: Outcome))]
//!     pub runs: Counter,
//! }
//!
//! #[derive(LabelValue)]
//! pub enum Outcome {
//!     Succeeded,
//!     Failed,
//! }
//!
//! let metrics = JobMetrics::with("purge");
//! metrics.runs(Outcome::Succeeded).increment(1);
//!
//! assert_eq!(JobMetrics::ALL[1].name, "job_runs_total");
//! assert_eq!(JobMetrics::ALL[1].labels, ["job_name", "outcome"]);
//! ```
//!
//! # Features
//!
//! - `testing`: adds `testing::MetricsCapture`, which keeps what a test records to read back.

use std::sync::Arc;

pub use metrics::{Counter, Gauge, Histogram, SharedString, Unit};
pub use uima_metrics_macro::{LabelValue, metrics};

#[cfg(feature = "testing")]
pub mod testing;

/// What the exporter needs to know of a metric.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Description {
    pub name: &'static str,
    pub kind: Kind,
    /// The first paragraph of the metric's doc comment, as one line.
    pub help: &'static str,
    /// The labels' names, those of the whole struct first.
    pub labels: &'static [&'static str],
    /// The unit its name ends in, `_seconds` or `_bytes`, before `_total` on a counter. `metrics`
    /// has no unit for `_ratio`.
    pub unit: Option<Unit>,
    /// A histogram's buckets, the upper bound of each.
    pub buckets: Option<&'static [f64]>,
}

/// What kind of metric a [`Description`] is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Counter,
    Gauge,
    Histogram,
}

/// A value a label takes.
///
/// [`LabelValue`](derive@LabelValue) derives it for an enum of a fixed set, each variant as its
/// name in snake case. Text and `u16`, such as an HTTP status, have it as they are, for a label
/// without a fixed set. Each value makes a series of its own, so a label never takes data that
/// can grow without bound, such as a user id or a raw path, nor anything secret. A value is never
/// empty, which Prometheus reads as no label.
pub trait LabelValue {
    /// The value as the label's text.
    fn label_value(&self) -> SharedString;
}

impl<T: LabelValue + ?Sized> LabelValue for &T {
    fn label_value(&self) -> SharedString {
        (**self).label_value()
    }
}

impl LabelValue for str {
    fn label_value(&self) -> SharedString {
        SharedString::from_shared(Arc::from(self))
    }
}

impl LabelValue for String {
    fn label_value(&self) -> SharedString {
        self.as_str().label_value()
    }
}

impl LabelValue for u16 {
    fn label_value(&self) -> SharedString {
        SharedString::from_owned(self.to_string())
    }
}

#[doc(hidden)]
pub mod __private {
    pub use metrics;

    /// What snake case is, in the rules below.
    macro_rules! snake_case {
        () => {
            "snake case, of a-z, 0-9 and single `_`, starting with a letter and not ending in `_`"
        };
    }

    /// The rule a metric's name follows, as [`is_snake_case`] checks it.
    pub const METRIC_NAME_RULE: &str = concat!("a metric's name is ", snake_case!());

    /// The rule a label's name follows, as [`is_label_name`] checks it.
    pub const LABEL_NAME_RULE: &str = concat!(
        "a label's name is ",
        snake_case!(),
        ", and not `job`, `instance`, `le` or `quantile`, which Prometheus or the exporter sets",
    );

    /// Whether `name` is snake case, as [`METRIC_NAME_RULE`] says.
    pub const fn is_snake_case(name: &str) -> bool {
        let name = name.as_bytes();
        if name.is_empty() || !name[0].is_ascii_lowercase() || name[name.len() - 1] == b'_' {
            return false;
        }
        let mut at = 1;
        while at < name.len() {
            let c = name[at];
            if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
                || (c == b'_' && name[at - 1] == b'_')
            {
                return false;
            }
            at += 1;
        }
        true
    }

    /// Whether `name` follows [`LABEL_NAME_RULE`].
    pub const fn is_label_name(name: &str) -> bool {
        // Prometheus labels each scraped series with `job` and `instance`, and the exporter
        // labels a histogram's buckets with `le` and a summary's quantiles with `quantile`.
        is_snake_case(name)
            && !matches!(name.as_bytes(), b"job" | b"instance" | b"le" | b"quantile")
    }

    /// Whether `buckets` are some, finite and each above the one before.
    pub const fn buckets_rise(buckets: &[f64]) -> bool {
        let mut at = 0;
        while at < buckets.len() {
            if !buckets[at].is_finite() || (at > 0 && buckets[at - 1] >= buckets[at]) {
                return false;
            }
            at += 1;
        }
        !buckets.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;

    #[test]
    fn text_and_u16_are_label_values_as_written() {
        check!(&*"purge".label_value() == "purge");
        check!(&*String::from("purge").label_value() == "purge");
        check!(&*(&"purge").label_value() == "purge");
        check!(&*404_u16.label_value() == "404");
    }

    #[test]
    fn a_name_is_snake_case() {
        for name in ["a", "job_runs", "http2_requests"] {
            check!(__private::is_snake_case(name), "{name}");
        }
        for name in [
            "",
            "Job",
            "_job",
            "job_",
            "job__runs",
            "2xx",
            "job-runs",
            "jobRuns",
            "joB",
            "é",
            "aé",
        ] {
            check!(!__private::is_snake_case(name), "{name}");
        }
    }

    #[test]
    fn a_label_name_is_snake_case_and_not_reserved() {
        for name in [
            "outcome", "job_name", "a", "http2", "a_b_c", "jo", "jot", "inst", "l", "lf",
        ] {
            check!(__private::is_label_name(name), "{name}");
        }
        for name in [
            "", "_a", "a_", "a__b", "1a", "Outcome", "a-b", "ab-", "a.b", "a:b", "a b", "\u{3000}",
            "標籤", "a標", "__name__", "job", "instance", "le", "quantile",
        ] {
            check!(!__private::is_label_name(name), "{name}");
        }
    }

    #[test]
    fn buckets_rise_when_some_finite_and_each_above_the_one_before() {
        check!(__private::buckets_rise(&[0.1, 1.0, 10.0]));
        check!(__private::buckets_rise(&[-1.0, 0.0]));
        check!(__private::buckets_rise(&[1.0]));
        check!(!__private::buckets_rise(&[]));
        check!(!__private::buckets_rise(&[1.0, 0.1]));
        check!(!__private::buckets_rise(&[1.0, 1.0]));
        check!(!__private::buckets_rise(&[0.1, f64::NAN, 1.0]));
        check!(!__private::buckets_rise(&[0.1, f64::INFINITY]));
    }
}
