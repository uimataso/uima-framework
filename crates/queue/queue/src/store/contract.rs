//! The cases a [`TaskStore`] passes, run by each adapter.
//!
//! Cases that wait for a lease or a delay to end do so with tokio's clock, so on a
//! store with its own clock they take a few seconds each.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use uima_testing::{Cases, assert, check};

use super::*;
use crate::{HasTaskQueue, Task, TaskQueue as _};

/// A lease or a delay no case waits out.
const LONG: Duration = Duration::from_secs(60);

/// A lease or a delay the cases wait out.
const SHORT: Duration = Duration::from_secs(1);

/// Long enough after [`SHORT`] that it has ended.
const ENDED: Duration = Duration::from_millis(1500);

/// Runs every case, each on its own empty store from `isolated`.
///
/// # Panics
///
/// When any case fails, once every case has run, listing each failed one.
pub async fn run_all<S: HasTaskQueue + TaskStore>(isolated: impl AsyncFn() -> S) {
    let mut cases = Cases::new(&isolated);
    cases.run(claim_takes_an_added_task).await;
    cases.run(claim_takes_only_its_kind).await;
    cases
        .run(claim_takes_at_most_its_limit_due_longest_first)
        .await;
    cases.run(claims_at_once_take_a_task_once).await;
    cases
        .run(a_claimed_task_is_due_again_once_its_lease_ends)
        .await;
    cases.run(a_lease_runs_from_the_claim).await;
    cases
        .run(a_late_write_is_made_until_the_task_is_claimed_again)
        .await;
    cases.run(a_completed_task_is_gone).await;
    cases.run(a_task_added_with_a_delay_is_due_after_it).await;
    cases.run(a_retried_task_is_due_after_the_delay).await;
    cases
        .run(a_retried_task_is_due_at_once_without_a_delay)
        .await;
    cases.run(a_given_up_task_is_never_claimed).await;
    cases.run(a_write_changes_only_its_own_task).await;
    cases.run(a_lost_claim_writes_nothing).await;
    cases.run(a_failure_s_error_of_any_text_is_written).await;
    cases.run(the_longest_lease_and_delay_are_taken).await;
    cases.run(stats_count_tasks_of_their_kind).await;
    cases.run(the_lag_is_the_task_s_due_longest_ago).await;
    cases.run(a_task_added_without_a_delay_lags_at_once).await;
    cases.run(a_task_doesnt_lag_until_it_comes_due).await;
    cases.run(a_given_up_task_doesnt_lag).await;
    cases.run(a_retried_task_lags_from_its_retry_s_end).await;
    cases.run(a_claimed_task_lags_from_its_lease_s_end).await;
}

async fn claim_takes_an_added_task<S: HasTaskQueue + TaskStore>(store: &S) -> anyhow::Result<()> {
    check!(store.claim(Note::KIND, 10, LONG).await? == []);
    // Text a store could mangle, down to a NUL.
    let text = "a \"quoted\" \\ 檔\n\0";
    store.task_queue().enqueue(&Note::new(text)).await?;

    let claimed = claim_one(store, LONG).await?;

    check!(claimed.claim.attempt == 1);
    check!(claimed.payload.read::<Note>()? == Note::new(text));
    Ok(())
}

async fn claim_takes_only_its_kind<S: HasTaskQueue + TaskStore>(store: &S) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Other {}).await?;
    check!(store.claim(Note::KIND, 10, LONG).await? == []);

    store.task_queue().enqueue(&Note::new("a")).await?;
    check!(claim_texts(store, 10).await? == ["a"]);
    check!(store.claim(Other::KIND, 10, LONG).await?.len() == 1);
    Ok(())
}

async fn claim_takes_at_most_its_limit_due_longest_first<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    for text in ["a", "b", "c"] {
        store.task_queue().enqueue(&Note::new(text)).await?;
        // So no two are due at the same time.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    check!(claim_texts(store, 0).await? == [""; 0]);
    check!(claim_texts(store, 2).await? == ["a", "b"]);
    let c = claim_one(store, LONG).await?.claim;

    // Due after one added later.
    store.task_queue().enqueue(&Note::new("d")).await?;
    tokio::time::sleep(Duration::from_millis(5)).await;
    store.retry(&c, Duration::ZERO, &failed()).await?;

    check!(claim_texts(store, 1).await? == ["d"]);
    check!(claim_texts(store, 1).await? == ["c"]);
    Ok(())
}

