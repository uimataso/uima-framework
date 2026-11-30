use uima_metrics::{Counter, metrics};

#[metrics]
struct Generic<T> {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter,
    other: T,
}

#[metrics]
struct Tuple(Counter);

#[metrics]
enum Enum {
    Runs,
}

#[metrics]
struct OtherAttribute {
    /// Runs.
    #[metric(name = "job_runs_total")]
    #[allow(dead_code)]
    runs: Counter,
}

#[metrics]
struct NotAPath {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: [Counter; 1],
}

fn main() {}
