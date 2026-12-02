use std::error::Error as _;
use std::time::Duration;

use axum::http::{StatusCode, header};
use tracing::Level;
use uima_core::{Failure, FailureKind, PortError};
use uima_log_tracing_subscriber::testing::{CapturedEvent, LogCapture};
use uima_metrics::testing::MetricsCapture;
use uima_testing::{assert, check};

use crate::testing::{FullPeer, SECRET, TestPeer, raw_peer, stalled_peer};
use crate::{HttpClient, HttpError, ResponseExt, StatusError};

#[tokio::test]
async fn send_gives_a_2xx_answer_logs_and_counts_it() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let logs = LogCapture::start();

    let request = http.get(peer.url("/ok"));
    let response = http.send("get_session", request).await.unwrap();

    check!(response.read_text().await.unwrap() == r#"{"status":"open"}"#);
    check!(count(&metrics, "get_session", "success", "200") == Some(1));
    let labels = [("peer", "payment"), ("operation", "get_session")];
    let durations = metrics.histogram("http_client_request_duration_seconds", &labels);
    check!(durations.map(|d| d.len()) == Some(1));
    let events = ours(&logs);
    assert!(let [event] = events.as_slice());
    check!(event.level == Level::DEBUG);
    check!(event.message == "sent the request");
    check!(event.spans.is_empty());
    check!(event.fields["peer"] == "payment");
    check!(event.fields["operation"] == "get_session");
    check!(event.fields["method"] == "GET");
    check!(event.fields["host"] == "127.0.0.1");
    check!(event.fields["status"] == "200");
    check!(event.fields["outcome"] == "success");
    check!(event.fields.contains_key("elapsed"));

    for status in ["201", "204"] {
        let request = http.get(peer.url(&format!("/status/{status}")));
        http.send("get_session", request).await.unwrap();
        check!(count(&metrics, "get_session", "success", status) == Some(1));
    }
}

#[tokio::test]
async fn send_fails_on_a_non_2xx_with_the_answer_to_read() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let logs = LogCapture::start();

    let error = http
        .send("get", http.get(peer.url("/missing")))
        .await
        .unwrap_err();
    assert!(let HttpError::Status(mut answer) = error);
    check!(answer.status() == StatusCode::NOT_FOUND);
    check!(answer.headers()[header::CONTENT_TYPE] == "application/json");
    check!(format!("{answer:?}").contains("404"));
    check!(answer.to_string() == "the other side answered 404 Not Found");
    check!(answer.read_json::<serde_json::Value>().await.unwrap()["error"] == "no_such_session");

    let error = http
        .send("get", http.get(peer.url("/missing")))
        .await
        .unwrap_err();
    assert!(let HttpError::Status(mut answer) = error);
    check!(answer.read_text().await.unwrap() == r#"{"error":"no_such_session"}"#);

    check!(count(&metrics, "get", "client_error", "404") == Some(2));
    let events = ours(&logs);
    check!(events.len() == 2);
    check!(events[0].level == Level::DEBUG);
    check!(events[0].message == "the request failed");
    check!(events[0].fields["status"] == "404");
    check!(events[0].fields["error"] == "the other side answered 404 Not Found");

    for (path, outcome, status) in [
        ("/status/500", "server_error", "500"),
        ("/status/304", "client_error", "304"),
        ("/redirect", "client_error", "307"),
    ] {
        let error = http
            .send("get", http.get(peer.url(path)))
            .await
            .unwrap_err();
        assert!(let HttpError::Status(_) = error, "{path}");
        check!(count(&metrics, "get", outcome, status) == Some(1), "{path}");
    }
    let url = raw_peer(b"HTTP/1.1 600 Odd\r\ncontent-length: 0\r\n\r\n").await;
    http.send("get", http.get(url)).await.unwrap_err();
    check!(count(&metrics, "get", "server_error", "600") == Some(1));
}

