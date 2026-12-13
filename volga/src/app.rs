//! Main application entry point

use self::pipeline::PipelineBuilder;
use crate::{
    Limit,
    headers::cache_control::CacheControl,
    http::request::request_body_limit::RequestBodyLimit,
    server::{LingeringStream, Server},
};
use connection::Connection;
use hyper_util::server::graceful::{GracefulShutdown, Watcher};

use std::{
    fmt,
    future::Future,
    pin::Pin,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

use tokio::{
    io,
    net::{TcpListener, TcpStream},
    signal,
    sync::{Semaphore, watch},
};

#[cfg(unix)]
use tokio::signal::unix::{SignalKind, signal as unix_signal};
#[cfg(windows)]
use tokio::signal::windows;

#[cfg(feature = "rate-limiting")]
use {
    crate::rate_limiting::GlobalRateLimiter,
    std::{collections::HashSet, net::IpAddr},
};

#[cfg(any(
    feature = "decompression-brotli",
    feature = "decompression-gzip",
    feature = "decompression-zstd",
    feature = "decompression-full"
))]
use crate::middleware::decompress::DecompressionLimits;

#[cfg(feature = "di")]
use crate::di::ContainerBuilder;

#[cfg(feature = "tracing")]
use crate::tracing::TracingConfig;

#[cfg(feature = "middleware")]
use crate::http::cors::CorsRegistry;

#[cfg(feature = "jwt-auth")]
use crate::auth::bearer::BearerAuthConfig;

#[cfg(feature = "tls")]
use crate::tls::TlsConfig;

#[cfg(feature = "openapi")]
use crate::openapi::OpenApiState;

#[cfg(feature = "static-files")]
pub use self::host_env::HostEnv;
#[cfg(feature = "static-files")]
pub(crate) use self::host_env::{RolePolicy, warn};

#[cfg(feature = "http2")]
pub use crate::limits::Http2Limits;

use crate::app::shutdown::{DEFAULT_SHUTDOWN_TIMEOUT, ShutdownHandle, drain_connections};
pub(crate) use app_env::AppEnv;

mod app_env;
pub(crate) mod connection;
mod greeter;
#[cfg(any(feature = "http1", feature = "tls"))]
pub(crate) mod host;
#[cfg(feature = "static-files")]
mod host_env;
pub(crate) mod pipeline;
pub(crate) mod request_token;
pub mod router;
pub(crate) mod scope;
pub(crate) mod shutdown;

/// The main entry point for building and running a Volga application.
///
/// `App` is used to configure the HTTP server, define middleware, and register routes.
///
/// Once configured, the application can be started either asynchronously using [`App::run`],
/// or in a blocking context using [`App::run_blocking`].
///
/// **Note:** A _blocking context_ means that the current thread (typically `main`)
/// will wait until the application finishes running. Internally, however,
/// the application still runs asynchronously on the Tokio runtime.
///
/// # Async Example
/// ```no_run
/// use volga::App;
///
/// #[tokio::main]
/// async fn main() -> std::io::Result<()> {
///     let app = App::new().bind("127.0.0.1:7878");
///     app.run().await
/// }
/// ```
///
/// # Blocking Example
/// ```no_run
/// use volga::App;
///
/// let app = App::new().bind("127.0.0.1:7878");
/// app.run_blocking();
/// ```
#[derive(Debug)]
pub struct App {
    /// Dependency Injection container builder
    #[cfg(feature = "di")]
    pub(super) container: ContainerBuilder,

    /// What the handlers and middleware of the app resolve from the container, declared when
    /// the app starts for the ones it still holds
    #[cfg(feature = "di")]
    pub(super) held_requirements: Vec<crate::di::HeldRequirement>,

    /// TLS configuration options
    #[cfg(feature = "tls")]
    pub(super) tls_config: Option<TlsConfig>,

    /// Tracing configuration options
    #[cfg(feature = "tracing")]
    pub(super) tracing_config: Option<TracingConfig>,

    /// CORS configuration options
    #[cfg(feature = "middleware")]
    pub(super) cors: CorsRegistry,

    /// Web Server's Hosting Environment
    #[cfg(feature = "static-files")]
    pub(super) host_env: HostEnv,

    /// Bearer Token Authentication & Authorization configuration options
    #[cfg(feature = "jwt-auth")]
    pub(super) auth_config: Option<BearerAuthConfig>,

    /// Metadata URL derived by [`App::use_oauth_resource_metadata`], used as
    /// the default `resource_metadata` challenge parameter (RFC 9728 Section 5.1)
    #[cfg(feature = "jwt-auth")]
    pub(super) oauth_resource_metadata_url: Option<String>,

    /// OAuth 2.0 Protected Resource Metadata (RFC 9728) configuration options,
    /// served by [`App::use_oauth_resource_metadata`]
    #[cfg(feature = "oauth")]
    pub(super) oauth_resource_metadata: Option<crate::auth::oauth::ProtectedResourceMetadata>,

    /// OAuth 2.0 Authorization Server Metadata (RFC 8414) configuration options,
    /// served by [`App::use_oauth_server_metadata`] and [`App::use_oidc_metadata`]
    #[cfg(feature = "oauth")]
    pub(super) oauth_server_metadata: Option<crate::auth::oauth::AuthorizationServerMetadata>,

    /// OAuth 2.1/OIDC issuer configuration set by [`App::with_oauth`] or [`App::set_oauth`]
    #[cfg(feature = "oauth-client")]
    pub(super) oauth_client_config: Option<crate::auth::OAuthConfig>,

    /// Whether [`App::use_oauth`] explicitly enabled issuer-based token
    /// validation
    #[cfg(feature = "oauth-client")]
    pub(super) oauth_client_enabled: bool,

    /// Global rate limiter
    #[cfg(feature = "rate-limiting")]
    pub(super) rate_limiter: Option<GlobalRateLimiter>,

    /// Trusted proxies for rate limiting IP extraction
    #[cfg(feature = "rate-limiting")]
    pub(super) trusted_proxies: Option<HashSet<IpAddr>>,

    /// Request/Middleware pipeline builder
    pub(super) pipeline: PipelineBuilder,

    /// Default `Cache-Control`
    ///
    /// Default: `None`
    pub(super) cache_control: Option<CacheControl>,

    /// HTTP/2 resource and backpressure limits.
    #[cfg(feature = "http2")]
    pub(super) http2_limits: Http2Limits,

