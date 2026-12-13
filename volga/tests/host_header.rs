#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "http1"))]

//! RFC 9112 Section 3.2: an HTTP/1.1 request without `Host`, a request with more than one
//! `Host` and one with an invalid `Host` are answered `400` (#318). Every client library adds
//! the header, so the requests are written by hand.

use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use volga::ok;
use volga::test::TestServer;

async fn server() -> TestServer {
    TestServer::spawn(|app| {
        app.map_get("/ping", || async { ok!("pong") });
    })
    .await
}

/// Sends `request` on a new connection and returns the response, read until the server
/// closes the connection
async fn send(server: &TestServer, request: &[u8]) -> String {
    let addr = server
        .url("")
        .split_once("://")
        .map(|(_, addr)| addr.to_owned())
        .unwrap();
    let mut tcp = TcpStream::connect(addr).await.unwrap();
    tcp.write_all(request).await.unwrap();

    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), tcp.read_to_end(&mut response))
        .await
        .expect("the server did not close the connection")
        .unwrap();
    String::from_utf8_lossy(&response).into_owned()
}

fn assert_status(response: &str, status: &str) {
    let line = response.lines().next().unwrap_or_default();
    assert!(
        line.starts_with("HTTP/1.") && line[9..].starts_with(status),
        "expected {status}, got: {response}"
    );
}

#[tokio::test]
async fn it_serves_a_request_with_one_host() {
    let server = server().await;

    let response = send(
        &server,
        b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;

    assert_status(&response, "200");
    assert!(response.ends_with("pong"), "{response}");

    server.shutdown().await;
}

#[tokio::test]
async fn it_answers_400_to_http11_without_host() {
    let server = server().await;

    let response = send(&server, b"GET /ping HTTP/1.1\r\nConnection: close\r\n\r\n").await;

    assert_status(&response, "400");
    assert!(response.ends_with("Missing Host header."), "{response}");

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_http10_without_host() {
    let server = server().await;

    let response = send(&server, b"GET /ping HTTP/1.0\r\n\r\n").await;

    assert_status(&response, "200");

    server.shutdown().await;
}

#[tokio::test]
async fn it_answers_400_to_two_host_headers() {
    let server = server().await;

    for request in [
        &b"GET /ping HTTP/1.1\r\nHost: localhost\r\nHost: example.com\r\nConnection: close\r\n\r\n"[..],
        b"GET /ping HTTP/1.0\r\nHost: localhost\r\nHost: localhost\r\n\r\n",
        b"GET http://localhost/ping HTTP/1.1\r\nHost: localhost\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    ] {
        let response = send(&server, request).await;

        assert_status(&response, "400");
        assert!(response.ends_with("Multiple Host headers."), "{response}");
    }

    server.shutdown().await;
}

#[tokio::test]
async fn it_answers_400_to_an_empty_or_invalid_host() {
    let server = server().await;

    for host in [&b""[..], b"user@localhost", b"local host", b"local/host"] {
        let request = [
            &b"GET /ping HTTP/1.1\r\nHost: "[..],
            host,
            b"\r\nConnection: close\r\n\r\n",
        ]
        .concat();
        let response = send(&server, &request).await;

        assert_status(&response, "400");
        assert!(response.ends_with("Invalid Host header."), "{response}");
    }

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_an_absolute_target_whatever_its_host_value() {
    let server = server().await;

    let response = send(
        &server,
        b"GET http://localhost/ping HTTP/1.1\r\nHost: \r\nConnection: close\r\n\r\n",
    )
    .await;

    assert_status(&response, "200");

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_any_host_with_validation_turned_off() {
    let server = TestServer::builder()
        .configure(|app| app.without_host_validation())
        .setup(|app| {
            app.map_get("/ping", || async { ok!("pong") });
        })
        .build()
        .await;

    for request in [
        &b"GET /ping HTTP/1.1\r\nConnection: close\r\n\r\n"[..],
        b"GET /ping HTTP/1.1\r\nHost: localhost\r\nHost: example.com\r\nConnection: close\r\n\r\n",
        b"GET /ping HTTP/1.1\r\nHost: user@localhost\r\nConnection: close\r\n\r\n",
    ] {
        let response = send(&server, request).await;

        assert_status(&response, "200");
    }

    server.shutdown().await;
}