#[tokio::test]
async fn send_sends_the_built_request() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();
    let echo = async |request| {
        let response = http.send("echo", request).await.unwrap();
        response.read_text().await.unwrap()
    };

    check!(echo(http.get(peer.url("/echo"))).await == "GET  ");
    let form = [("amount", "1")];
    let text = echo(http.post(peer.url("/echo")).form(&form)).await;
    check!(text == "POST application/x-www-form-urlencoded amount=1");
    let json = serde_json::json!({"amount": 1});
    let text = echo(http.put(peer.url("/echo")).json(&json)).await;
    check!(text == r#"PUT application/json {"amount":1}"#);
    check!(echo(http.patch(peer.url("/echo"))).await == "PATCH  ");
    check!(echo(http.delete(peer.url("/echo"))).await == "DELETE  ");
    let request = http.request(reqwest::Method::OPTIONS, peer.url("/echo"));
    check!(echo(request).await == "OPTIONS  ");
    check!(echo(http.get(peer.url("/latin-1"))).await == "café");
}

#[tokio::test]
async fn an_error_becomes_a_failure_of_its_kind() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();
    let send = async |path: &str| {
        let error = http
            .send("get", http.get(peer.url(path)))
            .await
            .unwrap_err();
        Failure::from(error)
    };

    let cases = [
        ("/status/429", FailureKind::RateLimited),
        ("/status/500", FailureKind::Other),
        ("/status/502", FailureKind::Unavailable),
        ("/status/503", FailureKind::Unavailable),
        ("/status/504", FailureKind::Unavailable),
        ("/status/400", FailureKind::Other),
        ("/status/409", FailureKind::Conflict),
        ("/status/412", FailureKind::Conflict),
    ];
    for (path, kind) in cases {
        let failure = send(path).await;
        check!(failure.kind() == kind, "{path}");
        check!(failure.retry_after() == None, "{path}");
    }

    let failure = send("/busy").await;
    check!(failure.kind() == FailureKind::Unavailable);
    check!(failure.retry_after() == Some(Duration::from_secs(7)));
    let cases = [
        ("/retry-after/429/3", FailureKind::RateLimited, Some(3)),
        ("/retry-after/500/9", FailureKind::Other, Some(9)),
        (
            "/retry-after/429/86400",
            FailureKind::RateLimited,
            Some(86400),
        ),
        ("/retry-after/429/86401", FailureKind::RateLimited, None),
        (
            "/retry-after/429/18446744073709551615",
            FailureKind::RateLimited,
            None,
        ),
        ("/retry-after/429/-1", FailureKind::RateLimited, None),
        ("/limited-until", FailureKind::RateLimited, None),
    ];
    for (path, kind, seconds) in cases {
        let failure = send(path).await;
        check!(failure.kind() == kind, "{path}");
        check!(
            failure.retry_after() == seconds.map(Duration::from_secs),
            "{path}"
        );
    }

    let failure: PortError<()> = send_to_nowhere(&http).await.into();
    assert!(let PortError::Failed(failure) = failure);
    check!(failure.kind() == FailureKind::Unavailable);
}

#[tokio::test]
async fn a_request_with_no_connection_is_not_sent() {
    let http = HttpClient::new("payment").unwrap();
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();

    let logs = LogCapture::start();

    let error = send_to_nowhere(&http).await;

    check!(error.is_not_sent());
    assert!(let HttpError::Send(_) = &error);
    check!(error.source().is_some());
    check!(Failure::from(error).kind() == FailureKind::Unavailable);
    check!(count(&metrics, "get", "unreachable", "none") == Some(1));
    let events = ours(&logs);
    assert!(let [event] = events.as_slice());
    check!(event.level == Level::DEBUG);
    check!(event.message == "the request failed");
    check!(event.fields["peer"] == "payment");
    check!(event.fields["operation"] == "get");
    check!(event.fields["method"] == "GET");
    check!(event.fields["host"] == "127.0.0.1");
    check!(event.fields["outcome"] == "unreachable");
    check!(event.fields.contains_key("elapsed"));
    // The error with its sources, which tell why no connection came.
    let error = &event.fields["error"];
    check!(error.starts_with("failed to send the request: error sending request"));
}