async fn claims_at_once_take_a_task_once<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    for at in 0..40 {
        store
            .task_queue()
            .enqueue(&Note::new(&at.to_string()))
            .await?;
    }

    let claim = || store.claim(Note::KIND, 10, LONG);
    let got = tokio::join!(claim(), claim(), claim(), claim());
    let mut got = [got.0?, got.1?, got.2?, got.3?].concat();
    // Claims that got in each other's way may have left some.
    got.extend(store.claim(Note::KIND, 40, LONG).await?);

    let ids: HashSet<i64> = got.iter().map(|task| task.claim.id.get()).collect();
    check!(got.len() == 40);
    check!(ids.len() == 40);
    Ok(())
}

async fn a_claimed_task_is_due_again_once_its_lease_ends<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    let first = claim_one(store, SHORT).await?.claim;
    check!(store.claim(Note::KIND, 10, LONG).await? == []);

    tokio::time::sleep(ENDED).await;

    let second = claim_one(store, LONG).await?.claim;
    check!(second.id == first.id);
    check!(second.attempt == 2);
    Ok(())
}

async fn a_lease_runs_from_the_claim<S: HasTaskQueue + TaskStore>(store: &S) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    // Due for longer than the lease.
    tokio::time::sleep(ENDED).await;
    claim_one(store, SHORT).await?;

    check!(store.claim(Note::KIND, 10, LONG).await? == []);
    Ok(())
}

async fn a_late_write_is_made_until_the_task_is_claimed_again<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    let [completed, retried, given_up] = claim_three(store, SHORT).await?;
    tokio::time::sleep(ENDED).await;

    check!(store.complete(&completed).await? == Written::Done);
    check!(store.retry(&retried, LONG, &failed()).await? == Written::Done);
    check!(store.give_up(&given_up, &failed()).await? == Written::Done);
    check!(store.claim(Note::KIND, 10, LONG).await? == []);
    Ok(())
}

async fn a_completed_task_is_gone<S: HasTaskQueue + TaskStore>(store: &S) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    store.task_queue().enqueue(&Note::new("b")).await?;
    let done = claim_one_of(store, 1, SHORT).await?;

    check!(store.complete(&done.claim).await? == Written::Done);

    tokio::time::sleep(ENDED).await;
    let left = claim_one(store, LONG).await?;
    check!(left.claim.id != done.claim.id);
    check!(store.stats(Note::KIND).await?.pending == 1);
    Ok(())
}

async fn a_task_added_with_a_delay_is_due_after_it<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    store
        .task_queue()
        .enqueue_after(&Note::new("later"), SHORT)
        .await?;
    store
        .task_queue()
        .enqueue_after(&Note::new("now"), Duration::ZERO)
        .await?;

    check!(claim_texts(store, 10).await? == ["now"]);
    tokio::time::sleep(ENDED).await;
    check!(claim_texts(store, 10).await? == ["later"]);
    Ok(())
}

async fn a_retried_task_is_due_after_the_delay<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    let claim = claim_one(store, LONG).await?.claim;

    check!(store.retry(&claim, SHORT, &failed()).await? == Written::Done);

    check!(store.claim(Note::KIND, 10, LONG).await? == []);
    tokio::time::sleep(ENDED).await;
    let again = claim_one(store, LONG).await?.claim;
    check!(again.id == claim.id);
    check!(again.attempt == 2);
    Ok(())
}

async fn a_retried_task_is_due_at_once_without_a_delay<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    let claim = claim_one(store, LONG).await?.claim;

    check!(store.retry(&claim, Duration::ZERO, &failed()).await? == Written::Done);

    check!(claim_texts(store, 10).await? == ["a"]);
    Ok(())
}

async fn a_given_up_task_is_never_claimed<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    let claim = claim_one(store, SHORT).await?.claim;

    check!(store.give_up(&claim, &failed()).await? == Written::Done);

    tokio::time::sleep(ENDED).await;
    check!(store.claim(Note::KIND, 10, LONG).await? == []);
    Ok(())
}

async fn a_write_changes_only_its_own_task<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    // All at the same attempt, as `held` is.
    let [completed, retried, given_up] = claim_three(store, LONG).await?;
    store.task_queue().enqueue(&Note::new("held")).await?;
    claim_one(store, LONG).await?;

    check!(store.complete(&completed).await? == Written::Done);
    check!(store.give_up(&given_up, &failed()).await? == Written::Done);
    check!(store.retry(&retried, Duration::ZERO, &failed()).await? == Written::Done);

    let stats = store.stats(Note::KIND).await?;
    check!((stats.pending, stats.given_up) == (2, 1));
    check!(claim_one(store, LONG).await?.claim.id == retried.id);
    Ok(())
}

