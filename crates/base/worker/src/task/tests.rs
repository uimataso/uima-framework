use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use tracing::Level;
use uima_log_tracing_subscriber::testing::{CapturedEvent, LogCapture};
use uima_metrics::testing::MetricsCapture;
use uima_queue::testing::MemoryTaskStore;
use uima_queue::{TaskQueue as _, TaskStats};
use uima_testing::{assert, check};

use super::*;

const CONFIG: TaskConfig = TaskConfig {
    max_attempts: NonZeroU32::new(3).unwrap(),
    timeout: TaskTimeout::from_secs(10),
    concurrency: NonZeroUsize::new(2).unwrap(),
};

/// How long a `wait` task takes.
const WAIT: Duration = Duration::from_secs(5);
/// What a [`Secret`] holds, which no log may.
const SECRET: &str = "s3cr3t";

#[tokio::test(start_paused = true)]
async fn a_run_does_every_due_task_with_room_for_each() {
    let (store, mut job, handled) = setup(CONFIG);
    for _ in 0..5 {
        store.add("wait").await;
    }
    let started = Instant::now();

    job.run_once(&CancelToken::new()).await.unwrap();

    check!(handled.texts().len() == 5);
    check!(handled.most_at_once() == 2);
    check!(
        started.elapsed() == WAIT * 3,
        "one starts as soon as another ends"
    );
    check!(store.stats_now().await == TaskStats::default());
}

#[tokio::test(start_paused = true)]
async fn a_failed_task_is_retried_later_each_time_then_given_up() {
    let (store, mut job, handled) = setup(CONFIG);
    store.add("fail").await;
    let logs = LogCapture::start();

    // Due between 15 and 30 seconds after its first attempt, and 30 and 60 after its second.
    for (early, due) in [(14, 30), (29, 60)] {
        job.run_once(&CancelToken::new()).await.unwrap();
        let attempts = handled.texts().len();
        tokio::time::sleep(Duration::from_secs(early)).await;
        job.run_once(&CancelToken::new()).await.unwrap();
        check!(handled.texts().len() == attempts, "not yet due");
        tokio::time::sleep(Duration::from_secs(due - early)).await;
    }
    job.run_once(&CancelToken::new()).await.unwrap();

    check!(handled.texts() == ["fail"; 3]);
    let failed = logged(&logs, Level::WARN, "task failed");
    check!(failed.len() == 2);
    check!(failed[0].fields["error"] == "delete: down");
    check!(failed[0].fields["task_kind"] == "note");
    let given_up = logged(&logs, Level::ERROR, "task given up after its last attempt");
    assert!(let [given_up] = &given_up[..]);
    check!(given_up.fields["attempt"] == "3");
    check!(
        store.stats_now().await
            == TaskStats {
                given_up: 1,
                ..TaskStats::default()
            }
    );
}

