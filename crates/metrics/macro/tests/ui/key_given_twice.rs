use uima_metrics::{Counter, Histogram, LabelValue, metrics};

#[metrics]
struct Name {
    /// Runs.
    #[metric(name = "job_runs_total", name = "job_tries_total")]
    runs: Counter,
}

#[metrics]
struct Buckets {
    /// Waits.
    #[metric(name = "job_wait_seconds", buckets = [1.0], buckets = [2.0])]
    wait: Histogram,
}

#[metrics(labels(job_name: &str), labels(queue: &str))]
struct Labels {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter,
}

#[metrics(crate = uima_metrics, crate = uima_metrics)]
struct StructCrate {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter,
}

#[metrics]
struct FieldLabels {
    /// Runs.
    #[metric(name = "job_runs_total", labels(outcome: &str), labels(by: &str))]
    runs: Counter,
}

#[derive(LabelValue)]
#[label(crate = uima_metrics, crate = uima_metrics)]
enum Crate {
    Succeeded,
}

#[derive(LabelValue)]
enum Rename {
    #[label(rename = "ok", rename = "fine")]
    Succeeded,
}

fn main() {}
