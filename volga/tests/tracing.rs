#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "tracing"))]

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::Notify;
use tracing_subscriber::util::SubscriberInitExt;
use volga::test::TestServer;

#[tokio::test]
async fn it_adds_request_id() {
    let server = TestServer::builder()
        .configure(|app| {
            tracing_subscriber::registry().init();
            app.with_tracing(|tracing| tracing.with_header())
        })
        .setup(|app| {
            app.map_get("/test", async || "Pass!");
        })
        .build()
        .await;

    let response = server
        .client()
        .get(server.url("/test"))
        .send()
        .await
        .unwrap();

    assert!(response.status().is_success());
    assert!(response.headers().get("request-id").is_some());
    assert_eq!(response.text().await.unwrap(), "Pass!");

    server.shutdown().await;
}

/// A request is inside its span while it is polled, and only then: while it waits, its worker
/// runs other tasks, which must not find themselves inside it
#[tokio::test(flavor = "current_thread")]
async fn it_leaves_the_request_span_while_the_request_waits() {
    // On a current-thread runtime the server, the client and this test share one thread, and
    // the subscriber set for it here. Not `SubscriberInitExt::set_default`, which also installs
    // the global `log` logger and so fails the `init` of the test next to this one
    let _subscriber = tracing::subscriber::set_default(tracing_subscriber::registry());

    let in_span = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let server = TestServer::builder()
        .configure(|app| app.with_tracing(|tracing| tracing))
        .setup({
            let (in_span, entered, release) = (in_span.clone(), entered.clone(), release.clone());
            move |app| {
                app.map_get("/wait", move || {
                    let (in_span, entered, release) =
                        (in_span.clone(), entered.clone(), release.clone());
                    async move {
                        let span = tracing::Span::current();
                        in_span.store(
                            span.metadata().map(|meta| meta.name()) == Some("request"),
                            Ordering::Relaxed,
                        );
                        entered.notify_one();
                        release.notified().await;
                        "Done"
                    }
                });
            }
        })
        .build()
        .await;

    let client = server.client();
    let url = server.url("/wait");
    let request =
        tokio::spawn(async move { client.get(url).send().await.unwrap().text().await.unwrap() });

    // The handler has run up to its `.await`, and the request waits
    entered.notified().await;
    assert!(
        in_span.load(Ordering::Relaxed),
        "the handler ran outside the request span"
    );
    assert!(
        tracing::Span::current().is_none(),
        "the request span is still entered while the request waits: {:?}",
        tracing::Span::current().metadata().map(|meta| meta.name())
    );

    release.notify_one();
    assert_eq!(request.await.unwrap(), "Done");

    server.shutdown().await;
}
