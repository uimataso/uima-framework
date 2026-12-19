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

use std::any::Any;

mod job;
mod locked;
pub mod periodic;
pub mod task;

pub use job::{Job, JobMetrics, Measured};
pub use locked::{Locked, LockedMetrics};

/// A panic as an error, with the message it was raised with when it has one.
fn panic_error(panic: Box<dyn Any + Send>) -> anyhow::Error {
    let message = panic
        .downcast::<String>()
        .map(|message| *message)
        .or_else(|panic| {
            panic
                .downcast::<&str>()
                .map(|message| (*message).to_owned())
        })
        .unwrap_or_else(|_| "no message".to_owned());
    anyhow::anyhow!(message)
}

#[cfg(test)]
mod tests {
    use uima_testing::{assert, check};

    use super::*;
    use crate::periodic::RunnerMetrics;
    use crate::task::WorkerMetrics;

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
        check!(
            names(WorkerMetrics::ALL)
                == [
                    "task_queue_pending_tasks",
                    "task_queue_oldest_pending_age_seconds",
                    "task_queue_given_up_tasks",
                ]
        );
    }

    #[test]
    fn a_panic_is_an_error_with_its_message_whether_fixed_or_formatted() {
        let number = 7;
        let panics = [
            (std::panic::catch_unwind(|| panic!("broken")), "broken"),
            (
                std::panic::catch_unwind(|| panic!("broken {number}")),
                "broken 7",
            ),
            (
                std::panic::catch_unwind(|| std::panic::panic_any(number)),
                "no message",
            ),
        ];
        for (panic, message) in panics {
            assert!(let Err(panic) = panic);
            check!(panic_error(panic).to_string() == message);
        }
    }
}
