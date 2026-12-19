use std::error::Error as StdError;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use tracing::Level;
use uima_log_tracing_subscriber::testing::{CapturedEvent, LogCapture};
use uima_metrics::testing::MetricsCapture;
use uima_queue::testing::MemoryTaskStore;
use uima_queue::{TaskId, TaskQueue as _, TaskStats, error_text};
use uima_testing::{assert, check};

use super::*;

/// How long a `wait` task takes.
const WAIT: Duration = Duration::from_secs(5);
/// What a [`Secret`] holds, which no log may.
const SECRET: &str = "s3cr3t";

#[tokio::test(start_paused = true)]
async fn it_runs_every_due_task_with_room_for_each() {
    let (store, worker, handled) = setup(config());
    for _ in 0..5 {
        store.add("wait").await;
    }

    run_for(worker, WAIT * 3).await;

    check!(
        handled.starts() == [secs(0), secs(0), WAIT, WAIT, WAIT * 2],
        "one starts as soon as another ends"
    );
    check!(handled.most_at_once() == 2);
    check!(store.stats_now().await == TaskStats::default());
}

#[tokio::test(start_paused = true)]
async fn a_task_that_comes_due_starts_while_another_still_runs() {
    let (store, worker, handled) = setup(config());
    store.add("slow").await;

    run_until(worker, async {
        tokio::time::sleep(millis(1500)).await;
        store.add("ok").await;
        tokio::time::sleep(secs(2)).await;
    })
    .await;

    check!(handled.texts() == ["slow", "ok"]);
    check!(handled.starts()[1] <= millis(1500) + config().poll.get());
}

#[tokio::test(start_paused = true)]
async fn a_task_that_ends_makes_room_that_is_claimed_at_once() {
    let config = Config {
        poll: Poll::from_secs(60),
        ..config()
    };
    let (store, worker, handled) = setup(config);
    store.add("wait").await;

    run_until(worker, async {
        tokio::time::sleep(secs(1)).await;
        store.add("wait").await;
        tokio::time::sleep(WAIT).await;
    })
    .await;

    check!(handled.starts() == [secs(0), WAIT], "not a poll later");
}

#[tokio::test(start_paused = true)]
async fn a_task_that_ends_during_a_claim_makes_room_that_is_claimed_at_once() {
    let config = Config {
        poll: Poll::from_secs(3),
        ..config()
    };
    let (store, worker, handled) = setup(config);
    store.add("wait").await;
    // Claims are answered 3 seconds after they are made, so `wait` runs from 3 to 8
    // seconds in, and ends during the claim made at 6.
    *store.answers_take.lock().unwrap() = secs(3);

    run_until(worker, async {
        tokio::time::sleep(millis(8500)).await;
        store.add("ok").await;
        tokio::time::sleep(secs(5)).await;
    })
    .await;

    check!(
        handled.starts() == [secs(3), secs(12)],
        "claimed at 9, not a poll later"
    );
}

