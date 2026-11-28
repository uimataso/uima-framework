use uima_metrics::{Counter, LabelValue, metrics};

#[metrics(lables(job_name: &str))]
struct OnTheStruct {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter,
}

#[metrics]
struct OnAField {
    /// Runs.
    #[metric(name = "job_runs_total", lables(outcome: &str))]
    runs: Counter,
}

#[derive(LabelValue)]
#[label(rename = "outcome")]
enum OnTheEnum {
    Succeeded,
}

#[derive(LabelValue)]
enum OnAVariant {
    #[label(crate = uima_metrics)]
    Succeeded,
}

fn main() {}
