use std::net::SocketAddr;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use uima_metrics::{Counter, Histogram};
use uima_testing::{assert, check};

use super::*;

/// A request's head without the blank line that ends it.
const HEAD: &str = "GET /metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n";

#[metrics(labels(job_name: &str))]
struct JobMetrics {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter,

    /// How long each run took.
    #[metric(name = "job_run_duration_seconds", buckets = [0.5, 1.0])]
    run_duration: Histogram,
}

/// The names of `JobMetrics` again, as other metrics.
#[metrics]
struct OtherLabels {
    /// Runs.
    #[metric(name = "job_runs_total")]
    runs: Counter,

    /// How long each run took.
    #[metric(name = "job_run_duration_seconds", buckets = [0.5, 1.0])]
    run_duration: Histogram,
}

#[metrics(labels(job_name: &str))]
struct OtherKind {
    /// How long each run took.
    #[metric(name = "job_run_duration_seconds")]
    run_duration: Gauge,
}

#[metrics(labels(job_name: &str))]
struct OtherBuckets {
    /// How long each run took.
    #[metric(name = "job_run_duration_seconds", buckets = [0.5, 2.0])]
    run_duration: Histogram,
}

#[metrics(labels(job_name: &str))]
struct OtherHelp {
    /// Runs that ended.
    #[metric(name = "job_runs_total")]
    runs: Counter,
}

/// Names that are each one of the series of `job_run_duration_seconds`.
#[metrics]
struct DurationSeries {
    /// Buckets.
    #[metric(name = "job_run_duration_seconds_bucket")]
    bucket: Gauge,

    /// A count.
    #[metric(name = "job_run_duration_seconds_count", buckets = [1.0])]
    count: Histogram,

    /// A sum.
    #[metric(name = "job_run_duration_seconds_sum")]
    sum: Gauge,
}

/// A metric whose second label is `job_name`.
#[metrics]
struct SecondLabel {
    /// Tries.
    #[metric(name = "job_tries_total", labels(outcome: &str, job_name: &str))]
    tries: Counter,
}

/// An app's own `build_info`, as the exporter's is.
#[metrics(labels(sha: &str))]
struct AppBuildInfo {
    /// Always 1, labelled with the commit the binary was built from.
    #[metric(name = "build_info")]
    build_info: Gauge,
}

/// `job_run_duration_seconds` with no buckets, which only a hand-built description has.
static NO_BUCKETS: [Description; 1] = [Description {
    buckets: Some(&[]),
    ..JobMetrics::ALL[1]
}];

/// What `prometheus` exports after `record` ran on it.
fn rendered(prometheus: Prometheus, record: impl FnOnce()) -> String {
    let recorder = prometheus.build().unwrap();
    metrics::with_local_recorder(&recorder, record);
    recorder.handle().render()
}

fn record_a_run() {
    let metrics = JobMetrics::with("purge");
    metrics.runs().increment(1);
    metrics.run_duration().record(0.7);
}

