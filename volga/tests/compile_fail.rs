//! Locks in the compile errors that are part of volga's contract.
//!
//! Only messages this crate writes itself are asserted here - a derive's own diagnostics,
//! the `#[diagnostic::on_unimplemented]` text the extractor, handler, middleware and factory
//! traits carry, and the extractors that cannot read one request together. What rustc says on
//! its own - the non-constant `range` bound, for one - is left to the positive tests, since
//! its wording belongs to the compiler and moves between toolchains, and this repository
//! builds on two. `syn`'s parse errors are asserted, since they come from a pinned dependency
//! rather than the toolchain.
//!
//! A derive's diagnostic is all rustc prints for a case, so `trybuild` compares the whole
//! output. The rest comes framed by what rustc writes, so [`messages`] looks for the text
//! alone.
//!
//! Not covered here: the `compile_error!` guards in `volga` and `volga-oauth-client` that
//! require an HTTP transport. `trybuild` builds every case against the feature set the
//! outer test run resolved, so there is no way to switch a feature off for one case; those
//! two are checked by a `cargo check --no-default-features` step in CI that expects a
//! failure.

#![allow(missing_docs)]

/// `trybuild` drives a nested `cargo build` per case, which under coverage instrumentation
/// takes longer than tarpaulin's per-test timeout - and measures nothing while it does:
/// these cases run a proc-macro and then rustc, never a line of volga's runtime, and
/// `volga-macros/src` is excluded from the report anyway. The coverage job sets this.
///
/// Every group below is gated on the features its cases need, so a feature set that leaves
/// all of them out leaves this unused as well.
#[allow(dead_code)]
fn skipped() -> bool {
    std::env::var_os("SKIP_UI_TESTS").is_some()
}

#[test]
#[cfg(feature = "validation-derive")]
fn it_reports_an_attribute_the_validate_derive_cannot_honour() {
    if skipped() {
        return;
    }
    trybuild::TestCases::new().compile_fail("tests/ui/validate/*.rs");
}

#[test]
#[cfg(feature = "macros")]
fn it_reports_a_header_struct_that_is_not_unit_like() {
    if skipped() {
        return;
    }
    trybuild::TestCases::new().compile_fail("tests/ui/http_header/*.rs");
}

#[test]
#[cfg(all(feature = "jwt-derive", feature = "jwt-auth"))]
fn it_reports_claims_derived_for_something_other_than_a_struct() {
    if skipped() {
        return;
    }
    trybuild::TestCases::new().compile_fail("tests/ui/claims/*.rs");
}

/// The cases whose errors are framed by rustc: the traits a value does not implement, the types
/// that do, where the bound is. That frame changes with a Rust release, so these are not run
/// through `trybuild`, which compares everything rustc prints. They are built here, and only
/// the text volga writes is looked for.
///
/// The cases are built against a feature set of their own, whatever the outer run resolved, so
/// one run of them is enough: they are gated on `full`, which `--all-features` turns on too.
#[cfg(feature = "full")]
mod messages {
    use std::{fs, path::Path, process::Command};

    /// `GenericHandler`
    const HANDLER: &[&str] = &[
        "^ not a handler",
        "a handler is an `async fn` or a closure returning a future, or a plain `fn` or closure returning a response directly, taking up to 10 extractors as arguments",
        "it must also be `Clone + Send + Sync + 'static`, which a closure capturing a non-`Send` value is not",
    ];

    /// `FromRequestHead`
    const EXTRACTOR: &[&str] = &[
        "^ not an extractor",
        "a handler takes extractors: `Json<T>`, `Query<T>`, `Path<T>`, `Form<T>`, `Vec<T>` (a JSON array, as `Json<Vec<T>>` reads one), `File`, `ByteStream`, `ClientIp`, `CancellationToken`, `HttpRequest`, `Dc<T>` (feature `di`), `Multipart` (feature `multipart`)",
        "`Option<T>` and `Result<T, volga::error::Error>` wrap any of them, and `Valid<E>` wraps one whose payload implements `Validate`",
        "`with`, `filter`, `map_ok`, `map_err`, `map_fallback` and `tap_req` read the request without consuming it, so they take the extractors of its head, but not `Json<T>` or any other body extractor",
        "a type of your own becomes an extractor by implementing `FromRequestHead`; one read from a path parameter implements `FromPathArg` and is taken as `Path<T>`; otherwise it travels inside an extractor - `Json<T>` / `Query<T>` / `Form<T>` deserialize it, `NamedPath<T>` reads the path into it by name, `Header<T>` takes a `FromHeaders` (or `#[http_header]`), `Dc<T>` whatever the container holds",
    ];

