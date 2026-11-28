use uima_metrics::{Gauge as Counter, metrics};

#[metrics]
struct Metrics {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter,
}

fn main() {}
