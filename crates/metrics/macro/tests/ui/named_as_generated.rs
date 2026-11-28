use uima_metrics::{Counter, metrics};

#[metrics]
#[expect(non_snake_case, reason = "to be named `ALL`")]
struct All {
    /// Runs.
    #[metric(name = "job_runs_total")]
    ALL: Counter,
}

#[metrics(labels(job_name: &str))]
#[expect(non_snake_case, reason = "to be named `ALL`")]
struct LabelledAll {
    /// Runs.
    #[metric(name = "job_runs_total")]
    ALL: Counter,
}

#[metrics(labels(job_name: &str))]
struct With {
    /// Runs.
    #[metric(name = "job_runs_total")]
    with: Counter,
}

#[metrics(labels(job_name: &str))]
struct RawWith {
    /// Runs.
    #[metric(name = "job_runs_total")]
    r#with: Counter,
}

fn main() {}
