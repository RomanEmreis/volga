#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "http2"))]

//! The streams of an HTTP/2 connection run in the connection's own task, up to the limit set
//! with `Http2Limits::with_max_local_streams`, and in tasks of their own past it. A handler of
//! these tests answers with the id of the task it runs in, and waits on a barrier until all the
//! requests of a batch are in flight, so a batch shows how many of them shared a task.

use futures_util::future::join_all;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Barrier, mpsc};
use tokio::time::timeout;
use volga::{CancellationToken, Limit, ok, test::TestServer};

/// How many requests a batch sends at once over the connection
const BATCH: usize = 6;

/// How long a request, a token or a message is waited for
const WAIT: Duration = Duration::from_secs(5);

/// A server whose `/batch` handler waits until `BATCH` requests are in flight and answers with
/// the id of its task, whose `/id` handler answers with it at once, and whose `/panic` handler
/// panics
async fn server(local_streams: Limit<usize>) -> TestServer {
    server_with(local_streams, |app| app).await
}

/// [`server`], with `configure` applied to the app as well
async fn server_with(
    local_streams: Limit<usize>,
    configure: impl FnOnce(volga::App) -> volga::App + Send + 'static,
) -> TestServer {
    let barrier = Arc::new(Barrier::new(BATCH));

    TestServer::builder()
        .configure(move |app| {
            configure(app).with_http2_limits(|limits| limits.with_max_local_streams(local_streams))
        })
        .setup(move |app| {
            app.map_get("/batch", move || {
                let barrier = barrier.clone();
                async move {
                    barrier.wait().await;
                    ok!(tokio::task::id().to_string())
                }
            });
            app.map_get("/id", || async { ok!(tokio::task::id().to_string()) });
            app.map_get("/panic", || async {
                if true {
                    panic!("the handler panicked");
                }
                ok!()
            });
        })
        .build()
        .await
}

/// A client that talks HTTP/2 to `server` over one connection, opened before it is returned
async fn client(server: &TestServer) -> reqwest::Client {
    let client = server
        .client_builder()
        .http2_prior_knowledge()
        .build()
        .unwrap();
    let res = client.get(server.url("/id")).send().await.unwrap();
    assert!(res.status().is_success());
    client
}

async fn task_of(client: &reqwest::Client, server: &TestServer) -> String {
    let res = client.get(server.url("/id")).send().await.unwrap();
    assert!(res.status().is_success());
    res.text().await.unwrap()
}

