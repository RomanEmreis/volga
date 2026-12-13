//! Utilities for Cache-Control header

use crate::{
    error::Error,
    headers::{CACHE_CONTROL, ETag, FromHeaders, Header, HeaderMap, HeaderName, HeaderValue},
};
use std::{fmt, time::SystemTime};

#[cfg(feature = "static-files")]
use std::fs::Metadata;

#[cfg(feature = "middleware")]
use {
    crate::{
        App, HttpResponse, HttpResult,
        routing::{Route, RouteGroup},
    },
    std::future::Future,
};

#[cfg(feature = "static-files")]
const DEFAULT_MAX_AGE: u32 = 60 * 60 * 24; // 24 hours

/// "no-store" directive
pub const NO_STORE: &str = "no-store";
/// "no-cache" directive
pub const NO_CACHE: &str = "no-cache";
/// "max-age" directive
pub const MAX_AGE: &str = "max-age";
/// "s-maxage" directive
pub const S_MAX_AGE: &str = "s-maxage";
/// "must-revalidate" directive
pub const MUST_REVALIDATE: &str = "must-revalidate";
/// "proxy-revalidate" directive
pub const PROXY_REVALIDATE: &str = "proxy-revalidate";
/// "public" directive
pub const PUBLIC: &str = "public";
/// "private" directive
pub const PRIVATE: &str = "private";
/// "immutable" directive
pub const IMMUTABLE: &str = "immutable";
/// "stale-if-error" directive
pub const STALE_IF_ERROR: &str = "stale-if-error";
/// "stale-while-revalidate" directive
pub const STALE_WHILE_REVALIDATE: &str = "stale-while-revalidate";

/// Represents the HTTP [`Cache-Control`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Cache-Control)
/// header, whose directives control caching in browsers and shared caches (e.g. proxies, CDNs).
///
/// The `with_*` methods keep the policy consistent: enabling a directive turns off the ones
/// that contradict it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CacheControl {
    /// The `no-cache` response directive indicates that the response can be stored in caches,
    /// but the response must be validated with the origin server before each reuse,
    /// even when the cache is disconnected from the origin server.
    no_cache: bool,

    /// The `no-store` response directive indicates that any caches of any kind (private or shared)
    /// should not store this response.
    no_store: bool,

    /// The `max-age` response directive indicates that the response
    /// remains fresh until `N` seconds after the response is generated.
    max_age: Option<u32>,

    /// The `s-maxage` response directive indicates how long the response remains fresh
    /// in a shared cache. The `s-maxage` directive is ignored by private caches, and overrides
    /// the value specified by the `max-age` directive or
    /// the [`Expires`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Expires) header
    /// for shared caches, if they are present.
    s_max_age: Option<u32>,

    /// The `must-revalidate` response directive indicates that the response can be stored in caches
    /// and can be reused while fresh. If the response becomes stale, it must be validated
    /// with the origin server before reuse.
    ///
    /// Typically, must-revalidate is used with `max-age`.
    must_revalidate: bool,

    /// The `proxy-revalidate` response directive is the equivalent of `must-revalidate`,
    /// but specifically for shared caches only.
    proxy_revalidate: bool,

    /// The stale-while-revalidate response directive indicates that the cache could reuse
    /// a stale response while it revalidates it to a cache.
    stale_while_revalidate: Option<u32>,

    /// The stale-if-error response directive indicates that the cache can reuse a stale response
    /// when an upstream server generates an error or when the error is generated locally.
    ///
    /// Here, an error is considered any response with a status code of 500, 502, 503, or 504.
    stale_if_error: Option<u32>,

    /// The `public` response directive indicates that the response can be stored in a shared cache.
    /// Responses for requests with
    /// [`Authorization`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Authorization) header
    /// fields must not be stored in a shared cache; however, the `public` directive will cause such
    /// responses to be stored in a shared cache.
    public: bool,

    /// The `private` response directive indicates that the response can be stored only
    /// in a private cache (e.g. local caches in browsers).
    private: bool,

    /// The `immutable` response directive indicates that the response will not be updated
    /// while it's fresh.
    immutable: bool,
}

