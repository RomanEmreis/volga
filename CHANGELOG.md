# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/).

# Unreleased

## Added
* `TrustedProxy` tells `App::with_trusted_proxies` which header a proxy writes: `TrustedProxy::x_forwarded_for(ip)` or `TrustedProxy::forwarded(ip)`. Different proxies of one chain can write different headers.

## Changed
* **Breaking:** An open WebSocket counts towards `with_max_connections` over HTTP/1.1 too. Previously it released its place after the upgrade.
* **Breaking:** `File::save`, `Field::save` and `Multipart::save_all` answer `409 Conflict` instead of overwriting an existing file, since the name comes from the client. `save_as` still overwrites.
* **Breaking:** `Multipart::save_all` skips fields without a file name. Previously it saved text fields as files.
* **Breaking:** `by::ip()` reads only `X-Forwarded-For` from a trusted proxy given as an IP address. Previously `Forwarded` was preferred. For a proxy that writes `Forwarded`, use `TrustedProxy::forwarded`.
* **Breaking:** The keys of `by::ip()`, `by::header()` and the other `by` helpers differ between processes. A limiter whose store is shared between processes, such as one in Redis, needs its own `RateLimitKey`. The limiters set up on `App` keep their state in memory and are not affected.
* **Breaking:** An unknown key in the `[tls]` section, or in a deserialized `TlsConfig`, is an error.
* `ValidationError` collects up to 100 failures and ignores the rest.
* `save` and `save_as` write to a temporary file in the same folder and move it into place, so the folder must be writable. `save_as` replaces a symbolic link itself rather than its target, and does not keep the permissions of the old file. A failed write is answered with the status of its I/O error, never with `400`.

## Fixed
* A failed or interrupted upload no longer destroys the file it was to replace, and leaves no partial file.
* The documentation of `with_trusted_proxies` claimed that it affects `ClientIp`, which always returns the address of the direct peer.

## Security
* The `[tls]` section replaced all TLS settings made in code. A section with only `cert` and `key`, or with a misspelled `client_auth`, turned off client authentication. The section now overrides only the keys it contains.
* Behind a proxy that writes only `X-Forwarded-For`, a client could bypass a `by::ip()` limit by sending its own `Forwarded` header.
* Rate limiter keys were computed with a public hash function, so a client could find an IPv6 address or a user name with the same key as another client and exhaust that client's limit. The hash now uses a random key per process.
* A request with many invalid items could cause a response many times its size.

# 0.17.1

## Added
* Enums are described in the OpenAPI document. An enum without data is a string with the names it takes, and one with data is `oneOf` its variants. A body or query struct with an enum field had no schema at all. An enum with `#[serde(tag = "..")]` or `#[serde(untagged)]` does not tell serde its variants, so a field of such a type is described as any value, a tuple as well, and the fields beside it as usual; debug builds name each such field at startup. `UndescribedInput::any_values` returns them.
* `OpenApiSchema::with_enum` lists the values a schema takes, and `OpenApiSchema::one_of` describes a value that matches one of several schemas. Both describe by hand what cannot be inferred.

## Changed
* Files are sent in chunks of up to 16 KiB instead of 4 KiB: by the static file server, `file!`, `HttpBody::file` and `206` responses. Each chunk is a read on the blocking pool, so a large file takes a quarter of the reads. A client that stops reading a large file holds more memory for it.
* The static file server looks a file up and opens it in two trips to the blocking pool instead of five.
* A `serde_json::Value` field is described in the OpenAPI document as any value. It was described as an object, which a string or a number is not.