    /// Limits for decompression middleware
    #[cfg(any(
        feature = "decompression-brotli",
        feature = "decompression-gzip",
        feature = "decompression-zstd",
        feature = "decompression-full"
    ))]
    pub(super) decompression_limits: DecompressionLimits,

    /// OpenAPI registry and configuration.
    #[cfg(feature = "openapi")]
    pub(super) openapi: OpenApiState,

    /// TCP connection parameters
    connection: Connection,

    /// Request body limit
    ///
    /// Default: 5 MB
    body_limit: RequestBodyLimit,

    /// `TCP_NODELAY` flag
    ///
    /// Default: `true`
    no_delay: bool,

    /// Length of the queue of connections waiting to be accepted on the listener the app binds
    ///
    /// Default: 1024
    backlog: u32,

    /// Determines whether to show a welcome screen
    ///
    /// Default: `true`
    show_greeter: bool,

    /// Maximum total size of all HTTP request headers, in bytes.
    max_header_size: Limit<usize>,

    /// Maximum number of HTTP request headers.
    max_header_count: Limit<usize>,

    /// Maximum number of simultaneous TCP connections.
    max_connections: Limit<usize>,

    /// How long a client has to send the head of a request, and to complete a TLS handshake.
    ///
    /// Default: 30 seconds
    #[cfg(any(feature = "http1", feature = "tls"))]
    header_read_timeout: Limit<Duration>,

    /// Whether an HTTP/1.x request is answered `400` for a missing, repeated or invalid
    /// `Host` header
    ///
    /// Default: `true`
    #[cfg(feature = "http1")]
    host_validation: bool,

    /// Pre-built config store (populated by `with_config`/`with_default_config`, passed to `AppEnv`)
    #[cfg(feature = "config")]
    pub(crate) config_store: Option<Arc<crate::config::ConfigStore>>,

    /// Optional user-provided shutdown handle that composes with the
    /// built-in OS signal handler.
    shutdown_handle: Option<ShutdownHandle>,

    /// Async triggers registered via [`App::shutdown_on`]. Drained and
    /// spawned by [`App::run_internal`] once a Tokio runtime is active.
    shutdown_triggers: ShutdownTriggers,

    /// How long a shutdown waits for open connections before closing them.
    ///
    /// Default: 10 seconds
    shutdown_timeout: Duration,
}

