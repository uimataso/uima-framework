//! The worker's metrics as an app's exporter reads them, from outside the crate.

use uima_testing::check;
use uima_worker::periodic::RunnerMetrics;
use uima_worker::task::WorkerMetrics;
use uima_worker::{JobMetrics, LockedMetrics};

#[test]
fn all_names_every_metric_the_worker_records() {
    let names = |all: &[uima_metrics::Description]| all.iter().map(|d| d.name).collect::<Vec<_>>();

    check!(
        names(JobMetrics::ALL)
            == [
                "job_last_attempt_timestamp_seconds",
                "job_last_success_timestamp_seconds",
                "job_runs_total",
            ]
    );
    check!(names(LockedMetrics::ALL) == ["job_lock_tries_total", "job_locks_lost_total"]);
    check!(names(RunnerMetrics::ALL) == ["job_started_timestamp_seconds"]);
    check!(
        names(WorkerMetrics::ALL)
            == [
                "task_queue_pending_tasks",
                "task_queue_oldest_pending_age_seconds",
                "task_queue_given_up_tasks",
            ]
    );
}
