# Testing

Where tests go, how to write an integration test against a running server, and how the
compile-fail tests work. The commands are in [Development](development.md#commands).

## Where tests go

- **Unit tests** are inline, in a `#[cfg(test)]` module of the file they test.
- **Integration tests** live in `volga/tests/` and `volga-oauth-client/tests/`, one file per
  area (`cors.rs`, `di_slots.rs`, `error_scopes.rs`, ...).
- **Compile-fail tests** live in `volga/tests/ui/` and run from `volga/tests/compile_fail.rs`.

A test is named after what it shows, starting with `it_`:
`it_drops_singletons_when_the_server_shuts_down`. A change comes with at least one test of the
path that works and one of the path that fails. A test that needs a feature is gated on it
(`#[cfg(feature = "...")]`), so it runs under every feature set CI tests that has it on.

## Integration tests

Integration tests use `TestServer`, from the `test` feature:

```rust
use volga::test::TestServer;

let server = TestServer::builder()
    .setup(|app| {
        app.map_get("/ping", || async { ok!("pong") });
    })
    .build()
    .await;

let res = server.client().get(server.url("/ping")).send().await.unwrap();
server.shutdown().await;
```

`TestServer::shutdown` stops the server at once: it drops the `run` future, which closes the
listener, and leaves the connections already open running. That is enough to clean up after a
test. A test of the shutdown itself - requests in flight finishing, connections closing, the
shutdown timeout - uses `TestServer::graceful_shutdown`.

## Compile-fail tests

Some compile errors are part of volga's contract: a derive's own diagnostics, the
`#[diagnostic::on_unimplemented]` texts of the extractor, handler and factory traits, and the
extractors that cannot read one request together. Only messages volga writes itself are
asserted: what rustc says on its own belongs to the compiler and changes between toolchains.

- The cases in `ui/claims`, `ui/http_header` and `ui/validate` run through `trybuild`, against
  their `.stderr` files.
- The cases in `ui/di`, `ui/extractor_combinations`, `ui/extractors` and `ui/middleware` have no
  `.stderr`. rustc frames their errors with text of its own, which changes with a Rust release, so
  `compile_fail.rs` builds them itself and looks for the text volga writes: the message, the label
  and the notes. A new case is added to the list of its group there, and a changed text of a
  `#[diagnostic::on_unimplemented]` is changed there too. The cases of `ui/extractor_combinations`
  have to be built for another reason as well; see
  [Extraction](../design/extraction.md#extractors-that-cannot-read-one-request-together).
- The `compile_error!` guards that require an HTTP transport cannot be switched off per case, so
  CI checks them with `cargo check --no-default-features`, which is expected to fail.

`SKIP_UI_TESTS=1` skips all of them, as the coverage job does.

## Coverage

CI requires 80% line coverage or more, measured with `cargo-tarpaulin` and `coverage.toml`.
`examples/`, `volga/tests/`, `volga/benches/`, `volga-macros/src/` and `volga/src/server/` are
excluded from the report.

## Deprecated names

A deprecated alias keeps one test under `#[allow(deprecated)]` that shows the old name still
works; every other test uses the new name. See [Naming](../design/naming.md#deprecating-a-name).