/// Async triggers queued via [`App::shutdown_on`]. Wraps a vector of
/// boxed futures with a manual [`fmt::Debug`] impl, since trait objects
/// don't implement [`Debug`].
#[derive(Default)]
struct ShutdownTriggers(Vec<Pin<Box<dyn Future<Output = ()> + Send + 'static>>>);

impl fmt::Debug for ShutdownTriggers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShutdownTriggers")
            .field("len", &self.0.len())
            .finish()
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

/// General impl
impl App {
    /// Initializes a new instance of the [`App`].
    ///
    /// Unless [`App::bind`] says otherwise, the app listens on `127.0.0.1:7878` on Windows
    /// and on `0.0.0.0:7878` - every interface - everywhere else.
    ///
    ///# Examples
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new();
    /// ```
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "di")]
            container: ContainerBuilder::new(),
            #[cfg(feature = "di")]
            held_requirements: Vec::new(),
            #[cfg(feature = "tls")]
            tls_config: None,
            #[cfg(feature = "tracing")]
            tracing_config: None,
            #[cfg(feature = "middleware")]
            cors: Default::default(),
            #[cfg(feature = "static-files")]
            host_env: HostEnv::default(),
            #[cfg(feature = "jwt-auth")]
            auth_config: None,
            #[cfg(feature = "jwt-auth")]
            oauth_resource_metadata_url: None,
            #[cfg(feature = "oauth")]
            oauth_resource_metadata: None,
            #[cfg(feature = "oauth")]
            oauth_server_metadata: None,
            #[cfg(feature = "oauth-client")]
            oauth_client_config: None,
            #[cfg(feature = "oauth-client")]
            oauth_client_enabled: false,
            #[cfg(feature = "rate-limiting")]
            rate_limiter: None,
            #[cfg(feature = "rate-limiting")]
            trusted_proxies: None,
            pipeline: PipelineBuilder::new(),
            connection: Default::default(),
            body_limit: Default::default(),
            no_delay: true,
            backlog: connection::DEFAULT_BACKLOG,
            max_header_count: Limit::Default,
            max_header_size: Limit::Default,
            max_connections: Limit::Default,
            #[cfg(any(feature = "http1", feature = "tls"))]
            header_read_timeout: Limit::Default,
            #[cfg(feature = "http1")]
            host_validation: true,
            cache_control: None,
            show_greeter: cfg!(debug_assertions),
            #[cfg(feature = "http2")]
            http2_limits: Default::default(),
            #[cfg(any(
                feature = "decompression-brotli",
                feature = "decompression-gzip",
                feature = "decompression-zstd",
                feature = "decompression-full"
            ))]
            decompression_limits: Default::default(),
            #[cfg(feature = "openapi")]
            openapi: Default::default(),
            #[cfg(feature = "config")]
            config_store: None,
            shutdown_handle: None,
            shutdown_triggers: ShutdownTriggers::default(),
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
        }
    }

    /// Creates a new [`App`] paired with a fresh [`ShutdownHandle`].
    ///
    /// The returned handle can be cloned freely. Calling
    /// [`ShutdownHandle::shutdown`] from anywhere triggers a graceful
    /// server shutdown that composes with the built-in OS signal
    /// handler (Ctrl+C, SIGTERM).
    ///
    /// # Example
    ///
    /// ```no_run
    /// use volga::App;
    ///
    /// #[tokio::main]
    /// async fn main() -> std::io::Result<()> {
    ///     let (app, shutdown) = App::with_shutdown();
    ///     tokio::spawn(async move {
    ///         tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    ///         shutdown.shutdown();
    ///     });
    ///     app.run().await
    /// }
    /// ```
    pub fn with_shutdown() -> (Self, ShutdownHandle) {
        let handle = ShutdownHandle::new();
        (Self::new().with_shutdown_signal(handle.clone()), handle)
    }

    /// Registers an external shutdown signal.
    ///
    /// The handle is composed with the built-in OS signal handler
    /// (Ctrl+C, SIGTERM on Unix, or the equivalents on Windows) -
    /// whichever fires first triggers a graceful shutdown.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use volga::{App, ShutdownHandle};
    ///
    /// let handle = ShutdownHandle::new();
    /// let app = App::new().with_shutdown_signal(handle.clone());
    /// // Later: handle.shutdown() triggers a graceful shutdown.
    /// # let _ = app;
    /// # let _ = handle;
    /// ```
    pub fn with_shutdown_signal(mut self, handle: ShutdownHandle) -> Self {
        self.shutdown_handle = Some(handle);
        self
    }

    /// Registers an async trigger that fires a graceful shutdown when
    /// the given future resolves.
    ///
    /// Multiple `shutdown_on` calls compose - any of the registered
    /// futures resolving will trigger shutdown. The trigger composes
    /// with both the OS signal handler and any [`ShutdownHandle`]
    /// registered via [`App::with_shutdown`] or
    /// [`App::with_shutdown_signal`]. If no handle has been registered,
    /// a fresh internal one is created automatically.
    ///
    /// The future is spawned onto the Tokio runtime when the app starts
    /// running, so this method is safe to call before any runtime exists
    /// (e.g. before [`App::run_blocking`]).
    ///
    /// # Example
    ///
    /// ```no_run
    /// use volga::App;
    ///
    /// #[tokio::main]
    /// async fn main() -> std::io::Result<()> {
    ///     let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    ///     let app = App::new()
    ///         .bind("127.0.0.1:7878")
    ///         .shutdown_on(async move { let _ = rx.await; });
    ///     // Sending on `tx` later triggers a graceful shutdown.
    ///     # let _ = tx;
    ///     app.run().await
    /// }
    /// ```
    pub fn shutdown_on<F>(mut self, future: F) -> Self
    where
        F: Future<Output = ()> + Send + 'static,
    {
        if self.shutdown_handle.is_none() {
            self.shutdown_handle = Some(ShutdownHandle::new());
        }
        self.shutdown_triggers.0.push(Box::pin(future));
        self
    }

    /// Sets how long a shutdown waits for open connections to finish before it closes them.
    ///
    /// Once the shutdown starts, the server stops accepting connections and tells the open
    /// ones to close after the response they are serving. A connection still open when
    /// `timeout` runs out is closed: the request's [`crate::CancellationToken`] is cancelled
    /// and the response is dropped where it stands, so [`App::run`] returns with nothing of
    /// the connection still running.
    ///
    /// A response that never ends on its own, such as an SSE feed, keeps its connection open
    /// for the whole `timeout`. It can end itself as soon as the shutdown starts by extracting
    /// the [`ShutdownHandle`] and waiting on [`ShutdownHandle::cancelled`].
    ///
    /// Default: 10 seconds. `Duration::ZERO` closes open connections right away.
    ///
    /// # Example
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::App;
    ///
    /// let app = App::new().with_shutdown_timeout(Duration::from_secs(2));
    /// ```
    pub fn with_shutdown_timeout(mut self, timeout: Duration) -> Self {
        self.shutdown_timeout = timeout;
        self
    }

    /// Returns the address the `App` was asked to listen on.
    #[cfg(all(test, feature = "config"))]
    pub(crate) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Returns how long a shutdown waits for open connections before closing them.
    #[cfg(all(test, feature = "config"))]
    pub(crate) fn shutdown_timeout(&self) -> Duration {
        self.shutdown_timeout
    }

    /// Returns how long a client has to send the head of a request.
    #[cfg(all(test, feature = "config", any(feature = "http1", feature = "tls")))]
    pub(crate) fn header_read_timeout(&self) -> Limit<Duration> {
        self.header_read_timeout
    }

    /// Returns whether the `Host` header of HTTP/1.x requests is validated.
    #[cfg(all(test, feature = "config", feature = "http1"))]
    pub(crate) fn host_validation(&self) -> bool {
        self.host_validation
    }

    /// Replaces the host and/or the port of the current address, keeping whichever half
    /// is [`None`].
    ///
    /// # Errors
    /// Returns an `io::Error` if the resulting address cannot be understood.
    #[cfg(feature = "config")]
    pub(crate) fn rebind(mut self, host: Option<&str>, port: Option<u16>) -> io::Result<Self> {
        self.connection = std::mem::take(&mut self.connection).rebind(host, port)?;
        Ok(self)
    }

    /// Binds the `App` to the specified `socket` address.
    ///
    /// The address is accepted in the same grammar [`tokio::net::TcpListener::bind`] accepts:
    /// an IPv4 or IPv6 socket address literal, or a host name and a port. Host names are
    /// resolved when the server starts; if a name resolves to several addresses, the first
    /// one that can be bound is used.
    ///
    /// An address that cannot be understood or resolved is **not** replaced by a default one -
    /// it is reported as an `io::Error` from [`App::run`]; [`App::run_blocking`] logs it and
    /// starts no server.
    ///
    ///# Examples
    /// ```no_run
    ///use volga::App;
    ///
    ///let app = App::new().bind("127.0.0.1:7878");
    ///let app = App::new().bind("[::1]:7878");
    ///let app = App::new().bind("::1:7878");
    ///let app = App::new().bind("localhost:7878");
    ///let app = App::new().bind(([127,0,0,1], 7878));
    /// ```
    pub fn bind<S: Into<Connection>>(mut self, socket: S) -> Self {
        self.connection = socket.into();
        self
    }

    /// Sets a specific HTTP request body limit (in bytes)
    ///
    /// It applies to every route that sets no limit of its own: a route group or a route
    /// takes another one with [`RouteGroup::with_body_limit`](crate::routing::RouteGroup::with_body_limit)
    /// and [`Route::with_body_limit`](crate::routing::Route::with_body_limit), the most
    /// specific limit winning. A request whose body goes over the limit is answered
    /// `413 Content Too Large` as the handler reads it, and one whose `Content-Length`
    /// already says it won't fit is answered before any of it is read.
    ///
    /// # Parameters
    /// - `Limit::Default` - use the framework default (5 MB)
    /// - `Limit::Limited(n)` - enforce an explicit limit
    /// - `Limit::Unlimited` - disables the body size check completely
    ///
    /// Default: 5 MB
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, Limit};
    ///
    /// let app = App::new().with_body_limit(Limit::Limited(1024 * 1024));
    /// ```
    pub fn with_body_limit(mut self, limit: Limit<usize>) -> Self {
        self.body_limit = limit.into();
        self
    }

    /// Disables a request body limit
    ///
    /// A route group or a route can still set a limit of its own.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().without_body_limit();
    /// ```
    pub fn without_body_limit(mut self) -> Self {
        self.body_limit = RequestBodyLimit::Disabled;
        self
    }

    /// Enables `TCP_NODELAY` on accepted connections, which disables Nagle's algorithm.
    ///
    /// With the option set, a segment is sent as soon as there is data for it, however
    /// little. Without it, the kernel holds back a small write while an earlier one is not
    /// yet acknowledged, so an SSE event, a streamed chunk or a WebSocket frame can wait for
    /// the peer's delayed ACK - up to about 40 ms on Linux.
    ///
    /// On Linux, Android and Apple platforms [`App::run`] sets the option on the listener it
    /// binds, before the listener starts to listen, and the connections it accepts inherit it.
    /// Elsewhere, and on a listener passed to [`App::run_with_listener`] or
    /// [`App::run_with_std_listener`], where connections may already be waiting, it is set on
    /// each accepted connection.
    ///
    /// Default: *enabled*. See [`App::without_no_delay`] to turn it off.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_no_delay();
    /// ```
    pub fn with_no_delay(mut self) -> Self {
        self.no_delay = true;
        self
    }

    /// Disables `TCP_NODELAY` on accepted connections, which leaves Nagle's algorithm on.
    ///
    /// The kernel then coalesces small writes into fewer segments, at the price of the delay
    /// described in [`App::with_no_delay`].
    ///
    /// Default: `TCP_NODELAY` is *enabled*.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().without_no_delay();
    /// ```
    pub fn without_no_delay(mut self) -> Self {
        self.no_delay = false;
        self
    }

    /// Sets the length of the queue of connections that have completed the handshake and wait
    /// to be accepted on the listener [`App::run`] binds.
    ///
    /// Once the queue is full, the kernel drops new connections until the app accepts some
    /// of the waiting ones, and a client then retries its handshake after a second or more. A
    /// longer queue absorbs a larger burst of new connections; under a sustained overload it
    /// also keeps clients waiting longer before they give up.
    ///
    /// The kernel caps the value at its own limit: `net.core.somaxconn` on Linux (4096 since
    /// Linux 5.4) and `kern.ipc.somaxconn` on Apple platforms (128 by default).
    ///
    /// A listener passed to [`App::run_with_listener`] or [`App::run_with_std_listener`] keeps
    /// the queue it was given when it started to listen: set it where the listener is created.
    ///
    /// Default: 1024
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_backlog(4096);
    /// ```
    pub fn with_backlog(mut self, backlog: u32) -> Self {
        self.backlog = backlog;
        self
    }

    /// Disables a welcome message on start
    ///
    /// Default (debug): *enabled*
    ///
    /// Default (release): *disabled*
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().without_greeter();
    /// ```
    pub fn without_greeter(mut self) -> Self {
        self.show_greeter = false;
        self
    }

    /// Enables a welcome message on start
    ///
    /// Default (debug): *enabled*
    ///
    /// Default (release): *disabled*
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_greeter();
    /// ```
    pub fn with_greeter(mut self) -> Self {
        self.show_greeter = true;
        self
    }

    /// Sets the maximum allowed size of the HTTP/2 header list.
    ///
    /// This limit controls the total size (in bytes) of all headers for a single HTTP/2 request.
    ///
    /// # Parameters
    /// - `Limit::Default` - uses the framework default (recommended)
    /// - `Limit::Limited(n)` - enforces an explicit upper bound
    /// - `Limit::Unlimited` - not allowed: an HTTP/2 header list always has a limit
    ///
    /// # Panics
    /// If `size` is `Limit::Unlimited`, or `Limit::Limited(n)` with `n` above `u32::MAX`.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, Limit};
    ///
    /// let app = App::new().with_max_header_list_size(Limit::Limited(16 * 1024));
    /// ```
    pub fn with_max_header_list_size(mut self, size: Limit<usize>) -> Self {
        self.max_header_size = match size {
            Limit::Limited(size) => {
                assert!(u32::try_from(size).is_ok(), "header limit too big");
                Limit::Limited(size)
            }

            Limit::Unlimited => {
                panic!(
                    "HTTP/2 max_header_list_size cannot be Unlimited; use Limit::Limited(u32) instead"
                );
            }

            Limit::Default => Limit::Default,
        };

        self
    }

    /// Sets the maximum allowed number of HTTP request headers.
    ///
    /// This limit is enforced in a protocol-aware manner:
    ///
    /// - For HTTP/1, the limit is applied by the HTTP/1 parser,
    ///   rejecting the request before it reaches application code.
    ///
    /// - For HTTP/2, the limit is validated after headers are decoded,
    ///   using a middleware check.
    ///
    /// When exceeded, the request is rejected with
    /// `431 Request Header Fields Too Large`.
    ///
    /// If not set, the framework relies on the underlying HTTP implementation
    /// defaults.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, Limit};
    ///
    /// let app = App::new().with_max_header_count(Limit::Limited(64));
    /// ```
    pub fn with_max_header_count(mut self, count: Limit<usize>) -> Self {
        self.max_header_count = count;
        self
    }

    /// Sets the maximum number of concurrent TCP connections.
    ///
    /// This limit is applied at the transport level and acts as a
    /// fail-fast mechanism to protect the server under a high load.
    ///
    /// - `Default`: No explicit limit is enforced.
    /// - `Limited(n)`: At most `n` concurrent connections are allowed.
    /// - `Unlimited`: Disables connection limiting entirely.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, Limit};
    ///
    /// let app = App::new().with_max_connections(Limit::Limited(10_000));
    /// ```
    pub fn with_max_connections(mut self, count: Limit<usize>) -> Self {
        self.max_connections = count;
        self
    }

    /// Sets how long a client has to send the head of a request - the request line and the
    /// headers - before its connection is closed.
    ///
    /// Without it, a client sending its headers a byte at a time holds a connection for as
    /// long as it likes, and enough of them take every permit of
    /// [`with_max_connections`](Self::with_max_connections).
    ///
    /// The timer runs from the moment the server starts waiting for a request, so it also
    /// closes an HTTP/1 keep-alive connection that stays idle that long between requests. It
    /// does not run while a handler works or a body is read.
    ///
    /// The same timeout bounds what comes before the head: the TLS handshake, and the first
    /// bytes of a connection where the server tells HTTP/1 from HTTP/2 by them - with both
    /// protocols enabled, or with WebSockets - or waits for the HTTP/2 preface. Each of these
    /// steps has the whole timeout. Past its preface an HTTP/2 connection is not timed: its
    /// requests are frames on a connection that has already been set up.
    ///
    /// The timeout costs about 280 ns per request: 2.8% of the throughput of a plain-text
    /// HTTP/1 benchmark at a million requests a second, and a smaller share for handlers that
    /// do more work. A server behind a proxy that bounds slow clients itself, or one whose
    /// clients keep idle connections open for longer, can turn it off with `Limit::Unlimited`.
    ///
    /// Available with the `http1` or the `tls` feature. A server built with `http2` and
    /// `tls` but without `http1` applies it to the TLS handshake and the HTTP/2 preface.
    ///
    /// - `Limit::Default` - 30 seconds.
    /// - `Limit::Limited(timeout)` - the given timeout. **Panics** if it is zero, which would
    ///   close every connection whose head has not arrived with the first read.
    /// - `Limit::Unlimited` - no timeout.
    ///
    /// # Example
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::{App, Limit};
    ///
    /// let app = App::new().with_header_read_timeout(Limit::Limited(Duration::from_secs(10)));
    /// ```
    #[cfg(any(feature = "http1", feature = "tls"))]
    pub fn with_header_read_timeout(mut self, timeout: Limit<Duration>) -> Self {
        if let Limit::Limited(timeout) = timeout {
            assert!(
                !timeout.is_zero(),
                "header read timeout cannot be zero; use Limit::Unlimited to disable it"
            );
        }

        self.header_read_timeout = timeout;
        self
    }

    /// Enables the validation of the `Host` header of HTTP/1.x requests.
    ///
    /// As RFC 9112 Section 3.2 requires, the server answers `400 Bad Request`, before any
    /// middleware or handler runs, to:
    ///
    /// - an HTTP/1.1 request without `Host`;
    /// - a request with more than one `Host` header;
    /// - a request whose `Host` is empty or holds a byte that `uri-host [ ":" port ]` cannot
    ///   hold, such as a userinfo (`user@`), a path, whitespace or a non-ASCII byte.
    ///
    /// The value is not checked when the request target names its own authority
    /// (`GET http://example.com/ HTTP/1.1`, or the target of `CONNECT`), which takes
    /// precedence over `Host`. An HTTP/1.0 request may come without `Host`.
    ///
    /// HTTP/2 requests carry the authority as a pseudo-header and are not affected.
    ///
    /// Default: *enabled*. See [`App::without_host_validation`] to turn it off.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_host_validation();
    /// ```
    #[cfg(feature = "http1")]
    pub fn with_host_validation(mut self) -> Self {
        self.host_validation = true;
        self
    }

    /// Disables the validation of the `Host` header of HTTP/1.x requests.
    ///
    /// Requests without `Host`, with more than one `Host` header or with an invalid one then
    /// reach the application as they are. Turn it off only for clients that cannot be fixed
    /// and only behind a proxy that does not depend on `Host` itself: a cache or a proxy that
    /// reads one of two `Host` headers while the application reads the other is the reason
    /// the check exists. The `Header<Host>` extractor reads the first of several values.
    ///
    /// Default: *enabled*. See [`App::with_host_validation`] for what is checked.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().without_host_validation();
    /// ```
    #[cfg(feature = "http1")]
    pub fn without_host_validation(mut self) -> Self {
        self.host_validation = false;
        self
    }

    /// Starts the [`App`] with its own Tokio runtime.
    ///
    /// This method is intended for simple use cases where you don't already have a Tokio runtime setup.
    /// Internally, it creates and runs a multi-threaded Tokio runtime to execute the application.
    ///
    /// **Note:** This method **must not** be called from within an existing Tokio runtime
    /// (e.g., inside an `#[tokio::main]` async function), or it will panic.
    /// If you are already using Tokio in your application, use [`App::run`] instead.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    ///  let app = App::new().bind("127.0.0.1:7878");
    ///  app.run_blocking();
    /// ```
    pub fn run_blocking(self) {
        let Some(runtime) = create_tokio_runtime() else {
            return;
        };

        runtime.block_on(async {
            if let Err(err) = self.run().await {
                #[cfg(feature = "tracing")]
                tracing::error!("failed to run the server: {err:#}");
                #[cfg(not(feature = "tracing"))]
                eprintln!("failed to run the server: {err:#}");
            }
        });
    }

    /// Starts the [`App`] using the custom [`std::net::TcpListener`] with its own Tokio runtime.
    ///
    /// This method is intended for simple use cases where you don't already have a Tokio runtime setup.
    /// Internally, it creates and runs a multi-threaded Tokio runtime to execute the application.
    ///
    /// **Note:** This method **must not** be called from within an existing Tokio runtime
    /// (e.g., inside an `#[tokio::main]` async function), or it will panic.
    /// If you are already using Tokio in your application, use [`App::run`] instead.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    /// use std::net::TcpListener;
    /// # fn docs() -> std::io::Result<()> {
    /// let app = App::new();
    /// let listener = TcpListener::bind("localhost:7878")?;
    ///
    /// app.run_blocking_with_std_listener(listener);
    /// # Ok(())
    /// # }
    /// ```
    pub fn run_blocking_with_std_listener(self, tcp_listener: std::net::TcpListener) {
        let Some(runtime) = create_tokio_runtime() else {
            return;
        };

        runtime.block_on(async {
            if let Err(err) = self.run_with_std_listener(tcp_listener).await {
                #[cfg(feature = "tracing")]
                tracing::error!("failed to run the server: {err:#}");
                #[cfg(not(feature = "tracing"))]
                eprintln!("failed to run the server: {err:#}");
            }
        });
    }

    /// Runs the [`App`] using the current asynchronous runtime.
    ///
    /// This method must be called inside an existing asynchronous context,
    /// typically from within a function annotated with `#[tokio::main]` or a manually started runtime.
    ///
    /// Unlike [`App::run_blocking`], this method does **not** create a runtime.
    /// It gives you full control over runtime configuration, task execution, and integration
    /// with other async components.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// #[tokio::main]
    /// async fn main() -> std::io::Result<()> {
    ///     let app = App::new().bind("127.0.0.1:7878");
    ///     app.run().await
    /// }
    /// ```
    ///
    /// # Errors
    /// Returns an `io::Error` if the server fails to start or encounters a fatal error.
    pub async fn run(self) -> io::Result<()> {
        let (tcp_listener, no_delay) = self.connection.bind(self.backlog, self.no_delay).await?;
        self.run_internal(tcp_listener, no_delay).await
    }

    /// Runs the [`App`] using the custom [`tokio::net::TcpListener`] in the current asynchronous runtime.
    ///
    /// The listener is used as it is: its backlog, socket options and address stay as the
    /// code that created it set them, so [`App::bind`] and [`App::with_backlog`] do not apply.
    /// `TCP_NODELAY` is set on each connection it accepts, see [`App::with_no_delay`].
    ///
    /// This method must be called inside an existing asynchronous context,
    /// typically from within a function annotated with `#[tokio::main]` or a manually started runtime.
    ///
    /// Unlike [`App::run_blocking`], this method does **not** create a runtime.
    /// It gives you full control over runtime configuration, task execution, and integration
    /// with other async components.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    /// use tokio::net::TcpListener;
    ///
    /// #[tokio::main]
    /// async fn main() -> std::io::Result<()> {
    ///     let app = App::new();
    ///
    ///     let listener = TcpListener::bind("localhost:7878").await?;
    ///     
    ///     app.run_with_listener(listener).await
    /// }
    /// ```
    ///
    /// # Errors
    /// Returns an `io::Error` if the server fails to start or encounters a fatal error.
    pub fn run_with_listener(
        self,
        tcp_listener: TcpListener,
    ) -> impl Future<Output = io::Result<()>> {
        // Connections may already wait in the backlog of a listener the app is handed, and
        // those do not take an option set on it now, so each one is given it
        let no_delay = Some(self.no_delay);
        self.run_internal(tcp_listener, no_delay)
    }

    /// Runs the [`App`] using the custom [`std::net::TcpListener`] in the current asynchronous runtime.
    ///
    /// As with [`App::run_with_listener`], the listener is used as it is, and only switched to
    /// non-blocking mode: [`App::bind`] and [`App::with_backlog`] do not apply to it.
    ///
    /// This method must be called inside an existing asynchronous context,
    /// typically from within a function annotated with `#[tokio::main]` or a manually started runtime.
    ///
    /// Unlike [`App::run_blocking`], this method does **not** create a runtime.
    /// It gives you full control over runtime configuration, task execution, and integration
    /// with other async components.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    /// use std::net::TcpListener;
    ///
    /// #[tokio::main]
    /// async fn main() -> std::io::Result<()> {
    ///     let app = App::new();
    ///
    ///     let listener = TcpListener::bind("localhost:7878")?;
    ///     
    ///     app.run_with_std_listener(listener).await
    /// }
    /// ```
    ///
    /// # Errors
    /// Returns an `io::Error` if the server fails to start or encounters a fatal error.
    pub async fn run_with_std_listener(
        self,
        tcp_listener: std::net::TcpListener,
    ) -> io::Result<()> {
        tcp_listener.set_nonblocking(true)?;
        let tcp_listener = TcpListener::from_std(tcp_listener)?;
        // As in `run_with_listener`: each connection is given the option
        let no_delay = Some(self.no_delay);
        self.run_internal(tcp_listener, no_delay).await
    }

    /// `no_delay` is the value of `TCP_NODELAY` each accepted connection is given, `None` when
    /// the listener had it before it started to listen and every connection inherits it.
    #[inline]
    async fn run_internal(
        mut self,
        tcp_listener: TcpListener,
        no_delay: Option<bool>,
    ) -> io::Result<()> {
        #[cfg(all(debug_assertions, feature = "openapi"))]
        if self.openapi.is_configure_but_not_exposed() {
            #[cfg(feature = "tracing")]
            tracing::warn!("{}", crate::openapi::OPEN_API_NOT_EXPOSED_WARN);
            #[cfg(not(feature = "tracing"))]
            eprintln!("{}", crate::openapi::OPEN_API_NOT_EXPOSED_WARN);
        }

        #[cfg(all(debug_assertions, feature = "openapi"))]
        for (catch_all, by, docs) in self.openapi.undescribed_catch_alls() {
            let message = crate::openapi::undescribed_catch_all_warning(catch_all, by, &docs);
            #[cfg(feature = "tracing")]
            tracing::warn!("{message}");
            #[cfg(not(feature = "tracing"))]
            eprintln!("{message}");
        }

        #[cfg(all(debug_assertions, feature = "openapi"))]
        for (route, template, docs) in self.openapi.renamed_routes() {
            let message = crate::openapi::renamed_route_warning(route, template, &docs);
            #[cfg(feature = "tracing")]
            tracing::warn!("{message}");
            #[cfg(not(feature = "tracing"))]
            eprintln!("{message}");
        }

        #[cfg(all(debug_assertions, feature = "openapi"))]
        for (route, input) in self.openapi.undescribed_inputs() {
            let message = crate::openapi::undescribed_input_warning(route, input);
            #[cfg(feature = "tracing")]
            tracing::warn!("{message}");
            #[cfg(not(feature = "tracing"))]
            eprintln!("{message}");
        }

        let socket = tcp_listener.local_addr()?;

        // Built here, where the app is still whole, and said further down. The greeter and
        // the `listening on` line beside it are what an operator - and a readiness check
        // tailing the log - read as "the server is up", which an app that is about to
        // refuse to start has no business saying
        let welcome = self.welcome(socket);

        #[cfg(all(feature = "tls", feature = "tracing"))]
        let serves_tls = self.tls_config.is_some();

        let (shutdown_tx, shutdown_rx) = watch::channel::<()>(());
        let shutdown_tx = Arc::new(shutdown_tx);

        // What the background tasks below need, taken out of the app before it is converted
        // into the instance they run alongside
        let triggers = std::mem::take(&mut self.shutdown_triggers).0;
        // Every source of a shutdown cancels this handle's token, and requests extract it,
        // so an app that was not given one gets one here
        let shutdown_handle = self
            .shutdown_handle
            .get_or_insert_with(ShutdownHandle::new)
            .clone();
        let shutdown_timeout = self.shutdown_timeout;

        #[cfg(feature = "tls")]
        let redirection_config = self
            .tls_config
            .as_ref()
            .map(|config| config.https_redirection_config);

        let active_connections = self.active_connections();

        // Everything that can refuse to start is settled here - a dependency graph that does
        // not resolve, a TLS key that does not load - and nothing is spawned or bound until
        // it has. An app that does not start leaves no task of its own running and no second
        // port taken, so a caller that handles the error and tries again finds them free
        let app_instance: Arc<AppEnv> = Arc::new(self.try_into()?);

        // Nothing is left that can refuse to start, so the server can be announced
        if let Some(welcome) = welcome {
            print!("{welcome}");
        }

        #[cfg(feature = "tracing")]
        {
            #[cfg(feature = "tls")]
            if serves_tls {
                tracing::info!("listening on: https://{socket}")
            } else {
                tracing::info!("listening on: http://{socket}")
            };
            #[cfg(not(feature = "tls"))]
            tracing::info!("listening on: http://{socket}");
        }

        // Spawn any async triggers registered via `App::shutdown_on`.
        // Each trigger cancels the handle's token when it resolves, and
        // exits early if another arm cancels the token first - otherwise
        // an unresolved watchdog future would leak its task after shutdown.
        for trigger in triggers {
            let token = shutdown_handle.token();
            tokio::spawn(async move {
                tokio::select! {
                    _ = trigger => token.cancel(),
                    _ = token.cancelled() => {}
                }
            });
        }

        Self::shutdown_signal(shutdown_rx, shutdown_handle);

        #[cfg(feature = "tls")]
        let redirection = redirection_config
            .filter(|config| config.enabled)
            .map(|config| {
                Self::run_https_redirection_middleware(
                    socket,
                    config.http_port,
                    shutdown_tx.clone(),
                    shutdown_timeout,
                )
            });

        // Spawn hot-reload background task if requested.
        // The task selects on shutdown_tx.closed() so it terminates cleanly.
        #[cfg(feature = "config")]
        if let Some(config) = &app_instance.config {
            crate::config::processing::spawn_reload(config, Arc::clone(&shutdown_tx));
        }

        // The accept loop owns the graceful shutdown itself rather than the shared environment:
        // taking it back must not depend on who holds a reference to the environment at that
        // moment - a request in flight does, for as long as its handler runs
        let graceful_shutdown = GracefulShutdown::new();
        // Cancelled when the shutdown runs out of time. Every connection's token is a child of
        // it, and so is every request's `CancellationToken`, which is the connection's
        let force_close = CancellationToken::new();

        loop {
            let (stream, _) = tokio::select! {
                Ok(connection) = tcp_listener.accept() => connection,
                _ = shutdown_tx.closed() => break,
            };

            let permit = match active_connections.as_ref() {
                Some(sem) => match sem.clone().try_acquire_owned() {
                    Ok(p) => Some(p),
                    Err(_) => {
                        #[cfg(feature = "tracing")]
                        tracing::warn!(
                            "incoming connection rejected: max_connections limit reached"
                        );
                        drop(stream);
                        continue;
                    }
                },
                None => None,
            };

            if let Some(no_delay) = no_delay
                && let Err(_err) = stream.set_nodelay(no_delay)
            {
                #[cfg(feature = "tracing")]
                tracing::warn!("failed to set TCP_NODELAY on incoming connection: {_err:#}");
            }

            let instance = Arc::downgrade(&app_instance);
            // Subscribed here rather than in the spawned task, so a connection accepted just
            // before the loop breaks is still waited for, even if its task has not run yet
            let watcher = graceful_shutdown.watcher();
            // Hyper lets go of `watcher` once it is done with the connection, which is before
            // the connection lingers - see `LingeringStream`. This one is never handed to hyper
            // and is held until the task ends, so the shutdown waits for a socket that is still
            // lingering too, rather than returning from `run` with it open: a runtime dropped
            // right after `run` would cut it off with the body still arriving
            let lingering = graceful_shutdown.watcher();
            #[cfg(feature = "tls")]
            let shutdown_tx = Arc::clone(&shutdown_tx);
            // Two tokens, because cancellation only flows from parent to child. `closed` is the
            // server's alone and tells this task to drop the connection; the requests get a child
            // of it, so a forced close reaches them, while a handler cancelling its own token -
            // which it can - notifies the clones of that token and closes nothing. Selecting on
            // a token of the connection's own, rather than on `force_close`, also keeps the
            // waiter off the token every connection shares
            let closed = force_close.child_token();
            let cancellation_token = closed.child_token();

            tokio::spawn(async move {
                let _permit = permit;
                let _lingering = lingering;
                tokio::select! {
                    _ = Self::handle_connection(
                        stream,
                        instance,
                        watcher,
                        cancellation_token,
                        #[cfg(feature = "tls")]
                        shutdown_tx,
                    ) => {},
                    _ = closed.cancelled() => {},
                }
            });
        }

        drop(tcp_listener);

        Self::wait_for_connections(graceful_shutdown, shutdown_timeout, &force_close).await;

        // The redirection listener stops on the same signal and drains its connections in
        // parallel with the ones above, under the same timeout, so this adds no wait of its own
        // unless one of its connections outlasted all of the server's
        #[cfg(feature = "tls")]
        if let Some(redirection) = redirection
            && let Err(_err) = redirection.await
        {
            #[cfg(feature = "tracing")]
            tracing::error!("HTTPS redirection listener failed: {_err:#}");
        }

        // The environment - and the services it owns, singletons among them - is released
        // here, unless something a handler spawned outlived its connection and still holds it
        drop(app_instance);
        Ok(())
    }

    /// Signals every watched connection to finish what it is serving and close, then waits
    /// until they have, closing the ones still open once `timeout` runs out
    #[inline]
    async fn wait_for_connections(
        graceful_shutdown: GracefulShutdown,
        timeout: Duration,
        force_close: &CancellationToken,
    ) {
        let _drained = drain_connections(graceful_shutdown, timeout, force_close).await;

        #[cfg(feature = "tracing")]
        if _drained {
            tracing::info!("shutting down the server...");
        } else {
            tracing::warn!(
                "connections still open after {timeout:?} of the shutdown have been closed"
            );
        }
    }

    #[inline]
    fn active_connections(&self) -> Option<Arc<Semaphore>> {
        match self.max_connections {
            Limit::Limited(n) => Some(Arc::new(Semaphore::new(n))),
            _ => None,
        }
    }

    #[inline]
    fn shutdown_signal(shutdown_rx: watch::Receiver<()>, handle: ShutdownHandle) {
        let token = handle.token();

        // OS signal listener - spawned as its own task so it lives
        // independently of the manual-shutdown path. Tokio's process-wide
        // signal handlers are installed on first poll and never removed
        // (see `tokio::signal::ctrl_c` docs), so dropping the polled
        // signal future when the manual-shutdown path wins would leave
        // future SIGINT/SIGTERM with no Volga listener. Keeping the
        // listener alive ensures the next signal is still consumed and
        // (idempotently) cancels the shared token.
        let os_token = token.clone();
        tokio::spawn(async move {
            if let Err(_err) = Self::wait_for_shutdown_signal().await {
                #[cfg(feature = "tracing")]
                tracing::error!("unable to listen for shutdown signal: {_err:#}");
            }
            os_token.cancel();
        });

        // Watch the shared token: any source (OS signal, `ShutdownHandle`,
        // or `App::shutdown_on` trigger) cancels it, and we then drop
        // `shutdown_rx` to start the accept loop's drain.
        tokio::spawn(async move {
            token.cancelled_owned().await;
            #[cfg(feature = "tracing")]
            tracing::trace!("shutdown signal received, not accepting new requests");
            drop(shutdown_rx);
        });
    }

    #[inline]
    async fn wait_for_shutdown_signal() -> io::Result<()> {
        #[cfg(unix)]
        {
            let mut terminate = unix_signal(SignalKind::terminate())?;

            tokio::select! {
                result = signal::ctrl_c() => result,
                _ = terminate.recv() => Ok(()),
            }
        }

        #[cfg(not(unix))]
        {
            #[cfg(windows)]
            {
                let mut ctrl_break = windows::ctrl_break()?;
                let mut ctrl_close = windows::ctrl_close()?;
                let mut ctrl_shutdown = windows::ctrl_shutdown()?;

                tokio::select! {
                    result = signal::ctrl_c() => result,
                    _ = ctrl_break.recv() => Ok(()),
                    _ = ctrl_close.recv() => Ok(()),
                    _ = ctrl_shutdown.recv() => Ok(()),
                }
            }

            #[cfg(not(windows))]
            {
                signal::ctrl_c().await
            }
        }
    }

    #[inline]
    async fn handle_connection(
        stream: TcpStream,
        app_instance: Weak<AppEnv>,
        watcher: Watcher,
        cancellation_token: CancellationToken,
        #[cfg(feature = "tls")] shutdown_tx: Arc<watch::Sender<()>>,
    ) {
        let peer_addr = match stream.peer_addr() {
            Ok(addr) => addr,
            Err(_err) => {
                #[cfg(feature = "tracing")]
                tracing::error!("failed to get peer address: {_err:#}");
                return;
            }
        };

        // A connection the server ends while the client may still be sending - a body answered
        // without being read to the end - is not closed on the response: see `LingeringStream`
        let (stream, linger) = LingeringStream::new(stream);

        #[cfg(not(feature = "tls"))]
        Server::new(stream, peer_addr)
            .serve(app_instance, watcher, cancellation_token)
            .await;

        #[cfg(feature = "tls")]
        if let Some((acceptor, handshake_timeout)) = app_instance.upgrade().and_then(|app| {
            app.acceptor()
                .map(|acceptor| (acceptor, app.header_read_timeout))
        }) {
            // The watcher is held from the moment the connection was accepted, and a handshake
            // is not a connection hyper can be told to wind down. One still in progress when
            // the accept loop breaks has sent no request yet, so it is dropped rather than
            // waited for - otherwise a client that never finishes it holds up the shutdown.
            // A client that never finishes it holds a connection the same way a client that
            // never finishes the head of a request does, so the header read timeout bounds it
            let result = tokio::select! {
                result = within(handshake_timeout, acceptor.accept(stream)) => result,
                _ = shutdown_tx.closed() => return,
            };

            let stream = match result {
                Ok(tls_stream) => tls_stream,
                Err(_err) => {
                    #[cfg(feature = "tracing")]
                    if _err.kind() == io::ErrorKind::TimedOut {
                        tracing::debug!("tls handshake timed out");
                    } else {
                        tracing::error!("failed to perform tls handshake: {_err:#}");
                    }
                    return;
                }
            };
            Server::new(stream, peer_addr)
                .serve(app_instance, watcher, cancellation_token)
                .await;
        } else {
            Server::new(stream, peer_addr)
                .serve(app_instance, watcher, cancellation_token)
                .await;
        };

        linger.close().await;
    }
}

