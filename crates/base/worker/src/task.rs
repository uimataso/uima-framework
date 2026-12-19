//! Running a queue's tasks.
//!
//! A [`Handler`] runs the tasks of one kind, and a [`Worker`] claims them from a
//! [`TaskStore`](uima_queue::TaskStore) for it.

use std::future::Future;

use uima_queue::Task;

mod worker;

pub use worker::{Concurrency, Config, MaxAttempts, Poll, Timeout, Worker, WorkerMetrics};

/// Runs the tasks of one kind for a [`Worker`], whose example implements one.
pub trait Handler: Send + Sync + 'static {
    type Task: Task;

    /// Runs `task`.
    ///
    /// A task can run again after it succeeded, so running it twice must do no harm.
    ///
    /// It must not block its thread, as its timeout can drop it only where it awaits.
    ///
    /// # Errors
    ///
    /// Fails when the run went wrong, which retries the task later, or gives it up
    /// after its last attempt. The error is logged and kept with the task, so it must
    /// hold nothing secret.
    ///
    /// When a [`Failure`](uima_core::Failure) in the error's chain asks for a wait
    /// longer than the worker's backoff, the retry waits that long, and up to a tenth
    /// longer. `?` keeps that wait only for a port whose error is
    /// [`PortError<!>`](uima_core::PortError), one with no contract errors. Turn
    /// another port's error into a [`Failure`](uima_core::Failure) with
    /// [`failure_context`](uima_core::FailureContext::failure_context) to keep it.
    ///
    /// # Panics
    ///
    /// An implementation may panic. The [`Worker`] catches the panic and handles it as
    /// it does an error, with the panic's message as the error, so the message must
    /// hold nothing secret either.
    fn handle(&self, task: Self::Task) -> impl Future<Output = anyhow::Result<()>> + Send;
}