async fn a_lost_claim_writes_nothing<S: HasTaskQueue + TaskStore>(store: &S) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    let lost = claim_one(store, SHORT).await?.claim;
    tokio::time::sleep(ENDED).await;
    let held = claim_one(store, LONG).await?.claim;

    check_lost(store, &lost, "claimed again").await?;
    check!(store.claim(Note::KIND, 10, LONG).await? == [], "still held");
    check!(store.stats(Note::KIND).await?.pending == 1);

    check!(store.complete(&held).await? == Written::Done);
    check_lost(store, &held, "completed").await?;

    store.task_queue().enqueue(&Note::new("b")).await?;
    let given_up = claim_one(store, LONG).await?.claim;
    check!(store.give_up(&given_up, &failed()).await? == Written::Done);
    check_lost(store, &given_up, "given up").await?;
    check!(store.stats(Note::KIND).await?.given_up == 1);
    Ok(())
}

async fn a_failure_s_error_of_any_text_is_written<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    // Text a store could mangle or refuse, down to a NUL, long and with a cause.
    let text = format!("a \"quoted\" \\ 檔\n\0{}", "x".repeat(100_000));
    let cause = std::io::Error::other(text.clone());
    let error = anyhow::Error::new(cause).context(text);
    let [retried, given_up, _] = claim_three(store, LONG).await?;

    check!(store.retry(&retried, Duration::ZERO, &*error).await? == Written::Done);
    check!(store.give_up(&given_up, &*error).await? == Written::Done);

    check!(claim_one(store, LONG).await?.claim.id == retried.id);
    check!(store.stats(Note::KIND).await?.given_up == 1);
    Ok(())
}

async fn the_longest_lease_and_delay_are_taken<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    let claim = claim_one(store, Duration::MAX).await?.claim;
    check!(store.claim(Note::KIND, 10, LONG).await? == []);

    check!(store.retry(&claim, Duration::MAX, &failed()).await? == Written::Done);
    check!(store.claim(Note::KIND, 10, LONG).await? == []);

    store
        .task_queue()
        .enqueue_after(&Note::new("b"), Duration::MAX)
        .await?;
    check!(store.claim(Note::KIND, 10, LONG).await? == []);
    Ok(())
}

async fn stats_count_tasks_of_their_kind<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    check!(store.stats(Note::KIND).await? == TaskStats::default());

    // A given-up task is neither pending nor due.
    store.task_queue().enqueue(&Note::new("given up")).await?;
    let claim = claim_one(store, LONG).await?.claim;
    store.give_up(&claim, &failed()).await?;
    store.task_queue().enqueue(&Other {}).await?;
    let stats = store.stats(Note::KIND).await?;
    check!(
        stats
            == TaskStats {
                given_up: 1,
                ..TaskStats::default()
            }
    );

    // Pending, but none due, as one waits to be retried, one is claimed and one was
    // added with a delay.
    store.task_queue().enqueue(&Note::new("retried")).await?;
    let claim = claim_one(store, LONG).await?.claim;
    store.retry(&claim, LONG, &failed()).await?;
    store.task_queue().enqueue(&Note::new("claimed")).await?;
    claim_one(store, LONG).await?;
    store
        .task_queue()
        .enqueue_after(&Note::new("later"), LONG)
        .await?;
    let stats = store.stats(Note::KIND).await?;
    check!((stats.pending, stats.lag) == (3, None));

    // Counted from when it came due, a gap after it was added.
    let gap = SHORT;
    store
        .task_queue()
        .enqueue_after(&Note::new("due"), gap)
        .await?;
    tokio::time::sleep(gap * 2).await;
    let stats = store.stats(Note::KIND).await?;
    check!((stats.pending, stats.given_up) == (4, 1));
    assert!(let Some(lag) = stats.lag);
    check!((gap..gap * 2).contains(&lag), "{lag:?}, as the due one's");
    Ok(())
}

async fn the_lag_is_the_task_s_due_longest_ago<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    let gap = SHORT;
    store.task_queue().enqueue(&Note::new("first")).await?;
    tokio::time::sleep(gap).await;
    store.task_queue().enqueue(&Note::new("second")).await?;
    tokio::time::sleep(gap).await;

    let stats = store.stats(Note::KIND).await?;

    assert!(let Some(lag) = stats.lag);
    check!(lag >= gap * 2, "{lag:?}, as the first one's");
    Ok(())
}

