//! Tools and utilities for handling static files
//!
//! # Where the files are served from
//!
//! The static file server is middleware, not routing. [`App::use_static_files`] registers a
//! handler in the request pipeline that resolves the request target against the content
//! root, answers with the file when one is there, and declines otherwise - the router knows
//! nothing about static content, so nothing about a directory tree reaches it.
//!
//! What follows from that:
//!
//! * The content root is read when a request asks for something, not walked at startup, so a
//!   directory created while the server is running is served like any other.
//! * The request target is used as it arrived rather than taken apart into route parameters
//!   and put back together, at any depth.
//! * The files register nothing in the router, so no route is shadowed by static content,
//!   none of it shows up in the route listing, and none of it has to be described in an
//!   OpenAPI spec.
//! * A file answers before any route does. The mount is what a request under it reaches
//!   first, so a file that exists is served even where a route was mapped for the same path.
//!   Mount the files under a group prefix to keep them to one part of the URL space.
//! * Where the mount sits among the other middleware is where it was registered. Register it
//!   after compression to have the files compressed, after CORS to have the headers on them,
//!   and before whatever should not run for a file that is served from disk.
//!
//! A request nothing under the content root answers goes on to routing.
//!
//! # A prefix with a route parameter
//!
//! A group whose prefix carries a route parameter, `app.group("/{tenant}", ..)`, serves the
//! files under it the way it maps its routes: the parameter matches any one segment, and the
//! same content serves every value of it. `/acme/app.css` and `/other/app.css` both answer
//! with `app.css` under the content root, `/acme` with the index file, and the fallback file
//! is the same shell for every tenant. The value names no directory, so a request cannot
//! reach anything under the content root through it that it could not reach without it.
//!
//! The group's middleware reads the value around a file as it reads it around a route -
//! through `NamedPath<T>`, `Path<T>` and the other path extractors - so a `filter` or an
//! `authorize` of the group decides which tenants get the files. Around a file and around the
//! fallback file alike, the path parameters are those of the mount's prefix and no others: a
//! route the router matched for the same path is not what answers a file, and the catch-all
//! the shell is mapped with is the router's own, hidden as the tail of a group's
//! [fallback](RouteGroup::map_fallback) is. So a `Path<String>` reads the tenant around a
//! file, a deep link and the mount point.
//!
//! Two consequences are worth knowing before mounting under one:
//!
//! * **At the top level, a parameter claims almost every path.** `app.group("/{tenant}", ..)`
//!   matches any request with at least one segment, and a file answers before a route does,
//!   so `/api/assets/app.css` is served `assets/app.css` as much as `/acme/assets/app.css`
//!   is, and any one-segment `GET` is served the index file ahead of a route mapped at
//!   `/{id}`. With a fallback file set, every `GET` that no route claims, except `/`, is answered
//!   with the shell. A `filter` of the group that accepts only the tenants the application
//!   knows keeps the files and the shell to them; a literal segment in front of the
//!   parameter, `/t/{tenant}`, keeps them to a part of the URL space.
//! * **The URLs a page asks its assets by have to carry the tenant.** A build that writes
//!   them from the root, `/assets/app.css`, asks for `app.css` under the tenant `assets`,
//!   which is a `404`. Relative URLs carry the tenant only from a page addressed with a
//!   trailing slash: from `/acme/` the URL `assets/app.css` is `/acme/assets/app.css`, from
//!   `/acme` it is `/assets/app.css`. Build the assets with a relative base and link to
//!   `/acme/`, or serve the assets under a literal prefix of their own - a group at
//!   `/static` - and let the mount under `/{tenant}` answer with the shell.
//!
//! A catch-all in the prefix, `/files/{*rest}`, reads the rest of the path and leaves nothing
//! under it to name a file by, so a mount under one is refused with a warning.
//!
//! # The fallback file
//!
//! A single-page application renders its client-side routes from one shell, so a navigation
//! to any of them has to be answered with that file. With a fallback file set
//! ([`HostEnv::with_fallback_file`]), [`App::use_static_files`] and
//! [`RouteGroup::use_static_files`] serve it - and [`App::map_fallback_to_file`] serves it on
//! its own - through a `GET` route under the mount's prefix, mapped at the prefix itself and
//! at `{*path}` below it. A `HEAD` is answered by it the way one is by any `GET` route. It is
//! a route rather than a fallback, so the router resolves it the way it resolves every route:
//!
//! * **It answers what is left.** A file answers first, and a route mapped at the path a
//!   request is aimed at answers before the shell does - a literal segment and a parameter
//!   are read before a catch-all at every position. A `GET` route mapped by hand at one of
//!   the shell's own two positions takes that position over, whichever was mapped first.
//! * **It answers `GET` and `HEAD` alone.** The shell is how a client-side URL renders the
//!   application, and a browser navigates with `GET`. Any other method reaching it is
//!   answered `405` with `Allow: GET,HEAD`, as at any `GET` route - so a mistyped API call
//!   is refused where it is made instead of being answered `200` with an HTML page. That
//!   includes a write to the path of a file, which the mount leaves to routing.
//! * **It is scoped to its prefix.** A mount under `/app` serves the shell under `/app` and
//!   nowhere else, inside the group's middleware, as it serves the files. A route group
//!   under the prefix claims its own part of it with [`RouteGroup::map_fallback`], which the
//!   router prefers for being deeper: the fallback of `/api` answers `/api/nope` ahead of a
//!   shell served under `/`.
//! * **It stays out of sight.** The route is not listed with the application's routes, not
//!   described in an OpenAPI document, and it is not the application's fallback: it and
//!   [`App::map_fallback`] do not replace each other, and the latter still answers whatever
//!   lies outside the prefix.
//!
//! # How a file is validated
//!
//! Every file is served with an `ETag` and a `Last-Modified`, and a conditional request that
//! still matches is answered `304`. Where the tag comes from is chosen by the same split as
//! the `Cache-Control` policy, because the two answer the same question about a file:
//!
//! * a file addressed by a **content-hashed name** is served `immutable`, so a client never
//!   revalidates it and never asks after the tag. Deriving one from its bytes would read
//!   every asset once per deploy to answer nothing, so these keep the cheap tag that the
//!   `stat` already answers - [`ETagSource::Metadata`].
//! * the **index file and the fallback file** are addressed by a stable name and served
//!   `no-cache`, so the tag is what decides between a `304` and a full body on every
//!   navigation. They are also the files a content-hashed build rewrites without moving
//!   their byte length, which is exactly what a metadata tag cannot see - so these are
//!   derived from the bytes, read once per version rather than once per request, with
//!   [`ETagSource::Content`].
//!
//! Both are configurable - [`HostEnv::with_asset_etag`] and [`HostEnv::with_shell_etag`] -
//! and narrowing [`CacheControl::ASSET`] until the assets revalidate is the case for moving
//! them onto the content tag as well.
//!
//! The tag is weak either way. RFC 9110 Section 8.8.1 reserves strong validation for
//! octet-equality of what is actually sent, and the compression middleware may re-encode the
//! body after this server has set the header.
//!
//! # Ranges
//!
//! A file is served with `Accept-Ranges: bytes` and its `Content-Length`, and a `GET` for one
//! range of it - `Range: bytes=0-1023`, `bytes=1024-` or `bytes=-512` - is answered `206` with
//! that slice and a `Content-Range`, read from the offset the range starts at. That is what
//! resuming a download and seeking in `<video>` or `<audio>` ask for. A range that starts
//! past the end of the file is answered `416` with `Content-Range: bytes */<length>`.
//!
//! Anything else the request asks for is answered with the whole file, `200`, as RFC 9110
//! Section 14.2 allows: more than one range, a unit other than `bytes`, a `Range` that does
//! not parse, a `HEAD`, an empty file, and an `If-Range` that no longer describes the file.
//!
//! The conditional headers are read first, in the order RFC 9110 Section 13.2.2 sets:
//! `If-Match` and `If-Unmodified-Since` answer `412` when they fail, `If-None-Match` and
//! `If-Modified-Since` answer `304`, and only then is `Range` read. `If-Match` and `If-Range`
//! compare entity tags strongly, and the tags here are weak (see below), so `If-Match` holds
//! for `*` alone and `If-Range` holds for the `Last-Modified` date - which is what a browser
//! resumes a download with when the tag it holds is weak.
//!
//! A range counts the bytes of the file as stored, so when the compression middleware
//! re-encodes the response it drops `Range` and `If-Range` from the request and sends the
//! whole file, without `Accept-Ranges` and `Content-Length`. A client that accepts only
//! `identity`, as a browser does for `<video>`, is served ranges through it.
//!
//! [`ETagSource::Metadata`]: crate::headers::ETagSource::Metadata
//! [`ETagSource::Content`]: crate::headers::ETagSource::Content
//! [`CacheControl::ASSET`]: crate::headers::CacheControl::ASSET

