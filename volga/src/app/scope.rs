use futures_util::{
    TryFutureExt,
    future::{BoxFuture, Either},
};
use std::cell::Cell;
use std::future::ready;
use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use tokio_util::sync::CancellationToken;

use hyper::{
    HeaderMap, Method, Request, Response,
    body::{Incoming, SizeHint},
    header::{CONTENT_LENGTH, HeaderValue},
    service::Service,
};

use crate::{
    ClientIp, HttpBody, HttpRequest, HttpResult, Limit,
    app::{
        AppEnv,
        pipeline::Terminal,
        request_token::{ConnectionState, RequestGuard},
    },
    error::{Error, handler::extract_error_args},
    headers::CACHE_CONTROL,
    http::{
        RequestHead,
        endpoints::{FindResult, route::PathArgs},
        request_scope::HttpRequestScope,
    },
    status,
};

#[cfg(feature = "http1")]
use crate::app::host::check_host;

#[cfg(feature = "tls")]
use crate::{headers::STRICT_TRANSPORT_SECURITY, tls::HstsHeader};

#[cfg(feature = "tracing")]
use {
    crate::tracing::{SlowPollWatch, TracedRequest, TracingConfig},
    tracing::{Id, trace_span},
};

#[cfg(feature = "middleware")]
use crate::{http::cors::CorsOverride, middleware::HttpContext};

const REQUEST_HEADERS_TOO_LARGE_MESSAGE: &str = "Request headers too large.";

/// Represents the execution scope of the current connection
///
/// Not `Clone`: the number of a request is unique only on its own `Scope`, and two copies
/// sharing one [`ConnectionState`] would give two requests the same token.
pub(crate) struct Scope {
    pub(crate) env: Weak<AppEnv>,
    /// What the requests of this connection share: its token, the server's shutdown handle
    /// and the tokens of its requests. One `Arc` cloned for each request, which touches only
    /// a count no other connection writes, where cloning the connection's token locks the
    /// token's mutex.
    connection: Arc<ConnectionState>,
    /// The number the next request on this connection gets, which keys its token in
    /// [`ConnectionState`]. hyper calls the service of a connection from the connection's own
    /// task, so a `Cell` does.
    next_request: Cell<u64>,
    peer_addr: SocketAddr,
}

impl Service<Request<Incoming>> for Scope {
    type Response = Response<HttpBody>;
    type Error = Error;
    type Future = BoxFuture<'static, Result<Self::Response, Self::Error>>;

    #[inline]
    fn call(&self, request: Request<Incoming>) -> Self::Future {
        let id = self.next_request.get();
        self.next_request.set(id.wrapping_add(1));

        Box::pin(
            Self::handle_request(
                request,
                self.peer_addr,
                self.env.clone(),
                RequestGuard::new(Arc::clone(&self.connection), id),
            )
            .map_ok(Into::into),
        )
    }
}

impl Scope {
    /// Creates the scope of a connection to the application `env`.
    ///
    /// `cancellation_token` is the connection's own: a child of the token the server cancels
    /// when its shutdown runs out of time, so it fires then as well as when the connection fails
    pub(crate) fn new(
        env: &Arc<AppEnv>,
        peer_addr: SocketAddr,
        cancellation_token: CancellationToken,
    ) -> Self {
        Self {
            env: Arc::downgrade(env),
            connection: Arc::new(ConnectionState::new(
                cancellation_token,
                env.shutdown.clone(),
            )),
            next_request: Cell::new(0),
            peer_addr,
        }
    }

    /// The connection's own token, which the server cancels when the connection fails
    #[inline]
    pub(crate) fn connection_token(&self) -> CancellationToken {
        self.connection.token().clone()
    }

