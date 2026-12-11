//! Test helpers for tasks and code that adds or runs them.

use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;
use tokio::time::Instant;
use uima_core::PortResult;

use crate::{
    Claim, ClaimedTask, Payload, Task, TaskId, TaskKind, TaskQueue, TaskStats, TaskStore, Written,
};

/// The longest a task is leased or delayed, as an [`Instant`] can be too late to hold.
const CENTURY: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

/// Checks that this release and older ones can read each other's `T`.
///
/// `samples` holds the JSON of a `T` from each release that changed it, so a change adds one and
/// leaves the others as they are. Each must read as a `T`, which must be written with everything
/// the sample had.
///
/// It misses a value only the new release writes, such as a new enum variant or a null, and a new
/// meaning, such as seconds for milliseconds.
///
/// ```
/// # use serde::{Deserialize, Serialize};
/// # use uima_queue::{Task, TaskKind};
/// # #[derive(Serialize, Deserialize)]
/// # struct DeleteFile { key: String, #[serde(default)] bucket: Option<String> }
/// # impl Task for DeleteFile {
/// #     const KIND: TaskKind = TaskKind::from_static("delete-file");
/// # }
/// uima_queue::testing::check_task_samples::<DeleteFile>(&[
///     r#"{"key": "a.png"}"#,
///     r#"{"key": "a.png", "bucket": "photos"}"#,
/// ]);
/// ```
///
/// # Panics
///
/// If a sample fails, or there is none.
#[track_caller]
pub fn check_task_samples<T: Task>(samples: &[&str]) {
    let kind = T::KIND;
    if samples.is_empty() {
        panic!("a {kind} task has no samples");
    }
    for sample in samples {
        // `panic!` outside a closure, so it points at the caller.
        let old: Value = match serde_json::from_str(sample) {
            Ok(old) => old,
            Err(error) => panic!("a sample isn't JSON: {error}\n{sample}"),
        };
        let task: T = match serde_json::from_str(sample) {
            Ok(task) => task,
            Err(error) => {
                panic!("a {kind} task of an older release doesn't read: {error}\n{sample}")
            }
        };
        // Through the text a store keeps, as a number's text and `Value` can differ.
        let written = Payload::of(&task)
            .map_err(anyhow::Error::from)
            .and_then(|payload| Ok(serde_json::from_str(payload.as_json())?));
        let new: Value = match written {
            Ok(new) => new,
            Err(error) => panic!("a {kind} task can't be written: {error}\n{sample}"),
        };
        if let Some(lost) = lost(&old, &new) {
            panic!(
                "a {kind} task of this release doesn't read in an older one, which needs {lost}\n\
                 sample: {sample}\n\
                 now:    {new}"
            );
        }
    }
}

/// A [`TaskQueue`] and [`TaskStore`] in memory, on tokio's clock, so a test can pause it.
#[derive(Debug, Default)]
pub struct MemoryTaskStore {
    tasks: Mutex<Tasks>,
}

impl MemoryTaskStore {
    /// Runs `write` on the task of `claim`, unless the claim is lost.
    fn write(&self, claim: &Claim, write: impl FnOnce(&mut Vec<Kept>, usize)) -> Written {
        let kept = &mut self.tasks.lock().unwrap().kept;
        let held = kept.iter().position(|task| {
            task.id == claim.id && task.attempt == claim.attempt && !task.given_up
        });
        match held {
            Some(at) => {
                write(kept, at);
                Written::Done
            }
            None => Written::LostClaim,
        }
    }
}

impl TaskQueue for MemoryTaskStore {
    async fn enqueue<T: Task>(&self, task: &T) -> PortResult<()> {
        let payload = Payload::of(task)?;
        let mut tasks = self.tasks.lock().unwrap();
        tasks.added += 1;
        let now = Instant::now();
        let kept = Kept {
            id: TaskId::new(tasks.added).expect("an ID counts from 1"),
            kind: T::KIND,
            payload,
            attempt: 0,
            added_at: now,
            due_at: now,
            given_up: false,
        };
        tasks.kept.push(kept);
        Ok(())
    }
}

impl TaskStore for MemoryTaskStore {
    async fn claim(
        &self,
        kind: TaskKind,
        limit: u32,
        lease: Duration,
    ) -> PortResult<Vec<ClaimedTask>> {
        let now = Instant::now();
        let mut tasks = self.tasks.lock().unwrap();
        let mut due: Vec<&mut Kept> = tasks
            .kept
            .iter_mut()
            .filter(|task| task.kind == kind && !task.given_up && task.due_at <= now)
            .collect();
        due.sort_by_key(|task| (task.due_at, task.id));
        let claimed = due
            .into_iter()
            .take(limit as usize)
            .map(|task| {
                task.attempt += 1;
                task.due_at = now + lease.min(CENTURY);
                ClaimedTask {
                    claim: Claim {
                        id: task.id,
                        attempt: task.attempt,
                    },
                    payload: task.payload.clone(),
                }
            })
            .collect();
        Ok(claimed)
    }

    async fn complete(&self, claim: &Claim) -> PortResult<Written> {
        Ok(self.write(claim, |kept, at| {
            kept.remove(at);
        }))
    }

