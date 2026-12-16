//! [`PurgeJob`], which deletes the sign-ins that ended.

use tracing::debug;
use uima_cancel::CancelToken;
use uima_core::Failure;
use uima_time::{Clock, SystemClock};
use uima_worker::Job;

use super::RefreshTokenStore;

/// A [`Job`] that deletes from `S` each sign-in expired by the time from `C`, with
/// its tokens, for a runner such as
/// [`periodic::Runner`](uima_worker::periodic::Runner) to run.
///
/// A token of a deleted sign-in is as invalid as one of an expired sign-in, but
/// trading it in no longer revokes anything or counts as a reuse.
///
/// A cancelled run ends after the batch in progress, and the next run deletes the
/// rest.
///
/// Its name is the service's, as [`Job::name`] asks each job of a service to have
/// its own, such as one for the users' sign-ins and one for the admins'.
#[derive(Debug)]
pub struct PurgeJob<S, C = SystemClock> {
    name: &'static str,
    store: S,
    clock: C,
}

impl<S: RefreshTokenStore> PurgeJob<S> {
    /// Purges `store` by the system clock, as the job `name`.
    pub fn new(name: &'static str, store: S) -> Self {
        Self::on(name, store, SystemClock)
    }
}

impl<S: RefreshTokenStore, C: Clock> PurgeJob<S, C> {
    /// Purges `store` by the time from `clock`, as the job `name`.
    pub fn on(name: &'static str, store: S, clock: C) -> Self {
        Self { name, store, clock }
    }
}

impl<S: RefreshTokenStore, C: Clock> Job for PurgeJob<S, C> {
    fn name(&self) -> &str {
        self.name
    }

    async fn run_once(&mut self, cancel: &CancelToken) -> anyhow::Result<()> {
        let now = self.clock.now();
        let mut purged = 0;
        while !cancel.is_cancelled() {
            match self.store.purge(now).await.map_err(Failure::from)? {
                0 => break,
                batch => purged += batch,
            }
        }
        debug!(purged, "purged sign-ins that ended");
        Ok(())
    }
}
