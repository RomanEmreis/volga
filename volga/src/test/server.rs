//! Common test utilities

use crate::App;
use std::{
    fmt::{Debug, Formatter},
    io,
    net::TcpListener,
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
#[cfg(feature = "ws")]
use {
    super::ws::TestWebSocket,
    crate::headers::SEC_WEBSOCKET_PROTOCOL,
    crate::http::{HttpBody, Method, Request, Uri},
    hyper_util::rt::{TokioExecutor, TokioIo},
    tokio::net::TcpStream,
    tokio_tungstenite::{
        WebSocketStream,
        tungstenite::{ClientRequestBuilder, protocol},
    },
};

type AppSetupFn = Box<dyn FnOnce(App) -> App + Send>;
type ServerSetupFn = Box<dyn FnOnce(&mut App) + Send>;

/// Builder for configuring and spawning a [`TestServer`].
///
/// This type allows fine-grained control over how the Volga application
/// is constructed before being started.
///
/// Configuration is split into two phases:
///
/// 1. Application-level configuration using [`configure`](Self::configure)
/// 2. Route and middleware setup using [`setup`](Self::setup)
///
/// This separation mirrors the lifecycle of a typical Volga application
/// and helps keep test setup clear and intention-revealing.
pub struct TestServerBuilder {
    is_https: bool,
    app_config: Option<AppSetupFn>,
    routes: Vec<ServerSetupFn>,
}

impl Debug for TestServerBuilder {
    #[inline]
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestServerBuilder(...)").finish()
    }
}

impl Default for TestServerBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// A running Volga application instance intended for integration testing.
///
/// `TestServer` spawns a real HTTP server in the background, bound to a
/// randomly assigned local port, and provides utilities for interacting
/// with it using an HTTP client.
///
/// The server stops when:
/// - [`shutdown`](Self::shutdown) is called or the `TestServer` is dropped: at once, without
///   waiting for the connections already open, or
/// - [`graceful_shutdown`](Self::graceful_shutdown) is called: through the app's own graceful
///   shutdown, which lets the requests in flight finish.
///
/// # Lifecycle
///
/// - A `TestServer` is created using [`TestServer::builder`] or
///   [`TestServer::spawn`].
/// - The server runs concurrently with the test.
/// - `shutdown` stops it at once; `graceful_shutdown` waits for its shutdown to complete.
///
/// # Notes
///
/// - Each `TestServer` instance is fully isolated.
/// - No ports or global state are shared between tests.
///
/// # Example
///
/// ```no_run
/// use volga::test::TestServer;
///
/// #[tokio::test]
/// async fn example() {
///     let server = TestServer::spawn(|app| {
///         app.map_get("/ping", || async { "pong" });
///     })
///     .await;
///
///     let response = server
///         .client()
///         .get(server.url("/ping"))
///         .send()
///         .await
///         .unwrap();
///
///     assert!(response.status().is_success());
///     assert_eq!(response.text().await.unwrap(), "pong");
///
///     server.shutdown().await;
/// }
/// ```
#[derive(Debug)]
pub struct TestServer {
    /// Represents a randomly assigned free port that the test server is bound to.
    pub port: u16,
    is_https: bool,
    /// Drops the server's `run` when it sends or goes away: what `shutdown` and `Drop` do
    shutdown_tx: Option<oneshot::Sender<()>>,
    /// Starts the app's own graceful shutdown when cancelled: what `graceful_shutdown` does
    graceful_shutdown: CancellationToken,
    /// Yields what `run` returned, or `None` when `run` was dropped
    server_handle: Option<tokio::task::JoinHandle<Option<io::Result<()>>>>,
}

impl TestServerBuilder {
    /// Creates a new [`TestServerBuilder`]
    pub fn new() -> Self {
        Self {
            app_config: None,
            routes: Vec::new(),
            is_https: false,
        }
    }

    /// Applies application-level configuration before routes are registered.
    ///
    /// This method is intended for configuring global application settings,
    /// such as middleware, CORS, or other top-level options.
    ///
    /// The provided function receives ownership of the [`App`] and must
    /// return the modified instance.
    pub fn configure<F>(mut self, config: F) -> Self
    where
        F: FnOnce(App) -> App + Send + 'static,
    {
        self.app_config = Some(Box::new(config));
        self
    }

