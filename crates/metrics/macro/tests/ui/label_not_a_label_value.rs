use uima_metrics::{Counter, metrics};

struct Job;

#[metrics]
struct Metrics {
    /// Runs.
    #[metric(name = "job_runs_total", labels(job_name: Job))]
    runs: Counter,
}

fn main() {}