/// Sends `BATCH` requests at once and returns how many of them ran in each task, largest first
async fn batch(client: &reqwest::Client, server: &TestServer) -> Vec<usize> {
    let requests = (0..BATCH).map(|_| async {
        let res = client.get(server.url("/batch")).send().await.unwrap();
        assert!(res.status().is_success());
        res.text().await.unwrap()
    });

    let mut tasks = HashMap::<String, usize>::new();
    for task in join_all(requests).await {
        *tasks.entry(task).or_default() += 1;
    }
    let mut counts: Vec<usize> = tasks.into_values().collect();
    counts.sort_unstable_by(|a, b| b.cmp(a));
    counts
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_spawns_every_stream_by_default() {
    let server = server(Limit::Default).await;
    let client = client(&server).await;

    assert_eq!(batch(&client, &server).await, vec![1; BATCH]);

    drop(client);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_runs_every_stream_in_the_connection_task_when_unlimited() {
    let server = server(Limit::Unlimited).await;
    let client = client(&server).await;

    assert_eq!(batch(&client, &server).await, vec![BATCH]);

    drop(client);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_spawns_the_streams_over_the_limit() {
    let server = server(Limit::Limited(2)).await;
    let client = client(&server).await;

    assert_eq!(batch(&client, &server).await, vec![2, 1, 1, 1, 1]);

    drop(client);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_answers_many_streams_of_one_connection() {
    let server = server(Limit::Unlimited).await;
    let client = client(&server).await;

    let requests = (0..500).map(|_| task_of(&client, &server));
    let tasks = join_all(requests).await;
    assert!(tasks.iter().all(|task| *task == tasks[0]));

    drop(client);
    server.shutdown().await;
}

async fn assert_panic_ends_its_stream_alone(local_streams: Limit<usize>) {
    let server = server(local_streams).await;
    let client = client(&server).await;
    let before = task_of(&client, &server).await;

    let panicked = client.get(server.url("/panic")).send().await;
    assert!(
        panicked.is_err() || panicked.unwrap().status().is_server_error(),
        "a panicking handler answered"
    );

    let after = join_all((0..BATCH).map(|_| task_of(&client, &server))).await;
    if local_streams == Limit::Unlimited {
        // The connection's task answers both before and after: it survived the panic
        assert!(after.iter().all(|task| *task == before));
    }

    drop(client);
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_ends_a_panicking_local_stream_alone() {
    assert_panic_ends_its_stream_alone(Limit::Unlimited).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_ends_a_panicking_spawned_stream_alone() {
    assert_panic_ends_its_stream_alone(Limit::Default).await;
}

/// A client resetting a stream kept in the connection's task cancels the token of that request,
/// and of no other on the connection
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_cancels_the_token_of_a_reset_local_stream() {
    let (tx, mut rx) = mpsc::unbounded_channel::<CancellationToken>();
    let server = TestServer::builder()
        .configure(|app| {
            app.with_http2_limits(|limits| limits.with_max_local_streams(Limit::Unlimited))
        })
        .setup(move |app| {
            app.map_get("/id", || async { ok!(tokio::task::id().to_string()) });
            app.map_get("/pending", move |token: CancellationToken| {
                let tx = tx.clone();
                async move {
                    tx.send(token).ok();
                    std::future::pending::<()>().await;
                    ok!()
                }
            });
        })
        .build()
        .await;
    let client = client(&server).await;

    let reset = tokio::spawn(client.get(server.url("/pending")).send());
    let reset_token = timeout(WAIT, rx.recv()).await.unwrap().unwrap();
    let kept = tokio::spawn(client.get(server.url("/pending")).send());
    let kept_token = timeout(WAIT, rx.recv()).await.unwrap().unwrap();

    reset.abort();
    timeout(WAIT, reset_token.cancelled())
        .await
        .expect("a reset local stream left its token as it was");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!kept_token.is_cancelled());

    kept.abort();
    drop(client);
    server.shutdown().await;
}

/// The send half of a WebSocket over HTTP/2 is handed to the executor by the stream: it stays
/// in the connection's task too, or is spawned past the limit
#[cfg(feature = "ws")]
async fn assert_websocket_echoes(local_streams: Limit<usize>) {
    let server = TestServer::builder()
        .configure(move |app| {
            app.with_http2_limits(|limits| limits.with_max_local_streams(local_streams))
        })
        .setup(|app| {
            app.map_msg("/ws", |msg: String| async { msg });
        })
        .build()
        .await;

    let mut ws = server.ws("/ws").await;
    for i in 0..32 {
        let text = format!("message {i}");
        ws.send_text(&text).await;
        assert_eq!(timeout(WAIT, ws.recv_text()).await.unwrap(), text);
    }
    ws.close().await;
    server.shutdown().await;
}

#[cfg(feature = "ws")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_serves_a_websocket_over_a_local_stream() {
    assert_websocket_echoes(Limit::Unlimited).await;
}

#[cfg(feature = "ws")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_serves_a_websocket_past_the_local_streams() {
    assert_websocket_echoes(Limit::Limited(1)).await;
}

/// With local streams on, an HTTP/1 connection is told apart by its first bytes and served as
/// before, next to HTTP/2 connections that keep their streams, with a header read timeout or
/// without one
#[cfg(feature = "http1")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_serves_http1_next_to_local_streams() {
    for header_read_timeout in [Limit::Default, Limit::Unlimited] {
        let server = server_with(Limit::Unlimited, move |app| {
            app.with_header_read_timeout(header_read_timeout)
        })
        .await;

        let http1 = reqwest::Client::builder().http1_only().build().unwrap();
        for _ in 0..3 {
            let res = http1.get(server.url("/id")).send().await.unwrap();
            assert_eq!(res.version(), reqwest::Version::HTTP_11);
            assert!(res.status().is_success());
        }

        let http2 = client(&server).await;
        assert_eq!(batch(&http2, &server).await, vec![BATCH]);

        drop((http1, http2));
        server.shutdown().await;
    }
}