    /// Registers routes and middleware on the test application.
    ///
    /// This method is typically used to define routes and attach middleware
    /// required for a specific test case.
    ///
    /// Multiple calls to `setup` are executed in the order they were added.
    pub fn setup<F>(mut self, f: F) -> Self
    where
        F: FnOnce(&mut App) + Send + 'static,
    {
        self.routes.push(Box::new(f));
        self
    }

    /// Makes [`TestServer::url`] build `https://` URLs, for an app configured with TLS.
    ///
    /// It configures no TLS itself: set it up in [`configure`](Self::configure).
    ///
    /// # Example
    /// ```no_run
    /// use volga::test::TestServer;
    ///
    /// # #[cfg(feature = "tls")]
    /// # async fn run() {
    /// let server = TestServer::builder()
    ///     .configure(|app| app.with_tls(|tls| tls.set_pem("tests/tls")))
    ///     .with_https()
    ///     .setup(|app| {
    ///         app.map_get("/ping", || async { "pong" });
    ///     })
    ///     .build()
    ///     .await;
    ///
    /// server.shutdown().await;
    /// # }
    /// ```
    pub fn with_https(mut self) -> Self {
        self.is_https = true;
        self
    }

    /// Builds and starts the test server.
    ///
    /// This method spawns the server in the background and waits until it
    /// is ready to accept incoming connections.
    pub async fn build(self) -> TestServer {
        // The socket is bound here rather than inside the server task, because what a test
        // needs back is a port that accepts connections. A signal the task can send before
        // calling `run` does not say that - it says the task started, while the bind happens
        // inside `run` - and on a loaded machine the first request beats it and is refused.
        // Binding here also leaves no window between finding a free port and taking it.
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("failed to bind a test server");
        let port = listener
            .local_addr()
            .expect("failed to read the test server address")
            .port();

        let (tx, rx) = oneshot::channel();
        let graceful_shutdown = CancellationToken::new();
        let shutdown_trigger = graceful_shutdown.clone();

        let app_config = self.app_config;
        let routes = self.routes;

        let server_handle = tokio::spawn(async move {
            let mut app = App::new().without_greeter();

            if let Some(config) = app_config {
                app = config(app);
            }

            // A trigger adds to the ones the test set and cancels whichever handle the app has
            // when it runs, so it leaves `shutdown_on` and `with_shutdown_signal` of the test's
            // own working. A token dropped without being cancelled triggers nothing
            let mut app = app.shutdown_on(shutdown_trigger.cancelled_owned());

            for route in routes {
                route(&mut app);
            }

            tokio::select! {
                result = app.run_with_std_listener(listener) => Some(result),
                _ = rx => None,
            }
        });

        TestServer {
            port,
            is_https: self.is_https,
            shutdown_tx: Some(tx),
            graceful_shutdown,
            server_handle: Some(server_handle),
        }
    }
}

impl TestServer {
    /// Creates a new [`TestServerBuilder`] for configuring a test server.
    ///
    /// This is the most flexible way to construct a `TestServer`, allowing
    /// customization of application configuration and route setup.
    ///
    /// See [`TestServerBuilder`] for details.
    #[inline]
    pub fn builder() -> TestServerBuilder {
        TestServerBuilder::new()
    }

    /// Spawns a test server using a simple setup function.
    ///
    /// This is a convenience method for cases where only route configuration
    /// is required and no application-level customization is needed.
    ///
    /// Equivalent to:
    ///
    /// ```rust,ignore
    /// TestServer::builder()
    ///     .setup(setup)
    ///     .build()
    ///     .await
    /// ```
    #[inline]
    pub async fn spawn<F>(setup: F) -> Self
    where
        F: FnOnce(&mut App) + Send + 'static,
    {
        TestServerBuilder::new().setup(setup).build().await
    }

    /// Constructs an absolute URL for the given path.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let url = server.url("/users");
    /// ```
    pub fn url(&self, path: &str) -> String {
        let protocol = if self.is_https { "https" } else { "http" };
        format!("{protocol}://127.0.0.1:{}{path}", self.port)
    }

