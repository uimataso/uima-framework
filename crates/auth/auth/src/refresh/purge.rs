//! [`PurgeJob`], which deletes the sign-ins that ended.

use tracing::debug;
use uima_cancel::CancelToken;
use uima_core::Failure;
use uima_time::{Clock, SystemClock};
use uima_worker::Job;

use super::RefreshTokenStore;

/// A [`Job`] that deletes from `S` each sign-in expired by the time from `C`, with its tokens, for
/// a runner such as [`periodic::Runner`](uima_worker::periodic::Runner) to run.
///
/// A token of a deleted sign-in is as invalid as one of an expired sign-in, but trading it in no
/// longer revokes anything or counts as a reuse.
#[derive(Debug)]
pub struct PurgeJob<S, C = SystemClock> {
    store: S,
    clock: C,
}

impl<S: RefreshTokenStore> PurgeJob<S> {
    /// Purges `store` by the system clock.
    pub fn new(store: S) -> Self {
        Self::on(store, SystemClock)
    }
}

impl<S: RefreshTokenStore, C: Clock> PurgeJob<S, C> {
    /// Purges `store` by the time from `clock`.
    pub fn on(store: S, clock: C) -> Self {
        Self { store, clock }
    }
}

impl<S: RefreshTokenStore, C: Clock> Job for PurgeJob<S, C> {
    fn name(&self) -> &str {
        "purge-refresh-tokens"
    }

    async fn run_once(&mut self, _cancel: &CancelToken) -> anyhow::Result<()> {
        let purged = self
            .store
            .purge(self.clock.now())
            .await
            .map_err(Failure::from)?;
        debug!(purged, "purged the sign-ins that ended");
        Ok(())
    }
}