    #[test]
    fn it_reports_a_closure_that_is_not_a_di_factory() {
        assert_messages(
            "di",
            &[(
                "factory_returning_the_service",
                "is not a factory the DI container can call",
                &[
                    "^ not a factory",
                    "a factory with no arguments returns the service itself: `|| Service::new()`",
                    "a factory with arguments returns `Result<Service, Error>` with the DI error (`volga::di::error::Error`): `|db: Dc<Db>| Ok(Repo { db })`",
                    "it takes up to five arguments, each an `Inject` type such as `Dc<T>`, and must be `Send + Sync + 'static`",
                ],
            )],
        );
    }

    #[test]
    fn it_reports_a_handler_argument_that_is_not_an_extractor() {
        assert_messages(
            "extractors",
            &[
                (
                    "bare_path_arg",
                    "`OrderId` is not an extractor this handler or middleware can take",
                    EXTRACTOR,
                ),
                (
                    "blocking_an_async_handler",
                    "is not a request handler",
                    HANDLER,
                ),
                (
                    "implementing_a_bound",
                    "`Custom` cannot implement this trait: it is a bound on what volga takes, not an extension point",
                    &[
                        "^ implement `FromRequestHead` instead",
                        "a type of your own becomes a handler and middleware argument by implementing `FromRequestHead`",
                    ],
                ),
                ("not_a_handler", "`&str` is not a request handler", HANDLER),
                (
                    "not_a_path",
                    "Path<Params>` is not an extractor and cannot be a handler argument",
                    &[
                        "^ not an extractor",
                        "a handler takes extractors: `Json<T>`, `Query<T>`, `Path<T>`, `Form<T>`, `Vec<T>` (a JSON array, as `Json<Vec<T>>` reads one), `File`, `ByteStream`, `ClientIp`, `CancellationToken`, `HttpRequest`, `Dc<T>` (feature `di`), `Multipart` (feature `multipart`)",
                        "`Option<T>` and `Result<T, volga::error::Error>` wrap any of them, and `Valid<E>` wraps one whose payload implements `Validate`",
                        "`Path<T>` reads by position: `T` is one type implementing `FromPathArg`, or a tuple of them; a struct read field by field goes into `NamedPath<T>`",
                        "`FromPayload` is internal to volga: a type of your own becomes an extractor by implementing `FromRequestHead`; one read from a path parameter implements `FromPathArg` and is taken as `Path<T>`; otherwise it travels inside an extractor - `Json<T>` / `Query<T>` / `Form<T>` deserialize it, `NamedPath<T>` reads the path into it by name, `Header<T>` takes a `FromHeaders` (or `#[http_header]`), `Dc<T>` whatever the container holds",
                    ],
                ),
                (
                    "not_a_response",
                    "`NotAResponse` cannot be returned from a request handler",
                    &[
                        "^ not a response",
                        "a handler returns `HttpResult`, or anything that converts into one: `()`, `&'static str`, `String`, `Json<T>`, `Form<T>`, `ByteStream`, `HttpResponse`, an `Option<T>` around them, or a `Result<T, E>` around them with an `E` implementing `volga::error::IntoError`",
                        "the `ok!`, `created!`, `bad_request!` and `status!` macros build one for you",
                    ],
                ),
                (
                    "not_a_response_from_a_sync_handler",
                    "is not a request handler",
                    HANDLER,
                ),
                (
                    "not_an_error",
                    "`NotAnError` cannot be the error of a request handler's `Result`",
                    &[
                        "^ not an error",
                        "the `Err` of a handler's `Result<T, E>` is turned into a `volga::error::Error` and handed to the error handler; `E` can be `Error`, `std::io::Error`, `StatusCode`, `(StatusCode, E)`, `String` or `&'static str`",
                        "implement `volga::error::IntoError` for `NotAnError`; it gives `From<NotAnError> for volga::error::Error` as well, so a `from` of its own moves into `into_error`",
                    ],
                ),
                (
                    "not_an_extractor",
                    "`NotAnExtractor` is not an extractor this handler or middleware can take",
                    EXTRACTOR,
                ),
            ],
        );
    }