impl Default for CacheControl {
    #[inline]
    fn default() -> Self {
        Self::EMPTY
    }
}

impl FromHeaders for CacheControl {
    const NAME: HeaderName = CACHE_CONTROL;

    #[inline]
    fn from_headers(headers: &HeaderMap) -> Option<&HeaderValue> {
        headers.get(Self::NAME)
    }
}

impl fmt::Display for CacheControl {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut directives = Vec::new();

        if self.no_cache {
            directives.push(NO_CACHE.to_string());
        }
        if self.no_store {
            directives.push(NO_STORE.to_string());
        }
        if let Some(max_age) = self.max_age {
            directives.push(format!("{MAX_AGE}={max_age}"));
        }
        if let Some(s_max_age) = self.s_max_age {
            directives.push(format!("{S_MAX_AGE}={s_max_age}"));
        }
        if self.must_revalidate {
            directives.push(MUST_REVALIDATE.to_string());
        }
        if self.proxy_revalidate {
            directives.push(PROXY_REVALIDATE.to_string());
        }
        if self.public {
            directives.push(PUBLIC.to_string());
        }
        if self.private {
            directives.push(PRIVATE.to_string());
        }
        if self.immutable {
            directives.push(IMMUTABLE.to_string());
        }
        if let Some(stale_while_revalidate) = self.stale_while_revalidate {
            directives.push(format!("{STALE_WHILE_REVALIDATE}={stale_while_revalidate}"));
        }
        if let Some(stale_if_error) = self.stale_if_error {
            directives.push(format!("{STALE_IF_ERROR}={stale_if_error}"));
        }

        f.write_str(directives.join(", ").as_str())
    }
}

impl From<CacheControl> for String {
    #[inline]
    fn from(cc: CacheControl) -> Self {
        cc.to_string()
    }
}

impl TryFrom<CacheControl> for HeaderValue {
    type Error = Error;

    #[inline]
    fn try_from(value: CacheControl) -> Result<Self, Self::Error> {
        HeaderValue::from_str(value.to_string().as_str()).map_err(Into::into)
    }
}

impl TryFrom<CacheControl> for Header<CacheControl> {
    type Error = Error;

    #[inline]
    fn try_from(value: CacheControl) -> Result<Self, Self::Error> {
        Ok(Self::new(value.try_into()?))
    }
}

impl CacheControl {
    /// Creates a new instance of [`Header<T>`] from a `static str`
    #[inline(always)]
    pub const fn from_static(value: &'static str) -> Header<Self> {
        Header::<Self>::from_static(value)
    }

    /// Creates a typed header from bytes, validating them.
    #[inline]
    pub fn from_bytes(bytes: &[u8]) -> Result<Header<Self>, Error> {
        Header::<Self>::from_bytes(bytes)
    }

    /// Wraps an owned `HeaderValue`, which is valid by construction.
    #[inline]
    pub fn new(value: HeaderValue) -> Header<Self> {
        Header::<Self>::new(value)
    }

    /// Wraps a clone of a borrowed `HeaderValue`, which is valid by construction.
    #[inline]
    pub fn from_ref(value: &HeaderValue) -> Header<Self> {
        Header::<Self>::from_ref(value)
    }

    /// Enables `no-cache`: forces caches to validate with origin server before reuse.
    /// Disables `immutable`, since they contradict each other.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_no_cache();
    /// assert_eq!(cache_control.to_string(), "no-cache");
    /// ```
    pub fn with_no_cache(mut self) -> Self {
        self.no_cache = true;
        self.immutable = false;
        self
    }

    /// Enables `no-store`: disables any form of caching.
    /// Clears `max-age` and `s-maxage`, which would otherwise allow caching.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_max_age(60).with_no_store();
    /// assert_eq!(cache_control.to_string(), "no-store");
    /// ```
    pub fn with_no_store(mut self) -> Self {
        self.no_store = true;
        self.max_age = None;
        self.s_max_age = None;
        self.stale_if_error = None;
        self.stale_while_revalidate = None;
        self
    }

