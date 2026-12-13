#![allow(missing_docs)]
#![cfg(all(feature = "di", feature = "middleware", feature = "test"))]

//! A slot: one value per request, which a middleware fills and handlers read as `Dc<T>`.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use volga::{
    di::{Dc, Slot},
    error::Error,
    headers::HttpHeaders,
    http::StatusCode,
    middleware::{HttpContext, Next, NextFn},
    test::TestServer,
};

struct Session(String);

/// The user a request names in `x-user`, after some asynchronous work
async fn load_session(headers: &HttpHeaders) -> Option<Session> {
    tokio::task::yield_now().await;
    let user = headers.get_raw("x-user")?.to_str().ok()?;
    Some(Session(user.to_owned()))
}

/// Sends a `GET` to `path`, as `user` when there is one, and returns the status and body
async fn get(server: &TestServer, path: &str, user: Option<&str>) -> (StatusCode, String) {
    let mut request = server.client().get(server.url(path));
    if let Some(user) = user {
        request = request.header("x-user", user);
    }
    let response = request.send().await.expect("the request failed");
    let status = StatusCode::from_u16(response.status().as_u16()).expect("a status code");
    (status, response.text().await.expect("no body"))
}

#[tokio::test]
async fn it_hands_a_value_from_a_middleware_to_later_middleware_and_the_handler() {
    let server = TestServer::spawn(|app| {
        app.add_scoped_slot::<Session>();
        app.with(
            |headers: HttpHeaders, slot: Slot<Session>, next: Next| async move {
                if let Some(session) = load_session(&headers).await {
                    slot.fill(session)?;
                }
                next.await
            },
        );
        app.group("/api", |api| {
            api.with(|session: Dc<Session>, next: Next| async move {
                assert!(!session.0.is_empty());
                next.await
            });
            api.map_get(
                "/me",
                |session: Dc<Session>| async move { session.0.clone() },
            );
        });
    })
    .await;

    assert_eq!(
        get(&server, "/api/me", Some("alice")).await,
        (StatusCode::OK, "alice".into())
    );
    assert_eq!(
        get(&server, "/api/me", Some("bob")).await,
        (StatusCode::OK, "bob".into())
    );

    server.shutdown().await;
}

#[tokio::test]
async fn it_gives_every_request_a_slot_of_its_own() {
    let server = TestServer::spawn(|app| {
        app.add_scoped_slot::<Session>();
        app.with(
            |headers: HttpHeaders, slot: Slot<Session>, next: Next| async move {
                if let Some(session) = load_session(&headers).await {
                    slot.fill(session)?;
                }
                next.await
            },
        );
        app.map_get("/me", |session: Option<Dc<Session>>| async move {
            session.map_or_else(|| "anonymous".to_owned(), |session| session.0.clone())
        });
    })
    .await;

    // One client, so both requests go over the same keep-alive connection
    assert_eq!(get(&server, "/me", Some("alice")).await.1, "alice");
    assert_eq!(get(&server, "/me", None).await.1, "anonymous");

    server.shutdown().await;
}

#[tokio::test]
async fn it_answers_500_when_a_handler_reads_a_slot_nothing_filled() {
    let server = TestServer::spawn(|app| {
        app.add_scoped_slot::<Session>();
        app.map_get(
            "/me",
            |session: Dc<Session>| async move { session.0.clone() },
        );
    })
    .await;

    let (status, body) = get(&server, "/me", Some("alice")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.contains("slot not filled"), "{body}");

    server.shutdown().await;
}

/// The trap a slot exists to avoid: a middleware that only looks at the value runs before
/// the one that fills it, and does not keep the fill out
#[tokio::test]
async fn it_fills_a_slot_that_an_earlier_middleware_read_empty() {
    let saw_a_session = Arc::new(AtomicBool::new(true));
    let saw = Arc::clone(&saw_a_session);

    let server = TestServer::spawn(move |app| {
        app.add_scoped_slot::<Session>();
        app.with(move |session: Option<Dc<Session>>, next: Next| {
            saw.store(session.is_some(), Ordering::SeqCst);
            next
        });
        app.group("/api", |api| {
            api.with(
                |headers: HttpHeaders, slot: Slot<Session>, next: Next| async move {
                    if let Some(session) = load_session(&headers).await {
                        slot.fill(session)?;
                    }
                    next.await
                },
            );
            api.map_get(
                "/me",
                |session: Dc<Session>| async move { session.0.clone() },
            );
        });
    })
    .await;

    assert_eq!(
        get(&server, "/api/me", Some("alice")).await,
        (StatusCode::OK, "alice".into())
    );
    assert!(!saw_a_session.load(Ordering::SeqCst));

    server.shutdown().await;
}

#[tokio::test]
async fn it_answers_500_when_a_slot_is_filled_twice() {
    let server = TestServer::spawn(|app| {
        app.add_scoped_slot::<Session>();
        for user in ["first", "second"] {
            app.with(move |slot: Slot<Session>, next: Next| async move {
                slot.fill(Session(user.to_owned()))?;
                next.await
            });
        }
        app.map_get(
            "/me",
            |session: Dc<Session>| async move { session.0.clone() },
        );
    })
    .await;

    let (status, body) = get(&server, "/me", None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.contains("slot already filled"), "{body}");

    server.shutdown().await;
}

#[tokio::test]
async fn it_fills_a_slot_in_a_filter_that_refuses_a_request_without_the_value() {
    let server = TestServer::spawn(|app| {
        app.add_scoped_slot::<Session>();
        app.map_get(
            "/me",
            |session: Dc<Session>| async move { session.0.clone() },
        )
        .filter(
            |headers: HttpHeaders, slot: Slot<Session>| -> Result<(), Error> {
                let user = headers
                    .get_raw("x-user")
                    .and_then(|user| user.to_str().ok());
                let Some(user) = user else {
                    return Err((StatusCode::UNAUTHORIZED, "sign in").into());
                };
                slot.fill(Session(user.to_owned()))?;
                Ok(())
            },
        );
    })
    .await;

    assert_eq!(
        get(&server, "/me", Some("alice")).await,
        (StatusCode::OK, "alice".into())
    );
    assert_eq!(get(&server, "/me", None).await.0, StatusCode::UNAUTHORIZED);

    server.shutdown().await;
}

#[tokio::test]
async fn it_fills_a_slot_in_wrap() {
    let server = TestServer::spawn(|app| {
        app.add_scoped_slot::<Session>();
        app.wrap(|ctx: HttpContext, next: NextFn| async move {
            let slot: Slot<Session> = ctx.extract()?;
            slot.fill(Session("wrapped".into()))?;
            next(ctx).await
        });
        app.map_get(
            "/me",
            |session: Dc<Session>| async move { session.0.clone() },
        );
    })
    .await;

    assert_eq!(
        get(&server, "/me", None).await,
        (StatusCode::OK, "wrapped".into())
    );

    server.shutdown().await;
}
