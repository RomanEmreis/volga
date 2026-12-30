#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "compression-full"))]

use volga::ok;
use volga::test::TestServer;

#[tokio::test]
async fn it_returns_brotli_compressed() {
    let server = TestServer::spawn(|app| {
        app.use_compression();
        app.map_get("/compressed", || async {
            let values = get_test_data();
            ok!(values)
        });
    })
    .await;

    let response = server
        .client()
        .get(server.url("/compressed"))
        .header("accept-encoding", "br")
        .send()
        .await
        .unwrap();

    assert_eq!(response.headers().get("vary").unwrap(), "accept-encoding");
    assert_eq!(
        response.json::<Vec<serde_json::Value>>().await.unwrap(),
        get_test_data()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_returns_brotli_compressed_for_route() {
    let server = TestServer::spawn(|app| {
        app.map_get("/compressed", || async {
            let values = get_test_data();
            ok!(values)
        })
        .with_compression();
    })
    .await;

    let response = server
        .client()
        .get(server.url("/compressed"))
        .header("accept-encoding", "br")
        .send()
        .await
        .unwrap();

    assert_eq!(response.headers().get("vary").unwrap(), "accept-encoding");
    assert_eq!(
        response.json::<Vec<serde_json::Value>>().await.unwrap(),
        get_test_data()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_returns_brotli_compressed_for_group() {
    let server = TestServer::spawn(|app| {
        app.group("/tests", |api| {
            api.with_compression();

            api.map_get("/compressed", || async {
                let values = get_test_data();
                ok!(values)
            });
        });
    })
    .await;

    let response = server
        .client()
        .get(server.url("/tests/compressed"))
        .header("accept-encoding", "br")
        .send()
        .await
        .unwrap();

    assert_eq!(response.headers().get("vary").unwrap(), "accept-encoding");
    assert_eq!(
        response.json::<Vec<serde_json::Value>>().await.unwrap(),
        get_test_data()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_returns_gzip_compressed() {
    let server = TestServer::spawn(|app| {
        app.use_compression();
        app.map_get("/compressed", || async {
            let values = get_test_data();
            ok!(values)
        });
    })
    .await;

    let response = server
        .client()
        .get(server.url("/compressed"))
        .header("accept-encoding", "gzip")
        .send()
        .await
        .unwrap();

    assert_eq!(response.headers().get("vary").unwrap(), "accept-encoding");
    assert_eq!(
        response.json::<Vec<serde_json::Value>>().await.unwrap(),
        get_test_data()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_returns_deflate_compressed() {
    let server = TestServer::spawn(|app| {
        app.use_compression();
        app.map_get("/compressed", || async {
            let values = get_test_data();
            ok!(values)
        });
    })
    .await;

    let response = server
        .client()
        .get(server.url("/compressed"))
        .header("accept-encoding", "deflate")
        .send()
        .await
        .unwrap();

    assert_eq!(response.headers().get("vary").unwrap(), "accept-encoding");
    assert_eq!(
        response.json::<Vec<serde_json::Value>>().await.unwrap(),
        get_test_data()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_returns_zstd_compressed() {
    let server = TestServer::spawn(|app| {
        app.use_compression();
        app.map_get("/compressed", || async {
            let values = get_test_data();
            ok!(values)
        });
    })
    .await;

    let response = server
        .client()
        .get(server.url("/compressed"))
        .header("accept-encoding", "zstd")
        .send()
        .await
        .unwrap();

    assert_eq!(response.headers().get("vary").unwrap(), "accept-encoding");
    assert_eq!(
        response.json::<Vec<serde_json::Value>>().await.unwrap(),
        get_test_data()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_returns_multiple_default_quality_compressed() {
    let server = TestServer::spawn(|app| {
        app.use_compression();
        app.map_get("/compressed", || async {
            let values = get_test_data();
            ok!(values)
        });
    })
    .await;

    let response = server
        .client()
        .get(server.url("/compressed"))
        .header("accept-encoding", "br, gzip, zstd")
        .send()
        .await
        .unwrap();

    assert_eq!(response.headers().get("vary").unwrap(), "accept-encoding");
    assert_eq!(
        response.json::<Vec<serde_json::Value>>().await.unwrap(),
        get_test_data()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_returns_multiple_different_quality_compressed() {
    let server = TestServer::spawn(|app| {
        app.use_compression();
        app.map_get("/compressed", || async {
            let values = get_test_data();
            ok!(values)
        });
    })
    .await;

    let response = server
        .client()
        .get(server.url("/compressed"))
        .header("accept-encoding", "br;q=0.9, gzip;q=1, zstd;q=0.8")
        .send()
        .await
        .unwrap();

    assert_eq!(response.headers().get("vary").unwrap(), "accept-encoding");
    assert_eq!(
        response.json::<Vec<serde_json::Value>>().await.unwrap(),
        get_test_data()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_returns_uncompressed() {
    let server = TestServer::spawn(|app| {
        app.use_compression();
        app.map_get("/compressed", || async {
            let values = get_test_data();
            ok!(values)
        });
    })
    .await;

    let response = server
        .client()
        .get(server.url("/compressed"))
        .header("accept-encoding", "identity")
        .send()
        .await
        .unwrap();

    assert_eq!(response.headers().get("vary").unwrap(), "accept-encoding");
    assert_eq!(
        response.json::<Vec<serde_json::Value>>().await.unwrap(),
        get_test_data()
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_returns_default_brotli_compressed() {
    let server = TestServer::spawn(|app| {
        app.use_compression();
        app.map_get("/compressed", || async {
            let values = get_test_data();
            ok!(values)
        });
    })
    .await;

    let response = server
        .client()
        .get(server.url("/compressed"))
        .header("accept-encoding", "*")
        .send()
        .await
        .unwrap();

    assert_eq!(response.headers().get("vary").unwrap(), "accept-encoding");
    assert_eq!(
        response.json::<Vec<serde_json::Value>>().await.unwrap(),
        get_test_data()
    );

    server.shutdown().await;
}

/// The response to a request with the given `Accept-Encoding`
async fn respond_to(accept_encoding: String) -> reqwest::Result<reqwest::Response> {
    let server = TestServer::spawn(|app| {
        app.use_compression();
        app.map_get("/compressed", || async { ok!(get_test_data()) });
    })
    .await;

    let response = server
        .client_builder()
        .no_gzip()
        .build()
        .unwrap()
        .get(server.url("/compressed"))
        .header("accept-encoding", accept_encoding)
        .send()
        .await;

    server.shutdown().await;
    response
}

#[tokio::test]
async fn it_takes_an_encoding_with_an_empty_parameter() {
    for accept_encoding in ["gzip;", "gzip;q", "gzip; "] {
        let response = respond_to(accept_encoding.into()).await.unwrap();

        assert_eq!(response.status(), 200, "{accept_encoding:?}");
        assert_eq!(
            response.headers().get("content-encoding").unwrap(),
            "gzip",
            "{accept_encoding:?}"
        );
    }
}

#[tokio::test]
async fn it_skips_the_encodings_whose_q_value_is_not_a_number() {
    let accept_encoding = (0..64)
        .map(|i| match i % 3 {
            0 => "br;q=nan".to_owned(),
            _ => format!("gzip;q=0.{:02}", i * 37 % 100),
        })
        .collect::<Vec<_>>()
        .join(", ");

    let response = respond_to(accept_encoding).await.unwrap();

    assert_eq!(response.status(), 200);
    assert_eq!(response.headers().get("content-encoding").unwrap(), "gzip");
}

fn get_test_data() -> Vec<serde_json::Value> {
    let mut values: Vec<serde_json::Value> = Vec::new();
    for i in 0..10000 {
        values.push(serde_json::json!({ "age": i, "name": i.to_string() }));
    }
    values
}
