# Volga
A fast, explicit web framework for Rust, built on [Tokio](https://tokio.rs/) and
[hyper](https://hyper.rs/).

[![latest](https://img.shields.io/badge/latest-0.17.0-blue)](https://crates.io/crates/volga)
[![latest](https://img.shields.io/badge/rustc-1.90+-964B00)](https://releases.rs/docs/1.90.0/)
[![License: MIT](https://img.shields.io/badge/License-MIT-violet.svg)](https://github.com/RomanEmreis/volga/blob/main/LICENSE)
[![Build](https://github.com/RomanEmreis/volga/actions/workflows/rust.yml/badge.svg)](https://github.com/RomanEmreis/volga/actions/workflows/rust.yml)
[![Release](https://github.com/RomanEmreis/volga/actions/workflows/release.yml/badge.svg)](https://github.com/RomanEmreis/volga/actions/workflows/release.yml)

> 💡 **Status**: Volga is in preview. The public API may still change.

[Tutorial](https://romanemreis.github.io/volga-docs/) | [API Docs](https://docs.rs/volga/latest/volga/) | [Examples](https://github.com/RomanEmreis/volga/tree/main/examples) | [Roadmap](https://github.com/RomanEmreis/volga/milestone/1)

## Getting Started
```toml
[dependencies]
volga = "0.17.0"
tokio = { version = "1", features = ["full"] }
```
```rust
use volga::{App, ok};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let mut app = App::new();

    app.map_get("/hello/{name}", |name: String| ok!("Hello {name}!"));

    app.run().await
}
```
`name` is read from the path by its type, and a handler with nothing to await returns its
response directly. An `async` handler is mapped the same way.

## Features
- HTTP/1 and HTTP/2, WebSockets (over HTTP/2 too), streaming responses and Server-Sent Events
- Explicit routing: route groups, typed path parameters, catch-all segments
- Async and synchronous handlers, composable middleware
- Typed request extraction with validation, dependency injection without derive macros
- Opt-in through Cargo features: OpenAPI with Swagger UI or Scalar, JWT, Basic and OAuth 2.1/OIDC
  auth, TLS with HSTS, rate limiting, CORS, compression, static files, cookies, multipart,
  RFC 9457 problem details, `tracing` - see the [feature flags](https://docs.rs/volga/latest/volga/#feature-flags)
- Full **Tokio** compatibility, stable Rust **1.90+**

## Why Volga?
Volga favors clarity and control without giving up performance. Handlers, middleware and
routing do what they look like they do, and macros are used sparingly, only to cut boilerplate.

It is a good fit if you want handler signatures that read like plain functions, predictable
performance and low overhead, fine-grained control over the request/response lifecycle, and
first-class streaming, WebSockets and long-lived connections - with explicit APIs rather than
code generation.

## Performance
About **1.17M requests per second** on a minimal plaintext endpoint, which measures baseline HTTP
throughput: wrk with 8 threads and 512 connections, in Linux containers (Colima) on an Apple
Silicon MacBook Pro. The harness is
[volga-benchmark](https://github.com/RomanEmreis/volga-benchmark).

<details>
<summary>Full results</summary>

```
Running 30s test @ http://volga:7878/plaintext
  8 threads and 512 connections
  Thread Stats   Avg      Stdev     Max   +/- Stdev
    Latency   430.44us  194.14us   9.53ms   72.30%
    Req/Sec   146.66k     3.37k  174.78k    87.71%
  35020027 requests in 30.03s, 4.24GB read
Requests/sec: 1166211.06
Transfer/sec:    144.58MB
```
</details>

> ⚠️ Benchmark results are provided for reference only.
> Actual performance depends on workload, middleware, and handler logic.

## Contributing
Contributions are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md) to get started.

## License
Volga is licensed under the MIT License.
