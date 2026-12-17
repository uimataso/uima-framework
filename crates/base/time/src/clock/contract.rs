//! The cases a [`Clock`] passes, run by each adapter.

use uima_testing::{Cases, check};

use super::*;

/// How many times a case reads the clock, so a clock that keeps nanoseconds shows
/// them on some read, even one that lands on a whole microsecond now and then.
const READS: usize = 100;

/// Runs every case, each on its own clock from `isolated`.
pub async fn run_all<C: HasClock>(isolated: impl AsyncFn() -> C) {
    let mut cases = Cases::new(&isolated);
    cases.run(now_is_to_the_microsecond).await;
}

async fn now_is_to_the_microsecond<C: HasClock>(ctx: &C) {
    let finer = (0..READS)
        .map(|_| ctx.clock().now())
        .find(|now| now.subsec_nanosecond() % 1000 != 0);

    check!(finer == None);
}
