#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "http2"))]

//! Load on the streams of HTTP/2 connections, in each place a stream can run: a task of its own
//! (the default, and the control), the connection's task, and the connection's task up to a limit
//! with the rest spawned.
//!
//! Every connection carries many streams at once, of every kind a handler can be: answered at
//! once, yielding, sleeping, computing, streaming its body, reading or writing a body larger than
//! the HTTP/2 flow-control window, reset by the client, and panicking. Every answer is checked, and
//! everything runs under a deadline, so a stream that hangs fails the test instead of stalling it.

use futures_util::{StreamExt, future::join_all, stream};
use http_body_util::BodyExt;
use std::sync::{
    Arc, Once,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;
use tokio::time::{sleep, timeout};
use volga::{
    HttpRequest, HttpResult, Limit, ShutdownHandle, error::Error, ok, stream, test::TestServer,
};

/// How many connections a test opens
const CONNECTIONS: usize = 8;

/// How many requests each connection carries at once
const STREAMS: usize = 32;

/// How many times each connection sends a batch of `STREAMS` requests
const ROUNDS: usize = 3;

/// How long a whole test may take before it counts as hung
const DEADLINE: Duration = Duration::from_secs(30);

/// How long a reset or closed stream has to drop its handler
const WAIT: Duration = Duration::from_secs(5);

/// A request body larger than the server's stream and connection windows (1 MiB each)
const LARGE_REQUEST: usize = 3 * 512 * 1024;

/// A response body larger than the client's stream window (2 MiB)
const LARGE_RESPONSE: usize = 3 * 1024 * 1024;

const PANIC_MESSAGE: &str = "the handler panicked";

/// The places a stream runs in, as the tests name them
const MODES: [(&str, Limit<usize>); 3] = [
    ("spawned", Limit::Default),
    ("local", Limit::Unlimited),
    ("local up to 4", Limit::Limited(4)),
];

/// Counts the handlers of `/pending` that started and that were dropped
#[derive(Default)]
struct Pending {
    started: AtomicUsize,
    dropped: AtomicUsize,
}

struct DropGuard(Arc<Pending>);

impl Drop for DropGuard {
    fn drop(&mut self) {
        self.0.dropped.fetch_add(1, Ordering::SeqCst);
    }
}

impl Pending {
    /// Waits until every handler that started was dropped
    async fn assert_all_dropped(&self, what: &str) {
        let all_dropped = async {
            while self.dropped.load(Ordering::SeqCst) != self.started.load(Ordering::SeqCst) {
                sleep(Duration::from_millis(10)).await;
            }
        };
        if timeout(WAIT, all_dropped).await.is_err() {
            panic!(
                "{what}: {} of {} pending handlers dropped",
                self.dropped.load(Ordering::SeqCst),
                self.started.load(Ordering::SeqCst)
            );
        }
    }
}

/// Keeps the expected panics of `/panic` out of the output, and reports every other one
fn quiet_handler_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if info.payload().downcast_ref::<&str>() != Some(&PANIC_MESSAGE) {
                report(info);
            }
        }));
    });
}

/// The bytes of a request body: a pattern that tells the requests apart
fn payload(n: u64, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u64).wrapping_mul(31).wrapping_add(n) as u8)
        .collect()
}

fn checksum(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0u64, |sum, b| {
        sum.wrapping_mul(131).wrapping_add(u64::from(*b))
    })
}

/// Burns some CPU in the poll, as a handler that computes does
fn compute(n: u64) -> u64 {
    (0..10_000u64).fold(n, |acc, i| {
        std::hint::black_box(acc.wrapping_mul(6364136223846793005).wrapping_add(i))
    })
}

async fn server(local_streams: Limit<usize>, pending: Arc<Pending>) -> TestServer {
    quiet_handler_panics();

    TestServer::builder()
        .configure(move |app| {
            app.with_shutdown_timeout(Duration::from_millis(300))
                .with_body_limit(Limit::Limited(4 * 1024 * 1024))
                .with_http2_limits(|limits| limits.with_max_local_streams(local_streams))
        })
        .setup(move |app| {
            app.map_get("/work/{n}", |n: u64| async move {
                match n % 4 {
                    0 => {}
                    1 => {
                        for _ in 0..=n % 7 {
                            tokio::task::yield_now().await;
                        }
                    }
                    2 => sleep(Duration::from_micros(n % 2000)).await,
                    _ => {
                        std::hint::black_box(compute(n));
                    }
                }
                ok!("{n}")
            });
            app.map_post("/echo", async |req: HttpRequest| -> HttpResult {
                let body = req.into_body().collect().await?.to_bytes();
                ok!("{}:{}", body.len(), checksum(&body))
            });
            app.map_get("/large", || async { ok!("{}", "x".repeat(LARGE_RESPONSE)) });
            app.map_get("/stream/{n}", |n: u64| async move {
                let body = stream::iter(0..n).then(|i| async move {
                    tokio::task::yield_now().await;
                    Ok::<_, Error>(format!("{i},"))
                });
                stream!(body)
            });
            app.map_get("/pending", move || {
                let pending = pending.clone();
                async move {
                    pending.started.fetch_add(1, Ordering::SeqCst);
                    let _guard = DropGuard(pending);
                    std::future::pending::<()>().await;
                    ok!()
                }
            });
            app.map_get("/panic", || async {
                if true {
                    panic!("{}", PANIC_MESSAGE);
                }
                ok!()
            });
        })
        .build()
        .await
}

