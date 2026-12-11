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
//! A task runs at least once, so it may run again after it was done, as when its instance is gone
//! before saying so. Tasks run in no set order, and several at once, so a task best holds only an
//! ID and reads the rest when it runs, rather than what may be out of date by then.
//!
//! # Changing a task
//!
//! Tasks of the release before are still in the queue after a deploy, and both releases run
//! during it, so each reads the other's.
//!
//! - A change both can read, such as a new field with `#[serde(default)]`, keeps the kind.
//!   `testing::check_task_samples` catches most that aren't, such as a renamed field. It can't
//!   tell that the old release refuses what the samples don't hold, such as a new variant of an
//!   enum, a null, a bigger number, or any new field under `#[serde(deny_unknown_fields)]`. Nor
//!   can it tell a new meaning, such as seconds for milliseconds.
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