    /// Answers `request`
    ///
    /// Not an `async fn`, and nothing below it is one: an `async fn` keeps each of its
    /// arguments twice in its future - the argument, and the local it is moved into - and a
    /// borrow of a local keeps the local there across every `.await`, even after it is moved
    /// out. The request is read here where the `async move` block captured it, and handed
    /// whole to [`dispatch`], a plain function, so this future keeps it once, until its first
    /// poll moves it on.
    ///
    /// `guard` cancels the request's token if this future is dropped before it is answered.
    #[allow(clippy::manual_async_fn)]
    pub(super) fn handle_request(
        request: Request<Incoming>,
        peer_addr: SocketAddr,
        env: Weak<AppEnv>,
        guard: RequestGuard,
    ) -> impl Future<Output = HttpResult> + Send + 'static {
        async move {
            let env = match env.upgrade() {
                Some(shared) => shared,
                None => {
                    #[cfg(feature = "tracing")]
                    tracing::error!("app instance could not be upgraded; aborting...");

                    return status!(500);
                }
            };

            let method = request.method().clone();

            // Settled while the request is still at hand, so nothing of it has to be kept for
            // later
            #[cfg(feature = "tls")]
            let hsts = env
                .hsts
                .as_ref()
                .filter(|hsts| hsts.applies_to(request.uri(), request.headers()));

            // Without a tracing config the request is awaited as it is; with one, inside its
            // span and timed for a slow poll threshold. Each is awaited in an arm of its own,
            // so the choice is made once per request rather than on every poll
            #[cfg(feature = "tracing")]
            let (response, span_id) = match env.tracing_config.as_ref() {
                None => {
                    let response = dispatch(request, peer_addr, &env, guard.scope());
                    (response.await, None)
                }
                Some(config) => {
                    let (response, span_id) =
                        dispatch_traced(config, request, &method, peer_addr, &env, guard.scope());
                    (response.await, span_id)
                }
            };
            #[cfg(not(feature = "tracing"))]
            let response = dispatch(request, peer_addr, &env, guard.scope()).await;

            guard.complete(finalize_response(
                method,
                response,
                &env,
                #[cfg(feature = "tracing")]
                span_id,
                #[cfg(feature = "tls")]
                hsts,
            ))
        }
    }
}