    /// Sets `max-age`: how long the response is fresh in seconds.
    /// Disables `no-store` to allow caching.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_public().with_max_age(3600);
    /// assert_eq!(cache_control.to_string(), "max-age=3600, public");
    /// ```
    pub fn with_max_age(mut self, max_age: u32) -> Self {
        self.max_age = Some(max_age);
        self.no_store = false;
        self
    }

    /// Sets `s-maxage`: max age for shared (e.g., proxy) caches.
    /// Disables `no-store`.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_max_age(60).with_s_max_age(600);
    /// assert_eq!(cache_control.to_string(), "max-age=60, s-maxage=600");
    /// ```
    pub fn with_s_max_age(mut self, s_max_age: u32) -> Self {
        self.s_max_age = Some(s_max_age);
        self.no_store = false;
        self
    }

    /// Enables `must-revalidate`: once stale, the cache must validate.
    /// Disables `immutable`, which implies no validation.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_max_age(60).with_must_revalidate();
    /// assert_eq!(cache_control.to_string(), "max-age=60, must-revalidate");
    /// ```
    pub fn with_must_revalidate(mut self) -> Self {
        self.must_revalidate = true;
        self.immutable = false;
        self
    }

    /// Enables `proxy-revalidate`: like `must-revalidate` but for shared caches.
    /// Disables `immutable`.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_max_age(60).with_proxy_revalidate();
    /// assert_eq!(cache_control.to_string(), "max-age=60, proxy-revalidate");
    /// ```
    pub fn with_proxy_revalidate(mut self) -> Self {
        self.proxy_revalidate = true;
        self.immutable = false;
        self
    }

    /// Enables `public`: allows shared caches to store response.
    /// Disables `private`, which restricts to client-only.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_private().with_public();
    /// assert_eq!(cache_control.to_string(), "public");
    /// ```
    pub fn with_public(mut self) -> Self {
        self.public = true;
        self.private = false;
        self
    }

    /// Enables `private`: only client (browser) may cache the response.
    /// Disables `public`.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_private().with_max_age(60);
    /// assert_eq!(cache_control.to_string(), "max-age=60, private");
    /// ```
    pub fn with_private(mut self) -> Self {
        self.private = true;
        self.public = false;
        self
    }

    /// Enables `immutable`: response is guaranteed not to change.
    /// Disables `no-cache`, `must-revalidate`, `proxy-revalidate`.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_max_age(31536000).with_immutable();
    /// assert_eq!(cache_control.to_string(), "max-age=31536000, immutable");
    /// ```
    pub fn with_immutable(mut self) -> Self {
        self.immutable = true;
        self.no_cache = false;
        self.proxy_revalidate = false;
        self.must_revalidate = false;
        self
    }

    /// Sets `stale-while-revalidate`: indicates that the cache could reuse a stale response
    /// while it revalidates it to a cache.
    /// Disables `no-store` to allow caching.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_max_age(60).with_stale_while_revalidate(30);
    /// assert_eq!(cache_control.to_string(), "max-age=60, stale-while-revalidate=30");
    /// ```
    pub fn with_stale_while_revalidate(mut self, age: u32) -> Self {
        self.stale_while_revalidate = Some(age);
        self.no_store = false;
        self
    }

    /// Sets `stale-if-error`: indicates that the cache can reuse a stale response
    /// when an upstream server generates an error or when the error is generated locally.
    /// Disables `no-store` to allow caching.
    ///
    /// Here, an error is considered any response with a status code of 500, 502, 503, or 504.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cache_control = CacheControl::default().with_max_age(60).with_stale_if_error(86400);
    /// assert_eq!(cache_control.to_string(), "max-age=60, stale-if-error=86400");
    /// ```
    pub fn with_stale_if_error(mut self, age: u32) -> Self {
        self.stale_if_error = Some(age);
        self.no_store = false;
        self
    }
}

