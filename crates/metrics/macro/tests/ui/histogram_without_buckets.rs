use uima_metrics::{Histogram, metrics};

#[metrics]
struct Metrics {
    /// How long each run took.
    #[metric(name = "job_run_duration_seconds")]
    run_duration: Histogram,
}

fn main() {}
