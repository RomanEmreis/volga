#![allow(missing_docs)]
#![cfg(feature = "test")]

//! `TestServer::shutdown` stops the server at once, leaving the connections already open to
//! run on; `TestServer::graceful_shutdown` goes through the app's own graceful shutdown and
//! returns once `run` has returned, with what it returned.

use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::{Duration, Instant};
use tokio::{
    sync::Notify,
    time::{sleep, timeout},
};
use volga::{ShutdownHandle, ok, test::TestServer};

/// How long anything here is waited for before the test fails rather than hangs
const WAIT: Duration = Duration::from_secs(10);

/// How long `/slow` takes to answer once the shutdown has started
const SLOW: Duration = Duration::from_millis(300);

/// What the handlers of `server` report
#[derive(Default)]
struct Flags {
    started: AtomicUsize,
    finished: AtomicBool,
    dropped: AtomicBool,
    /// Lets `/held` answer
    release: Notify,
}

impl Flags {
    async fn wait_started(&self) {
        let started = async {
            while self.started.load(Ordering::SeqCst) == 0 {
                sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(WAIT, started)
            .await
            .expect("the handler did not start");
    }

    async fn wait_dropped(&self) {
        let dropped = async {
            while !self.dropped.load(Ordering::SeqCst) {
                sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(WAIT, dropped)
            .await
            .expect("the handler was not dropped");
    }
}

struct DropFlag(Arc<Flags>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.dropped.store(true, Ordering::SeqCst);
    }
}

/// A server whose `/slow` handler answers `SLOW` after the shutdown starts, whose `/held` handler
/// answers when the test releases it, and whose `/pending` handler never does. Each is in flight
/// from its start until then, however late the test resumes
async fn server(flags: Arc<Flags>, shutdown_timeout: Duration) -> TestServer {
    TestServer::builder()
        .configure(move |app| app.with_shutdown_timeout(shutdown_timeout))
        .setup(move |app| {
            let slow = flags.clone();
            app.map_get("/slow", move |shutdown: ShutdownHandle| {
                let flags = slow.clone();
                async move {
                    flags.started.fetch_add(1, Ordering::SeqCst);
                    shutdown.cancelled().await;
                    sleep(SLOW).await;
                    flags.finished.store(true, Ordering::SeqCst);
                    ok!("done")
                }
            });
            let held = flags.clone();
            app.map_get("/held", move || {
                let flags = held.clone();
                async move {
                    flags.started.fetch_add(1, Ordering::SeqCst);
                    flags.release.notified().await;
                    ok!("done")
                }
            });
            app.map_get("/pending", move || {
                let flags = flags.clone();
                async move {
                    flags.started.fetch_add(1, Ordering::SeqCst);
                    let _guard = DropFlag(flags);
                    std::future::pending::<()>().await;
                    ok!()
                }
            });
        })
        .build()
        .await
}

#[tokio::test]
async fn it_lets_a_request_in_flight_finish_on_graceful_shutdown() {
    let flags = Arc::new(Flags::default());
    let server = server(flags.clone(), Duration::from_secs(5)).await;
    let url = server.url("/slow");
    let request = tokio::spawn(server.client().get(&url).send());
    // A client with no connection yet: its request needs a new one
    let late = server.client();
    flags.wait_started().await;

    timeout(WAIT, server.graceful_shutdown())
        .await
        .expect("the graceful shutdown did not finish")
        .expect("run returned an error");
    assert!(
        flags.finished.load(Ordering::SeqCst),
        "graceful_shutdown returned before the request in flight was answered"
    );

    let response = request
        .await
        .unwrap()
        .expect("the request in flight failed");
    assert!(response.status().is_success());
    assert_eq!(response.text().await.unwrap(), "done");

    assert!(
        late.get(&url).send().await.is_err(),
        "the server accepted a connection after its shutdown"
    );
}

#[tokio::test]
async fn it_closes_what_outlasts_the_shutdown_timeout_on_graceful_shutdown() {
    let flags = Arc::new(Flags::default());
    let shutdown_timeout = Duration::from_millis(200);
    let server = server(flags.clone(), shutdown_timeout).await;
    let request = tokio::spawn(server.client().get(server.url("/pending")).send());
    flags.wait_started().await;

    let started = Instant::now();
    timeout(WAIT, server.graceful_shutdown())
        .await
        .expect("the graceful shutdown did not finish")
        .expect("run returned an error");
    assert!(
        started.elapsed() >= shutdown_timeout,
        "graceful_shutdown returned before the shutdown timeout ran out: {:?}",
        started.elapsed()
    );

    // Closing the connection drops the request's handler
    flags.wait_dropped().await;
    request.abort();
}

/// By the time `graceful_shutdown` returns, `run` has, and the app's registrations are gone
#[cfg(feature = "di")]
#[tokio::test]
async fn it_drops_the_singletons_by_the_time_graceful_shutdown_returns() {
    use volga::di::Dc;

    struct Flush(Arc<AtomicBool>);

    impl Drop for Flush {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let dropped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&dropped);
    let server = TestServer::spawn(move |app| {
        app.add_singleton(Flush(flag));
        app.map_get("/", |_: Dc<Flush>| async { "ok" });
    })
    .await;

    let response = server.client().get(server.url("/")).send().await.unwrap();
    assert_eq!(response.text().await.unwrap(), "ok");

    timeout(WAIT, server.graceful_shutdown())
        .await
        .expect("the graceful shutdown did not finish")
        .expect("run returned an error");
    assert!(dropped.load(Ordering::SeqCst));
}

#[cfg(feature = "di")]
#[tokio::test]
async fn it_returns_the_error_run_failed_with() {
    use volga::di::Dc;

    struct Unregistered;

    let server = TestServer::spawn(|app| {
        app.map_get("/", |_: Dc<Unregistered>| async { "ok" });
    })
    .await;

    let err = timeout(WAIT, server.graceful_shutdown())
        .await
        .expect("the graceful shutdown did not finish")
        .expect_err("an app with an unregistered dependency started");
    assert!(err.to_string().contains("is not registered"), "{err}");
}

/// A shutdown signal the test gives the app keeps working, and is the one that is triggered
#[tokio::test]
async fn it_triggers_the_shutdown_signal_of_the_app() {
    let handle = ShutdownHandle::new();
    let server = TestServer::builder()
        .configure({
            let handle = handle.clone();
            move |app| app.with_shutdown_signal(handle)
        })
        .build()
        .await;

    timeout(WAIT, server.graceful_shutdown())
        .await
        .expect("the graceful shutdown did not finish")
        .expect("run returned an error");
    assert!(handle.is_shutdown_requested());
}

#[tokio::test]
async fn it_returns_once_the_app_has_shut_down_by_itself() {
    let handle = ShutdownHandle::new();
    let server = TestServer::builder()
        .configure({
            let handle = handle.clone();
            move |app| app.with_shutdown_signal(handle)
        })
        .build()
        .await;

    let response = server.client().get(server.url("/")).send().await.unwrap();
    assert_eq!(response.status(), 404);
    handle.shutdown();

    timeout(WAIT, server.graceful_shutdown())
        .await
        .expect("the graceful shutdown did not finish")
        .expect("run returned an error");
}

/// `shutdown` does not wait for a request in flight, which goes on and is answered
#[tokio::test]
async fn it_stops_at_once_on_shutdown() {
    let flags = Arc::new(Flags::default());
    let server = server(flags.clone(), Duration::from_secs(5)).await;
    let request = tokio::spawn(server.client().get(server.url("/held")).send());
    flags.wait_started().await;

    // Less than the 5 seconds after which `shutdown` stops waiting for the server's task, which
    // is how long it would take if it waited for the request
    timeout(Duration::from_secs(4), server.shutdown())
        .await
        .expect("shutdown waited for the request in flight");
    flags.release.notify_one();

    let response = request
        .await
        .unwrap()
        .expect("the request in flight failed");
    assert_eq!(response.text().await.unwrap(), "done");
}