/// Awaits `io`, failing with [`io::ErrorKind::TimedOut`] if it takes longer than `timeout`
#[cfg(feature = "tls")]
async fn within<T>(
    timeout: Option<Duration>,
    io: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    let Some(timeout) = timeout else {
        return io.await;
    };

    tokio::time::timeout(timeout, io)
        .await
        .unwrap_or_else(|_| Err(io::Error::new(io::ErrorKind::TimedOut, "timed out")))
}

#[inline]
fn create_tokio_runtime() -> Option<tokio::runtime::Runtime> {
    if tokio::runtime::Handle::try_current().is_ok() {
        panic!(
            "`App::run_blocking()` cannot be called inside an existing Tokio runtime. Use `run().await` instead."
        );
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            #[cfg(feature = "tracing")]
            tracing::error!("failed to start the runtime: {err:#}");
            #[cfg(not(feature = "tracing"))]
            eprintln!("failed to start the runtime: {err:#}");
            return None;
        }
    };

    Some(runtime)
}

#[cfg(test)]
mod tests {
    use crate::http::request::request_body_limit::RequestBodyLimit;
    use crate::{App, Limit};
    use std::time::Duration;

    #[test]
    fn it_creates_app_with_default_socket() {
        let app = App::new();

        #[cfg(target_os = "windows")]
        assert_eq!(app.connection.to_string(), "127.0.0.1:7878");
        #[cfg(not(target_os = "windows"))]
        assert_eq!(app.connection.to_string(), "0.0.0.0:7878");
    }

