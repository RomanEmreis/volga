//! Tools for tracing, logging and observability

use hyper::{Method, Uri, header::HeaderName};
use pin_project_lite::pin_project;
use std::{
    future::Future,
    pin::Pin,
    task::{Context, Poll},
    time::{Duration, Instant},
};
use tracing::{Instrument, Span, instrument::Instrumented};

use crate::App;

const DEFAULT_SPAN_HEADER_NAME: &str = "request-id";

/// Represents a tracing configuration
#[derive(Debug, Clone)]
#[cfg_attr(feature = "config", derive(serde::Deserialize))]
#[cfg_attr(feature = "config", serde(default))]
pub struct TracingConfig {
    /// Specifies whether to include a span id HTTP header
    ///
    /// Default: `false`
    pub(super) include_header: bool,

    /// Specifies a span id HTTP header name
    ///
    /// Default: `request-id`
    #[cfg_attr(feature = "config", serde(deserialize_with = "deser_header_name"))]
    pub(super) span_header_name: HeaderName,

    /// How long one poll of a request may hold a runtime worker before a warning is logged
    ///
    /// Default: `None`, no warning
    #[cfg_attr(
        feature = "config",
        serde(rename = "slow_poll_warning_ms", deserialize_with = "deser_millis")
    )]
    pub(super) slow_poll_warning: Option<Duration>,
}

impl Default for TracingConfig {
    #[inline]
    fn default() -> Self {
        Self {
            include_header: false,
            span_header_name: HeaderName::from_static(DEFAULT_SPAN_HEADER_NAME),
            slow_poll_warning: None,
        }
    }
}

#[cfg(feature = "config")]
fn deser_header_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<HeaderName, D::Error> {
    use serde::Deserialize;
    let s = String::deserialize(d)?;
    HeaderName::try_from(s.as_str()).map_err(serde::de::Error::custom)
}

/// Reads a number of milliseconds, `0` for none
#[cfg(feature = "config")]
fn deser_millis<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
    use serde::Deserialize;
    let millis = u64::deserialize(d)?;

    Ok((millis != 0).then(|| Duration::from_millis(millis)))
}

impl TracingConfig {
    /// Creates a default tracing configuration
    ///
    /// Defaults:
    /// - include_header: `false`
    /// - span_header_name: `request-id`
    /// - slow_poll_warning: none
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures tracing to include the span id as an HTTP header
    ///
    /// Default: `false`
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_tracing(|tracing| tracing.with_header());
    /// ```
    pub fn with_header(mut self) -> Self {
        self.include_header = true;
        self
    }

    /// Configures tracing to exclude the span id as an HTTP header
    ///
    /// Default: `false`
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_tracing(|tracing| tracing.without_header());
    /// ```
    pub fn without_header(mut self) -> Self {
        self.include_header = false;
        self
    }

    /// Configures tracing to use a specific HTTP header name if the `include_header` is set to `true`
    ///
    /// Default: `request-id`
    ///
    /// # Panics
    ///
    /// Panics if `name` is not a valid HTTP header name.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_tracing(|tracing| tracing
    ///     .with_header()
    ///     .with_header_name("x-span-id"));
    /// ```
    pub fn with_header_name(mut self, name: impl AsRef<str>) -> Self {
        self.span_header_name =
            HeaderName::try_from(name.as_ref()).expect("invalid HTTP header name");
        self
    }

    /// Logs a warning when one poll of a request holds a runtime worker for longer than
    /// `threshold`
    ///
    /// A worker runs the requests of many connections, one poll at a time, and a request
    /// that does not yield - a long computation, or blocking I/O such as `std::fs` or a
    /// synchronous database driver - stalls every other request waiting on that worker for
    /// as long. The warning names the request's method and path, so a handler that does
    /// this can be found and moved to [`blocking`](crate::blocking),
    /// [`tokio::task::spawn_blocking`] or an asynchronous API. A common rule of thumb is to
    /// reach an `.await` within 10 to 100 microseconds; a threshold of a few milliseconds
    /// catches what matters without noise.
    ///
    /// The time is measured across the request's middleware and handler, from the first
    /// poll until the response is returned. A response body streamed after that, as by
    /// `stream!` or `sse!`, and a WebSocket connection after its upgrade are not measured.
    /// It is wall-clock time, so a thread the operating system takes off the CPU in the
    /// middle of a poll counts too.
    ///
    /// Measuring takes two clock reads per poll of every request - about 1% of the server
    /// time of a plain-text request - so this is meant for development and for finding a
    /// problem, not to be left on everywhere.
    ///
    /// Default: no warning
    ///
    /// # Example
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tracing(|tracing| tracing.with_slow_poll_warning(Duration::from_millis(5)));
    /// ```
    pub fn with_slow_poll_warning(mut self, threshold: Duration) -> Self {
        self.slow_poll_warning = Some(threshold);
        self
    }