#[tokio::test]
async fn an_invalid_request_is_not_sent_and_still_counted() {
    let http = HttpClient::new("payment").unwrap();
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let logs = LogCapture::start();

    let request = http.get("http://127.0.0.1:1/").header("x-key", "a\nb");
    let error = http.send("get", request).await.unwrap_err();

    check!(error.is_not_sent());
    assert!(let HttpError::Send(_) = &error);
    check!(Failure::from(error).kind() == FailureKind::Other);
    check!(count(&metrics, "get", "failed", "none") == Some(1));
    let events = ours(&logs);
    assert!(let [event] = events.as_slice());
    check!(event.fields["outcome"] == "failed");
    // It fails as it is built, before it has a method and host.
    check!(!event.fields.contains_key("method"));
    check!(!event.fields.contains_key("host"));
}

#[tokio::test]
async fn a_request_left_unanswered_may_be_sent() {
    let http = HttpClient::new("payment").unwrap();
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();

    let error = http
        .send("get", http.get(raw_peer(b"").await))
        .await
        .unwrap_err();

    check!(!error.is_not_sent());
    assert!(let HttpError::Send(_) = &error);
    check!(Failure::from(error).kind() == FailureKind::Other);
    check!(count(&metrics, "get", "failed", "none") == Some(1));
}

#[tokio::test]
async fn a_request_that_times_out_may_be_sent() {
    let peer = TestPeer::start().await;
    let client = HttpClient::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let http = HttpClient::with_client("payment", client);
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();

    let error = http
        .send("get", http.get(peer.url("/slow")))
        .await
        .unwrap_err();

    check!(!error.is_not_sent());
    check!(Failure::from(error).kind() == FailureKind::Timeout);
    check!(count(&metrics, "get", "timeout", "none") == Some(1));

    let response = http
        .send("get", http.get(peer.url("/slow-body")))
        .await
        .unwrap();
    let error = response.read_bytes().await.unwrap_err();
    assert!(let HttpError::Body(_) = &error);
    check!(Failure::from(error).kind() == FailureKind::Timeout);
    let labels = [("peer", "payment"), ("operation", "get")];
    let durations = metrics.histogram("http_client_request_duration_seconds", &labels);
    // The second request's duration ends at its headers, before its body times out.
    check!(durations.unwrap()[1] < 1.0);
}

#[tokio::test]
async fn new_gives_up_after_its_timeout() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();
    let started = std::time::Instant::now();

    let error = http
        .send("get", http.get(peer.url("/slower-than-the-timeout")))
        .await
        .unwrap_err();

    check!(Failure::from(error).kind() == FailureKind::Timeout);
    let waited = started.elapsed();
    check!(waited >= HttpClient::TIMEOUT && waited < HttpClient::TIMEOUT + Duration::from_secs(1));
    check!(HttpClient::TIMEOUT == Duration::from_secs(10));
}

#[tokio::test]
async fn new_gives_up_on_a_connection_after_its_connect_timeout() {
    let peer = FullPeer::start().await;
    let http = HttpClient::new("payment").unwrap();
    let started = std::time::Instant::now();

    let error = http.send("get", http.get(peer.url())).await.unwrap_err();

    let waited = started.elapsed();
    check!(error.is_not_sent());
    check!(Failure::from(error).kind() == FailureKind::Timeout);
    let timeout = HttpClient::CONNECT_TIMEOUT;
    check!(waited >= timeout && waited < timeout + Duration::from_secs(1));
    check!(HttpClient::CONNECT_TIMEOUT == Duration::from_secs(5));
}

#[tokio::test]
async fn a_cancelled_send_is_still_counted_and_logged() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();
    let metrics = MetricsCapture::new();
    let _recording = metrics.start();
    let logs = LogCapture::start();

    let send = http.send("get", http.get(peer.url("/slow")));
    let cancelled = tokio::time::timeout(Duration::from_millis(100), send).await;

    check!(cancelled.is_err());
    check!(count(&metrics, "get", "cancelled", "none") == Some(1));
    let labels = [("peer", "payment"), ("operation", "get")];
    let durations = metrics.histogram("http_client_request_duration_seconds", &labels);
    assert!(let Some([duration]) = durations.as_deref());
    // It waited 100 ms before it was dropped.
    check!(*duration >= 0.1);
    let events = ours(&logs);
    assert!(let [event] = events.as_slice());
    check!(event.level == Level::DEBUG);
    check!(event.message == "the request was cancelled");
    check!(event.fields["peer"] == "payment");
    check!(event.fields["operation"] == "get");
    check!(event.fields.contains_key("elapsed"));
    check!(event.fields["method"] == "GET");
    check!(event.fields["host"] == "127.0.0.1");
    check!(event.fields["outcome"] == "cancelled");
}