    #[test]
    fn it_sets_default_shutdown_timeout() {
        let app = App::new();

        assert_eq!(app.shutdown_timeout, std::time::Duration::from_secs(10));
    }

    #[cfg(any(feature = "http1", feature = "tls"))]
    #[test]
    fn it_uses_default_header_read_timeout() {
        let app = App::new();

        assert_eq!(app.header_read_timeout, Limit::Default);
    }

    #[cfg(any(feature = "http1", feature = "tls"))]
    #[test]
    fn it_sets_header_read_timeout() {
        let app = App::new().with_header_read_timeout(Limit::Limited(Duration::from_secs(5)));

        assert_eq!(
            app.header_read_timeout,
            Limit::Limited(Duration::from_secs(5))
        );
    }

    #[cfg(any(feature = "http1", feature = "tls"))]
    #[test]
    fn it_disables_header_read_timeout() {
        let app = App::new().with_header_read_timeout(Limit::Unlimited);

        assert_eq!(app.header_read_timeout, Limit::Unlimited);
    }

    #[cfg(any(feature = "http1", feature = "tls"))]
    #[test]
    #[should_panic(expected = "header read timeout cannot be zero")]
    fn it_panics_on_zero_header_read_timeout() {
        let _ = App::new().with_header_read_timeout(Limit::Limited(Duration::ZERO));
    }

