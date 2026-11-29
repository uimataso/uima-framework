use uima_metrics::{Counter, metrics};

#[metrics]
struct Reserved {
    /// Runs.
    #[metric(name = "job_runs_total", labels(outcome: &str, le: &str))]
    runs: Counter,
}

#[metrics]
struct NotSnakeCase {
    /// Runs.
    #[metric(name = "job_runs_total", labels(jobName: &str))]
    runs: Counter,
}

fn main() {}
