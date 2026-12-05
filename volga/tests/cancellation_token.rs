#![allow(missing_docs)]
#![cfg(feature = "test")]

//! A request's `CancellationToken` is cancelled when the client gives up on the request before
//! it is answered, which drops the future answering it. Over HTTP/2 that is the only sign of a
//! client going away: a client resetting one stream, or closing its connection cleanly, ends no
//! connection with an error. An answered request leaves the token to its connection, so work a
//! handler hands off with it keeps running.

use futures_util::stream;
use std::time::Duration;
use tokio::sync::mpsc;
use volga::{CancellationToken, error::Error, ok, stream, test::TestServer};

/// How long a token has to be cancelled, or a handler to start
const WAIT: Duration = Duration::from_secs(5);

/// How long a token that should stay as it is is watched
const SETTLE: Duration = Duration::from_millis(200);

/// The protocol a test talks to the server in
#[derive(Debug, Clone, Copy)]
enum Protocol {
    #[cfg(feature = "http1")]
    Http1,
    #[cfg(feature = "http2")]
    Http2,
}

impl Protocol {
    fn client(self, server: &TestServer) -> reqwest::Client {
        let builder = server.client_builder();
        let builder = match self {
            #[cfg(feature = "http1")]
            Self::Http1 => builder.http1_only(),
            #[cfg(feature = "http2")]
            Self::Http2 => builder.http2_prior_knowledge(),
        };
        builder.build().unwrap()
    }
}

/// A server whose `/pending` handler sends its token and never answers, whose `/sized` handler
/// sends its token and answers with a stream under a `Content-Length`, and whose `/done`
/// handler sends its token and answers at once
async fn server() -> (TestServer, mpsc::UnboundedReceiver<CancellationToken>) {
    let (tx, rx) = mpsc::unbounded_channel::<CancellationToken>();

    let server = TestServer::builder()
        .configure(|app| app.with_shutdown_timeout(Duration::from_millis(100)))
        .setup(move |app| {
            let pending = tx.clone();
            app.map_get("/pending", move |token: CancellationToken| {
                let tx = pending.clone();
                async move {
                    tx.send(token).ok();
                    std::future::pending::<()>().await;
                    ok!()
                }
            });

            let sized = tx.clone();
            app.map_get("/sized", move |token: CancellationToken| {
                let tx = sized.clone();
                async move {
                    tx.send(token).ok();
                    // A stream knows no length of its own, so the header alone says when the
                    // body is complete: HTTP/1 stops there without polling it to its end
                    let body = stream::once(async { Ok::<_, Error>("hello") });
                    stream!(body; [("content-length", "5")])
                }
            });

            let done = tx;
            app.map_get("/done", move |token: CancellationToken| {
                let tx = done.clone();
                async move {
                    tx.send(token).ok();
                    ok!("done")
                }
            });
        })
        .build()
        .await;

    (server, rx)
}

async fn next_token(rx: &mut mpsc::UnboundedReceiver<CancellationToken>) -> CancellationToken {
    tokio::time::timeout(WAIT, rx.recv())
        .await
        .expect("the handler did not start")
        .expect("the server is gone")
}

async fn assert_cancelled(token: &CancellationToken, what: &str) {
    tokio::time::timeout(WAIT, token.cancelled())
        .await
        .unwrap_or_else(|_| panic!("the token was not cancelled after {what}"));
}

/// The client gives up on a request whose handler is still running
async fn assert_abandoned_request_cancels(protocol: Protocol) {
    let (server, mut rx) = server().await;
    let client = protocol.client(&server);

    let request = tokio::spawn(client.get(server.url("/pending")).send());
    let token = next_token(&mut rx).await;
    assert!(!token.is_cancelled());

    request.abort();
    assert_cancelled(&token, &format!("an abandoned request over {protocol:?}")).await;

    drop(client);
    server.shutdown().await;
}

