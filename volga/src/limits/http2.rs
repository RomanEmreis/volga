//! HTTP/2 resource and backpressure limits.
//!
//! This module provides configuration for HTTP/2 resource usage
//! and backpressure management.
//!
//! [`Http2Limits`] allows you to safely control concurrency and memory
//! usage per connection.
//!
//! Defaults are chosen to be safe for most workloads.
//! Disabling limits ([`Limit::Unlimited`]) should only be done in
//! trusted environments.
//!
//! # Example
//!
//! ```no_run
//! use volga::{App, Limit};
//!
//! App::new()
//!     .with_http2_limits(|limits| limits
//!         .with_max_concurrent_streams(Limit::Limited(100))
//!         .with_max_frame_size(Limit::Unlimited));
//! ```

use super::Limit;
use crate::App;

/// HTTP/2 resource and backpressure limits.
///
/// These limits control protocol-level concurrency and memory usage
/// for HTTP/2 connections.
///
/// Defaults are inherited from the underlying transport implementation
/// and are suitable for most production workloads.
#[derive(Debug, Clone, Copy)]
pub struct Http2Limits {
    /// Maximum number of concurrent streams per connection.
    pub(crate) max_concurrent_streams: Limit<u32>,

    /// Maximum allowed HTTP/2 frame size.
    pub(crate) max_frame_size: Limit<u32>,

    /// Maximum number of pending reset streams.
    pub(crate) max_pending_reset_streams: Limit<usize>,

    /// Maximum number of local reset streams allowed before a `GOAWAY` will be sent.
    pub(crate) max_local_error_reset_streams: Limit<usize>,

    /// Maximum number of streams of a connection that run in the connection's own task.
    pub(crate) max_local_streams: Limit<usize>,
}

impl Default for Http2Limits {
    #[inline]
    fn default() -> Self {
        Self {
            max_concurrent_streams: Limit::Default,
            max_frame_size: Limit::Default,
            max_pending_reset_streams: Limit::Default,
            max_local_error_reset_streams: Limit::Default,
            max_local_streams: Limit::Default,
        }
    }
}

impl Http2Limits {
    /// Creates a new [`Http2Limits`] with default values
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the maximum number of concurrent streams per HTTP/2 connection.
    ///
    /// This controls how many simultaneous requests a client can open on a single
    /// HTTP/2 connection. Limiting streams helps prevent resource exhaustion
    /// under high load.
    ///
    /// # Parameters
    /// - `limit` - a [`Limit<u32>`] specifying how the limit is applied:
    ///   - `Limit::Default`: uses framework default (recommended)
    ///   - `Limit::Limited(n)`: enforces an explicit upper bound
    ///   - `Limit::Unlimited`: disables the limit entirely (warning: may allow unbounded concurrency)
    ///
    /// # Example
    /// ```no_run
    /// use volga::{limits::Http2Limits, Limit};
    ///
    /// let limits = Http2Limits::new()
    ///     .with_max_concurrent_streams(Limit::Limited(100));
    /// ```
    #[inline]
    pub fn with_max_concurrent_streams(mut self, limit: Limit<u32>) -> Self {
        self.max_concurrent_streams = limit;
        self
    }

    /// Sets the maximum allowed size of an HTTP/2 frame.
    ///
    /// Limits frame size to prevent memory blow-up from very large frames.
    ///
    /// # Parameters
    /// - `limit` - a [`Limit<u32>`]:
    ///   - `Limit::Default`: uses framework default
    ///   - `Limit::Limited(n)`: enforces an explicit upper bound
    ///   - `Limit::Unlimited`: disables the limit (warning: may increase memory usage)
    ///
    /// # Example
    /// ```no_run
    /// use volga::{limits::Http2Limits, Limit};
    ///
    /// let limits = Http2Limits::new()
    ///     .with_max_frame_size(Limit::Limited(16 * 1024));
    /// ```
    #[inline]
    pub fn with_max_frame_size(mut self, limit: Limit<u32>) -> Self {
        self.max_frame_size = limit;
        self
    }

    /// Sets the maximum number of pending reset streams.
    ///
    /// Controls how many reset streams may be pending per connection.
    /// Helps manage memory and backpressure for badly-behaved clients.
    ///
    /// # Parameters
    /// - `limit` - a [`Limit<usize>`]:
    ///   - `Limit::Default`: uses framework default
    ///   - `Limit::Limited(n)`: enforces an explicit upper bound
    ///   - `Limit::Unlimited`: disables the limit (warning: may increase memory usage)
    ///
    /// # Example
    /// ```no_run
    /// use volga::{limits::Http2Limits, Limit};
    ///
    /// let limits = Http2Limits::new()
    ///     .with_max_pending_reset_streams(Limit::Limited(1024));
    /// ```
    #[inline]
    pub fn with_max_pending_reset_streams(mut self, limit: Limit<usize>) -> Self {
        self.max_pending_reset_streams = limit;
        self
    }