    /// Turns the slow poll warning off
    ///
    /// Default: no warning
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_tracing(|tracing| tracing.without_slow_poll_warning());
    /// ```
    pub fn without_slow_poll_warning(mut self) -> Self {
        self.slow_poll_warning = None;
        self
    }
}

/// What a slow poll warning needs to read: the threshold, and the request it names
pub(crate) struct SlowPollWatch {
    threshold: Duration,
    method: Method,
    uri: Uri,
}

impl SlowPollWatch {
    /// Prepares to watch the polls of the request `method` `uri` for the slow poll warning
    /// of `config`, if it has one
    ///
    /// Boxed, since the future of every request is laid out for the watched future whether
    /// or not it is watched: it holds a pointer, rather than what the warning reads.
    #[inline]
    pub(crate) fn new(config: &TracingConfig, method: &Method, uri: &Uri) -> Option<Box<Self>> {
        config.slow_poll_warning.map(|threshold| {
            Box::new(Self {
                threshold,
                method: method.clone(),
                uri: uri.clone(),
            })
        })
    }

    #[cold]
    #[inline(never)]
    fn warn(&self, held: Duration) {
        tracing::warn!(
            method = %self.method,
            path = self.uri.path(),
            ?held,
            threshold = ?self.threshold,
            "slow poll: a request held a runtime worker without yielding, which stalls every \
            request on that worker; move blocking work to `volga::blocking`, \
            `tokio::task::spawn_blocking` or an async API",
        );
    }
}