/// A response sent in full leaves the token alone while the connection stays open
async fn assert_answered_request_keeps_the_token(protocol: Protocol) {
    let (server, mut rx) = server().await;
    let client = protocol.client(&server);

    let response = client.get(server.url("/done")).send().await.unwrap();
    assert_eq!(response.text().await.unwrap(), "done");
    let token = next_token(&mut rx).await;

    // The next request reuses the connection, so the first one's is still open
    let response = client.get(server.url("/done")).send().await.unwrap();
    assert_eq!(response.text().await.unwrap(), "done");
    let next = next_token(&mut rx).await;

    tokio::time::sleep(SETTLE).await;
    assert!(
        !token.is_cancelled(),
        "an answered request cancelled its token"
    );
    assert!(
        !next.is_cancelled(),
        "an answered request cancelled its token"
    );

    drop(client);
    server.shutdown().await;
}

/// A stream sent in full, as long as its `Content-Length` says, leaves the token alone, though
/// the connection drops it without polling it to its end
async fn assert_sized_stream_keeps_the_token(protocol: Protocol) {
    let (server, mut rx) = server().await;
    let client = protocol.client(&server);

    let response = client.get(server.url("/sized")).send().await.unwrap();
    assert_eq!(response.text().await.unwrap(), "hello");
    let token = next_token(&mut rx).await;

    // The next request reuses the connection, so the first one's is still open
    let response = client.get(server.url("/done")).send().await.unwrap();
    assert_eq!(response.text().await.unwrap(), "done");
    next_token(&mut rx).await;

    tokio::time::sleep(SETTLE).await;
    assert!(
        !token.is_cancelled(),
        "a stream sent in full cancelled its token over {protocol:?}"
    );

    drop(client);
    server.shutdown().await;
}

#[cfg(feature = "http1")]
#[tokio::test]
async fn it_keeps_the_token_of_a_sized_stream_over_http1() {
    assert_sized_stream_keeps_the_token(Protocol::Http1).await;
}

#[cfg(feature = "http2")]
#[tokio::test]
async fn it_keeps_the_token_of_a_sized_stream_over_http2() {
    assert_sized_stream_keeps_the_token(Protocol::Http2).await;
}

#[cfg(feature = "http1")]
#[tokio::test]
async fn it_cancels_the_token_of_an_abandoned_request_over_http1() {
    assert_abandoned_request_cancels(Protocol::Http1).await;
}

#[cfg(feature = "http1")]
#[tokio::test]
async fn it_keeps_the_token_of_an_answered_request_over_http1() {
    assert_answered_request_keeps_the_token(Protocol::Http1).await;
}

#[cfg(feature = "http2")]
#[tokio::test]
async fn it_cancels_the_token_of_a_reset_stream_over_http2() {
    assert_abandoned_request_cancels(Protocol::Http2).await;
}

#[cfg(feature = "http2")]
#[tokio::test]
async fn it_keeps_the_token_of_an_answered_request_over_http2() {
    assert_answered_request_keeps_the_token(Protocol::Http2).await;
}

/// A stream reset cancels the token of that request alone, not of the others on its
/// connection
#[cfg(feature = "http2")]
#[tokio::test]
async fn it_leaves_the_other_streams_of_the_connection_alone_over_http2() {
    let (server, mut rx) = server().await;
    let client = Protocol::Http2.client(&server);

    let reset = tokio::spawn(client.get(server.url("/pending")).send());
    let reset_token = next_token(&mut rx).await;
    let kept = tokio::spawn(client.get(server.url("/pending")).send());
    let kept_token = next_token(&mut rx).await;

    reset.abort();
    assert_cancelled(&reset_token, "a reset stream over Http2").await;

    tokio::time::sleep(SETTLE).await;
    assert!(
        !kept_token.is_cancelled(),
        "a stream reset cancelled another request on its connection"
    );

    kept.abort();
    drop(client);
    server.shutdown().await;
}
