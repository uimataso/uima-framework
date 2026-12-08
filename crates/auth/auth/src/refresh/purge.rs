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
///
/// Its name is the service's, as [`Job::name`] asks each job of a service to have its own, such as
/// one for the users' sign-ins and one for the admins'.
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
