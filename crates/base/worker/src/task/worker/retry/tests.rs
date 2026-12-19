use uima_core::FailureKind;
use uima_queue::TaskId;
use uima_testing::check;

use super::*;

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