    async fn retry(&self, claim: &Claim, delay: Duration) -> PortResult<Written> {
        Ok(self.write(claim, |kept, at| {
            kept[at].due_at = Instant::now() + delay.min(CENTURY);
        }))
    }

    async fn give_up(&self, claim: &Claim) -> PortResult<Written> {
        Ok(self.write(claim, |kept, at| kept[at].given_up = true))
    }

    async fn stats(&self, kind: TaskKind) -> PortResult<TaskStats> {
        let tasks = self.tasks.lock().unwrap();
        let (given_up, pending): (Vec<&Kept>, Vec<&Kept>) = tasks
            .kept
            .iter()
            .filter(|task| task.kind == kind)
            .partition(|task| task.given_up);
        Ok(TaskStats {
            pending: pending.len() as u64,
            oldest_age: pending.iter().map(|task| task.added_at.elapsed()).max(),
            given_up: given_up.len() as u64,
        })
    }
}

#[derive(Debug, Default)]
struct Tasks {
    added: i64,
    kept: Vec<Kept>,
}

#[derive(Debug)]
struct Kept {
    id: TaskId,
    kind: TaskKind,
    payload: Payload,
    attempt: u32,
    added_at: Instant,
    due_at: Instant,
    given_up: bool,
}

/// The JSON pointer of what `new` doesn't have as `old` does, if any.
fn lost(old: &Value, new: &Value) -> Option<String> {
    match (old, new) {
        (Value::Object(old), Value::Object(new)) => old.iter().find_map(|(key, old)| {
            let lost = match new.get(key) {
                Some(new) => lost(old, new)?,
                None => String::new(),
            };
            Some(format!("/{key}{lost}"))
        }),
        (Value::Array(old), Value::Array(new)) if old.len() == new.len() => old
            .iter()
            .zip(new)
            .enumerate()
            .find_map(|(at, (old, new))| {
                let lost = lost(old, new)?;
                Some(format!("/{at}{lost}"))
            }),
        _ if old == new => None,
        _ => Some(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use std::panic::catch_unwind;

    use serde::{Deserialize, Serialize};
    use uima_testing::check;

    use super::*;
    use crate::contract;

    #[derive(Serialize, Deserialize)]
    struct Resize {
        #[serde(alias = "name")]
        key: String,
        #[serde(default)]
        sizes: Vec<Size>,
    }

    #[derive(Serialize, Deserialize)]
    struct Size {
        width: u32,
        #[serde(default)]
        scale: f32,
    }

    impl Task for Resize {
        const KIND: TaskKind = TaskKind::from_static("resize");
    }

    #[tokio::test(start_paused = true)]
    async fn the_memory_store_passes_the_contract() {
        contract::run_all(async || MemoryTaskStore::default()).await;
    }

    #[test]
    fn samples_both_releases_read_pass() {
        check_task_samples::<Resize>(&[
            r#"{"key": "a"}"#,
            r#"{"key": "a", "sizes": [{"width": 1}, {"width": 2, "scale": 0.1}]}"#,
        ]);
    }

    #[test]
    fn a_value_written_otherwise_is_lost() {
        for (old, new, expected) in [
            (r#"{"a": 1}"#, r#"{"a": 1, "b": 2}"#, None),
            (r#"{"a": 1}"#, r#"{"a": 2}"#, Some("/a")),
            (r#"{"a": null}"#, "{}", Some("/a")),
            (r#"{"a": [1]}"#, r#"{"a": [1, 2]}"#, Some("/a")),
            (r#"{"a": [1, 2]}"#, r#"{"a": [1]}"#, Some("/a")),
            (r#"{"a": {"b": 1}}"#, r#"{"a": "b"}"#, Some("/a")),
        ] {
            let parse = |json| serde_json::from_str(json).unwrap();
            check!(
                lost(&parse(old), &parse(new)).as_deref() == expected,
                "{old} {new}"
            );
        }
    }

    #[test]
    fn samples_one_release_does_not_read_panic() {
        for (why, samples, says) in [
            ("no samples", &[][..], "no samples"),
            ("not JSON", &["{"], "isn't JSON"),
            ("missing", &["{}"], "older release doesn't read"),
            (
                "another type",
                &[r#"{"key": 1}"#],
                "older release doesn't read",
            ),
            ("renamed", &[r#"{"name": "a"}"#], "needs /name"),
            ("removed", &[r#"{"key": "a", "old": 1}"#], "needs /old"),
            (
                "removed, nested",
                &[r#"{"key": "a", "sizes": [{"width": 1}, {"width": 2, "old": 3}]}"#],
                "needs /sizes/1/old",
            ),
            (
                "in a later sample",
                &[r#"{"key": "a"}"#, r#"{"key": "a", "old": 1}"#],
                "needs /old",
            ),
        ] {
            let panic = catch_unwind(|| check_task_samples::<Resize>(samples)).unwrap_err();
            let message = panic
                .downcast_ref::<String>()
                .unwrap_or_else(|| panic!("{why}: no message"));
            check!(message.contains(says), "{why}");
        }
    }
}