    /// Creates an HTTP client builder configured for communicating with this server.
    ///
    /// The client is configured to match the server's HTTP protocol
    /// (HTTP/1.1 or HTTP/2) based on enabled features.
    pub fn client_builder(&self) -> reqwest::ClientBuilder {
        if cfg!(all(feature = "http1", not(feature = "http2"))) {
            reqwest::Client::builder().http1_only()
        } else {
            reqwest::Client::builder().http2_prior_knowledge()
        }
    }

    /// Creates an HTTP client configured for communicating with this server.
    ///
    /// The client is configured to match the server's HTTP protocol
    /// (HTTP/1.1 or HTTP/2) based on enabled features.
    pub fn client(&self) -> reqwest::Client {
        self.client_builder().build().unwrap()
    }

    /// Establishes a WebSocket connection without subprotocol negotiation.
    #[cfg(feature = "ws")]
    pub async fn ws(&self, path: &str) -> TestWebSocket {
        self.ws_with_protocols::<0>(path, []).await
    }

    /// Establishes a WebSocket connection with known subprotocols.
    #[cfg(feature = "ws")]
    pub async fn ws_with_protocols<const N: usize>(
        &self,
        path: &str,
        known_protocols: [&'static str; N],
    ) -> TestWebSocket {
        if cfg!(all(feature = "http1", not(feature = "http2"))) {
            self.ws_http1(path, known_protocols).await
        } else {
            self.ws_http2(path, known_protocols).await
        }
    }

    /// Stops the test server at once, without the app's graceful shutdown.
    ///
    /// The server's `run` future is dropped, which closes the listener. The connections already
    /// open are neither waited for nor closed: they keep running, as tasks of their own, until
    /// the client closes them or the test's runtime ends. That is enough to clean up after a
    /// test, and takes no time.
    ///
    /// To test the shutdown itself - requests in flight finishing, connections closing, the
    /// shutdown timeout - use [`graceful_shutdown`](Self::graceful_shutdown).
    ///
    /// Calling this method is optional: dropping the `TestServer` does the same.
    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }

