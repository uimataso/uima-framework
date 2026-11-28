use uima_metrics::{Counter, metrics};

#[metrics(labels(job_name: &str))]
struct Metrics {
    /// Runs.
    #[metric(name = "job_runs_total", labels(job_name: &str))]
    runs: Counter,
}

fn main() {}
