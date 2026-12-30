#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "middleware"))]

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use volga::headers::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    ACCESS_CONTROL_REQUEST_METHOD, ORIGIN, VARY,
};
use volga::http::{Method, StatusCode};
use volga::test::TestServer;

#[tokio::test]
async fn it_adds_access_control_allow_origin_header() {
    let server = TestServer::builder()
        .configure(|app| app.with_cors(|cors| cors.with_origins(["http://127.0.0.1"])))
        .setup(|app| {
            app.use_cors();
            app.map_put("/test", || async {});
        })
        .build()
        .await;

    let response = server
        .client()
        .put(server.url("/test"))
        .header(ORIGIN, "http://127.0.0.1")
        .send()
        .await
        .unwrap();

    assert!(response.status().is_success());
    assert_eq!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "http://127.0.0.1"
    );
    assert_eq!(response.headers().get(&VARY).unwrap(), "Origin");

    server.shutdown().await;
}

#[tokio::test]
async fn it_adds_access_control_headers() {
    let server = TestServer::builder()
        .configure(|app| {
            app.with_cors(|cors| {
                cors.with_origins(["http://127.0.0.1"])
                    .with_methods([Method::PUT])
                    .with_any_header()
            })
        })
        .setup(|app| {
            app.use_cors();
            app.map_put("/test", || async {});
        })
        .build()
        .await;

    let response = server
        .client()
        .request(Method::OPTIONS, server.url("/test"))
        .header(ORIGIN, "http://127.0.0.1")
        .header(ACCESS_CONTROL_REQUEST_METHOD, "PUT")
        .send()
        .await
        .unwrap();

    assert!(response.status().is_success());

    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "http://127.0.0.1"
    );
    assert_eq!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_HEADERS)
            .unwrap(),
        "*"
    );
    assert_eq!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_METHODS)
            .unwrap(),
        "PUT"
    );
    assert_eq!(
        response.headers().get(&VARY).unwrap(),
        "origin, access-control-request-method, access-control-request-headers"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_disables_cors_for_route() {
    let server = TestServer::builder()
        .configure(|app| {
            app.with_cors(|cors| {
                cors.with_origins(["http://127.0.0.1"])
                    .with_methods([Method::PUT])
                    .with_any_header()
            })
        })
        .setup(|app| {
            app.use_cors();
            app.map_put("/test", || async {}).disable_cors();
        })
        .build()
        .await;

    let response = server
        .client()
        .put(server.url("/test"))
        .send()
        .await
        .unwrap();

    assert!(response.status().is_success());
    assert!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
    assert!(response.headers().get(&VARY).is_none());

    server.shutdown().await;
}

#[tokio::test]
async fn it_disables_cors_for_route_group() {
    let server = TestServer::builder()
        .configure(|app| {
            app.with_cors(|cors| {
                cors.with_origins(["http://127.0.0.1"])
                    .with_methods([Method::PUT])
                    .with_any_header()
            })
        })
        .setup(|app| {
            app.use_cors();
            app.group("/v1", |g| {
                g.disable_cors();
                g.map_put("/test", || async {});
            });
        })
        .build()
        .await;

    let response = server
        .client()
        .put(server.url("/v1/test"))
        .send()
        .await
        .unwrap();

    assert!(response.status().is_success());
    assert!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
    assert!(response.headers().get(&VARY).is_none());

    server.shutdown().await;
}

#[tokio::test]
async fn it_disables_cors_for_route_because_there_is_no_default_policy() {
    let server = TestServer::builder()
        .configure(|app| {
            app.with_cors(|cors| {
                cors.with_name("policy")
                    .with_origins(["http://127.0.0.1"])
                    .with_methods([Method::PUT])
                    .with_any_header()
            })
        })
        .setup(|app| {
            app.use_cors();
            app.map_put("/test", || async {});
        })
        .build()
        .await;

    let response = server
        .client()
        .put(server.url("/test"))
        .send()
        .await
        .unwrap();

    assert!(response.status().is_success());
    assert!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
    assert!(response.headers().get(&VARY).is_none());

    server.shutdown().await;
}

#[tokio::test]
async fn it_disables_cors_for_route_group_because_there_is_no_default_policy() {
    let server = TestServer::builder()
        .configure(|app| {
            app.with_cors(|cors| {
                cors.with_name("policy")
                    .with_origins(["http://127.0.0.1"])
                    .with_methods([Method::PUT])
                    .with_any_header()
            })
        })
        .setup(|app| {
            app.use_cors();
            app.group("/v1", |g| {
                g.map_put("/test", || async {});
            });
        })
        .build()
        .await;

    let response = server
        .client()
        .put(server.url("/v1/test"))
        .send()
        .await
        .unwrap();

    assert!(response.status().is_success());
    assert!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
    assert!(response.headers().get(&VARY).is_none());

    server.shutdown().await;
}

#[tokio::test]
async fn it_applies_named_cors_for_route() {
    let server = TestServer::builder()
        .configure(|app| {
            app.with_cors(|cors| {
                cors.with_name("policy")
                    .with_origins(["http://127.0.0.1"])
                    .with_methods([Method::PUT])
                    .with_any_header()
            })
            .with_cors(|cors| {
                cors.with_origins(["http://192.168.1.1"])
                    .with_methods([Method::GET])
                    .without_vary_header()
                    .with_any_header()
            })
        })
        .setup(|app| {
            app.use_cors();
            app.map_put("/test", || async {}).cors_with("policy");
        })
        .build()
        .await;

    let response = server
        .client()
        .put(server.url("/test"))
        .header(ORIGIN, "http://127.0.0.1")
        .send()
        .await
        .unwrap();

    assert!(response.status().is_success());
    assert_eq!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "http://127.0.0.1"
    );
    assert_eq!(response.headers().get(&VARY).unwrap(), "Origin");

    server.shutdown().await;
}

