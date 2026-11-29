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

#[derive(LabelValue)]
enum Outcome {
    Failed(String),
    #[label(rename)]
    Succeeded,
}

// The derive's errors are the only ones: the enum still has an impl.
fn value(outcome: &Outcome) -> SharedString {
    outcome.label_value()
}

fn main() {}
