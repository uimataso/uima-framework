use uima_metrics::{Counter, metrics};

#[metrics(labels(job_name: &str, job: &str))]
struct Metrics {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter,
}

fn main() {}
