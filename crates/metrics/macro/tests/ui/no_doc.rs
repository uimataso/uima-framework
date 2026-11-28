use uima_metrics::{Gauge, metrics};

#[metrics]
struct Metrics {
    #[metric(name = "decodes_waiting")]
    waiting: Gauge,
}

fn main() {}
