use uima_metrics::{Counter, metrics};

#[metrics]
struct Metrics {
    /// Runs.
    #[metric(name = "job_runs_total", labels(job: &str))]
    runs: Counter,
}

fn main() {}
