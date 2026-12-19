# Developing volga

These documents are for people working on volga itself: how we work, and why the code is the way
it is. To use volga, start with the [tutorial](https://romanemreis.github.io/volga-docs/), the
[API docs](https://docs.rs/volga/latest/volga/) and the [examples](../examples).

## Contributing

- [Development](contributing/development.md): the toolchain, build, lint and test commands, what
  CI runs, fuzzing.
- [Testing](contributing/testing.md): where tests go, `TestServer`, compile-fail tests, coverage.
- [Pull requests](contributing/pull-requests.md): branches, titles, the description, the
  changelog, releases.
- [Code style](contributing/code-style.md): lints, Rust and async rules, dependencies, characters.
- [Documentation](contributing/documentation.md): where each kind of documentation lives, doc
  comments.

## Design

- [Architecture](architecture.md): the crates, the path of a request, where things live.
- [Design](design/README.md): the principles, and one file per topic: [naming](design/naming.md),
  [errors](design/errors.md), [extraction](design/extraction.md),
  [middleware](design/middleware.md), [routing](design/routing.md),
  [dependency injection](design/di.md), [hot path](design/hot-path.md).
