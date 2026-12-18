//! Test helpers.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use metrics::{Counter, Gauge, Histogram, Key, KeyName, LocalRecorderGuard, Metadata, Recorder};
use metrics::{SharedString, Unit};
use metrics_util::registry::{AtomicStorage, Registry};

/// Keeps every metric recorded on this thread while [`start`](Self::start)'s
/// [`Recording`] lives, to read back by name and labels.
///
/// Only metrics recorded on this thread are kept. A `#[tokio::test]` runs its tasks
/// here, but `spawn_blocking` and a multi-thread runtime may run them elsewhere, so
/// a check that something isn't recorded covers only this thread.
///
/// ```
/// use uima_metrics::testing::MetricsCapture;
///
/// let metrics = MetricsCapture::new();
/// let _recording = metrics.start();
/// metrics::counter!("job_runs_total", "outcome" => "failed").increment(2);
///
/// assert_eq!(metrics.counter("job_runs_total", &[("outcome", "failed")]), Some(2));
/// assert_eq!(metrics.counter("job_runs_total", &[]), None);
/// ```
pub struct MetricsCapture {
    registry: Arc<Registry<Key, AtomicStorage>>,
}

/// Keeps what this thread records in its [`MetricsCapture`] until it drops.
///
/// Recordings on a thread stop in the reverse order they started, so one started
/// inside another drops first; dropping one of another capture out of that order
/// panics. While two are started, what is recorded goes to the one started last, so
/// two captures awaited together, as in `tokio::join!`, keep the wrong metrics, and
/// a test keeps one at a time. A recorder of its own that a test sets with
/// `metrics::set_default_local_recorder` or `with_local_recorder` stays out of a
/// recording, neither set while one lives nor kept past it.
///
/// It stops on the thread it started on:
///
/// ```compile_fail
/// fn send<T: Send>(_: T) {}
///
/// let metrics = uima_metrics::testing::MetricsCapture::new();
/// send(metrics.start());
/// ```
#[must_use = "the capture keeps only what is recorded while the recording lives"]
pub struct Recording {
    registry: Arc<Registry<Key, AtomicStorage>>,
    // Started on this thread, so it stops on it.
    _thread: PhantomData<*const ()>,
}

impl MetricsCapture {
    /// A capture that keeps nothing until [`start`](Self::start).
    pub fn new() -> Self {
        Self {
            registry: Arc::new(Registry::atomic()),
        }
    }

    /// Keeps what this thread records until the [`Recording`] drops.
    pub fn start(&self) -> Recording {
        STARTED.with_borrow_mut(|started| {
            if started.registries.is_empty() {
                started.guard = Some(metrics::set_default_local_recorder(&ToLastStarted));
            }
            started.registries.push(Arc::clone(&self.registry));
        });
        Recording {
            registry: Arc::clone(&self.registry),
            _thread: PhantomData,
        }
    }

    /// The counter named `name` with exactly `labels`, in any order, once its handle
    /// was taken while started, even with nothing recorded on it.
    pub fn counter(&self, name: &str, labels: &[(&str, &str)]) -> Option<u64> {
        let mut found = None;
        self.registry.visit_counters(|key, counter| {
            if is(key, name, labels) {
                found = Some(counter.load(Ordering::SeqCst));
            }
        });
        found
    }

    /// The gauge named `name` with exactly `labels`, in any order, once its handle was
    /// taken while started, even with nothing recorded on it.
    pub fn gauge(&self, name: &str, labels: &[(&str, &str)]) -> Option<f64> {
        let mut found = None;
        self.registry.visit_gauges(|key, gauge| {
            if is(key, name, labels) {
                found = Some(f64::from_bits(gauge.load(Ordering::SeqCst)));
            }
        });
        found
    }

    /// The values of the histogram named `name` with exactly `labels`, in any order,
    /// once its handle was taken while started, even with nothing recorded on it.
    pub fn histogram(&self, name: &str, labels: &[(&str, &str)]) -> Option<Vec<f64>> {
        let mut found = None;
        self.registry.visit_histograms(|key, histogram| {
            if is(key, name, labels) {
                found = Some(histogram.data());
            }
        });
        found
    }

    /// Every metric whose handle was taken while started, of every kind, by name and
    /// then labels.
    pub fn series(&self) -> Vec<Series> {
        let mut series = Vec::new();
        let mut add = |key: &Key, value| {
            series.push(Series {
                name: key.name().to_owned(),
                labels: key
                    .labels()
                    .map(|label| (label.key().to_owned(), label.value().to_owned()))
                    .collect(),
                value,
            });
        };
        self.registry.visit_counters(|key, counter| {
            add(key, Value::Counter(counter.load(Ordering::SeqCst)));
        });
        self.registry.visit_gauges(|key, gauge| {
            add(
                key,
                Value::Gauge(f64::from_bits(gauge.load(Ordering::SeqCst))),
            );
        });
        self.registry.visit_histograms(|key, histogram| {
            add(key, Value::Histogram(histogram.data()));
        });
        series.sort_by(|a, b| (&a.name, &a.labels).cmp(&(&b.name, &b.labels)));
        series
    }
}

