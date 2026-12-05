#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "tracing"))]

//! The slow poll warning names a request that held a runtime worker, and only such a request.
//!
//! This suite has a file of its own because it captures the global tracing subscriber: a
//! server started by a neighbouring test would write into the same capture.

use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use volga::{blocking, ok, test::TestServer};

/// A tracing writer that keeps what was written
#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Capture {
    fn text(&self) -> String {
        let logged = self.0.lock().expect("the capture lock is poisoned");
        String::from_utf8_lossy(&logged).into_owned()
    }
}

impl io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .expect("the capture lock is poisoned")
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Self;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn it_warns_of_a_handler_that_holds_the_worker() {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(capture.clone())
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .finish();
    tracing::subscriber::set_global_default(subscriber).expect("the subscriber is set once");

    let server = TestServer::builder()
        .configure(|app| {
            // Far over what a poll that does not block takes, even on a loaded CI runner,
            // and under the sleeps below, which last at least as long as asked
            app.with_tracing(|tracing| tracing.with_slow_poll_warning(Duration::from_millis(250)))
        })
        .setup(|app| {
            // Blocks the worker that polls the request
            app.map_get("/inline/{id}", |id: u32| {
                std::thread::sleep(Duration::from_millis(400));
                ok!(id)
            });
            // Blocks a thread of the blocking pool, while the worker awaits it
            app.map_get(
                "/offloaded",
                blocking(|| {
                    std::thread::sleep(Duration::from_millis(400));
                    ok!()
                }),
            );
            app.map_get("/fast", || ok!());
        })
        .build()
        .await;

    let client = server.client();
    for path in ["/inline/42?token=secret", "/offloaded", "/fast"] {
        let response = client.get(server.url(path)).send().await.unwrap();
        assert!(
            response.status().is_success(),
            "{path}: {}",
            response.status()
        );
    }

    server.shutdown().await;

    let logged = capture.text();
    assert_eq!(logged.matches("WARN").count(), 1, "{logged}");
    assert!(logged.contains("method=GET"), "{logged}");
    assert!(logged.contains("/inline/42"), "{logged}");
    assert!(
        !logged.contains("secret"),
        "the query string was logged: {logged}"
    );
}
