//! Metrics, each declared once with its name, help, labels and buckets, and
//! recorded through the [`metrics`](mod@metrics) facade.
//!
//! # Examples
//!
//! [`metrics`](macro@metrics) turns a struct listing the metrics into a function
//! for each, which gives the [`metrics`](mod@metrics) handle to record on, and
//! [`ALL`](Description), their descriptions for the exporter.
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
//! - `testing`: adds `testing::MetricsCapture`, which keeps what a test records to
//!   read back.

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
    /// The unit its name ends in, `_seconds` or `_bytes`, before `_total` on a counter.
    ///
    /// `metrics` has no unit for `_ratio`.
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
/// [`LabelValue`](derive@LabelValue) derives it for an enum of a fixed set, each
/// variant as its name in snake case. Text and `u16`, such as an HTTP status, have
/// it as they are, for a label without a fixed set. Each value makes a series of
/// its own, so a label never takes data that can grow without bound, such as a user
/// id or a raw path, nor anything secret. A value is never empty, which Prometheus
/// reads as no label.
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