/// A client of one HTTP/2 connection, opened before it is returned
async fn client(server: &TestServer) -> reqwest::Client {
    let client = server
        .client_builder()
        .http2_prior_knowledge()
        .build()
        .unwrap();
    let res = client.get(server.url("/work/0")).send().await.unwrap();
    assert!(res.status().is_success());
    client
}

/// Sends request `n`, of the kind `n` picks, and checks its answer
async fn request(client: &reqwest::Client, server: &TestServer, n: u64) {
    match n % 32 {
        0 => {
            let res = client.get(server.url("/panic")).send().await;
            assert!(
                res.is_err() || res.unwrap().status().is_server_error(),
                "request {n}: a panicking handler answered"
            );
        }
        1 => {
            // Reset by the client once it gives up
            let res = client
                .get(server.url("/pending"))
                .timeout(Duration::from_millis(20))
                .send()
                .await;
            assert!(res.is_err(), "request {n}: a pending handler answered");
        }
        2 => {
            let res = client.get(server.url("/large")).send().await.unwrap();
            assert!(res.status().is_success(), "request {n}: {}", res.status());
            assert_eq!(
                res.bytes().await.unwrap().len(),
                LARGE_RESPONSE,
                "request {n}"
            );
        }
        kind => {
            if kind < 8 {
                let chunks = n % 8 + 1;
                let res = client
                    .get(server.url(&format!("/stream/{chunks}")))
                    .send()
                    .await
                    .unwrap();
                let expected: String = (0..chunks).map(|i| format!("{i},")).collect();
                assert_eq!(res.text().await.unwrap(), expected, "request {n}");
            } else if kind < 16 {
                let len = if kind == 8 {
                    LARGE_REQUEST
                } else {
                    (n as usize).wrapping_mul(7919) % 65536
                };
                let body = payload(n, len);
                let expected = format!("{}:{}", len, checksum(&body));
                let res = client
                    .post(server.url("/echo"))
                    .body(body)
                    .send()
                    .await
                    .unwrap();
                assert!(res.status().is_success(), "request {n}: {}", res.status());
                assert_eq!(res.text().await.unwrap(), expected, "request {n}");
            } else {
                let res = client
                    .get(server.url(&format!("/work/{n}")))
                    .send()
                    .await
                    .unwrap();
                assert!(res.status().is_success(), "request {n}: {}", res.status());
                assert_eq!(res.text().await.unwrap(), n.to_string(), "request {n}");
            }
        }
    }
}

/// Runs `ROUNDS` batches of `STREAMS` requests at once over each of `CONNECTIONS` connections
async fn load(server: &TestServer, clients: &[reqwest::Client]) {
    let connections = clients.iter().enumerate().map(|(conn, client)| async move {
        for round in 0..ROUNDS {
            let requests = (0..STREAMS).map(|i| {
                let n = (conn * 10_000 + round * 1_000 + i) as u64;
                request(client, server, n)
            });
            join_all(requests).await;
        }
    });
    join_all(connections).await;
}