impl CacheControl {
    /// A [`CacheControl`] with no directives set - the `const` equivalent of
    /// [`CacheControl::default`], and the value every preset below is built from.
    pub const EMPTY: Self = Self {
        no_cache: false,
        no_store: false,
        max_age: None,
        s_max_age: None,
        must_revalidate: false,
        proxy_revalidate: false,
        stale_while_revalidate: None,
        stale_if_error: None,
        public: false,
        private: false,
        immutable: false,
    };

    /// The default policy of a static file addressed by a content-hashed name:
    /// `max-age=86400, public, immutable`.
    ///
    /// Such a file never changes under the same URL, so it does not need to be revalidated.
    ///
    /// This is a policy rather than a ready header - see [`CacheControl::public`] and its
    /// siblings for those - so it can be narrowed before it is used, which is what
    /// [`HostEnv::with_asset_cache_control`] does with it.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cc = CacheControl::ASSET.with_max_age(60 * 60);
    ///
    /// assert_eq!(cc.to_string(), "max-age=3600, public, immutable");
    /// ```
    ///
    /// [`HostEnv::with_asset_cache_control`]: crate::app::HostEnv::with_asset_cache_control
    #[cfg(feature = "static-files")]
    pub const ASSET: Self = Self {
        max_age: Some(DEFAULT_MAX_AGE),
        public: true,
        immutable: true,
        ..Self::EMPTY
    };

    /// The default policy of a static file addressed by a stable name - the index file
    /// and the fallback file: `no-cache`.
    ///
    /// The response still carries an `ETag` and a `Last-Modified`, so an unchanged file
    /// costs a `304` and no body, while a deploy is picked up on the next request instead
    /// of after the `max-age` of the previous one.
    ///
    /// This is a policy rather than a ready header - see [`CacheControl::no_cache`] and its
    /// siblings for those - so it can be narrowed before it is used, which is what
    /// [`HostEnv::with_shell_cache_control`] does with it.
    ///
    /// # Example
    /// ```
    /// use volga::headers::CacheControl;
    ///
    /// let cc = CacheControl::SHELL.with_no_store();
    ///
    /// assert_eq!(cc.to_string(), "no-cache, no-store");
    /// ```
    ///
    /// [`HostEnv::with_shell_cache_control`]: crate::app::HostEnv::with_shell_cache_control
    #[cfg(feature = "static-files")]
    pub const SHELL: Self = Self {
        no_cache: true,
        ..Self::EMPTY
    };
}

/// Represents a response caching data that is a composition of:
/// [`ETag`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/ETag),
/// [`Last-Modified`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Last-Modified) and
/// [`Cache-Control`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Cache-Control)
#[derive(Debug)]
pub struct ResponseCaching {
    /// Represents
    /// [`ETag`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/ETag)
    pub(crate) etag: ETag,

    /// Represents
    /// [`Last-Modified`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Last-Modified)
    pub(crate) last_modified: SystemTime,

    /// Represents
    /// [`Cache-Control`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Cache-Control)
    pub(crate) cache_control: CacheControl,
}

#[cfg(feature = "static-files")]
impl TryFrom<&Metadata> for ResponseCaching {
    type Error = Error;

    #[inline]
    fn try_from(meta: &Metadata) -> Result<Self, Self::Error> {
        let last_modified = meta.modified()?;
        let etag: ETag = meta.try_into()?;

        let this = Self {
            cache_control: CacheControl::ASSET,
            etag,
            last_modified,
        };
        Ok(this)
    }
}

impl ResponseCaching {
    /// Assembles a policy from parts that were derived separately.
    ///
    /// [`TryFrom<&Metadata>`] derives all three from the one `stat`, which is every part of
    /// this that the metadata can answer. An `ETag` taken from the file's bytes cannot be,
    /// so the static file server derives that one itself and puts the policy together here
    /// rather than building a metadata tag it would only throw away.
    #[cfg(feature = "static-files")]
    #[inline]
    pub(crate) fn from_parts(
        etag: ETag,
        last_modified: SystemTime,
        cache_control: CacheControl,
    ) -> Self {
        Self {
            etag,
            last_modified,
            cache_control,
        }
    }