    #[test]
    fn it_reports_a_middleware_argument_that_cannot_borrow_the_request() {
        assert_messages(
            "middleware",
            &[
                (
                    "body_extractor",
                    "`Json<u32>` is not an extractor this handler or middleware can take",
                    EXTRACTOR,
                ),
                (
                    "not_a_borrowing_extractor",
                    "`NotAnExtractor` is not an extractor this handler or middleware can take",
                    EXTRACTOR,
                ),
                (
                    "not_a_filter_verdict",
                    "is not a filter",
                    &[
                        "^ not a filter",
                        "a filter is an `async fn` or a closure returning a future, or a plain `fn` or closure returning its verdict directly, taking up to 10 borrowing extractors as arguments",
                        "the verdict is `bool`, `()`, `FilterResult` or `Result<(), E>`, where `E` is `volga::error::Error` or implements `volga::error::IntoError`, as the `Err` of a handler's `Result` does",
                        "it must also be `Clone + Send + Sync + 'static`, which a closure capturing a non-`Send` value is not",
                    ],
                ),
                (
                    "tap_req_body_extractor",
                    "`Json<u32>` is not an extractor this handler or middleware can take",
                    EXTRACTOR,
                ),
            ],
        );
    }

    // The gate on what can read one request together is a `const` block, evaluated when a
    // handler is instantiated, so these cases have to be built, where `trybuild` only checks
    #[test]
    fn it_reports_extractors_that_cannot_read_one_request_together() {
        const REQUEST_IS_LAST: &str = "`HttpRequest` takes the whole request, so it stands last";
        const ONE_BODY: &str =
            "a handler takes one extractor of the request body, `HttpRequest` included";

        assert_messages(
            "extractor_combinations",
            &[
                ("head_after_a_request", REQUEST_IS_LAST, &[]),
                ("path_after_a_request", REQUEST_IS_LAST, &[]),
                ("positional_after_a_request", REQUEST_IS_LAST, &[]),
                (
                    "positional_next_to_path",
                    "a handler reads path parameters either by position or through `Path<T>` / `NamedPath<T>`, not both",
                    &[],
                ),
                ("request_next_to_a_body", ONE_BODY, &[]),
                ("two_bodies", ONE_BODY, &[]),
            ],
        );
    }

    /// Builds the cases of `tests/ui/{group}` and asserts that each of them fails with one
    /// error, which holds the message and the rest of the text given for it
    fn assert_messages(group: &str, cases: &[(&str, &str, &[&str])]) {
        if super::skipped() {
            return;
        }

        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cases_dir = manifest_dir.join("tests/ui").join(group);

        let mut files: Vec<_> = fs::read_dir(&cases_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
            .map(|path| path.file_stem().unwrap().to_str().unwrap().to_owned())
            .collect();
        files.sort_unstable();
        let names: Vec<_> = cases.iter().map(|(name, ..)| *name).collect();
        assert_eq!(files, names, "the cases of `{group}` are listed, in order");

        // A project for each group, since the groups run in parallel, and one target directory,
        // so that volga is built for them once
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ui");
        let project = root.join(group);
        fs::create_dir_all(&project).unwrap();

        let bins: String = names
            .iter()
            .map(|name| {
                let path = cases_dir.join(format!("{name}.rs"));
                format!("[[bin]]\nname = \"{name}\"\npath = {path:?}\n\n")
            })
            .collect();
        let manifest = format!(
            "[package]\nname = \"ui-{group}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
             {bins}[dependencies]\nvolga = {{ path = {manifest_dir:?}, features = [\"di\", \"middleware\"] }}\n\n\
             [workspace]\n"
        );
        fs::write(project.join("Cargo.toml"), manifest).unwrap();
        fs::copy(
            manifest_dir.join("../Cargo.lock"),
            project.join("Cargo.lock"),
        )
        .unwrap();

        for (name, message, rest) in cases {
            let output = Command::new(env!("CARGO"))
                .args(["build", "--offline", "--color", "never", "--bin", name])
                .env("CARGO_TARGET_DIR", root.join("target"))
                .current_dir(&project)
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);

            assert!(!output.status.success(), "`{name}` builds");

            let errors: Vec<_> = stderr
                .lines()
                .filter(|line| line.starts_with("error["))
                .collect();
            assert!(
                matches!(errors[..], [error] if error.contains(message)),
                "`{name}` fails with one error, `{message}`: {stderr}"
            );
            for text in *rest {
                assert!(stderr.contains(text), "`{name}` says `{text}`: {stderr}");
            }
        }
    }
}