use crate::{
    App, HttpBody, HttpResult,
    app::{HostEnv, RolePolicy, warn},
    error::Error,
    html,
    http::{
        Method, StatusCode,
        endpoints::{
            handlers::{Func, RouteHandler},
            route::{
                Layer, PathArgs, RoutePipeline, check_literal, is_catch_all_segment,
                is_dynamic_segment, join_path, param_count, split_path,
            },
        },
    },
    middleware::{HttpContext, Middleware, MiddlewareFn, NextFn},
    routing::RouteGroup,
    status,
};
use std::{
    fs::Metadata,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::fs::{File, metadata};

use crate::headers::{
    CACHE_CONTROL, CONTENT_TYPE, ETAG, HeaderMap, HttpHeaders, LAST_MODIFIED, ResponseCaching,
    helpers::{Precondition, evaluate_preconditions},
};
use crate::http::range;
use hyper::header::IF_RANGE;

mod etag;
mod file_listing;
pub(crate) mod path;

use path::{Target, bind, resolve};

const ACCESS_DENIED_MESSAGE: &str = "Access is denied.";

/// The catch-all the fallback file answers under a mount with, below the mount point
const SHELL_TAIL: &str = "{*path}";

/// A static file mount: everything under the content root, answered under a path prefix -
/// and, when it serves the fallback file too, the route that file answers under the same
/// prefix.
///
/// A mount is middleware, and it carries the pipeline a route carries - the group's
/// middleware ahead of the layer that answers with the file. It is created when
/// `use_static_assets` or `use_static_files` is called, takes the middleware of every scope
/// around it while those scopes close, and is composed and registered by
/// [`mount`](Self::mount) at the end. The two states are the two states of [`RoutePipeline`]
/// and need no second type here, as they need none for a route.
pub(crate) struct StaticMount {
    /// The prefix this mount answers under, without a trailing slash. Empty for a mount
    /// that answers the whole application.
    prefix: Arc<str>,

    /// Whether the prefix carries a route parameter, `/{tenant}`, whose value a file served
    /// under it binds - see [`StaticMount::call`].
    parameterized: bool,

    /// The pipeline that answers with the file, headed by the middleware of the scope this
    /// mount belongs to.
    pipeline: RoutePipeline,

    /// The pipeline of the route answering with the fallback file, headed by the same
    /// middleware. `None` for a mount that serves the files alone.
    shell: Option<RoutePipeline>,
}

impl Middleware for StaticMount {
    #[inline]
    fn call(
        &self,
        ctx: HttpContext,
        next: NextFn,
    ) -> impl Future<Output = HttpResult> + Send + 'static {
        // Whether this mount answers a request at all is decided here, before anything is
        // awaited: a request for something else pays for a method check and a prefix
        // comparison, and never reaches the filesystem.
        let target = if is_retrieval(ctx.request().method()) {
            resolve(ctx.request().uri().path(), &self.prefix)
        } else {
            None
        };

        // What the prefix's parameters bind is read only for a file that is served, so the
        // prefix goes along with a request under it - and only when there is something in
        // it to read.
        let parameters = (self.parameterized && target.is_some()).then(|| Arc::clone(&self.prefix));

        let pipeline = self.pipeline.clone();

        async move {
            let mut ctx = ctx;
            // A path that does not decode is declined too: routing has decided on a `400`
            // for it already, and answers it through the error handler
            let Some(target) = target else {
                return next(ctx).await;
            };

            let serving = match ctx.request().extensions().get::<HostEnv>() {
                Some(env) => probe(env, target).await,
                None => None,
            };

            let Some(serving) = serving else {
                return next(ctx).await;
            };

            // The group's middleware wraps this file as it wraps the group's routes, and reads
            // the parameters its prefix declares the way it reads them for a route: `{tenant}`
            // is bound to what the request wrote there. Whatever the router bound for a route
            // that is not answering - the fallback file's catch-all, a route of the group -
            // does not describe a file, so it is replaced rather than added to.
            let args = match parameters {
                Some(prefix) => bind(ctx.request().uri().path(), &prefix),
                None => PathArgs::new(),
            };
            if let Some(scope) = ctx.request_mut().scope_mut() {
                scope.params = args;
            }

            // The pipeline is composed once, at startup, and is type-erased - so what this
            // request resolved to reaches its last layer the way everything else a handler
            // needs reaches one.
            ctx.request_mut().extensions_mut().insert(Arc::new(serving));
            pipeline.call(ctx).await
        }
    }
}

/// Spells a mount's prefix the way it is told apart from another: every route parameter as
/// `{}`, since the router matches one by the position it sits at rather than by its name.
#[inline]
fn mount_key(prefix: &str) -> String {
    split_path(prefix)
        .map(|segment| {
            if is_dynamic_segment(segment) {
                "{}"
            } else {
                segment
            }
        })
        .fold(String::with_capacity(prefix.len()), |mut key, segment| {
            key.push('/');
            key.push_str(segment);
            key
        })
}

/// Spells a mount's prefix for a message to a human, where the empty prefix of an
/// application-wide mount would read as nothing at all.
#[inline]
fn mount_name(prefix: &str) -> &str {
    if prefix.is_empty() { "/" } else { prefix }
}

/// The stage that answers with the file, and the end of every mount's pipeline.
///
/// It reads back what [`probe`] decided, so that the layers a group put in front of it - its
/// `filter`, its `authorize`, its `map_ok` - run first, exactly as they do for a route.
#[inline]
fn serve_layer() -> NextFn {
    Arc::new(|ctx: HttpContext| {
        Box::pin(async move {
            let request = ctx.request();
            match request.extensions().get::<Arc<Serving>>() {
                Some(serving) => respond(serving, request.method(), request.headers()).await,
                // The mount puts one there on the way in, and nothing else calls this
                // pipeline, so no request arrives here without one.
                None => Err(StatusCode::INTERNAL_SERVER_ERROR.into()),
            }
        })
    })
}

impl StaticMount {
    /// Creates a mount that answers under `prefix`.
    #[inline]
    pub(crate) fn new(prefix: &str) -> Self {
        // Spelled the way the router spells a route registered under the same prefix, so
        // that a mount and a route in one group agree on where the group is - and then
        // stripped of the trailing slash, which a request target is compared up to rather
        // than against. What is left of `app.group("/", ..)` is the empty prefix: the whole
        // application, which is what that group is.
        let prefix = join_path(prefix, "");
        let parameterized = split_path(&prefix).any(is_dynamic_segment);

        Self {
            prefix: prefix.trim_end_matches('/').into(),
            parameterized,
            pipeline: RoutePipeline::ending_in(serve_layer()),
            shell: None,
        }
    }

    /// Serves the fallback file under this mount as well: whatever a `GET` or a `HEAD` is
    /// aimed at under the prefix, when no file and no route answers it.
    #[inline]
    pub(crate) fn with_shell(mut self) -> Self {
        self.shell = Some(shell());
        self
    }

