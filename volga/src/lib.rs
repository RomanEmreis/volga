//! # Volga
//!
//! A fast, explicit web framework for Rust, built on [Tokio](https://tokio.rs/) and
//! [hyper](https://hyper.rs/).
//!
//! - HTTP/1 and HTTP/2, WebSockets (over HTTP/2 too), streaming responses and Server-Sent Events
//! - Explicit routing: route groups, typed path parameters, catch-all segments
//! - Async and synchronous handlers, composable middleware
//! - Typed request extraction with validation, dependency injection without derive macros
//! - Full Tokio compatibility, stable Rust 1.90+
//!
//! The [tutorial](https://romanemreis.github.io/volga-docs/) covers each topic, and the
//! [examples](https://github.com/RomanEmreis/volga/tree/main/examples) show them in runnable apps.
//!
//! ## Example
//! ```no_run
//! use volga::{App, ok};
//!
//! #[tokio::main]
//! async fn main() -> std::io::Result<()> {
//!     let mut app = App::new();
//!
//!     app.map_get("/hello/{name}", |name: String| ok!("Hello {name}!"));
//!
//!     app.run().await
//! }
//! ```
//!
//! `name` is read from the path by its type, and a handler with nothing to await returns its
//! response directly. An `async` handler is mapped the same way.
//!
//! ## Feature flags
//!
//! Only `http1` is on by default; everything else is opt-in. At least one of `http1` and `http2`
//! has to be on.
//!
//! | Feature | Enables |
//! |---|---|
//! | `http1` | HTTP/1.1 (default) |
//! | `http2` | HTTP/2 |
//! | `full` | Every feature below except `dev-cert`, `jwt-derive`, `macros` and `test` |
//! | `middleware` | The middleware pipeline: `wrap`, `with`, `attach`, `filter`, `map_ok`, `tap_req` |
//! | `di` | Dependency injection: the `Dc<T>` extractor, `add_singleton`, factories, slots |
//! | `config` | Configuration files in TOML or JSON: `Config<T>`, `with_config` |
//! | `openapi` | OpenAPI 3 documents, served with Swagger UI or Scalar |
//! | `tls` | TLS through `tokio-rustls`, with HSTS and HTTPS redirection |
//! | `dev-cert` | Self-signed development certificates |
//! | `ws` | WebSockets: `map_ws`, `map_conn`, `map_msg` |
//! | `basic-auth` | HTTP Basic authentication |
//! | `jwt-auth` | JWT bearer authentication; turns on `oauth` |
//! | `auth` | `basic-auth` and `jwt-auth` |
//! | `jwt-derive` | `#[derive(Claims)]`; `jwt-auth-full` and `auth-full` add it to `jwt-auth` and `auth` |
//! | `oauth` | The OAuth 2.1/OIDC foundation: metadata documents and the handlers that serve them (RFC 8414, RFC 9728), error models, the `WWW-Authenticate` builder and parser |
//! | `oauth-client` | The OAuth 2.1/OIDC client; turns on `jwt-auth` |
//! | `cookie` | Cookies |
//! | `signed-cookie`, `private-cookie` | Signed and private (encrypted) cookies; `cookie-secure` turns on both, `cookie-full` all three |
//! | `compression-brotli`, `compression-gzip`, `compression-zstd` | Response compression; `compression-full` turns on all three |
//! | `decompression-brotli`, `decompression-gzip`, `decompression-zstd` | Request decompression; `decompression-full` turns on all three |
//! | `rate-limiting` | Rate limiting |
//! | `static-files` | Static file serving |
//! | `validation-derive` | `#[derive(Validate)]` |
//! | `multipart` | The `Multipart` extractor and multipart responses |
//! | `problem-details` | RFC 9457 problem details: `Problem`, `ProblemDetails` |
//! | `tracing` | Integration with the `tracing` crate |
//! | `uuid` | `uuid::Uuid` as a path parameter |
//! | `macros` | The `#[http_header]` attribute |
//! | `test` | Test utilities: `TestServer`, `TempFile` |

#[cfg(not(any(feature = "http1", feature = "http2")))]
compile_error!(
    "volga requires an HTTP transport: enable at least one of the `http1` or `http2` features"
);

mod server;

pub mod app;
#[cfg(any(feature = "basic-auth", feature = "jwt-auth", feature = "oauth"))]
pub mod auth;
#[cfg(feature = "config")]
pub mod config;

#[cfg(feature = "di")]
pub mod di;
pub mod error;
pub mod fs;
#[cfg(feature = "__fuzzing")]
#[doc(hidden)]
pub mod fuzzing;
pub mod headers;
pub mod http;
#[doc(hidden)]
pub mod json;
pub mod limits;
#[cfg(feature = "middleware")]
pub mod middleware;
#[cfg(feature = "openapi")]
pub mod openapi;
#[cfg(feature = "rate-limiting")]
pub mod rate_limiting;
#[cfg(any(test, feature = "test"))]
pub mod test;
#[cfg(feature = "tls")]
pub mod tls;
#[cfg(feature = "tracing")]
pub mod tracing;
pub mod utils;
pub mod validation;
#[cfg(feature = "ws")]
pub mod ws;

pub use crate::app::App;
pub use crate::app::shutdown::ShutdownHandle;
pub use crate::http::{
    BoxBody, HttpBody, HttpRequest, HttpResponse, HttpResult, UnsyncBoxBody, blocking,
    endpoints::args::{
        byte_stream::ByteStream,
        cancellation_token::CancellationToken,
        client_ip::ClientIp,
        file::File,
        form::Form,
        json::Json,
        path::{NamedPath, Path},
        query::Query,
    },
    marker,
    range::RangeRequest,
};

#[cfg(feature = "config")]
pub use config::{Config, ConfigBuilder};

#[cfg(feature = "middleware")]
pub use http::HttpRequestMut;

pub use limits::Limit;

#[allow(deprecated)]
pub use validation::ValidPath;
pub use validation::{Valid, ValidForm, ValidJson, ValidNamedPath, ValidQuery};

#[cfg(feature = "multipart")]
pub use {
    crate::http::endpoints::args::multipart, crate::http::endpoints::args::multipart::Multipart,
};

/// Route mapping helpers
pub mod routing {
    pub use crate::app::router::{Route, RouteGroup};
}

#[doc(hidden)]
pub use async_stream as __async_stream;