    #[test]
    fn it_sets_shutdown_timeout() {
        let app = App::new().with_shutdown_timeout(Duration::from_millis(250));

        assert_eq!(app.shutdown_timeout, Duration::from_millis(250));
    }

    #[test]
    fn it_binds_app_to_socket() {
        let app = App::new().bind("127.0.0.1:5001");

        assert_eq!(app.connection.to_string(), "127.0.0.1:5001");
    }

    #[test]
    fn it_binds_app_to_host_name() {
        let app = App::new().bind("localhost:5001");

        assert_eq!(app.connection.to_string(), "localhost:5001");
    }

    #[test]
    fn it_sets_default_body_limit() {
        let app = App::new();
        let RequestBodyLimit::Enabled(limit) = app.body_limit else {
            unreachable!()
        };

        assert_eq!(limit, 5242880)
    }

    #[test]
    fn it_sets_body_limit() {
        let app = App::new().with_body_limit(Limit::Limited(10));
        let RequestBodyLimit::Enabled(limit) = app.body_limit else {
            unreachable!()
        };

        assert_eq!(limit, 10)
    }

    #[test]
    fn it_disables_body_limit() {
        let app = App::new().without_body_limit();

        let RequestBodyLimit::Disabled = app.body_limit else {
            panic!()
        };
    }