/// Settles everything about `request` that does not wait - the header limits, the `Host`
/// header of HTTP/1.x, the request scope, the route and the arguments of the error handler - and returns the future that
/// answers it, through the error handler if it fails
///
/// A plain function, so that nothing it reads or moves is kept in the future of the request:
/// what it returns holds the request once, inside the future of the pipeline.
///
/// `(connection, request_id)` are the request's connection and its number on it, from which
/// the request scope makes the request's token when it is extracted.
fn dispatch(
    request: Request<Incoming>,
    peer_addr: SocketAddr,
    env: &AppEnv,
    (connection, request_id): (Arc<ConnectionState>, u64),
) -> impl Future<Output = HttpResult> + Send {
    {
        let headers = request.headers();

        #[cfg(feature = "http1")]
        if let Limit::Limited(max_header_size) = env.max_header_size
            && !check_max_header_size(headers, max_header_size)
        {
            #[cfg(feature = "tracing")]
            tracing::warn!("Request rejected due to headers exceeding configured limits");

            return Either::Left(ready(status!(431, text: REQUEST_HEADERS_TOO_LARGE_MESSAGE)));
        }

        #[cfg(feature = "http2")]
        if let Limit::Limited(max_header_count) = env.max_header_count
            && !check_max_header_count(headers, max_header_count)
        {
            #[cfg(feature = "tracing")]
            tracing::warn!("Request rejected due to headers exceeding configured limits");

            return Either::Left(ready(status!(431, text: REQUEST_HEADERS_TOO_LARGE_MESSAGE)));
        }

        #[cfg(feature = "http1")]
        if env.host_validation
            && let Err(err) = check_host(request.version(), request.uri(), headers)
        {
            #[cfg(feature = "tracing")]
            tracing::warn!("Request rejected due to its Host header: {}", err.message());

            return Either::Left(ready(status!(400, text: err.message())));
        }
    }

    #[cfg(feature = "static-files")]
    let request = {
        let mut request = request;
        request.extensions_mut().insert(env.host_env.clone());
        request
    };

    #[cfg(feature = "di")]
    let request = {
        let mut request = request;
        request
            .extensions_mut()
            .insert(env.container.create_scope());
        request
    };

    let pipeline = &env.pipeline;
    let found = pipeline.endpoints().find(
        request.method(),
        request.uri(),
        #[cfg(feature = "middleware")]
        env.cors.is_enabled,
        #[cfg(feature = "middleware")]
        request.headers(),
    );

    // Routing decides *what* answers the request, not *whether* the pipeline
    // runs: every outcome is carried through the same chain, so global
    // middleware and the request scope reach an unmatched path as well.
    //
    // The body limit of the route, or of the route group answering for it, wins over the
    // application's - and where no route answers, the application's is all there is.
    #[cfg(feature = "middleware")]
    let (terminal, params, cors, body_limit) = match found {
        FindResult::Ok(endpoint) => {
            let (route_pipeline, params, cors, body_limit) = endpoint.into_parts();
            (Terminal::Route(route_pipeline), params, cors, body_limit)
        }
        FindResult::Fallback(endpoint) => {
            let (fallback_pipeline, params, cors, body_limit) = endpoint.into_parts();
            (
                Terminal::GroupFallback(fallback_pipeline),
                params,
                cors,
                body_limit,
            )
        }
        FindResult::RouteNotFound => (
            Terminal::Fallback(pipeline.fallback_handler().clone()),
            PathArgs::new(),
            CorsOverride::Inherit,
            None,
        ),
        FindResult::MethodNotFound(allowed) => (
            Terminal::MethodNotAllowed(allowed),
            PathArgs::new(),
            CorsOverride::Inherit,
            None,
        ),
        FindResult::MalformedPath => (
            Terminal::MalformedPath,
            PathArgs::new(),
            CorsOverride::Inherit,
            None,
        ),
    };

    #[cfg(not(feature = "middleware"))]
    let (terminal, params, body_limit) = match found {
        FindResult::Ok(endpoint) => {
            let (route_pipeline, params, body_limit) = endpoint.into_parts();
            (Terminal::Route(route_pipeline), params, body_limit)
        }
        FindResult::Fallback(endpoint) => {
            let (fallback_pipeline, params, body_limit) = endpoint.into_parts();
            (
                Terminal::GroupFallback(fallback_pipeline),
                params,
                body_limit,
            )
        }
        FindResult::RouteNotFound => (Terminal::Fallback, PathArgs::new(), None),
        FindResult::MethodNotFound(allowed) => {
            (Terminal::MethodNotAllowed(allowed), PathArgs::new(), None)
        }
        FindResult::MalformedPath => (Terminal::MalformedPath, PathArgs::new(), None),
    };

    let body_limit = body_limit.unwrap_or(env.body_limit);

    let error_handler = pipeline.error_handler();
    let (parts, body) = request.into_parts();

    let scope = HttpRequestScope {
        client_ip: ClientIp(peer_addr),
        connection,
        request_id,
        body_limit,
        params,
        #[cfg(feature = "ws")]
        error_handler: Arc::clone(error_handler),
        #[cfg(feature = "jwt-auth")]
        bearer_token_service: env.bearer_token_service.clone(),
        #[cfg(feature = "jwt-auth")]
        bearer: None,
        #[cfg(any(
            feature = "decompression-brotli",
            feature = "decompression-gzip",
            feature = "decompression-zstd",
            feature = "decompression-full"
        ))]
        decompression_limits: env.decompression_limits,
        #[cfg(feature = "rate-limiting")]
        rate_limiter: env.rate_limiter.clone(),
        #[cfg(feature = "rate-limiting")]
        trusted_proxies: env.trusted_proxies.clone(),
        #[cfg(feature = "config")]
        config: env.config.clone(),
    };

    let request = HttpRequest::new(parts, body)
        .with_scope(scope)
        .into_limited(body_limit);

    // Pre-extract error handler args from the head before the request is consumed.
    let error_args = extract_error_args(error_handler, &RequestHead::from_request(&request));

    #[cfg(feature = "middleware")]
    let response = pipeline.execute(HttpContext::new(request, Some(terminal), cors));
    #[cfg(not(feature = "middleware"))]
    let response = match terminal {
        Terminal::Route(route_pipeline) | Terminal::GroupFallback(route_pipeline) => {
            route_pipeline.call(request)
        }
        // Its future borrows the fallback, which lives as long as the application
        Terminal::Fallback => Either::Left(pipeline.fallback_handler().call(request)),
        Terminal::MethodNotAllowed(allowed) => Either::Right(ready(Err(
            crate::app::pipeline::method_not_allowed(Some(&allowed)),
        ))),
        Terminal::MalformedPath => Either::Right(ready(Err(Error::from(
            crate::http::endpoints::route::MalformedPath,
        )))),
    };

    Either::Right(response.or_else(move |err| error_args.call(err)))
}

