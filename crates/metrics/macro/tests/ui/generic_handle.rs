use uima_metrics::metrics;

struct Counter<T>(T);

#[metrics]
struct Metrics {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter<u64>,
}

fn main() {}
