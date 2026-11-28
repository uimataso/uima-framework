use uima_metrics::{Gauge, metrics};

#[metrics]
struct Metrics {
    /// Decodes waiting.
    #[metric(name = "decodes_waiting", buckets = [1.0])]
    waiting: Gauge,
}

fn main() {}