#[test]
fn each_metric_added_is_exported_with_its_help_and_buckets() {
    let text = rendered(Prometheus::new().metrics(JobMetrics::ALL), record_a_run);

    check!(text.contains("# HELP job_runs_total Runs.\n"));
    check!(text.contains("# HELP job_run_duration_seconds How long each run took.\n"));
    check!(text.contains("# TYPE job_run_duration_seconds histogram\n"));
    for (le, count) in [("0.5", 0), ("1", 1), ("+Inf", 1)] {
        let line =
            format!(r#"job_run_duration_seconds_bucket{{job_name="purge",le="{le}"}} {count}"#);
        check!(text.contains(&line), "no {line} in {text}");
    }
}

#[test]
fn buckets_are_for_the_name_alone() {
    let text = rendered(Prometheus::new().metrics(JobMetrics::ALL), || {
        metrics::histogram!("job_run_duration_seconds_max").record(0.7);
    });

    check!(text.contains("# TYPE job_run_duration_seconds_max summary\n"));
}

#[test]
fn a_describe_elsewhere_keeps_the_help_added() {
    let text = rendered(Prometheus::new().metrics(JobMetrics::ALL), || {
        metrics::describe_counter!("job_runs_total", "Other help.");
        record_a_run();
    });

    check!(text.contains("# HELP job_runs_total Runs.\n"), "{text}");
}

#[test]
fn a_histogram_not_added_is_a_summary_without_help() {
    let text = rendered(Prometheus::new(), record_a_run);

    check!(text.contains("# TYPE job_run_duration_seconds summary\n"));
    check!(!text.contains("# HELP"));
}

#[test]
fn global_labels_and_build_info_are_on_every_series() {
    let prometheus = Prometheus::new()
        .metrics(JobMetrics::ALL)
        .global_label("service", "purger")
        .build_info("0123abc");
    let text = rendered(prometheus, record_a_run);

    check!(
        text.contains(r#"job_runs_total{service="purger",job_name="purge"} 1"#),
        "{text}"
    );
    check!(
        text.contains(r#"build_info{service="purger",sha="0123abc"} 1"#),
        "{text}"
    );
    check!(text.contains("# HELP build_info Always 1, labelled with the commit"));
}

#[test]
fn a_metric_added_twice_the_same_is_exported_once() {
    let prometheus = Prometheus::new()
        .metrics(JobMetrics::ALL)
        .metrics(JobMetrics::ALL);
    let text = rendered(prometheus, record_a_run);

    check!(text.matches("# HELP job_runs_total").count() == 1);
}

#[test]
fn a_name_meaning_two_metrics_fails() {
    let error = |more: &'static [Description]| {
        let prometheus = Prometheus::new().metrics(JobMetrics::ALL).metrics(more);
        prometheus.build().unwrap_err().to_string()
    };

    let again = |name: &str| format!("`{name}` is added again as another metric");
    check!(error(&OtherLabels::ALL[..1]) == again("job_runs_total"));
    check!(error(&OtherLabels::ALL[1..]) == again("job_run_duration_seconds"));
    check!(error(OtherKind::ALL) == again("job_run_duration_seconds"));
    check!(error(OtherBuckets::ALL) == again("job_run_duration_seconds"));
    check!(error(OtherHelp::ALL) == again("job_runs_total"));
    check!(error(&NO_BUCKETS) == again("job_run_duration_seconds"));
    for (at, series) in ["bucket", "count", "sum"].into_iter().enumerate() {
        check!(
            error(&DurationSeries::ALL[at..=at])
                == format!(
                    "`job_run_duration_seconds` and `job_run_duration_seconds_{series}` both give \
                     the series `job_run_duration_seconds_{series}`"
                )
        );
    }
    let reversed = Prometheus::new()
        .metrics(&DurationSeries::ALL[2..])
        .metrics(JobMetrics::ALL);
    check!(
        reversed.build().unwrap_err().to_string()
            == "`job_run_duration_seconds_sum` and `job_run_duration_seconds` both give the \
                series `job_run_duration_seconds_sum`"
    );
}

#[test]
fn bad_buckets_fail() {
    let error = Prometheus::new().metrics(&NO_BUCKETS).build().unwrap_err();
    check!(error.to_string() == "bad buckets for `job_run_duration_seconds`");
}

#[test]
fn build_info_is_the_exporters_alone_and_needs_a_sha() {
    let error = |prometheus: Prometheus| prometheus.build().unwrap_err().to_string();

    check!(
        error(
            Prometheus::new()
                .build_info("0123abc")
                .metrics(AppBuildInfo::ALL)
        ) == "`build_info` is added, which the exporter exports given a sha"
    );
    for sha in ["", "0123abc\n", "0123 abc", "0123\u{0}abc"] {
        check!(
            error(Prometheus::new().build_info(sha))
                == "the sha of `build_info` is empty or has whitespace or a control character",
            "{sha:?}"
        );
    }
    assert!(let Ok(_) = Prometheus::new().global_label("sha", "0123abc").build());
}

#[test]
fn a_bad_global_label_fails() {
    let error = |name: &str, value: &str| {
        Prometheus::new()
            .metrics(JobMetrics::ALL)
            .build_info("0123abc")
            .global_label("service", "purger")
            .global_label(name, value)
            .build()
            .unwrap_err()
            .to_string()
    };

    check!(error("service", "other") == "the global label `service` is given twice");
    check!(error("region", "") == "the global label `region` has an empty value");
    for name in [
        "job", "instance", "le", "quantile", "", "job-name", "__name__", "Region", "a:b",
    ] {
        check!(
            error(name, "a")
                == format!(
                    "`{name}` can't be a global label, since a label's name is snake case, of \
                     a-z, 0-9 and single `_`, starting with a letter and not ending in `_`, and \
                     not `job`, `instance`, `le` or `quantile`, which Prometheus or the exporter \
                     sets"
                )
        );
    }
    check!(
        error("job_name", "a") == "the global label `job_name` is also a label of `job_runs_total`"
    );
    check!(error("sha", "a") == "the global label `sha` is also a label of `build_info`");
    let second = Prometheus::new()
        .metrics(SecondLabel::ALL)
        .global_label("job_name", "a");
    check!(
        second.build().unwrap_err().to_string()
            == "the global label `job_name` is also a label of `job_tries_total`"
    );
}

#[test]
fn install_fails_once_a_recorder_is_installed() {
    assert!(let Ok(_) = Prometheus::new().install());
    let error = Prometheus::new().install().unwrap_err();
    check!(error.to_string() == "a metrics recorder is installed already");
}

#[tokio::test(start_paused = true)]
async fn the_server_serves_the_metrics_until_cancelled() {
    let (addr, cancel, running) = started_server().await;

    let response = request(addr, "GET", "/metrics").await;
    check!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    check!(
        response.ends_with("build_info{sha=\"0123abc\"} 1\n\n"),
        "{response}"
    );
    check!(
        request(addr, "GET", "/")
            .await
            .starts_with("HTTP/1.1 404 Not Found\r\n")
    );
    check!(
        request(addr, "POST", "/metrics")
            .await
            .starts_with("HTTP/1.1 405 Method Not Allowed\r\n")
    );
    tokio::time::sleep(Duration::from_secs(60)).await;
    check!(
        request(addr, "GET", "/metrics")
            .await
            .starts_with("HTTP/1.1 200 OK\r\n")
    );
    check!(!running.is_finished());

    cancel.cancel();
    let stopped = tokio::time::timeout(Duration::from_secs(1), running).await;
    assert!(let Ok(Ok(Ok(()))) = stopped);
}

#[tokio::test(start_paused = true)]
async fn once_cancelled_the_server_answers_a_request_in_flight_and_stops_within_the_grace() {
    let (addr, cancel, running) = started_server().await;
    let mut in_flight = TcpStream::connect(addr).await.unwrap();
    in_flight.write_all(HEAD.as_bytes()).await.unwrap();
    let mut stuck = TcpStream::connect(addr).await.unwrap();
    stuck.write_all(HEAD.as_bytes()).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;

    cancel.cancel();
    tokio::time::sleep(Duration::from_millis(4900)).await;
    check!(!running.is_finished());
    in_flight.write_all(b"\r\n").await.unwrap();
    let mut response = String::new();
    in_flight.read_to_string(&mut response).await.unwrap();
    check!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");

    let stopped = tokio::time::timeout(Duration::from_millis(200), running).await;
    assert!(let Ok(Ok(Ok(()))) = stopped);
    let _ = stuck.write_all(b"\r\n").await;
    let mut response = String::new();
    let _ = stuck.read_to_string(&mut response).await;
    check!(response.is_empty(), "{response}");
}

#[tokio::test(start_paused = true)]
async fn a_request_whose_head_takes_over_10_s_is_dropped() {
    let (addr, _cancel, _running) = started_server().await;
    let mut slow = TcpStream::connect(addr).await.unwrap();
    slow.write_all(HEAD.as_bytes()).await.unwrap();
    let mut stalled = TcpStream::connect(addr).await.unwrap();
    stalled.write_all(HEAD.as_bytes()).await.unwrap();

    tokio::time::sleep(Duration::from_secs(9)).await;
    slow.write_all(b"\r\n").await.unwrap();
    let mut response = String::new();
    slow.read_to_string(&mut response).await.unwrap();
    check!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");

    tokio::time::sleep(Duration::from_secs(2)).await;
    let _ = stalled.write_all(b"\r\n").await;
    let mut response = String::new();
    let _ = stalled.read_to_string(&mut response).await;
    check!(!response.contains("200 OK"), "{response}");
}

#[tokio::test(start_paused = true)]
async fn at_most_64_connections_are_served_at_once() {
    let (addr, _cancel, _running) = started_server().await;
    let mut stalled = Vec::new();
    for _ in 0..63 {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(HEAD.as_bytes()).await.unwrap();
        stalled.push(stream);
    }
    let answered = tokio::time::timeout(Duration::from_secs(1), request(addr, "GET", "/metrics"));
    assert!(let Ok(response) = answered.await);
    check!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");

    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(HEAD.as_bytes()).await.unwrap();
    stalled.push(stream);
    let waiting = tokio::spawn(request(addr, "GET", "/metrics"));
    tokio::time::sleep(Duration::from_secs(9)).await;
    check!(!waiting.is_finished());
    let answered = tokio::time::timeout(Duration::from_secs(2), waiting).await;
    assert!(let Ok(Ok(response)) = answered);
    check!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
}

#[tokio::test(start_paused = true)]
async fn a_connection_is_closed_30_s_after_accepted_also_when_busy() {
    let (addr, _cancel, _running) = started_server().await;
    let mut stream = TcpStream::connect(addr).await.unwrap();

    for at in 0..7 {
        if at > 0 {
            tokio::time::sleep(Duration::from_millis(4900)).await;
        }
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(stream.read_u8().await.unwrap());
        }
        check!(head.starts_with(b"HTTP/1.1 404 Not Found\r\n"), "{at}");
    }

    tokio::time::sleep(Duration::from_millis(1000)).await;
    let mut rest = Vec::new();
    let closed = tokio::time::timeout(Duration::from_secs(1), stream.read_to_end(&mut rest));
    assert!(let Ok(_) = closed.await);
    check!(rest.is_empty());
}

/// A server serving `build_info` with the sha `0123abc` on a port of its own, its address, the
/// token that cancels it, and its task.
async fn started_server() -> (
    SocketAddr,
    CancelToken,
    tokio::task::JoinHandle<anyhow::Result<()>>,
) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let recorder = Prometheus::new().build_info("0123abc").build().unwrap();
    let server = MetricsServer::new(listener, Exporter(recorder.handle()));
    let cancel = CancelToken::new();
    let running = tokio::spawn(server.run(cancel.clone()));
    (addr, cancel, running)
}

/// The whole response to `method path` on `addr`.
async fn request(addr: SocketAddr, method: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}