    /// Sets the maximum number of local error reset streams per HTTP/2 connection.
    ///
    /// This limit controls how many streams can be reset due to local errors
    /// simultaneously. It helps prevent excessive memory usage and protects
    /// the server from badly-behaved clients.
    ///
    /// # Parameters
    /// - `limit` - a [`Limit<usize>`]:
    ///   - `Limit::Default`: uses framework default
    ///   - `Limit::Limited(n)`: enforces an explicit upper bound
    ///   - `Limit::Unlimited`: disables the limit (warning: may increase memory usage)
    ///
    /// # Example
    /// ```no_run
    /// use volga::{limits::Http2Limits, Limit};
    ///
    /// let limits = Http2Limits::new()
    ///     .with_max_local_error_reset_streams(Limit::Limited(1024));
    /// ```
    #[inline]
    pub fn with_max_local_error_reset_streams(mut self, limit: Limit<usize>) -> Self {
        self.max_local_error_reset_streams = limit;
        self
    }

    /// Sets how many streams of an HTTP/2 connection run in the connection's own task at a time.
    ///
    /// By default every stream of an HTTP/2 connection is a task of its own, which any worker of
    /// the runtime can pick up, so a response often wakes the connection from another thread. A
    /// stream kept in the connection's task is polled together with the connection instead: its
    /// frames are written without waking another thread, and the frames of several streams go
    /// out in one write. The runtime still spreads the load over its workers, a connection with
    /// its streams at a time, and a stream over the limit is spawned as a task of its own, so a
    /// connection that carries many streams at once still uses more than one core.
    ///
    /// HTTP/1 connections are not affected: a server that speaks both protocols tells a
    /// connection apart by its first bytes and serves HTTP/1 as it does with this off.
    ///
    /// **Experimental.** Off by default while it is tried in more setups; the default may change
    /// in a later release.
    ///
    /// # Recommendations
    ///
    /// - Turn it on where most of the traffic is HTTP/2 - browsers over HTTPS, gRPC-style
    ///   clients, a proxy that speaks HTTP/2 to the server - and the handlers do not block. In
    ///   benchmarks it took about half the CPU per HTTP/2 request, in plain text and over TLS.
    /// - Start with `Limit::Limited(16)`. A connection with more streams in flight spills the
    ///   rest to the runtime and keeps every core in use.
    /// - Avoid `Limit::Unlimited` where a few connections carry many requests at once, as from a
    ///   proxy: each connection then runs on one core at a time. With 2 connections of 100
    ///   streams and handlers that compute for about 30 us, it served 60% fewer requests than
    ///   the default, where `Limit::Limited(16)` served a few percent more.
    /// - Keep blocking work off these streams. A stream in the connection's task shares the
    ///   thread with the connection and the other streams it keeps, so a handler that blocks or
    ///   computes for long holds them all up, the connection's own reads and writes included.
    ///   Run such a handler with [`blocking`](crate::blocking); the slow poll warning of the
    ///   `tracing` feature (`TracingConfig::with_slow_poll_warning`) finds the ones that block.
    ///
    /// # Parameters
    /// - `limit` - a [`Limit<usize>`]:
    ///   - `Limit::Default`: off - every stream is a task of its own
    ///   - `Limit::Limited(n)`: up to `n` streams of a connection run in its task, the rest are
    ///     spawned; `Limit::Limited(0)` is the same as the default
    ///   - `Limit::Unlimited`: every stream runs in the connection's task
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, Limit};
    ///
    /// let app = App::new()
    ///     .with_http2_limits(|limits| limits.with_max_local_streams(Limit::Limited(16)));
    /// ```
    #[inline]
    pub fn with_max_local_streams(mut self, limit: Limit<usize>) -> Self {
        self.max_local_streams = limit;
        self
    }

    /// How many streams of a connection run in its own task at a time
    #[inline]
    pub(crate) fn local_streams(&self) -> usize {
        match self.max_local_streams {
            Limit::Default => 0,
            Limit::Limited(limit) => limit,
            Limit::Unlimited => usize::MAX,
        }
    }
}