    /// Replaces the
    /// [`Cache-Control`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Cache-Control)
    /// policy, leaving the `ETag` and the `Last-Modified` as they are.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{error::Error, headers::{CacheControl, ResponseCaching}};
    ///
    /// # #[cfg(feature = "static-files")]
    /// # fn run() -> Result<(), Error> {
    /// let metadata = std::fs::metadata("static/index.html")?;
    /// let caching = ResponseCaching::try_from(&metadata)?
    ///     .with_cache_control(CacheControl::default().with_no_cache());
    /// # Ok(())
    /// # }
    /// ```
    #[must_use]
    pub fn with_cache_control(mut self, cache_control: CacheControl) -> Self {
        self.cache_control = cache_control;
        self
    }

    /// Returns a [`ETag`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/ETag) value as `&str`
    #[inline]
    pub fn etag(&self) -> &str {
        self.etag.as_ref()
    }

    /// Returns [`Last-Modified`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Last-Modified)
    /// as [`String`]
    #[inline]
    pub fn last_modified(&self) -> String {
        httpdate::fmt_http_date(self.last_modified)
    }

    /// Returns [`Cache-Control`](https://developer.mozilla.org/en-US/docs/Web/HTTP/Headers/Cache-Control)
    /// as [`String`]
    #[inline]
    pub fn cache_control(&self) -> String {
        self.cache_control.into()
    }
}

#[cfg(feature = "middleware")]
impl App {
    /// Configures a `cache-control` header that will be added for all responses from this server
    /// if they are not explicitly configured for the route or route group.
    ///
    // The static file server sets the header itself, so this default never reaches it. The note
    // is attached only when that server is compiled in - without the `static-files` feature it
    // describes nothing, and the items it links to do not exist.
    #[cfg_attr(
        feature = "static-files",
        doc = r"> ***Note:*** the static file server always sets the header itself, so this default
> does not reach it. Configure it through [`HostEnv::with_asset_cache_control`] and
> [`HostEnv::with_shell_cache_control`] instead.

[`HostEnv::with_asset_cache_control`]: crate::app::HostEnv::with_asset_cache_control
[`HostEnv::with_shell_cache_control`]: crate::app::HostEnv::with_shell_cache_control
"
    )]
    /// # Example
    /// ```no_run
    /// use volga::{App, headers::CacheControl};
    ///
    ///# #[tokio::main]
    ///# async fn main() -> std::io::Result<()> {
    /// let mut app = App::new()
    ///     .with_cache_control(|cache_control| cache_control
    ///         .with_max_age(60)
    ///         .with_immutable()
    ///         .with_public());
    ///
    /// app.map_get("/hello", || async move { "Hello, World!" });
    ///
    ///# app.run().await
    ///# }
    /// ```
    pub fn with_cache_control<F>(self, config: F) -> Self
    where
        F: FnOnce(CacheControl) -> CacheControl,
    {
        self.set_cache_control(config(CacheControl::default()))
    }

    /// Configures a `cache-control` header that will be added for all responses from this server
    /// if they are not explicitly configured for the route or route group.
    ///
    /// The value form of [`with_cache_control`](App::with_cache_control), for a policy built
    /// elsewhere.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, headers::CacheControl};
    ///
    /// let app = App::new()
    ///     .set_cache_control(CacheControl::default().with_no_cache());
    /// ```
    pub fn set_cache_control(mut self, cache_control: CacheControl) -> Self {
        self.cache_control = Some(cache_control);
        self
    }
}

#[cfg(feature = "middleware")]
impl<'a> Route<'a> {
    /// Adds middleware that includes a configured `cache-control` header for all responses from this route.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, headers::CacheControl};
    ///
    ///# #[tokio::main]
    ///# async fn main() -> std::io::Result<()> {
    /// let mut app = App::new();
    ///
    /// app.map_get("/hello", || async move { "Hello, World!" })
    ///     .with_cache_control(|cache_control| cache_control
    ///         .with_max_age(60)
    ///         .with_immutable()
    ///         .with_public());
    ///
    ///# app.run().await
    ///# }
    /// ```
    pub fn with_cache_control<F>(self, config: F) -> Self
    where
        F: FnOnce(CacheControl) -> CacheControl,
    {
        let hv: HeaderValue = config(CacheControl::default())
            .try_into()
            .expect("valid cache-control header");

        self.map_ok(move |resp: HttpResponse| {
            make_cache_control_fn(resp, hv.clone(), HeaderInsertMode::Override)
        })
    }

