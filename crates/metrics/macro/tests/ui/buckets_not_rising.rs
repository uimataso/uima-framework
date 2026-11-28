use uima_metrics::{Histogram, metrics};

const NONE: &[f64] = &[];
const NAN: &[f64] = &[f64::NAN, 1.0];

#[metrics]
struct Metrics {
    /// No buckets.
    #[metric(name = "a_seconds", buckets = [])]
    a: Histogram,

    /// Falling buckets.
    #[metric(name = "b_seconds", buckets = [1.0, 0.5])]
    b: Histogram,

    /// Falling buckets by reference.
    #[metric(name = "c_seconds", buckets = &[1.0, 0.5])]
    c: Histogram,

    /// No buckets, as a constant.
    #[metric(name = "d_seconds", buckets = NONE)]
    d: Histogram,

    /// A bucket that isn't a number.
    #[metric(name = "e_seconds", buckets = NAN)]
    e: Histogram,

    /// An endless bucket among literals.
    #[metric(name = "f_seconds", buckets = [2.0, 1.0, f64::INFINITY])]
    f: Histogram,
}

fn main() {}