/// Dispatches `request` as [`dispatch`] does, inside the request's span: the span is entered
/// for what `dispatch` settles at once, and by the future returned each time it is polled,
/// which is timed for the slow poll warning of `config` too
///
/// A plain function, so neither the span nor the request is kept in the future of the
/// request beside the future returned: the id of the span comes back on its own, for a header.
#[cfg(feature = "tracing")]
fn dispatch_traced<'a>(
    config: &TracingConfig,
    request: Request<Incoming>,
    method: &Method,
    peer_addr: SocketAddr,
    env: &'a AppEnv,
    connection: (Arc<ConnectionState>, u64),
) -> (
    TracedRequest<impl Future<Output = HttpResult> + Send + use<'a>>,
    Option<Id>,
) {
    let uri = request.uri();
    let span = trace_span!("request", %method, %uri);
    let span_id = span.id();
    let watch = SlowPollWatch::new(config, method, uri);

    let response = if span.is_disabled() {
        dispatch(request, peer_addr, env, connection)
    } else {
        span.in_scope(|| dispatch(request, peer_addr, env, connection))
    };
    (TracedRequest::new(response, span, watch), span_id)
}

#[inline]
fn finalize_response(
    method: Method,
    response: HttpResult,
    shared: &AppEnv,
    #[cfg(feature = "tracing")] span_id: Option<Id>,
    #[cfg(feature = "tls")] hsts: Option<&HstsHeader>,
) -> HttpResult {
    response.map(|mut resp| {
        if method == Method::HEAD {
            keep_content_length(resp.size_hint(), resp.headers_mut());
            *resp.body_mut() = HttpBody::empty();
        }

        if let Some(hv) = &shared.cache_control {
            apply_default_cache_control(&mut resp, hv.clone());
        }

        #[cfg(feature = "tracing")]
        if let Some(tracing) = &shared.tracing_config {
            apply_tracing_headers(&mut resp, tracing, span_id);
        }

        #[cfg(feature = "tls")]
        if let Some(hsts) = hsts {
            resp.headers_mut()
                .insert(STRICT_TRANSPORT_SECURITY, hsts.value());
        }

        resp
    })
}

#[inline]
fn apply_default_cache_control(resp: &mut crate::HttpResponse, header: HeaderValue) {
    if !resp.headers().contains_key(CACHE_CONTROL) {
        resp.headers_mut().insert(CACHE_CONTROL, header);
    }
}

#[inline]
#[cfg(feature = "tracing")]
fn apply_tracing_headers(
    resp: &mut crate::HttpResponse,
    tracing: &TracingConfig,
    span_id: Option<Id>,
) {
    if !tracing.include_header {
        return;
    }

    let value = span_id.map_or(0, |id| id.into_u64()).to_string();

    resp.headers_mut().insert(
        tracing.span_header_name.clone(),
        value.parse().expect("valid span id"),
    );
}

fn keep_content_length(size_hint: SizeHint, headers: &mut HeaderMap) {
    if headers.contains_key(CONTENT_LENGTH) {
        return;
    }

    if let Some(size) = size_hint.exact() {
        let content_length = if size == 0 {
            HeaderValue::from_static("0")
        } else {
            HeaderValue::from(size)
        };
        headers.insert(CONTENT_LENGTH, content_length);
    }
}

#[inline(always)]
#[cfg(feature = "http2")]
fn check_max_header_count(headers: &HeaderMap, max_header_count: usize) -> bool {
    headers.len() < max_header_count
}

#[inline(always)]
#[cfg(feature = "http1")]
fn check_max_header_size(headers: &HeaderMap, max_header_size: usize) -> bool {
    let total_size: usize = headers
        .iter()
        .map(|(name, value)| name.as_str().len() + value.as_bytes().len())
        .sum();

    total_size < max_header_size
}
