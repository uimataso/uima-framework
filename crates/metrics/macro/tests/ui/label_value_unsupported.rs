use uima_metrics::LabelValue;

#[derive(LabelValue)]
enum Generic<T> {
    Succeeded,
    Other(T),
}

#[derive(LabelValue)]
struct NotAnEnum;

fn main() {}