async fn assert_streams_hold_under_load(mode: &str, local_streams: Limit<usize>) {
    let pending = Arc::new(Pending::default());
    let server = server(local_streams, pending.clone()).await;
    let clients = join_all((0..CONNECTIONS).map(|_| client(&server))).await;

    if timeout(DEADLINE, load(&server, &clients)).await.is_err() {
        panic!("{mode}: the load did not finish within {DEADLINE:?}");
    }
    // The connections are still open: a reset stream drops its handler with no help from them
    pending.assert_all_dropped(mode).await;

    drop(clients);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_holds_spawned_streams_under_load() {
    let (mode, limit) = MODES[0];
    assert_streams_hold_under_load(mode, limit).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_holds_local_streams_under_load() {
    let (mode, limit) = MODES[1];
    assert_streams_hold_under_load(mode, limit).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_holds_limited_local_streams_under_load() {
    let (mode, limit) = MODES[2];
    assert_streams_hold_under_load(mode, limit).await;
}

/// A client with no connection yet, and a URL of the server: its request needs a new connection
fn late_client(server: &TestServer) -> (reqwest::Client, String) {
    let client = server
        .client_builder()
        .http2_prior_knowledge()
        .build()
        .unwrap();
    (client, server.url("/work/1"))
}

/// Checks that a new connection is refused once the shutdown has returned
async fn assert_refused((client, url): (reqwest::Client, String), mode: &str) {
    assert!(
        client.get(url).send().await.is_err(),
        "{mode}: the server accepted a connection after its shutdown"
    );
}

/// Shuts `server` down gracefully, failing the test if that does not finish
async fn graceful_shutdown(server: TestServer, mode: String) {
    timeout(DEADLINE, server.graceful_shutdown())
        .await
        .unwrap_or_else(|_| panic!("{mode}: the shutdown did not finish within {DEADLINE:?}"))
        .unwrap_or_else(|err| panic!("{mode}: run returned an error: {err}"));
}

/// A graceful shutdown in the middle of the load lets every stream in flight finish and answer
async fn assert_shutdown_answers_streams_in_flight(mode: &str, local_streams: Limit<usize>) {
    let started = Arc::new(AtomicUsize::new(0));
    let server = {
        let started = started.clone();
        TestServer::builder()
            .configure(move |app| {
                app.with_shutdown_timeout(Duration::from_secs(5))
                    .with_http2_limits(|limits| limits.with_max_local_streams(local_streams))
            })
            .setup(move |app| {
                app.map_get("/work/{n}", |n: u64| async move { ok!("{n}") });
                app.map_get("/slow/{n}", move |n: u64, shutdown: ShutdownHandle| {
                    let started = started.clone();
                    async move {
                        started.fetch_add(1, Ordering::SeqCst);
                        // Every stream is in flight when the shutdown starts, however long the
                        // last of them takes to start
                        shutdown.cancelled().await;
                        sleep(Duration::from_millis(300)).await;
                        ok!("{n}")
                    }
                });
            })
            .build()
            .await
    };
    let clients = join_all((0..CONNECTIONS).map(|_| client(&server))).await;

    let server_ref = &server;
    let in_flight: Vec<_> = clients
        .iter()
        .enumerate()
        .flat_map(|(conn, client)| {
            (0..8).map(move |i| {
                let n = conn * 100 + i;
                (n, client.get(server_ref.url(&format!("/slow/{n}"))).send())
            })
        })
        .map(|(n, request)| {
            tokio::spawn(async move {
                let res = request.await.unwrap();
                assert!(res.status().is_success(), "request {n}: {}", res.status());
                assert_eq!(res.text().await.unwrap(), n.to_string(), "request {n}");
            })
        })
        .collect();

    let expected = in_flight.len();
    let all_started = async {
        while started.load(Ordering::SeqCst) != expected {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(WAIT, all_started)
        .await
        .expect("the requests did not start");

    let late = late_client(&server);
    let shutdown = tokio::spawn(graceful_shutdown(server, mode.to_owned()));
    match timeout(DEADLINE, join_all(in_flight)).await {
        Ok(results) => {
            for result in results {
                if let Err(err) = result {
                    std::panic::resume_unwind(err.into_panic());
                }
            }
        }
        Err(_) => panic!("{mode}: the streams in flight did not answer within {DEADLINE:?}"),
    }
    if let Err(err) = shutdown.await {
        std::panic::resume_unwind(err.into_panic());
    }
    assert_refused(late, mode).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_answers_spawned_streams_in_flight_on_shutdown() {
    let (mode, limit) = MODES[0];
    assert_shutdown_answers_streams_in_flight(mode, limit).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_answers_local_streams_in_flight_on_shutdown() {
    let (mode, limit) = MODES[1];
    assert_shutdown_answers_streams_in_flight(mode, limit).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_answers_limited_local_streams_in_flight_on_shutdown() {
    let (mode, limit) = MODES[2];
    assert_shutdown_answers_streams_in_flight(mode, limit).await;
}

/// The shutdown timeout closes the connections whose streams never finish, and every one of
/// those streams drops its handler
async fn assert_forced_close_drops_streams(mode: &str, local_streams: Limit<usize>) {
    let pending = Arc::new(Pending::default());
    let server = server(local_streams, pending.clone()).await;
    let clients = join_all((0..CONNECTIONS).map(|_| client(&server))).await;

    let requests: Vec<_> = clients
        .iter()
        .flat_map(|client| (0..8).map(|_| client.get(server.url("/pending")).send()))
        .map(tokio::spawn)
        .collect();
    let expected = requests.len();
    let all_started = async {
        while pending.started.load(Ordering::SeqCst) != expected {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(WAIT, all_started)
        .await
        .expect("the requests did not start");

    let late = late_client(&server);
    graceful_shutdown(server, mode.to_owned()).await;
    pending.assert_all_dropped(mode).await;
    assert_refused(late, mode).await;

    for request in requests {
        request.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_drops_spawned_streams_on_forced_close() {
    let (mode, limit) = MODES[0];
    assert_forced_close_drops_streams(mode, limit).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_drops_local_streams_on_forced_close() {
    let (mode, limit) = MODES[1];
    assert_forced_close_drops_streams(mode, limit).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_drops_limited_local_streams_on_forced_close() {
    let (mode, limit) = MODES[2];
    assert_forced_close_drops_streams(mode, limit).await;
}
