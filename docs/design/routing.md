# Routing

How routes, groups and fallbacks are mapped, and the two shapes a handler comes in. The router is
in `volga/src/app/router.rs`.

## Routes and groups

- A route is mapped with `app.map_get(pattern, handler)` and the other `map_*` methods, one per
  method (`map_query` included), or with the generic `app.map(method, pattern, handler)`. Each
  returns a `Route<'_>` for the route's own middleware and OpenAPI metadata.
- `app.group("/prefix", |api| { ... })` lends the closure a `RouteGroup<'_>` that borrows the
  `App` and offers the same `map_*` methods, and `group` for a nested group.
- WebSocket routes are `app.map_ws(pattern, handler)` and `app.map_conn(pattern, handler)`
  (feature `ws`, in `volga/src/ws.rs`).
- Path parameters are written `/path/{param}`, and a catch-all segment `{*rest}`. Routes are kept
  in a `RouteNode` trie (`volga/src/http/endpoints/route.rs`).
- A pattern is canonicalized before it is mapped, and a handler that reads more path parameters
  than its route declares panics at registration (`check_path_arity`), instead of failing every
  request that reaches it.
- A `GET` route answers `HEAD` as well, without being mapped a second time: routing hands a `HEAD`
  with no route of its own to the `GET` route.

## Fallbacks

- `app.map_fallback(h)` answers what no route claims.
- `RouteGroup::map_fallback(h)` claims the group's prefix. It is mapped at the prefix and at
  `{*rest}` below it, in a per-resource fallback slot that answers every method, and only where no
  route is mapped.
- The static file server's fallback file is an *implicit* `GET` route at the mount prefix and
  `{*path}`. It is hidden from the route listing and from OpenAPI, and a `GET` mapped by hand at
  the same position takes it over.

## Handlers

A handler comes in two shapes, told apart by a defaulted marker parameter inferred at
registration, `GenericHandler<Args, M = marker::Async>` (`volga/src/http/endpoints/handlers.rs`):

- `marker::Async`: an `async fn` or a closure returning a future.
- `marker::Immediate`: a plain `fn` or closure returning an `IntoResponse` directly. It runs
  inline, on the connection's task.

`volga::blocking(f)` moves a synchronous handler to `spawn_blocking`. Running inline is the
default and `blocking` the explicit choice for work that would hold a runtime worker.

Rules that keep the inference working:

- The conversion bound on the `Immediate` impl (`IntoResponse`, `Into<FilterResult>`,
  `IntoTapResult`) is what keeps a future out of it. It stays on the impl and never moves to the
  registration method.
- A registration method carries `M` as its last generic, with `M: 'static`.
- `ws::MessageHandler` (`map_msg`) follows the same scheme, with `TryInto<Message>` (its error
  `Into<Error>`) as the discriminating bound. `map_ws` and `WebSocket::on_msg` are async only.

**Decided against:** dispatch that adapts on its own, running a handler inline until it turns out
slow and then moving it to the blocking pool. A global switch either depends on the order of
`with_*` and `map_*` calls or puts a per-request branch into every synchronous handler's future;
routing future calls by past ones misses cost that depends on the input; and it helps synchronous
handlers only. A slow handler is found through diagnostics instead:
`TracingConfig::with_slow_poll_warning(threshold)` warns of a request that holds a runtime
worker, in async handlers too.
