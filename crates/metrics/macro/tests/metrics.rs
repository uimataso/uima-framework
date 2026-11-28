//! What the generated functions record, and the descriptions in `ALL`.

use uima_metrics::testing::MetricsCapture;
use uima_metrics::{Counter, Description, Gauge, Histogram, Kind, LabelValue, Unit, metrics};
use uima_testing::check;

extern crate uima_metrics as renamed;

const BUCKETS: &[f64] = &[0.1, 1.0];

/// The metrics of a job's runs.
#[metrics(labels(job_name: &str))]
struct JobMetrics {
    /// When the last run ended.
    #[metric(name = "job_last_run_timestamp_seconds")]
    last_run: Gauge,

    /// Runs, by how each ended
    /// and who ran them.
    ///
    /// Not part of the help.
    #[metric(name = "job_runs_total", labels(outcome: Outcome, by: String))]
    runs: Counter,

    /// How long each run took.
    #[metric(name = "job_run_duration_seconds", buckets = BUCKETS)]
    run_duration: Histogram,
}

/// Metrics without labels on the struct.
#[metrics]
struct PhotoMetrics {
    /// Decodes waiting for a permit.
    #[metric(name = "photo_decodes_waiting")]
    decodes_waiting: Gauge,

    /// Photos read, by their size in bytes.
    #[metric(name = "photo_read_bytes", labels(status: u16), buckets = [1024.0, 4096.0])]
    read: Histogram,
}

/// Metrics without labels on the struct, so with no `with` of their own to clash with.
#[metrics]
struct Unlabelled {
    /// Runs with another.
    #[metric(name = "job_with_runs_total")]
    with: Counter,
}

/// Metrics naming `uima_metrics` as an app that renames it does.
#[metrics(crate = renamed)]
struct Renamed {
    /// Runs.
    #[metric(name = "renamed_runs_total", labels(by: By, r#type: &str))]
    runs: Counter,
}

/// Public metrics in a module, used from outside it.
mod job {
    use uima_metrics::{Counter, metrics};

    /// Metrics with labels on the struct.
    #[metrics(labels(job_name: &str))]
    pub struct Labelled {
        /// Runs.
        #[metric(name = "job_labelled_runs_total")]
        pub runs: Counter,
    }

    /// Metrics without labels on the struct.
    #[metrics]
    pub struct Unlabelled {
        /// Tries.
        #[metric(name = "job_unlabelled_tries_total")]
        pub tries: Counter,
    }
}

#[derive(LabelValue)]
#[label(crate = renamed)]
enum By {
    Cron,
    #[expect(
        non_camel_case_types,
        reason = "a raw name, which the value leaves out"
    )]
    r#type,
}

#[derive(LabelValue)]
#[expect(dead_code, reason = "an empty enum, which only needs to compile")]
enum Never {}

#[derive(LabelValue)]
enum Outcome {
    Succeeded,
    TimedOut,
    #[label(rename = "gave-up")]
    GaveUp,
}

#[test]
fn each_function_records_its_metric_with_the_structs_labels_and_its_own() {
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let job = JobMetrics::with("purge");
    job.runs(Outcome::TimedOut, "cron".to_owned()).increment(2);
    job.runs(Outcome::GaveUp, "cron".to_owned()).increment(1);
    job.runs(Outcome::Succeeded, "cron".to_owned()).increment(4);
    job.last_run().set(7.0);
    job.run_duration().record(0.5);
    PhotoMetrics::decodes_waiting().increment(3.0);
    PhotoMetrics::read(404).record(10.0);
    Unlabelled::with().increment(1);

    let runs = |outcome| {
        metrics.counter(
            "job_runs_total",
            &[("job_name", "purge"), ("outcome", outcome), ("by", "cron")],
        )
    };
    check!(runs("timed_out") == Some(2), "a variant in snake case");
    check!(runs("gave-up") == Some(1), "a renamed variant");
    check!(runs("succeeded") == Some(4));
    check!(metrics.gauge("job_last_run_timestamp_seconds", &[("job_name", "purge")]) == Some(7.0));
    check!(
        metrics.histogram("job_run_duration_seconds", &[("job_name", "purge")]) == Some(vec![0.5])
    );
    check!(metrics.gauge("photo_decodes_waiting", &[]) == Some(3.0));
    check!(metrics.histogram("photo_read_bytes", &[("status", "404")]) == Some(vec![10.0]));
    check!(metrics.counter("job_with_runs_total", &[]) == Some(1));
    Renamed::runs(By::Cron, "nightly").increment(1);
    check!(
        metrics.counter("renamed_runs_total", &[("by", "cron"), ("type", "nightly")]) == Some(1),
        "a raw label name, without `r#`"
    );
    Renamed::runs(By::r#type, "nightly").increment(1);
    check!(
        metrics.counter("renamed_runs_total", &[("by", "type"), ("type", "nightly")]) == Some(1),
        "a raw variant name, without `r#`"
    );
}

#[test]
fn a_public_struct_and_fields_give_their_functions_and_all_outside_the_module() {
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    job::Labelled::with("purge").runs().increment(1);
    job::Unlabelled::tries().increment(1);

    check!(metrics.counter("job_labelled_runs_total", &[("job_name", "purge")]) == Some(1));
    check!(metrics.counter("job_unlabelled_tries_total", &[]) == Some(1));
    check!(job::Labelled::ALL[0].name == "job_labelled_runs_total");
    check!(job::Unlabelled::ALL[0].name == "job_unlabelled_tries_total");
}

#[test]
fn all_describes_each_metric_in_order() {
    check!(
        JobMetrics::ALL
            == [
                Description {
                    name: "job_last_run_timestamp_seconds",
                    kind: Kind::Gauge,
                    help: "When the last run ended.",
                    labels: &["job_name"],
                    unit: Some(Unit::Seconds),
                    buckets: None,
                },
                Description {
                    name: "job_runs_total",
                    kind: Kind::Counter,
                    help: "Runs, by how each ended and who ran them.",
                    labels: &["job_name", "outcome", "by"],
                    unit: None,
                    buckets: None,
                },
                Description {
                    name: "job_run_duration_seconds",
                    kind: Kind::Histogram,
                    help: "How long each run took.",
                    labels: &["job_name"],
                    unit: Some(Unit::Seconds),
                    buckets: Some(BUCKETS),
                },
            ]
    );
    check!(PhotoMetrics::ALL[0].unit == None);
    check!(PhotoMetrics::ALL[1].unit == Some(Unit::Bytes));
    check!(PhotoMetrics::ALL[1].buckets == Some(&[1024.0, 4096.0][..]));
    check!(Renamed::ALL[0].labels == ["by", "type"]);
}