async fn a_task_added_without_a_delay_lags_at_once<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("now")).await?;
    check!(store.stats(Note::KIND).await?.lag.is_some());
    Ok(())
}

async fn a_task_doesnt_lag_until_it_comes_due<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    store
        .task_queue()
        .enqueue_after(&Note::new("soon"), SHORT)
        .await?;
    check!(store.stats(Note::KIND).await?.lag.is_none());
    Ok(())
}

async fn a_given_up_task_doesnt_lag<S: HasTaskQueue + TaskStore>(store: &S) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    let claim = claim_one(store, SHORT).await?.claim;
    tokio::time::sleep(ENDED).await;
    check!(store.give_up(&claim, &failed()).await? == Written::Done);
    check!(store.stats(Note::KIND).await?.lag.is_none());
    Ok(())
}

async fn a_retried_task_lags_from_its_retry_s_end<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    tokio::time::sleep(SHORT).await;
    let claim = claim_one(store, LONG).await?.claim;
    store.retry(&claim, SHORT, &failed()).await?;
    tokio::time::sleep(ENDED).await;

    let stats = store.stats(Note::KIND).await?;

    assert!(let Some(lag) = stats.lag);
    check!(lag < ENDED, "{lag:?}, from the retry's end");
    Ok(())
}

async fn a_claimed_task_lags_from_its_lease_s_end<S: HasTaskQueue + TaskStore>(
    store: &S,
) -> anyhow::Result<()> {
    store.task_queue().enqueue(&Note::new("a")).await?;
    tokio::time::sleep(SHORT).await;
    claim_one(store, SHORT).await?;
    tokio::time::sleep(ENDED).await;

    let stats = store.stats(Note::KIND).await?;

    assert!(let Some(lag) = stats.lag);
    check!(lag < ENDED, "{lag:?}, from the lease's end");
    Ok(())
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Note {
    text: String,
}

impl Task for Note {
    const KIND: TaskKind = TaskKind::from_static("contract.note");
}

impl Note {
    fn new(text: &str) -> Self {
        Self {
            text: text.to_owned(),
        }
    }
}

/// A task of another kind.
#[derive(Serialize, Deserialize)]
struct Other {}

impl Task for Other {
    const KIND: TaskKind = TaskKind::from_static("contract.other");
}

/// The one note that is due, claimed for `lease`.
async fn claim_one(store: &impl TaskStore, lease: Duration) -> anyhow::Result<ClaimedTask> {
    claim_one_of(store, 10, lease).await
}

/// The one note a claim of `limit` takes for `lease`.
async fn claim_one_of(
    store: &impl TaskStore,
    limit: u32,
    lease: Duration,
) -> anyhow::Result<ClaimedTask> {
    let mut claimed = store.claim(Note::KIND, limit, lease).await?;
    anyhow::ensure!(claimed.len() == 1, "claimed {} tasks", claimed.len());
    Ok(claimed.remove(0))
}

/// Claims of three notes, for `lease`.
async fn claim_three<S: HasTaskQueue + TaskStore>(
    store: &S,
    lease: Duration,
) -> anyhow::Result<[Claim; 3]> {
    for text in ["a", "b", "c"] {
        store.task_queue().enqueue(&Note::new(text)).await?;
    }
    let claimed = store.claim(Note::KIND, 3, lease).await?;
    anyhow::ensure!(claimed.len() == 3, "claimed {} tasks", claimed.len());
    Ok([claimed[0].claim, claimed[1].claim, claimed[2].claim])
}

/// What a task failed with, where a case doesn't look at it.
fn failed() -> std::io::Error {
    std::io::Error::other("the task failed")
}

/// The texts of the notes a claim of `limit` takes, sorted.
async fn claim_texts(store: &impl TaskStore, limit: u32) -> anyhow::Result<Vec<String>> {
    let mut texts = Vec::new();
    for task in store.claim(Note::KIND, limit, LONG).await? {
        texts.push(task.payload.read::<Note>()?.text);
    }
    texts.sort();
    Ok(texts)
}

async fn check_lost(store: &impl TaskStore, claim: &Claim, why: &str) -> anyhow::Result<()> {
    check!(store.complete(claim).await? == Written::LostClaim, "{why}");
    check!(
        store.retry(claim, Duration::ZERO, &failed()).await? == Written::LostClaim,
        "{why}"
    );
    check!(
        store.give_up(claim, &failed()).await? == Written::LostClaim,
        "{why}"
    );
    Ok(())
}
