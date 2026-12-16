//! Process-level plumbing for a service's `main`, such as stopping it on a shutdown
//! signal.
//!
//! # Examples
//!
//! ```no_run
//! # async fn example(
//! #     server: impl uima_subsystem::Subsystem,
//! #     purge: impl uima_subsystem::Subsystem,
//! # ) -> anyhow::Result<()> {
//! use uima_cancel::{CancelExt as _, CancelToken};
//! use uima_subsystem::Subsystem as _;
//!
//! // Each part stops the others when it ends, such as when the server fails to bind.
//! let cancel = CancelToken::new();
//! let ((), served, purged) = tokio::join!(
//!     uima_runtime::cancel_on_shutdown_signal(&cancel),
//!     server.run(cancel.clone()).cancel_on_exit(&cancel),
//!     purge.run(cancel.clone()).cancel_on_exit(&cancel),
//! );
//! served?;
//! purged?;
//! # Ok(())
//! # }
//! ```

mod signal;
mod timeout;

pub use signal::{cancel_on_shutdown_signal, shutdown_signal};
pub use timeout::TimeoutExt;
