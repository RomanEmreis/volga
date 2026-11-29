#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "openapi"))]

use volga::openapi::{OpenApiConfig, OpenApiUi};
use volga::test::TestServer;

async fn ui_server<F>(config: F) -> TestServer
where
    F: FnOnce(OpenApiConfig) -> OpenApiConfig + Send + 'static,
{
    TestServer::builder()
        .configure(|app| app.with_open_api(config))
        .setup(|app| {
            app.map_get("/hello", async || "Hello, World!");
            app.use_open_api();
        })
        .build()
        .await
}

async fn get(server: &TestServer, path: &str) -> reqwest::Response {
    server.client().get(server.url(path)).send().await.unwrap()
}

#[tokio::test]
async fn it_serves_swagger_ui_by_default() {
    let server = ui_server(|config| config.with_ui()).await;

    let res = get(&server, "/openapi").await;
    assert_eq!(res.status(), 200);
    assert_eq!(res.headers()["content-type"], "text/html; charset=utf-8");

    let body = res.text().await.unwrap();
    assert!(body.contains("SwaggerUIBundle"));
    assert!(
        body.contains("https://cdn.jsdelivr.net/npm/swagger-ui-dist@5.31.2/swagger-ui-bundle.js")
    );
    assert!(!body.contains("Scalar.createApiReference"));

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_scalar_ui_when_selected() {
    let server = ui_server(|config| {
        config
            .with_specs(["v1", "v2"])
            .with_ui()
            .with_ui_kind(OpenApiUi::Scalar)
    })
    .await;

    let res = get(&server, "/openapi").await;
    assert_eq!(res.status(), 200);

    let etag = res.headers()["etag"].to_str().unwrap().to_owned();
    let body = res.text().await.unwrap();
    assert!(body.contains("Scalar.createApiReference"));
    assert!(body.contains(
        "https://cdn.jsdelivr.net/npm/@scalar/api-reference@1.85.0/dist/browser/standalone.js"
    ));
    assert!(body.contains(r#"{"title":"v1","url":"/v1/openapi.json"}"#));
    assert!(body.contains(r#"{"title":"v2","url":"/v2/openapi.json"}"#));
    assert!(!body.contains("SwaggerUIBundle"));

    let res = server
        .client()
        .get(server.url("/openapi"))
        .header("if-none-match", &etag)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 304);

    let res = get(&server, "/v2/openapi.json").await;
    assert_eq!(res.status(), 200);

    server.shutdown().await;
}

#[tokio::test]
async fn it_loads_ui_files_from_assets_url() {
    let server = ui_server(|config| {
        config
            .with_ui()
            .with_ui_kind(OpenApiUi::Scalar)
            .with_ui_assets_url("/assets/scalar")
    })
    .await;

    let body = get(&server, "/openapi").await.text().await.unwrap();
    assert!(body.contains(r#"src="/assets/scalar/standalone.js""#));
    assert!(!body.contains("cdn.jsdelivr.net"));

    server.shutdown().await;
}

#[tokio::test]
async fn it_serves_no_ui_for_a_kind_alone() {
    let server = ui_server(|config| config.with_ui_kind(OpenApiUi::Scalar)).await;

    assert_eq!(get(&server, "/openapi").await.status(), 404);
    assert_eq!(get(&server, "/openapi.json").await.status(), 200);

    server.shutdown().await;
}
