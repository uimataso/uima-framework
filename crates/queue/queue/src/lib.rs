//! A queue of tasks a service does in the background, such as deleting a file once the row that
//! named it is gone, retried until done or given up.
//!
//! # Examples
//!
//! ```
//! use serde::{Deserialize, Serialize};
//! use uima_core::PortResult;
//! use uima_queue::{Task, TaskKind, TaskQueue};
//!
//! #[derive(Serialize, Deserialize)]
//! struct DeleteFile {
//!     key: String,
//! }
//!
//! impl Task for DeleteFile {
//!     const KIND: TaskKind = TaskKind::from_static("delete-file");
//! }
//!
//! async fn delete_file(queue: &impl TaskQueue, key: String) -> PortResult<()> {
//!     queue.enqueue(&DeleteFile { key }).await
//! }
//! ```
//!
//! # Running twice
//!
//! A task can run more than once, so running it again must do no harm. Tasks run in no set order,
//! so one best holds only an ID and reads the rest when it runs.
//!
//! # Changing a task
//!
//! Around a deploy, each release reads tasks the other added.
//!
//! - A change both can read, such as a new field with `#[serde(default)]`, keeps the kind.
//!   `testing::check_task_samples` catches most mistakes.
//! - Any other change is a new task of a new kind, such as `delete-file.v2`. The old one stays
//!   until none is left in the queue.
//!
//! # Features
//!
//! - `testing`: adds `testing`, with a store in memory and `check_task_samples`, and the
//!   `contract` every store passes.

mod store;
mod task;
#[cfg(feature = "testing")]
pub mod testing;

#[cfg(feature = "testing")]
pub use store::contract;
pub use store::{Claim, ClaimedTask, TaskId, TaskStats, TaskStore, Written};
pub use task::{HasTaskQueue, Payload, Task, TaskKind, TaskQueue, UnreadablePayload};