#[tokio::test]
async fn a_status_error_reads_its_body_up_to_its_limit() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();

    let error = http
        .send("get", http.get(peer.url("/huge")))
        .await
        .unwrap_err();
    assert!(let HttpError::Status(mut answer) = error);
    let error = answer.read_bytes().await.unwrap_err();
    assert!(let HttpError::Body(_) = &error);
    let failure = Failure::from(error);
    check!(failure.kind() == FailureKind::Unavailable);
    let chain = format!("{:#}", anyhow::Error::from(failure));
    let too_large = "failed to read the 502 Bad Gateway answer's body: it is over 65536 bytes";
    check!(chain == too_large);
    // A read after a failed one fails the same, not with the rest of the body.
    let error = answer.read_text().await.unwrap_err();
    check!(format!("{:#}", anyhow::Error::from(Failure::from(error))) == too_large);
    check!(Failure::from(answer).kind() == FailureKind::Unavailable);

    let error = http
        .send("get", http.get(peer.url("/at-limit")))
        .await
        .unwrap_err();
    assert!(let HttpError::Status(mut answer) = error);
    check!(answer.read_bytes().await.unwrap().len() == StatusError::MAX_BODY);
    check!(StatusError::MAX_BODY == 64 * 1024);

    let response = http.send("get", http.get(peer.url("/ok"))).await.unwrap();
    let error = response.read_json::<Vec<u8>>().await.unwrap_err();
    assert!(let HttpError::Body(_) = &error);
    check!(Failure::from(error).kind() == FailureKind::Other);
}

