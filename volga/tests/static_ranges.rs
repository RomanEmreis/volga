#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "static-files"))]

//! `Range` requests against the static file server (#317).

use std::path::PathBuf;
use volga::test::TestServer;

const CONTENTS: &str = "0123456789abcdefghijklmnopqrstuvwxyz";

/// A content root holding `CONTENTS` as `assets/data.txt` and as `index.html`, so a test reads
/// the bytes of a range off the alphabet.
fn content_root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();

    std::fs::create_dir(path.join("assets")).unwrap();
    std::fs::write(path.join("assets/data.txt"), CONTENTS).unwrap();
    std::fs::write(path.join("index.html"), CONTENTS).unwrap();

    (dir, path)
}

async fn server(root: PathBuf) -> TestServer {
    TestServer::builder()
        .configure(move |app| {
            app.with_host_env(|env| {
                env.with_content_root(&root)
                    .with_fallback_file("index.html")
            })
        })
        .setup(|app| {
            app.use_static_files();
        })
        .build()
        .await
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
async fn it_advertises_ranges_and_the_length_on_a_whole_file() {
    let (_root, path) = content_root();
    let server = server(path).await;

    let response = get(&server, "/assets/data.txt", &[]).await;

    assert_eq!(response.status(), 200);
    assert_eq!(header(&response, "accept-ranges"), Some("bytes"));
    assert_eq!(
        header(&response, "content-length"),
        Some(CONTENTS.len().to_string().as_str())
    );
    assert_eq!(response.text().await.unwrap(), CONTENTS);

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_a_range_with_206() {
    let (_root, path) = content_root();
    let server = server(path).await;

    let response = get(&server, "/assets/data.txt", &[("range", "bytes=10-15")]).await;

    assert_eq!(response.status(), 206);
    assert_eq!(header(&response, "content-range"), Some("bytes 10-15/36"));
    assert_eq!(header(&response, "content-length"), Some("6"));
    assert_eq!(header(&response, "content-type"), Some("text/plain"));
    assert_eq!(header(&response, "accept-ranges"), Some("bytes"));
    assert!(header(&response, "etag").is_some());
    assert!(header(&response, "last-modified").is_some());
    assert!(header(&response, "cache-control").is_some());
    assert_eq!(response.text().await.unwrap(), "abcdef");

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_open_and_suffix_ranges() {
    let (_root, path) = content_root();
    let server = server(path).await;

    for (range, content_range, body) in [
        ("bytes=30-", "bytes 30-35/36", "uvwxyz"),
        ("bytes=-4", "bytes 32-35/36", "wxyz"),
        ("bytes=-100", "bytes 0-35/36", CONTENTS),
        ("bytes=34-1000", "bytes 34-35/36", "yz"),
        ("BYTES=0-0", "bytes 0-0/36", "0"),
    ] {
        let response = get(&server, "/assets/data.txt", &[("range", range)]).await;

        assert_eq!(response.status(), 206, "{range}");
        assert_eq!(
            header(&response, "content-range"),
            Some(content_range),
            "{range}"
        );
        assert_eq!(response.text().await.unwrap(), body, "{range}");
    }

    server.shutdown().await;
}

#[tokio::test]
async fn it_refuses_a_range_past_the_end_with_416() {
    let (_root, path) = content_root();
    let server = server(path).await;

    for range in ["bytes=36-", "bytes=100-200", "bytes=-0"] {
        let response = get(&server, "/assets/data.txt", &[("range", range)]).await;

        assert_eq!(response.status(), 416, "{range}");
        assert_eq!(
            header(&response, "content-range"),
            Some("bytes */36"),
            "{range}"
        );
    }

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_the_whole_file_for_a_range_it_does_not_serve() {
    let (_root, path) = content_root();
    let server = server(path).await;

    for range in [
        "items=0-5",
        "bytes=5-1",
        "bytes=x-5",
        "bytes=0-1,4-5",
        "bytes",
    ] {
        let response = get(&server, "/assets/data.txt", &[("range", range)]).await;

        assert_eq!(response.status(), 200, "{range}");
        assert!(header(&response, "content-range").is_none(), "{range}");
        assert_eq!(response.text().await.unwrap(), CONTENTS, "{range}");
    }

    server.shutdown().await;
}

#[tokio::test]
async fn it_ignores_range_on_head() {
    let (_root, path) = content_root();
    let server = server(path).await;

    let response = server
        .client()
        .head(server.url("/assets/data.txt"))
        .header("range", "bytes=0-5")
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), 200);
    assert!(header(&response, "content-range").is_none());
    assert_eq!(header(&response, "accept-ranges"), Some("bytes"));
    assert_eq!(header(&response, "content-length"), Some("36"));

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_ranges_of_the_index_and_the_fallback_file() {
    let (_root, path) = content_root();
    let server = server(path).await;

    for path in ["/", "/index.html", "/deep/link"] {
        let response = get(&server, path, &[("range", "bytes=0-3")]).await;

        assert_eq!(response.status(), 206, "{path}");
        assert_eq!(
            header(&response, "content-range"),
            Some("bytes 0-3/36"),
            "{path}"
        );
        assert_eq!(response.text().await.unwrap(), "0123", "{path}");
    }

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_the_range_while_if_range_still_matches() {
    let (_root, path) = content_root();
    let server = server(path).await;

    let first = get(&server, "/assets/data.txt", &[]).await;
    let last_modified = header(&first, "last-modified").unwrap().to_owned();
    let etag = header(&first, "etag").unwrap().to_owned();

    let ranged = get(
        &server,
        "/assets/data.txt",
        &[("range", "bytes=0-3"), ("if-range", &last_modified)],
    )
    .await;
    assert_eq!(ranged.status(), 206);
    assert_eq!(ranged.text().await.unwrap(), "0123");

    // A date the file is no longer at
    let stale = get(
        &server,
        "/assets/data.txt",
        &[
            ("range", "bytes=0-3"),
            ("if-range", "Mon, 01 Jan 2001 00:00:00 GMT"),
        ],
    )
    .await;
    assert_eq!(stale.status(), 200);
    assert_eq!(stale.text().await.unwrap(), CONTENTS);

    // The tag the server sends is weak, and `If-Range` compares strongly, so it never
    // matches: the client is sent the whole file rather than a range of something else
    assert!(etag.starts_with("W/"));
    let weak = get(
        &server,
        "/assets/data.txt",
        &[("range", "bytes=0-3"), ("if-range", &etag)],
    )
    .await;
    assert_eq!(weak.status(), 200);
    assert_eq!(weak.text().await.unwrap(), CONTENTS);

    server.shutdown().await;
}

#[tokio::test]
async fn it_evaluates_preconditions_before_the_range() {
    let (_root, path) = content_root();
    let server = server(path).await;

    let first = get(&server, "/assets/data.txt", &[]).await;
    let etag = header(&first, "etag").unwrap().to_owned();
    let last_modified = header(&first, "last-modified").unwrap().to_owned();

    // A copy that is still current is answered `304`, range or not
    let not_modified = get(
        &server,
        "/assets/data.txt",
        &[("range", "bytes=0-3"), ("if-none-match", &etag)],
    )
    .await;
    assert_eq!(not_modified.status(), 304);
    assert!(header(&not_modified, "content-range").is_none());

    // `If-Match` compares strongly, so a weak tag fails it and only `*` holds
    for (if_match, expected) in [("\"other\"", 412), (etag.as_str(), 412), ("*", 206)] {
        let response = get(
            &server,
            "/assets/data.txt",
            &[("range", "bytes=0-3"), ("if-match", if_match)],
        )
        .await;
        assert_eq!(response.status(), expected, "if-match: {if_match}");
    }

    // The file has changed since this date
    let changed = get(
        &server,
        "/assets/data.txt",
        &[
            ("range", "bytes=0-3"),
            ("if-unmodified-since", "Mon, 01 Jan 2001 00:00:00 GMT"),
        ],
    )
    .await;
    assert_eq!(changed.status(), 412);

    let unchanged = get(
        &server,
        "/assets/data.txt",
        &[
            ("range", "bytes=0-3"),
            ("if-unmodified-since", &last_modified),
        ],
    )
    .await;
    assert_eq!(unchanged.status(), 206);

    // An unsatisfiable range is not read before a failed precondition either
    let failed_first = get(
        &server,
        "/assets/data.txt",
        &[("range", "bytes=100-"), ("if-match", "\"other\"")],
    )
    .await;
    assert_eq!(failed_first.status(), 412);

    server.shutdown().await;
}

/// A range that spans more than one read of the file, so the offset and the length hold
/// across reads rather than within the first one.
#[tokio::test]
async fn it_serves_a_range_from_the_middle_of_a_large_file() {
    let dir = tempfile::tempdir().unwrap();
    let contents: Vec<u8> = (0..300_000_u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(dir.path().join("large.bin"), &contents).unwrap();

    let server = server(dir.path().to_path_buf()).await;

    let response = get(&server, "/large.bin", &[("range", "bytes=70000-209999")]).await;

    assert_eq!(response.status(), 206);
    assert_eq!(
        header(&response, "content-range"),
        Some("bytes 70000-209999/300000")
    );
    let body = response.bytes().await.unwrap();
    assert_eq!(body.as_ref(), &contents[70_000..210_000]);

    server.shutdown().await;
}

#[cfg(feature = "compression-full")]
async fn compressing_server(root: PathBuf) -> TestServer {
    TestServer::builder()
        .configure(move |app| app.with_host_env(|env| env.with_content_root(&root)))
        .setup(|app| {
            app.use_compression();
            app.use_static_files();
        })
        .build()
        .await
}

/// A range counts the bytes of the file as it is stored, which is not what a compressed
/// response sends: a client resuming a gzip download with `If-Range` must not be sent bytes
/// of the identity file to append to it.
#[cfg(feature = "compression-full")]
#[tokio::test]
async fn it_serves_the_whole_file_when_the_response_is_compressed() {
    let (_root, path) = content_root();
    let server = compressing_server(path).await;

    let whole = get(&server, "/assets/data.txt", &[("accept-encoding", "gzip")]).await;
    let last_modified = header(&whole, "last-modified").unwrap().to_owned();

    assert_eq!(whole.status(), 200);
    assert_eq!(header(&whole, "vary"), Some("accept-encoding"));
    // The body is re-encoded, so neither the length nor `Accept-Ranges` describes it
    assert!(header(&whole, "accept-ranges").is_none());

    for request in [
        vec![("range", "bytes=10-"), ("accept-encoding", "gzip")],
        vec![
            ("range", "bytes=10-"),
            ("if-range", last_modified.as_str()),
            ("accept-encoding", "gzip"),
        ],
    ] {
        let resumed = get(&server, "/assets/data.txt", &request).await;

        assert_eq!(resumed.status(), 200);
        assert!(header(&resumed, "content-range").is_none());
        assert_eq!(header(&resumed, "vary"), Some("accept-encoding"));
        assert_eq!(resumed.text().await.unwrap(), CONTENTS);
    }

    server.shutdown().await;
}

/// `identity` sends the file as it is stored, so ranges and the length still hold.
#[cfg(feature = "compression-full")]
#[tokio::test]
async fn it_serves_a_range_when_the_client_accepts_identity_alone() {
    let (_root, path) = content_root();
    let server = compressing_server(path).await;

    // What a browser sends for `<video>` and `<audio>`
    let accept = ("accept-encoding", "identity;q=1, *;q=0");

    let ranged = get(
        &server,
        "/assets/data.txt",
        &[("range", "bytes=10-15"), accept],
    )
    .await;

    assert_eq!(ranged.status(), 206);
    assert!(header(&ranged, "content-encoding").is_none());
    assert_eq!(header(&ranged, "content-range"), Some("bytes 10-15/36"));
    assert_eq!(header(&ranged, "content-length"), Some("6"));
    assert_eq!(ranged.text().await.unwrap(), "abcdef");

    let whole = get(&server, "/assets/data.txt", &[accept]).await;

    assert_eq!(whole.status(), 200);
    assert_eq!(header(&whole, "accept-ranges"), Some("bytes"));
    assert_eq!(header(&whole, "content-length"), Some("36"));
    assert_eq!(header(&whole, "vary"), Some("accept-encoding"));

    server.shutdown().await;
}
