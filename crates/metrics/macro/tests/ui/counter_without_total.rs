use uima_metrics::{Counter, metrics};

#[metrics]
struct Metrics {
    /// Runs.
    #[metric(name = "job_runs")]
    runs: Counter,
}

fn main() {}