#[tokio::test]
async fn it_applies_named_cors_for_route_group() {
    let server = TestServer::builder()
        .configure(|app| {
            app.with_cors(|cors| {
                cors.with_name("policy")
                    .with_origins(["http://127.0.0.1"])
                    .with_methods([Method::PUT])
                    .with_any_header()
            })
            .with_cors(|cors| {
                cors.with_origins(["http://192.168.1.1"])
                    .with_methods([Method::GET])
                    .without_vary_header()
                    .with_any_header()
            })
        })
        .setup(|app| {
            app.use_cors();
            app.group("/v1", |g| {
                g.cors_with("policy");
                g.map_put("/test", || async {});
            });
        })
        .build()
        .await;

    let response = server
        .client()
        .put(server.url("/v1/test"))
        .header(ORIGIN, "http://127.0.0.1")
        .send()
        .await
        .unwrap();

    assert!(response.status().is_success());
    assert_eq!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "http://127.0.0.1"
    );
    assert_eq!(response.headers().get(&VARY).unwrap(), "Origin");

    server.shutdown().await;
}

#[tokio::test]
async fn it_prefers_route_cors_policy_over_the_route_group() {
    let server = TestServer::builder()
        .configure(|app| {
            app.with_cors(|cors| {
                cors.with_name("policy")
                    .with_origins(["http://192.168.1.1"])
                    .with_methods([Method::PUT])
                    .with_any_header()
            })
            .with_cors(|cors| {
                cors.with_origins(["http://127.0.0.1"])
                    .with_methods([Method::GET])
                    .without_vary_header()
                    .with_any_header()
            })
        })
        .setup(|app| {
            app.use_cors();
            app.group("/v1", |g| {
                g.cors_with("policy");
                g.map_get("/test", || async {}).cors();
            });
        })
        .build()
        .await;

    let response = server
        .client()
        .get(server.url("/v1/test"))
        .header(ORIGIN, "http://127.0.0.1")
        .send()
        .await
        .unwrap();

    assert!(response.status().is_success());

    assert_eq!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "http://127.0.0.1"
    );
    assert!(response.headers().get(&VARY).is_none());

    server.shutdown().await;
}

/// Sends a CORS preflight asking about `method`
async fn preflight(server: &TestServer, method: &str) -> reqwest::Response {
    server
        .client()
        .request(Method::OPTIONS, server.url("/test"))
        .header(ORIGIN, "http://127.0.0.1")
        .header(ACCESS_CONTROL_REQUEST_METHOD, method)
        .send()
        .await
        .unwrap()
}

/// The preflight used to be routed to the `DELETE` handler, and ran it
#[tokio::test]
async fn it_does_not_run_the_handler_a_preflight_asks_about() {
    let deleted = Arc::new(AtomicBool::new(false));

    let in_handler = deleted.clone();
    let without_policy = deleted.clone();
    let servers = [
        // CORS is turned off for the route
        TestServer::builder()
            .configure(|app| app.with_cors(|cors| cors.with_any_origin().with_any_method()))
            .setup(move |app| {
                app.use_cors();
                app.map_delete("/test", move || {
                    let deleted = in_handler.clone();
                    async move { deleted.store(true, Ordering::SeqCst) }
                })
                .disable_cors();
            })
            .build()
            .await,
        // There is no default policy, and the route names none
        TestServer::builder()
            .configure(|app| app.with_cors(|cors| cors.with_name("policy").with_any_origin()))
            .setup(move |app| {
                app.use_cors();
                app.map_delete("/test", move || {
                    let deleted = without_policy.clone();
                    async move { deleted.store(true, Ordering::SeqCst) }
                });
            })
            .build()
            .await,
    ];

    for server in servers {
        let response = preflight(&server, "DELETE").await;

        assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert!(!deleted.load(Ordering::SeqCst), "the handler has run");

        server.shutdown().await;
    }
}

/// An application that turns CORS off for a route can answer its preflights itself, and the
/// policy of its `OPTIONS` route does not answer them instead
#[tokio::test]
async fn it_routes_a_preflight_without_a_policy_to_the_options_handler() {
    let server = TestServer::builder()
        .configure(|app| app.with_cors(|cors| cors.with_any_origin().with_any_method()))
        .setup(|app| {
            app.use_cors();
            app.map_delete("/test", || async { "deleted" })
                .disable_cors();
            app.map_put("/test", || async { "replaced" });
            app.map_options("/test", || async { "by hand" });
        })
        .build()
        .await;

    let response = preflight(&server, "DELETE").await;
    assert!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none()
    );
    assert_eq!(response.text().await.unwrap(), "by hand");

    // The policy still applies to the other method of the route
    let response = preflight(&server, "PUT").await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        response
            .headers()
            .get(&ACCESS_CONTROL_ALLOW_ORIGIN)
            .unwrap(),
        "*"
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_answers_a_preflight_about_a_method_that_is_not_mapped_with_405() {
    let server = TestServer::builder()
        .configure(|app| app.with_cors(|cors| cors.with_any_origin().with_any_method()))
        .setup(|app| {
            app.use_cors();
            app.map_put("/test", || async {});
        })
        .build()
        .await;

    let response = preflight(&server, "DELETE").await;

    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);

    server.shutdown().await;
}