/// A metric recorded with one set of labels, and what it holds.
#[derive(Debug, Clone, PartialEq)]
pub struct Series {
    pub name: String,
    pub labels: BTreeMap<String, String>,
    pub value: Value,
}

/// What a [`Series`] holds, by its kind.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Counter(u64),
    Gauge(f64),
    /// Each value recorded, in order.
    Histogram(Vec<f64>),
}

impl Default for MetricsCapture {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        // At the thread's end, `STARTED` may be gone before a recording kept in another thread
        // local.
        let Ok(in_order) = STARTED.try_with(|started| {
            let mut started = started.borrow_mut();
            let Some(at) = started
                .registries
                .iter()
                .rposition(|registry| Arc::ptr_eq(registry, &self.registry))
            else {
                return true;
            };
            let in_order = at == started.registries.len() - 1;
            started.registries.remove(at);
            if started.registries.is_empty() {
                started.guard = None;
            }
            in_order
        }) else {
            return;
        };
        if !in_order && !std::thread::panicking() {
            panic!("a `Recording` stopped before one started after it; stop them in reverse order");
        }
    }
}

thread_local! {
    static STARTED: RefCell<Started> = const {
        RefCell::new(Started {
            registries: Vec::new(),
            guard: None,
        })
    };
}

/// The registries of the recordings started on this thread, the last started at the
/// end, and [`ToLastStarted`] set as its recorder while there are some.
struct Started {
    registries: Vec<Arc<Registry<Key, AtomicStorage>>>,
    guard: Option<LocalRecorderGuard<'static>>,
}

/// Records into the capture last started on this thread.
///
/// The recorder `metrics` keeps for the thread is this, which lives as long as the
/// program and holds no capture, so dropping a capture, or its recording out of
/// order, leaves `metrics` no pointer to it.
struct ToLastStarted;

impl ToLastStarted {
    /// The handle from the capture last started, or `noop` once none is.
    ///
    /// A recorder a test set while one was started can set this back after the last one
    /// stopped.
    fn register<T>(&self, noop: T, get: impl FnOnce(&Registry<Key, AtomicStorage>) -> T) -> T {
        STARTED.with_borrow(|started| started.registries.last().map_or(noop, |last| get(last)))
    }
}

impl Recorder for ToLastStarted {
    fn describe_counter(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}

    fn describe_gauge(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}

    fn describe_histogram(&self, _: KeyName, _: Option<Unit>, _: SharedString) {}

    fn register_counter(&self, key: &Key, _: &Metadata<'_>) -> Counter {
        self.register(Counter::noop(), |registry| {
            registry.get_or_create_counter(key, |counter| Counter::from_arc(counter.clone()))
        })
    }

    fn register_gauge(&self, key: &Key, _: &Metadata<'_>) -> Gauge {
        self.register(Gauge::noop(), |registry| {
            registry.get_or_create_gauge(key, |gauge| Gauge::from_arc(gauge.clone()))
        })
    }

    fn register_histogram(&self, key: &Key, _: &Metadata<'_>) -> Histogram {
        self.register(Histogram::noop(), |registry| {
            registry
                .get_or_create_histogram(key, |histogram| Histogram::from_arc(histogram.clone()))
        })
    }
}