    /// Puts the middleware of an enclosing scope in front of this mount, where a route
    /// takes the same middleware from the same group.
    #[inline]
    pub(crate) fn prepend(&mut self, layers: &[MiddlewareFn]) {
        self.pipeline.prepend(layers);
        if let Some(shell) = self.shell.as_mut() {
            shell.prepend(layers);
        }
    }

    /// Composes this mount's pipeline and registers it in the application's, along with the
    /// route of the fallback file when the mount serves one.
    ///
    /// A mount that could never answer is reported and left out, fallback file and all: a
    /// prefix that carries a catch-all parameter, and a prefix another mount already answers.
    /// A second mount on one prefix would answer nothing the first did not, and the
    /// middleware it carries would never run, so registering it would only cost every
    /// request a second look at the filesystem while looking like a second policy applies.
    /// A parameter is matched by the position it sits at, so `/{tenant}` and `/{org}` are
    /// one prefix.
    ///
    /// # Panics
    /// if a literal segment of the prefix carries a percent-escape, as a route under that
    /// prefix would. The prefix is compared with the decoded segments of a request, so
    /// `/docs%20v1` would only answer `/docs%2520v1`; it is written `/docs v1`.
    #[inline]
    pub(crate) fn mount(mut self, app: &mut App) {
        split_path(&self.prefix)
            .filter(|segment| !is_dynamic_segment(segment))
            .for_each(|segment| check_literal(&self.prefix, segment));

        // A catch-all reads the rest of the path, so a prefix that carries one leaves nothing
        // under it for a file to be named by - and the fallback file's own catch-all could
        // not be mapped after it.
        if split_path(&self.prefix).any(is_catch_all_segment) {
            warn(&format!(
                "Static files are not served under '{}': a catch-all parameter reads the rest \
                 of the path, so nothing is left under it to name a file. Mount them under a \
                 prefix that ends before it.",
                mount_name(&self.prefix)
            ));

            return;
        }

        if !app.pipeline.claim_static_mount(&mount_key(&self.prefix)) {
            warn(&format!(
                "Static files are already served under '{}'; this registration does nothing. \
                 Remove it, or move what it carries to the one that answers.",
                mount_name(&self.prefix)
            ));
            return;
        }

        if let Some(mut shell) = self.shell.take() {
            // Outermost, ahead of the middleware of every group around the mount
            shell.prepend(&[hide_shell_tail(param_count(&self.prefix))]);
            map_shell(app, &self.prefix, shell);
        }

        self.pipeline.compose();
        app.attach(self);
    }
}

/// The pipeline of the route answering with the fallback file, with no middleware in front
/// of it yet
#[inline]
fn shell() -> RoutePipeline {
    let handler: RouteHandler = Func::new(fallback);
    Layer::Handler(handler).into()
}

/// The layer at the head of the fallback file's pipeline that drops the binding of
/// [`SHELL_TAIL`], so the middleware around the shell sees the `prefix_params` parameters of
/// the mount's prefix and nothing else.
///
/// The catch-all is the router's own, not one the application wrote, so it is hidden the
/// way the tail of a group's fallback is: the group's middleware reads `{tenant}` with a
/// `Path<String>` around the shell as it does around a file. It is the last thing a lookup
/// binds, and the shell is the only one bound at its position, so it is the last argument;
/// at the mount point itself nothing is bound past the prefix and nothing is dropped. A
/// layer of this pipeline rather than a flag the router reads, so no other route pays for it.
fn hide_shell_tail(prefix_params: usize) -> MiddlewareFn {
    Arc::new(move |mut ctx: HttpContext, next: NextFn| {
        if let Some(scope) = ctx.request_mut().scope_mut()
            && scope.params.len() > prefix_params
        {
            scope.params.pop();
        }
        next(ctx)
    })
}

/// Maps the route that answers a `GET` or a `HEAD` under `prefix` with the fallback file: the
/// prefix itself, and every path below it.
///
/// It is a route rather than the application's fallback, so it is scoped to the prefix it is
/// mapped under, and the router answers the rest of what reaches it - a `405` with the methods
/// it has for any other method, and whatever the application mapped at a path, for the path.
/// It is mapped as an implicit route, left out of the route listing and of the OpenAPI
/// document, and a `GET` route the application maps by hand at one of its two positions
/// takes that position over, whichever of the two was mapped first.
fn map_shell(app: &mut App, prefix: &str, pipeline: RoutePipeline) {
    let endpoints = app.pipeline.endpoints_mut();

    endpoints.map_implicit_get(&join_path(prefix, ""), pipeline.clone());
    endpoints.map_implicit_get(&join_path(prefix, SHELL_TAIL), pipeline);
}

/// What a request that a mount answers is answered with.
enum Serving {
    /// A file, the `stat` it was found by, and what the name it is addressed by is served
    /// with.
    ///
    /// The validators are derived from these rather than held ready, because deriving one
    /// can read the file - [`ETagSource::Content`] - and this is decided before the mount's
    /// pipeline runs. Reading it here would put that read ahead of the group's `filter` and
    /// `authorize`, which is both work done for a request that is about to be refused and a
    /// read an unauthorized caller can ask for. It also has nowhere to report a failure:
    /// this stage answers `None` for "nothing is here", and a file that is here but cannot
    /// be read is not that.
    File {
        path: PathBuf,
        metadata: Metadata,
        policy: RolePolicy,
    },

    /// A listing of a directory's contents.
    Listing {
        path: PathBuf,
        content_root: PathBuf,
        is_root: bool,
    },

    /// A directory with listing disabled, or a path that resolved outside the content root.
    Denied,
}

/// A file is a representation to retrieve: `GET` asks for it and `HEAD` asks for the headers
/// it would come with. Every other method is left to routing, whatever is on disk under the
/// name it was aimed at.
#[inline]
fn is_retrieval(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD)
}

/// Decides what, if anything, under the content root answers `target`.
///
/// `None` is a request the mount declines: nothing is there under that name, so routing has
/// its turn - a route, the fallback file's route under this prefix, or the application's
/// fallback answers it. That is the common answer for a request aimed at a route rather than
/// a file, and it costs a single failed `metadata` call.
#[inline]
async fn probe(env: &HostEnv, target: Target) -> Option<Serving> {
    match target {
        Target::Root => probe_root(env).await,
        Target::Relative(relative) => probe_asset(env, relative).await,
    }
}

/// Answers the mount point itself with the index file, or with a listing of the content root
/// when [`HostEnv::show_files_listing`] is on.
#[inline]
async fn probe_root(env: &HostEnv) -> Option<Serving> {
    let content_root = env.content_root();
    if env.show_files_listing() {
        metadata(content_root).await.ok().filter(|m| m.is_dir())?;
        return Some(Serving::Listing {
            path: content_root.to_path_buf(),
            content_root: content_root.to_path_buf(),
            is_root: true,
        });
    }

    let path = env.index_path();
    let metadata = metadata(path).await.ok().filter(|m| m.is_file())?;

    Some(Serving::File {
        path: path.to_path_buf(),
        metadata,
        policy: env.shell_policy(),
    })
}