pin_project! {
    /// A request's future inside the request's span, if the span is enabled, and timed if
    /// there is a slow poll threshold
    #[project = TracedRequestProj]
    pub(crate) enum TracedRequest<F> {
        Watched { #[pin] inner: Instrumented<SlowPollWarning<F>> },
        Traced { #[pin] inner: Instrumented<F> },
        Timed { #[pin] inner: SlowPollWarning<F> },
        Plain { #[pin] inner: F },
    }
}

impl<F> TracedRequest<F> {
    /// Puts `inner` inside `span`, which it enters each time it is polled and leaves each time
    /// it yields, and times its polls for `watch`, inside the span too
    ///
    /// The span is not entered with a guard held across `.await`: that kept it entered on the
    /// worker while the request waited, so every task polled there in the meantime was reported
    /// inside it, and it was left on whichever worker the request ended on.
    ///
    /// A disabled span - the request's is at `TRACE`, which a subscriber seldom records - is
    /// not entered at all: entering it does nothing, and skipping it takes the enter and exit
    /// off every poll.
    #[inline]
    pub(crate) fn new(inner: F, span: Span, watch: Option<Box<SlowPollWatch>>) -> Self {
        match (span.is_disabled(), watch) {
            (false, Some(watch)) => Self::Watched {
                inner: SlowPollWarning::new(inner, watch).instrument(span),
            },
            (false, None) => Self::Traced {
                inner: inner.instrument(span),
            },
            (true, Some(watch)) => Self::Timed {
                inner: SlowPollWarning::new(inner, watch),
            },
            (true, None) => Self::Plain { inner },
        }
    }
}

impl<F: Future> Future for TracedRequest<F> {
    type Output = F::Output;

    #[inline]
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match self.project() {
            TracedRequestProj::Watched { inner } => inner.poll(cx),
            TracedRequestProj::Traced { inner } => inner.poll(cx),
            TracedRequestProj::Timed { inner } => inner.poll(cx),
            TracedRequestProj::Plain { inner } => inner.poll(cx),
        }
    }
}

pin_project! {
    /// A request's future that logs a warning when one of its polls holds the runtime worker
    /// for longer than the slow poll threshold
    struct SlowPollWarning<F> {
        #[pin]
        inner: F,
        watch: Box<SlowPollWatch>,
    }
}

impl<F> SlowPollWarning<F> {
    /// Watches the polls of `inner`
    #[inline]
    fn new(inner: F, watch: Box<SlowPollWatch>) -> Self {
        Self { inner, watch }
    }
}

impl<F: Future> Future for SlowPollWarning<F> {
    type Output = F::Output;

    #[inline]
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();

        let start = Instant::now();
        let poll = this.inner.poll(cx);
        let held = start.elapsed();

        if held > this.watch.threshold {
            this.watch.warn(held);
        }
        poll
    }
}

impl App {
    /// Configures web server with specific Tracing configurations.
    ///
    /// Defaults:
    /// - include_header: `false`
    /// - span_header_name: `request-id`
    /// - slow_poll_warning: none
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tracing(|config| config.with_header());
    /// ```
    ///
    /// If tracing was already preconfigured, it does not overwrite it
    /// ```no_run
    /// use volga::App;
    /// use volga::tracing::TracingConfig;
    ///
    /// let app = App::new()
    ///     .set_tracing(TracingConfig::new().with_header()) // sets include_header to true
    ///     .with_tracing(|config| config
    ///         .with_header_name("x-span-id"));               // sets a specific header name, include_header remains true
    /// ```
    pub fn with_tracing<T>(mut self, config: T) -> Self
    where
        T: FnOnce(TracingConfig) -> TracingConfig,
    {
        self.tracing_config = Some(config(self.tracing_config.unwrap_or_default()));
        self
    }

    /// Configures web server with specific Tracing configurations
    ///
    /// Defaults:
    /// - include_header: `false`
    /// - span_header_name: `request-id`
    /// - slow_poll_warning: none
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, tracing::TracingConfig};
    ///
    /// let app = App::new().set_tracing(TracingConfig::new().with_header());
    /// ```
    pub fn set_tracing(mut self, config: TracingConfig) -> Self {
        self.tracing_config = Some(config);
        self
    }
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;
    use hyper::{Method, Uri, header::HeaderName};
    use std::{
        io,
        sync::{Arc, Mutex},
        task::Poll,
        time::Duration,
    };

    use super::{DEFAULT_SPAN_HEADER_NAME, SlowPollWarning, SlowPollWatch, TracingConfig};
    use crate::App;

    #[test]
    fn it_creates_new() {
        let tracing_config = TracingConfig::new();

        assert!(!tracing_config.include_header);
        assert_eq!(tracing_config.span_header_name, DEFAULT_SPAN_HEADER_NAME);
    }

    #[test]
    fn it_creates_default() {
        let tracing_config = TracingConfig::default();

        assert!(!tracing_config.include_header);
        assert_eq!(tracing_config.span_header_name, DEFAULT_SPAN_HEADER_NAME);
    }

    #[test]
    fn it_creates_with_include_header() {
        let tracing_config = TracingConfig::new().with_header();

        assert!(tracing_config.include_header);
        assert_eq!(tracing_config.span_header_name, DEFAULT_SPAN_HEADER_NAME);
    }

    #[test]
    fn it_creates_without_include_header() {
        let tracing_config = TracingConfig::new().with_header().without_header();

        assert!(!tracing_config.include_header);
        assert_eq!(tracing_config.span_header_name, DEFAULT_SPAN_HEADER_NAME);
    }

    #[test]
    fn it_creates_with_header_name() {
        let tracing_config = TracingConfig::new()
            .with_header()
            .with_header_name("correlation-id");

        assert!(tracing_config.include_header);
        assert_eq!(tracing_config.span_header_name, "correlation-id");
    }

    #[test]
    fn it_creates_app_with_default_tracing() {
        let app = App::new().set_tracing(TracingConfig::default());
        let tracing_config = app.tracing_config.unwrap();

        assert!(!tracing_config.include_header);
        assert_eq!(
            tracing_config.span_header_name,
            HeaderName::from_static(DEFAULT_SPAN_HEADER_NAME)
        )
    }

    #[test]
    fn it_creates_app_with_span_header() {
        let app = App::new().set_tracing(TracingConfig::new().with_header());

        let tracing_config = app.tracing_config.unwrap();

        assert!(tracing_config.include_header);
        assert_eq!(
            tracing_config.span_header_name,
            HeaderName::from_static(DEFAULT_SPAN_HEADER_NAME)
        )
    }

    #[test]
    fn it_creates_app_with_span_header_name() {
        let app = App::new()
            .with_tracing(|tracing| tracing.with_header().with_header_name("correlation-id"));

        let tracing_config = app.tracing_config.unwrap();

        assert!(tracing_config.include_header);
        assert_eq!(tracing_config.span_header_name, "correlation-id")
    }

    #[test]
    fn it_creates_without_slow_poll_warning_by_default() {
        assert_eq!(TracingConfig::new().slow_poll_warning, None);
    }

    #[test]
    fn it_creates_with_and_without_slow_poll_warning() {
        let config = TracingConfig::new().with_slow_poll_warning(Duration::from_millis(5));
        assert_eq!(config.slow_poll_warning, Some(Duration::from_millis(5)));

        let config = config.without_slow_poll_warning();
        assert_eq!(config.slow_poll_warning, None);
    }

    #[test]
    fn it_watches_no_request_without_slow_poll_warning() {
        let uri = Uri::from_static("/report/42");

        assert!(SlowPollWatch::new(&TracingConfig::new(), &Method::GET, &uri).is_none());
    }

    #[test]
    fn it_warns_of_a_slow_poll_with_the_method_and_path() {
        let logged = capture_warnings(|| {
            let future = std::future::poll_fn(|_| {
                std::thread::sleep(Duration::from_millis(60));
                Poll::Ready(7)
            });

            let output = watched(future, Duration::from_millis(20), "/report/42?token=secret")
                .now_or_never();
            assert_eq!(output, Some(7));
        });

        assert_eq!(logged.matches("WARN").count(), 1, "{logged}");
        assert!(logged.contains("method=GET"), "{logged}");
        assert!(logged.contains("/report/42"), "{logged}");
        assert!(logged.contains("held="), "{logged}");
        assert!(logged.contains("threshold=20ms"), "{logged}");
        assert!(
            !logged.contains("secret"),
            "the query string was logged: {logged}"
        );
    }

    #[test]
    fn it_does_not_warn_of_a_fast_poll() {
        let logged = capture_warnings(|| {
            let output =
                watched(std::future::ready(()), Duration::from_secs(1), "/fast").now_or_never();
            assert_eq!(output, Some(()));
        });

        assert_eq!(logged, "");
    }

    #[test]
    fn it_warns_of_each_slow_poll_on_its_own() {
        // A sleep lasts at least as long as asked, so each poll is over the threshold however
        // loaded the machine is, and nothing here depends on how much longer it takes. One
        // warning for the whole request would be one line, not two
        let logged = capture_warnings(|| {
            let mut polls = 0;
            let future = std::future::poll_fn(move |cx| {
                std::thread::sleep(Duration::from_millis(30));
                polls += 1;
                if polls < 2 {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            });

            let mut future = std::pin::pin!(watched(future, Duration::from_millis(20), "/slow"));
            assert!((&mut future).now_or_never().is_none());
            assert!(future.now_or_never().is_some());
        });

        assert_eq!(logged.matches("WARN").count(), 2, "{logged}");
        assert_eq!(logged.matches("path=\"/slow\"").count(), 2, "{logged}");
    }

    fn watched<F>(future: F, threshold: Duration, uri: &'static str) -> SlowPollWarning<F> {
        let config = TracingConfig::new().with_slow_poll_warning(threshold);
        let watch = SlowPollWatch::new(&config, &Method::GET, &Uri::from_static(uri))
            .expect("a threshold is configured");

        SlowPollWarning::new(future, watch)
    }

    /// Runs `f` with a subscriber of its own, and returns what it logged at `WARN`
    fn capture_warnings(f: impl FnOnce()) -> String {
        let capture = Capture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(capture.clone())
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .finish();

        tracing::subscriber::with_default(subscriber, f);
        capture.text()
    }

    /// A tracing writer that keeps what was written
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl Capture {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    impl io::Write for Capture {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
        type Writer = Self;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }
}
