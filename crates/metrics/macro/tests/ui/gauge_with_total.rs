use uima_metrics::{Gauge, metrics};

#[metrics]
struct Metrics {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Gauge,
}

fn main() {}