/// Answers a path under the content root with the file it names, or with the listing of the
/// directory it names.
#[inline]
async fn probe_asset(env: &HostEnv, relative: PathBuf) -> Option<Serving> {
    let path = env.content_root().join(relative);

    // The index and the fallback file keep their own policy even when they are requested by
    // name, since the name they are addressed by is stable either way - and the tag they are
    // validated by follows the same role, for the same reason.
    let policy = env.policy_for(&path);

    // One trip to the blocking pool for the three calls
    let content_root = env.content_root().to_path_buf();
    let (metadata, sanitized) = blocking(move || {
        // Asked first, and answered from a single `stat`: a request nothing is there for is
        // declined here, before the two `canonicalize` calls.
        let metadata = std::fs::metadata(&path)?;
        Ok((metadata, sanitize_path(&path, &content_root)))
    })
    .await
    .ok()?;

    // Defence in depth. A request target is built from ordinary path components alone, so
    // it cannot climb out of the content root on its own - a symlink under the root can.
    let (path, content_root) = match sanitized {
        Ok(paths) => paths,
        Err(err) if err.status == StatusCode::FORBIDDEN => return Some(Serving::Denied),
        // It was there a syscall ago and cannot be resolved now: nothing to serve.
        Err(_) => return None,
    };

    if metadata.is_dir() {
        let serving = if env.show_files_listing() {
            Serving::Listing {
                path,
                content_root,
                is_root: false,
            }
        } else {
            Serving::Denied
        };

        return Some(serving);
    }

    Some(Serving::File {
        path,
        metadata,
        policy,
    })
}

/// Answers the request with what [`probe`] decided on.
#[inline]
async fn respond(serving: &Serving, method: &Method, headers: &HeaderMap) -> HttpResult {
    match serving {
        Serving::Denied => Err(access_denied()),
        Serving::Listing {
            path,
            content_root,
            is_root,
        } => respond_with_folder_impl(path, content_root, *is_root).await,
        Serving::File {
            path,
            metadata,
            policy,
        } => {
            // A failure here is a file that is there and cannot be read, which is an error
            // to report rather than a reason to pretend nothing was found.
            let caching = caching_for(path, metadata, *policy).await?;
            respond_with_file_or_304_impl(path, metadata, *policy, &caching, method, headers).await
        }
    }
}

/// Answers a `GET` or a `HEAD` that nothing else under a mount answers with the fallback
/// file. See [`map_shell`] for where that is.
#[inline]
async fn fallback(method: Method, env: HostEnv, headers: HttpHeaders) -> HttpResult {
    let policy = env.shell_policy();
    match env.fallback_path() {
        None => Err(StatusCode::NOT_FOUND.into()),
        Some(path) => respond_with_shell_impl(path, &method, headers.as_map(), policy).await,
    }
}

/// Answers with a file addressed by a stable name - the fallback one.
///
/// The shell is served `no-cache` by default, which is a promise that it will be revalidated
/// rather than that it will be re-sent: the fallback file is reached by its own route rather
/// than through the static file mount, so it has to run the request's validators itself or
/// every reload would pay for a full body.
#[inline]
async fn respond_with_shell_impl(
    path: &Path,
    method: &Method,
    headers: &HeaderMap,
    policy: RolePolicy,
) -> HttpResult {
    let metadata = metadata(path).await?;
    let caching = caching_for(path, &metadata, policy).await?;

    respond_with_file_or_304_impl(path, &metadata, policy, &caching, method, headers).await
}

/// Builds what a file is served with: the `Cache-Control` its role earns it, and the `ETag`
/// derived from the source that same role is configured with.
#[inline]
async fn caching_for(
    path: &Path,
    meta: &Metadata,
    policy: RolePolicy,
) -> Result<ResponseCaching, Error> {
    let etag = etag::of(path, meta, policy.etag()).await?;
    let caching = ResponseCaching::from_parts(etag, meta.modified()?, policy.cache_control());

    Ok(caching)
}

/// Answers a request for a file `probed` describes: with a `304` or a `412` when its
/// preconditions decide it, then with the range it asks for, and with the whole file
/// otherwise.
#[inline]
async fn respond_with_file_or_304_impl(
    path: &Path,
    probed: &Metadata,
    policy: RolePolicy,
    caching: &ResponseCaching,
    method: &Method,
    headers: &HeaderMap,
) -> HttpResult {
    match evaluate_preconditions(method, caching, headers) {
        Precondition::Proceed => {
            respond_with_file_impl(path, probed, policy, caching, method, headers).await
        }
        decided => answer_precondition(decided, caching),
    }
}

/// Answers a request its preconditions decided: `304` or `412`.
///
/// The `304` carries the `Cache-Control` as well: RFC 9111 Section 4.3.4 has a cache update
/// the stored response from the headers of the `304`, so leaving it out would let a cache
/// keep serving a file under the policy it was first stored with - which is exactly what a
/// change to the [`HostEnv`] policy is meant to replace.
#[inline]
fn answer_precondition(decided: Precondition, caching: &ResponseCaching) -> HttpResult {
    match decided {
        Precondition::NotModified => status!(304; [
            (ETAG, caching.etag()),
            (LAST_MODIFIED, caching.last_modified()),
            (CACHE_CONTROL, caching.cache_control()),
        ]),
        _ => Err(StatusCode::PRECONDITION_FAILED.into()),
    }
}

#[inline]
async fn respond_with_folder_impl(path: &Path, content_root: &Path, is_root: bool) -> HttpResult {
    let display_path = if is_root {
        "/".to_string()
    } else {
        path.strip_prefix(content_root)
            .unwrap_or(path)
            .display()
            .to_string()
    };

    let html = file_listing::generate_html(path, &display_path, is_root).await?;

    html!(html)
}

/// Answers with the file at `path`, or with the range of it the request asks for; see
/// [`crate::http::range`] for which.
///
/// The length is read from the file that is opened rather than from `probed`, since the
/// file can be replaced in between, while the group's middleware runs. The preconditions of
/// a replaced file are evaluated again, against validators derived from the opened file.
#[inline]
async fn respond_with_file_impl(
    path: &Path,
    probed: &Metadata,
    policy: RolePolicy,
    caching: &ResponseCaching,
    method: &Method,
    headers: &HeaderMap,
) -> HttpResult {
    let target = path.to_path_buf();
    let (file, opened) = blocking(move || {
        let file = std::fs::File::open(target)?;
        let opened = file.metadata()?;
        Ok((file, opened))
    })
    .await?;
    let mut file = File::from_std(file);
    let len = opened.len();

    let refreshed = if etag::same_version(probed, &opened) {
        None
    } else {
        let etag = etag::of_open(path, &mut file, &opened, policy.etag()).await?;
        Some(ResponseCaching::from_parts(
            etag,
            opened.modified()?,
            policy.cache_control(),
        ))
    };
    let caching = match &refreshed {
        None => caching,
        Some(refreshed) => match evaluate_preconditions(method, refreshed, headers) {
            Precondition::Proceed => refreshed,
            decided => return answer_precondition(decided, refreshed),
        },
    };

    let mime = crate::fs::get_mime_or_octet_stream(path);
    let head = crate::response!(
        StatusCode::OK,
        HttpBody::empty();
        [
            (CONTENT_TYPE, mime.as_ref()),
            (ETAG, caching.etag()),
            (LAST_MODIFIED, caching.last_modified()),
            (CACHE_CONTROL, caching.cache_control()),
        ]
    )?;

    let ranged = range::select(
        range::requested(method, headers),
        headers.get(IF_RANGE),
        head.headers(),
        len,
    );

    range::respond(head, file, ranged, len)
}

/// Runs several file system calls in one trip to the blocking pool, where `tokio::fs` makes
/// one for each
#[inline]
async fn blocking<T, F>(calls: F) -> std::io::Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> std::io::Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(calls)
        .await
        .map_err(std::io::Error::other)?
}

/// Resolves `path` and `content_root`, and refuses a path outside the root
///
/// Blocks, so it is called through [`blocking`].
#[inline]
fn sanitize_path(path: &Path, content_root: &Path) -> Result<(PathBuf, PathBuf), Error> {
    let content_root = std::fs::canonicalize(content_root)?;
    let path = std::fs::canonicalize(path)?;
    if !path.starts_with(&content_root) {
        return Err(access_denied());
    }
    Ok((path, content_root))
}

/// The error a request for a file the server must not serve is refused with: `403`, through
/// the error handler
#[inline]
fn access_denied() -> Error {
    Error::from_parts(StatusCode::FORBIDDEN, None, ACCESS_DENIED_MESSAGE)
}

