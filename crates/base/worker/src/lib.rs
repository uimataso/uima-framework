//! Background work in a service, such as a job that runs on a schedule.
//!
//! # Examples
//!
//! ```
//! # async fn example() -> anyhow::Result<()> {
//! use std::time::Duration;
//!
//! use uima_cancel::CancelToken;
//! use uima_subsystem::Subsystem as _;
//! use uima_worker::{Job, periodic};
//!
//! struct PurgeExpiredSessions;
//!
//! impl Job for PurgeExpiredSessions {
//!     fn name(&self) -> &str {
//!         "purge-expired-sessions"
//!     }
//!
//!     async fn run_once(&mut self, _cancel: &CancelToken) -> anyhow::Result<()> {
//!         Ok(())
//!     }
//! }
//!
//! let config = periodic::Config {
//!     behavior: periodic::Behavior::AfterStart { every: periodic::Period::from_secs(60) },
//!     first_run: periodic::FirstRun::Immediately,
//! };
//! let purge = periodic::Runner::new(PurgeExpiredSessions, config);
//! let cancel = CancelToken::new();
//! # cancel.cancel();
//! purge.run(cancel).await?;
//! # Ok(())
//! # }
//! ```

mod job;
mod locked;
pub mod periodic;

pub use job::{Job, JobMetrics, Measured};
pub use locked::{Locked, LockedMetrics};

#[cfg(test)]
mod tests {
    use uima_testing::check;

    use crate::periodic::RunnerMetrics;
    use crate::{JobMetrics, LockedMetrics};

    #[test]
    fn all_names_every_metric_the_worker_records() {
        let names =
            |all: &[uima_metrics::Description]| all.iter().map(|d| d.name).collect::<Vec<_>>();

        check!(
            names(JobMetrics::ALL)
                == [
                    "job_last_attempt_timestamp_seconds",
                    "job_last_success_timestamp_seconds",
                    "job_runs_total",
                ]
        );
        check!(names(LockedMetrics::ALL) == ["job_lock_tries_total", "job_locks_lost_total"]);
        check!(names(RunnerMetrics::ALL) == ["job_started_timestamp_seconds"]);
    }
}
