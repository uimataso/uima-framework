use uima_metrics::{Counter, metrics};

#[metrics]
struct Metrics {
    /// Runs.
    runs: Counter,
}

#[metrics]
struct WithoutName {
    /// Runs.
    #[metric(labels(outcome: &str))]
    runs: Counter,
}

fn main() {}