impl App {
    /// Configures HTTP/2-specific limits for the server.
    ///
    /// This method allows you to customize various HTTP/2 limits such as:
    /// - `max_concurrent_streams`
    /// - `max_pending_reset_streams`
    /// - `max_frame_size`
    /// - `max_local_error_reset_streams`
    /// - `max_local_streams`
    ///
    /// # Example
    ///
    /// ```rust
    /// use volga::{App, Limit};
    ///
    /// let app = App::new()
    ///     .with_http2_limits(|limits| limits
    ///         .with_max_concurrent_streams(Limit::Limited(200))
    ///         .with_max_frame_size(Limit::Unlimited)
    ///     );
    /// ```
    pub fn with_http2_limits<F>(self, config: F) -> Self
    where
        F: FnOnce(Http2Limits) -> Http2Limits,
    {
        let limits = config(self.http2_limits);
        self.set_http2_limits(limits)
    }

    /// Replaces the HTTP/2-specific limits of the server.
    ///
    /// The value form of [`with_http2_limits`](App::with_http2_limits), for limits built
    /// elsewhere. Unlike the closure, which starts from the limits already set, it replaces
    /// them all.
    ///
    /// # Example
    ///
    /// ```rust
    /// use volga::{App, Limit, limits::Http2Limits};
    ///
    /// let limits = Http2Limits::new().with_max_concurrent_streams(Limit::Limited(200));
    /// let app = App::new().set_http2_limits(limits);
    /// ```
    pub fn set_http2_limits(mut self, limits: Http2Limits) -> Self {
        self.http2_limits = limits;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_sets_http2_limits() {
        let app = App::new().with_http2_limits(|limits| {
            limits
                .with_max_concurrent_streams(Limit::Limited(100))
                .with_max_frame_size(Limit::Default)
                .with_max_pending_reset_streams(Limit::Limited(1024))
                .with_max_local_error_reset_streams(Limit::Unlimited)
        });

        assert_eq!(app.http2_limits.max_concurrent_streams, Limit::Limited(100));
        assert_eq!(
            app.http2_limits.max_pending_reset_streams,
            Limit::Limited(1024)
        );
        assert_eq!(app.http2_limits.max_frame_size, Limit::Default);
        assert_eq!(
            app.http2_limits.max_local_error_reset_streams,
            Limit::Unlimited
        );
    }

    #[test]
    fn it_replaces_http2_limits() {
        let app = App::new()
            .with_http2_limits(|limits| limits.with_max_frame_size(Limit::Unlimited))
            .set_http2_limits(Http2Limits::new().with_max_concurrent_streams(Limit::Limited(100)));

        assert_eq!(app.http2_limits.max_concurrent_streams, Limit::Limited(100));
        assert_eq!(app.http2_limits.max_frame_size, Limit::Default);
    }

    #[test]
    fn it_configures_http2_limits_over_the_ones_set() {
        let app = App::new()
            .set_http2_limits(Http2Limits::new().with_max_concurrent_streams(Limit::Limited(100)))
            .with_http2_limits(|limits| limits.with_max_frame_size(Limit::Unlimited));

        assert_eq!(app.http2_limits.max_concurrent_streams, Limit::Limited(100));
        assert_eq!(app.http2_limits.max_frame_size, Limit::Unlimited);
    }

    #[test]
    fn it_spawns_every_stream_by_default() {
        assert_eq!(Http2Limits::new().local_streams(), 0);
    }

    #[test]
    fn it_keeps_every_stream_local_when_unlimited() {
        assert_eq!(
            Http2Limits::new()
                .with_max_local_streams(Limit::Unlimited)
                .local_streams(),
            usize::MAX
        );
    }

    #[test]
    fn it_limits_the_local_streams() {
        let limits = Http2Limits::new().with_max_local_streams(Limit::Limited(32));

        assert_eq!(limits.max_local_streams, Limit::Limited(32));
        assert_eq!(limits.local_streams(), 32);
        assert_eq!(
            Http2Limits::new()
                .with_max_local_streams(Limit::Limited(0))
                .local_streams(),
            0
        );
    }

    #[test]
    fn it_creates_and_configures_http2_limits() {
        let limits = Http2Limits::new()
            .with_max_concurrent_streams(Limit::Limited(100))
            .with_max_frame_size(Limit::Default)
            .with_max_pending_reset_streams(Limit::Limited(1024))
            .with_max_local_error_reset_streams(Limit::Unlimited);

        assert_eq!(limits.max_concurrent_streams, Limit::Limited(100));
        assert_eq!(limits.max_pending_reset_streams, Limit::Limited(1024));
        assert_eq!(limits.max_frame_size, Limit::Default);
        assert_eq!(limits.max_local_error_reset_streams, Limit::Unlimited);
    }
}
