use uima_metrics::{Counter, Gauge, Histogram, metrics};

#[metrics]
struct Metrics {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter,

    /// Runs again.
    #[metric(name = "job_runs_total")]
    again: Counter,
}

#[metrics]
struct Series {
    /// Waits.
    #[metric(name = "job_wait_seconds", buckets = [1.0])]
    wait: Histogram,

    /// Waits, counted.
    #[metric(name = "job_wait_seconds_count")]
    waits: Gauge,
}

#[metrics]
struct SeriesAfter {
    /// Waits, counted.
    #[metric(name = "job_wait_seconds_bucket")]
    waits: Gauge,

    /// Waits.
    #[metric(name = "job_wait_seconds", buckets = [1.0])]
    wait: Histogram,
}

fn main() {}
