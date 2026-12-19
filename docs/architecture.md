# Architecture

The crates of the workspace, the path a request takes, and where its pieces live. Why they are
built the way they are is in [Design](design/README.md).

## Crates

All crates share the workspace version and are released together.

| Crate | What it is |
|---|---|
| `volga` | The framework: the HTTP server on Tokio and hyper, routing, extraction, middleware |
| `volga-macros` | Proc macros: `#[http_header]`, `#[derive(Claims)]`, `#[derive(Validate)]` |
| `volga-di` | The dependency injection container: `Container`, `ContainerBuilder`, `Inject`, `GenericFactory` |
| `volga-open-api` | OpenAPI 3 document generation: `OpenApiRegistry`, `OpenApiDocument`, `OpenApiConfig` |
| `volga-rate-limiter` | The rate limiting backend: `GlobalRateLimiter` |
| `volga-oauth-core` | Shared OAuth 2.1/OIDC protocol types: metadata documents, `OAuthError`, `BearerChallenge`, URL derivation; no HTTP I/O. Re-exported as `volga::auth::oauth` (feature `oauth`) and by `volga-oauth-client` |
| `volga-oauth-client` | The OAuth 2.1/OIDC client: discovery, PKCE flows, dynamic client registration, the token endpoint, DPoP proofs (feature `dpop`). Independent of the `volga` server crate |
| `volga-dev-cert` | Self-signed development certificates |

`examples/` holds runnable example apps, one crate each; `fuzz/` holds the fuzz targets, outside
the workspace.

All optional functionality of `volga` is behind Cargo features, listed with what each enables in
the [crate documentation](https://docs.rs/volga/latest/volga/#feature-flags) (`volga/src/lib.rs`).

## The path of a request

1. `App::run()` binds the listener and spawns a task per connection, which runs
   `Server::serve()` (`volga/src/server/`).
2. The server hands the connection to hyper, as HTTP/1 or HTTP/2.
3. Each request goes through the pipeline: the global middleware, the route match, the route's
   and its groups' middleware, then the handler. `PipelineBuilder` (`volga/src/app/pipeline.rs`,
   crate-private) owns the `Endpoints` and the ordered list of middleware.
4. `AppEnv`, built from `App` at startup, is the shared immutable state. Each connection holds it
   through a `Weak<AppEnv>` in its `Scope` (`volga/src/app/scope.rs`), and `dispatch` there runs
   one request.

## Where things live

| Piece | Where |
|---|---|
| `App` and its builders | `volga/src/app.rs`, `volga/src/app/` |
| Routing, route groups | `volga/src/app/router.rs`; the route trie in `volga/src/http/endpoints/route.rs` |
| Handlers and their markers | `volga/src/http/endpoints/handlers.rs` |
| Extractors | `volga/src/http/endpoints/args.rs`, the extractor types in `volga/src/http/endpoints/args/` |
| The request | `volga/src/http/request.rs`, `volga/src/http/request/request_mut.rs` |
| Errors | `volga/src/error/` |
| Middleware | `volga/src/middleware.rs` |
| Dependency injection | `volga/src/di.rs`, `volga/src/di/`, and the `volga-di` crate |
| WebSockets | `volga/src/ws.rs` |
| OpenAPI | `volga/src/openapi.rs`, bridging the app to `volga-open-api` |
| The request cancellation token | `volga/src/app/request_token.rs` |
| The server, HTTP/2 local streams | `volga/src/server/` |
| Test utilities (`TestServer`) | `volga/src/test/` |

## OpenAPI

With the `openapi` feature, `app.with_open_api(|cfg| ...)` configures the document and
`app.use_open_api()` serves it with its UI. A route describes itself with `.open_api(|cfg| ...)`
on the `Route` that `map_*` returns. The document is generated in `volga-open-api`;
`volga/src/openapi.rs` hands it the app's routes.
