use uima_metrics::LabelValue;

#[derive(LabelValue)]
enum Outcome {
    Failed,
    #[label(rename = "failed")]
    GaveUp,
}

fn main() {}
