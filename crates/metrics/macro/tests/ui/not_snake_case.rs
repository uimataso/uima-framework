use uima_metrics::{Gauge, metrics};

#[metrics]
struct Metrics {
    /// Decodes waiting.
    #[metric(name = "decodesWaiting")]
    waiting: Gauge,
}

fn main() {}
