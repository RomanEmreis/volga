# Code style

The rules for Rust code in this repository: formatting, lints, error handling, comments, async
code, dependencies and the characters that code and docs are written in. Naming a builder method
has rules of its own, in [Naming](../design/naming.md); doc comments are in
[Documentation](documentation.md).

## Formatting and lints

- Code is formatted with the default `rustfmt` (`cargo fmt --all`).
- Clippy runs with `-D warnings`: a warning fails CI.
- The workspace lints apply to every crate:
  - `unsafe_code = "forbid"`: no `unsafe`, anywhere.
  - `missing_docs`: every public item has a doc comment.
  - `missing_debug_implementations`: every public type implements `Debug`.
  - `unreachable_pub` and `rust_2018_idioms`.

## Rust

- **No `.unwrap()` or `.expect()` in library code.** Propagate with `?`, and prefer a `Result` to
  panicking: `panic!` is for an invariant that cannot be recovered from. A public function that
  can panic says when, under `# Panics`.
- **Errors are typed.** A domain error is an enum, not a `String` or a `Box<dyn Error>`, and it
  becomes an `Error` through `IntoError`; see [Errors](../design/errors.md#intoerror-one-trait-for-an-error-type).
- **Borrow before you clone.** A `.clone()` that only satisfies the borrow checker is a smell.
  Take `&str`, `&[T]` and `&Path` rather than `&String`, `&Vec<T>` and `&PathBuf`.
- **Reuse before you write.** Look for a solution in `std`, `tokio` and the crates the workspace
  already depends on, and follow the pattern of the neighboring code. A fix changes only what it
  has to.
- **Names follow the [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/naming.html).**
  A name says what the function does. `is_*` and `has_*` take `&self`, return `bool` and change
  nothing.
- **Prefer iterators** to index loops, and collect only at a boundary.
- **Make illegal states unrepresentable** with enums and newtypes, rather than with checks.
- **Mark `#[must_use]`** a function whose result should not be dropped silently.
- **Interior mutability** (`RefCell`, `Mutex`) only where ownership cannot be restructured.
- On the request path, a change keeps to the rules in [Hot path](../design/hot-path.md).

## Comments

A comment says what the code cannot: a constraint, a reason, a consequence. It does not repeat the
code or retell how the solution was found, and it is written as plainly as the
[doc comments](documentation.md#doc-comments).

## Async

- **Never block the executor.** CPU-heavy work and blocking I/O go to
  `tokio::task::spawn_blocking`, or to `volga::blocking` for a handler. The one accepted exception
  is the ranged form of `file!`, which reads the file's length with a synchronous `fstat` so that
  the macro needs no `.await` and works in synchronous handlers; the seek is lazy, in the body.
- **Never hold a lock guard across `.await`.** Drop it first. A `tokio::sync::Mutex` only when the
  lock really must be held across an `.await`; otherwise `std::sync::Mutex`.
- **Communicate through channels** (`mpsc`, `oneshot`, `broadcast`, `watch`) rather than shared
  state.
- **A future used in a `tokio::select!` branch is cancellation-safe.**

## Dependencies

- A Cargo feature enables only dependencies that the library uses with that feature. A dependency
  pulled in only for tests is a `dev-dependency`; cargo warns about a feature that enables an
  unused one, and only in a build with that feature alone.
- Check a new feature in a build of its own (`cargo build --features <feature>`) as well as with
  `--all-features`.

## Characters

Code, comments, documentation and commit messages use only characters found on a US keyboard
layout. Use the ASCII equivalent instead of a special character:

- `-` or `--` instead of an em dash (`U+2014`); use either sparingly.
- `->` instead of a Unicode arrow (`U+2192`).
- `...` (three periods) instead of an ellipsis (`U+2026`).
- `'` and `"` instead of curly quotes (`U+2018`, `U+2019`, `U+201C`, `U+201D`).
- `Section 3.1` instead of a section sign (`U+00A7`) in RFC references.

Exceptions: test fixtures that are non-ASCII on purpose (Unicode routing, credential and i18n
test data, the fuzz corpus), the startup banner in `volga/src/app/greeter.rs`, and the emoji
already used as markers in the top-level Markdown files.