    /// Adds middleware that includes a configured `cache-control` header for all responses from this route.
    #[deprecated(since = "0.14.1", note = "renamed to `with_cache_control`")]
    pub fn cache_control<F>(self, config: F) -> Self
    where
        F: Fn(CacheControl) -> CacheControl,
    {
        self.with_cache_control(config)
    }
}

#[cfg(feature = "middleware")]
impl<'a> RouteGroup<'a> {
    /// Adds middleware that includes a configured `cache-control` header for all responses from this group of routes.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, headers::CacheControl};
    ///
    ///# #[tokio::main]
    ///# async fn main() -> std::io::Result<()> {
    /// let mut app = App::new();
    ///
    /// app.group("/greeting", |api| {
    ///     api.with_cache_control(|cache_control| cache_control
    ///         .with_max_age(60)
    ///         .with_immutable()
    ///         .with_public());
    ///
    ///     api.map_get("/hello", || async move { "Hello, World!" });
    /// });
    ///# app.run().await
    ///# }
    /// ```
    pub fn with_cache_control<F>(&mut self, config: F) -> &mut Self
    where
        F: FnOnce(CacheControl) -> CacheControl,
    {
        let hv: HeaderValue = config(CacheControl::default())
            .try_into()
            .expect("valid cache-control header");

        self.map_ok(move |resp: HttpResponse| {
            make_cache_control_fn(resp, hv.clone(), HeaderInsertMode::IfAbsent)
        })
    }

    /// Adds middleware that includes a configured `cache-control` header for all responses from this group of routes.
    #[deprecated(since = "0.14.1", note = "renamed to `with_cache_control`")]
    pub fn cache_control<F>(&mut self, config: F) -> &mut Self
    where
        F: Fn(CacheControl) -> CacheControl,
    {
        self.with_cache_control(config)
    }
}

#[cfg(feature = "middleware")]
#[derive(Copy, Clone)]
enum HeaderInsertMode {
    Override,
    IfAbsent,
}

#[cfg(feature = "middleware")]
#[inline]
fn make_cache_control_fn(
    mut resp: HttpResponse,
    hv: HeaderValue,
    mode: HeaderInsertMode,
) -> impl Future<Output = HttpResult> {
    match mode {
        HeaderInsertMode::Override => {
            resp.headers_mut().insert(CACHE_CONTROL, hv);
        }
        HeaderInsertMode::IfAbsent => {
            if !resp.headers().contains_key(CACHE_CONTROL) {
                resp.headers_mut().insert(CACHE_CONTROL, hv);
            }
        }
    }

    futures_util::future::ready(Ok(resp))
}

#[cfg(test)]
mod tests {
    use crate::headers::{CacheControl, ETag, Header, ResponseCaching};
    use std::time::SystemTime;

    #[test]
    fn it_creates_cache_control_string() {
        let cache_control = CacheControl {
            max_age: 60.into(),
            public: true,
            must_revalidate: false,
            proxy_revalidate: true,
            no_store: true,
            no_cache: false,
            s_max_age: 60.into(),
            ..Default::default()
        };

        assert_eq!(
            "no-store, max-age=60, s-maxage=60, proxy-revalidate, public",
            cache_control.to_string()
        );
    }

    #[test]
    fn if_returns_etag() {
        let caching = ResponseCaching {
            etag: ETag::strong("123"),
            last_modified: SystemTime::now(),
            cache_control: Default::default(),
        };

        assert_eq!(caching.etag(), "\"123\"");
    }

    #[test]
    fn if_returns_last_modified_string() {
        let now = SystemTime::now();
        let caching = ResponseCaching {
            etag: ETag::strong("123"),
            last_modified: now,
            cache_control: Default::default(),
        };

        assert_eq!(caching.last_modified(), httpdate::fmt_http_date(now));
    }