    #[test]
    fn it_enables_no_delay_by_default() {
        assert!(App::new().no_delay);
    }

    #[test]
    fn it_disables_no_delay() {
        assert!(!App::new().without_no_delay().no_delay);
    }

    #[test]
    fn it_enables_no_delay_again() {
        assert!(App::new().without_no_delay().with_no_delay().no_delay);
    }

    #[test]
    #[cfg(feature = "http1")]
    fn it_enables_host_validation_by_default() {
        assert!(App::new().host_validation);
    }

    #[test]
    #[cfg(feature = "http1")]
    fn it_disables_host_validation() {
        assert!(!App::new().without_host_validation().host_validation);
    }

    #[test]
    #[cfg(feature = "http1")]
    fn it_enables_host_validation_again() {
        assert!(
            App::new()
                .without_host_validation()
                .with_host_validation()
                .host_validation
        );
    }

    #[test]
    fn it_uses_default_backlog() {
        assert_eq!(App::new().backlog, 1024);
    }

    #[test]
    fn it_sets_backlog() {
        assert_eq!(App::new().with_backlog(4096).backlog, 4096);
    }

    #[test]
    fn it_sets_max_headers_size_limit() {
        let app = App::new().with_max_header_list_size(Limit::Limited(1024));
        let Limit::Limited(limit) = app.max_header_size else {
            unreachable!()
        };

        assert_eq!(limit, 1024)
    }

    #[test]
    #[should_panic]
    fn it_panics_on_unlimited() {
        App::new().with_max_header_list_size(Limit::Unlimited);
    }

    #[test]
    #[should_panic]
    fn it_panics_on_large_value() {
        App::new().with_max_header_list_size(Limit::Limited(usize::MAX));
    }

    #[test]
    fn it_sets_max_headers_count_limit() {
        let app = App::new().with_max_header_count(Limit::Limited(10));
        let Limit::Limited(limit) = app.max_header_count else {
            unreachable!()
        };

        assert_eq!(limit, 10)
    }

    #[test]
    fn it_sets_max_connections_limit() {
        let app = App::new().with_max_connections(Limit::Limited(1000));
        let Limit::Limited(limit) = app.max_connections else {
            unreachable!()
        };

        assert_eq!(limit, 1000)
    }
}
