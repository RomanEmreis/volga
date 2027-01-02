# Development

How to build, lint and test volga, what CI runs, and how to fuzz it.

## Toolchain

Volga builds on stable Rust. The minimum supported version is the `rust-version` of the
workspace manifest (`Cargo.toml`, currently 1.90), and CI checks the published crates on it.
Fuzzing needs nightly, pinned in `.github/fuzz-nightly`.

The repository is a Cargo workspace: `volga`, the `volga-*` crates and `examples/*`. The examples
are left out of the default members, so a plain `cargo build` skips them. `fuzz/` is outside the
workspace.

## Commands

```bash
# Build (default features: http1)
cargo build

# Build with all features
cargo build --all-features

# Format
cargo fmt --all

# Lint; warnings are errors in CI
cargo clippy --all-targets --all-features -- -D warnings

# Run all tests with all features
cargo test --all-features

# Run the tests with one transport
cargo test --features http1
cargo test --features http2

# Run one test by name, or one integration test file
cargo test --all-features -- test_name_here
cargo test --all-features --test mapping_tests

# Check the whole workspace, examples included
cargo check --workspace --all-features --all-targets

# Build the docs, as docs.rs does and with the default features
cargo doc --no-deps --all-features
cargo doc --no-deps

# Coverage (requires cargo-tarpaulin); CI fails under 80%
SKIP_UI_TESTS=1 cargo tarpaulin --all-features --workspace --config coverage.toml --fail-under 80
```

`SKIP_UI_TESTS` skips the compile-fail cases, which spend minutes in a nested `cargo build` under
coverage instrumentation and cover nothing; see [Testing](testing.md#compile-fail-tests).

## What CI runs

The `CI` workflow (`.github/workflows/rust.yml`) runs on every pull request to `main`:

- `cargo fmt --all -- --check`, and a check that every path can be checked out on Windows.
- Clippy with `--all-features`, and again with `--no-default-features --features full`.
- A check that a build with no HTTP transport is refused with its message.
- `cargo check` on the MSRV, and on the whole workspace with the examples.
- `cargo doc` with all features and with the default ones.
- The tests with all features, with `http1`, with `http2`, and with `http1,ws,test`; Clippy and
  the full test run on macOS and Windows as well.
- Coverage, at 80% or more.
- `cargo audit`, for a change that touches a manifest, a lockfile or the workflow; `audit.yml`
  runs it daily for everything else.

A change to documentation alone skips the build, lint and test jobs. The `Fuzz` workflow builds
the fuzz targets and runs a short smoke fuzz on every pull request.

Every action in `.github/workflows/` is pinned to a full commit SHA, with its version in a
comment: a tag or a branch can be moved to other code, a commit cannot. Dependabot
(`.github/dependabot.yml`) opens one pull request a month with the updates. To update one by
hand, change the SHA and the comment together, and check that the SHA is the commit of that
version in the action's own repository.

## Fuzzing

Volga uses `cargo-fuzz` (libFuzzer) with deterministic, bounded fuzz targets. The harnesses use
the `__fuzzing` feature of `volga`, which is internal and not a supported public API.

Targets:

- `fuzz_router_match`: route matching with a random method, path and optional host.
- `fuzz_query_decode`: percent-decoding and query parsing through `serde_urlencoded` and
  `Query<T>`.
- `fuzz_extractor_typed`: typed JSON extraction with bounded random headers and body.
- `fuzz_openapi_gen`: OpenAPI route registration and document generation with bounded selectors.
- `fuzz_static_path`: the static file server's path resolution, asserting that a resolved target
  never leaves the content root.

Seed corpora live in `fuzz/corpus/<target>`.

```bash
cargo install cargo-fuzz
cargo +nightly fuzz build

ASAN_OPTIONS=quarantine_size_mb=1:malloc_context_size=0 \
  cargo +nightly fuzz run fuzz_router_match -- \
  -max_len=512 -max_total_time=20 -rss_limit_mb=512

ASAN_OPTIONS=quarantine_size_mb=1:malloc_context_size=0 \
  cargo +nightly fuzz run fuzz_query_decode -- \
  -max_len=1024 -max_total_time=20 -rss_limit_mb=512

ASAN_OPTIONS=quarantine_size_mb=1:malloc_context_size=0 \
  cargo +nightly fuzz run fuzz_extractor_typed -- \
  -max_len=4096 -max_total_time=20 -rss_limit_mb=512

ASAN_OPTIONS=quarantine_size_mb=1:malloc_context_size=0 \
  cargo +nightly fuzz run fuzz_openapi_gen -- \
  -max_len=512 -max_total_time=20 -rss_limit_mb=512

ASAN_OPTIONS=quarantine_size_mb=1:malloc_context_size=0 \
  cargo +nightly fuzz run fuzz_static_path -- \
  -max_len=1024 -max_total_time=20 -rss_limit_mb=512
```

In CI, a pull request builds every target and smoke-runs `fuzz_router_match` and
`fuzz_query_decode`; a nightly schedule runs all five for longer. Every job sets the
`ASAN_OPTIONS` above and `-rss_limit_mb=512`.

## Benchmarks

Throughput is measured with [volga-benchmark](https://github.com/RomanEmreis/volga-benchmark).
How to compare two builds, and how to measure a change without a benchmark, is in
[Hot path](../design/hot-path.md#measuring).