## Fixed
* The in-memory stores of the rate limiters release the keys that never come back. An entry was evicted only when its own key was checked again, so a limiter keyed by IP address, header or query parameter grew for as long as new values arrived. Now a check also drops every entry past the eviction period, at most once per period.
* A file that grows while it is served no longer sends more bytes than its `Content-Length`: the static file server and `file!` with a `RangeRequest` stop at the length they announced. An HTTP/2 client reset such a stream with `PROTOCOL_ERROR`.
* With the `openapi` feature, mapping a route whose body or query type contains itself, such as `struct Category { children: Vec<Category> }` or one with an `Option<Box<Self>>`, no longer overflows the stack. The process was aborted at startup, whether OpenAPI was configured or not. The type is described down to the level where it repeats, which is published without its shape, with the name of the type for a title. A type inside another one is published the same way when describing it takes more than 1000 schemas. (#360)
* A struct with a field whose type refuses an empty string or a zero, such as `Uuid`, `IpAddr` or `NonZeroU32`, is described in the OpenAPI document with all of its fields. The schema of that one field was published in place of the whole struct: a JSON body `struct User { name: String, id: Uuid }` was described as a string, and a query struct with such a field had no parameters. The example of a body in which such a field is required is left out, since the server would refuse it.
* A body or query struct with a newtype field, such as `struct UserId(u64)`, or a `char` field is described in the OpenAPI document. It had no schema at all. A newtype is described as what it wraps, the way serde sends it, and a `char` as a string of one character.
* Routes of one path with different methods that `http::Method` has no constant for, such as `PURGE` and `QUERY`, are different routes. The second one mapped replaced the first together with its middleware, and either answered a request with any other such method, which is answered `405` now.

## Security
* An error to accept a connection, such as running out of file descriptors, ended accepting for good: the server ran on without answering anyone, and logged nothing. It logs the error now and accepts again after 50 ms. The port of the HTTPS redirection does the same.
* The port of the HTTPS redirection let a client hold a connection for as long as it liked, and did not count its connections towards `with_max_connections`. `with_header_read_timeout` applies to it now, and the limit is one for both ports, so an app that sets it close to what it needs may have to raise it.
* An `Accept-Encoding` with a parameter shorter than `q=`, such as `gzip;`, or a long one with a `q=nan` in it, panicked in the compression middleware, and the client's connection was closed. `gzip;` is read as `gzip` now, and an encoding whose `q` is not a number from 0 to 1 is left out.
* With `use_cors`, a preflight about a route with no CORS policy, because of `disable_cors` or for want of a default one, ran the handler of the method it asked about: an `OPTIONS` request with `Access-Control-Request-Method: DELETE` deleted. It is routed as any other `OPTIONS` request now: to the route mapped for it, or `405`. The middleware of the route, `authorize` included, ran ahead of the handler, so a route that asks for authorization was not open this way.
* `by::ip()` behind `with_trusted_proxies` could be given an address by the client: `Forwarded` and `X-Forwarded-For` were read from the first line alone, where a proxy such as HAProxy adds a line of its own after it, and a hop that could not be read was passed over for the one before it, which the client may have written. All the lines are read now, and a hop with no address in it, such as `unknown`, ends the walk with the address of the peer. `192.0.2.1:80` and `[2001:db8::1]:80` are read in `X-Forwarded-For`, and `For=` in any case in `Forwarded`: behind a proxy that writes these, all clients shared one limit.
* The rate limiters gave a client its limit back early by evicting its state. The token bucket and GCRA limiters evict after an idle minute by default, however long the limit takes to recover: `Gcra::new(0.01, 1)`, one request per 100 seconds, allowed one a minute, and `TokenBucket::new(100, 0.1)` a hundred. A `with_eviction` shorter than the window did it to the fixed and sliding window limiters. The period is at least the time the limit takes to recover now: a window, two windows, `capacity / refill_rate` or `burst / rate_per_second` seconds, so a slow limit keeps the state of its clients for longer. A token bucket with a `refill_rate` of `0.0` never recovers, and its client is still given a new one after the period, as the documentation says now. (#356)
* With `use_oauth`, a client that disconnected while its request was fetching the issuer's keys took the fetch with it, but not the cooldown: until it was over, a server that had just started answered every token with `503`, and a running one went on with the keys it had. The keys are fetched to the end now.

# 0.17.0

## Added
* `Http2Limits::with_max_local_streams` runs up to that many streams of an HTTP/2 connection in the connection's own task, instead of a task each. hyper hands every HTTP/2 stream to the executor, and on the multi-threaded runtime other workers steal those tasks: a response then wakes the connection's task from another thread, and both sides contend on the lock of the h2 connection. A stream kept in the connection's task is polled together with the connection, and the frames of several streams go out in one write. The runtime still balances the connections over its workers, and the streams over the limit are spawned as before, so that a connection carrying many streams at once is not confined to one core. In a benchmark (6 server CPUs, h2load, 5 rounds) `Limit::Limited(16)` took 54-66% less server CPU per HTTP/2 request, in plain text and over TLS, and served 13% more requests with a handler that computes for about 30 us where the server's CPUs were the limit. With `Limit::Unlimited`, 2 connections of 100 streams each ran on 2 cores and were served 60% fewer requests, where `Limit::Limited(16)` served 4-5% more. It is experimental and off by default. HTTP/1 connections are not affected: a server that speaks both protocols tells a connection apart by its first bytes. A handler that blocks holds up the connection whose task it runs in, with its other streams; the documentation of `with_max_local_streams` says when to turn it on and how.
* A route group whose prefix carries a route parameter serves static files: `app.group("/{tenant}", |g| { g.use_static_files(); })` answers `/acme/app.css` and `/other/app.css` with `app.css` under the content root, `/acme` with the index file, and every other `GET` under the prefix with the fallback file, when one is set. Since 0.10.0 such a mount was refused at startup with a warning. The parameter matches any one segment and names no directory, as for a route the group maps, so one content root serves every value. The group's middleware reads the value around a file through the path extractors, as around a route, so a `filter` or an `authorize` of the group decides which values are served. Around a file and around the fallback file, the path parameters are the prefix's alone, under a literal prefix none, so a `Path<String>` of the group reads the tenant at a deep link too: a route the router matched for the path of a file used to leave its own parameters there, and the fallback file the `{*path}` it is mapped with, which is now hidden as the tail of a group's `map_fallback` is. Two mounts whose prefixes differ only in the names of their parameters, `/{tenant}` and `/{org}`, are one prefix, and the second is refused as a duplicate. A prefix with a catch-all, `/files/{*rest}`, is still refused. (#239)
* `App::add_scoped_slot::<T>()` registers a slot: a value per request that a middleware fills through the `Slot<T>` extractor and handlers read as `Dc<T>`, in place of a hand-written `OnceLock` scoped service. A read before the fill answers `500` and leaves the slot empty; a second fill is an error. `App::run` refuses to start on a fill of a type registered otherwise and on a service depending on a slot. `volga-di` adds `ContainerBuilder::register_scoped_slot`, `Container::fill` and `Dependencies::fills`. (#272)
* `TestServer::graceful_shutdown` shuts a test server down through the app's own graceful shutdown, the one a `ShutdownHandle` starts, and returns once `run` has returned, with what it returned: the requests in flight finish, the connections close as they go idle, and those still busy when the shutdown timeout runs out are closed. It waits with no timeout of its own, so a shutdown that hangs shows as a test that hangs. `TestServer::shutdown` is unchanged: it drops the server's future, which closes the listener but leaves the connections already open running until their clients close them. Its documentation, and that of `TestServer` and the `test` module, said it shut the server down gracefully; they now say what it does.
* The static file server answers `Range` requests (RFC 9110 Section 14). A file is served with `Accept-Ranges: bytes` and a `Content-Length`, and a `GET` for one range of it is answered `206` with that slice, read from its offset, and a `Content-Range`; one starting past the end of the file is answered `416` with `Content-Range: bytes */<length>`. Resuming a download, seeking in `<video>` and `<audio>`, and download managers fetched the whole file with `200` before. `If-Range` is honoured: a date serves the range only while it is the file's `Last-Modified`, and an entity tag only while it matches strongly, which the weak tags the server derives never do, so a client that holds one is sent the whole file. Several ranges, a unit other than `bytes` (compared without regard to case), a `Range` that does not parse or names an end before its start, a `HEAD` and an empty file are answered with the whole file, `200`, as RFC 9110 Section 14.2 allows. The index file and the fallback file are served in ranges as well. The length and the ranges are read from the file that is opened, and a file replaced after the server found it, while the middleware of its group ran, is served with an `ETag` and a `Last-Modified` derived from the file that is sent rather than from the one it replaced, and its preconditions are evaluated again against them. (#317)
* `file!` answers `Range` requests when given a `RangeRequest`, an extractor that reads `Range` and `If-Range` from a `GET`: `file!("video.mp4", file, range)` answers `206` with the range, `416` past the end of the file and `200` with the whole file otherwise, with `Accept-Ranges: bytes` and the `Content-Length` of what it sends, by the same rules as the static file server. Like the other forms it needs no `.await` and works in a synchronous handler; it reads the file length with a blocking `fstat`. The seek to the start of a range happens in the body, on its first poll; the static file server now seeks the same way instead of awaiting the seek before it answers. `If-Range` is compared with the `ETag` and `Last-Modified` the response carries, which the handler puts in the headers of `file!`; without them the whole file is sent. What is not a regular file, such as a pipe, is served whole and without `Accept-Ranges`. `file!(name, file)` is unchanged. (#317)

## Changed
* The compression middleware drops `Range` and `If-Range` from a request whose response it re-encodes, since a range counts the bytes of the representation as stored: a client resuming a compressed download is sent the whole compressed file instead of identity bytes to append to it. A response it negotiates as `identity` keeps `Content-Length` and `Accept-Ranges`, which it used to remove, and a `206` is left as it is. (#317)
* The static file server evaluates `If-Match` and `If-Unmodified-Since` and answers `412 Precondition Failed` when they fail, before `If-None-Match`, `If-Modified-Since` and `Range`, in the order of RFC 9110 Section 13.2.2; it ignored both before. `If-Match` compares strongly, so with the weak tags the server derives it holds for `*` alone. `If-None-Match: *` is answered `304` for a file that exists; it used to match nothing. (#317)
* An HTTP/1.1 request without `Host`, a request with more than one `Host` header and one whose `Host` is empty or holds a byte that `uri-host [ ":" port ]` cannot hold, such as a userinfo, a path, whitespace or anything that is not ASCII, are answered `400 Bad Request`, as RFC 9112 Section 3.2 requires. hyper checks none of it, and volga served such requests: `Header<Host>` read the first of two values, where a proxy or cache in front of the app may have used the other. As in Go's `net/http` and in ntex, the bytes of the value are checked and its grammar is not, so the brackets of an IP literal and the digits of a port are left to whoever reads it. The value of `Host` is not checked when the target is in absolute or authority form, whose authority the request is addressed to (Section 3.2.2), and an HTTP/1.0 request may still come without `Host`. HTTP/2 requests, which carry the authority in the URI, are not affected. The check runs with the header limits, before the middleware and the error handler, and the body of the `400` says which of the three it is. It is on by default; `App::without_host_validation`, or `host_validation = false` in the `[server]` section of a config file, turns it off for clients that cannot be fixed. In a plain-text benchmark (wrk, 1280 connections, 4 rounds) a build with the check and the same build with it removed served the same number of requests within 0.3%; the check itself takes about 3 ns per request. The HTTPS redirection and the hosts HSTS excludes read `Host` through the same check, so the redirection port answers `400` to a `Host` the application port refuses, and to one whose host is empty, such as `:8080`, which it used to redirect; it also copies the host once instead of three times. (#318)

## Fixed
* With `http` 1.6, which refuses non-ASCII in a string converted to a header value, a part of a multipart response whose name or file name holds non-ASCII characters could not be built: `Part::file("doc", "résumé.pdf", ..)`, `Part::stream` and `with_disposition` panicked, and `try_file`, `try_stream` and `try_with_disposition` returned an error. RFC 7578 Section 4.2 keeps such a name as UTF-8, so the `Content-Disposition` of a part is built from its bytes now, which `http` accepts.
* `WebSocketConnection::with_protocols` could miss a subprotocol both sides support. It compared the known protocols with one iterator over the client's `Sec-WebSocket-Protocol` values, which each comparison consumed, so a known protocol was compared only with the values the earlier ones had not reached: with `with_protocols(["a", "b"])` and a client offering `b`, no protocol was selected, the handshake answered without `Sec-WebSocket-Protocol`, and a client that requires a subprotocol closed the connection. Each known protocol is now compared with all the values the client offers, and the first of them, in the server's order, that the client offers is selected. (#345)

# 0.16.0

## Added
* `GenericFactory` carries a `#[diagnostic::on_unimplemented]` that states the rule a factory follows: one with arguments returns `Result<T, Error>` with the DI error, one without them returns `T`, and it takes up to five `Inject` arguments. `app.add_scoped_factory(|db: Dc<Db>| Repo { db })` failed with "the trait bound `{closure}: GenericFactory<_>` is not satisfied" and nothing about the return type; it now says the closure is not a factory and how one with arguments is written. (#297)
* `App::without_no_delay` turns `TCP_NODELAY` off, now that it is on by default. (#316)
* `App::with_backlog` sets the length of the queue of connections waiting to be accepted on the listener `run` binds. It could not be set before short of creating the listener by hand and passing it to `run_with_listener`. A listener passed to `run_with_listener` or `run_with_std_listener` keeps the queue it was created with. (#337)
* `docs/api-design.md` has a rule on dependencies: a registration learns what it needs from the signature it is given, as handlers and factories do, and a hand-written declaration (`Inject::dependencies`, `FromRequestHead::dependencies`) is the fallback for what a signature cannot show. (#297)

## Changed
* The header read timeout is 30 seconds by default, and volga requires hyper 1.13.1. 0.15.1 shipped it off: hyper made a new timer for every request head and registered it with the timer wheel of the runtime, which every worker locks, and that halved the throughput of a plain-text HTTP/1 benchmark. hyper 1.13.1 keeps one timer per connection and resets it for each head (hyperium/hyper#4285). In the same benchmark (wrk, 1280 connections, 5 rounds, tokio 1.54) the 30-second timeout served 1.122M requests a second against 1.156M without it, 2.8% fewer at about 280 ns more server time per request, where with hyper 1.12 it served 555K. With the default, a client that has not sent the head of a request 30 seconds after the server started waiting for it is disconnected, and so is a TLS handshake that takes longer, which also closes an HTTP/1 keep-alive connection idle for 30 seconds between requests. `with_header_read_timeout(Limit::Unlimited)`, or `header_read_timeout_secs = 0` in the `[server]` section of a config file, turns it off.
* `volga-dev-cert` generates its certificates with aws-lc-rs, the provider of `tls`, instead of ring, which `rcgen` takes by default, so a build with `dev-cert` compiles one crypto library instead of two. The certificate and its key are of the same kind as before, an ECDSA P-256 key in PKCS#8. (#274)
* `TCP_NODELAY` is on by default, as in actix-web 4.19, ntex-server 4.6.1 and axum's `main`. It was off unless `with_no_delay` was called, and with Nagle's algorithm on, a small write that follows another one - an SSE event, a streamed chunk, a WebSocket frame, a body written apart from its head - could wait for the peer's delayed ACK, up to about 40 ms on Linux. `without_no_delay` turns it off; `with_no_delay` stays and turns it back on. On Linux, Android and Apple platforms `run` sets the option on the listener it binds, before the listener starts to listen, and the sockets it accepts inherit it, instead of on each connection; a listener passed to `run_with_listener` or `run_with_std_listener` may already hold connections, which an option set on it now would not reach, so its connections are still given it one by one. (#316)
* The listener `run` binds queues up to 1024 connections waiting to be accepted, instead of the 128 of `tokio::net::TcpListener::bind`, which the standard library took from the historical `SOMAXCONN`, so that a burst of new connections does not overflow the queue; with a full queue the kernel drops a new connection, and its client retries the handshake after a second or more. The kernel caps the value at its own limit, `net.core.somaxconn` on Linux and `kern.ipc.somaxconn` on Apple platforms, which is 128 there by default. `App::with_backlog` sets another one. (#337)
* The documentation of the DI registrations leads with a factory taking `Dc<T>` arguments, whose dependencies `App::run` reads from its signature, then `_default`, then a hand-written `Inject`, which has to declare in `dependencies` what it resolves in `inject` for the startup check to see it. `add_scoped_factory`, `add_transient_factory` and `GenericFactory` state the factory rules, and the `dependency_injection` example registers its scoped `RequestLog` through a factory instead of an `Inject` with a hand-kept `dependencies`. (#297)

## Fixed
* `volga-oauth-client` panicked with "no process-level CryptoProvider available" when the first client was created in a build that compiles in both rustls providers, aws-lc-rs and ring, as any other dependency enabling `rustls/ring` does. Its connector took rustls's process-wide default provider, which rustls picks only when exactly one provider is compiled in. The connector now names aws-lc-rs itself and does not read the default, so no `CryptoProvider::install_default` is needed. The constructors of the clients stay infallible: the TLS configuration fails only with a provider that supports none of the default protocol versions, which aws-lc-rs does not, and a failure would be reported by each request as `ClientError::Transport`. (#274)
* With `tls`, `App::run` panicked with "no process-level CryptoProvider available" in a build that compiles in both rustls providers, aws-lc-rs and ring, as any other dependency enabling `rustls/ring` does, unless the application called `CryptoProvider::install_default` first. The server config and the client certificate verifiers of `with_optional_client_auth` and `with_required_client_auth` took rustls's process-wide default provider, which rustls picks only when exactly one provider is compiled in. They name aws-lc-rs now and do not read the default. (#274)
* A request's `CancellationToken` is cancelled when an HTTP/2 client gives up on the request. It was the connection's token, cancelled only when the connection failed or the shutdown timeout closed it, and an HTTP/2 client resetting a stream, or closing its connection cleanly, ends no connection with an error: the handler's future was dropped, and work it had handed off with the token, such as a spawned task, kept running. Each request has a token of its own now, a child of its connection's, cancelled when the future of the request is dropped before it is answered, so a stream reset cancels that request alone. An answered request leaves its token to the connection as before; a streamed body whose client has gone is dropped, and what feeds it learns that through the stream itself, such as a closed channel. The token is made the first time it is extracted and taken back when the request is answered or dropped, so a request that does not extract it makes none and pays two loads of an atomic counter; the connection's token, whose clone and drop lock its mutex, is no longer cloned for every request. (#319)

## Security
* volga requires `serde_json` 1.0.157, which fixes RUSTSEC-2026-0650 and RUSTSEC-2026-0649. With 1.0.154 and `serde_json`'s `raw_value` feature on, which volga does not enable but any crate in the build can, a `serde_json::Value` parsed from untrusted input with the `$serde_json::private::RawValue` key bypassed the nesting limit of 128, so a request body to a handler taking `Json<serde_json::Value>` could overflow the stack, which aborts the process. The other advisory, a `RawValue` deserialized from a `Map` holding invalid JSON, does not reach volga, which only serializes `RawValue` (`sse::Message::json`).

# 0.15.2

## Added
* `OpenApiConfig::with_ui_kind` selects the UI that `use_open_api` serves: `OpenApiUi::Swagger`, the default, or `OpenApiUi::Scalar`, the Scalar API Reference 1.85.0, which lists every spec as a source of its own. `with_ui` still enables the UI, and `with_ui_kind` alone does not, so a config file with `ui_enabled = false` keeps it off. The Scalar page turns off its AI agent, which uploads the document to Scalar with the first message, its developer tools and its telemetry, and sets no proxy, so test requests go from the browser to the API directly.
* `OpenApiConfig::with_ui_assets_url` loads the files of the UI from a base URL of your own instead of jsDelivr, under the names they have in their package, so a copy of the package's folder served with the static file server runs the UI with no CDN. `ui_kind` and `ui_assets_url` in the `[openapi]` section of a config file set both. `OpenApiUi::html` generates the page of either UI for use elsewhere.
* `TracingConfig::with_slow_poll_warning(threshold)` logs a warning, with the method and path of the request, when one poll of a request holds a runtime worker for longer than `threshold`: a long computation or blocking I/O in a handler or a middleware, which stalls every other request on that worker for as long. The warning points to `blocking`, `tokio::task::spawn_blocking` or an asynchronous API. `slow_poll_warning_ms` in the `[tracing]` section of a config file sets it, `0` for none. It is off by default; when it is on, each poll of a request is timed with two reads of the clock, about 1% of the server time of a plain-text request, and when it is off, no request is timed. A response body streamed after the handler returns and a WebSocket connection after its upgrade are not measured. (#332)

## Changed
* The future that answers a request holds the request once. `Scope::handle_request` and `handle_impl` were `async fn`s, which keep each argument twice in their future, as the argument and as the local it is moved into, and they borrowed the request before moving it on, which kept that local across every `.await` as well; `handle_impl` kept its `HttpRequest` the same way, and was a future of its own inside the other, holding the request once more. What does not wait - the header limits, the request scope, the route, the arguments of the error handler - is settled by a plain function now, which returns the future of the pipeline to await. `Pipeline::execute` returns the future of the middleware chain instead of awaiting it in a future of its own. Without `middleware`, a route's handler is handed its `Arc` and returns a future that owns it, so `RoutePipeline::call` returns that future instead of awaiting it, and the application fallback is called where the pipeline keeps it rather than cloned for the request. The future boxed for every request is 536 bytes instead of 1920 with the default features, 584 instead of 1968 with `tracing`, and 880 instead of 2664 with all of them; all three are now under the 1032 bytes glibc serves from its per-thread cache. A request makes as many allocations as before, about 1 KB smaller in all. Plain text under wrk in Linux containers (1280 connections, 5 rounds against main) served 8-9% more requests a second at 6-7% less server CPU per request, with a p99 of 2.3 ms instead of 2.45. (#330)
* `sse::Message` copies the data of an event with `memcpy`, where it went through `Extend<u8>` of `BytesMut` and copied it a byte at a time, twice. `json` serializes the value straight into the event, after its `data: `, with no `Vec` in between and no pass to split it into lines, and `Bytes::from(message)` puts the fields into a buffer of their size. A JSON event is copied once after it is serialized instead of three times, and a `data` event twice instead of three times; for a 256 KB JSON event that is 1.3 MB allocated instead of 2.9 MB, against 1.05 MB for `serde_json::to_vec` alone. (#327)

## Fixed
* The Swagger UI page wrote the names and paths of the specs into its inline script as JSON strings, which do not escape `<`, so a name or path holding `</script>` ended the script. `<`, `>` and `&` are written as JSON escapes now, in the Scalar page as well.
* With tracing configured, the `request` span was entered with a guard held across the `.await` of the request, which `tracing` warns against: while the request waited, its worker went on polling other tasks inside the span, so their events were reported as the request's, and the span was left on whichever worker the request ended on. The future of the request now enters the span each time it is polled and leaves it each time it yields, as `Instrument` does, and does not enter it at all when the subscriber does not record it, so the fix costs nothing there. The span is at `TRACE` level, so only a subscriber recording it was affected. (#332)

## Security
* `sse::Message` wrote `id`, `event` and comments as they were and split `data` only at `\n`, but an event stream ends a line at `\r` and `\r\n` too. A line break in a value ended its field, and a client read the rest of the value as fields of the event: `data("hi\revent: admin")` made the event an `admin` one, and an `id` or a comment holding `\ndata: ...` added to its data. `data`, `append` and `comment` now put each line of a value, split at `\n`, `\r` or `\r\n`, on a line of its own, as `json` does for a `RawValue`, and the client joins the lines of `data` back with `\n`; `event` and `id`, which hold one line, take a value up to its first line break. A `\r\n` in `data` is sent as `\n`, which a client reads the same. (#329)

# 0.15.1

## Added
* `App::with_header_read_timeout` sets how long a client has to send the head of a request; `header_read_timeout_secs` in the `[server]` section of a config file sets it too, `0` for no timeout. It is off by default (`Limit::Default` is no timeout), since the timer has a price on every request: hyper makes a new one for each request head and registers it with the timer wheel of the runtime, which every worker locks, and that halved the throughput of a plain-text HTTP/1 benchmark at about a million requests a second (hyper 1.12, tokio 1.54). It also bounds what comes before the head: the TLS handshake, and the first bytes of a connection, by which a server with both HTTP/1 and HTTP/2 or with WebSockets tells the protocol, or in which an HTTP/2 connection sends its preface. Past the preface HTTP/2 has no such timer, so the setting exists with the `http1` or the `tls` feature, and a server built with `http2` and `tls` alone applies it to the handshake and the preface. (#313)
* `EncodingKey::try_from_secret` and `DecodingKey::try_from_secret` build an HMAC key and return an error for an empty secret, as `try_from_env` does for a missing variable.
* `ContentDisposition::attachment` builds a `Content-Disposition: attachment` header from any file name, for a response that `file!` does not cover, such as a `stream!` of a file. `file!` takes an owned `String` as its file name too. (#315)

## Changed
* `EncodingKey::from_secret` and `DecodingKey::from_secret` panic on an empty secret, as `from_env` does on a missing variable: with an empty key anyone can sign a token the server accepts. They are called where the authentication is configured, before the server starts, so a misconfigured secret - an env var read with a fallback to `""`, say - stops the start instead of serving. `try_from_env`, `try_from_file` and their panicking forms refuse an empty variable or file the same way. jsonwebtoken 12 rejects empty HMAC keys, and the signatures stay as they were.

## Fixed
* `File` reads the file name of `Content-Disposition` as RFC 6266 has it: `filename*` (RFC 8187, UTF-8) before `filename`, a quoted name with its `\"` and `\\` escapes undone and a `;` inside it kept, and a name in UTF-8. It split the value on every `;`, trimmed the quotes and left the escapes, and lost a name that was not ASCII. (#315)
* A request body that is not a valid stream of its `Content-Encoding` - garbage, or a stream cut short - is answered with `400 Bad Request` by the decompression middleware, with the text `Decompression error: InvalidCompressedBody`. Most such bodies were answered with `500`: every malformed zstd, deflate and Brotli body, and a gzip body unless it was the header that was broken. The codecs report these faults as `ErrorKind::Other` or `UnexpectedEof` as often as `InvalidData`, so the middleware no longer goes by the kind: whatever the decoder raises itself is the client's, and what it passes on from the compressed side, such as the `413` of a decompression limit or of the body limit, keeps its status.
* `ContentType::multipart_custom` escapes a `"` or `\` in a boundary it quotes, where it wrapped them in quotes as they were. `Multipart::with_boundary` refuses such a boundary, so only a boundary passed to `multipart_custom` directly was affected. (#315)

## Security
* A client sending the head of a request a byte at a time could hold its connection for as long as it liked, and so could a client that never finished a TLS handshake, or connected and sent nothing, so a few of them took every permit of `with_max_connections`. hyper has a header read timeout, but it only runs with a timer set on the connection, and volga set none, so nothing could bound it. `with_header_read_timeout` bounds it now; it is off by default, for the price described under Added. A server with both HTTP/1 and HTTP/2, or with WebSockets, first reads the start of a connection to tell the protocol (`hyper_util::server::conn::auto`), before hyper's timer runs and with no timer of its own (hyperium/hyper#3756); volga bounds those bytes with the same timeout. The timer runs whenever the server waits for a request, so it also closes an HTTP/1 keep-alive connection left idle for that long between requests; it does not run while a handler works or a body is read. A connection that ends that way is logged at `debug` rather than `error`. (#313)
* `file!` wrote its file name into `Content-Disposition` as it was, so a name with a `"` ended the quoted string, and the rest of it became parameters of the header: `a"; filename="evil.exe` made a browser save `evil.exe`. The name often comes from the request, so a client could choose what the file is saved as. The header is now built by `ContentDisposition::attachment` (RFC 6266, RFC 8187): `"` and `\` are escaped in `filename`, non-ASCII characters are replaced by `_` there and the exact name is sent in `filename*`, so a non-ASCII name is no longer garbled, and control characters are replaced by `_`, where a CR or LF failed the response. The parts of a multipart response escaped their names already and build them through the same code now. (#315)
* `File::save` and `Field::save` joined the folder they were given with the file name the client sent, so `filename="../../x"` wrote outside of it, and an absolute name such as `/tmp/x` replaced the folder altogether, since `Path::join` drops the base for an absolute path. They now use only what follows the last `/` or `\` of the name, so the file stays in the folder, and answer `400 Bad Request` for a name with nothing usable left, such as `..` or one ending in a separator. `save_as`, where the caller picks the path, is unchanged, and so are `File::name` and `Field::try_get_file_name`, which return the name as sent. (#315)
* `async-compression` 0.4.52 -> 0.4.54, and volga requires it now: 0.4.54 is the first release to require `compression-codecs` 0.4.49 (Nullus157/async-compression#515), where 0.4.53 still allows 0.4.48. The Brotli decoder of `compression-codecs` accepted streams with the large-window extension, whose window of up to 1 GiB the header of a meta-block that is not the last one has allocated whole, before any output exists for the decompression limits to count, so a request body of 6 bytes made the server allocate a gigabyte. The decoder holds a stream to RFC 7932 now, whose window is at most 16 MiB, and request decompression answers a large-window stream with `400 Bad Request`. actix-http fixed the same in 3.20.3 (GHSA-7p9w-p5qm-5gc5). (#314)
* Request decompression accepted zstd frames declaring a window of up to 128 MiB, the default limit of zstd, and the decoder sizes its buffers from the window in the frame header, before any output exists for the decompression limits to count. It accepts windows of up to 8 MiB now, the limit RFC 9659 sets for the `zstd` content coding, and answers a frame with a larger one with `400 Bad Request`. zstd keeps to 8 MiB up to level 19; the `--ultra` levels 20 to 22 and `--long` use larger windows on large inputs, which an HTTP request body must not.
* `jsonwebtoken` 11.1 -> 12.0, which fixes remaining type confusion of the `sub`, `iss` and `aud` claims and rejects tokens with unknown critical header extensions (`crit`).
* `cookie` 0.18.2 -> 0.18.3, and volga requires 0.18.3 now (RUSTSEC-2026-0594): a process that forks and then seals private cookies on the forking thread in more than one of the resulting processes could seal them under the same nonce, which breaks their AES-GCM encryption. A server that never forks is not affected, and neither are signed cookies.

# 0.15.0

## Added
* `Error::with_header` adds a header to whatever response the error answers with, and `Error::headers` reads them back. The framework adds them to the response of the error handler that answers the error - the default one, `map_problem` or one of your own - unless that response sets the header itself, so a protocol header such as a `WWW-Authenticate` challenge or the `Allow` of a `405` survives `app.map_err(|e: Error| status!(500, ..))`. It is separate from `with_response`, which means "answer exactly this": the headers are added to an attached response as well. A handler answering with the error passes it on with its headers, and they are added once, where the error is answered in the end. (#292)
* `docs/api-design.md` has an error-handling section: `map_ok` sees the success path and explicit responses, `map_err` the rejections, on every level; a scope's handler covers the whole scope; framework rejections are `Err`, and error headers are applied over any handler's response. (#292)
* `FromRequestHead` makes a type of your own an extractor: a current user, a tenant, a locale. Such a type is a handler argument next to a body extractor and is taken in `with`, `filter` and `map_err`, as `Option<T>` and `Result<T, Error>`, from a single impl. It reads the request through `RequestHead`, which gives the headers and `extract` for any built-in extractor of the head or another `FromRequestHead`, and it declares what it resolves from the container through `dependencies`, for `App::run` to check. Reading the head is synchronous and boxes nothing, and such a type can read the path parameters next to a path extractor. Asynchronous work that an extractor depends on, such as loading a session row, goes to a middleware, which hands its result over through a scoped service. (#244)
* `docs/api-design.md` has an extraction section: what a user implements, what is only a bound, and which extractors exclude each other. (#244)
* `HttpRequestMut::map_body` and `try_map_body` replace the body of a request in `tap_req`, without taking the request apart: `req.try_map_body(decode)` is all a decompression middleware of your own takes. `try_map_body_async` is the form that reads the body on the way, to check a signature over it and put the bytes back for the handler. The body is read under the body limit of the request in a middleware as in a handler, and the new body under the same limit, so a body that grows on the way, such as a decompressed one, is answered with `413` once it goes over the limit, as the built-in decompression does. The headers are left as they are. (#300)

## Changed
* **Breaking:** `map_err` on a `Route` or a `RouteGroup`, and `map_problem`, which is built on it, covers its whole scope, whatever order it was registered in. It was a link in the middleware chain like any other and covered only what was registered after it: `.filter(..).map_err(h)` left the filter's rejection to the application's handler, and so did the natural order `.authorize(..).map_problem()` with its `401`. A route or a group now has one error handler, and a second `map_err` or `map_problem` replaces the first, as on `App`; the later one used to answer first, and the earlier one saw what it passed on. Unchanged, and now documented: a scoped handler answering with the error passes it on to the group around it and then to `App::map_err`, and the errors of the global middleware and of the application fallback reach `App::map_err` alone. (#292)
* **Breaking:** The rejections volga produces itself are errors, answered by the error handler. Several were responses that `map_err` and `map_problem` never saw and `map_ok` took for a success, so with `map_problem` a client got problem details on a `413`, plain text on a `429` and an empty body on a `401`. (#292)
  - `authorize`: `400`, `401`, `403` and `503`, with the `WWW-Authenticate` challenge and `Cache-Control: no-store` as error headers. The error says why - the challenge's description, or "Bearer token is missing" - and the default handler answers with that as a text body, where the body was empty.
  - Rate limiting: `429`, with the message it had.
  - The router: the default `404` for a path nothing answers and the `405` for a method its path does not have, with `Allow` as an error header. The default handler answers them with the reason phrase as a text body, "Not Found" and "Method Not Allowed", where the body was empty. A fallback of your own, `map_fallback`, answers with a response as before.
  - Static files: the `403` for a directory without listing or a path outside the content root, and the `404` where a fallback file is not configured.
  - Compression: the `406` for an `Accept-Encoding` naming nothing the server can produce, with `Vary` and `Accept-Encoding` as error headers.
  - Responses that are not rejections stay responses: a CORS preflight's `204`, a static file's `304`, the HTTPS redirect and the answer to an implicit `HEAD`.

  An error handler answering with a fixed status answers every one of these with it now: `app.map_err(|e: Error| status!(500, ..))` turns every `401`, `404`, `405` and `429` into a `500`. Answer with the error's own status, `e.status()`, as the docs and the examples do now. A `map_ok` that adds to or wraps every response no longer sees these, and one that rewrote the default `404` or a `401` moves to `map_err`, or to `map_fallback` for the `404`.
* **Breaking:** A request missing a header that `Header<T>` requires is answered with `400 Bad Request` instead of `404 Not Found`, with the same message: the request is malformed, and nothing is missing on the server. The same goes for `HttpHeaders::try_get` and for `rate_limiting::by::header`, which now answers as `by::query` does. `Option<Header<T>>` is unchanged. (#312)
* **Breaking:** `HttpRequest` stands last among the arguments of a handler, or the handler fails to build. It is handed the whole request, so `|id: u64, req: HttpRequest|` and `|Path(id): Path<u64>, req: HttpRequest|` are the order to write; the same two with `HttpRequest` first used to work. (#301)
* **Breaking:** A type of your own implementing `FromPathArg` is no longer a handler argument by itself: `|id: OrderId|` becomes `|Path(id): Path<OrderId>|`, `|user: String, id: OrderId|` becomes `|Path((user, id)): Path<(String, OrderId)>|`, and `Option<OrderId>` becomes `Option<Path<OrderId>>`. The call site names where it is read from, and a bare user type now means `FromRequestHead`. The built-in types are read bare as before (`|id: u64|`, `|id: Uuid|`), and `Path<(u64, OrderId)>` and `Valid<Path<T>>` are unchanged. (#244)
* **Breaking:** `FromRequest` and `FromRequestRef` are sealed. They are bounds, and stay public so that a helper generic over a handler can name them, but they are no longer implemented outside of volga: `FromRequest` never had any effect there, and a type implementing `FromRequestRef` was taken by middleware and not by a handler. Implement `FromRequestHead`, which serves both, and move `dependencies` there. `FromRequestParts` and `FromContainer` are removed, below. (#244)
* **Breaking:** `FromRequestParts` is removed. It did what `FromRequestRef` does, from the head of a request instead of the request, and every built-in extractor implemented both. `FromRequestRef` is the one bound left for what leaves the request in place, and `map_err` and `map_fallback` take it, as `with` and `filter` did: it reads the head through `RequestHead`, as `FromRequestHead` does, so `FromRequestRef::from_request` takes a `&RequestHead<'_>` instead of a `&HttpRequest`, and `ErrorHandler::extract` takes one instead of `&Parts`. Neither was implemented outside of volga, since `FromRequestRef` is sealed and an `ErrorHandler` of your own could not be registered. Code naming `FromRequestParts` as a bound names `FromRequestRef`, and code calling `T::from_request(&req)` calls `req.extract::<T>()`. (#303)
* **Breaking:** `FromContainer` is removed. It was the bound of the arguments of `tap_req` alone, and nothing outside of volga implemented it, since it is sealed. Code naming it as a bound names `FromRequestRef`. (#294)
* **Breaking:** `ClientIp`, `ShutdownHandle`, `BearerTokenService`, `Path<T>` and `NamedPath<T>` no longer implement `TryFrom<&Extensions>`, the cancellation token's guard no longer implements `From<&Extensions>`, and `ClientIp`, `Path<T>`, `NamedPath<T>` and `WebSocketConnection` no longer implement `TryFrom<&Parts>`: what they read is no longer in the extensions, and the extensions of a request are not exposed. Extract them from a request or a `RequestHead` instead. (#304)
* `tap_req` takes any extractor of the head after the request, as `with` and `filter` do: `|req: HttpRequestMut, page: Query<Page>|`, with or without `di`. It took only `Dc<T>`, and only with `di`; without it, it took the request alone. The extractors are read before the closure runs, so they describe the request as it arrives at that middleware, not as the closure leaves it. A `tap_req` taking `Dc<T>` is unchanged, and `App::run` still checks that what it resolves is registered. (#294)
* The built-in extractors of the head - `Dc<T>`, `Header<T>`, `HttpHeaders`, `Cookies` and its signed and private forms, `Uri`, `Method`, `ClientIp`, `HostEnv`, `ShutdownHandle`, `Config<T>`, `Authenticated<T>`, `Basic`, `Bearer`, `BearerTokenService` and the cancellation token's guard - implement `FromRequestHead`, the trait a type of your own implements, instead of three traits each. Next to a positional parameter they still take it rather than copy it, which a type of your own does, since it may read the parameters through `RequestHead::extract`. (#305)
* Extractors that cannot read one request together fail the build, with a message naming the rule, instead of every request. These are two extractors of the body, `HttpRequest` being one, and an extractor of the head after `HttpRequest`, which takes the head with it, all of which panicked and tore down the connection, and positional parameters next to `Path<T>` or `NamedPath<T>`, which answered `400`. No handler taking them could serve a request, and `|q: Query<T>, req: HttpRequest|` works as before. The check runs when the handler is instantiated, so `cargo build` and `cargo test` report it and `cargo check` does not. (#244)
* `HttpRequestMut::into_parts` and `HttpRequestMut::from_parts` are deprecated, and go before 1.0. They were there to replace the body, and handed out the head of the request with it, whose extensions hold the request scope and the container and are not exposed otherwise: `parts.extensions.clear()` in a `tap_req` took them from every extractor after it. Replace the body with `map_body`, `try_map_body` or `try_map_body_async`, and change the headers with the methods `HttpRequestMut` has for them. (#300)
* Extraction no longer takes the request apart. `HttpRequest` keeps its head apart from its body, and the extractors of a handler read the head in place, so the future of a handler holds the request once instead of three times: 1160 bytes down to 488 for a handler taking a `u64`. It is less to allocate and to copy for every request, and most of the branches left in that code were there to keep track of those moves. A handler taking `HttpRequest` no longer allocates for it and keeps its query cache, and `path_args` is complete next to a path extractor, where it used to be empty. A positional `String` still takes its value without a copy, unless a `FromRequestHead` or `HttpRequest` next to it can read the parameter too. (#301)
* `HttpRequest` is 144 bytes smaller. The cache of `query_args`, which almost no request fills, is boxed, and allocated the first time `query_args` is called for a request. The future of a handler holds the request and copies it for every request, so it is 144 bytes smaller too, and 288 for one taking `HttpRequest`. With the 8 bytes the request scope below adds, the request is 296 bytes, down from 432, and the future of a handler is 352 bytes for one taking a `u64`, from the 488 above, and 608 for one taking `HttpRequest`, from 880. `rate_limiting::by::query` looks its parameter up in the query string in place, without the cache, and allocates nothing. (#302)
* The request scope - the framework's own per-request state: path parameters, client IP, cancellation token, body limit and the rest - is a field of `HttpRequest` instead of an entry of its extensions. Reading it is a pointer away instead of a hash probe and two indirect calls, so a handler taking positional parameters reads them with no lookup at all: one taking a `u64` is 169 IR instructions instead of 240 and 9 conditional branches instead of 15, one taking four is 514 instead of 798 and 30 instead of 54, and neither makes an indirect call where they made 2 and 8. `ClientIp`, `CancellationToken`, `ShutdownHandle`, `Config<T>`, `Path<T>`, `NamedPath<T>`, the body limit, decompression, rate limiting and `authorize` read it the same way. The request is 8 bytes larger, and a request with nothing else in its extensions is built with two allocations fewer. (#304)
* The default error handler no longer gives an error an instance before rendering it, and a request no longer clones its URI for it: the handler answers with the error's message alone and never read the instance. A handler of your own still gets it. (#292)

## Fixed
* The `signed-cookie` and `private-cookie` features, and `cookie-secure`, which enables both, build on their own. They enabled the `cookie` dependency but not the `cookie` feature, so the module their types live in was left out. (#312)
* The `compression-zstd` feature builds without `compression-brotli` and `compression-gzip`. The encoding chosen for `Accept-Encoding: *` named gzip, which such a build does not have, where it means zstd.
* The docs of `rate_limiting::by::query`, `by::path` and `by::cookie` said that the name is matched case-insensitively. It is matched exactly, as it always was; only header names are case-insensitive. (#302)
* An error response carries the CORS headers. The CORS middleware added them to `Ok` responses only, so an error - a handler's `Err`, an extractor's, a `413` - was answered without `Access-Control-Allow-Origin`, and a browser reported a blocked origin instead of the error. The middleware now adds its headers to an error passing through it, as error headers. (#292)

## Security
* `zstd` 0.14.0 -> 0.14.3, `zstd-safe` 8.0.0 -> 8.2.0 and `zstd-sys` 2.1.0 -> 2.1.2 in `Cargo.lock`, resolving RUSTSEC-2026-0391, RUSTSEC-2026-0398, RUSTSEC-2026-0403 and RUSTSEC-2026-0410.
* `quinn-udp` 0.5.14 -> 0.5.16 and `rustix` 1.1.4 -> 1.1.6 in `Cargo.lock`, resolving RUSTSEC-2026-0538 (a receive loop that can spin after a truncated datagram) and RUSTSEC-2026-0486 (unsound `xattr` functions). volga builds no `quinn-udp`: the lockfile keeps it for a feature of `reqwest` that nothing enables. It reaches `rustix` through `tempfile` (feature `test`) and calls no `xattr` function.

# 0.14.1

## Added
* `App::set_bearer_auth`, `App::set_oauth`, `App::set_cache_control`, `App::set_http2_limits` and `App::set_decompression_limits` install a config built elsewhere, as `set_cors` and `set_tls` do. Every `with_X(closure)` on `App` that builds a config object now has a `set_X(config)` peer. `set_X` replaces the config whole, where `with_http2_limits` and `with_decompression_limits` hand the closure the limits already set. (#291)

## Changed
* `docs/api-design.md` writes down one naming rule per level. On `App` the prefix encodes the phase: `with_*`, `set_*` and `without_*` take `self` and build the server or define policies, `use_*` and `map_*` take `&mut self` and change the pipeline or the routes. On `Route` and `RouteGroup` the name says where the policy comes from: `with_X` defines it in the call, `X()` / `X_with(name)` / `disable_X()` select one defined on `App`. When the question is the same, the name is the same on every level. (#291)
* `Route::cache_control` and `RouteGroup::cache_control` are renamed to `with_cache_control`, the name `App` already used: the policy is defined in the call and means the same on all three levels, like `with_body_limit`. The closure is `FnOnce` on all three, `App`'s included. The old names stay as deprecated aliases. (#291)
* `App::use_problem_details` is renamed to `App::map_problem`, the name `Route` and `RouteGroup` already used. It is `map_err` with a handler of volga's own, so `app.map_err(h); app.map_problem();` replaces `h`, and the other way round. The old name stays as a deprecated alias. (#291)
* `ValidPath<T>` is renamed to `ValidNamedPath<T>`. It is `Valid<NamedPath<T>>`, but next to `ValidJson`, `ValidQuery` and `ValidForm`, each `Valid` over the extractor it is named after, it read as a validated `Path<T>`, the positional extractor. There is no alias over `Path<T>`, since a `Path<T>` of several parameters is a tuple and a crate of yours cannot implement `Validate` for one; a single parameter of a `FromPathArg` type of your own is still validated as `Valid<Path<T>>`. `docs/api-design.md` writes the rule down: an alias over a wrapper is named after the wrapper and the type inside it. The old name stays as a deprecated alias. (#293)

## Security
* `rustls-webpki` 0.103.15 -> 0.103.16, `webpki-roots` 1.0.8 -> 1.0.10 and `webpki-root-certs` 1.0.7 -> 1.0.10 in `Cargo.lock`, resolving RUSTSEC-2026-0382, RUSTSEC-2026-0381 and RUSTSEC-2026-0383: certificate verification could accept distrusted intermediates, and the bundled roots trusted distrusted emSign intermediates. volga reaches `rustls-webpki` through `rustls` (features `tls`, `oauth-client`, `test`), `webpki-roots` through `hyper-rustls` in `volga-oauth-client` (feature `oauth-client`), and `webpki-root-certs` through `reqwest` (feature `test`). The published crates already allow the fixed releases, so an application picks them up with `cargo update -p rustls-webpki -p webpki-roots -p webpki-root-certs`.

# 0.14.0

## Added
* `ContainerBuilder::require` in `volga-di` declares something outside the container that resolves services from it, such as a request handler, so that `validate` reports the types it names and nobody registered: one `Issue::Unregistered` per type, listing everything that resolves it. `volga::di::error` exports `Issue` and `ValidationError` alongside `Error`. (#284)
* `FromRequestRef::dependencies`, `FromRequestParts::dependencies` and `FromContainer::dependencies` declare what an extractor resolves from the DI container, for the startup check below. They declare nothing by default. (#284)
* `FromPathArgs::ARITY` gives the numbers of path parameters a type can be read from, for the check below to hold a route against when a handler takes `Path<T>` of it. The default takes any number. (#283)

## Changed
* **Breaking:** `Dc<T>` no longer implements `DerefMut`. It used `Arc::make_mut`, which clones the value on the first write while another handle exists, and the container holds one for every singleton, and for a scoped service until its request ends. A write through `Dc<T>` changed a private copy that nothing else saw. A service with changing state keeps it behind interior mutability - a `Mutex`, an `RwLock`, an atomic - and changes it through `&self`; `Dc::cloned` gives a copy of your own. The docs of `Dc<T>`, `App::add_singleton` and the `di` module now say how each lifetime is shared. (#285)
* **Breaking:** `App::run` refuses to start when a handler or a middleware takes a service nobody registered, as it already did for a service that depends on one. Such an app used to start and answer `500` on every request that reached it. The error names the type and everything that takes it: "`app::Db` is not registered, and is resolved by `GET /users/{id}`, `with` on group `/api`". (#284)
  - Covered: handlers, `map_ws` and `map_msg`, `map_err`, `map_fallback`, group fallbacks, and `with`, `filter`, `map_ok`, `map_err` and `tap_req` of the app, a group or a route. `SignedCookies` and `PrivateCookies` count as taking their key.
  - Only what can still run is checked: not a route, `map_err` or fallback that a later call or `use_problem_details` replaced, and not a group's middleware attached to nothing, including a static mount turned down at startup.
  - `Option<Dc<T>>` opts out, since it says the service is optional; `Result<Dc<T>, Error>` does not.
  - Services resolved at run time - through `HttpContext::resolve`, a `Middleware` passed to `attach`, or the `Container` itself - are not seen and still fail the request.
* **Breaking:** Mapping a handler that reads more path parameters than its route declares panics where it is mapped, naming the route: "`GET /sum`: the handler reads 2 path parameters, but the route declares 0". Such a handler compiled and answered `500` on every request - `app.map_get("/sum", |x: i32, y: i32| ...)` among them, the way 19 examples in the docs were written; they declare `/sum/{x}/{y}` now. (#283)
  - Counted: positional parameters (`|id: u32|`, a `FromPathArg` type of your own), each taking the next one, and `Path<T>`: a tuple of `N` needs at least `N`, a single type exactly one, so `Path<OrderId>` on `/users/{user_id}/orders/{order_id}` panics too.
  - Checked: `map_*` of the app and of a group, where a group's prefix declares parameters as a route does, `map_ws`, `map_msg`, `map_fallback`, and a group's fallback against the parameters its prefix declares.
  - `Option<T>` and `Result<T, Error>` opt out, since they read `None` or an `Err` instead, so `|page: Option<u32>|` still serves both `/posts` and `/posts/{page}`. A handler may still read fewer parameters than its route declares, and a tuple the first of several.
  - Not checked: `NamedPath<T>`, which reads by name, and middleware.
* A filter returning `false` answers `400` with "Request rejected by filter". It said "Validation: One or more request parameters are incorrect", which fits a filter checking parameters but not the usual one, checking an API key or a header - and since a global filter also decides requests no route matches, a request for a path that does not exist was told the same. A filter that wants a status or a message of its own returns `Err`, as before: `Err((StatusCode::UNAUTHORIZED, "missing API key"))`. (#286)
* A request body over the limit answers `413` with "request body is larger than the limit", in place of http-body-util's "length limit exceeded", which named neither the body nor the limit - and with that message however the body is read. `Json<T>` and `Form<T>` no longer put "JSON parsing error" or "Form Data parsing error" in front of it, nor `File` "File Stream error": a body refused for its size, often before a byte of it was read, was never parsed. Any other error reading the body goes on as it is too; only a body that does not deserialize is a parsing error. The limit is not in the message, since every body would need a word more to keep it; `HttpRequest::body_limit` reports it. An application matching on the old wording has to change. (#277)
* `Route::cors_with` and `RouteGroup::cors_with` name the policy they cannot find and how to add it, and the panic points at the call instead of a line inside volga: `` CORS policy "admin" is not configured; add it with `App::with_cors(|cors| cors.with_name("admin") ...)` ``. It said "cors policy". (#287)

## Fixed
* A handler taking `HttpRequest` reads the path parameters of its route: `HttpRequest::path_args` returned none, and `extract` failed for `Path<T>` and `NamedPath<T>`. The parameters were taken out of the request for the extractors that read them by position or by name, even where the handler took none of those. For the same reason `map_ws` and `map_msg`, which run their handler on such a request, handed it no path parameters: `map_msg("/ws/{room}", |msg: String, room: String| ...)` answered `500` to every handshake. A handler taking a path parameter besides `HttpRequest` still reads it alone.
* `Dc<T>` is `Clone` for every `T`. The derived impl required `T: Clone`, though a clone only copies the `Arc`, so a `map_msg` handler, whose arguments are cloned for every message, could not take `Dc<T>` of a service that is not `Clone`.
* `Multipart` answers a body over the limit with what the body failed with. It kept the `413`, but said "Multipart error: failed to read stream", multer's wording, which left out why. (#277)

# 0.13.3

## Changed
* A static bearer key that cannot serve the configured algorithms stops the app at startup: `App::run` returns an error that names the key and the algorithms. A decoding key must be of the family of every algorithm `with_alg` configures, an encoding key of the family of the first: `HS*` takes an HMAC secret, `RS*` and `PS*` an RSA key, `ES*` an EC key, `EdDSA` an Ed25519 key. Such a key refused every token, or failed every `encode`, and nothing said why until a request came in. An RSA public key set without `with_alg`, which keeps the default `HS256`, is one of them. (#280)

## Fixed
* `BearerAuthConfig::with_alg` replaces the default `HS256` on its first call instead of adding to it; later calls add to the list, so `with_alg(Algorithm::RS256).with_alg(Algorithm::PS256)` accepts `RS256` and `PS256` tokens. With `HS256` left in the list, a static RSA, EC or Ed25519 decoding key validated no token at all: jsonwebtoken verifies only when every accepted algorithm is of the key's family. With an HMAC secret, `with_alg(Algorithm::HS512)` accepted `HS256` tokens as well, and does not any more; an application that wants both names both, `with_alg(Algorithm::HS256).with_alg(Algorithm::HS512)`. A config without `with_alg` keeps `HS256`. The OAuth issuer path was not affected, since it pins the algorithm to the key from the issuer's JWKS. (#280)
* `BearerTokenService::encode` signs with the first algorithm `with_alg` names, `HS256` by default. It always signed `HS256`, so it failed on every call with an RSA, EC or Ed25519 encoding key, and with the fix above `with_alg(Algorithm::HS512)` would have refused the tokens it issued. (#280)
* `BearerAuthConfig::with_iss` makes the `iss` claim required, as `with_aud` does for `aud`. A token signed with the configured key that carried no `iss` passed the issuer check, since jsonwebtoken compares `iss` only when the token has one - so a key that signs more than one kind of token, such as an HMAC secret several services share, got past it with any of its tokens without an `iss`. An application that sets `with_iss` and receives tokens without `iss` now refuses them with `401`; one that accepts them leaves `with_iss` out. An empty set is a no-op, as with `with_aud`; it used to refuse every token that carried an `iss`. (#281)

# 0.13.2

## Added
* `OAuthConfig::with_jwks_uri`, and `jwks_uri` in `[oauth.client]`: the key store fetches the issuer's JSON Web Key Set from that URL and skips discovery. This is for a server that cannot reach the URL tokens carry in `iss`, such as an issuer at `http://localhost:8787` that a container reaches as `http://host.docker.internal:8787`, or a Kubernetes service behind a public ingress host. Pointing `with_issuer` at the internal URL did not help: discovery requires the metadata's `issuer` to equal the URL it was fetched from, the metadata's `jwks_uri` names the public host, and tokens would have to carry the internal URL in `iss`. `with_issuer` is still required, and is still the `iss` tokens must carry. The rest works as with discovery: the lazy first fetch, the refresh on an unknown `kid`, `with_max_key_age`, the stale set served while the URL is unreachable and the `503` before any keys have loaded. The transport policy applies to the URL, so a plain `http` one needs `require_https(false)`. (#278)
* `DecodingKey::from_jwk` builds a static verification key from a JSON Web Key, the form an issuer publishes its keys in, alongside the PEM constructors. It takes one key as JSON text. The algorithm still comes from `BearerAuthConfig::with_alg`, and a key loaded this way does not follow rotations. (#278)

# 0.13.1

## Added
* `RouteGroup::with_body_limit` and `Route::with_body_limit` set the request body limit of a route group or of a single route, in place of the application's, and can raise it as well as lower it. `without_body_limit` at either level removes it, for a handler that streams the body and enforces a limit of its own. The most specific limit wins: a route's over its group's, a nested group's over the one around it, a group's over the application's. A group's limit covers its fallback as well, and `HttpRequest::body_limit` reports the limit the request got. `Limit::Default` is the framework default (5 MB), not the limit around it. (#273)

## Changed
* A request whose `Content-Length` is over the body limit is refused with `413` as soon as its body is read, before any of it is: a client that sent `Expect: 100-continue` gets the `413` instead of `100 Continue`, and never sends the body. A body of undeclared length is still refused once it has sent more than fits. A handler that reads only the start of such a body used to get the part that fit, and gets the `413` now; one that never reads the body is not affected. (#273)
* A request body refused part of the way through yields one `413` and ends: later reads return the end of the body without reading any more of it. 0.13.0 went on reading the rest and failed every frame after, so a handler that reads on past an error read the whole body nobody wanted. (#273)

## Fixed
* A request body over the limit answered `400 Bad Request`. It answers `413 Content Too Large` (RFC 9110 Section 15.5.14), whether it is read through `Json<T>`, `Form<T>`, `File`, `Multipart` or by hand, with the same message as before. (#273)
* With the request body limit on, which is the default, a request body over a decompression limit answered `400` instead of `413`: the body limit wrapped the decompressed body and turned the error into one of its own. A body that fails to read keeps the status of the error underneath it in `Json<T>`, `Form<T>`, `File` and `Multipart` as well. (#273)
* Over HTTP/1, a response sent before the request body was read to the end - a `413` for a body over the limit, a `401` refusing an upload - could be lost. The connection cannot be reused with part of a body unread, so it is closed after the response; closing it while the body was still arriving made the kernel answer with a TCP reset, which could reach the client ahead of the response, as "connection reset" or "broken pipe". On Linux over loopback, every such response to a 4 MB body was lost. The server now lingers on a connection it closes while the client may still be sending: it reads and throws away what still arrives until the client closes its side, for 2 seconds at most, and for 500 ms at most once nothing arrives. A graceful shutdown waits for a lingering connection as it does for one still being served, so `App::run` does not return - and drop the runtime under it - with one still open. A connection the client closes first is closed at once, as before. HTTP/2 was not affected, since it ends the stream alone and keeps the connection; an HTTP/2 connection lingers only when the server closes it as a whole, after a `GOAWAY`. (#273)

# 0.13.0

## Added
* `FromPathArg` is public, together with `PathArg` and `PathArgs`, in `volga::http::endpoints::args`. A type implementing it is a path parameter: a handler argument (`|id: OrderId|`), an element of a `Path<(..)>` tuple, or the `T` of `Path<T>`. `PathArg::parse` goes through `FromStr` and answers `400` on failure, so a newtype takes one line. `PathArgs::iter`, `len` and `is_empty` make `FromPathArgs` implementable. (#269)
* The `uuid` feature, part of `full`, makes `uuid::Uuid` a path parameter: `|id: Uuid|`, `Path<Uuid>` and `Path<(Uuid,)>`. (#269)
* `Path<T>` takes a single type as well as a tuple: `Path<u32>`. Unlike `Path<(u32,)>`, it answers `500` unless the route declares exactly one parameter, so `Path<OrderId>` on `/users/{user_id}/orders/{order_id}` cannot read the user's id. (#269)

## Changed
* **Breaking:** the router percent-decodes the path once, segment by segment, and every extractor reads the decoded value. (#252)
  - Positional extractors (`String`, `u32`, `Path<T>`, `FromPathArg` types) read `John%20Doe` as `John Doe`, `100%25` as `100%` and `%31` into a `u32` as `1`. `PathArg::value` returns the decoded value. `+` stays a plus sign.
  - `%2F` decodes to `/` inside its segment and never splits it: `GET /users/a%2Fb` binds `"a/b"` on `/users/{id}` and does not reach `/users/a/b`. A catch-all tail is decoded whole, so `GET /files/a%2Fb/c` binds `"a/b/c"`. The raw path stays in the request's URI.
  - A malformed escape (`%zz`, a trailing `%2`) or escapes that are not UTF-8 (`%FF`) answer `400` before routing, through the global middleware and the error handler, as a `404` does. `NamedPath<T>` used to accept both.
  - A literal segment written with a percent-escape (`/lit/a%20b`) panics where it is mapped, since it would only match `a%2520b`. Write the text it spells: `/lit/a b`. The prefix of a static file mount is checked the same way.
  - A static file mount matches its prefix against the decoded segments, as the router does, so `/st%61tic/app.css` and `//static/app.css` are served under `/static`. It leaves a malformed path to the router, so that `400` reaches `map_err` and problem details instead of bypassing them.
* The compile error for a handler argument that is not an extractor names `FromPathArg` as the missing trait, and says that implementing it makes a type a path parameter. For `Path<T>` of a struct with named fields, it points to `NamedPath<T>`. (#269)

## Fixed
* A handler taking more positional path parameters than its route declares panicked on every request, dropping the connection, or the whole process under `panic = "abort"`. It answers `500` now, and an extra `Option<T>` reads `None`. (#269)
* The value a handler got for a percent-encoded parameter depended on the extractor. Positional extractors read it undecoded, `NamedPath<T>` decoded it leniently (a malformed escape kept, invalid UTF-8 replaced with `U+FFFD`), and the static file server decoded it strictly. See Changed. (#252)
* A literal segment that is percent-encoded on the wire, such as `/caf\u{e9}` or `/lit/a b`, could never match, since the router compared literals with the raw path. `GET /caf%C3%A9` now reaches `/caf\u{e9}`. (#252)

# 0.12.0

## Added
* `volga::error::IntoError`: the `Err` of a handler's `Result<T, E>` goes to the error handler as an `Error`. It is implemented for volga's own error types (`std::io::Error`, `serde_json::Error`, `Infallible` and the rest), `StatusCode`, `(StatusCode, E)`, strings (`500`), `Box<dyn std::error::Error + Send + Sync>` (`500`) and `Problem<E>`, and not for integers. Every `IntoError` type also gets `From<T> for Error`, so `?` converts it too, and a type of your own needs this one impl. (#262)
* `Error::with_response`, `has_response` and `take_response`: an error can carry the response it answers with, such as a JSON body or a `Problem`, and still reach `map_err`. The default handler and `use_problem_details` send that response unchanged, with the error's status. (#262)
* `IntoError::describe_openapi` (feature `openapi`) lets an error type describe its responses. `Result<T, E>` now describes both `T` and `E`. (#262)
* WebSocket conversions (`map_msg`, `WebSocket::on_msg`, `send` and `recv`, `WsSink::send`, `WsStream::recv`) accept any error that converts into `Error`, not only `Error` itself. As a result, a `map_msg` handler can reply with a `Message`. (#262)
* A `custom_error` example.

## Changed
* **Breaking:** a handler's `Err` is now handled as an error, not as a second response. `E` must be `Error` or implement `IntoError`, instead of implementing `IntoResponse`, and the error goes through the error handler. This applies to handlers, `map_err`, `map_fallback`, `with` and `map_ok`. (#262)
  - `Err(String)` and other strings answer `500` instead of `200`. This still compiles, so nothing flags it.
  - `Err(StatusCode)` and `Err(Problem)` keep their status but now reach `map_err`. `Err(StatusCode)` answers with its canonical reason instead of an empty body, or with problem details under `use_problem_details`.
  - `Err(HttpResponse)`, `Err(Json<T>)` and other response types no longer compile.
  - A type with its own `From<T> for Error` still converts with `?`, but can't be a handler's `Err` until it implements `IntoError` in place of `From`.
* `Error` is 32 bytes instead of 48 on 64-bit targets, and an extractor's `Result<T, Error>` shrinks with it whenever `T` is smaller than 48 bytes. (#262)
* The compile error for a handler's return type names `IntoError` as the requirement for a `Result`'s `Err`.
* **Breaking:** a filter's `Err` is converted through `IntoError`, as a handler's is, instead of being boxed as a `Box<dyn std::error::Error + Send + Sync>`. `E` must be `Error` or implement `IntoError`, and `FilterResult::with_error` takes the same types and answers as `Err` does. (#267)
  - An error type with a status of its own answers with it from a filter as well: `OAuthError` by its code (`invalid_token` -> `401`, `insufficient_scope` -> `403`), `ValidationError` by its status, a type of your own by its `into_error`. `Err(StatusCode)`, `Err((StatusCode, E))` and `Err(Problem)` now compile in a filter. Each of these used to answer `400` unless converted with `Error::from` first.
  - A string or a `Box<dyn std::error::Error + Send + Sync>` still answers `400` from a filter, where a handler answers `500`: it carries no status of its own, and a filter's error is taken for the reason the request is refused. A boxed `Error` or `std::io::Error` keeps its status.
  - A type implementing `std::error::Error` but not `IntoError`, such as `ParseIntError`, or `anyhow::Error` until #264, no longer compiles as a filter's `Err`. Return it as `(StatusCode::BAD_REQUEST, err)`, or implement `IntoError` for a type of your own. The compile error names what a filter can return, instead of only saying that the closure does not implement `Filter`.

## Fixed
* A filter answered `400` for every `Err`. A `volga::Error` was wrapped in a new `400` error, so the status it was created with, its instance and the response attached with `Error::with_response` were lost, and `map_err` got the wrapper with the error nested inside. A filter returning `Err(Error)`, or `FilterResult::with_error` given one, now answers with that error as it is, as a handler does: `Err(Error::from_parts(StatusCode::UNAUTHORIZED, ..))` answers `401`. An `Err(std::io::Error)` answers with the status its kind maps to, as from a handler (`NotFound` -> `404`, `PermissionDenied` -> `403`, `Other` -> `500`), so a filter's `Err` is no longer always a `4xx`. `false` and a string still answer `400`; for the other error types, see Changed. (#263)

# 0.11.2

## Added
* `volga::openapi::OpenApiSchema`, also exported from `volga-open-api`. It was public but unreachable, so `with_request_schema` and `with_response_schema` could not be called from outside the crate.
* `OpenApiRouteConfig::with_query_schema` describes query parameters by hand from an object schema: one parameter per property, required as the schema's `required` list says, replacing a parameter of the same name. (#220)
* `OpenApiRouteConfig::undescribed_inputs` lists the handler inputs an operation describes without their fields, as `UndescribedInput`s (see Fixed). Describing one by hand removes it. (#220)
* `OpenApiRegistry::describe_route_as` and `OpenApiRegistry::remove_position`, the registry primitives behind routes that name one position differently (see Fixed). (#253)

## Fixed
* A type with a `#[serde(flatten)]` field was published with none of its fields, and nothing said so: a `Json<T>` or `Form<T>` body as an object without properties, with a `{}` example the server rejects, and a `Query<T>` with no parameters. serde reads such a struct as a map, which names no fields, so they are still not inferred. Debug builds now name each such input at startup, with how to describe it by hand; the example is dropped, and a type containing such a struct, such as a `Vec` of them, is described as any value rather than as that struct's object. Real maps are not reported, including maps keyed by a `#[serde(field_identifier)]` enum. A struct with its own `#[serde(expecting = "..")]` is taken for a map, as before. (#220)
* Routes naming one position differently - `GET /users/{id}` beside `POST /users/{name}`, allowed since #226, or `GET /files/{*path}` beside `POST /files/{id}` - were described as separate paths, which OpenAPI 3.0 forbids, so validators rejected the document. Each document now describes them under one path, named as most of its routes there are written (alphabetically first on a tie), and renames the other routes' path parameters by position. The wire reads path parameters by position, but the handler's own names are no longer the ones described, so debug builds report each renamed route at startup. (#253)
* A route with a request body of its own but no example - one described by hand, or a flattened type - took the example of an enclosing group's body, of another type. A group's example now reaches a route only with the group's body. (#260)

# 0.11.1

## Added
* `RouteGroup::map_fallback`: a fallback scoped to the group's prefix, answering any method where no route is mapped under it - a route still answers `405` for a method it lacks. The router resolves it like a route, so the most specific prefix wins: `/api/v2` over `/api`, and `/api` over a `/{*path}` route or an SPA shell under `/`. The middleware and CORS policy of the group and of every enclosing group apply, so an unknown path under an `authorize`d group is refused like a known one. It takes the arguments `App::map_fallback` takes and binds only the parameters of its prefix. It is not listed or described in OpenAPI, and `HttpContext::matched_route` is `false` for it, so a CORS preflight it alone answers gets no `204`. Mapping another one at the same prefix replaces it. (#257)

## Changed
These apply on upgrade, with no API break and no opt-in:
* The fallback file answers `GET` and `HEAD` only; any other method gets `405` with `Allow: GET,HEAD`, as a route does for a method it lacks. It used to answer every method with the shell and `200`, so a mistyped API call got HTML where it expected a `404`. A client relying on the shell from a write gets the `405`. (#256)
* `map_fallback_to_file` - and `use_static_files` with a fallback file - serves the file through an implicit `GET` route at the mount point and at `{*path}` below it, instead of taking the application's fallback slot. It no longer replaces `map_fallback` or is replaced by it. Routes at a path answer ahead of it, a `GET` route mapped at one of its positions takes that position over, and it stays out of the route listing and OpenAPI. Under a root mount every path has a route, so a non-`GET` request that used to reach `map_fallback` gets `405`. (#256)

## Fixed
* A throughput regression from 0.11.0: every request cloned the server's `ShutdownHandle`, whose `CancellationToken` locks one server-wide mutex on clone and drop, so requests queued on it under load. The handle is now cloned once per connection, and the token only for a handler that extracts `ShutdownHandle`. Plaintext benchmark, requests a second: 932K before, 1017K after, 1045K for 0.10.1. (#259)
* A route mapped twice in one group under two spellings - `/{id:integer}`, then `/{id}` - ran the group's middleware twice per request, and a sub-group respelling its parent's route did the same to the parent's. The group now records a route once, under the spelling it was mapped as last. (#258)
* `RouteGroup::use_static_files` served the fallback file across the whole application, and outside the group's middleware. It is served under the group's prefix now, inside its middleware, as the group's files are. (#257)

# 0.11.0

## Added
* Synchronous request handlers. A handler with nothing to await - formatting, arithmetic, a lookup, a check of a header - can be a plain `fn` or a closure returning its response directly, instead of opening an `async` block to hand back a ready future: `app.map_get("/sum/{x}/{y}", |x: i32, y: i32| x + y)`. The shape is read off the signature, and extraction, OpenAPI description and the response are the same as for the asynchronous form. Extractors still run before the handler, so `Json<T>`, `Form<T>`, `Query<T>` and `Dc<T>` arrive with the body already read. Accepted by `map_get` ... `map_query`, `map`, their `RouteGroup` counterparts, `map_fallback`, `map_err` and `map_conn`, and by `map_msg` for a WebSocket message handler returning its reply directly: `app.map_msg("/ws", |msg: String| format!("echo: {msg}"))`. (#250)
* Synchronous middleware: `filter`, `map_ok`, `map_err` and `tap_req` accept a closure returning its verdict, response or request directly - `app.filter(|headers: HttpHeaders| headers.get_raw("x-api-key").is_some())` - on `App`, `Route` and `RouteGroup`. `wrap`, `with` and `attach` stay asynchronous, since what they exist for is awaiting `next`.
* `volga::blocking(f)` runs a synchronous handler on Tokio's blocking pool instead of the runtime worker that polls the request, for bodies that actually block: `std::fs`, a synchronous database driver, a long computation. The extractors still run on the worker. A panic in the handler is resumed on the task awaiting it, as it would have been inline; the offloaded call is not cancelled with the request, and a body that should stop early can check a `CancellationToken`. The handler is shared, not cloned per request, so what it captures does not need to be `Clone`.
* `volga::marker::{Async, Immediate}`, the markers that tell the two shapes apart, and `volga::http::BlockingFn`, the type `blocking` returns.
* Catch-all route parameters: a route's last segment can be `{*name}`, which binds the rest of the path as one value - `app.map_get("/files/{*path}", |path: String| ...)` answers `GET /files/a/b/c.txt` with `path = "a/b/c.txt"`. It reads at least one segment, so `/files` is not answered by it and can be mapped on its own; the value is the path as the request wrote it, trailing separator included and nothing percent-decoded, as for a single-segment parameter. At every position a literal is read first, a parameter second and a catch-all last, and the first position two routes differ at decides between them, in any registration order: `/assets/{*path}` answers `/assets/app.js` ahead of `/{lang}/{page}`. A segment after a catch-all - a group prefix ending in one included - panics where the route is mapped, and one verb naming the catch-all twice panics as a parameter named twice does (#226). Catch-all routes are listed as `{*name}` and described in OpenAPI as the path parameter `{name}`; a catch-all sharing its position and method with a parameter route - `/files/{name}` beside `/files/{*path}` - would be the same templated path there, so it is left out of every document the parameter route is described in, with a warning at startup in debug builds, and stays in the documents only it is bound to. The tail is not normalized: a `..` segment reaches the handler as it was sent, and a handler joining the value onto a directory has to reject it. (#227)
* `App::with_shutdown_timeout(Duration)` and the `[server] shutdown_timeout_secs` config key set how long a shutdown waits for open connections to finish before it closes them. The default stays 10 seconds; `Duration::ZERO` closes them right away. (#254)
* `ShutdownHandle` is an extractor, available whether or not the app was given one with `App::with_shutdown`. Its `cancelled()` resolves as soon as the shutdown starts, so a response that never ends on its own can end itself rather than hold the shutdown up until the timeout: `SseStream::new(events.take_until(shutdown.cancelled()))`. The request's `CancellationToken` is not cancelled then, since requests in flight are still answered. (#254)

## Changed
* **Breaking:** the handler and middleware traits gained a marker parameter, defaulted to the asynchronous shape - `GenericHandler<Args, M = marker::Async>`, and likewise `MapErr`, `Filter`, `MapOk`, `TapReq` and `ws::MessageHandler` - and every method registering one takes it as its last generic parameter. The marker is inferred, so handler code is unaffected, and a bound written without it, such as `F: GenericHandler<Args>`, keeps its meaning. What breaks is a call site that spells the generics out: `app.map_get::<_, _, (i32,)>(..)` becomes `app.map_get::<_, _, (i32,), _>(..)`. `App::map` and `RouteGroup::map` renamed their method parameter from `M` to `V` to make room for it, and `map_msg` and `MessageHandler` renamed their message type parameter from `M` to `Msg`; both keep their positions. `ErrorFunc` and `FallbackFunc` gained the marker as a defaulted last parameter, so naming them is unaffected.
* The compile error for something that is not a handler names both shapes: "an `async fn` or a closure returning a future, or a plain `fn` or closure returning a response directly".

## Fixed
* `NamedPath<T>` read a path parameter through form decoding, so a literal `&` split it into two fields - `/users/a&admin=true` deserialized `id = "a"` and `admin = true` into a struct with both - and a `+` became a space, `/files/C++` reading as `C  `. Both are kept as written now, as they are in a path (RFC 3986 Section 3.3). Percent-escapes are still decoded, as before, while positional extractors such as `String` and `Path<T>` still read the value undecoded. (#251)
* A route mapped again under another spelling of its pattern - `/users/{id:integer}`, then `/users/{id}` - replaces the first in the router, but its OpenAPI operation kept the replaced registration's configuration merged into the new one: a description or response the new handler never declared stayed in the document. The replaced configuration is dropped now. (#251)
* A `Json<T>` sent over a WebSocket - the reply of a `map_msg` handler, or `WebSocket::send` / `WsSink::send` - went out as a binary frame, so a browser client reading `event.data` got a `Blob` instead of the JSON text, and a `JSON.parse` on it failed. It is sent as a text frame now, as JSON is UTF-8 text (RFC 8259 Section 8.1). A client that read those replies as binary has to read text instead. Receiving is unchanged: `Json<T>` is still parsed from a text or a binary frame. (#250)
* The shutdown timeout closed nothing: it only stopped `run` from waiting, so a connection still open then - an SSE feed, a proxied stream - kept being served after `run` returned, for as long as the runtime lived. A binary hid this by exiting; tests, an embedded app or an in-process restart did not. The connections still open when the timeout runs out are closed now, and `run` returns once they are gone, including those of the HTTPS redirect listener, which it did not wait for at all. (#254)
* `ShutdownHandle::cancelled()` returned a future that borrowed the handle, despite its `'static` bound: under the Rust 2024 capture rules it captured `&self`, so it could not outlive the handle it came from, as in `stream.take_until(handle.cancelled())` returned from a handler. It captures nothing now. (#254)

## Security
* `rustls` 0.23.40 -> 0.23.45 (with `rustls-webpki` 0.103.13 -> 0.103.15) in `Cargo.lock`, resolving RUSTSEC-2026-0285: TLS 1.3 handshake messages were accepted across encryption level boundaries. volga reaches `rustls` through `tokio-rustls` (feature `tls`), `hyper-rustls` in `volga-oauth-client` (feature `oauth-client`) and `reqwest` (feature `test`). The published crates already allow the fixed release, so an application picks it up with `cargo update -p rustls`.

## Notes
* A return type that is both a `Future` and `IntoResponse` - which nothing in volga is, and a user type would have to implement `IntoResponse` for a future to become - is ambiguous between the two shapes and fails to compile.
* A synchronous closure returning something that is not a response reports "is not a request handler" rather than the `IntoResponse` message an `async` one gets: with neither shape matching, rustc cannot tell which of the two was meant.
* Route lookup reads a path in two passes: a greedy walk that answers every request it can without backtracking, and a depth-first search, which also finds catch-alls, for the rest. Path segments are no longer re-validated as UTF-8 on the way. Measured on the lookup alone, against 0.10.1: a static or parameter route is found 5-20% faster (7 static segments 45 -> 36 ns); a request that needs backtracking - a miss, a catch-all, a parameter behind a dead-end literal - costs 1.5-1.7x as much (a deep miss 59 -> 90 ns, a shallow one 14 -> 23 ns), and a search that gives up a branch allocates nothing for it. (#227)
* A synchronous handler runs on the worker that polls the request, exactly as an `async` one with no `.await` inside does, and blocks that worker exactly as long as its body does - which is what `blocking` is for. It costs what the asynchronous form costs: measured in-process through a route's handler stage, both shapes make the one allocation the stage already made and take 91-94 ns a call, with or without captured state.
* A request's `CancellationToken` is still its connection's: cancelled when the connection fails and, now, when the shutdown timeout closes it. The handler is dropped along with the connection, so what sees that cancellation is whatever the handler handed the token to, such as a spawned task. Cancelling the token from a handler notifies its clones and closes nothing.

# 0.10.1

## Changed
These apply on upgrade, with no API break and no opt-in:
* Bearer auth: a token that fails validation is answered `401` instead of `403`, as RFC 6750 Section 3.1 assigns `invalid_token` - including a token that does not decode. A credential that is not a bearer value is answered `400`, and a validation that could not complete, such as one against an unreadable verification key, `503`. A valid token without the required role or permission still gets `403` with `insufficient_scope`. (#246)
* `App::run` validates the dependency graph and returns `Err` on a cycle or a missing registration, before it starts any background task, the HTTPS redirect listener or the greeter. Such a registration used to fail only the requests that resolved it, with `500`. (#246)
* The `ETag` of the index and fallback files is derived from their contents, so every client revalidates them once after the upgrade. Asset tags are unchanged. (#233)
* `#[http_header]` rejects a struct with fields, and `#[derive(Claims)]` rejects enums and unions. Both used to compile and ignore what they were given. (#221)
* HTTPS redirection answers `400` instead of `404` to a request without a usable host - no `Host`, more than one, or an invalid one (RFC 9112 Section 3.2). (#247)
* HSTS `exclude_hosts` match by host name on any port, and a port in the list is ignored: `example.com:8443` now excludes `example.com` on every port, as browsers apply HSTS per host. (#247)
* A transient resolved through `Container::resolve` is moved out rather than cloned, so a `Clone` or `Drop` with side effects runs once less per resolution. (#246)

## Fixed
* Graceful shutdown was skipped for every open connection when a request was being handled at the moment the accept loop stopped, and `run` returned while responses were still being written - cut off by whatever dropped the runtime next, `run_blocking` included. `run` now always waits for open connections, up to the 10 s timeout, and releases the app's services after that. A TLS handshake still in progress is dropped rather than waited for. (#217)
* With the `http2` feature enabled (`full` included), the HTTPS redirect listener accepted only HTTP/2, so browsers got no redirect. It now serves HTTP/1.1 and HTTP/2. (#247)
* HTTPS redirection and HSTS read the host from the `Host` header only, which HTTP/2 does not send (RFC 9113 Section 8.3.1): HTTP/2 requests to the redirect listener were answered `404`, and `exclude_hosts` never matched over HTTP/2. The host is now taken from the request target first and `Host` second. A `Host: [::1]` without a port no longer fails the redirect with `500`. (#247)
* HSTS `exclude_hosts` read from a config file were stored as written, so an entry with a port or a trailing dot never matched. They are normalized like those set in code. (#247)
* Route lookup committed to the first literal it matched, so `GET /a/{b}` stopped answering `/a/b` as soon as `/a/b/c` was mapped. It now backtracks to the nearest parameter it passed over. Literals still take precedence wherever they lead to a route, a literal with a handler for another method still answers `405`, and a lookup visits each node at most once. (#246)
* A dependency cycle among services deadlocked the worker thread (scoped) or overflowed the stack and aborted the process (transient). It now panics naming the cycle, `A -> B -> A`. (#246)
* Two versions of a static file with the same length and the same whole-second `mtime` got the same `ETag`, so a client holding the old one was answered `304` for changed content - the usual case for the `index.html` of a content-hashed build deployed with pinned timestamps (`SOURCE_DATE_EPOCH`, `tar -p`, `rsync -t`). (#233)
* `TestServer` returned before its port was bound, so a test's first request could be refused. (#246)

## Performance
* Creating a request's DI scope no longer copies the registration map; its cost follows the number of scoped registrations only. A scope over 50 singletons and 3 scoped services: 404 ns -> 20 ns; with nothing scoped, one atomic increment. (#246)
* `Container::resolve` clones a shared instance in place instead of taking an `Arc` to it, and `Dc<T>` and signed/private cookies borrow the container instead of cloning it. With 8 threads resolving at once: a plain-data singleton 190 ns -> 2 ns, a cookie key 270 ns -> 4 ns. (#246)
* The middleware chain no longer allocates for stages that only pass the request on, and a handler with no captured state no longer touches a reference count. Routing, chain and handler, measured in-process: no middleware 274 ns -> 215 ns, one global middleware 368 ns -> 257 ns. The CORS middleware clones the applicable policy once instead of twice. (#246)

## Added
* `ETagSource` (`Metadata` / `Content`) with `HostEnv::with_asset_etag`, `HostEnv::with_shell_etag` and matching getters. Assets default to `Metadata`, since they are served `immutable` and never revalidated - switch to `Content` if you narrow `CacheControl::ASSET` so they are; the index and fallback files default to `Content`, since they are served `no-cache`. A content tag is cached per file version, keyed by length and full-precision `mtime` plus the inode and change time on Unix or the creation time on Windows. (#233)
* `ContainerBuilder::validate`, the check `App::run` performs, reporting every cycle and missing registration at once. `Inject::dependencies` is a provided method a hand-written `Inject` overrides to declare what it resolves; the default declares nothing, and such types are checked when constructed instead. (#246)
* Compile errors in volga's own terms: `FromRequest`, `FromRequestRef`, `IntoResponse` and `GenericHandler` carry `#[diagnostic::on_unimplemented]`, naming the built-in extractors and where a custom type plugs in (`Json`, `Query`, `Form`, `Path`, `Header`) instead of a `pub(crate)` trait bound. (#221)

## Notes
* Static-file `ETag`s stay weak whatever their source: the compression middleware may re-encode a body after the tag is set, so the octet-equality a strong tag promises (RFC 9110 Section 8.8.1) cannot be guaranteed.
* CI now builds, lints and tests on Windows and macOS as well as Linux (#242), and `trybuild` tests pin the compile-time contracts above (#243).

# 0.10.0

## Fixed
* Global middleware and the per-request scope reach every request, not only the ones that matched a route (#229). The pipeline was entered from a single arm of the dispatcher, so a path no route matched - and a path that matched on a method nothing was mapped for - skipped it entirely: `wrap`, `with`, `filter` and `map_ok` never ran, CORS headers were not emitted, compression and tracing were absent, and **rate limiting did not apply at all**. That last one is what made this worth fixing rather than living with: a global `use_token_bucket(by::ip())` was bypassed completely by asking for a path that does not exist, which is what a scanner or a naive flood does by default - and for an app whose fallback serves an SPA shell (`map_fallback_to_file`), each of those unmetered requests is a filesystem read plus a full HTML body rather than a cheap `404`. Routing still runs first and still decides *what* answers a request; what changed is that all three of its outcomes now travel through the same chain, answered at the end of it by the matched route's pipeline, by the fallback handler, or by a `405` carrying the `Allow` header it always carried.
* `HttpRequestScope` is built for those requests as well, so the extractors that read it - `ClientIp`, `CancellationToken`, `Config<T>`, `HostEnv`, `Dc<T>` - work inside a fallback handler instead of failing it with a `500`. The configured request body limit applies there too; a fallback used to receive the connection's body unmetered.
* An error returned by a fallback handler is answered by the application's `map_err` handler, as an error from any other handler is. It used to go to the built-in one, so a service that shaped its errors got one response for a failing route and a different one for a failing fallback.
* A `404` and a `405` carry the CORS headers the configured policy would have put on a `200`. A preflight is still answered `204` only for a route that exists - answering one for a path or a method the router did not match would advertise an endpoint that is not there - so those requests fall through to the `404` / `405` and pick the headers up on the way out.

* A route group applies its configuration to the routes it registered, whatever the order inside the closure (#231). It used to read its middleware, CORS policy and OpenAPI config at each `map_*`, so a `g.with(require_api_key)` written below a route silently did not reach it - and what a group carries is usually authorization, rate limiting or CORS. The group now applies what it holds once its closure returns. Middleware still runs in registration order, and a group's still runs before that of a route or a nested group inside it. A sub-group inherits the parent's configuration wherever it is declared, as `RouteGroup::group` has always documented, and a CORS policy a route or a nested group chose is no longer replaced by the enclosing group's.
* A route is registered under the name the router reads, so `/x`, `/x/` and `//x` are one route everywhere it is remembered rather than only in the route tree. Each registration used to keep the string it was written as, and that string keys the group's record of the route and its OpenAPI operation, so one route could be several entries there - a group prepending its middleware once per spelling, or an operation described by whichever registration hash order reached last. A group configures each of its routes once, whether it mapped it twice itself or a sub-group mapped it again. Two spellings of one *dynamic* route (`/users/{id}` and `/users/{name}`) still count as two: that is an ambiguity to report, not to hide here.
* Mapping a route that is already mapped replaces it, along with everything bound to the registration being replaced. Both used to land on one endpoint and the result was neither: the handler mapped last answered while the middleware of the one mapped first ran, and the middleware written next to the answering handler did not. A handler and its middleware are written together and now stand or fall together. The OpenAPI operation follows the same rule - it is built from the configuration the route currently holds, instead of keeping fields, such as a summary, written for a handler that has since been replaced.
* A `HEAD` request no longer walks past the middleware guarding the `GET` it answers. `map_get` used to register a second route under `HEAD` carrying the handler and nothing else, so route middleware, group middleware and the route's CORS policy went to the `GET` alone: a route behind a group's `authorize` answered `403` to `GET /admin/report` and `200` to `HEAD /admin/report`, with rate limiting and filters skipped along with it. A `GET` route is no longer mapped twice - routing hands a `HEAD` request that has no route of its own to the `GET` route - so it travels through everything that route travels through, and the body is dropped on the way out as before. `map_head` still takes precedence and runs its own middleware and none of the `GET` route's.
* Two names for one route parameter are told apart, instead of one of them being swallowed (#226). A node in the route tree holds a single dynamic child, because a parameter is matched by the position it sits at and not by what it is called - and that child used to hold the name as well, the one whichever route reached the position first was written with. Every other route through that position then labelled its request with that name: `POST /users/{name}` mapped beside `GET /users/{id}` answered correctly but bound its parameter as `id`, so `NamedPath<T>` and everything else reading a parameter by name read a key nobody wrote, and the startup route listing printed `POST /users/{id}`. Each endpoint now carries the names its own pattern was written with, and the request reaching it is labelled from those - so the two routes above bind `id` and `name`, and are listed as they were written. Positional extractors (`id: i32`, `Path<(A, B)>`) never read the name and are unchanged, and a route agreeing with the tree - nearly all of them - stores nothing and costs a request nothing.
* Two cases cannot be told apart that way, and are now reported where they are written rather than swallowed. The first is one verb naming its own route twice - `map_get("/users/{id}")` followed by `map_get("/users/{name}")` - where the second registration replaces the first and takes its middleware with it: one route ends up mapped rather than two, and the differing name says that was not the intention. The second is a `GET` and a `HEAD` disagreeing: a `HEAD` request with no route of its own is answered by the `GET` route (RFC 9110 Section 9.3.2), so the two describe one resource and cannot name what identifies it differently. Both panic at registration, naming the two patterns with their verbs and what to write instead. Any other verb may name the position whatever it likes, and two routes on one verb that part at a position - `/users/{id}/posts` beside `/users/{name}/comments` - never meet at an endpoint and keep their own names too.
* The startup banner closes its border on the same column on every line, whatever the version and the address are. The width was written into the border literals and the version padded to five columns, so `0.10.0` pushed the right edge one column out and an address longer than the box allowed for did the same. The box is sized from what it holds now - the same 47 columns by default, wider when a long version or an IPv6 address needs the room.
* `cargo clippy --all-targets --no-default-features --features full -- -D warnings` passes on the repository itself (#238). Four fixtures in the `validation-derive` integration test are used only by tests gated on `test` and `openapi` but carried no gate of their own, so a build with `validation-derive` and without `test` - `full` is one - compiled them as dead code. They carry the gate their only users carry now, and the lint job checks the `full` feature set, which is the shape neither `--all-features` nor `--features http1` / `http2` compiles.

## Changed
* The static file server is middleware rather than routing (#228). `use_static_files()` used to walk the content root at startup, register one route per level of the tree it found, and rebuild the request path from the parameters those routes bound. It now registers a single middleware that reads the request target, answers it from the content root when something is there, and declines otherwise. What the old shape cost goes with it: no startup walk, no depth ceiling - a directory created while the server runs is served like any other - no path to reassemble, and nothing static in the router, so none of it reaches the route listing or an OpenAPI spec and none of it claims the router's single dynamic slot: `use_static_files()` and `map_get("/{id}", ..)` now coexist (#226). What the files are served *with* is unchanged - `ETag`, `Last-Modified`, the `Cache-Control` policies of `HostEnv`, the directory listing, the `403` on a directory with listing off, and `map_fallback_to_file` - so an SPA shell behaves exactly as before.
* Where the static files sit in the pipeline is now the position of the `use_static_files()` call: after `use_compression()` to have the files compressed, after `use_cors()` to have the headers on them, before anything that should not run for a request answered from disk.
* The request target is resolved from its ordinary path components alone: a `.`, a `..`, an encoded separator (`%2F`) or an embedded NUL is declined rather than dropped or looked up, so traversal is refused by construction instead of being caught after the fact. The `canonicalize` check behind it stays, and still answers `403`, for the case a request target cannot describe: a symlink under the content root pointing out of it.

## Added
* `HttpContext::matched_route` - `true` when routing matched an endpoint for this request. Middleware now sees the requests nothing matched, and some of it should treat them differently; this is how it tells them apart. The CORS middleware is the first caller, gating the preflight short-circuit on it.
* `App::use_static_assets` and `RouteGroup::use_static_assets` - the static file mount on its own, without the fallback file `use_static_files` adds. Renamed from `map_static_assets`, which no longer maps anything.

## Breaking Changes
* `map_static_assets` is renamed to `use_static_assets` (#228): there is no route left to map, and `map_*` in this crate means a route was registered. `use_static_files` keeps its name and its meaning - the mount, plus `map_fallback_to_file` when a fallback file is configured.
* A file answers before a route does. The mount short-circuits a `GET` or `HEAD` whose target names something under the content root, so a route mapped for a path that is also a file on disk no longer answers it - the other side of #226, and the price of the router no longer being involved. Everything else, another method or a path with nothing behind it, reaches routing as before. A group prefix - `app.group("/static", |g| g.use_static_files())` - keeps the mount to one part of the URL space.
* The `static-files` feature implies `middleware`. Enabling the first brings the second in, since that is what serves the files now.
* A group whose prefix carries a route parameter - `app.group("/{tenant}", |g| g.use_static_files())` - no longer serves static files, and says so on startup. A mount matches the request target as it is written, while a parameter is matched by the router, which knows nothing about the mount. What that spelling used to do was an accident of the removed path reassembly: every parameter the route bound was folded into the filesystem path, so `/{tenant}` served `<content root>/<tenant>/<file>`. Mount under a literal prefix; #239 tracks the feature itself.
* A group's CORS policy no longer reaches the files that group serves; the application's does, since a policy is resolved from the route that matched and a file is served without one. The group's middleware does still reach them: `wrap`, `with`, `filter`, `map_ok` and the rest wrap what the mount answers with, nested groups included. For the same reason a preflight aimed at a file's path is answered as one for an unmatched path - a `404` carrying the policy's headers rather than a `204` - which cross-origin `GET`s of static content never send anyway.
* A short-circuiting global middleware now decides unmatched requests too. `filter`, a `with` that returns early, and `authorize` run before routing's answer is known, so a global authorization middleware answers `401` where the router alone used to answer `404`. That leaks less about which paths exist, but it is a change in what a client sees; per-route and per-group middleware are unaffected, since those belong to a route that by definition matched.
* Rate limiting counts requests that match no route. This is the point of the change, and it means a limiter's budget is now spent by traffic that previously did not touch it - a service sized against its own routes may see clients hit the limit sooner than before.
* `FallbackHandler::call` takes an `HttpRequest` rather than a `Request<Incoming>`, so a hand-written `impl FallbackHandler` has to take the new argument type. `App::map_fallback` is bound by `FromRequestParts` - the same public trait `App::map_err` uses - so every fallback signature that compiled before still compiles, a custom extractor defined outside this crate included. A fallback still reads only the request parts and not the body: nothing matched, so there is no route to say how a body should be read.
* `FromRawRequest` is removed. It existed only to describe what a fallback handler could take, and it accepted exactly what `FromRequestParts` accepts - its one implementation over handler arguments was a blanket over tuples of that trait - so `map_fallback` takes the same set without it. The `Cookies`, `SignedCookies` and `PrivateCookies` impls of it went with it; all three still implement `FromRequestParts`, `FromRequestRef` and `FromPayload`, so every use of them as an extractor is unchanged.
* Middleware that used to be skipped now runs, with no opt-in. A route mapped before its group's `authorize` or `token_bucket` behaved as if neither existed, and a `HEAD` request reached the handler through none of it; both now answer `401` / `403` / `429` where they answered `200`. A `HEAD`-based health check against a route behind `authorize` is the likeliest thing to notice.
* `App::without_implicit_head` is removed. It stopped `map_get` from registering a second route under `HEAD`, and there is no second route to stop; what it turned off was `HEAD` support, which RFC 9110 Section 9.1 requires of a general-purpose server. A service that wants `HEAD` on some path to fail can map one that says so.
* Mapping the same route twice is now decided by the last registration rather than by a mix of both. This is wrong code either way, and what changes is that its result is the one a reader would predict.
* The `RouteGroup::<method> must be called before any map_* in the group` warning is gone: it described a hazard that no longer exists. A test asserting on that output has nothing to assert.
* An application whose routes disagree in one of those two ways panics at registration instead of starting with a route silently missing (#226). Two verbs naming one position differently now start and route correctly, so what stops starting is narrower than it sounds: one verb mapped twice under two names, and a `HEAD` mapped apart from the `GET` it answers for. A group prefix counts the same way, being a route pattern like any other - `group("/{tenant}", ..)` beside `map_get("/{id}/items", ..)` is one route under two names.
* A parameter read by name on a route that another verb reached first is bound under the name that route was written with, where it used to be bound under the other one's. `NamedPath<T>` in a `POST /users/{name}` handler mapped beside `GET /users/{id}` used to fail deserializing, having been handed `id`, and now finds `name`; a handler written around the old behaviour - reading `id` from a route that says `{name}` - reads nothing. Positional extractors never looked at the name and are unaffected.

# 0.9.11

## Added
* `HostEnv::with_asset_cache_control` and `HostEnv::with_shell_cache_control` (#230) - the static file server's `Cache-Control` is now configured where the rest of the static file server is configured, rather than being a constant. Each takes the policy currently in effect and returns the one to use, so narrowing a single directive does not mean restating the others. `HostEnv::asset_cache_control` and `HostEnv::shell_cache_control` read them back, and the two defaults are named by the `CacheControl::ASSET` / `CacheControl::SHELL` constants for anyone building one from scratch.
* `CacheControl::asset()` and `CacheControl::shell()` - the same two defaults as ready `Header<CacheControl>` presets, for a handler attaching one to a response rather than configuring a server. They sit with `no_cache()`, `public()` and the rest in `known_headers`, under the `static-files` feature that gives them their meaning. `shell()` renders what `no_cache()` does and is deliberately not an alias: one names a directive, the other names the role the directive was chosen for.
* `ResponseCaching::with_cache_control` - replaces the policy of a `ResponseCaching` built from a file's `Metadata`, leaving the `ETag` and the `Last-Modified` derived from that file as they are.
* `CacheControl::EMPTY` - the `const` equivalent of `CacheControl::default()`.

## Fixed
* The index file and the fallback file are no longer served `immutable` (#230). **The header a running server sends changes with no opt-in:** `GET /` answered `max-age=86400, public, immutable` and now answers `no-cache`. Every static file used to get that one policy, which is right for a file addressed by a content-hashed name and wrong for the two addressed by a stable one - `immutable` tells a browser not to revalidate even on a reload, so for the ordinary SPA layout, an `index.html` pointing at `assets/index-<hash>.js`, a user who reloaded after a deploy kept yesterday's shell for up to a day, and yesterday's shell points at asset URLs that no longer exist. The shell is validated against the `ETag` that was always emitted, so an unchanged one costs a `304` and no body, and a deploy is picked up on the next request instead of a day later. Assets keep the policy they had, `GET /index.html` is treated as the shell since the name it is addressed by is stable either way, and the previous behaviour is one call away: `with_shell_cache_control(|cc| cc.with_max_age(86400).with_public().with_immutable())`.
* Conditional requests on static files were mishandled in five ways. Each was survivable while the shell was `immutable` and never revalidated; with `no-cache` the shell is revalidated on every load, so all five sit on the hot path the change above creates:
  * The index file and the fallback file ignored `If-None-Match` / `If-Modified-Since` entirely. They are served by their own handlers rather than through the one that serves a file by name, and only the latter ran the validators - so `GET /` and every URL that fell back to the shell answered with a full body no matter what the client already held.
  * `If-Modified-Since` was compared against a nanosecond `mtime`. An HTTP-date carries whole seconds (RFC 9110 Section 5.6.7) and a file's `mtime` does not, so a client echoing back the very `Last-Modified` it had just been served looked strictly older than the file and got a full body, every time. `ETag` validation covered this up for anything sending both validators.
  * `If-Modified-Since` was read even when `If-None-Match` was present, which RFC 9110 Section 13.1.3 forbids. The two were an either-or, so a `304` could be answered off the date after the entity tag had already said the content changed - what a client sees when a deploy is rolled back to a build whose files are older than the response that client cached.
  * Validators were evaluated whatever the request method was. The fallback file answers a route that was not found on any method, so a conditional `POST` or `PUT` to an unknown path was answered `304 Not Modified` - a write reported as a cache hit, against a tag describing the shell rather than anything the request was aimed at. Only reachable below the depth `map_static_assets` registers; a shallower path is answered `405` first.
  * A `304` carried no `Cache-Control`. RFC 9111 Section 4.3.4 has a cache update the stored response from the headers of the `304`, so omitting it let a cache keep serving a file under the policy it was first stored with - a stale `immutable` among them.
* `App::with_cache_control` documents that it does not reach the static file server, which sets the header itself. That was already true, and the previous wording - "if they are not explicitly configured for the route or route group" - suggested otherwise; the static files' policy is configured on `HostEnv`.
* `HostEnv` reports a hazardous hosting configuration - a content root of `/`, or directory listing left on in a release build - on `stderr` when the `tracing` feature is off, instead of dropping the warning along with the feature. Both are found while the `HostEnv` is built, long before a request is served, and neither is likely to be intended.

* Registering a group-level setting after a route in that group is reported instead of silently doing nothing (#231). A `RouteGroup` reads its middleware, CORS policy and OpenAPI configuration at the moment each route is mapped, so a `wrap` / `with` / `attach` / `filter` / `map_ok` / `map_err` / `tap_req` / `cors` / `cors_with` / `disable_cors` call placed after a `map_*` applies to none of the routes above it - and the failure mode is quiet, since what those calls usually carry is authorization, rate limiting or a CORS policy, and a route that never received one looks exactly like a route that was not meant to have one. `RouteGroup::open_api` has warned about this since it was added; every other group-level setting now warns the same way, naming the method, the group's prefix and how many routes it came too late for. Routes mapped by a nested `group` count towards the parent's total as well, so a parent registering middleware after a sub-group - which inherited only what the parent held when it was created - is reported too. A group-level helper reports itself rather than the primitive it is built on - `token_bucket`, `fixed_window`, `sliding_window`, `gcra`, `authorize`, `with_compression`, `with_decompression`, `cache_control` and `map_problem` all end up in one of `attach` / `wrap` / `map_ok` / `map_err`, and a warning naming those would point at a method the caller never wrote. The warning goes to `tracing` when the feature is on and to `stderr` otherwise. This is a diagnostic and nothing else: when a group's configuration is captured is unchanged, and turning the group into a scope whose configuration applies to every route it registered, whatever the order, is a breaking change left for 0.10.

# 0.9.10

## Fixed
* Static files nested more than one level deep were served non-deterministically (#224). `map_static_assets` registers `/{path_0}`, `/{path_0}/{path_1}`, ... up to the content root's depth, and the handler rebuilt the request path by folding over the *values* of the `HashMap` those parameters were deserialized into. `HashMap` iteration order is unspecified and its `RandomState` differs per map instance, so the segments were joined in an order that changed from request to request: `GET /assets/app.css` reached the filesystem as `assets/app.css` on one request and as `app.css/assets` on the next, answering with the file, a `404`, or the SPA fallback file depending on which. The path is now assembled from the order the router matched the segments in, which is the order they appear in the path. Single-segment paths (`/favicon.svg`) were never affected, which is why this went unseen - and why it hit every Vite/webpack/Parcel build, since they all emit an `assets/` directory.
* The same handler no longer depends on what the matched segments are *named*. A `RouteNode` keeps at most one dynamic child and reuses whichever parameter name reached it first, so an application registering `/{lang}/api` before `use_static_files()` had its static segments arrive under the name `lang`. Nothing about the request says which route registered the node, so the names carry no information the handler can use; the order does, and it is now the only thing read.
* A `+` in a request target is served as the literal file name rather than as a space. Segments used to be decoded by the form decoder, which reads `+` as a space (`application/x-www-form-urlencoded`); a request target is not a form body, and RFC 3986 Section 3.3 gives `+` no special meaning in a path. `%XX` escapes are still decoded, and one that is malformed or does not decode to UTF-8 is now answered with `400` instead of being looked up on disk verbatim.

# 0.9.9

## Added
* Input validation (#218) - volga parses a payload but has never inspected it, so anything past serde (a non-empty key, a bounded page size, a range) had to be re-written at the top of every handler. The `Validate` trait is where those rules go, and `Valid<E>` is the extractor that runs them: it wraps another extractor, calls `validate()` on what that extractor produced, and either hands it to the handler or turns the failure into a response before the handler is entered. Volga knows none of the rules; it only knows it called the function. Both are unconditional - the trait is vocabulary a user, or a third-party crate, implements, and nothing here pulls in a dependency. `Json`, `Query`, `Form` and `NamedPath` all deref to their payload, so one blanket impl covers them all, with `ValidJson<T>` / `ValidQuery<T>` / `ValidForm<T>` / `ValidPath<T>` as the shorthand. The wrapper forwards the inner extractor's payload source, so a validated body still reads the body and a validated query still reads the parts - both may be validated in the same handler, short-circuiting at the first failure in argument order - and it forwards the OpenAPI description, so wrapping an extractor does not quietly drop the request body or the query parameters from the spec. `Option<Valid<..>>` and `Result<Valid<..>, Error>` compose as they do around any other extractor, the latter being the escape hatch for a handler that wants to shape the failure itself.
* `ValidationError` - the error `Validate` implementations accumulate into: `push(field, message)` / `push_message(message)` with `into_result()` for the collect-everything shape, `field()` / `message()` for the fail-fast one, `entries()` to read them back, and `merge` / `merge_at` to fold one error into another. It answers `400 Bad Request`, which `with_status` overrides for a service that prefers `422`; parse failures already answer `400`, so the default keeps a malformed payload and an invalid one indistinguishable in status. A status asked for by a merged failure is kept, so `with_status` works from a `schema` or `custom` function as it does from a hand-written impl. Under the `problem-details` feature it renders as RFC 9457 with an `errors` extension mapping each field to the messages it collected (failures not bound to a field are grouped under an empty key), and `use_problem_details` picks that up with no extra wiring.
* `Invalid<E>` - the newtype that lets a foreign error type satisfy `Validate::Error`. A validation crate's own error and `volga::error::Error` are both foreign to a user crate, so no `From` impl can bridge them there; `.map_err(Invalid)` does it in one word. This is the whole of volga's relationship with such crates: no dependency, no feature flag, no blanket impl over anyone else's trait - just enough room to put one behind a hand-written `Validate`.
* `#[derive(Validate)]` (feature `validation-derive`) - writes out the same `validate()` a hand-written impl would, from the bounds declared on the fields. It is not a second way to validate: the trait stays the seam, so a derived impl and a hand-written one are indistinguishable to `Valid<E>`. Field rules are `length(min, max, equal)` for strings and collections, `range(min, max)` for anything ordered, `nested` for a field validating itself, and `custom = "path::to::fn"`, each taking an optional `message = ".."`. A rule spanning two fields cannot live on either of them, so the container takes `schema = "path::to::fn"` for those - which is also why the derive is sugar over the trait rather than a replacement for it. All failures are collected rather than stopping at the first, and every bound and message is rendered at expansion time, so a failing check pushes a `&'static str` and allocates nothing. An attribute the derive could only half-honour is refused at compile time rather than half-applied: `equal` alongside `min` or `max`, since `equal` decides the check on its own, and a `range` bound that is neither a literal nor a constant, since a bound is read once when the route is described and again on every request - anything that could answer differently between the two would publish a contract the server does not enforce. A rule that genuinely varies belongs in `custom`.
* Failures are reported under the name the client sent, not the Rust field name: `#[serde(rename = "..")]` and `#[serde(rename_all = "..")]` are read off the type, and `#[validate(rename = "..")]` overrides both - for the failure only, since a constraint has to stay keyed by the name the schema gives the property. A `#[serde(flatten)]` field is reported at the level the client sent it, without the name it carries in Rust. `nested` merges a child's failures under `parent.child`, and a nested collection under `parent[0].child`.
* The declared rules are published as well as enforced: `Validate::constraints()` reports what the fields declare, and `Valid<E>` forwards it into the OpenAPI description, where it lands on the property of the request schema or on the parameter that same extractor added - never on one belonging to another handler argument. Which keyword a size rule becomes is decided against the schema rather than the spelling of the field, so `minLength`, `minItems` and `minProperties` each describe what they should even when the type is reached through an alias; the keywords are not interchangeable, and a collection published as `minLength` reads as unconstrained to a generated client. A `nested` field publishes what the nested type declares, into the nested property or the array's element schema, generic wrappers included. A bound declared twice is published as the intersection, which also makes the order the rules were written in irrelevant. What cannot be published exactly is not published at all rather than rounded to something else: a numeric bound keeps its width and signedness, a float bound is read at the width it is compared at, and one no JSON number can hold - a 128-bit bound past `u64::MAX` - is left out. A documented constraint and an enforced one therefore cannot drift apart. The method has a default returning nothing, so a hand-written `Validate` is unaffected.

## Fixed
* Query parameters vanished from the OpenAPI spec for any handler whose query struct had a typed optional field (`Option<String>`, `Option<u32>`, ...). The schema probe answered the inner type of an `Option` with a unit, which that type's visitor rejects, and one rejected field failed the probe for the whole struct - so the operation was published with no parameters at all rather than with one missing. `Option<()>` happened to work, which is why the existing tests did not catch it.
* Number schemas record the width they were inferred from - `format: "float"` for an `f32`, `format: "double"` for an `f64`, both registered OpenAPI formats. Every float previously published as a bare `number`, which loses a distinction a generated client needs.
* `volga::auth::permission` is re-exported alongside its four siblings (#216). The singular form was the only one of `role`, `roles`, `permission`, `permissions` and `predicate` missing from `volga::auth`, so copying the list of built-in authorizers out of the documentation did not compile, and the compiler's suggestion - `permissions` - is a different function. Purely additive.

# 0.9.8

## Added
* The grants that authenticate the **client itself** in `volga-oauth-client` - the machine-to-machine profiles, where no user is involved and the client is the subject (#212). Each is a builder taking `with_scopes` / `with_resource` (RFC 8707) / `with_param`, sent with `send()`:
  * `OAuthClient::client_credentials` - RFC 6749 Section 4.4. There is no authorization request to carry scopes here, so they go on the token request itself.
  * `OAuthClient::jwt_bearer` - RFC 7523 Section 2.1. The assertion is supplied by the caller rather than minted here: it is what some other authority already issued, a workload identity token or an identity assertion from a prior exchange.
  * `OAuthClient::exchange_token` - RFC 8693 token exchange, parameterised on `subject_token`, `subject_token_type`, `with_requested_token_type`, `with_audience`, `with_resource` and `with_actor_token`. It may hand back something other than a bearer access token, so it answers with `ExchangedToken` (carrying `issued_token_type` and `is_bearer()`) rather than `TokenSet`.
  * All three refuse a grant before reaching the network unless both sides allow it: the server has to list it in its `grant_types_supported`, and a client built by `OAuthClient::from_registration` has to have had it approved in the registration's `grant_types`. The registration check applies to the Authorization Code flow too - `authorization_request().build()` and `exchange_code` refuse it rather than redirect a user into a flow the client may not complete. An omitted `grant_types` is `authorization_code` alone, per RFC 7591 Section 2 and the same reading the registration request validator already used; only a client that never went through a registration is unconstrained. `refresh_token` is never refused: RFC 6749 Section 6 makes it the continuation of a grant already held, and servers routinely issue refresh tokens without naming it in a registration.
* `ClientCredentialsRequest::token(key)` - the store-backed counterpart of `OAuthClient::token` for a service token. It cannot be served by that method: RFC 6749 Section 4.4.3 issues no refresh token for this grant, so there is nothing to renew a stored token *with* - re-running the grant is the renewal, and the request carries the scopes and resource indicators to run it the same way again. A stored token whose lifetime the server never stated (`expires_in` is only RECOMMENDED by RFC 6749 Section 5.1) is re-requested rather than served: an unknown lifetime is no evidence of freshness, and holding one would keep handing out a credential long after it died.
* `private_key_jwt` client authentication (RFC 7523 Section 2.2, `volga-oauth-client` feature `private-key-jwt`) - a client assertion signed with the client's own key, so no shared secret ever leaves it. The feature is off by default because signing is the only part of the crate that needs a JWS backend (`jsonwebtoken` on `aws-lc-rs`); every grant, the secret-based methods and public clients work without it. `PrivateKeyJwt` loads the key (`from_pem`, `from_pem_file`, `from_der`) and carries the claims policy (`with_key_id`, `with_lifetime`, `with_audiences`); attach it with `OAuthClient::with_private_key_jwt` or `OAuthClient::from_registration_with_key` and it applies to every grant the client sends, the Authorization Code flow included. The latter refuses a key that disagrees with what the registration approved: the `token_endpoint_auth_signing_alg`, which pins the algorithm for that one client and is narrower than the server-wide list an assertion is checked against, and the `kid` of an inlined `jwks`, which is what the server resolves the assertion's `kid` in. A fresh assertion with a random `jti` is minted per token request, and the algorithm is checked against `token_endpoint_auth_signing_alg_values_supported` when the server advertises one. Symmetric algorithms are refused: an HMAC secret the server already holds proves nothing about who signed.
* Public key publication for the above: `PublicJwk` and `JwkSet` in `volga-oauth-core` (RFC 7517), plus `PrivateKeyJwt::with_public_jwk` / `jwks()`, which fill `kid` and `alg` in from the signing configuration so the published document agrees with what the assertions actually carry - it names a `kid` exactly when the assertions do, adopting one declared on the JWK when the key has none of its own. `PublicJwk` models public signing material exclusively - there is no way to represent `d`, `p`, `q` or the other private members, and deserialization refuses a document carrying them rather than quietly dropping them. It likewise refuses one declaring a use the type cannot serve: a `use` other than `sig`, or a `key_ops` excluding `verify` (RFC 7517 Section 4.3) - dropping such a restriction and republishing the key under `use: "sig"` would turn an encryption-only key into a verification one, and it is the same check `volga` already applies when reading an issuer's JWKS. Combinations no verifier could act on are refused as well: the curve has to belong to the key type (`EcCurve` and `OkpCurve` are separate, so `"kty": "EC"` cannot claim an Edwards curve), and `PublicKey::supports` pins each algorithm to the material that carries it per RFC 7518 Section 3.1 - an RSA key declaring `ES256`, a P-384 key declaring `ES256`, or any public key declaring an HMAC algorithm is rejected by `PublicJwk::with_algorithm`, by deserialization, and by `with_public_jwk` when it disagrees with what the assertions are signed with.
* `jwk::UnsupportedAlgorithm` - the error the checks above return, with `From` conversions into both `volga::Error` (`500`: pairing an algorithm with material that cannot carry it is a misconfiguration of the server, never something a request caused) and `ClientError::Signing`, so either side can propagate it with `?`.
* DPoP sender-constrained tokens (RFC 9449, `volga-oauth-client` feature `dpop`) (#213) - a bearer token is a password: whoever holds it may use it. DPoP binds one to a key the client holds, and every request carries a freshly signed proof of possession, so a stolen token is worth nothing without the key. `Dpop` is that key plus the nonce state of the servers it talks to: `Dpop::generate` mints a throwaway `ES256` one (`generate_with` also does `ES384` and `EdDSA`) - the usual lifetime is one per session, not one per process - while `Dpop::from_pem` / `from_pem_file` adopt a key that outlives it, taking the public half explicitly and checking the two halves against each other with one signature at construction, so a mismatched pair is refused there rather than failing remotely on every request it ever signs. Cloning shares the key and the nonces, so the client and the code making resource requests with its tokens stay in step. Off by default for the same reason as `private-key-jwt` (both need the JWS backend) and independent of it: a client credential says who asked for a token, a DPoP proof says who holds it, and one request may carry both.
* `OAuthClient::with_dpop` puts a proof on every token request, whichever grant sends it. The algorithm is checked against `dpop_signing_alg_values_supported` before the request leaves; the authorization request names the key in `dpop_jkt` (RFC 9449 Section 10), binding the code to it so a stolen one cannot be redeemed by anyone else; and a `use_dpop_nonce` refusal (Section 8.2) is answered by repeating the request exactly once, carrying the nonce that refusal demanded - a fresh request rather than a resend of the first one's bytes, since a `private_key_jwt` assertion is one-shot and a server recording its `jti` would refuse a second sight of it. Nonces are remembered per origin *and* per namespace: a token endpoint and a protected resource issue unrelated sequences (Sections 8 and 9) even when one host serves both. The tokens come back as `token_type: DPoP`; one that does not is refused rather than handed to the caller and the token store as an unbound credential, since a server without DPoP support simply ignores the proof. Token exchange is held to the same rule only where it issues an access token.
* The proof (RFC 9449 Section 4.2) carries `typ: dpop+jwt`, the public key by value in the `jwk` header - never by `kid`, unlike a client assertion - and the `htm` / `htu` / `iat` / `jti` claims, plus `ath`, the hash of the access token, on every request that presents one; `htu` drops the query and fragment. Signing is per request and on the hot path, so the JOSE header, which never varies for a key, is rendered and encoded once when the `Dpop` is built.
* Resource requests stay the caller's: this crate mints proofs and owns the nonce state, it does not become an HTTP client for them. `Dpop::authorize(&mut headers, &method, url, &tokens)` fills in the `Authorization: DPoP <token>` credential and the `DPoP` proof covering it, and reports the nonce that proof carried - resolving and signing in one step, so the answer names what the request actually sent. `Dpop::accept_nonce(url, response.headers())` adopts the nonce of any response and returns it, and `authorize_with_nonce` puts that one in the retry, whatever the shared state has moved on to in the meantime. `Dpop::proof(&method, url)` builds a proof by hand, and `Dpop::thumbprint` is the `jkt` an authorization server binds the token to (Section 6). A token this key cannot present is refused before the request rather than by the resource on every one: a bearer token, or one whose recorded binding names a different key.
* `PublicJwk::thumbprint_input` (`volga-oauth-core`, RFC 7638 Section 3.1) - the canonical JSON a JWK Thumbprint is computed over: the required members of the key type and nothing else, no whitespace, members in lexicographic order. The digest is left to the caller, since this crate does no cryptography. It is what identifies a key across the protocol, and a DPoP proof header's `jwk` and the `jkt` it hashes to are the same rendering, so the two cannot disagree. `EcCurve::as_str` and `OkpCurve::as_str` name the registered `crv` values it is built from.
* `TokenSet::is_dpop` and `TokenSet::dpop_jkt` - whether an issued access token is DPoP-bound (RFC 9449 Section 5), and the thumbprint of the key it is bound to, recorded by the client that obtained it. A `TokenStore` outlives a process while a generated key does not, so `OAuthClient::token` and `ClientCredentialsRequest::token` check a stored entry against the key in hand before serving it: one bound to a key this client cannot prove possession of is dead weight however unexpired it looks, and a bearer entry cached before a key was configured would walk past the refusal above. Neither is an error - it is a stale cache, so the entry is evicted and a token that fits is obtained instead. A bound token is refused by a client with no key whatever the build, a store being shared and outliving any one deployment.
* `OAuthErrorCode::UseDpopNonce` and `OAuthErrorCode::InvalidDpopProof` (RFC 9449 Section 7.1) - the two registered DPoP codes, which used to surface as `Other`. Both take the `400` default of `status()`, which is what a token endpoint answers with; a resource server returns the same codes with `401` and the challenge in `WWW-Authenticate`, so the status there is chosen by the endpoint rather than by the code.
* `From<ClientError> for volga::Error` (feature `oauth-client`) - a handler that talks to an authorization server can now propagate the failure with `?`. The status describes where the failure sits rather than echoing what the authorization server answered, since this application was the *client* of the call that failed: `503` when the server could not be reached, `502` when it answered unusably (a protocol error, an unexpected status, an unparseable body), and `500` for this application's own configuration. A handler that wants to surface the authorization server's own error code matches on `ClientError::Protocol` instead.
* `ClientMetadata::token_endpoint_auth_signing_alg` (`volga-oauth-core`, OpenID Connect Dynamic Client Registration Section 2) with the `with_token_endpoint_auth_signing_alg` builder - first-class instead of an `additional_fields` entry, now that the client checks a signing key against it. Kept as a string so a registration naming an algorithm this framework does not implement still deserializes.
* `volga_oauth_core::protocol` - the registered wire identifiers both sides of the protocol agree on, as `grant`, `client_auth`, `token_type` and `auth_scheme` constants, re-exported from `volga::auth::oauth` and `volga_oauth_client`. A server advertises them in its metadata document and a client matches on them; they live in one place so the two cannot drift.
* `volga_oauth_core::JwsAlgorithm` - the JWS `alg` names shared by everything in the framework that signs or verifies a JWT, with `as_str`, `Display`, `is_symmetric` and serde support. Also re-exported from `volga::auth::oauth`, so it can be named without the `jwt-auth` feature that gates `volga::auth::Algorithm`.
* `volga_oauth_core::jwk` and `volga_oauth_core::pem` - public JWK models and PEM header inspection, both usable from the server side to publish or load keys.
* `AuthorizationServerMetadata::dpop_signing_alg_values_supported` (RFC 9449 Section 5.1) with the `with_dpop_signing_algs` builder, alongside the resource-side field that was already modeled.
* `BearerChallenge::parse_scheme` - reads the challenge for any auth scheme, `parse` being this method with `auth_scheme::BEARER`. Pass `auth_scheme::DPOP` to read what a DPoP-protected resource answers with (RFC 9449 Section 7.1), whose `error` and `error_description` are the RFC 6750 ones. `with_scheme` / `scheme` render and report it, so a parsed challenge re-renders under the scheme it arrived with.
* `ClientError::Signing` - the signing configuration cannot produce the JWS a request needs (a `private_key_jwt` client assertion or a DPoP proof): the key failed to load, the key and the algorithm do not match, or the signature could not be computed. Renders as `JWS signing failed: ..`, naming neither of the two now that it covers both.

## Changed
* Client authentication is checked against `token_endpoint_auth_methods_supported` before a token request leaves (`volga-oauth-client`). Sending a method the authorization server never announced only earns an `invalid_client` over the network, so `client_secret_basic`, `client_secret_post` and `private_key_jwt` are each refused locally when the metadata lists methods and not that one. Metadata listing none is not second-guessed - that is what a hand-built `AuthorizationServerMetadata` carries - but a *discovered* document always lists something, since RFC 8414 Section 2 makes an omitted field mean `client_secret_basic` and deserialization materializes it. A public client presents no credential and is never checked.
* `volga::auth::Algorithm` is now a re-export of `volga_oauth_core::JwsAlgorithm`. The variants, the `HS256` default and the behavior are unchanged, and `jsonwebtoken` stays out of the public API - the mapping onto it moved from an inherent method to a crate-private free function. The type is now shared with the client crates, so a `private_key_jwt` assertion and a bearer token the server issues are described in one vocabulary.
* `EncodingKey` and `DecodingKey` are generated from a single implementation instead of two near-identical copies (about 250 duplicated lines, plus two parallel test suites). The public API - every `from_*` / `try_from_*` constructor, the redacted `Debug` - is unchanged.
* `volga-oauth-client`'s internal transport carries an arbitrary `HeaderMap` on a request and hands the response back whole (status, headers, body) for the caller to judge, instead of one optional `Authorization` header and a parsed body. Nothing public changed; this is what lets a flow read a header off a *failed* response, which the DPoP nonce round needs - the nonce to retry with arrives on the refusal itself.
* The key loading shared by `private_key_jwt` assertions and DPoP proofs - the algorithm-to-family mapping, the PEM header check, the DER path - lives in one place instead of being owned by whichever feature was written first. Nothing public changed, beyond the message for a symmetric algorithm no longer naming `private_key_jwt` specifically.
* `AuthorizationServerMetadata`'s RFC 8414 defaults, the `[oauth.server]` config prefill and the client's `token_endpoint_auth_method` matching all read from the shared `protocol` constants rather than repeating string literals.

## Breaking Changes
* `OAuthErrorCode::from("use_dpop_nonce")` and `from("invalid_dpop_proof")` now yield the new `UseDpopNonce` / `InvalidDpopProof` variants instead of `Other(..)`. The enum is `#[non_exhaustive]`, so nothing stops compiling, but code matching those codes as `Other` no longer matches them; the wire form, `as_str` and the serde representation are unchanged.
* `TokenSet` gained the `dpop_jkt` field, so code constructing one with a struct literal has to name it (`None` for a bearer token). The wire form is unchanged for anything that does not carry a binding - the member is skipped when absent and defaulted when missing - so a persisted entry written by an earlier version still reads back.
* `ClientAuthMethod` (`volga-oauth-client`) is no longer `Copy` - the new `PrivateKeyJwt` variant (feature `private-key-jwt`) carries a signing key. It stays `Clone`, `Debug`, `PartialEq` and `Eq`; two `PrivateKeyJwt` values compare equal when they were built from the same key handle and carry the same claims policy (key material is never compared).

# 0.9.7

## Security
* `App::bind` no longer replaces an address it cannot parse with a default one. A bind string that `parse::<SocketAddr>()` rejected - including `localhost:3000` and the unbracketed `::1:3000`, both of which `std` itself accepts - was silently swapped for `0.0.0.0:7878` on non-Windows targets, so a bind meant to keep a server on loopback listened on every interface with no error and no log line. Such an address is now reported as an `io::Error` from `App::run` (and logged, with no server started, by `App::run_blocking`) (#210).

## Added
* `App::bind` accepts the full socket address grammar of `tokio::net::TcpListener::bind`: host names (`localhost:7878`), unbracketed IPv6 literals (`::1:7878`), zone-scoped IPv6 literals (`[fe80::1%eth0]:7878` - `Ipv6Addr` has no zone id to parse into, so the resolver supplies the scope id), and `SocketAddr` values directly. Names are resolved when the server starts - asynchronously, never blocking the runtime - and a name that resolves to several addresses is tried in resolution order, the first bindable address winning. The `[server] host` config key accepts host names on the same terms (#210).

## Changed
* Bearer authentication against an OAuth issuer (feature `oauth-client`) no longer rebuilds per-request state on every authenticated request. The JWKS key is handed out behind an `Arc` instead of copying (and zeroizing) its key material; the validation policy pinned to the resolved key's algorithm is memoized per algorithm instead of cloning the whole `Validation` (three `HashSet`s plus every audience and issuer string) each time; and the `authorize` middleware resolves the `BearerTokenService` once per request rather than twice. Behavior is unchanged.
* OAuth metadata documents (`use_oauth_resource_metadata`, `use_oauth_server_metadata`, `use_oidc_metadata`) are serialized once when the route is mounted instead of on every request - the documents are immutable, so each response now shares the same buffer.

## Fixed
* The `bump-fuzz-nightly` workflow could never open its monthly PR: `GITHUB_TOKEN` has no `workflows` permission scope, so pushing a branch that edits `.github/workflows/fuzz.yml` was rejected. The pinned nightly moved to `.github/fuzz-nightly`, which the Fuzz workflow reads at run time.

# 0.9.6

## Added
* `ClientMetadata::application_type` (`volga-oauth-core`, RFC 7591 / OIDC Dynamic Client Registration Section 2) with the `with_application_type` builder - first-class instead of an `additional_fields` entry. Desktop and CLI clients register as `"native"`, which is what makes loopback redirect URIs (`http://127.0.0.1:{port}/...`) acceptable to authorization servers.
* `AuthorizationServerMetadata::authorization_response_iss_parameter_supported` (`volga-oauth-core`, RFC 9207 Section 3) with the `with_authorization_response_iss_parameter` builder - likewise typed; it is also accepted in the `[oauth.server]` config file section.
* `AuthorizationRequest::validate_callback` (`volga-oauth-client`) - validates the authorization callback before the code is exchanged: the `state` (CSRF) plus the RFC 9207 `iss`, which must match the issuer whenever present and is required once the server advertises it. Without the `iss` check a callback can be replayed from a different authorization server (mix-up attack); `matches_state` remains for the `state`-only check.

## Fixed
* `OAuthClient::exchange_code`, `refresh` and `token` returned `!Send` futures: the non-`Sync` form serializer was held across the token-endpoint `await`, so the calls could not be spawned onto a multi-thread runtime (callers had to bridge them through a current-thread runtime). The serializer is now dropped before the request; the futures are `Send`, which a test now pins down.

# 0.9.5

## Added
* `oauth-client` feature - issuer-based bearer authentication: `App::with_oauth(|oauth| oauth.with_issuer(..))` plus the explicit `App::use_oauth()` opt-in validate incoming JWTs against the OAuth 2.1/OIDC issuer's published JWKS instead of a static decoding key. Server metadata is discovered per RFC 8414 (with an OIDC Discovery fallback), keys are fetched lazily on the first request and refreshed on `kid` misses (key rotation) behind a configurable cooldown with single-flight; cached keys are re-checked with the issuer once older than a configurable max age (default 15 minutes, `with_max_key_age`), so a revoked or re-keyed `kid` stops validating without a restart while an issuer outage keeps serving the last known set; the `iss` claim is constrained to the configured issuer automatically and made required, so tokens omitting it are rejected. While the issuer is unreachable and no keys are loaded, protected routes answer `503` instead of blaming the token. Everything else (`aud`, expiry, scopes/roles) keeps coming from `with_bearer_auth`.
* `[oauth.client]` config file section (features `oauth-client` + `config`) - describes the issuer (`issuer`, `refresh_cooldown_secs`, `max_key_age_secs`, `require_https`, `timeout_secs`, `max_redirects`) from the configuration file; fields present in the file override `with_oauth` builder calls, unknown keys fail startup, and activation still requires the explicit `App::use_oauth()` call in code.
* `DiscoveryClient::fetch_jwks` / `fetch_jwks_from_url` in `volga-oauth-client` - fetches the issuer's JSON Web Key Set under the shared transport policy; deliberately bypasses the `MetadataCache` (signing keys rotate - freshness policy belongs to the caller).
* New example `oauth_flow` - a complete Authorization Code + PKCE flow between two volga apps: a toy authorization server (metadata, JWKS, `/authorize`, `/token` issuing RS256 tokens) and a resource server protected purely through `use_oauth()`, driven by a `volga-oauth-client` client.
* `oauth` feature (implied by `jwt-auth`) - OAuth 2.1/OIDC foundation at `volga::auth::oauth`: error models (`OAuthError` / `OAuthErrorCode`, covering the registered codes from RFC 6749, 6750, 7591 and 8707), the `WWW-Authenticate` Bearer challenge builder and parser (`BearerChallenge`), resource URI canonicalization and well-known metadata URL derivation.
* OAuth metadata documents and serving: `AuthorizationServerMetadata` (RFC 8414 / OIDC Discovery) and `ProtectedResourceMetadata` (RFC 9728) with builder DSLs. Configure via `App::with_oauth_server_metadata` / `App::with_oauth_resource_metadata` (or the `set_*` counterparts, or the `[oauth.server]` / `[oauth.resource]` config file sections); serve via `App::use_oauth_server_metadata`, `App::use_oauth_resource_metadata` and `App::use_oidc_metadata`.
* Dynamic Client Registration models (RFC 7591): `ClientMetadata` and `ClientRegistrationResponse`.
* New crate `volga-oauth-core` - the protocol-type layer behind `volga::auth::oauth` (no HTTP I/O), shared with the client crate; public `volga` paths are unchanged.
* New crate `volga-oauth-client` - OAuth 2.1/OIDC client independent of the `volga` server crate, usable from any Tokio application (feature flags `http1` (default) / `http2`):
  * `DiscoveryClient` - fetches Authorization Server Metadata (RFC 8414), Protected Resource Metadata (RFC 9728) and the OIDC provider configuration, with the identifier validation the specs require and a `MetadataCache` hook.
  * `OAuthClient` - Authorization Code flow with mandatory PKCE (S256 only), refresh tokens and resource indicators (RFC 8707); token persistence and transparent refresh through the `TokenStore` trait (`InMemoryTokenStore` built in).
  * `RegistrationClient` - Dynamic Client Registration (RFC 7591), including initial access tokens; `OAuthClient::from_registration` adopts the issued credentials.
  * `ClientConfig` transport policy (HTTPS enforcement, total timeouts, redirect limits) and the `ClientError` model shared by all three clients.

## Fixed
* Requests without `Authorization` credentials on a route guarded by `authorize` now answer `401` with a bare `Bearer` challenge (plus `resource_metadata` when configured) per RFC 6750 Section 3, instead of a plain `400` without a challenge - clients can now discover the resource metadata and start an authorization flow. A present but malformed `Authorization` header (wrong scheme, empty token) answers `400` with an `invalid_request` challenge per RFC 6750 Section 3.1; present-but-invalid tokens keep answering `403` with the detailed challenge as before.
* A server built with both `http1` and `http2` (without `ws`) served HTTP/2 exclusively, rejecting HTTP/1 clients even though TLS ALPN advertised `http/1.1`. Such builds now auto-detect the protocol per connection and serve both, matching the `ws` behavior; `http2`-only builds still serve pure HTTP/2.

# 0.9.4

## Added
* HTTP `QUERY` method support: `App::map_query` / `RouteGroup::map_query` register routes for the new verb (#195).
* Generic `App::map` / `RouteGroup::map` - register a route for any HTTP method; accepts anything `TryInto<Method>` (including string verbs like `"QUERY"`) and an owned or borrowed pattern. The named `map_*` helpers are unchanged (#195).
* `HttpBody` is now an extractor - take it directly as a handler argument to access the raw request body (#194).

## Security
* Added a `cargo audit` CI pipeline (#196).
* `jsonwebtoken` switched from the `rust_crypto` backend to `aws_lc_rs`, resolving RUSTSEC-2026-0185 and RUSTSEC-2023-0071 (#196).

# 0.9.3

## Added
* `ShutdownHandle` - programmatic graceful shutdown that composes with the built-in OS signal handler. Construct via `ShutdownHandle::new()` or `ShutdownHandle::from_token(token)` / `From<CancellationToken>`. Trigger with `handle.shutdown()`; observe with `handle.is_shutdown_requested()` and `handle.cancelled()`.
* `App::with_shutdown()` - returns `(App, ShutdownHandle)` for the common case where the framework owns the handle.
* `App::with_shutdown_signal(handle)` - registers an externally-owned `ShutdownHandle` on an existing `App`.
* `App::shutdown_on(future)` - chains async triggers (e.g. an external watchdog future) that fire a graceful shutdown when they resolve. Composes with the OS signal handler and any `ShutdownHandle` already registered, and is safe to call before a Tokio runtime exists.

# 0.9.2

## Added
* `Multipart` is now bidirectional - in addition to acting as a request extractor, it implements `IntoResponse` and can be returned from handlers to produce a `multipart/*` response.
* `Multipart::from_parts(iter)` / `Multipart::from_stream(stream)` - build an outgoing multipart from any `IntoIterator<Item = Part>` or `Stream<Item = Part>`.
* `Multipart::with_subtype(MultipartSubtype)` - switch between `form-data`, `mixed`, `byteranges`, or a `Custom(...)` subtype on outgoing responses.
* `Multipart::with_boundary(...)` - override the auto-generated boundary; validated per RFC 2046 Section 5.1.1.
* `Multipart::into_outgoing()` - re-encode an incoming multipart as a streaming outgoing one for proxy / forwarding scenarios.
* `Part` builder API: `Part::text`, `Part::bytes`, `Part::file`, `Part::stream`, `Part::new`, plus `with_content_type`, `with_disposition`, `with_header_raw`. `Content-Type` is auto-inferred from filename via `mime_guess`. The static-input constructors panic on invalid header bytes; fallible `try_text` / `try_bytes` / `try_file` / `try_stream` / `try_with_disposition` counterparts are provided for untrusted input.
* `OpenApiRouteConfig::produces_multipart(status)` - describe `multipart/form-data` responses in OpenAPI specs.

## Changed
* HSTS default `max_age` is now 1 year (31,536,000 s); previously 30 days. Aligns with the [HSTS preload list](https://hstspreload.org/) requirement (#190).
* `Multipart` request parsing accepts any `multipart/*` subtype (previously only `multipart/form-data`). Required for forwarding `multipart/byteranges`, `multipart/mixed`, etc.

## Breaking Changes
* `HstsConfig::with_preload()` panics if `max_age < 1 year`; `HstsConfig::with_max_age(...)` panics if called when `preload` is enabled and the new value is below 1 year (#190).
* `TlsConfig`, `RedirectionConfig`, and `Problem` are now `#[non_exhaustive]`. External code can no longer construct them with struct literals or exhaustively pattern-match (#190, #191).
* Removed the deprecated `problem!` macro. Use `volga::error::Problem` instead (#191).
* `From<Algorithm> for jsonwebtoken::Algorithm` and the reverse impl are removed. `jsonwebtoken::Algorithm` is no longer reachable through volga's public API; conversion is crate-internal via `Algorithm::to_jwt()` (#191).
* `Problem` responses now use the correct `application/problem+json` content type (#191).

# 0.9.1

## Added
* `EncodingKey::{from_env, try_from_env, from_env_base64, try_from_env_base64, from_file, try_from_file, from_pem_file, try_from_pem_file}` and identical siblings on `DecodingKey` - ergonomic startup-time constructors. Panicking variants expect to be called once at startup; `try_*` variants return `Result<_, volga::Error>`.
* `BearerAuthConfig::with_resource(uri)` / `with_resources(iter)` - OAuth 2.0 resource indicators (RFC 8707).
* `BearerAuthConfig::with_resource_metadata_url(url)` - advertises the OAuth 2.0 Protected Resource Metadata URL (RFC 9728) in `WWW-Authenticate` challenges.
* `BearerAuthConfig::with_strict_aud()` / `BearerAuthConfig::without_strict_aud()` - explicit control over whether `aud` is required when audiences are configured.
* `BearerAuthConfig::strip_token_from_request(bool)` - controls stripping of the `Authorization` header after successful bearer auth.
* `BearerAuthConfig::require_https(bool)` - controls HTTPS enforcement (with loopback exception).
* `CorsConfig::without_credentials()` / `without_vary_header()` - explicit "off" builders paired with the existing `with_*` setters.
* `HstsConfig::without_preload()` / `without_sub_domains()` - explicit "off" builders paired with the existing `with_*` setters.
* `WebSocketConnection::without_accept_unmasked_frames()` - explicit opt-out paired with `with_accept_unmasked_frames()`.

## Breaking Changes
* `volga::auth` no longer re-exports `jsonwebtoken::Algorithm`, `DecodingKey`, `EncodingKey`, `JwtError`, or `ErrorKind`. Replaced by volga-owned `Algorithm`, `DecodingKey`, and `EncodingKey` at the same paths. User code that imports these by name continues to compile; code using `ErrorKind` for pattern-matching JWT errors or calling `EncodingKey::from_rsa_der` / `from_ec_der` / `from_ed_der` / `DecodingKey::from_jwk` / `from_rsa_components` will break. Use the dedicated PEM / base64 / secret / env / file constructors instead.
* `BearerTokenService::validation()` is removed. Configure via `BearerAuthConfig`; no introspection is exposed.
* `BearerAuthConfig::with_aud` now automatically adds `aud` to required claims. Tokens missing `aud` are rejected when audiences are configured. Call `without_strict_aud()` to opt out.
* `require_https` is enabled by default. Non-TLS, non-loopback requests are rejected with `400 Bad Request`. Reverse-proxy deployments must call `require_https(false)`.
* `strip_token_from_request` is enabled by default. The `Authorization` header is removed after successful bearer auth. Disable via `strip_token_from_request(false)` if downstream handlers need it.
* `CorsConfig::with_credentials(bool)` and `with_vary_header(bool)` no longer take a `bool`. The no-arg forms enable the feature; use the new `without_credentials()` / `without_vary_header()` to disable.
* `HstsConfig::with_preload(bool)` and `with_sub_domains(bool)` no longer take a `bool`. The no-arg forms enable the feature; use the new `without_preload()` / `without_sub_domains()` to disable.
* `WebSocketConnection::with_accept_unmasked_frames(bool)` no longer takes a `bool`. Use the no-arg form to enable and `without_accept_unmasked_frames()` to disable.
* Removed `App::with_default_cors()`. Use `.set_cors(CorsConfig::default())` instead.
* Removed `App::with_default_tracing()`. Use `.set_tracing(TracingConfig::default())` instead.
* Removed `TlsConfig::with_hsts_preload`, `with_hsts_sub_domains`, `with_hsts_max_age`, and `with_hsts_exclude_hosts` shortcuts. Configure through the `with_hsts(|h| h. ...)` closure on `TlsConfig` (e.g. `with_hsts(|h| h.with_preload().with_sub_domains())`).

# 0.9.0

## Added
* Added `#[non_exhaustive]` for `Authorizer<C>`, `Encoding`, `WsEvent<T>`
* Added `TracingConfig::without_header()` that disables tracing HTTP header

## Changed
* `App::with_max_header_list_size(Limit::Unlimited)` now always panics as misconfiguration.
* Security defaults changed

## Fixed
* `RouteGroup::cors` now correctly set `CorsOverride::Inherit` instead of disabling it.
* Updated stale MSRV in lib.rs
* Updated crate description for `volga-rate-limiter`

## Breaking Changes
* Header mutation methods now return `&mut Self` (was `Header<T>`/`()`).
* `append_header()` is now infallible and no longer returns Result.
* Changed visibility of `RESPONSE_ERROR` and `SERVER_NAME` constants.
* Changed visibility of `Error::status` and `Error::instance` fields, now these data can be fetched by methods: `Error::status()`, `Error::instance()`

# 0.8.9

## Added
* New `attach()` method for parameterized generic middleware registration (#175)
* New `Filter` trait for parameterized filter middleware (#175)

## Changed
* All middleware registration methods (e.g., `filter()`, `map_ok`, etc) are now allowed to register a parameterized middleware (#175)
* `filter()` middleware now can be registered globally (#175)
* CORS, JWT auth and rate limiting refactored as parameterized middleware (#175)

## Breaking Changes
* Refactored `MiddlewareHandler` trait: removed `type Future`; renamed to `With`; `call()` renamed to `with()` (#175)
* Refactored `TapReqHandler` trait: removed `type Future`; renamed to `TapReq`; `call()` renamed to `tap_req()` (#175)
* Refactored `MapOkHandler` trait: removed `type Future`; renamed to `MapOk`; `call()` renamed to `map_ok()` (#175)
* Refactored `MapErrHandler` trait: removed `type Future`; renamed to `MapErr`; `call()` renamed to `map_err()` (#175)

# 0.8.8

## Added
* Added the ability to configure server from a file (#173)

## 0.8.7

## Added
* Added `to_map()` method in `HttpHeader` struct (#169)
* Added rustfmt formatting check to CI (#170)
* Exposed greeter for release builds (requires explicit enabling) (#171)
* Added traits for custom storage implementations for rate limiters (#171)

## Fixed
* Fixed formatting across the project (#170)
* Greeter now respects `NO_COLOR` env var (#171)

## 0.8.6

### Added
* fuzz tests for router and OpenAPI (#166)

## Changed
* Added security notes for tap_req middleware (#167)
* Added safety notes for wrap middleware (#167)
* Improved performance of the entire middleware pipeline, reducing heap allocations (#167)
* Unused Next/NextFn are now zero-alloc (#167)
* Refactored directory listing HTML generation. (#165)
* Removed dependencies on `handlebars` and `chrono` (#165)

## 0.8.5

### Added
* Per-status-code OpenAPI response config: `produces_*` methods now accept a status code, `IntoStatusCode` trait (supports `u16`, `u32`, `i32`, `http::StatusCode`) (#162)
* OpenAPI `produces_problem()` and `produces_problem_example()` for `application/problem+json` responses, gated on `problem-details` feature (#162)

### Changed
* Nested Route Groups support with middleware/CORS/OpenAPI isolation (#164)
* Updated Global Error Handler: improved performance at the request hot-path (#163)

## 0.8.4

### Added
* Open API integration (#159)

## 0.8.3

### Added
* New async stream macro, helpers and extractors (#155)

### Changed
* WebSocket improvements (#153)
* SSE Improvements (#154)
* SSE improvements + relaxed Sync requirements for middleware and handers (#156)

## 0.8.2

### Added
- Added ability to override TCP Listener (#149)
- Add Token Bucket and GCRA rate limiting algorithms (#152)

### Changed
- `HEAD` request handling improvements (#150) 
- `FromPayload` improvements (#151)

## 0.8.1

### Changed
- HTTP/RFC compliance (#145)
- `HttpBody` improvements (#146)
- Performance Improvements (#147)
-  Security Improvements (#148)

## 0.8.0

### Added
- Rate Limiting (#132)
- Added `accepted` and `created` macros (#131)

### Changed
- Backpressure & limits (#135)
- Refactor Cache-Control, HSTS and Tracing (#136)
- Improve CORS Middleware: Correct Preflight Handling & Precomputed Headers (#137)

### Tests
- Improvements for integration tests (#133)

## 0.7.3

### Changed
- Updated dependencies (#129)
- Problem details updates (#130)

### Documentation
- Corrected docs (#128)

## 0.7.2

### Changed
- Updated crates metadata structure (#127)

### Performance
- Routing performance improvements (#127)

## 0.7.1

### Changed
- HttpRequest improvements for middlewares (#126)
- Small adjustments (#125)

## 0.7.0

### Changed
- Migration to Rust 1.90 (#123)
- DI refactoring and improvements (#124)

## 0.6.7

### Performance
- Routing and Middleware performance improvements (#122)

## 0.6.6

### Documentation
- Updated readmes (#121)

## 0.6.5

### Added
- Self-signed dev cert generation for local development (#120)

## 0.6.4

### Changed
- Type extractors improvements (#119)

## 0.6.3

### Fixed
- Fixed issue with versions of internal dependencies (#117)

## 0.6.2

### Changed
- Fallback and Tracing improvements (#115)
- Moved DI tools into a separate crate (#113)

### Documentation
- Updated readme and dependencies (#116)

## 0.6.1

### Added
- Additional middleware (#112)

## 0.6.0

### Added
- Authorization and Authentication tools (#110)
- Added new welcome screen in debug mode (#108)
- Route filters and middlewares (#106)
- Added the ability to read signed key and private key from a file (#105)
- Private and Signed cookies (#102)
- Added Cookies feature to work with cookies (#101)
- CORS (#95)
- Added `set_key`, `set_cert` and `set_pem` methods to configure TLS (#92)
- Initial WebSockets implementation (#82)
- Serving static files (#77)
- Customizable fallback handler and HTML responses (#75)
- Added configurable request body limit (5 MB default) (#68)
- Added the `problem!` macro for Problem Details responses (#64)
- Added basic benchmark and global error handler (#63)
- Added tracing example (#61)
- Implemented graceful shutdown (#60)
- Opt-in HSTS middleware (#58)
- HTTPS redirection (#57)
- TLS support (#56)

### Changed
- Doc, run_blocking and some improvements (#109)
- Middleware improvements (#107)
- Additional enhancement for SSE messages (#100)
- Additional SSE improvements (#99)
- SSE, stream response improvements (#98)
- Changed design of `with_tls`, `with_tracing`, `with_host_env` and `with_hsts` methods (#91)
- Websocket splitting improvements (#89)
- Feature/perf improvements and more tests (#87)
- Improved DI with WebSockets/WebTransport (#84)
- WebSockets & WebTransport improvements (#83)
- TLS, tracing and static files improvements (#79)
- Extractors improvements (#76)
- Ongoing DI improvements (#72)
- Added usage of `resolve_ref()` across `HttpContext` and `HttpRequest` (#71)
- DI container optimizations, ability to resolve as ref (#70)
- DI scoped service resolution improvements (#69)
- Replaced `std::io::Error` with custom, more specific `Error` type (#65)
- HTTP Response improvements (#54)
- Version increase (#74)

### Fixed
- Several fixes for static files serving and WebSocket connection validation (#85)
- Small tweaks for static files serving logic (#78)
- Fixed unstable unit test (#59)

### Performance
- Routing performance improvements (#86)
- DI container optimizations (#73)

### Tests
- Added coverage check + more tests + more docs (#96)
- Added more unit tests for extractors (#94)
- More Unit Tests + small fixes (#93)
- Added additional Unit & Integration Tests (#90)
- Added more unit tests for TLS, DI and error handling logic (#88)
- Additional Unit Tests and improvements (#81)

### Documentation
- Readme updates (#103)

## 0.5.0

### Added
- Multipart/form-data extractor (#53)
- Added `Form<T>` Form Data extractor (#52)

### Changed
- Updated version (#55)
- HTTP Response improvements (#54)
