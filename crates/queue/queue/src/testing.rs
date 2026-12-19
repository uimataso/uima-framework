//! Test helpers for tasks and code that adds or runs them.

use std::error::Error;
use std::sync::Mutex;
use std::time::Duration;

use tokio::time::Instant;
use uima_core::PortResult;

use crate::{
    Claim, ClaimedTask, Payload, Task, TaskId, TaskKind, TaskQueue, TaskStats, TaskStore, Written,
};

/// The longest a task is leased or delayed, as an [`Instant`] can be too late to
/// hold.
const CENTURY: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

/// A [`TaskQueue`] and [`TaskStore`] in memory, on tokio's clock, so a test can
/// pause it.
#[derive(Debug, Default)]
pub struct MemoryTaskStore {
    tasks: Mutex<Tasks>,
}

impl MemoryTaskStore {
    /// Runs `write` on the task of `claim`, unless the claim is lost.
    fn write(&self, claim: &Claim, write: impl FnOnce(&mut Vec<Kept>, usize)) -> Written {
        let kept = &mut self
            .tasks
            .lock()
            .expect("a store's lock isn't poisoned")
            .kept;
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
    async fn enqueue_after<T: Task>(&self, task: &T, delay: Duration) -> PortResult<()> {
        let payload = Payload::of(task)?;
        let mut tasks = self.tasks.lock().expect("a store's lock isn't poisoned");
        tasks.added += 1;
        let now = Instant::now();
        let kept = Kept {
            id: TaskId::new(tasks.added).expect("an ID counts from 1"),
            kind: T::KIND,
            payload,
            attempt: 0,
            due_at: now + delay.min(CENTURY),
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
        let mut tasks = self.tasks.lock().expect("a store's lock isn't poisoned");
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

    async fn retry(
        &self,
        claim: &Claim,
        delay: Duration,
        _error: &(dyn Error + Send + Sync),
    ) -> PortResult<Written> {
        Ok(self.write(claim, |kept, at| {
            kept[at].due_at = Instant::now() + delay.min(CENTURY);
        }))
    }

    async fn give_up(
        &self,
        claim: &Claim,
        _error: &(dyn Error + Send + Sync),
    ) -> PortResult<Written> {
        Ok(self.write(claim, |kept, at| kept[at].given_up = true))
    }

    async fn stats(&self, kind: TaskKind) -> PortResult<TaskStats> {
        let now = Instant::now();
        let tasks = self.tasks.lock().expect("a store's lock isn't poisoned");
        let (given_up, pending): (Vec<&Kept>, Vec<&Kept>) = tasks
            .kept
            .iter()
            .filter(|task| task.kind == kind)
            .partition(|task| task.given_up);
        Ok(TaskStats {
            pending: pending.len() as u64,
            lag: pending
                .iter()
                .filter(|task| task.due_at <= now)
                .map(|task| now - task.due_at)
                .max(),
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
    due_at: Instant,
    given_up: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract;

    #[tokio::test(start_paused = true)]
    async fn the_memory_store_passes_the_contract() {
        contract::run_all(async || MemoryTaskStore::default()).await;
    }
}