    #[test]
    fn if_returns_cache_control_string() {
        let cache_control = CacheControl {
            max_age: 60.into(),
            private: true,
            immutable: true,
            ..Default::default()
        };

        let caching = ResponseCaching {
            etag: ETag::strong("123"),
            last_modified: SystemTime::now(),
            cache_control,
        };

        assert_eq!(caching.cache_control(), "max-age=60, private, immutable");
    }

    #[test]
    fn it_tests_no_store_clears_ages() {
        let cc = CacheControl::default()
            .with_max_age(300)
            .with_s_max_age(120)
            .with_no_store();

        assert!(cc.no_store);
        assert_eq!(cc.max_age, None);
        assert_eq!(cc.s_max_age, None);
        assert_eq!(cc.stale_if_error, None);
        assert_eq!(cc.stale_while_revalidate, None);
    }

    #[test]
    fn it_tests_public_private_conflict() {
        let cc = CacheControl::default().with_private().with_public();
        assert!(cc.public);
        assert!(!cc.private);
    }

    #[test]
    fn it_tests_immutable_conflicts() {
        let cc = CacheControl::default()
            .with_must_revalidate()
            .with_proxy_revalidate()
            .with_no_cache()
            .with_immutable();

        assert!(cc.immutable);
        assert!(!cc.no_cache);
        assert!(!cc.must_revalidate);
        assert!(!cc.proxy_revalidate);
    }

    #[test]
    fn it_tests_max_age_disables_no_store() {
        let cc = CacheControl::default().with_no_store().with_max_age(600);
        assert!(!cc.no_store);
        assert_eq!(cc.max_age, Some(600));
    }

    #[test]
    fn it_tests_combination() {
        let cc = CacheControl::default()
            .with_public()
            .with_max_age(3600)
            .with_immutable();

        assert!(cc.public);
        assert_eq!(cc.max_age, Some(3600));
        assert!(cc.immutable);
    }

    #[test]
    fn it_tests_stale_while_revalidate() {
        let cc = CacheControl::default().with_stale_while_revalidate(600);
        assert_eq!(cc.stale_while_revalidate, Some(600));
    }

    #[test]
    fn it_tests_stale_if_error() {
        let cc = CacheControl::default().with_stale_if_error(600);
        assert_eq!(cc.stale_if_error, Some(600));
    }

    #[test]
    fn it_defaults_to_the_empty_policy() {
        assert_eq!(CacheControl::default(), CacheControl::EMPTY);
        assert_eq!(CacheControl::EMPTY.to_string(), "");
    }

    #[cfg(feature = "static-files")]
    #[test]
    fn it_declares_the_default_asset_policy() {
        assert_eq!(
            CacheControl::ASSET.to_string(),
            "max-age=86400, public, immutable"
        );
    }

    #[cfg(feature = "static-files")]
    #[test]
    fn it_declares_the_default_shell_policy() {
        // The rendered form is the contract: `immutable` must not appear, or the shell
        // would not be revalidated on a reload.
        assert_eq!(CacheControl::SHELL.to_string(), "no-cache");
    }

    #[test]
    fn it_replaces_the_cache_control_of_response_caching() {
        let now = SystemTime::now();
        let caching = ResponseCaching {
            etag: ETag::strong("123"),
            last_modified: now,
            cache_control: CacheControl::default().with_max_age(60),
        }
        .with_cache_control(CacheControl::default().with_no_cache());

        assert_eq!(caching.cache_control(), "no-cache");
        assert_eq!(caching.etag(), "\"123\"");
        assert_eq!(caching.last_modified(), httpdate::fmt_http_date(now));
    }

    #[test]
    fn it_converts_cache_control_to_header() {
        let cc = CacheControl::default()
            .with_no_cache()
            .with_must_revalidate()
            .with_max_age(0);

        let header = Header::<CacheControl>::try_from(cc).unwrap();

        assert_eq!(header.name(), "cache-control");
        assert_eq!(
            header.value().to_str().unwrap(),
            "no-cache, max-age=0, must-revalidate"
        )
    }
}
