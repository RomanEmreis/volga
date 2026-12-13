#![allow(missing_docs)]
#![cfg(feature = "test")]

use tokio::fs::File;
use volga::file;
use volga::test::{TempFile, TestServer};

#[tokio::test]
async fn it_writes_file_response() {
    let temp_file = TempFile::new("Hello, this is some file content!").await;
    let file_path = temp_file.path.clone();

    let server = TestServer::spawn(|app| {
        app.map_get("/download", move || {
            let path = file_path.clone();
            async move {
                let file = File::open(&path).await?;
                file!("test_file.txt", file)
            }
        });
    })
    .await;

    let response = server
        .client()
        .get(server.url("/download"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();

    let content = String::from_utf8_lossy(&response);

    assert_eq!(content, "Hello, this is some file content!");
    assert_eq!(content.len(), 33);

    server.shutdown().await;
}

const CONTENTS: &str = "0123456789abcdefghijklmnopqrstuvwxyz";

/// A server answering `/download` with `CONTENTS` through the ranged form of `file!`, under
/// the `ETag` given, `/sync` through the same form from a synchronous handler, and `/plain`
/// through the plain form.
async fn ranged_server(etag: Option<&'static str>) -> (TempFile, TestServer) {
    use volga::{RangeRequest, headers::ETAG};

    let temp_file = TempFile::new(CONTENTS).await;
    let ranged_path = temp_file.path.clone();
    let plain_path = temp_file.path.clone();
    let sync_path = temp_file.path.clone();

    let server = TestServer::spawn(move |app| {
        app.map_get("/download", move |range: RangeRequest| {
            let path = ranged_path.clone();
            async move {
                let file = File::open(&path).await?;
                match etag {
                    Some(etag) => file!("data.txt", file, range; [(ETAG, etag)]),
                    None => file!("data.txt", file, range),
                }
            }
        });
        app.map_get("/sync", move |range: RangeRequest| {
            let file = std::fs::File::open(&sync_path)?;
            file!("data.txt", File::from_std(file), range)
        });
        app.map_get("/plain", move || {
            let path = plain_path.clone();
            async move {
                let file = File::open(&path).await?;
                file!("data.txt", file)
            }
        });
    })
    .await;

    (temp_file, server)
}

async fn get(server: &TestServer, path: &str, headers: &[(&str, &str)]) -> reqwest::Response {
    let mut request = server.client().get(server.url(path));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    request.send().await.unwrap()
}

fn header<'a>(response: &'a reqwest::Response, name: &str) -> Option<&'a str> {
    response
        .headers()
        .get(name)
        .map(|value| value.to_str().unwrap())
}

#[tokio::test]
async fn it_serves_a_range_of_a_file_response() {
    let (_file, server) = ranged_server(None).await;

    let response = get(&server, "/download", &[("range", "bytes=10-15")]).await;

    assert_eq!(response.status(), 206);
    assert_eq!(header(&response, "content-range"), Some("bytes 10-15/36"));
    assert_eq!(header(&response, "content-length"), Some("6"));
    assert_eq!(header(&response, "accept-ranges"), Some("bytes"));
    assert_eq!(header(&response, "content-type"), Some("text/plain"));
    assert_eq!(
        header(&response, "content-disposition"),
        Some("attachment; filename=\"data.txt\"")
    );
    assert_eq!(response.text().await.unwrap(), "abcdef");

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_the_whole_file_response_without_a_range() {
    let (_file, server) = ranged_server(None).await;

    let response = get(&server, "/download", &[]).await;

    assert_eq!(response.status(), 200);
    assert_eq!(header(&response, "accept-ranges"), Some("bytes"));
    assert_eq!(header(&response, "content-length"), Some("36"));
    assert_eq!(response.text().await.unwrap(), CONTENTS);

    // A `HEAD` is answered with the headers of the whole file, range or not
    let head = server
        .client()
        .head(server.url("/download"))
        .header("range", "bytes=0-3")
        .send()
        .await
        .unwrap();

    assert_eq!(head.status(), 200);
    assert!(header(&head, "content-range").is_none());

    server.shutdown().await;
}

#[tokio::test]
async fn it_refuses_a_range_past_the_end_of_a_file_response() {
    let (_file, server) = ranged_server(None).await;

    let response = get(&server, "/download", &[("range", "bytes=36-")]).await;

    assert_eq!(response.status(), 416);
    assert_eq!(header(&response, "content-range"), Some("bytes */36"));

    server.shutdown().await;
}

#[tokio::test]
async fn it_reads_if_range_against_the_validators_of_the_file_response() {
    let (_file, strong) = ranged_server(Some("\"v1\"")).await;

    let same = get(
        &strong,
        "/download",
        &[("range", "bytes=0-3"), ("if-range", "\"v1\"")],
    )
    .await;
    assert_eq!(same.status(), 206);
    assert_eq!(same.text().await.unwrap(), "0123");

    let other = get(
        &strong,
        "/download",
        &[("range", "bytes=0-3"), ("if-range", "\"v2\"")],
    )
    .await;
    assert_eq!(other.status(), 200);
    assert_eq!(other.text().await.unwrap(), CONTENTS);

    strong.shutdown().await;

    // Without a validator nothing can match, so the client is sent the whole file
    let (_file, bare) = ranged_server(None).await;

    let unvalidated = get(
        &bare,
        "/download",
        &[
            ("range", "bytes=0-3"),
            ("if-range", "Mon, 01 Jan 2001 00:00:00 GMT"),
        ],
    )
    .await;
    assert_eq!(unvalidated.status(), 200);

    bare.shutdown().await;
}

#[tokio::test]
async fn it_leaves_the_plain_file_response_as_it_was() {
    let (_file, server) = ranged_server(None).await;

    let response = get(&server, "/plain", &[("range", "bytes=0-3")]).await;

    assert_eq!(response.status(), 200);
    assert!(header(&response, "accept-ranges").is_none());
    assert_eq!(response.text().await.unwrap(), CONTENTS);

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_a_range_of_a_file_response_from_a_synchronous_handler() {
    let (_file, server) = ranged_server(None).await;

    let response = get(&server, "/sync", &[("range", "bytes=-6")]).await;

    assert_eq!(response.status(), 206);
    assert_eq!(header(&response, "content-range"), Some("bytes 30-35/36"));
    assert_eq!(response.text().await.unwrap(), "uvwxyz");

    server.shutdown().await;
}
