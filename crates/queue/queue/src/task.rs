//! [`Task`], what a service does in the background, and [`TaskQueue`], which takes
//! it.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use uima_core::{Failure, FailureKind, PortResult};
use uima_time::jiff::Timestamp;
use uima_time::{Clock, TimestampExt as _};

/// The port use cases add tasks through.
///
/// An app serves it through [`TaskQueueOn`] on its context and its transaction, so
/// a task added in a transaction is kept only if the rest of it is.
#[uima_port_macro::has_port]
pub trait TaskQueue: Send + Sync {
    /// Adds `task`, due `delay` from now on the store's clock, at most a century.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the task
    /// doesn't serialize to JSON, or the store fails.
    fn enqueue_after<T: Task>(
        &self,
        task: &T,
        delay: Duration,
    ) -> impl Future<Output = PortResult<()>> + Send;

    /// Adds `task`, due at once.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the task
    /// doesn't serialize to JSON, or the store fails.
    fn enqueue<T: Task>(&self, task: &T) -> impl Future<Output = PortResult<()>> + Send {
        self.enqueue_after(task, Duration::ZERO)
    }

    /// Adds `task`, due at `at` on `clock`, or at once when `at` has passed.
    ///
    /// The store keeps it as a delay from now, so a store whose clock differs from
    /// `clock` makes it due off by as much.
    ///
    /// # Errors
    ///
    /// Fails with [`PortError::Failed`](uima_core::PortError::Failed) when the task
    /// doesn't serialize to JSON, or the store fails.
    ///
    /// # Panics
    ///
    /// When `clock`'s [`now`](uima_time::Clock::now) panics.
    fn enqueue_at<T: Task>(
        &self,
        task: &T,
        at: Timestamp,
        clock: &impl Clock,
    ) -> impl Future<Output = PortResult<()>> + Send {
        self.enqueue_after(task, at.saturating_duration_since(clock.now()))
    }
}

/// Serves [`TaskQueue`] through a queue it lends per call, which borrows its
/// connection from `self`.
///
/// A store's crate gives the queue, and an app implements this on its context and
/// its transaction, so a task added in the transaction goes on its connection:
///
/// ```
/// use std::time::Duration;
///
/// use uima_core::PortResult;
/// use uima_queue::{Task, TaskQueue, TaskQueueOn};
///
/// // A store crate's queue, on a borrowed connection.
/// struct Queue<'a> {
///     conn: &'a Conn,
/// }
///
/// impl TaskQueue for Queue<'_> {
///     async fn enqueue_after<T: Task>(&self, task: &T, delay: Duration) -> PortResult<()> {
///         # let _ = (self.conn, task, delay);
///         Ok(())
///     }
/// }
///
/// // The app's transaction.
/// struct Transaction {
///     conn: Conn,
/// }
///
/// impl TaskQueueOn for Transaction {
///     type Queue<'a> = Queue<'a>;
///
///     fn queue_on(&self) -> Queue<'_> {
///         Queue { conn: &self.conn }
///     }
/// }
/// # struct Conn;
/// ```
pub trait TaskQueueOn: Send + Sync {
    /// The queue lent, which borrows from `self`.
    type Queue<'a>: TaskQueue
    where
        Self: 'a;

    /// Lends the queue.
    fn queue_on(&self) -> Self::Queue<'_>;
}

impl<U: TaskQueueOn> TaskQueue for U {
    async fn enqueue_after<T: Task>(&self, task: &T, delay: Duration) -> PortResult<()> {
        self.queue_on().enqueue_after(task, delay).await
    }
}

/// What a service does in the background, kept in the queue as JSON.
///
/// Changing one follows the rule in the [crate's doc](crate#changing-a-task).
pub trait Task: Serialize + DeserializeOwned + Send + Sync + 'static {
    /// Names the task in the queue.
    ///
    /// Each task in a service needs its own `KIND`.
    const KIND: TaskKind;
}

/// The name of a [`Task`] in the queue, 1 to [`TaskKind::MAX_LEN`] lowercase ASCII
/// letters, digits, `-` and `.`.
// Written by hand, not with `uima_core::text!`, so it is `Copy` and `from_static` can be `const`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskKind(&'static str);

impl TaskKind {
    /// The longest kind.
    pub const MAX_LEN: usize = 63;