#[tokio::test(start_paused = true)]
async fn a_failure_s_asked_wait_is_followed_unless_it_is_none() {
    // Shorter and longer than the first delay, which is 15 to 30 seconds.
    for (text, asked) in [("busy-port", 1), ("busy", 90)] {
        let (store, mut job, handled) = setup(CONFIG);
        store.add(text).await;

        job.run_once(&CancelToken::new()).await.unwrap();
        tokio::time::sleep(Duration::from_secs(asked - 1)).await;
        job.run_once(&CancelToken::new()).await.unwrap();
        check!(handled.texts().len() == 1, "{text}: not yet due");
        tokio::time::sleep(Duration::from_secs(1)).await;
        job.run_once(&CancelToken::new()).await.unwrap();
        check!(handled.texts().len() == 2, "{text}");
    }

    let (store, mut job, handled) = setup(CONFIG);
    store.add("busy-now").await;
    job.run_once(&CancelToken::new()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    job.run_once(&CancelToken::new()).await.unwrap();
    check!(handled.texts().len() == 1, "the first delay instead");
}

#[tokio::test(start_paused = true)]
async fn a_task_that_times_out_or_panics_fails() {
    let (store, mut job, handled) = setup(CONFIG);
    store.add("slow").await;
    store.add("panic").await;
    let logs = LogCapture::start();
    let started = Instant::now();

    let ran = job.run_once(&CancelToken::new()).await;

    check!(ran.is_ok());
    check!(started.elapsed() == CONFIG.timeout.get());
    check!(handled.texts().len() == 2);
    let timed_out = logged(&logs, Level::WARN, "task failed");
    assert!(let [timed_out] = &timed_out[..]);
    check!(timed_out.fields["error"] == "timed out after 10s");
    let panicked = logged(&logs, Level::ERROR, "task failed");
    assert!(let [panicked] = &panicked[..]);
    check!(panicked.fields["error"] == "broken");
    check!(store.stats_now().await.pending == 2);
}

#[tokio::test(start_paused = true)]
async fn a_task_that_can_t_be_read_fails_with_an_error_that_leaves_it_out() {
    let (store, mut job, handled) = setup(CONFIG);
    store.tasks.enqueue(&Secret::default()).await.unwrap();
    let logs = LogCapture::start();

    job.run_once(&CancelToken::new()).await.unwrap();

    check!(handled.texts().is_empty());
    let failed = logged(&logs, Level::ERROR, "task failed");
    assert!(let [failed] = &failed[..]);
    check!(failed.fields["error"] == "the payload can't be read as a task of kind note");
    check!(!logs.mentions(SECRET));
    check!(store.stats_now().await.pending == 1);
}

#[tokio::test(start_paused = true)]
async fn a_task_claimed_past_its_last_attempt_is_given_up_without_running() {
    let config = TaskConfig {
        max_attempts: NonZeroU32::MIN,
        ..CONFIG
    };
    let (store, mut job, handled) = setup(config);
    store.add("ok").await;
    // An instance that stopped during the task's last attempt.
    let lease = config.timeout.get() + LEASE_MARGIN;
    store.claim(Note::KIND, 1, lease).await.unwrap();
    tokio::time::sleep(lease).await;
    let logs = LogCapture::start();

    job.run_once(&CancelToken::new()).await.unwrap();

    check!(handled.texts().is_empty());
    check!(logs.has_message(Level::ERROR, "as its last attempt never ended"));
    check!(store.stats_now().await.given_up == 1);
}

#[tokio::test(start_paused = true)]
async fn once_cancelled_it_claims_no_more_and_ends_with_the_tasks_it_runs() {
    let config = TaskConfig {
        concurrency: NonZeroUsize::MIN,
        ..CONFIG
    };
    let (store, mut job, handled) = setup(config);
    store.add("wait").await;
    store.add("wait").await;
    let cancel = CancelToken::new();
    let started = Instant::now();

    let (ran, ()) = tokio::join!(job.run_once(&cancel), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        cancel.cancel();
    });

    check!(ran.is_ok());
    check!(started.elapsed() == WAIT);
    check!(handled.texts() == ["wait"]);
    check!(store.stats_now().await.pending == 1);
}