#[tokio::test(start_paused = true)]
async fn every_task_that_ends_during_a_claim_makes_room_that_is_claimed_at_once() {
    let config = Config {
        concurrency: Concurrency::new(3).unwrap(),
        poll: Poll::from_secs(3),
        ..config()
    };
    let (store, worker, handled) = setup(config);
    store.add("wait").await;
    store.add("wait").await;
    // Claims are answered 3 seconds after they are made, so both `wait`s run from 3
    // to 8 seconds in, and end during the claim made at 6.
    *store.answers_take.lock().unwrap() = secs(3);

    run_until(worker, async {
        tokio::time::sleep(millis(8500)).await;
        for _ in 0..3 {
            store.add("ok").await;
        }
        tokio::time::sleep(secs(10)).await;
    })
    .await;

    check!(
        handled.starts() == [secs(3), secs(3), secs(12), secs(12), secs(12)],
        "all three claimed at 9"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_task_is_retried_later_each_time_then_given_up() {
    let (store, worker, handled) = setup(config());
    store.add("fail").await;
    let logs = LogCapture::start();

    run_for(worker, secs(100)).await;

    check!(handled.texts() == ["fail"; 3]);
    // 15 to 30 seconds after its first attempt and 30 to 60 after its second, found within a poll.
    let gaps = handled.gaps();
    check!((secs(15)..=secs(31)).contains(&gaps[0]), "{gaps:?}");
    check!((secs(30)..=secs(61)).contains(&gaps[1]), "{gaps:?}");
    let failed = logged(&logs, Level::WARN, "task failed");
    check!(failed.len() == 2);
    check!(failed[0].fields["error"] == "delete: down");
    check!(failed[0].fields["task_kind"] == "note");
    let given_up = logged(&logs, Level::ERROR, "task given up after its last attempt");
    assert!(let [given_up] = &given_up[..]);
    check!(given_up.fields["attempt"] == "3");
    let down = || "delete: down".to_owned();
    check!(store.kept() == [("retry", down()), ("retry", down()), ("give up", down())]);
    check!(
        store.stats_now().await
            == TaskStats {
                given_up: 1,
                ..TaskStats::default()
            }
    );
}

#[tokio::test(start_paused = true)]
async fn a_failure_s_asked_wait_is_followed_when_longer_than_its_backoff() {
    // Up to a tenth longer than asked, found within a poll, when longer than the first
    // backoff, of 15 to 30 seconds, and that backoff when shorter or none; asked by a
    // `Failure` in the chain or by a `PortError<!>`, but not by a `PortError` with
    // contract errors, which keeps its `Failure` out of the chain.
    for (text, soonest, latest) in [
        ("busy", secs(90), secs(100)),
        ("busy-soon", secs(15), secs(31)),
        ("busy-now", secs(15), secs(31)),
        ("busy-port", secs(90), secs(100)),
        ("busy-port-soon", secs(15), secs(31)),
        ("busy-contract-port", secs(15), secs(31)),
    ] {
        let (store, worker, handled) = setup(config());
        store.add(text).await;

        run_for(worker, latest + secs(1)).await;

        let gaps = handled.gaps();
        check!((soonest..=latest).contains(&gaps[0]), "{text}: {gaps:?}");
    }
}

#[test]
fn an_asked_wait_no_longer_than_the_backoff_gives_the_backoff() {
    let asked = |wait| {
        let failure = Failure::new(FailureKind::RateLimited, anyhow::anyhow!("429"))
            .with_retry_after(Some(wait));
        anyhow::Error::from(failure)
    };
    for (id, attempt) in [(1, 1), (2, 1), (1, 3), (5, 8)] {
        let claim = claim(id, attempt);
        let backoff = backoff(&claim);
        check!(retry_delay(&claim, &asked(secs(1))) == backoff);
        check!(retry_delay(&claim, &asked(Duration::ZERO)) == backoff);
        check!(
            retry_delay(&claim, &asked(backoff)) == backoff,
            "{id}, {attempt}"
        );
    }
    let late = claim(1, 8);
    check!(retry_delay(&late, &asked(secs(100))) == backoff(&late));
}

#[test]
fn an_asked_wait_is_spread_up_to_a_tenth_longer_by_task() {
    let asked = Failure::new(FailureKind::RateLimited, anyhow::anyhow!("429"))
        .with_retry_after(Some(secs(100)));
    let error = anyhow::Error::from(asked).context("delete");

    let delays: Vec<_> = (1..=1000)
        .map(|id| retry_delay(&claim(id, 1), &error))
        .collect();

    check!(
        delays
            .iter()
            .all(|delay| (secs(100)..=secs(110)).contains(delay))
    );
    check!(delays.iter().any(|delay| *delay < secs(101)));
    check!(delays.iter().any(|delay| *delay > secs(109)));
}

#[tokio::test(start_paused = true)]
async fn a_task_that_times_out_or_panics_fails() {
    let (store, worker, handled) = setup(config());
    store.add("slow").await;
    store.add("panic").await;
    let logs = LogCapture::start();

    run_for(worker, config().timeout.get() + secs(1)).await;

    check!(handled.texts().len() == 2);
    let timed_out = logged(&logs, Level::WARN, "task failed");
    assert!(let [timed_out] = &timed_out[..]);
    check!(timed_out.fields["error"] == "timed out 10s after its claim");
    let panicked = logged(&logs, Level::ERROR, "task failed");
    assert!(let [panicked] = &panicked[..]);
    check!(panicked.fields["error"] == "broken");
    check!(store.stats_now().await.pending == 2);
}

#[tokio::test(start_paused = true)]
async fn a_task_that_times_out_is_retried_after_its_backoff_keeping_the_error() {
    let (store, worker, handled) = setup(config());
    store.add("slow").await;

    run_for(worker, secs(45)).await;

    // 15 to 30 seconds after it timed out, found within a poll.
    let gaps = handled.gaps();
    check!((secs(25)..=secs(41)).contains(&gaps[0]), "{gaps:?}");
    let kept = store.kept();
    check!(
        kept[0] == ("retry", "timed out 10s after its claim".to_owned()),
        "{kept:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_handler_that_panics_before_giving_its_future_fails_too() {
    let (store, worker, _) = setup(config());
    store.add("panic-now").await;
    let logs = LogCapture::start();

    run_for(worker, secs(1)).await;

    let panicked = logged(&logs, Level::ERROR, "task failed");
    assert!(let [panicked] = &panicked[..]);
    check!(panicked.fields["error"] == "broken now");
    check!(store.kept() == [("retry", "broken now".to_owned())]);
}

#[tokio::test(start_paused = true)]
async fn a_task_that_can_t_be_read_fails_with_an_error_that_leaves_it_out() {
    let (store, worker, handled) = setup(config());
    store.tasks.enqueue(&Secret::default()).await.unwrap();
    let logs = LogCapture::start();

    run_for(worker, secs(1)).await;

    check!(handled.texts().is_empty());
    let failed = logged(&logs, Level::ERROR, "task failed");
    assert!(let [failed] = &failed[..]);
    check!(failed.fields["error"] == "the payload can't be read as a task of kind note");
    check!(!logs.mentions(SECRET));
    let kept = store.kept();
    assert!(let [("retry", error)] = &kept[..]);
    check!(error == "the payload can't be read as a task of kind note");
    check!(store.stats_now().await.pending == 1);
}

#[tokio::test(start_paused = true)]
async fn a_task_claimed_past_its_last_attempt_is_given_up_without_running() {
    let config = Config {
        max_attempts: MaxAttempts::new(1).unwrap(),
        ..config()
    };
    let (store, worker, handled) = setup(config);
    store.add("ok").await;
    // An instance that stopped during the task's last attempt.
    let lease = config.timeout.get() + LEASE_MARGIN;
    store.claim(Note::KIND, 1, lease).await.unwrap();
    tokio::time::sleep(lease).await;
    let logs = LogCapture::start();

    run_for(worker, secs(1)).await;

    check!(handled.texts().is_empty());
    check!(logs.has_message(
        Level::ERROR,
        "task given up, as it was claimed past its last attempt"
    ));
    let kept = store.kept();
    check!(kept == [("give up", "claimed past its last attempt".to_owned())]);
    check!(store.stats_now().await.given_up == 1);
}

#[tokio::test(start_paused = true)]
async fn a_store_claiming_more_than_asked_is_asked_for_no_more_until_a_task_ends() {
    let (store, worker, handled) = setup(config());
    for _ in 0..10 {
        store.add("wait").await;
    }
    store.claims_over.store(true, Ordering::SeqCst);

    // Past the poll after the claim, and before any task ends.
    run_for(worker, secs(2)).await;

    check!(handled.texts() == ["wait"; 3]);
}

#[tokio::test(start_paused = true)]
async fn once_cancelled_it_claims_no_more_and_ends_with_the_tasks_it_runs() {
    let config = Config {
        concurrency: Concurrency::new(1).unwrap(),
        ..config()
    };
    let (store, worker, handled) = setup(config);
    store.add("wait").await;
    store.add("wait").await;
    let started = Instant::now();

    run_for(worker, secs(1)).await;

    check!(started.elapsed() == WAIT);
    check!(handled.texts() == ["wait"]);
    check!(store.stats_now().await.pending == 1);
}

#[tokio::test(start_paused = true)]
async fn a_claim_not_answered_in_30_seconds_is_logged_and_made_again_a_poll_later() {
    let (store, worker, handled) = setup(config());
    store.add("ok").await;
    *store.claims_take.lock().unwrap() = secs(60 * 60);
    let logs = LogCapture::start();

    run_until(worker, async {
        tokio::time::sleep(secs(30) + millis(500)).await;
        check!(logs.has_message(Level::WARN, "failed to claim tasks in time"));
        *store.claims_take.lock().unwrap() = Duration::ZERO;
        tokio::time::sleep(secs(1)).await;
    })
    .await;

    check!(handled.starts() == [secs(31)]);
}

#[tokio::test(start_paused = true)]
async fn a_failed_claim_is_logged_and_made_again_a_poll_later() {
    for (kind, level, message) in [
        (
            FailureKind::Unavailable,
            Level::WARN,
            "failed to claim tasks",
        ),
        (FailureKind::Conflict, Level::DEBUG, "claim lost to another"),
    ] {
        let (store, worker, handled) = setup(config());
        store.add("ok").await;
        *store.claims_fail.lock().unwrap() = Some(kind);
        let logs = LogCapture::start();

        run_until(worker, async {
            tokio::time::sleep(millis(1500)).await;
            *store.claims_fail.lock().unwrap() = None;
            tokio::time::sleep(secs(1)).await;
        })
        .await;

        let failed = logged(&logs, level, message);
        check!(
            failed.len() == 2,
            "{kind:?}: as it started, and a poll later"
        );
        check!(failed[0].fields["error"] == "store down", "{kind:?}");
        check!(handled.starts() == [secs(2)], "{kind:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_write_that_isn_t_made_is_logged_and_the_task_runs_again_later() {
    let (store, worker, handled) = setup(config());
    store.add("ok").await;
    store.writes_fail.store(true, Ordering::SeqCst);
    let logs = LogCapture::start();
    let lease = config().timeout.get() + LEASE_MARGIN;

    run_until(worker, async {
        tokio::time::sleep(secs(1)).await;
        store.writes_fail.store(false, Ordering::SeqCst);
        tokio::time::sleep(lease + secs(1)).await;
    })
    .await;

    let failed = logged(&logs, Level::WARN, "failed to complete a task");
    assert!(let [failed] = &failed[..]);
    check!(failed.fields["error"] == "store down");
    check!(handled.texts() == ["ok"; 2]);
    check!(store.stats_now().await == TaskStats::default());
}

#[tokio::test(start_paused = true)]
async fn a_write_whose_claim_was_lost_is_logged() {
    let (store, worker, handled) = setup(config());
    store.add("wait").await;
    let logs = LogCapture::start();

    run_until(worker, async {
        tokio::time::sleep(secs(1)).await;
        // Settled while it runs, as by another instance once its claim ran out.
        let settled = store.tasks.complete(&claim(1, 1)).await.unwrap();
        check!(settled == Written::Done);
        tokio::time::sleep(WAIT).await;
    })
    .await;

    check!(handled.texts() == ["wait"]);
    let lost = logged(
        &logs,
        Level::WARN,
        "failed to complete a task, as its claim was lost",
    );
    assert!(let [lost] = &lost[..]);
    check!(lost.fields["task_id"] == "1");
}

#[tokio::test(start_paused = true)]
async fn a_task_s_run_ends_by_its_timeout_from_when_it_was_claimed() {
    let (store, worker, _) = setup(config());
    store.add("slow").await;
    *store.answers_take.lock().unwrap() = secs(5);
    let logs = LogCapture::start();

    run_until(worker, async {
        tokio::time::sleep(config().timeout.get() + secs(1)).await;
        let timed_out = logged(&logs, Level::WARN, "task failed");
        assert!(let [timed_out] = &timed_out[..]);
        check!(timed_out.fields["error"] == "timed out 10s after its claim");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_task_s_write_ends_by_the_end_of_its_claim() {
    let config = Config {
        poll: Poll::from_secs(60 * 60),
        ..config()
    };
    let (store, worker, _) = setup(config);
    store.add("ok").await;
    // The answer comes 20 seconds into the claim, which ends at 40.
    *store.answers_take.lock().unwrap() = secs(20);
    *store.writes_take.lock().unwrap() = secs(25);
    let logs = LogCapture::start();

    run_for(worker, secs(50)).await;

    check!(logs.has_message(Level::WARN, "failed to complete a task in time"));
}

#[tokio::test(start_paused = true)]
async fn a_claim_lasts_past_the_timeout_for_writing_what_came_of_the_run() {
    let (store, worker, _) = setup(config());
    store.add("slow").await;
    store.add("slow").await;
    *store.writes_take.lock().unwrap() = LEASE_MARGIN - secs(1);
    let logs = LogCapture::start();

    run_until(worker, async {
        // While its retry is written.
        tokio::time::sleep(config().timeout.get() + LEASE_MARGIN / 2).await;
        let other = store.claim(Note::KIND, 10, LEASE_MARGIN).await.unwrap();
        check!(other.is_empty(), "another instance claims nothing");
    })
    .await;

    check!(!logs.has_message(Level::WARN, "claim was lost"));
}

#[tokio::test(start_paused = true)]
async fn once_cancelled_it_ends_at_most_the_margin_past_the_timeout() {
    // Writes taking less than the margin, and more.
    for (writes_take, ends) in [(20, 30), (40, 40)] {
        let (store, worker, _) = setup(config());
        store.add("slow").await;
        store.add("slow").await;
        *store.writes_take.lock().unwrap() = secs(writes_take);
        let logs = LogCapture::start();
        let started = Instant::now();

        run_for(worker, secs(1)).await;

        check!(started.elapsed() == secs(ends), "{writes_take}s writes");
        let late = logged(&logs, Level::WARN, "failed to retry a task in time").len();
        check!(
            late == if writes_take > 30 { 2 } else { 0 },
            "{writes_take}s writes"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn once_cancelled_it_drops_the_claim_it_is_making() {
    let (store, worker, _) = setup(config());
    *store.claims_take.lock().unwrap() = secs(60 * 60);
    let started = Instant::now();

    run_for(worker, secs(1)).await;

    check!(started.elapsed() == secs(1));
}

#[tokio::test(start_paused = true)]
async fn once_cancelled_it_reads_the_stats_no_later_than_its_tasks_could_end() {
    let (store, worker, _) = setup(config());
    *store.stats_take.lock().unwrap() = secs(60 * 60);
    let logs = LogCapture::start();
    let started = Instant::now();

    run_for(worker, secs(1)).await;

    let lease = config().timeout.get() + LEASE_MARGIN;
    check!(started.elapsed() == secs(1) + lease);
    check!(logs.has_message(Level::WARN, "failed to read the task stats in time"));
}

#[tokio::test(start_paused = true)]
async fn once_cancelled_with_a_task_running_it_reads_the_stats_no_later_than_its_tasks_could_end() {
    let (store, worker, _) = setup(config());
    store.add("slow").await;
    *store.stats_take.lock().unwrap() = secs(60 * 60);
    let started = Instant::now();

    run_for(worker, secs(1)).await;

    let lease = config().timeout.get() + LEASE_MARGIN;
    check!(started.elapsed() == secs(1) + lease);
}

#[tokio::test(start_paused = true)]
async fn a_panic_reading_a_task_or_writing_it_is_logged() {
    let store = Store::default();
    store.tasks.enqueue(&Bomb).await.unwrap();
    let worker = Worker::new(store.clone(), Bombs, config());
    let logs = LogCapture::start();

    run_for(worker, secs(1)).await;

    let failed = logged(&logs, Level::ERROR, "task failed");
    assert!(let [failed] = &failed[..]);
    check!(failed.fields["error"] == "bad bomb");
    check!(store.tasks.stats(Bomb::KIND).await.unwrap().pending == 1);

    let (store, worker, _) = setup(config());
    store.add("ok").await;
    store.writes_panic.store(true, Ordering::SeqCst);
    let logs = LogCapture::start();

    run_for(worker, secs(1)).await;

    let panicked = logged(&logs, Level::ERROR, "settling a task panicked");
    assert!(let [panicked] = &panicked[..]);
    check!(panicked.fields["error"] == "store broken");
    check!(panicked.fields["task_kind"] == "note");
}

#[tokio::test(start_paused = true)]
async fn a_task_that_panics_is_logged_however_it_is_found_to_have_ended() {
    // Found ended as it waits, as it claims, and as it stops.
    for (claims_take, how_long) in [(secs(0), secs(3)), (secs(1), secs(3)), (secs(0), secs(1))] {
        let (store, worker, _) = setup(config());
        store.add("ok").await;
        *store.claims_take.lock().unwrap() = claims_take;
        // Its write panics 1.5 seconds after its claim, during a claim a poll later
        // when claims take a second.
        *store.writes_take.lock().unwrap() = millis(1500);
        store.writes_panic.store(true, Ordering::SeqCst);
        let logs = LogCapture::start();

        run_for(worker, how_long).await;

        let panicked = logged(&logs, Level::ERROR, "settling a task panicked");
        check!(panicked.len() == 1, "{claims_take:?}, {how_long:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_panic_claiming_or_reading_the_stats_is_logged() {
    let (store, worker, _) = setup(config());
    store.reads_panic.store(true, Ordering::SeqCst);
    let logs = LogCapture::start();

    run_for(worker, millis(1500)).await;

    // As it started and a poll later, and as it stopped.
    for message in ["claiming tasks panicked", "reading the task stats panicked"] {
        let panicked = logged(&logs, Level::ERROR, message);
        check!(panicked.len() == 2, "{message}");
        check!(panicked[0].fields["error"] == "store broken", "{message}");
    }
}

#[test]
fn its_config_values_are_kept_in_their_ranges() {
    check!(MaxAttempts::new(0).is_err());
    check!(MaxAttempts::new(1).is_ok());
    check!(MaxAttempts::new(100).is_ok());
    check!(MaxAttempts::new(101).is_err());
    check!(Concurrency::new(0).is_err());
    check!(Concurrency::new(1).is_ok());
    check!(Concurrency::new(1000).is_ok());
    check!(Concurrency::new(1001).is_err());
    check!(Timeout::MIN.get() == secs(1));
    check!(Timeout::MAX.get() == secs(24 * 60 * 60));
    check!(Poll::MIN.get() == secs(1));
    check!(Poll::MAX.get() == secs(60 * 60));
}

#[test]
fn its_name_is_the_kind() {
    let (_, worker, _) = setup(config());
    check!(worker.name() == "note");
}

#[tokio::test(start_paused = true)]
async fn the_metrics_show_the_store_s_stats_as_it_starts_and_stops() {
    let config = Config {
        max_attempts: MaxAttempts::new(2).unwrap(),
        ..config()
    };
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let (store, worker, _) = setup(config);
    store.add("busy").await;
    store.add("ok").await;
    tokio::time::sleep(secs(20)).await;
    let gauge = |name| metrics.gauge(name, &[("task_kind", "note")]);

    run_until(worker, async {
        tokio::time::sleep(millis(500)).await;
        check!(gauge("task_queue_pending_tasks") == Some(2.0));
        check!(gauge("task_queue_oldest_pending_age_seconds") == Some(20.0));
        check!(gauge("task_queue_given_up_tasks") == Some(0.0));
        // Past the second attempt of `busy`, 90 to 99 seconds after its first, and the stats of
        // a minute in.
        tokio::time::sleep(secs(110)).await;
    })
    .await;

    check!(gauge("task_queue_pending_tasks") == Some(0.0));
    check!(gauge("task_queue_oldest_pending_age_seconds") == Some(0.0));
    check!(gauge("task_queue_given_up_tasks") == Some(1.0));
}

#[tokio::test(start_paused = true)]
async fn the_metrics_show_the_store_s_stats_every_minute_on_a_busy_queue_too() {
    let config = Config {
        concurrency: Concurrency::new(1).unwrap(),
        ..config()
    };
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let (store, worker, _) = setup(config);
    let pending = || metrics.gauge("task_queue_pending_tasks", &[("task_kind", "note")]);

    run_until(worker, async {
        tokio::time::sleep(millis(2500)).await;
        for _ in 0..20 {
            store.add("wait").await;
        }
        tokio::time::sleep(secs(56)).await;
        check!(pending() == Some(0.0), "as it started");
        // Claimed from 3 seconds in, one at a time, so 11 are done a minute in.
        tokio::time::sleep(secs(2)).await;
        check!(pending() == Some(9.0), "a minute in");
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_slow_stats_read_holds_up_no_claim() {
    let (store, worker, handled) = setup(config());
    *store.stats_take.lock().unwrap() = secs(50);
    store.add("ok").await;

    run_until(worker, async {
        tokio::time::sleep(secs(30)).await;
        store.add("ok").await;
        tokio::time::sleep(secs(10)).await;
    })
    .await;

    let starts = handled.starts();
    check!(starts[0] == secs(0));
    check!((secs(30)..=secs(31)).contains(&starts[1]), "{starts:?}");
}

#[tokio::test(start_paused = true)]
async fn a_stats_read_may_take_up_to_a_minute() {
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let (store, worker, _) = setup(config());
    *store.stats_take.lock().unwrap() = secs(59);
    let pending = || metrics.gauge("task_queue_pending_tasks", &[("task_kind", "note")]);
    let logs = LogCapture::start();

    run_until(worker, async {
        tokio::time::sleep(millis(59_500)).await;
        check!(pending() == Some(0.0));
        *store.stats_take.lock().unwrap() = secs(61);
        tokio::time::sleep(secs(61)).await;
        check!(logs.has_message(Level::WARN, "failed to read the task stats in time"));
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn the_metrics_show_the_store_s_stats_every_minute_however_long_the_poll() {
    let config = Config {
        poll: Poll::from_secs(60 * 60),
        ..config()
    };
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let (store, worker, _) = setup(config);
    let pending = || metrics.gauge("task_queue_pending_tasks", &[("task_kind", "note")]);

    run_until(worker, async {
        tokio::time::sleep(millis(500)).await;
        store.add("ok").await;
        tokio::time::sleep(secs(60)).await;
        check!(pending() == Some(1.0));
    })
    .await;
}

#[test]
fn backoff_at_its_cap_reaches_but_never_passes_an_hour() {
    let delays: Vec<_> = (1..=100_000).map(|id| backoff(&claim(id, 8))).collect();

    let half_to_an_hour = secs(30 * 60)..=secs(60 * 60);
    check!(delays.iter().all(|delay| half_to_an_hour.contains(delay)));
    check!(
        delays
            .iter()
            .any(|delay| *delay > secs(60 * 60) - millis(500))
    );
}

#[test]
fn backoff_doubles_up_to_an_hour_and_spreads_tasks_apart() {
    let delay = |id, attempt| backoff(&claim(id, attempt));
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

/// The config the tests run on, unless they change it.
fn config() -> Config {
    Config {
        max_attempts: MaxAttempts::new(3).unwrap(),
        timeout: Timeout::from_secs(10),
        concurrency: Concurrency::new(2).unwrap(),
        poll: Poll::from_secs(1),
    }
}

fn secs(secs: u64) -> Duration {
    Duration::from_secs(secs)
}

fn millis(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

/// The claim of attempt `attempt` on the task `id`.
fn claim(id: i64, attempt: u32) -> Claim {
    Claim {
        id: TaskId::new(id).unwrap(),
        attempt,
    }
}

/// A store, a worker running its notes through a [`NoteHandler`] on `config`, and
/// what it handled.
fn setup(config: Config) -> (Store, Worker<Store, NoteHandler>, Handled) {
    let store = Store::default();
    let handled = Handled::new();
    let handler = NoteHandler {
        handled: handled.clone(),
    };
    let worker = Worker::new(store.clone(), handler, config);
    (store, worker, handled)
}

/// Runs `worker` for `how_long`, then cancels it and waits for it to stop.
async fn run_for(worker: impl Subsystem, how_long: Duration) {
    run_until(worker, tokio::time::sleep(how_long)).await;
}

/// Runs `worker` until `until` ends, then cancels it and waits for it to stop.
async fn run_until(worker: impl Subsystem, until: impl Future<Output = ()>) {
    let cancel = CancelToken::new();
    let (ran, ()) = tokio::join!(worker.run(cancel.clone()), async {
        until.await;
        cancel.cancel();
    });
    ran.unwrap();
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

impl Handler for Bombs {
    type Task = Bomb;

    async fn handle(&self, _: Bomb) -> anyhow::Result<()> {
        Ok(())
    }
}

/// A note's text says what handling it does.
struct NoteHandler {
    handled: Handled,
}

impl Handler for NoteHandler {
    type Task = Note;

    fn handle(&self, task: Note) -> impl Future<Output = anyhow::Result<()>> + Send {
        // Before giving its future, as a handler that isn't an `async fn` can.
        if task.text == "panic-now" {
            panic!("broken now");
        }
        let handled = self.handled.clone();
        async move { handle(&handled, task).await }
    }
}

/// Handles `task`, noting it in `handled`.
async fn handle(handled: &Handled, task: Note) -> anyhow::Result<()> {
    let _running = handled.start(&task.text);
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
        "busy-soon" => Err(anyhow::Error::from(rate_limited(1)).context("delete")),
        "busy-port" => Err(PortError::<!>::Failed(rate_limited(90)).into()),
        "busy-port-soon" => Err(PortError::<!>::Failed(rate_limited(1)).into()),
        "busy-contract-port" => Err(PortError::<std::fmt::Error>::Failed(rate_limited(90)).into()),
        "busy-now" => Err(rate_limited(0).into()),
        text => panic!("no such note: {text}"),
    }
}

/// The notes a [`NoteHandler`] handled, when each started, and how many ran at
/// once.
#[derive(Clone)]
struct Handled {
    since: Instant,
    started: Arc<Mutex<Vec<(String, Duration)>>>,
    running: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
}

impl Handled {
    /// Notes the handling from now on.
    fn new() -> Self {
        Self {
            since: Instant::now(),
            started: Arc::default(),
            running: Arc::default(),
            most: Arc::default(),
        }
    }

    /// Notes the start of `text`, until the guard drops.
    fn start(&self, text: &str) -> impl Drop + use<> {
        let at = self.since.elapsed();
        self.started.lock().unwrap().push((text.to_owned(), at));
        let running = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(running, Ordering::SeqCst);
        Ended(Arc::clone(&self.running))
    }

    fn texts(&self) -> Vec<String> {
        let started = self.started.lock().unwrap();
        started.iter().map(|(text, _)| text.clone()).collect()
    }

    /// When each note started, from the handler's creation.
    fn starts(&self) -> Vec<Duration> {
        let started = self.started.lock().unwrap();
        started.iter().map(|(_, at)| *at).collect()
    }

    /// The time between each start and the next.
    fn gaps(&self) -> Vec<Duration> {
        let starts = self.starts();
        starts.windows(2).map(|pair| pair[1] - pair[0]).collect()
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

/// A [`MemoryTaskStore`] whose calls can be made to fail, slow or panic, shared
/// with the worker.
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
    claims_take: Mutex<Duration>,
    /// Whether the next claim takes a task more than asked, as a store breaking its
    /// contract may.
    claims_over: AtomicBool,
    /// How long a claim's answer takes after the claim is made.
    answers_take: Mutex<Duration>,
    reads_panic: AtomicBool,
    stats_take: Mutex<Duration>,
    writes_fail: AtomicBool,
    writes_take: Mutex<Duration>,
    writes_panic: AtomicBool,
    /// Each retry and give up, with the error it keeps.
    kept: Mutex<Vec<(&'static str, String)>>,
}

impl Inner {
    async fn add(&self, text: &str) {
        let note = Note {
            text: text.to_owned(),
        };
        self.tasks.enqueue(&note).await.unwrap();
    }

    fn keep(&self, what: &'static str, error: &(dyn StdError + Send + Sync)) {
        let kept = (what, error_text(error));
        self.kept.lock().unwrap().push(kept);
    }

    fn kept(&self) -> Vec<(&'static str, String)> {
        self.kept.lock().unwrap().clone()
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
        let takes = *self.claims_take.lock().unwrap();
        tokio::time::sleep(takes).await;
        if self.reads_panic.load(Ordering::SeqCst) {
            panic!("store broken");
        }
        if let Some(fails) = *self.claims_fail.lock().unwrap() {
            return Err(down(fails));
        }
        let over = u32::from(self.claims_over.swap(false, Ordering::SeqCst));
        let claimed = self.tasks.claim(kind, limit + over, lease).await;
        let answers_take = *self.answers_take.lock().unwrap();
        tokio::time::sleep(answers_take).await;
        claimed
    }

    async fn complete(&self, claim: &Claim) -> PortResult<Written> {
        self.write().await?;
        self.tasks.complete(claim).await
    }

    async fn retry(
        &self,
        claim: &Claim,
        delay: Duration,
        error: &(dyn StdError + Send + Sync),
    ) -> PortResult<Written> {
        self.write().await?;
        self.keep("retry", error);
        self.tasks.retry(claim, delay, error).await
    }

    async fn give_up(
        &self,
        claim: &Claim,
        error: &(dyn StdError + Send + Sync),
    ) -> PortResult<Written> {
        self.write().await?;
        self.keep("give up", error);
        self.tasks.give_up(claim, error).await
    }

    async fn stats(&self, kind: TaskKind) -> PortResult<TaskStats> {
        let takes = *self.stats_take.lock().unwrap();
        tokio::time::sleep(takes).await;
        if self.reads_panic.load(Ordering::SeqCst) {
            panic!("store broken");
        }
        self.tasks.stats(kind).await
    }
}