    /// The kind `kind` from static text, checked against the type's rule, at compile
    /// time in a const.
    ///
    /// # Panics
    ///
    /// Panics for a kind the type's rule doesn't allow, so a constant one doesn't
    /// compile:
    ///
    /// ```compile_fail
    /// const KIND: uima_queue::TaskKind = uima_queue::TaskKind::from_static("DeleteFile");
    /// # let _ = KIND;
    /// ```
    pub const fn from_static(kind: &'static str) -> Self {
        let bytes = kind.as_bytes();
        let mut valid = !bytes.is_empty() && bytes.len() <= Self::MAX_LEN;
        let mut at = 0;
        while at < bytes.len() {
            valid &= matches!(bytes[at], b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.');
            at += 1;
        }
        if !valid {
            panic!("a task's kind must be 1 to 63 of a-z, 0-9, - and .");
        }
        Self(kind)
    }

    /// The kind as text.
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for TaskKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// A [`Task`] as the JSON a store keeps, which its `Debug` doesn't show, as it may
/// hold a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Payload(String);

impl Payload {
    /// `task` as JSON.
    ///
    /// # Errors
    ///
    /// Fails with a [`Failure`] of [`FailureKind::Other`] when the task's `Serialize`
    /// does.
    pub fn of<T: Task>(task: &T) -> Result<Self, Failure> {
        // Without serde's message, which can hold what the task does.
        let json = serde_json::to_string(task).map_err(|_| {
            let error = anyhow::anyhow!("failed to write a task of kind {} as JSON", T::KIND);
            Failure::new(FailureKind::Other, error)
        })?;
        Ok(Self(json))
    }

    /// The JSON a store kept.
    pub fn from_json(json: String) -> Self {
        Self(json)
    }

    /// The JSON, for a store to keep.
    pub fn as_json(&self) -> &str {
        &self.0
    }

    /// The task.
    ///
    /// # Errors
    ///
    /// Fails with [`UnreadablePayload`] when the JSON isn't a `T`, such as a payload of
    /// another kind of task.
    pub fn read<T: Task>(&self) -> Result<T, UnreadablePayload> {
        serde_json::from_str(&self.0).map_err(|_| UnreadablePayload { kind: T::KIND })
    }
}

impl fmt::Debug for Payload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Payload(..)")
    }
}

/// A [`Payload`] that can't be read as its task.
///
/// It doesn't say why, since the reason can hold what the payload does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnreadablePayload {
    kind: TaskKind,
}

impl fmt::Display for UnreadablePayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the payload can't be read as a task of kind {}",
            self.kind
        )
    }
}

impl std::error::Error for UnreadablePayload {}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde::Deserialize;
    use uima_testing::{assert, check};
    use uima_time::testing::SimulatedClock;

    use super::*;

    /// A queue that keeps the delay of each task added.
    #[derive(Default)]
    struct Delays(Mutex<Vec<Duration>>);

    impl TaskQueue for Delays {
        async fn enqueue_after<T: Task>(&self, _: &T, delay: Duration) -> PortResult<()> {
            self.0.lock().unwrap().push(delay);
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_task_added_at_once_or_at_a_time_is_added_with_the_delay_until_then() {
        let clock = SimulatedClock::new();
        let now = SimulatedClock::START;
        let queue = Delays::default();
        let task = Charge { token: 1 };

        queue.enqueue(&task).await.unwrap();
        queue
            .enqueue_at(&task, now + Duration::from_secs(90), &clock)
            .await
            .unwrap();
        queue.enqueue_at(&task, now, &clock).await.unwrap();
        queue
            .enqueue_at(&task, now - Duration::from_secs(90), &clock)
            .await
            .unwrap();

        check!(
            *queue.0.lock().unwrap()
                == [
                    Duration::ZERO,
                    Duration::from_secs(90),
                    Duration::ZERO,
                    Duration::ZERO
                ]
        );
    }

    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    struct Charge {
        token: u32,
    }

    impl Task for Charge {
        const KIND: TaskKind = TaskKind::from_static("charge.v2");
    }

    /// A task whose `Serialize` fails, with the secret in its message.
    #[derive(Deserialize)]
    struct Unwritable;

    impl Serialize for Unwritable {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("hunter2"))
        }
    }

    impl Task for Unwritable {
        const KIND: TaskKind = TaskKind::from_static("unwritable");
    }

    #[test]
    fn a_kind_takes_lowercase_letters_digits_hyphens_and_dots_only() {
        let longest: &str = "k".repeat(TaskKind::MAX_LEN).leak();
        for kind in ["k", "7", "delete-file", "delete-file.v2", longest] {
            check!(TaskKind::from_static(kind).as_str() == kind);
        }

        let too_long: &str = "k".repeat(TaskKind::MAX_LEN + 1).leak();
        for kind in ["", "Delete", "delete_file", "a b", "檔", too_long] {
            let made = std::panic::catch_unwind(|| TaskKind::from_static(kind));
            check!(made.is_err(), "{kind:?}");
        }
    }

    #[test]
    fn a_payload_reads_back_as_its_task() {
        let payload = Payload::of(&Charge { token: 7 }).unwrap();

        check!(payload.as_json() == r#"{"token":7}"#);
        check!(format!("{payload:?}") == "Payload(..)");
        let kept = Payload::from_json(payload.as_json().to_owned());
        check!(kept.read::<Charge>() == Ok(Charge { token: 7 }));
    }

    #[test]
    fn a_payload_that_is_not_its_task_s_fails_without_showing_it() {
        for json in ["", "{", "{}", r#"{"token":"hunter2"}"#] {
            let payload = Payload::from_json(json.to_owned());
            assert!(let Err(error) = payload.read::<Charge>(), "{json}");
            check!(error.to_string() == "the payload can't be read as a task of kind charge.v2");
            check!(!format!("{payload:?} {error:?}").contains("hunter2"));
        }
    }

    #[test]
    fn a_task_that_cannot_be_written_fails_without_showing_it() {
        let error = Payload::of(&Unwritable).unwrap_err();

        check!(error.to_string() == "failed to write a task of kind unwritable as JSON");
        check!(!format!("{error:?}").contains("hunter2"));
    }
}
