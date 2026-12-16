//! [`Task`], what a service does in the background, and [`TaskQueue`], which takes
//! it.

use std::fmt;
use std::future::Future;

use serde::Serialize;
use serde::de::DeserializeOwned;
use uima_core::{Failure, FailureKind, PortResult};

/// The port use cases add tasks through.
///
/// An app implements it on its transaction, so a task is added only if the rest of
/// the transaction is kept.
#[uima_port_macro::has_port]
pub trait TaskQueue: Send + Sync {
    /// Adds `task`, due at once.
    fn enqueue<T: Task>(&self, task: &T) -> impl Future<Output = PortResult<()>> + Send;
}

/// What a service does in the background, kept in the queue as JSON.
///
/// Changing one follows the rule in the [crate's doc](crate#changing-a-task).
pub trait Task: Serialize + DeserializeOwned + Send + Sync + 'static {
    /// Names the task in the queue. Each task in a service needs its own.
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

    /// `kind`.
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
    /// Fails when the task's `Serialize` does.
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
    use serde::Deserialize;
    use uima_testing::{assert, check};

    use super::*;

    #[derive(Debug, PartialEq, Deserialize, Serialize)]
    struct Charge {
        token: u32,
    }

    impl Task for Charge {
        const KIND: TaskKind = TaskKind::from_static("charge.v2");
    }

    /// One whose `Serialize` fails, with the secret in its message.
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
