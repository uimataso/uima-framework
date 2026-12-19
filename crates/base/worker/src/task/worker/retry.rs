//! The delay before a failed task's next attempt.

use std::time::Duration;

use uima_core::{Failure, PortError};
use uima_queue::Claim;

#[cfg(test)]
mod tests;

/// The most a task waits before its second attempt, doubling for each attempt
/// after.
const FIRST_DELAY: Duration = Duration::from_secs(30);
/// The longest backoff before any attempt, which a failure may ask to wait past.
const LONGEST_DELAY: Duration = Duration::from_secs(60 * 60);
/// The most a retry waits past the wait a [`Failure`] asks for, as a share of that
/// wait.
const ASKED_SPREAD: f64 = 0.1;

/// The delay before the attempt after `claim`'s, which failed with `error`.
///
/// It is the [`backoff`], or the wait a [`Failure`] in `error` asks for when that
/// is longer, up to [`ASKED_SPREAD`] of it longer. Where in that range is set by
/// the task and attempt, so tasks asked to wait together are retried apart.
pub(super) fn retry_delay(claim: &Claim, error: &anyhow::Error) -> Duration {
    let backoff = backoff(claim);
    match asked_wait(error) {
        Some(asked) if asked > backoff => {
            asked.saturating_add(asked.mul_f64(ASKED_SPREAD * spread(claim)))
        }
        _ => backoff,
    }
}

/// The wait a [`Failure`] in `error` asks for.
fn asked_wait(error: &anyhow::Error) -> Option<Duration> {
    error.chain().find_map(|cause| {
        if let Some(failure) = cause.downcast_ref::<Failure>() {
            return failure.retry_after();
        }
        match cause.downcast_ref::<PortError<!>>() {
            Some(PortError::Failed(failure)) => failure.retry_after(),
            _ => None,
        }
    })
}

/// The delay before the attempt after `claim`'s, between half and all of
/// [`FIRST_DELAY`] doubled for each attempt before, up to [`LONGEST_DELAY`]. Where
/// in that range is set by the task and attempt, so tasks failing together are
/// retried apart.
fn backoff(claim: &Claim) -> Duration {
    let doublings = claim.attempt.saturating_sub(1).min(31);
    let full = FIRST_DELAY
        .saturating_mul(1 << doublings)
        .min(LONGEST_DELAY);
    full.mul_f64(0.5 + 0.5 * spread(claim))
}

/// A number in `0.0..1.0` that looks random, the same for the same task and
/// attempt.
fn spread(claim: &Claim) -> f64 {
    // SplitMix64's finalizer.
    let mut x = claim.id.get().cast_unsigned() ^ (u64::from(claim.attempt) << 40);
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 31;
    // The top 53 bits, as many as an `f64` holds exactly.
    (x >> 11) as f64 / (1_u64 << 53) as f64
}
