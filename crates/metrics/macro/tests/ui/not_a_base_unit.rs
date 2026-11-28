use uima_metrics::{Histogram, metrics};

#[metrics]
struct Metrics {
    /// How long each run took.
    #[metric(name = "job_run_duration_milliseconds", buckets = [1.0])]
    run_duration: Histogram,
}

fn main() {}