/// Whether `key` is named `name` with exactly `labels`, in any order.
fn is(key: &Key, name: &str, labels: &[(&str, &str)]) -> bool {
    let mut has: Vec<(&str, &str)> = key.labels().map(|l| (l.key(), l.value())).collect();
    let mut wants = labels.to_vec();
    has.sort_unstable();
    wants.sort_unstable();
    key.name() == name && has == wants
}

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use super::*;

    #[test]
    fn it_reads_back_each_kind_by_name_and_labels_in_any_order() {
        let metrics = MetricsCapture::new();
        let _recording = metrics.start();
        metrics::counter!("runs_total", "a" => "1", "b" => "2").increment(3);
        metrics::gauge!("waiting").set(4.0);
        metrics::histogram!("wait_seconds").record(0.5);
        metrics::histogram!("wait_seconds").record(1.5);

        check!(metrics.counter("runs_total", &[("b", "2"), ("a", "1")]) == Some(3));
        check!(
            metrics.counter("runs_total", &[("a", "1")]) == None,
            "only exact labels"
        );
        check!(metrics.gauge("waiting", &[]) == Some(4.0));
        check!(metrics.histogram("wait_seconds", &[]) == Some(vec![0.5, 1.5]));
    }

    #[test]
    fn it_reads_labels_recorded_in_any_order() {
        let metrics = MetricsCapture::new();
        let _recording = metrics.start();
        metrics::counter!("runs_total", "b" => "2", "a" => "1").increment(3);

        check!(metrics.counter("runs_total", &[("a", "1"), ("b", "2")]) == Some(3));
    }

    #[test]
    fn series_lists_every_metric_with_its_labels_and_value() {
        let metrics = MetricsCapture::new();
        let _recording = metrics.start();
        metrics::gauge!("waiting").set(4.0);
        metrics::counter!("runs_total", "b" => "2", "a" => "1").increment(3);
        metrics::counter!("runs_total", "a" => "0").increment(1);
        metrics::histogram!("wait_seconds").record(0.5);

        let labels = |labels: &[(&str, &str)]| {
            labels
                .iter()
                .map(|&(key, value)| (key.to_owned(), value.to_owned()))
                .collect()
        };
        let series = |name: &str, labelled: &[(&str, &str)], value| Series {
            name: name.to_owned(),
            labels: labels(labelled),
            value,
        };
        check!(
            metrics.series()
                == [
                    series("runs_total", &[("a", "0")], Value::Counter(1)),
                    series("runs_total", &[("a", "1"), ("b", "2")], Value::Counter(3)),
                    series("wait_seconds", &[], Value::Histogram(vec![0.5])),
                    series("waiting", &[], Value::Gauge(4.0)),
                ]
        );
    }

    #[test]
    fn series_of_one_name_are_by_their_labels() {
        let metrics = MetricsCapture::new();
        let _recording = metrics.start();
        let values: Vec<String> = (0..10).rev().map(|at| at.to_string()).collect();
        for value in &values {
            metrics::counter!("runs_total", "at" => value.clone()).increment(1);
        }

        let recorded: Vec<String> = metrics
            .series()
            .into_iter()
            .map(|series| series.labels["at"].clone())
            .collect();
        let mut sorted = values;
        sorted.sort();
        check!(recorded == sorted);
    }

    #[test]
    fn reading_leaves_the_values() {
        let metrics = MetricsCapture::new();
        let _recording = metrics.start();
        metrics::gauge!("waiting").set(4.0);

        check!(metrics.gauge("waiting", &[]) == Some(4.0));
        check!(metrics.gauge("waiting", &[]) == Some(4.0));
    }

    #[test]
    fn it_keeps_only_what_is_recorded_while_started() {
        let metrics = MetricsCapture::new();
        metrics::counter!("runs_total").increment(1);
        {
            let _recording = metrics.start();
            metrics::counter!("runs_total").increment(1);
        }
        metrics::counter!("runs_total").increment(1);

        check!(metrics.counter("runs_total", &[]) == Some(1));
    }

    #[test]
    fn a_recording_started_inside_another_keeps_what_is_recorded_until_it_stops() {
        let outer = MetricsCapture::new();
        let inner = MetricsCapture::new();
        let _outer = outer.start();
        {
            let _inner = inner.start();
            metrics::counter!("runs_total").increment(1);
        }
        metrics::counter!("runs_total").increment(2);

        check!(inner.counter("runs_total", &[]) == Some(1));
        check!(outer.counter("runs_total", &[]) == Some(2));
    }

    #[test]
    fn a_capture_started_twice_stops_in_any_order() {
        let metrics = MetricsCapture::new();
        let outer = metrics.start();
        let _inner = metrics.start();
        drop(outer);
        metrics::counter!("runs_total").increment(1);

        check!(metrics.counter("runs_total", &[]) == Some(1));
    }

    #[test]
    fn a_recording_stopped_out_of_order_leaves_the_others_started() {
        let first = MetricsCapture::new();
        let second = MetricsCapture::new();
        let on_first = first.start();
        let _on_second = second.start();
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(on_first)));
        metrics::counter!("runs_total").increment(1);

        check!(stopped.is_err());
        check!(second.counter("runs_total", &[]) == Some(1));
        check!(first.counter("runs_total", &[]) == None);
    }

    #[test]
    fn recordings_stopped_out_of_order_while_panicking_leave_the_panic() {
        let first = MetricsCapture::new();
        let second = MetricsCapture::new();
        let ran = std::panic::catch_unwind(|| {
            // A tuple drops its first field first, out of order.
            let _both = (first.start(), second.start());
            panic!("the test failed");
        });

        let panic = ran.unwrap_err();
        check!(panic.downcast_ref::<&str>() == Some(&"the test failed"));
    }

    #[test]
    #[should_panic(expected = "stop them in reverse order")]
    fn a_recording_stopped_before_one_started_after_it_panics() {
        let first = MetricsCapture::new();
        let second = MetricsCapture::new();
        let on_first = first.start();
        let _on_second = second.start();
        drop(on_first);
    }

    #[test]
    fn a_capture_dropped_while_recording_leaves_nothing_dangling() {
        let first = MetricsCapture::new();
        let second = MetricsCapture::new();
        std::mem::forget(first.start());
        drop(first);
        let on_second = second.start();
        drop(on_second);
        drop(second);

        metrics::counter!("runs_total").increment(1);
    }
}