#[tokio::test]
async fn a_status_error_read_still_becomes_a_failure_of_its_kind() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();

    let error = http
        .send("get", http.get(peer.url("/limited")))
        .await
        .unwrap_err();
    assert!(let HttpError::Status(mut answer) = error);
    let reason = answer.read_json::<serde_json::Value>().await.unwrap();
    // A second read gives the body kept from the first.
    check!(answer.read_text().await.unwrap() == r#"{"error":"slow_down"}"#);
    let failure = Failure::from(answer).context(reason["error"].to_string());

    check!(failure.kind() == FailureKind::RateLimited);
    check!(failure.retry_after() == Some(Duration::from_secs(3)));
    let chain = format!("{:#}", anyhow::Error::from(failure));
    check!(chain == r#""slow_down": the other side answered 429 Too Many Requests"#);
}

#[tokio::test]
async fn a_body_that_fails_keeps_its_answer_s_kind() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();

    let error = http
        .send("get", http.get(peer.url("/busy-huge")))
        .await
        .unwrap_err();
    assert!(let HttpError::Status(mut answer) = error);
    let failure = Failure::from(answer.read_bytes().await.unwrap_err());
    check!(failure.kind() == FailureKind::Unavailable);
    check!(failure.retry_after() == Some(Duration::from_secs(7)));

    let client = HttpClient::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let slow = HttpClient::with_client("payment", client);
    let cases: [(&[u8], _); 3] = [
        (
            b"HTTP/1.1 400 Bad Request\r\ncontent-length: 10\r\n\r\n{",
            FailureKind::Other,
        ),
        (
            b"HTTP/1.1 500 Internal Server Error\r\ncontent-length: 10\r\n\r\n{",
            FailureKind::Other,
        ),
        (
            b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 10\r\n\r\n{",
            FailureKind::Unavailable,
        ),
    ];
    for (head, kind) in cases {
        let url = stalled_peer(head).await;
        let error = slow.send("get", slow.get(url)).await.unwrap_err();
        assert!(let HttpError::Status(mut answer) = error);
        let status = answer.status();
        let failure = Failure::from(answer.read_bytes().await.unwrap_err());
        // The answer tells how the request ended, not that its body timed out.
        check!(failure.kind() == kind, "{status}");
        let chain = format!("{:#}", anyhow::Error::from(failure));
        check!(chain.contains("timed out"), "{status}: {chain}");
    }

    let cut = b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\n{}";
    let response = http
        .send("get", http.get(raw_peer(cut).await))
        .await
        .unwrap();
    let error = response.read_bytes().await.unwrap_err();
    assert!(let HttpError::Body(_) = &error);
    check!(Failure::from(error).kind() == FailureKind::Other);
}

#[tokio::test]
async fn the_url_stays_out_of_errors_and_logs() {
    let peer = TestPeer::start().await;
    let client = HttpClient::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap();
    let http = HttpClient::with_client("payment", client);
    let logs = LogCapture::start();

    for path in ["/missing", "/slow"] {
        let url = peer.url(path);
        let request = http.get(url).query(&[("sig", SECRET)]);
        let error = http.send("get", request).await.unwrap_err();
        check!(!shown(error).contains(SECRET), "{path}");
    }
    // A URL with no host fails before it is sent, with the URL in reqwest's error.
    let request = http.get(format!("mailto:pay?sig={SECRET}"));
    let error = http.send("get", request).await.unwrap_err();
    check!(!shown(error).contains(SECRET));
    let request = http.get(peer.url("/slow-body")).query(&[("sig", SECRET)]);
    let error = http
        .send("get", request)
        .await
        .unwrap()
        .read_bytes()
        .await
        .unwrap_err();
    check!(!shown(error).contains(SECRET));

    check!(!logs.events().is_empty());
    check!(!logs.mentions(SECRET));
}

#[tokio::test]
async fn a_body_stays_out_of_errors() {
    #[derive(Debug, serde::Deserialize)]
    struct Charge {
        #[expect(dead_code, reason = "only parsed")]
        amount: u64,
    }
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();
    let response = http.send("get", http.get(peer.url("/secret/200")));
    // The body holds the secret, so its absence below means something.
    check!(
        response
            .await
            .unwrap()
            .read_text()
            .await
            .unwrap()
            .contains(SECRET)
    );

    let response = http
        .send("get", http.get(peer.url("/secret/200")))
        .await
        .unwrap();
    let error = response.read_json::<Charge>().await.unwrap_err();
    let text = shown(error);
    check!(!text.contains(SECRET));
    check!(text.contains("line 1 column"));

    let error = http
        .send("get", http.get(peer.url("/secret/400")))
        .await
        .unwrap_err();
    assert!(let HttpError::Status(mut answer) = error);
    check!(!shown(answer.read_json::<Charge>().await.unwrap_err()).contains(SECRET));

    let error = http
        .send("get", http.get(peer.url("/secret-not-utf-8")))
        .await
        .unwrap_err();
    assert!(let HttpError::Status(mut answer) = error);
    let text = shown(answer.read_text().await.unwrap_err());
    let reason = "it isn't UTF-8: invalid utf-8 sequence of 1 bytes from index 16";
    check!(text.contains(&format!(
        "failed to read the 400 Bad Request answer's body: {reason}"
    )));
    // The secret's first bytes as a `Vec<u8>`'s Debug prints them.
    let bytes = format!("{:?}", &SECRET.as_bytes()[..4]);
    check!(!text.contains(bytes.trim_end_matches(']')));
}

#[tokio::test]
async fn a_status_error_shows_only_its_status() {
    let http = HttpClient::new("payment").unwrap();
    let answer = b"HTTP/1.1 401 Unauthorized\r\nwww-authenticate: Bearer test-only-secret\r\n\r\n";

    let error = http
        .send("get", http.get(raw_peer(answer).await))
        .await
        .unwrap_err();

    assert!(let HttpError::Status(answer) = &error);
    check!(format!("{answer:?}") == "StatusError { status: 401, .. }");
    check!(!shown(error).contains(SECRET));
}

#[tokio::test]
async fn a_body_error_tells_where_its_parse_failed_once() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();
    let read = async |path: &str| {
        let response = http.send("get", http.get(peer.url(path))).await.unwrap();
        let error = response.read_json::<u8>().await.unwrap_err();
        format!("{:#}", anyhow::Error::from(Failure::from(error)))
    };

    let failed = "failed to read the response body: it isn't the expected JSON";
    check!(read("/latin-1").await == format!("{failed}, a syntax error at line 1 column 1"));
    let shape = "a value of the wrong type or shape at line 1 column 0";
    check!(read("/ok").await == format!("{failed}, {shape}"));
    check!(read("/status/200").await == format!("{failed}, an early end at line 1 column 0"));

    let cut = b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\n{}";
    let response = http
        .send("get", http.get(raw_peer(cut).await))
        .await
        .unwrap();
    let error = response.read_bytes().await.unwrap_err();
    let chain = format!("{:#}", anyhow::Error::from(Failure::from(error)));
    check!(chain.matches("failed to read it").count() == 1, "{chain}");
    // With reqwest's reason after it.
    check!(
        chain.contains("failed to read it: error decoding"),
        "{chain}"
    );
}

