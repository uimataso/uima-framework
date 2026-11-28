use uima_metrics::metrics;

#[metrics]
struct Metrics {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: u64,
}

fn main() {}