#[tokio::test(start_paused = true)]
async fn a_failed_claim_fails_the_run_once_its_tasks_end_unless_it_lost_to_another() {
    let config = TaskConfig {
        concurrency: NonZeroUsize::MIN,
        ..CONFIG
    };
    for (kind, fails) in [
        (FailureKind::Unavailable, true),
        (FailureKind::Conflict, false),
    ] {
        let (store, mut job, handled) = setup(config);
        store.add("wait").await;
        store.add("wait").await;
        let logs = LogCapture::start();

        let cancel = CancelToken::new();
        let (ran, ()) = tokio::join!(job.run_once(&cancel), async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            *store.claims_fail.lock().unwrap() = Some(kind);
        });

        check!(ran.is_err() == fails, "{kind:?}");
        if let Err(error) = ran {
            check!(format!("{error:#}") == "failed to claim tasks of kind note: store down");
        }
        check!(handled.texts() == ["wait"], "{kind:?}");
        let lost = logs.has_message(Level::DEBUG, "claim lost to another");
        check!(lost == !fails, "{kind:?}");
        check!(
            store.stats_now().await.pending == 1,
            "the task it ran is completed"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_write_that_isn_t_made_is_logged_and_the_task_runs_again_later() {
    let (store, mut job, handled) = setup(CONFIG);
    store.add("ok").await;
    store.writes_fail.store(true, Ordering::SeqCst);
    let logs = LogCapture::start();

    job.run_once(&CancelToken::new()).await.unwrap();

    let failed = logged(&logs, Level::WARN, "failed to complete a task");
    assert!(let [failed] = &failed[..]);
    check!(failed.fields["error"] == "store down");

    store.writes_fail.store(false, Ordering::SeqCst);
    tokio::time::sleep(CONFIG.timeout.get() + LEASE_MARGIN).await;
    job.run_once(&CancelToken::new()).await.unwrap();
    check!(handled.texts() == ["ok"; 2]);
    check!(store.stats_now().await == TaskStats::default());
}

#[tokio::test(start_paused = true)]
async fn a_claim_lasts_past_the_timeout_for_writing_what_came_of_the_run() {
    let (store, mut job, _) = setup(CONFIG);
    store.add("slow").await;
    store.add("slow").await;
    *store.writes_take.lock().unwrap() = LEASE_MARGIN - Duration::from_secs(1);
    let logs = LogCapture::start();
    let cancel = CancelToken::new();

    let (ran, ()) = tokio::join!(job.run_once(&cancel), async {
        // While its retry is written.
        tokio::time::sleep(CONFIG.timeout.get() + LEASE_MARGIN / 2).await;
        let other = store.claim(Note::KIND, 10, LEASE_MARGIN).await.unwrap();
        check!(other.is_empty(), "another instance claims nothing");
    });

    check!(ran.is_ok());
    check!(!logs.has_message(Level::WARN, "claim was lost"));
}

#[tokio::test(start_paused = true)]
async fn once_cancelled_it_ends_at_most_the_margin_past_the_timeout() {
    // Writes taking less than the margin, and more.
    for (writes_take, ends) in [(20, 30), (40, 40)] {
        let (store, mut job, _) = setup(CONFIG);
        store.add("slow").await;
        store.add("slow").await;
        *store.writes_take.lock().unwrap() = Duration::from_secs(writes_take);
        let logs = LogCapture::start();
        let cancel = CancelToken::new();
        let started = Instant::now();

        let (ran, ()) = tokio::join!(job.run_once(&cancel), async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            cancel.cancel();
        });

        check!(ran.is_ok());
        check!(
            started.elapsed() == Duration::from_secs(ends),
            "{writes_take}s writes"
        );
        let late = logged(&logs, Level::WARN, "failed to retry a task in time").len();
        check!(
            late == if writes_take > 30 { 2 } else { 0 },
            "{writes_take}s writes"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn a_run_on_a_busy_queue_ends_after_claiming_for_a_minute() {
    let config = TaskConfig {
        concurrency: NonZeroUsize::MIN,
        ..CONFIG
    };
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let (store, mut job, handled) = setup(config);
    for _ in 0..20 {
        store.add("wait").await;
    }
    let started = Instant::now();

    job.run_once(&CancelToken::new()).await.unwrap();

    check!(started.elapsed() == CLAIM_FOR);
    check!(handled.texts().len() == 12);
    let pending = metrics.gauge("task_queue_pending_tasks", &[("task_kind", "note")]);
    check!(pending == Some(8.0));
}

#[tokio::test(start_paused = true)]
async fn a_panic_reading_a_task_or_writing_it_is_logged() {
    let store = Store::default();
    store.tasks.enqueue(&Bomb).await.unwrap();
    let mut job = TaskJob::new(store.clone(), Bombs, CONFIG);
    let logs = LogCapture::start();

    job.run_once(&CancelToken::new()).await.unwrap();

    let failed = logged(&logs, Level::ERROR, "task failed");
    assert!(let [failed] = &failed[..]);
    check!(failed.fields["error"] == "bad bomb");
    check!(store.tasks.stats(Bomb::KIND).await.unwrap().pending == 1);

    let (store, mut job, _) = setup(CONFIG);
    store.add("ok").await;
    store.writes_panic.store(true, Ordering::SeqCst);
    let logs = LogCapture::start();

    job.run_once(&CancelToken::new()).await.unwrap();

    let panicked = logged(&logs, Level::ERROR, "settling a task panicked");
    assert!(let [panicked] = &panicked[..]);
    check!(panicked.fields["error"] == "store broken");
    check!(panicked.fields["task_kind"] == "note");
}

#[test]
fn its_name_is_the_kind() {
    let (_, job, _) = setup(CONFIG);
    check!(job.name() == "note");
}

#[tokio::test(start_paused = true)]
async fn the_metrics_show_the_store_s_stats_after_each_run() {
    let config = TaskConfig {
        max_attempts: NonZeroU32::MIN.saturating_add(1),
        ..CONFIG
    };
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let (store, mut job, _) = setup(config);
    store.add("busy").await;
    store.add("ok").await;
    tokio::time::sleep(Duration::from_secs(20)).await;

    job.run_once(&CancelToken::new()).await.unwrap();

    let gauge = |name| metrics.gauge(name, &[("task_kind", "note")]);
    check!(gauge("task_queue_pending_tasks") == Some(1.0));
    check!(gauge("task_queue_oldest_pending_age_seconds") == Some(20.0));
    check!(gauge("task_queue_given_up_tasks") == Some(0.0));

    tokio::time::sleep(Duration::from_secs(90)).await;
    job.run_once(&CancelToken::new()).await.unwrap();

    check!(gauge("task_queue_pending_tasks") == Some(0.0));
    check!(gauge("task_queue_oldest_pending_age_seconds") == Some(0.0));
    check!(gauge("task_queue_given_up_tasks") == Some(1.0));
}

#[test]
fn backoff_doubles_up_to_an_hour_and_spreads_tasks_apart() {
    let delay = |id, attempt| {
        let claim = Claim {
            id: uima_queue::TaskId::new(id).unwrap(),
            attempt,
        };
        backoff(&claim)
    };
    let secs = Duration::from_secs;
    for (attempt, full) in [(1, 30), (2, 60), (3, 120), (8, 3600), (u32::MAX, 3600)] {
        for id in 1..100 {
            let delay = delay(id, attempt);
            check!(
                (secs(full) / 2..=secs(full)).contains(&delay),
                "attempt {attempt}: {delay:?}"
            );
        }
    }

    // Evenly over the range, for each attempt.
    for attempt in 1..=4 {
        let full = secs(30 << (attempt - 1));
        let mut tenths = [0; 10];
        for id in 1..=1000 {
            let into = (delay(id, attempt) - full / 2).as_secs_f64() / (full / 2).as_secs_f64();
            tenths[((into * 10.0) as usize).min(9)] += 1;
        }
        check!(
            tenths.iter().all(|&count| (60..=140).contains(&count)),
            "attempt {attempt}: {tenths:?}"
        );
    }
    check!(delay(1, 1) != delay(2, 1), "each task its own");
    check!(delay(1, 2) != delay(1, 3) / 2, "each attempt its own");
}

/// A store, a job running its notes through a [`Handler`] on `config`, and what it handled.
fn setup(config: TaskConfig) -> (Store, TaskJob<Store, Handler>, Handled) {
    let store = Store::default();
    let handled = Handled::default();
    let handler = Handler {
        handled: handled.clone(),
    };
    let job = TaskJob::new(store.clone(), handler, config);
    (store, job, handled)
}

/// The events logged at `level` with `message`.
fn logged(logs: &LogCapture, level: Level, message: &str) -> Vec<CapturedEvent> {
    logs.events()
        .into_iter()
        .filter(|event| event.level == level && event.message == message)
        .collect()
}

#[derive(Debug, Serialize, Deserialize)]
struct Note {
    text: String,
}

impl Task for Note {
    const KIND: TaskKind = TaskKind::from_static("note");
}

/// A task of the notes' kind, but not a note.
#[derive(Serialize, Deserialize)]
struct Secret {
    token: String,
}

impl Default for Secret {
    fn default() -> Self {
        Self {
            token: SECRET.to_owned(),
        }
    }
}

impl Task for Secret {
    const KIND: TaskKind = Note::KIND;
}

/// A task whose reading panics.
#[derive(Serialize)]
struct Bomb;

impl<'de> Deserialize<'de> for Bomb {
    fn deserialize<D: serde::Deserializer<'de>>(_: D) -> Result<Self, D::Error> {
        panic!("bad bomb");
    }
}

impl Task for Bomb {
    const KIND: TaskKind = TaskKind::from_static("bomb");
}

/// Never runs a [`Bomb`], which can't be read.
struct Bombs;

impl TaskHandler for Bombs {
    type Task = Bomb;

    async fn handle(&self, _: Bomb) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A note's text says what handling it does.
struct Handler {
    handled: Handled,
}

impl TaskHandler for Handler {
    type Task = Note;

    async fn handle(&self, task: Note) -> anyhow::Result<()> {
        let _running = self.handled.start(&task.text);
        let rate_limited = |secs| {
            Failure::new(FailureKind::RateLimited, anyhow::anyhow!("429"))
                .with_retry_after(Some(Duration::from_secs(secs)))
        };
        match task.text.as_str() {
            "ok" => Ok(()),
            "wait" => {
                tokio::time::sleep(WAIT).await;
                Ok(())
            }
            "fail" => Err(anyhow::anyhow!("down").context("delete")),
            "slow" => {
                tokio::time::sleep(Duration::from_secs(3600)).await;
                Ok(())
            }
            "panic" => panic!("broken"),
            "busy" => Err(anyhow::Error::from(rate_limited(90)).context("delete")),
            "busy-port" => Err(PortError::<!>::Failed(rate_limited(1)).into()),
            "busy-now" => Err(rate_limited(0).into()),
            text => panic!("no such note: {text}"),
        }
    }
}

/// The notes a [`Handler`] handled, and how many ran at once.
#[derive(Clone, Default)]
struct Handled {
    texts: Arc<Mutex<Vec<String>>>,
    running: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
}

impl Handled {
    /// Notes the start of `text`, until the guard drops.
    fn start(&self, text: &str) -> impl Drop + use<> {
        self.texts.lock().unwrap().push(text.to_owned());
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(running, Ordering::SeqCst);
        Ended(Arc::clone(&self.running))
    }

    fn texts(&self) -> Vec<String> {
        self.texts.lock().unwrap().clone()
    }

    fn most_at_once(&self) -> usize {
        self.most.load(Ordering::SeqCst)
    }
}

struct Ended(Arc<AtomicUsize>);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A [`MemoryTaskStore`] whose claims or writes can be made to fail, shared with the job.
#[derive(Clone, Default)]
struct Store(Arc<Inner>);

impl std::ops::Deref for Store {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        &self.0
    }
}

#[derive(Default)]
struct Inner {
    tasks: MemoryTaskStore,
    claims_fail: Mutex<Option<FailureKind>>,
    writes_fail: AtomicBool,
    writes_take: Mutex<Duration>,
    writes_panic: AtomicBool,
}

impl Inner {
    async fn add(&self, text: &str) {
        let note = Note {
            text: text.to_owned(),
        };
        self.tasks.enqueue(&note).await.unwrap();
    }

    async fn stats_now(&self) -> TaskStats {
        self.tasks.stats(Note::KIND).await.unwrap()
    }

    async fn write(&self) -> PortResult<()> {
        let takes = *self.writes_take.lock().unwrap();
        tokio::time::sleep(takes).await;
        if self.writes_panic.load(Ordering::SeqCst) {
            panic!("store broken");
        }
        match self.writes_fail.load(Ordering::SeqCst) {
            true => Err(down(FailureKind::Unavailable)),
            false => Ok(()),
        }
    }
}

fn down(kind: FailureKind) -> PortError<!> {
    Failure::new(kind, anyhow::anyhow!("store down")).into()
}

impl TaskStore for Store {
    async fn claim(
        &self,
        kind: TaskKind,
        limit: u32,
        lease: Duration,
    ) -> PortResult<Vec<ClaimedTask>> {
        if let Some(fails) = *self.claims_fail.lock().unwrap() {
            return Err(down(fails));
        }
        self.tasks.claim(kind, limit, lease).await
    }

    async fn complete(&self, claim: &Claim) -> PortResult<Written> {
        self.write().await?;
        self.tasks.complete(claim).await
    }

    async fn retry(&self, claim: &Claim, delay: Duration) -> PortResult<Written> {
        self.write().await?;
        self.tasks.retry(claim, delay).await
    }

    async fn give_up(&self, claim: &Claim) -> PortResult<Written> {
        self.write().await?;
        self.tasks.give_up(claim).await
    }

    async fn stats(&self, kind: TaskKind) -> PortResult<TaskStats> {
        self.tasks.stats(kind).await
    }
}
