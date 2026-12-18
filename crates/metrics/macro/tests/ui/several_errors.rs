use uima_metrics::{Counter, Gauge, LabelValue, SharedString, metrics};

#[metrics]
struct Metrics {
    /// Runs.
    #[metric(name = "jobRuns_total")]
    runs: Counter,

    /// Decodes waiting.
    #[metric(name = "decodes_waiting_total")]
    waiting: Gauge,
}

#[metrics]
struct Clashes {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter,

    /// Runs again.
    #[metric(name = "job_runs_total")]
    runs_again: Counter,

    /// Decodes waiting.
    #[metric(name = "decodes_waiting")]
    waiting: Gauge,

    /// Decodes waiting again.
    #[metric(name = "decodes_waiting")]
    waiting_again: Gauge,
}

#[derive(LabelValue)]
enum Twice {
    Failed,
    #[label(rename = "failed")]
    Broken,
    Succeeded,
    #[label(rename = "succeeded")]
    Done,
}

#[derive(LabelValue)]
enum Outcome {
    Failed(String),
    #[label(rename)]
    Succeeded,
}

// The derive's errors are the only ones, since the enum still has an impl.
fn value(outcome: &Outcome) -> SharedString {
    outcome.label_value()
}

fn main() {}