impl RouteGroup<'_> {
    /// Serves the static files of the hosting environment under this group's prefix.
    ///
    /// The files are answered by middleware rather than by routes, so nothing is registered
    /// in the router; see the [module documentation](crate::fs::static_files) for what that
    /// means. The group's own middleware wraps the files this mount serves, as it wraps the
    /// routes the group registered.
    ///
    /// A route parameter in the prefix matches any value, and every value is served the same
    /// files: see [the module documentation](crate::fs::static_files#a-prefix-with-a-route-parameter).
    ///
    /// > **Note:** a group's CORS policy is bound to the routes the group mapped, and a file
    /// > is served without going through one - so the policy that reaches these files is the
    /// > application's, configured with [`App::with_cors`](crate::App::with_cors). The same
    /// > goes for the fallback file [`use_static_files`](Self::use_static_files) serves.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, app::HostEnv};
    ///
    /// # #[tokio::main]
    /// # async fn main() -> std::io::Result<()> {
    /// let mut app = App::new();
    ///
    /// // Enables static file server
    /// app.group("/static", |g| {
    ///     g.use_static_assets();
    /// });
    /// # app.run().await
    /// # }
    /// ```
    pub fn use_static_assets(&mut self) -> &mut Self {
        self.mounts.push(StaticMount::new(&self.prefix));
        self
    }

    /// Serves the static files of the hosting environment under this group's prefix, and the
    /// fallback file for whatever else a `GET` or a `HEAD` under it is aimed at.
    ///
    /// This is [`RouteGroup::use_static_assets`], plus - when a fallback file is set with
    /// [`HostEnv::with_fallback_file`] - that file served under this group's prefix the way
    /// [`App::map_fallback_to_file`] serves it under the root: see the
    /// [module documentation](crate::fs::static_files#the-fallback-file). It answers under
    /// this prefix alone, and it runs inside the group's middleware, as the files do.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, app::HostEnv};
    ///
    /// # #[tokio::main]
    /// # async fn main() -> std::io::Result<()> {
    /// let mut app = App::new()
    ///     .with_host_env(|env| env.with_fallback_file("index.html"));
    ///
    /// // GET /app/assets/app.js -> the file
    /// // GET /app/settings      -> index.html
    /// // GET /elsewhere         -> 404
    /// app.group("/app", |g| {
    ///     g.use_static_files();
    /// });
    /// # app.run().await
    /// # }
    /// ```
    pub fn use_static_files(&mut self) -> &mut Self {
        let mount = StaticMount::new(&self.prefix);
        let mount = if self.app.host_env.fallback_path().is_some() {
            mount.with_shell()
        } else {
            mount
        };

        self.mounts.push(mount);
        self
    }
}

impl App {
    /// Serves the static files of the hosting environment, and the fallback file for
    /// whatever else a `GET` or a `HEAD` is aimed at.
    ///
    /// This is [`App::use_static_assets`], plus [`App::map_fallback_to_file`] when a fallback
    /// file is set with [`HostEnv::with_fallback_file`] - the usual setup for a single-page
    /// application, whose client-side routes all render the one shell.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, app::HostEnv};
    ///
    /// # #[tokio::main]
    /// # async fn main() -> std::io::Result<()> {
    /// let mut app = App::new()
    ///     .with_host_env(|env| env.with_fallback_file("index.html"));
    ///
    /// // GET /assets/app.js -> the file
    /// // GET /settings      -> index.html
    /// // POST /settings     -> 405, Allow: GET,HEAD
    /// app.use_static_files();
    /// # app.run().await
    /// # }
    /// ```
    pub fn use_static_files(&mut self) -> &mut Self {
        let mount = StaticMount::new("");
        let mount = if self.host_env.fallback_path().is_some() {
            mount.with_shell()
        } else {
            mount
        };

        mount.mount(self);
        self
    }

    /// Serves the static files of the hosting environment.
    ///
    /// A `GET` or `HEAD` request for `/` is answered with the index file - or with a listing
    /// of the content root when [`HostEnv::with_files_listing`] is on - and a request for a
    /// path under it with the file of that name, at any depth.
    ///
    /// The files are answered by middleware rather than by routes, so nothing is registered
    /// in the router and a request nothing answers goes on to routing; see the
    /// [module documentation](crate::fs::static_files) for what follows from that, and for
    /// where this call belongs among the rest of the pipeline.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, app::HostEnv};
    ///
    /// # #[tokio::main]
    /// # async fn main() -> std::io::Result<()> {
    /// let mut app = App::new();
    ///
    /// // Enables static file server
    /// app.use_static_assets();
    /// # app.run().await
    /// # }
    /// ```
    pub fn use_static_assets(&mut self) -> &mut Self {
        StaticMount::new("").mount(self);
        self
    }

