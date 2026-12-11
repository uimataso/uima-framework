//! Background work in a service, such as a job that runs on a schedule, or one that runs the
//! tasks of a queue.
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
mod task;

pub use job::{Job, JobMetrics, Measured};
pub use locked::{Locked, LockedMetrics};
pub use task::{TaskConfig, TaskHandler, TaskJob, TaskMetrics, TaskTimeout};
