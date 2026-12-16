//! Test helpers.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::extract::Path;
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::routing::{any, get};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use uima_testing::assert;

use crate::ErrorResponse;

/// A value tests put where a secret would be, such as a query's signature or a
/// body's token, to check it never shows up in an error or a log.
pub(crate) const SECRET: &str = "test-only-secret";

/// A peer on a local port, with a route for each answer the tests need.
pub(crate) struct TestPeer {
    addr: SocketAddr,
}

impl TestPeer {
    /// Starts the peer, which runs for the rest of the test.
    pub(crate) async fn start() -> Self {
        let json =
            |status, body: String| (status, [(header::CONTENT_TYPE, "application/json")], body);
        let slow = || async {
            tokio::time::sleep(Duration::from_secs(5)).await;
            StatusCode::OK
        };
        let app = Router::new()
            .route(
                "/ok",
                get(move || async move { json(StatusCode::OK, r#"{"status":"open"}"#.into()) }),
            )
            .route(
                "/missing",
                get(move || async move {
                    json(
                        StatusCode::NOT_FOUND,
                        r#"{"error":"no_such_session"}"#.into(),
                    )
                }),
            )
            .route(
                "/status/{code}",
                get(|Path(code): Path<u16>| async move { StatusCode::from_u16(code).unwrap() }),
            )
            .route(
                "/busy",
                get(|| async {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [(header::RETRY_AFTER, "7")],
                    )
                }),
            )
            .route(
                "/busy-huge",
                get(|| async {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [(header::RETRY_AFTER, "7")],
                        vec![b'x'; ErrorResponse::MAX_BODY + 1],
                    )
                }),
            )
            .route(
                "/retry-after/{status}/{value}",
                get(|Path((status, value)): Path<(u16, String)>| async move {
                    let status = StatusCode::from_u16(status).unwrap();
                    (status, [(header::RETRY_AFTER, value)])
                }),
            )
            .route(
                "/limited",
                get(move || async move {
                    let (status, headers, body) = json(
                        StatusCode::TOO_MANY_REQUESTS,
                        r#"{"error":"slow_down"}"#.into(),
                    );
                    (status, [(header::RETRY_AFTER, "3")], headers, body)
                }),
            )
            .route(
                "/limited-until",
                get(|| async {
                    let date = "Wed, 21 Oct 2026 07:28:00 GMT";
                    (StatusCode::TOO_MANY_REQUESTS, [(header::RETRY_AFTER, date)])
                }),
            )
            .route(
                "/redirect",
                any(|| async { (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, "/ok")]) }),
            )
            .route(
                "/echo",
                any(
                    |method: Method, headers: HeaderMap, body: String| async move {
                        let content_type = headers
                            .get(header::CONTENT_TYPE)
                            .map_or("", |value| value.to_str().unwrap());
                        format!("{method} {content_type} {body}")
                    },
                ),
            )
            .route(
                "/latin-1",
                get(|| async {
                    (
                        [(header::CONTENT_TYPE, "text/plain; charset=iso-8859-1")],
                        b"caf\xe9".to_vec(),
                    )
                }),
            )
            .route(
                "/secret/{status}",
                get(move |Path(status): Path<u16>| async move {
                    let status = StatusCode::from_u16(status).unwrap();
                    json(status, format!(r#"{{"amount":"{SECRET}"}}"#))
                }),
            )
            .route(
                "/secret-not-utf-8",
                get(|| async {
                    let mut body = SECRET.as_bytes().to_vec();
                    body.push(0xff);
                    (StatusCode::BAD_REQUEST, body)
                }),
            )
            .route("/slow", get(slow))
            .route("/slow/{secret}", get(slow))
            .route(
                "/slower-than-the-timeout",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    StatusCode::OK
                }),
            )
            .route(
                "/slow-body",
                get(|| async {
                    let chunks = slow_body(Duration::from_secs(5));
                    (StatusCode::OK, axum::body::Body::from_stream(chunks))
                }),
            )
            .route(
                "/huge/{status}",
                get(|Path(status): Path<u16>| async move {
                    let status = StatusCode::from_u16(status).unwrap();
                    (status, vec![b'x'; ErrorResponse::MAX_BODY + 1])
                }),
            )
            .route(
                "/at-limit",
                get(|| async { (StatusCode::BAD_GATEWAY, vec![b'x'; ErrorResponse::MAX_BODY]) }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { addr }
    }

    /// The URL of `path` on the peer.
    pub(crate) fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

/// A peer on a local port that reads each request, writes `answer` as it is, and
/// closes the connection, for answers an HTTP server wouldn't give, such as none at
/// all or a cut body.
pub(crate) async fn raw_peer(answer: &'static [u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).await;
                let _ = socket.write_all(answer).await;
                let _ = socket.shutdown().await;
            });
        }
    });
    format!("http://{addr}/")
}

/// A peer on a local port that reads each request and resets the connection, as a
/// peer that crashes or a load balancer that drops it.
pub(crate) async fn reset_peer() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).await;
                socket.set_zero_linger().unwrap();
            });
        }
    });
    format!("http://{addr}/")
}

/// A peer on a local port that reads each request, writes `head`, and then holds
/// the connection open, for a body that never ends.
pub(crate) async fn stalled_peer(head: &'static [u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).await;
                let _ = socket.write_all(head).await;
                std::future::pending::<()>().await;
            });
        }
    });
    format!("http://{addr}/")
}

/// A local port whose listener never accepts and whose queue is full, so a
/// connection to it waits until it times out.
pub(crate) struct TestFullPeer {
    addr: SocketAddr,
    _listener: TcpListener,
    _queued: Vec<TcpStream>,
}

impl TestFullPeer {
    /// Starts the peer, filling its queue until a connection to it waits.
    pub(crate) async fn start() -> Self {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = socket.local_addr().unwrap();
        let listener = socket.listen(0).unwrap();
        let mut queued = Vec::new();
        loop {
            let connect = TcpStream::connect(addr);
            match tokio::time::timeout(Duration::from_millis(200), connect).await {
                Ok(stream) => queued.push(stream.unwrap()),
                Err(_) => break,
            }
            assert!(queued.len() < 64, "the queue never filled");
        }
        Self {
            addr,
            _listener: listener,
            _queued: queued,
        }
    }

    /// The peer's URL.
    pub(crate) fn url(&self) -> String {
        format!("http://{}/", self.addr)
    }
}

/// A body that sends one chunk, then waits `wait` before the rest.
fn slow_body(
    wait: Duration,
) -> impl futures_util::Stream<Item = Result<&'static [u8], std::io::Error>> {
    futures_util::stream::unfold(0, move |sent| async move {
        match sent {
            0 => Some((Ok(&b"{"[..]), 1)),
            1 => {
                tokio::time::sleep(wait).await;
                Some((Ok(&b"}"[..]), 2))
            }
            _ => None,
        }
    })
}