        if let Some(handle) = self.server_handle.take() {
            let _ = tokio::time::timeout(tokio::time::Duration::from_secs(5), handle).await;
        }
    }

    /// Shuts the test server down through the app's own graceful shutdown, and returns once
    /// the server's `run` has returned, with what it returned.
    ///
    /// It is the shutdown a [`ShutdownHandle`](crate::ShutdownHandle) starts: the server stops
    /// accepting connections, lets the requests in flight finish and closes the connections as
    /// they go idle. Those still busy when the shutdown timeout runs out
    /// ([`App::with_shutdown_timeout`], 10 seconds by default) are closed.
    ///
    /// It waits as long as the shutdown takes, with no timeout of its own, which would hide a
    /// shutdown that hangs. A test that leaves work running - a handler that never answers, a
    /// WebSocket it does not close - should set a short shutdown timeout in
    /// [`configure`](TestServerBuilder::configure). A WebSocket over HTTP/2 is a stream of its
    /// connection, so it holds the shutdown until it closes; one over HTTP/1 has taken its
    /// connection over and does not.
    ///
    /// # Errors
    ///
    /// The error `run` returned, such as an app that refused to start because a handler takes
    /// a `Dc<T>` nobody registered; or one saying the server's task was cancelled, which the
    /// runtime does when it shuts down.
    ///
    /// # Panics
    ///
    /// Resumes the panic of the server's task, if it panicked.
    ///
    /// # Example
    ///
    /// The handler signals that it has started and then waits for the shutdown itself, so the
    /// request is in flight when the shutdown begins, however slow the machine is:
    ///
    /// ```no_run
    /// use std::{sync::Arc, time::Duration};
    /// use tokio::sync::Notify;
    /// use volga::{ShutdownHandle, test::TestServer};
    ///
    /// #[tokio::test]
    /// async fn a_request_in_flight_finishes() {
    ///     let started = Arc::new(Notify::new());
    ///     let handler_started = started.clone();
    ///
    ///     let server = TestServer::builder()
    ///         .configure(|app| app.with_shutdown_timeout(Duration::from_secs(5)))
    ///         .setup(move |app| {
    ///             app.map_get("/slow", move |shutdown: ShutdownHandle| {
    ///                 let started = handler_started.clone();
    ///                 async move {
    ///                     started.notify_one();
    ///                     // Still in flight when the shutdown starts
    ///                     shutdown.cancelled().await;
    ///                     "done"
    ///                 }
    ///             });
    ///         })
    ///         .build()
    ///         .await;
    ///
    ///     let request = tokio::spawn(server.client().get(server.url("/slow")).send());
    ///     started.notified().await;
    ///
    ///     server.graceful_shutdown().await.unwrap();
    ///
    ///     let response = request.await.unwrap().unwrap();
    ///     assert_eq!(response.text().await.unwrap(), "done");
    /// }
    /// ```
    pub async fn graceful_shutdown(mut self) -> io::Result<()> {
        // Held rather than sent, and dropped only once `run` has returned: the server's task
        // drops `run` when it sends or goes away, and `Drop` would send it
        let _abort = self.shutdown_tx.take();
        self.graceful_shutdown.cancel();

        let Some(handle) = self.server_handle.take() else {
            return Ok(());
        };
        match handle.await {
            Ok(Some(result)) => result,
            // Only `shutdown_tx` drops `run`, and it is held above
            Ok(None) => Ok(()),
            Err(err) if err.is_panic() => std::panic::resume_unwind(err.into_panic()),
            Err(err) => Err(io::Error::other(err)),
        }
    }

    /// Returns a free available port
    #[inline]
    pub fn get_free_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    #[cfg(feature = "ws")]
    async fn ws_http1<const N: usize>(
        &self,
        path: &str,
        known_protocols: [&'static str; N],
    ) -> TestWebSocket {
        let uri = format!("ws://127.0.0.1:{}{}", self.port, path);

        // An empty `Sec-WebSocket-Protocol` is not "no subprotocol": it asks for
        // one and names none, and tungstenite then fails the handshake because
        // the server answered without naming one back.
        let mut req = ClientRequestBuilder::new(Uri::try_from(uri).unwrap());
        if N > 0 {
            req = req.with_header(
                SEC_WEBSOCKET_PROTOCOL.to_string(),
                known_protocols.join(","),
            );
        }
        let (ws, _) = tokio_tungstenite::connect_async(req)
            .await
            .expect("WebSocket handshake failed");

        TestWebSocket::from_http1(ws)
    }

    #[cfg(feature = "ws")]
    async fn ws_http2<const N: usize>(
        &self,
        path: &str,
        known_protocols: [&'static str; N],
    ) -> TestWebSocket {
        let io = TokioIo::new(
            TcpStream::connect(format!("127.0.0.1:{}", self.port))
                .await
                .expect("Failed to connect to test server"),
        );

        let (mut sender, conn) = hyper::client::conn::http2::Builder::new(TokioExecutor::new())
            .handshake(io)
            .await
            .expect("HTTP/2 handshake failed");

        tokio::spawn(async move {
            let _ = conn.await;
        });

        let mut request = Request::builder()
            .method(Method::CONNECT)
            .extension(hyper::ext::Protocol::from_static("websocket"))
            .uri(path);
        if N > 0 {
            request = request.header(SEC_WEBSOCKET_PROTOCOL, known_protocols.join(","));
        }
        let request = request.body(HttpBody::empty()).unwrap();

        let mut response = sender.send_request(request).await.unwrap();
        let upgraded = hyper::upgrade::on(&mut response).await.unwrap();

        let io = TokioIo::new(upgraded);
        let ws = WebSocketStream::from_raw_socket(io, protocol::Role::Client, None).await;

        TestWebSocket::from_http2(ws)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn it_starts_server_and_shuts_down() {
        let server = TestServer::builder().build().await;
        server.shutdown().await;
    }

    #[tokio::test]
    async fn it_starts_server_and_shuts_down_gracefully() {
        let server = TestServer::builder().build().await;
        server
            .graceful_shutdown()
            .await
            .expect("run returned an error");
    }

    #[tokio::test]
    async fn it_binds_server_to_free_port() {
        let server = TestServer::builder().build().await;
        let resp = server.client().get(server.url("/")).send().await.unwrap();

        assert_eq!(resp.status(), 404);
    }

    #[tokio::test]
    async fn it_stops_server_on_drop() {
        {
            let _server = TestServer::builder().build().await;
        } // drop here

        // test must finish
    }
}