    /// Answers a `GET` or a `HEAD` that no route answers with the fallback file set with
    /// [`HostEnv::with_fallback_file`].
    ///
    /// The file is served by a route covering every path - `/` and `/{*path}` - for `GET`
    /// and `HEAD`, so a request for any other method is answered `405` with
    /// `Allow: GET,HEAD` rather than with the file: see the
    /// [module documentation](crate::fs::static_files#the-fallback-file) for what else that
    /// settles. It is not the application's fallback, so it and [`App::map_fallback`] do not
    /// replace each other.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, app::HostEnv};
    ///
    /// # #[tokio::main]
    /// # async fn main() -> std::io::Result<()> {
    /// // Specifies a file that will be fault back to
    /// let mut app = App::new()
    ///     .with_host_env(|env| env.with_fallback_file("not_found.html"));
    ///
    /// // Enables the special handler that will fall back
    /// // to the specified file
    /// app.map_fallback_to_file();
    /// # app.run().await
    /// # }
    /// ```
    pub fn map_fallback_to_file(&mut self) -> &mut Self {
        map_shell(self, "", shell());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Serving, StaticMount, caching_for, fallback, is_retrieval, mount_key, probe, resolve,
        respond, respond_with_file_impl, respond_with_folder_impl, sanitize_path,
    };
    use crate::app::HostEnv;
    use crate::headers::{
        CACHE_CONTROL, CacheControl, HeaderMap, HeaderValue, HttpHeaders, IF_MODIFIED_SINCE,
        IF_NONE_MATCH, ResponseCaching,
    };
    use crate::http::{Method, StatusCode};
    use crate::{App, HttpResult};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};
    use tokio::fs::metadata;

    /// Answers `path` the way the mount does, or `None` when the mount declines it.
    async fn serve(
        env: &HostEnv,
        path: &str,
        method: Method,
        headers: HeaderMap,
    ) -> Option<HttpResult> {
        let target = resolve(path, "")?;
        let serving = probe(env, target).await?;

        Some(respond(&serving, &method, &headers).await)
    }

    fn no_headers() -> HeaderMap {
        HeaderMap::new()
    }

    fn if_none_match(etag: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(IF_NONE_MATCH, etag.try_into().unwrap());
        headers
    }

    fn if_modified_since(time: SystemTime) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            IF_MODIFIED_SINCE,
            HeaderValue::from_str(&httpdate::fmt_http_date(time)).unwrap(),
        );
        headers
    }

    /// Derives what the server would serve `path` with, through the same role selection the
    /// server makes - so a test that echoes this tag back sends the tag the server is about
    /// to compare it against, rather than one a test picked a source for itself.
    async fn caching_of(env: &HostEnv, path: &str) -> ResponseCaching {
        let path = Path::new(path);
        let metadata = metadata(path).await.unwrap();

        caching_for(path, &metadata, env.policy_for(path))
            .await
            .unwrap()
    }

    /// A file the mount found and cannot read is an error it reports, not a reason to hand
    /// the request to routing as though nothing were there - which would answer a
    /// misconfigured permission with an unrelated route's response, or a `404`.
    ///
    /// Unix only: this needs a file whose `stat` succeeds while opening it fails, and
    /// dropping the mode bits is how that is arranged.
    #[cfg(unix)]
    #[tokio::test]
    async fn it_reports_a_file_it_cannot_read_rather_than_declining_it() {
        let Some(root) = unreadable_index() else {
            return;
        };
        let env = HostEnv::new(root.path());

        // Through the mount point, which `probe_root` answers, and by name, which
        // `probe_asset` answers - both derive the shell's tag from the file's contents.
        for target in ["/", "/index.html"] {
            let served = serve(&env, target, Method::GET, no_headers()).await;

            assert!(
                matches!(served, Some(Err(_))),
                "{target}: expected the mount to answer with the error it hit"
            );
        }
    }

    /// The same file under the metadata tag, which reads nothing while it is derived: the
    /// mount still claims it, and the failure surfaces when the body is opened instead.
    #[cfg(unix)]
    #[tokio::test]
    async fn it_reports_an_unreadable_file_under_the_metadata_tag_too() {
        use crate::headers::ETagSource;

        let Some(root) = unreadable_index() else {
            return;
        };
        let env = HostEnv::new(root.path()).with_shell_etag(ETagSource::Metadata);

        let served = serve(&env, "/", Method::GET, no_headers()).await;

        assert!(matches!(served, Some(Err(_))));
    }

    /// A content root holding an `index.html` that a `stat` reports and an `open` refuses.
    ///
    /// `None` when the caller can read it anyway, which is the answer under a test runner
    /// running as root - there is nothing to assert in that case.
    #[cfg(unix)]
    fn unreadable_index() -> Option<tempfile::TempDir> {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("index.html");

        std::fs::write(&path, "<html></html>").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();

        std::fs::File::open(&path).err().map(|_| root)
    }

    #[test]
    fn it_answers_retrievals_only() {
        assert!(is_retrieval(&Method::GET));
        assert!(is_retrieval(&Method::HEAD));

        for method in [Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
            assert!(!is_retrieval(&method), "expected `{method}` to be declined");
        }
    }

    #[tokio::test]
    async fn it_declines_a_path_nothing_is_there_for() {
        let env = HostEnv::new("tests/static");

        assert!(
            serve(&env, "/nothing.css", Method::GET, no_headers())
                .await
                .is_none()
        );
        assert!(
            serve(&env, "/deep/unknown", Method::GET, no_headers())
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn it_declines_a_traversal_out_of_the_content_root() {
        let env = HostEnv::new("tests/static");

        assert!(
            serve(&env, "/../static/index.html", Method::GET, no_headers())
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn it_serves_a_path_of_any_depth() {
        // Nothing is registered per level, so the depth of the content root at startup -
        // which used to be the ceiling - has nothing to do with what is served.
        let env = HostEnv::new("tests/static");

        let response = serve(&env, "/assets/app.css", Method::GET, no_headers())
            .await
            .unwrap()
            .unwrap();

        assert_eq!(response.status(), 200);
        assert_eq!(response.headers().get("Content-Type").unwrap(), "text/css");
    }

    #[tokio::test]
    async fn it_returns_304_for_an_index_whose_etag_still_matches() {
        let env = HostEnv::new("tests/static");
        let caching = caching_of(&env, env.index_path().to_str().unwrap()).await;

        let response = serve(&env, "/", Method::GET, if_none_match(caching.etag()))
            .await
            .unwrap()
            .unwrap();

        assert_eq!(response.status(), 304);
        assert_eq!(response.headers().get(CACHE_CONTROL).unwrap(), "no-cache");
    }

    #[tokio::test]
    async fn it_returns_304_for_a_fallback_whose_etag_still_matches() {
        let env = HostEnv::new("tests/static").with_fallback_file("index.html");
        let caching = caching_of(&env, env.fallback_path().unwrap().to_str().unwrap()).await;

        let response = fallback(
            Method::GET,
            env,
            HttpHeaders::from(if_none_match(caching.etag())),
        )
        .await
        .unwrap();

        assert_eq!(response.status(), 304);
        assert_eq!(response.headers().get(CACHE_CONTROL).unwrap(), "no-cache");
    }

    #[tokio::test]
    async fn it_returns_the_cache_control_on_a_304() {
        let env = HostEnv::new("tests/static");
        let caching = caching_of(&env, "tests/static/assets/app.css").await;

        let response = serve(
            &env,
            "/assets/app.css",
            Method::GET,
            if_none_match(caching.etag()),
        )
        .await
        .unwrap()
        .unwrap();

        assert_eq!(response.status(), 304);
        assert_eq!(
            response.headers().get(CACHE_CONTROL).unwrap(),
            "max-age=86400, public, immutable"
        );
    }

    #[tokio::test]
    async fn it_ignores_the_date_when_the_etag_says_the_file_changed() {
        let env = HostEnv::new("tests/static");
        let caching = caching_of(&env, "tests/static/assets/app.css").await;

        // A client holding an asset from a build that has since been rolled back: its
        // `ETag` no longer matches what is on disk, but the date it remembers is newer
        // than the restored file's `mtime`.
        let mut headers = if_modified_since(caching.last_modified + Duration::from_secs(60));
        headers.insert(IF_NONE_MATCH, "\"not-the-tag-on-disk\"".try_into().unwrap());

        let response = serve(&env, "/assets/app.css", Method::GET, headers)
            .await
            .unwrap()
            .unwrap();

        // RFC 9110 Section 13.1.3: `If-Modified-Since` is ignored when `If-None-Match` is
        // there, so the mismatching tag decides and the client is sent the current file.
        assert_eq!(response.status(), 200);
    }

    #[tokio::test]
    async fn it_still_reads_the_date_when_no_etag_was_sent() {
        let env = HostEnv::new("tests/static");
        let caching = caching_of(&env, "tests/static/assets/app.css").await;

        let response = serve(
            &env,
            "/assets/app.css",
            Method::GET,
            if_modified_since(caching.last_modified + Duration::from_secs(60)),
        )
        .await
        .unwrap()
        .unwrap();

        assert_eq!(response.status(), 304);
    }

    #[tokio::test]
    async fn it_returns_index() {
        let env = HostEnv::new("tests/static");

        let response = serve(&env, "/", Method::GET, no_headers())
            .await
            .unwrap()
            .unwrap();

        assert_eq!(response.headers().get("Content-Type").unwrap(), "text/html");
    }

    #[tokio::test]
    async fn it_returns_root_folder_files_listing() {
        let env = HostEnv::new("tests/static").with_files_listing();

        let response = serve(&env, "/", Method::GET, no_headers())
            .await
            .unwrap()
            .unwrap();

        assert_eq!(
            response.headers().get("Content-Type").unwrap(),
            "text/html; charset=utf-8"
        );
    }

    #[tokio::test]
    async fn it_returns_fallback() {
        let env = HostEnv::new("tests/static").with_fallback_file("index.html");

        let response = fallback(Method::GET, env, HttpHeaders::from(no_headers()))
            .await
            .unwrap();

        assert_eq!(response.headers().get("Content-Type").unwrap(), "text/html");
    }

    #[tokio::test]
    async fn it_returns_index_with_the_shell_cache_control() {
        let env = HostEnv::new("tests/static");

        let response = serve(&env, "/", Method::GET, no_headers())
            .await
            .unwrap()
            .unwrap();

        assert_eq!(response.headers().get(CACHE_CONTROL).unwrap(), "no-cache");
    }

    #[tokio::test]
    async fn it_returns_index_with_a_configured_cache_control() {
        let env = HostEnv::new("tests/static")
            .with_shell_cache_control(|cc| cc.with_no_store().with_private());

        let response = serve(&env, "/", Method::GET, no_headers())
            .await
            .unwrap()
            .unwrap();

        assert_eq!(
            response.headers().get(CACHE_CONTROL).unwrap(),
            "no-cache, no-store, private"
        );
    }

    #[tokio::test]
    async fn it_returns_the_index_requested_by_name_with_the_shell_cache_control() {
        let env = HostEnv::new("tests/static");

        let response = serve(&env, "/index.html", Method::GET, no_headers())
            .await
            .unwrap()
            .unwrap();

        assert_eq!(response.headers().get(CACHE_CONTROL).unwrap(), "no-cache");
    }

    #[tokio::test]
    async fn it_returns_fallback_with_the_shell_cache_control() {
        let env = HostEnv::new("tests/static").with_fallback_file("index.html");

        let response = fallback(Method::GET, env, HttpHeaders::from(no_headers()))
            .await
            .unwrap();

        assert_eq!(response.headers().get(CACHE_CONTROL).unwrap(), "no-cache");
    }

    #[tokio::test]
    async fn it_responds_with_the_configured_asset_cache_control() {
        let env = HostEnv::new("tests/static")
            .with_asset_cache_control(|_| CacheControl::EMPTY.with_max_age(60).with_public());

        let response = serve(&env, "/assets/app.css", Method::GET, no_headers())
            .await
            .unwrap()
            .unwrap();

        assert_eq!(
            response.headers().get(CACHE_CONTROL).unwrap(),
            "max-age=60, public"
        );
    }

    #[tokio::test]
    async fn it_returns_no_fallback() {
        let env = HostEnv::new("tests/static");

        let err = fallback(Method::GET, env, HttpHeaders::from(no_headers()))
            .await
            .unwrap_err();

        assert_eq!(err.status(), 404);
    }

    #[tokio::test]
    async fn it_responds_with_file() {
        let env = HostEnv::new("tests/static");
        let path = PathBuf::from("tests/static/index.html");
        let caching = caching_of(&env, "tests/static/index.html").await;

        let probed = metadata(&path).await.unwrap();

        let response = respond_with_file_impl(
            &path,
            &probed,
            env.policy_for(&path),
            &caching,
            &Method::GET,
            &no_headers(),
        )
        .await
        .unwrap();

        assert_eq!(response.headers().get("Content-Type").unwrap(), "text/html");
    }

    /// Writes `contents` under `path` the way a deploy does - a new file renamed over the old -
    /// modified at `secs` past the epoch.
    fn deploy(path: &Path, contents: &str, secs: u64) {
        let staged = path.with_extension("staged");
        std::fs::write(&staged, contents).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&staged)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
        std::fs::rename(&staged, path).unwrap();
    }

    /// Answers a request for the file at `name` under `root` that the probe found as `short`
    /// and that is replaced by `longer contents` before it is opened.
    async fn serve_replaced(root: &Path, name: &str, headers: HeaderMap) -> HttpResult {
        let path = root.join(name);
        let env = HostEnv::new(root);

        deploy(&path, "short", 1_700_000_000);
        let probed = metadata(&path).await.unwrap();
        let caching = caching_for(&path, &probed, env.policy_for(&path))
            .await
            .unwrap();

        deploy(&path, "longer contents", 1_700_000_060);

        respond_with_file_impl(
            &path,
            &probed,
            env.policy_for(&path),
            &caching,
            &Method::GET,
            &headers,
        )
        .await
    }

    async fn body_of(response: crate::HttpResponse) -> bytes::Bytes {
        use http_body_util::BodyExt;

        response
            .into_inner()
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
    }

    /// A file replaced after the probe found it is served with the validators of the file
    /// that is sent - derived from its bytes for the shell, from its metadata for an asset -
    /// and at the length it has now.
    #[tokio::test]
    async fn it_serves_a_replaced_file_with_its_own_validators() {
        for name in ["index.html", "data.txt"] {
            let root = tempfile::tempdir().unwrap();
            let response = serve_replaced(root.path(), name, no_headers())
                .await
                .unwrap();

            let path = root.path().join(name);
            let env = HostEnv::new(root.path());
            let current = caching_of(&env, path.to_str().unwrap()).await;

            assert_eq!(response.status(), 200, "{name}");
            assert_eq!(response.headers()["content-length"], "15", "{name}");
            assert_eq!(response.headers()["etag"], current.etag(), "{name}");
            assert_eq!(
                response.headers()["last-modified"],
                current.last_modified().as_str(),
                "{name}"
            );
            assert_eq!(body_of(response).await, "longer contents", "{name}");
        }
    }

    /// The `If-Range` a client sends describes the file it was served before the
    /// replacement, so it is sent the whole new one; without `If-Range` it asked for the
    /// range of whatever is there.
    #[tokio::test]
    async fn it_reads_the_range_of_a_replaced_file_against_its_own_validators() {
        use hyper::header::{IF_RANGE, RANGE};

        let root = tempfile::tempdir().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(RANGE, HeaderValue::from_static("bytes=0-1"));
        headers.insert(
            IF_RANGE,
            HeaderValue::from_str(&httpdate::fmt_http_date(
                SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            ))
            .unwrap(),
        );

        let response = serve_replaced(root.path(), "data.txt", headers)
            .await
            .unwrap();

        assert_eq!(response.status(), 200);
        assert_eq!(body_of(response).await, "longer contents");

        let root = tempfile::tempdir().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(RANGE, HeaderValue::from_static("bytes=0-1"));

        let response = serve_replaced(root.path(), "data.txt", headers)
            .await
            .unwrap();

        assert_eq!(response.status(), 206);
        assert_eq!(response.headers()["content-range"], "bytes 0-1/15");
        assert_eq!(body_of(response).await, "lo");
    }

    /// The preconditions a request passed against the file the probe found are evaluated
    /// again against the file that replaced it, which is the one the answer describes.
    #[tokio::test]
    async fn it_evaluates_the_preconditions_of_a_replaced_file_again() {
        use crate::headers::ETag;
        use hyper::header::IF_UNMODIFIED_SINCE;

        // Unchanged since the date the probe's file carries, changed since the replacement
        let root = tempfile::tempdir().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            IF_UNMODIFIED_SINCE,
            HeaderValue::from_str(&httpdate::fmt_http_date(
                SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            ))
            .unwrap(),
        );

        let err = serve_replaced(root.path(), "data.txt", headers)
            .await
            .unwrap_err();
        assert_eq!(err.status(), StatusCode::PRECONDITION_FAILED);

        // A client that already holds the replacement: its tag is not the probe's file's,
        // and it is the opened file's
        let root = tempfile::tempdir().unwrap();
        let held = root.path().join("held.txt");
        deploy(&held, "longer contents", 1_700_000_060);
        let tag = ETag::try_from(&std::fs::metadata(&held).unwrap()).unwrap();

        let response = serve_replaced(root.path(), "data.txt", if_none_match(tag.as_ref()))
            .await
            .unwrap();
        assert_eq!(response.status(), 304);
        assert_eq!(response.headers()["etag"], tag.as_ref());
    }

    #[tokio::test]
    async fn it_responds_with_folder() {
        let path = PathBuf::from("tests/static");

        let response = respond_with_folder_impl(&path, &path, true).await.unwrap();

        assert_eq!(
            response.headers().get("Content-Type").unwrap(),
            "text/html; charset=utf-8"
        );
    }

    #[tokio::test]
    async fn it_responds_with_a_nested_directory_listing() {
        let env = HostEnv::new("tests/static").with_files_listing();

        let response = serve(&env, "/assets", Method::GET, no_headers())
            .await
            .unwrap()
            .unwrap();

        assert_eq!(
            response.headers().get("Content-Type").unwrap(),
            "text/html; charset=utf-8"
        );
    }

    #[tokio::test]
    async fn it_responds_with_403_as_shows_files_is_false() {
        let env = HostEnv::new("tests/static");

        let err = serve(&env, "/assets", Method::GET, no_headers())
            .await
            .unwrap()
            .unwrap_err();

        assert_eq!(err.status(), 403);
        assert_eq!(err.to_string(), super::ACCESS_DENIED_MESSAGE);
    }

    #[tokio::test]
    async fn it_responds_with_403_for_a_path_that_escaped_the_content_root() {
        // The resolver keeps a request target inside the content root on its own; a symlink
        // is what the check after it is for, and this is that check.
        let escaped =
            sanitize_path(Path::new("Cargo.toml"), Path::new("tests/static")).unwrap_err();

        assert_eq!(escaped.status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn it_responds_with_304_as_file_was_not_changed() {
        let env = HostEnv::new("tests/static");
        let now = SystemTime::now() - Duration::from_secs(10);

        let response = serve(&env, "/index.html", Method::GET, if_modified_since(now))
            .await
            .unwrap()
            .unwrap();

        assert_eq!(response.status(), 304);
    }

    #[tokio::test]
    async fn it_responds_with_304_as_file_has_same_etag() {
        let env = HostEnv::new("tests/static");
        let caching = caching_of(&env, "tests/static/index.html").await;

        let response = serve(
            &env,
            "/index.html",
            Method::GET,
            if_none_match(caching.etag()),
        )
        .await
        .unwrap()
        .unwrap();

        assert_eq!(response.status(), 304);
    }

    #[tokio::test]
    async fn it_declines_the_root_when_there_is_no_index_file() {
        // Nothing under the content root answers `/`, so routing has its turn - the
        // application's own `/` route, or its fallback, answers it.
        let env = HostEnv::new("tests").with_index_file("no-such-index.html");

        assert!(serve(&env, "/", Method::GET, no_headers()).await.is_none());
    }

    #[tokio::test]
    async fn it_declines_everything_when_the_content_root_is_missing() {
        let env = HostEnv::new("tests/no-such-directory");

        assert!(serve(&env, "/", Method::GET, no_headers()).await.is_none());
        assert!(
            serve(&env, "/app.css", Method::GET, no_headers())
                .await
                .is_none()
        );
    }

    /// The number of middlewares registered in the application pipeline. Nothing but the
    /// mounts registers one in these tests, so this counts them.
    fn registered(app: &mut App) -> usize {
        app.pipeline.middlewares_mut().pipeline.len()
    }

    /// A mount with nothing but files under it registers no route, so it checks its prefix
    /// the way a route would
    #[test]
    #[should_panic(expected = "the segment `docs%20v1` carries a percent-escape")]
    fn it_rejects_a_prefix_written_with_a_percent_escape() {
        let mut app = App::new();
        app.group("/docs%20v1", |g| {
            g.use_static_assets();
        });
    }

    #[test]
    fn it_registers_a_mount_under_a_prefix_spelled_as_its_text() {
        let mut app = App::new();
        app.group("/docs v1", |g| {
            g.use_static_assets();
        });

        assert_eq!(registered(&mut app), 1);
    }

    #[test]
    fn it_registers_a_mount_under_a_parameterized_prefix() {
        let mut app = App::new();
        app.group("/{tenant}", |g| {
            g.use_static_assets();
        });
        app.group("/{tenant}", |tenant| {
            tenant.group("/assets", |g| {
                g.use_static_assets();
            });
        });

        assert_eq!(registered(&mut app), 2);
    }

    /// A parameter is matched by its position, so two names for it are one prefix
    #[test]
    fn it_registers_one_mount_per_parameter_position() {
        let mut app = App::new();
        app.group("/{tenant}", |g| {
            g.use_static_assets();
        });
        app.group("/{org:string}", |g| {
            g.use_static_assets();
        });
        app.group("/t/{org}", |g| {
            g.use_static_assets();
        });

        assert_eq!(registered(&mut app), 2);
    }

    #[test]
    fn it_does_not_register_a_mount_under_a_catch_all_prefix() {
        let mut app = App::new();
        app.group("/files/{*rest}", |g| {
            g.use_static_assets();
        });

        assert_eq!(registered(&mut app), 0);
    }

    #[test]
    fn it_tells_mount_prefixes_apart_by_position() {
        assert_eq!(mount_key(""), "");
        assert_eq!(mount_key("/static"), "/static");
        assert_eq!(mount_key("/{tenant}"), "/{}");
        assert_eq!(mount_key("/t/{tenant:string}/assets"), "/t/{}/assets");
    }

    #[test]
    fn it_registers_one_mount_per_prefix() {
        let mut app = App::new();
        app.use_static_assets();
        app.use_static_assets();

        assert_eq!(registered(&mut app), 1);
    }

    #[test]
    fn it_registers_one_mount_per_prefix_asked_for_by_a_group() {
        let mut app = App::new();
        app.group("/static", |g| {
            g.use_static_assets();
            g.use_static_assets();
        });
        // A second group over the same prefix asks for the mount that is already there.
        app.group("/static", |g| {
            g.use_static_assets();
        });

        assert_eq!(registered(&mut app), 1);
    }

    #[test]
    fn it_registers_a_mount_for_every_prefix_that_has_none() {
        let mut app = App::new();
        app.use_static_assets();
        app.group("/static", |g| {
            g.use_static_assets();
            g.group("/inner", |inner| {
                inner.use_static_assets();
            });
        });

        assert_eq!(registered(&mut app), 3);
    }

    #[test]
    fn it_spells_a_mount_prefix_the_way_a_route_is_spelled() {
        for prefix in ["/static", "static", "/static/", "//static"] {
            assert_eq!(
                StaticMount::new(prefix).prefix.as_ref(),
                "/static",
                "{prefix}"
            );
        }

        // A group over the whole application answers everything, as the application-wide
        // mount does.
        for prefix in ["", "/"] {
            assert_eq!(StaticMount::new(prefix).prefix.as_ref(), "", "{prefix}");
        }
    }

    /// The route the fallback file answers under is not one the application wrote, so it is
    /// not listed as one of its routes
    #[test]
    #[cfg(debug_assertions)]
    fn it_leaves_the_fallback_file_out_of_the_route_listing() {
        let mut app = App::new().with_host_env(|env| {
            env.with_content_root("tests/static")
                .with_fallback_file("index.html")
        });

        app.map_get("/health", || async { "up" });
        app.use_static_files();
        app.group("/static", |g| {
            g.use_static_files();
        });

        let routes = app.pipeline.endpoints().collect();

        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0], (Method::GET, "/health"));
    }

    /// With no fallback file configured, a mount serves the files alone and maps no route
    #[test]
    fn it_maps_no_route_without_a_fallback_file() {
        let mut app = App::new().with_host_env(|env| env.with_content_root("tests/static"));
        app.use_static_files();

        for path in ["/", "/deep/link"] {
            assert!(
                !app.pipeline.endpoints_mut().contains(&Method::GET, path),
                "{path}"
            );
        }
    }

    /// A mount refused for its prefix is refused whole, so its fallback file is not served
    /// there either
    #[test]
    fn it_maps_no_fallback_file_under_a_refused_mount() {
        let mut app = App::new().with_host_env(|env| {
            env.with_content_root("tests/static")
                .with_fallback_file("index.html")
        });
        app.group("/files/{*rest}", |g| {
            g.use_static_files();
        });

        assert!(
            !app.pipeline
                .endpoints_mut()
                .contains(&Method::GET, "/files/a/b/deep/link")
        );
    }

    #[test]
    fn it_maps_the_fallback_file_under_a_parameterized_prefix() {
        let mut app = App::new().with_host_env(|env| {
            env.with_content_root("tests/static")
                .with_fallback_file("index.html")
        });
        app.group("/{tenant}", |g| {
            g.use_static_files();
        });

        for path in ["/acme", "/acme/deep/link"] {
            assert!(
                app.pipeline.endpoints_mut().contains(&Method::GET, path),
                "{path}"
            );
        }
    }

    #[tokio::test]
    async fn it_denies_a_directory_when_listing_is_off() {
        let env = HostEnv::new("tests/static");
        let target = resolve("/assets", "").unwrap();

        assert!(matches!(probe(&env, target).await, Some(Serving::Denied)));
    }
}
