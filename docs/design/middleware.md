# Middleware

The shapes a middleware comes in, and the one rule for their arguments. The middleware is in
`volga/src/middleware.rs`, behind the `middleware` feature.

## The shapes

Each of these exists on `App`, `RouteGroup` and `Route`: global on `App`, for the group's or the
route's requests otherwise.

| Method | First argument | What it does |
|---|---|---|
| `wrap(\|ctx, next\| ..)` | `HttpContext`, `NextFn` | Full control over the request and the response |
| `with(\|args.., next\| ..)` | extractors, then `Next` | `wrap` with extractors in place of `HttpContext` |
| `attach(mw)` | a `Middleware` value | For when type inference of the closure forms is awkward |
| `filter(\|args..\| ..)` | extractors | Short-circuits on `false` or `Err` |
| `map_ok(\|resp, args..\| ..)` | `HttpResponse` | Runs only when the result is `Ok` |
| `map_err(\|err, args..\| ..)` | `Error` | The error handler of the scope, see [Errors](errors.md) |
| `tap_req(\|req, args..\| ..)` | `HttpRequestMut` | Takes the request and may change it before the next stage |

`filter`, `map_ok`, `map_err` and `tap_req` take a synchronous closure as well as an async one,
through the same marker scheme as handlers (see [Routing](routing.md#handlers)). `wrap`, `with`
and `attach` are async only, since they await `next`.

There is no `use_middleware`: a middleware is added with one of the methods above.

## One rule for the arguments of a middleware

Every closure middleware takes its extra arguments as `FromRequestRef` extractors, whatever its
shape. Only the first, shape-specific argument differs: `Next` for `with`, `HttpResponse` for
`map_ok`, `Error` for `map_err` and `HttpRequestMut` for `tap_req`. A Cargo feature adds
extractors and never changes the signature of a method: `tap_req` took only `Dc<T>`, and only with
`di`, until #294.

`tap_req` reads its extractors before the closure takes the request, so they describe the request
as it arrives at that middleware, not as the closure leaves it. `make_tap_req_fn` reads them from
`ctx.request()` before `ctx.into_parts()` hands the request to the closure. The closure changes
the headers through `HttpRequestMut`'s own methods and the body through `map_body`,
`try_map_body` or `try_map_body_async` (see [Extraction](extraction.md#the-requests-internals-stay-private)).

Every registration point declares the extractors of its closure to the DI startup check; see
[Dependency injection](di.md#the-startup-check).

## `filter` and its errors

`false` answers `400`. An `Err` is an `Error` or an `IntoError` type, as a handler's, and keeps
its status, through the `#[doc(hidden)]` `IntoError::into_filter_error`. Only the strings and
`BoxError` override it, to answer `400` where a handler answers `500`.
`FilterResult::with_error` takes what `Err` takes (`where Self: From<Result<(), E>>`).

## Timeouts

The pipeline does not enforce per-request timeouts. A long-running middleware or handler selects
on the request's `CancellationToken`, which fires when the client gives up; see
[Hot path](hot-path.md#the-request-cancellation-token).