#[tokio::test]
async fn a_redirect_is_an_answer_not_followed() {
    let peer = TestPeer::start().await;
    let http = HttpClient::new("payment").unwrap();

    let request = http.post(peer.url("/redirect")).body(SECRET);
    let error = http.send("charge", request).await.unwrap_err();

    assert!(let HttpError::Status(answer) = &error);
    check!(answer.status() == StatusCode::TEMPORARY_REDIRECT);
    check!(!error.is_not_sent());
}

#[tokio::test]
async fn send_goes_through_its_own_client() {
    let peer = TestPeer::start().await;
    let client = HttpClient::builder()
        .timeout(Duration::from_millis(100))
        .build()
        .unwrap();
    let http = HttpClient::with_client("payment", client);

    let request = reqwest::Client::new().get(peer.url("/slow"));
    let error = http.send("get", request).await.unwrap_err();

    check!(Failure::from(error).kind() == FailureKind::Timeout);
}

#[test]
fn a_client_shows_only_its_peer() {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(header::AUTHORIZATION, SECRET.parse().unwrap());
    let client = HttpClient::builder()
        .default_headers(headers)
        .build()
        .unwrap();
    let http = HttpClient::with_client("payment", client);

    check!(format!("{http:?}") == r#"HttpClient { peer: "payment", .. }"#);
    check!(format!("{:?}", http.clone()) == r#"HttpClient { peer: "payment", .. }"#);
}

/// `ResponseExt`'s futures are `Send`, also to a caller generic over it.
#[expect(dead_code, reason = "only compiled")]
fn response_ext_futures_are_send<R: ResponseExt + Send>(json: R, text: R, bytes: R) {
    fn send(_: impl Send) {}
    send(json.read_json::<u8>());
    send(text.read_text());
    send(bytes.read_bytes());
}

/// The requests counted with `operation`, `outcome` and `status`, to the `payment` peer.
fn count(metrics: &MetricsCapture, operation: &str, outcome: &str, status: &str) -> Option<u64> {
    let labels = [
        ("peer", "payment"),
        ("operation", operation),
        ("outcome", outcome),
        ("status", status),
    ];
    metrics.counter("http_client_requests_total", &labels)
}

/// The events this crate logged.
fn ours(logs: &LogCapture) -> Vec<CapturedEvent> {
    logs.events()
        .into_iter()
        .filter(|event| event.target.starts_with("uima_"))
        .collect()
}

/// All of `error` that can be shown: its Debug, and its `Failure`'s message chain.
fn shown(error: HttpError) -> String {
    let debug = format!("{error:?}");
    let chain = format!("{:#}", anyhow::Error::from(Failure::from(error)));
    format!("{debug}\n{chain}")
}

/// Sends a request to a port nothing listens on.
async fn send_to_nowhere(http: &HttpClient) -> HttpError {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let url = format!("http://{addr}/ok");
    http.send("get", http.get(url)).await.unwrap_err()
}
