use uima_metrics::LabelValue;

#[derive(LabelValue)]
enum Outcome {
    Failed(String),
}

fn main() {}
