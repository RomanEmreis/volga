#![allow(missing_docs)]
#![cfg(all(unix, feature = "test", feature = "http1"))]

//! A server goes on accepting connections after an error to accept one.
//!
//! Running out of file descriptors is the error that is easy to cause, and it takes a process of
//! its own: a test here starts itself again under `ulimit -n`, and does its work there.

use std::{fs::File, process::Command, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpSocket, TcpStream},
};
use volga::{ok, test::TestServer};

/// Set in the process that has few file descriptors
const LIMITED: &str = "VOLGA_TEST_LIMITED_DESCRIPTORS";

/// Runs the test called `name` in a process that can open 64 files, and returns `false` there
fn runs_limited(name: &str) -> bool {
    if std::env::var_os(LIMITED).is_some() {
        return false;
    }

    let output = Command::new("sh")
        .args(["-c", "ulimit -n 64 && exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .args([name, "--exact", "--nocapture"])
        .env(LIMITED, "1")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    true
}

/// Has the server on `port` fail to accept a connection, for want of a descriptor, and returns
/// how it answers the next one, once there are descriptors again
async fn response_after_running_out(port: u16) -> String {
    let addr = ([127, 0, 0, 1], port).into();

    // The client's descriptor is taken first, so the one missing is the server's
    let socket = TcpSocket::new_v4().unwrap();
    let mut files = Vec::new();
    while let Ok(file) = File::open("/dev/null") {
        files.push(file);
    }
    // What becomes of this connection is up to the system: Linux keeps it in the queue, and
    // macOS resets it
    let refused = socket.connect(addr).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    drop(files);
    drop(refused);

    let mut client = TcpStream::connect(addr).await.unwrap();
    client
        .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();

    let mut response = String::new();
    tokio::time::timeout(Duration::from_secs(5), client.read_to_string(&mut response))
        .await
        .expect("the server has stopped accepting connections")
        .unwrap();
    response
}

#[tokio::test]
async fn it_accepts_connections_after_running_out_of_descriptors() {
    if runs_limited("it_accepts_connections_after_running_out_of_descriptors") {
        return;
    }

    let server = TestServer::spawn(|app| {
        app.map_get("/ping", || async { ok!("pong") });
    })
    .await;

    let response = response_after_running_out(server.port).await;

    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    server.shutdown().await;
}

#[tokio::test]
#[cfg(feature = "tls")]
async fn it_redirects_to_https_after_running_out_of_descriptors() {
    use volga::tls::TlsConfig;

    if runs_limited("it_redirects_to_https_after_running_out_of_descriptors") {
        return;
    }

    let http_port = TestServer::get_free_port();
    let server = TestServer::builder()
        .configure(move |app| {
            app.set_tls(TlsConfig::from_pem_files(
                "tests/tls/server.pem",
                "tests/tls/server.key",
            ))
            .with_tls(|tls| tls.with_https_redirection().with_http_port(http_port))
        })
        .build()
        .await;

    // The redirection listener binds in a task of its own, after the server's port is taken
    while TcpStream::connect(("127.0.0.1", http_port)).await.is_err() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let response = response_after_running_out(http_port).await;

    assert!(response.starts_with("HTTP/1.1 30"), "{response}");
    server.shutdown().await;
}
