# Hot path

What every request pays for, how the request is laid out so that it pays little, and how to
measure a change. A change to anything a request travels through - the dispatch, extraction, the
request type, the server loop - reports its effect on the request future, and keeps to the rules
below.

## The request in the future

A request's future holds the request. Every move of the request is a slot in that future and a
memcpy per request, and a branch stays in the layout of every handler's future even if it is
never taken, since the coroutine layout comes from generic MIR. So:

- `HttpRequest` holds `parts` and `body` as fields of its own, because `http::Request` does not
  lend `&Parts`.
- The tuple's `FromRequest` does not take the request apart. `next_payload` lends
  `Payload::Parts(RequestHead::from_request(req))`, takes the body out with `take_body`, and reads
  positional parameters in place, by index, from the scope.
- `from_request` is `fn -> impl Future` with an `async move` block rather than an `async fn`,
  which would keep the parameter and move it to a second slot. `try_map_body_async` is written
  the same way, with `#[allow(clippy::manual_async_fn)]`: as an `async fn` its future is 928 bytes
  against 496.
- What the hot path does not read is kept out of line. `query_args_cache` is
  `OnceLock<Box<QueryArgsCache>>` (#302), which took 144 bytes off `HttpRequest`, and a lookup of
  one key goes through the crate-private `HttpRequest::query_arg`, which reads the query string in
  place and builds no cache (`rate_limiting::by::query`). `HttpRequest` is 296 bytes since the
  scope became a field, against 432 before.

## The request scope is a field

`HttpRequestScope` holds what volga needs per request: the path parameters, the client IP, the
connection's `ConnectionState` and the request's number on it, the body limit, the error handler,
the bearer service and stash, the decompression limits, the rate limiter, the trusted proxies and
the config store. It is a field of `HttpRequest`, `scope: Option<Box<HttpRequestScope>>`, set by
`with_scope` in `dispatch` (#304), not an entry of `Extensions`.

`RequestHead` is `{ parts, scope }` and lends both, so an extractor reads `head.scope()`, a
middleware reads `req.scope()` or `HttpRequestMut::scope_mut()`, and `path_arg_mut` reads a
positional parameter with no lookup. **Never** put the scope back into the extensions: that is a
hash probe and two indirect calls per read, measured at 240 -> 169 IR instructions for `(u64,)`.

The one exception is the deprecated `HttpRequestMut::into_parts` / `from_parts`, which hand the
scope over in the extensions of the head so that `tap_req` keeps it. They are the only reason
`HttpRequestScope` is still `Clone`, and that goes with them.

`None` means a request that no running server routed. Tests build one with
`HttpRequest::with_scope` or the test-only `RequestHead::with_scope`; `RequestHead::from_parts`
(test and `__fuzzing` only) has no scope. The DI container, `HostEnv` and the claims of
`Authenticated<T>` stay in the extensions for now.

## Layout pitfalls in async code

Each of these keeps a value in a future longer than it looks, and each was worth 40 to 90 bytes in
`Scope::handle_request` (`volga/src/app/scope.rs`):

- A borrow of a local (`span.as_ref()`, `request.uri()`) keeps that local in the coroutine until
  the end of its scope, even after it is moved out. Read what is needed in a closure or a block
  that owns the value.
- `match opt { Some(x) => .. }` moves a field out, which is a partial move: the `Option` and its
  drop flags stay in every variant. Pass the whole local to a plain `fn`, as `TracedRequest::new`
  does.
- `match (a, b)` makes a tuple temporary that lives across an `.await` in the arms.
- An `async fn` parameter is stored twice, as the upvar and as a local, and an upvar's slot stays
  reserved after it is moved out. A value captured by one coroutine and passed into a nested one
  is stored in both: build the inner future in a plain `fn` and await it, or use combinators.

This is why `handle_request` is `fn -> impl Future` with `async move`, `dispatch` is a plain `fn`
that does its synchronous work when called, and `Pipeline::execute` is not async: the request
future went from 1920 to 536 bytes with the default features, and from 2664 to 880 with all of
them (#330).

## Measuring

- **The size of a future.** A temporary test such as
  `fn ret_size<A, B, Fut>(_: fn(A, B) -> Fut) -> usize { size_of::<Fut>() }`, removed afterwards.
- **Its layout.** `cargo +nightly rustc -p volga --lib --release --features <f> -- -Zprint-type-sizes`,
  with a `CARGO_TARGET_DIR` of its own.
- **What a dispatch compiles to.** A crate outside the workspace with `#[no_mangle]` probes that
  poll `from_request`, built with
  `RUSTC_BOOTSTRAP=1 cargo rustc --release -- -Zprint-type-sizes --emit=llvm-ir`. Count
  instructions, branches and indirect calls.
- **Throughput.** [volga-benchmark](https://github.com/RomanEmreis/volga-benchmark) runs in Linux
  containers; numbers from native macOS are capped far lower and are not comparable. Compare two
  builds in the same image, in several rotated rounds, against a control endpoint that the change
  does not touch, and report the median of the paired differences.

## The request cancellation token

A handler that takes `CancellationToken` gets the request's own token, a child of its
connection's. It is made on first extraction and kept in `ConnectionState`
(`volga/src/app/request_token.rs`) under the request's number on its connection. `RequestGuard`
in the request's future cancels it when that future is dropped before the request is answered;
once answered, the token is left to the connection. A request that takes no token pays two
relaxed loads of a counter.

The body is deliberately not watched. An abandoned stream is dropped, and its producer learns of
it through the stream itself (a closed channel); telling a body sent in full from an abandoned one
(`Content-Length`, statuses without a body) proved fragile.

## Connections hold a `Weak<AppEnv>`

`AppEnv`, built from `App` at startup, is the app's shared immutable state. Each connection's
`Scope` holds it as a `Weak<AppEnv>` and upgrades it per request. The `Weak` is load-bearing:
`run_internal` waits for the connections and then drops its `Arc<AppEnv>`, so the services,
singletons included, are released before `run()` returns. A strong reference per connection, or a
container map leaked as `&'static`, would keep singletons alive past `run()` while connection
tasks linger, which HTTP/2 connections do, since they close asynchronously. Treat such a change as
a change of shutdown semantics: run `di_lifetimes` with HTTP/2 on and propose the design in an
issue first (see #245).

## HTTP/2 streams

By default each HTTP/2 stream is a task of its own (`StreamExecutor::Spawn`, which is
`TokioExecutor`). With `Http2Limits::with_max_local_streams`, up to N streams run in the
connection's own task instead (`volga/src/server/local_streams.rs`): a driver lends a thread-local
queue for each poll of the connection, and hyper's `execute` pushes into it. Past the limit, or
outside a driver's poll, a stream is spawned. `PrefaceDeadline` (`volga/src/server/preface.rs`)
tells the driver the protocol from the first bytes, so an HTTP/1 connection is polled directly,
with nothing lent.

Local streams take about half the CPU per HTTP/2 request. They are opt-in and experimental, with
`Limited(16)` as the recommended value: `Unlimited` confines a connection to one core, which
collapses throughput when a few connections carry many busy streams, and a blocking handler
stalls the other local streams of its connection.

## Decided against

- **`HttpRequest` in any position**, through a boxed deferred read: the box is hidden and depends
  on the order of the arguments, and it adds a branch to the hot path. See
  [Extraction](extraction.md#extractors-that-cannot-read-one-request-together).
- **Moving the request into the last tuple element** instead of a placeholder: it saves a memcpy
  for handlers taking `HttpRequest` only, and adds a drop flag and its branches to all.
- **Cancelling the request token when the response body is dropped**: fragile, for the reasons
  above, and redundant, since a dropped stream already tells its producer.
