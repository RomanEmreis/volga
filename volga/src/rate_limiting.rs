//! Tools and utilities for Rate Limiting

use crate::{
    App, ClientIp, HttpRequest, HttpResult,
    error::{Error, IntoError},
    headers::{FORWARDED, HeaderMap, HeaderName, X_FORWARDED_FOR},
    http::StatusCode,
    middleware::{HttpContext, Middleware, NextFn},
    routing::{Route, RouteGroup},
};
use siphasher::{sip::SipHasher13, sip128};
use smallvec::SmallVec;
use std::fmt::{self, Debug};
use std::{
    hash::{BuildHasher, RandomState},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::LazyLock,
};

pub use by::RateLimitKeySource;
pub use fixed_window::FixedWindow;
pub use gcra::Gcra;
pub use key::{PolicyName, RateLimitBinding, RateLimitKey, RateLimitKeyExt};
pub use sliding_window::SlidingWindow;
pub use token_bucket::TokenBucket;
pub use trusted_proxy::TrustedProxy;

pub(crate) use trusted_proxy::{ForwardedHeader, TrustedProxies};

pub use volga_rate_limiter::{
    FixedWindowParams, FixedWindowRateLimiter, FixedWindowStore, GcraParams, GcraRateLimiter,
    GcraStore, RateLimiter, SlidingWindowParams, SlidingWindowRateLimiter, SlidingWindowStore,
    TokenBucketParams, TokenBucketRateLimiter, TokenBucketStore,
};

pub mod by;
mod fixed_window;
mod gcra;
mod key;
mod sliding_window;
mod token_bucket;
mod trusted_proxy;

const MAX_FORWARDED_IPS: usize = 16;
const MAX_FORWARDED_HEADER_LEN: usize = 2 * 1024;
const DEFAULT_POLICIES_COUNT: usize = 4;
const MIN_SECRET_LEN: usize = 16;
const RATE_LIMIT_ERROR_MSG: &str = "Rate limit exceeded. Try again later.";

/// A tuple representing a named policy entry: `(policy_name, limiter)`.
///
/// Used internally in `GlobalRateLimiter` to store named rate-limiting policies.
type PolicyEntry<T> = (String, T);

/// Represents the global rate limiting configuration for the application.
///
/// This structure holds both **fixed window** and **sliding window** limiters,
/// each of which can have a **default** limiter (applied when no policy name is specified)
/// and **named policies** (applied when a specific policy name is used).
///
/// Typically, this structure is managed internally by the `App` and should not be
/// accessed directly from middleware; instead, helper methods provide access to
/// the appropriate limiter by policy name.
#[derive(Debug, Default)]
pub(crate) struct GlobalRateLimiter {
    /// Default fixed window rate limiter (used when no policy name is specified)
    default_fixed_window: Option<FixedWindowRateLimiter>,
    /// Named fixed window rate limiters
    named_fixed_window: SmallVec<[PolicyEntry<FixedWindowRateLimiter>; DEFAULT_POLICIES_COUNT]>,

    /// Default sliding window rate limiter (used when no policy name is specified)
    default_sliding_window: Option<SlidingWindowRateLimiter>,
    /// Named sliding window rate limiters
    named_sliding_window: SmallVec<[PolicyEntry<SlidingWindowRateLimiter>; DEFAULT_POLICIES_COUNT]>,

    /// Default token bucket rate limiter (used when no policy name is specified)
    default_token_bucket: Option<TokenBucketRateLimiter>,
    /// Named token bucket rate limiters
    named_token_bucket: SmallVec<[PolicyEntry<TokenBucketRateLimiter>; DEFAULT_POLICIES_COUNT]>,

    /// Default GCRA rate limiter (used when no policy name is specified)
    default_gcra: Option<GcraRateLimiter>,
    /// Named GCRA rate limiters
    named_gcra: SmallVec<[PolicyEntry<GcraRateLimiter>; DEFAULT_POLICIES_COUNT]>,

    /// Hashes partition keys, `None` when no secret is set
    key_hasher: Option<KeyHasher>,
}

/// Hashes partition keys with the secret of [`App::with_rate_limit_secret`]
struct KeyHasher(SipHasher13);

impl KeyHasher {
    /// Creates a hasher whose 16-byte key is derived from a secret of any length
    fn new(secret: &[u8]) -> Self {
        let key = sip128::SipHasher13::new().hash(secret).as_bytes();
        Self(SipHasher13::new_with_key(&key))
    }
}

impl Debug for KeyHasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyHasher(..)")
    }
}

impl GlobalRateLimiter {
    /// Adds a fixed window rate limiting policy to the global configuration.
    ///
    /// - If the policy has a `name`, it will be stored in `named_fixed_window`.
    /// - If the policy has no `name`, it will become the `default_fixed_window`.
    #[inline]
    fn add_fixed_window(&mut self, policy: FixedWindow) {
        let limiter = policy.build();
        let name = policy.name;
        match name {
            None => self.default_fixed_window = Some(limiter),
            Some(name) => self.named_fixed_window.push((name, limiter)),
        }
    }

    /// Adds a sliding window rate limiting policy to the global configuration.
    ///
    /// - If the policy has a `name`, it will be stored in `named_sliding_window`.
    /// - If the policy has no `name`, it will become the `default_sliding_window`.
    #[inline]
    fn add_sliding_window(&mut self, policy: SlidingWindow) {
        let limiter = policy.build();
        let name = policy.name;
        match name {
            None => self.default_sliding_window = Some(limiter),
            Some(name) => self.named_sliding_window.push((name, limiter)),
        }
    }

    /// Adds a token bucket rate limiting policy to the global configuration.
    ///
    /// - If the policy has a `name`, it will be stored in `named_token_bucket`.
    /// - If the policy has no `name`, it will become the `default_token_bucket`.
    #[inline]
    fn add_token_bucket(&mut self, policy: TokenBucket) {
        let limiter = policy.build();
        let name = policy.name;
        match name {
            None => self.default_token_bucket = Some(limiter),
            Some(name) => self.named_token_bucket.push((name, limiter)),
        }
    }

    /// Adds GCRA rate limiting policy to the global configuration.
    ///
    /// - If the policy has a `name`, it will be stored in `default_gcra`.
    /// - If the policy has no `name`, it will become the `named_gcra`.
    #[inline]
    fn add_gcra(&mut self, policy: Gcra) {
        let limiter = policy.build();
        let name = policy.name;
        match name {
            None => self.default_gcra = Some(limiter),
            Some(name) => self.named_gcra.push((name, limiter)),
        }
    }

    /// Returns a reference to a fixed window rate limiter by policy name.
    ///
    /// - `policy_name = None` -> returns the default fixed window limiter.
    /// - `policy_name = Some(name)` -> returns the named fixed window limiter if it exists.
    #[inline]
    pub(crate) fn fixed_window(
        &self,
        policy_name: Option<&str>,
    ) -> Option<&FixedWindowRateLimiter> {
        match policy_name {
            None => self.default_fixed_window.as_ref(),
            Some(name) => self
                .named_fixed_window
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v),
        }
    }

    /// Returns a reference to a sliding window rate limiter by policy name.
    ///
    /// - `policy_name = None` -> returns the default sliding window limiter.
    /// - `policy_name = Some(name)` -> returns the named sliding window limiter if it exists.
    #[inline]
    pub(crate) fn sliding_window(
        &self,
        policy_name: Option<&str>,
    ) -> Option<&SlidingWindowRateLimiter> {
        match policy_name {
            None => self.default_sliding_window.as_ref(),
            Some(name) => self
                .named_sliding_window
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v),
        }
    }

    /// Returns a reference to a token bucket rate limiter by policy name.
    ///
    /// - `policy_name = None` -> returns the default token bucket limiter.
    /// - `policy_name = Some(name)` -> returns the named token bucket limiter if it exists.
    #[inline]
    pub(crate) fn token_bucket(
        &self,
        policy_name: Option<&str>,
    ) -> Option<&TokenBucketRateLimiter> {
        match policy_name {
            None => self.default_token_bucket.as_ref(),
            Some(name) => self
                .named_token_bucket
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v),
        }
    }

    /// Returns a reference to GCRA rate limiter by policy name.
    ///
    /// - `policy_name = None` -> returns the default GCRA limiter.
    /// - `policy_name = Some(name)` -> returns the named GCRA limiter if it exists.
    #[inline]
    pub(crate) fn gcra(&self, policy_name: Option<&str>) -> Option<&GcraRateLimiter> {
        match policy_name {
            None => self.default_gcra.as_ref(),
            Some(name) => self
                .named_gcra
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v),
        }
    }
}

impl App {
    /// Registers a fixed-window rate limiting policy.
    ///
    /// This method defines **how** rate limiting should work (limits, window size,
    /// eviction behavior), but does **not** enable rate limiting by itself.
    /// To actually apply the policy to incoming requests, it must be referenced
    /// from rate-limiting middleware (see [`App::use_fixed_window`] or [`Route::fixed_window`]).
    ///
    /// ## Named vs. default policy
    ///
    /// - If the policy has a name (`FixedWindow::with_name`), it is registered
    ///   as a **named policy** and can be referenced explicitly by name.
    /// - If no name is provided, the policy becomes the **default fixed-window
    ///   policy**, used when no policy name is specified in middleware.
    ///
    /// Registering a policy with the same name multiple times will override
    /// the previously registered policy.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::{
    ///     App,
    ///     rate_limiting::{by, FixedWindow, RateLimitKeyExt},
    /// };
    ///
    /// # fn main() {
    /// // Define a fixed window rate-limiting policy
    /// let fixed_window = FixedWindow::new(100, Duration::from_secs(30))
    ///     .with_name("burst");
    ///
    /// // Register the policy in the application
    /// let mut app = App::new()
    ///     .with_fixed_window(fixed_window);
    ///
    /// // Enable fixed-window rate limiting using the "burst" policy,
    /// // partitioned by the client IP address
    /// app.use_fixed_window(by::ip().using("burst"));
    ///
    /// # app.run_blocking();
    /// # }
    /// ```
    ///
    /// ## See also
    ///
    /// - [`FixedWindow`] - fixed window policy definition
    /// - [`App::use_fixed_window`] - enabling fixed-window rate limiting middleware
    /// - [`Route::fixed_window`] - enabling fixed-window rate limiting middleware for a particular route
    /// - [`RouteGroup::fixed_window`] - enabling fixed-window rate limiting middleware for a route group
    pub fn with_fixed_window(mut self, policy: FixedWindow) -> Self {
        self.rate_limiter
            .get_or_insert_default()
            .add_fixed_window(policy);
        self
    }

    /// Registers a sliding-window rate limiting policy.
    ///
    /// This method defines **how** rate limiting should work (limits, window size,
    /// eviction behavior), but does **not** enable rate limiting by itself.
    /// To actually apply the policy to incoming requests, it must be referenced
    /// from rate-limiting middleware (see [`App::use_sliding_window`] or [`Route::sliding_window`]).
    ///
    /// ## Named vs. default policy
    ///
    /// - If the policy has a name (`SlidingWindow::with_name`), it is registered
    ///   as a **named policy** and can be referenced explicitly by name.
    /// - If no name is provided, the policy becomes the **default sliding-window
    ///   policy**, used when no policy name is specified in middleware.
    ///
    /// Registering a policy with the same name multiple times will override
    /// the previously registered policy.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::{
    ///     App,
    ///     rate_limiting::{by, SlidingWindow, RateLimitKeyExt},
    /// };
    ///
    /// # fn main() {
    /// // Define a sliding window rate-limiting policy
    /// let sliding_window = SlidingWindow::new(100, Duration::from_secs(30))
    ///     .with_name("burst");
    ///
    /// // Register the policy in the application
    /// let mut app = App::new()
    ///     .with_sliding_window(sliding_window);
    ///
    /// // Enable sliding-window rate limiting using the "burst" policy,
    /// // partitioned by the client IP address
    /// app.use_sliding_window(by::ip().using("burst"));
    ///
    /// # app.run_blocking();
    /// # }
    /// ```
    ///
    /// ## See also
    ///
    /// - [`SlidingWindow`] - fixed window policy definition
    /// - [`App::use_sliding_window`] - enabling sliding-window rate limiting middleware
    /// - [`Route::sliding_window`] - enabling sliding-window rate limiting middleware for a particular route
    /// - [`RouteGroup::sliding_window`] - enabling sliding-window rate limiting middleware for a route group
    pub fn with_sliding_window(mut self, policy: SlidingWindow) -> Self {
        self.rate_limiter
            .get_or_insert_default()
            .add_sliding_window(policy);
        self
    }

    /// Registers a token bucket rate limiting policy.
    ///
    /// This method defines **how** rate limiting should work (limits, capacity,
    /// eviction behavior), but does **not** enable rate limiting by itself.
    /// To actually apply the policy to incoming requests, it must be referenced
    /// from rate-limiting middleware (see [`App::use_token_bucket`] or [`Route::token_bucket`]).
    ///
    /// ## Named vs. default policy
    ///
    /// - If the policy has a name (`TokenBucket::with_name`), it is registered
    ///   as a **named policy** and can be referenced explicitly by name.
    /// - If no name is provided, the policy becomes the **default token bucket
    ///   policy**, used when no policy name is specified in middleware.
    ///
    /// Registering a policy with the same name multiple times will override
    /// the previously registered policy.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::{
    ///     App,
    ///     rate_limiting::{by, TokenBucket, RateLimitKeyExt},
    /// };
    ///
    /// # fn main() {
    /// // Define a token bucket rate-limiting policy
    /// let token_bucket = TokenBucket::new(100, 1.0)
    ///     .with_name("burst");
    ///
    /// // Register the policy in the application
    /// let mut app = App::new()
    ///     .with_token_bucket(token_bucket);
    ///
    /// // Enable token bucket rate limiting using the "burst" policy,
    /// // partitioned by the client IP address
    /// app.use_token_bucket(by::ip().using("burst"));
    ///
    /// # app.run_blocking();
    /// # }
    /// ```
    ///
    /// ## See also
    ///
    /// - [`TokenBucket`] - token_bucket policy definition
    /// - [`App::use_token_bucket`] - enabling token_bucket rate limiting middleware
    /// - [`Route::token_bucket`] - enabling token_bucket rate limiting middleware for a particular route
    /// - [`RouteGroup::token_bucket`] - enabling token_bucket rate limiting middleware for a route group
    pub fn with_token_bucket(mut self, policy: TokenBucket) -> Self {
        self.rate_limiter
            .get_or_insert_default()
            .add_token_bucket(policy);
        self
    }

    /// Registers GCRA rate limiting policy.
    ///
    /// This method defines **how** rate limiting should work (limits, rate, burst,
    /// eviction behavior), but does **not** enable rate limiting by itself.
    /// To actually apply the policy to incoming requests, it must be referenced
    /// from rate-limiting middleware (see [`App::use_gcra`] or [`Route::gcra`]).
    ///
    /// ## Named vs. default policy
    ///
    /// - If the policy has a name (`Gcra::with_name`), it is registered
    ///   as a **named policy** and can be referenced explicitly by name.
    /// - If no name is provided, the policy becomes the **default GCRA
    ///   policy**, used when no policy name is specified in middleware.
    ///
    /// Registering a policy with the same name multiple times will override
    /// the previously registered policy.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::{
    ///     App,
    ///     rate_limiting::{by, Gcra, RateLimitKeyExt},
    /// };
    ///
    /// # fn main() {
    /// // Define a GCRA rate-limiting policy
    /// let gcra = Gcra::new(10.0, 3)
    ///     .with_name("burst");
    ///
    /// // Register the policy in the application
    /// let mut app = App::new()
    ///     .with_gcra(gcra);
    ///
    /// // Enable GCRA rate limiting using the "burst" policy,
    /// // partitioned by the client IP address
    /// app.use_gcra(by::ip().using("burst"));
    ///
    /// # app.run_blocking();
    /// # }
    /// ```
    ///
    /// ## See also
    ///
    /// - [`Gcra`] - GCRA policy definition
    /// - [`App::use_gcra`] - enabling GCRA rate limiting middleware
    /// - [`Route::gcra`] - enabling GCRA rate limiting middleware for a particular route
    /// - [`RouteGroup::gcra`] - enabling GCRA rate limiting middleware for a route group
    pub fn with_gcra(mut self, policy: Gcra) -> Self {
        self.rate_limiter.get_or_insert_default().add_gcra(policy);
        self
    }

    /// Sets the reverse proxies that are trusted to report the client's IP address.
    ///
    /// [`by::ip`] uses the address of the direct peer. Behind a proxy it is the address of the
    /// proxy, and all clients share one limit. For a request from a trusted proxy, the client
    /// address is read from the header that this proxy writes:
    ///
    /// - `X-Forwarded-For` for an IP address or [`TrustedProxy::x_forwarded_for`]
    /// - `Forwarded` (RFC 7239) for [`TrustedProxy::forwarded`]
    ///
    /// By default, or if `proxies` is empty, both headers are ignored.
    ///
    /// # Address resolution
    ///
    /// The header is read from right to left. If an address belongs to another trusted proxy,
    /// the next one is read from the header of that proxy. The first address that is not a
    /// trusted proxy is the client.
    ///
    /// - Several lines of the same header are read as one list.
    /// - An address may include a port: `192.0.2.1:80` or `[2001:db8::1]:80`.
    /// - If an address cannot be parsed, for example `unknown`, the address of the direct peer
    ///   is used.
    ///
    /// # Security
    ///
    /// Specify the header that the proxy actually writes. Proxies usually pass other headers
    /// through unchanged, so a client can put any address there and bypass the limit.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use volga::{App, rate_limiting::TrustedProxy};
    ///
    /// // Both proxies write `X-Forwarded-For`
    /// let app = App::new()
    ///     .with_trusted_proxies([[10, 0, 0, 1], [10, 0, 0, 2]]);
    ///
    /// // The proxies write different headers
    /// let app = App::new()
    ///     .with_trusted_proxies([
    ///         TrustedProxy::x_forwarded_for([10, 0, 0, 1]),
    ///         TrustedProxy::forwarded([10, 0, 0, 2]),
    ///     ]);
    /// ```
    ///
    /// ## See also
    ///
    /// - [`by::ip`] - rate-limiting partition by client IP
    /// - [`ClientIp`] - extractor of the direct peer address, not affected by this setting
    pub fn with_trusted_proxies<I, T>(mut self, proxies: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<TrustedProxy>,
    {
        let proxies: TrustedProxies = proxies
            .into_iter()
            .map(Into::into)
            .map(|proxy| (proxy.ip, proxy.header))
            .collect();
        self.trusted_proxies = if proxies.is_empty() {
            None
        } else {
            Some(proxies)
        };
        self
    }

    /// Sets the secret that the keys of [`by`] are hashed with.
    ///
    /// By default, the secret is random in each process, so the same client has a different key
    /// in each of them. Set a common secret if several processes share the store of a limiter,
    /// for example in Redis. The policies of [`App`] keep their state in memory and work without
    /// one.
    ///
    /// # Security
    ///
    /// A client that knows the secret can find an address or a name with the same key as another
    /// client and use up the limit of that client. Generate the secret randomly and keep it out
    /// of the source code.
    ///
    /// # Panics
    ///
    /// If `secret` is shorter than 16 bytes.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use volga::App;
    ///
    /// # fn main() -> Result<(), std::env::VarError> {
    /// let secret = std::env::var("RATE_LIMIT_SECRET")?;
    /// let app = App::new().with_rate_limit_secret(secret);
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// ## See also
    ///
    /// - [`RateLimitKey::extract`] - the key of a request, for a limiter of your own
    pub fn with_rate_limit_secret(mut self, secret: impl AsRef<[u8]>) -> Self {
        let secret = secret.as_ref();
        assert!(
            secret.len() >= MIN_SECRET_LEN,
            "the rate limit secret must be at least {MIN_SECRET_LEN} bytes long"
        );
        self.rate_limiter.get_or_insert_default().key_hasher = Some(KeyHasher::new(secret));
        self
    }

    /// Enables fixed-window rate limiting for incoming requests.
    ///
    /// This method installs a **global middleware** that applies a fixed-window
    /// rate limiter to all requests passing through the application.
    ///
    /// The provided `source` defines:
    /// - **How requests are partitioned** (e.g. by IP, user, header, path)
    /// - **Which rate-limiting policy is used** (default or named)
    ///
    /// The middleware will look up a previously registered [`FixedWindow`]
    /// policy and apply it to each request. If no matching policy is found,
    /// the middleware is a no-op.
    ///
    /// ## Partition keys
    ///
    /// The partition key determines how requests are grouped for rate limiting.
    /// Common examples include:
    /// - Client IP address
    /// - Authenticated user ID
    /// - API key or header value
    /// - Route or tenant identifier
    ///
    /// ## Policy selection
    ///
    /// - If the key is bound **without** a policy name, the **default fixed-window
    ///   policy** is used.
    /// - If the key is bound **with** `.using(name)`, the named policy with the
    ///   corresponding name is applied.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::{
    ///     App,
    ///     rate_limiting::{by, FixedWindow, RateLimitKeyExt},
    /// };
    ///
    /// # fn main() {
    /// let mut app = App::new()
    ///     // Register a default fixed-window policy
    ///     .with_fixed_window(
    ///         FixedWindow::new(60, Duration::from_secs(60))
    ///     )
    ///     // Register a named policy for burst traffic
    ///     .with_fixed_window(
    ///         FixedWindow::new(100, Duration::from_secs(30))
    ///             .with_name("burst")
    ///     );
    ///
    /// // Apply rate limiting by client IP using the default policy
    /// app.use_fixed_window(by::ip());
    ///
    /// // Apply rate limiting by user ID using the "burst" policy
    /// app.use_fixed_window(by::header("x-tenant-id").using("burst"));
    ///
    /// # app.run_blocking()
    /// # }
    /// ```
    ///
    /// ## Notes
    ///
    /// - This middleware is **global** and affects all routes registered
    ///   after it is applied.
    /// - Multiple rate-limiting middlewares may be installed, each with
    ///   its own partition key and policy.
    /// - A request over the limit is refused with a `429 Too Many Requests` error, which the
    ///   error handler answers - see [`App::map_err`].
    ///
    /// ## See also
    ///
    /// - [`FixedWindow`] - fixed window policy definition
    /// - [`App::with_fixed_window`] - registering fixed-window policies
    /// - [`RateLimitKeyExt`] - binding partition keys to policies
    pub fn use_fixed_window<K: RateLimitKeyExt>(&mut self, source: K) -> &mut Self {
        self.attach(RateLimiting::<FixedWindow>::new(source))
    }

    /// Enables sliding-window rate limiting for incoming requests.
    ///
    /// This method installs a **global middleware** that applies a sliding-window
    /// rate limiter to all requests passing through the application.
    ///
    /// The provided `source` defines:
    /// - **How requests are partitioned** (e.g. by IP, user, header, path)
    /// - **Which rate-limiting policy is used** (default or named)
    ///
    /// The middleware will look up a previously registered [`SlidingWindow`]
    /// policy and apply it to each request. If no matching policy is found,
    /// the middleware is a no-op.
    ///
    /// ## Partition keys
    ///
    /// The partition key determines how requests are grouped for rate limiting.
    /// Common examples include:
    /// - Client IP address
    /// - Authenticated user ID
    /// - API key or header value
    /// - Route or tenant identifier
    ///
    /// ## Policy selection
    ///
    /// - If the key is bound **without** a policy name, the **default sliding-window
    ///   policy** is used.
    /// - If the key is bound **with** `.using(name)`, the named policy with the
    ///   corresponding name is applied.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::{
    ///     App,
    ///     rate_limiting::{by, SlidingWindow, RateLimitKeyExt},
    /// };
    ///
    /// # fn main() {
    /// let mut app = App::new()
    ///     // Register a default sliding-window policy
    ///     .with_sliding_window(
    ///         SlidingWindow::new(60, Duration::from_secs(60))
    ///     )
    ///     // Register a named policy for burst traffic
    ///     .with_sliding_window(
    ///         SlidingWindow::new(100, Duration::from_secs(30))
    ///             .with_name("burst")
    ///     );
    ///
    /// // Apply rate limiting by client IP using the default policy
    /// app.use_sliding_window(by::ip());
    ///
    /// // Apply rate limiting by user ID using the "burst" policy
    /// app.use_sliding_window(by::header("x-tenant-id").using("burst"));
    ///
    /// # app.run_blocking()
    /// # }
    /// ```
    ///
    /// ## Notes
    ///
    /// - This middleware is **global** and affects all routes registered
    ///   after it is applied.
    /// - Multiple rate-limiting middlewares may be installed, each with
    ///   its own partition key and policy.
    /// - A request over the limit is refused with a `429 Too Many Requests` error, which the
    ///   error handler answers - see [`App::map_err`].
    ///
    /// ## See also
    ///
    /// - [`SlidingWindow`] - sliding window policy definition
    /// - [`App::with_sliding_window`] - registering sliding-window policies
    /// - [`RateLimitKeyExt`] - binding partition keys to policies
    pub fn use_sliding_window<K: RateLimitKeyExt>(&mut self, source: K) -> &mut Self {
        self.attach(RateLimiting::<SlidingWindow>::new(source))
    }

    /// Enables token bucket rate limiting for incoming requests.
    ///
    /// This method installs a **global middleware** that applies a token bucket
    /// rate limiter to all requests passing through the application.
    ///
    /// The provided `source` defines:
    /// - **How requests are partitioned** (e.g. by IP, user, header, path)
    /// - **Which rate-limiting policy is used** (default or named)
    ///
    /// The middleware will look up a previously registered [`TokenBucket`]
    /// policy and apply it to each request. If no matching policy is found,
    /// the middleware is a no-op.
    ///
    /// ## Partition keys
    ///
    /// The partition key determines how requests are grouped for rate limiting.
    /// Common examples include:
    /// - Client IP address
    /// - Authenticated user ID
    /// - API key or header value
    /// - Route or tenant identifier
    ///
    /// ## Policy selection
    ///
    /// - If the key is bound **without** a policy name, the **default token bucket
    ///   policy** is used.
    /// - If the key is bound **with** `.using(name)`, the named policy with the
    ///   corresponding name is applied.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::{
    ///     App,
    ///     rate_limiting::{by, TokenBucket, RateLimitKeyExt},
    /// };
    ///
    /// # fn main() {
    /// let mut app = App::new()
    ///     // Register a default token bucket policy
    ///     .with_token_bucket(
    ///         TokenBucket::new(100, 1.0)
    ///     )
    ///     // Register a named policy for burst traffic
    ///     .with_token_bucket(
    ///         TokenBucket::new(200, 2.0)
    ///             .with_name("burst")
    ///     );
    ///
    /// // Apply rate limiting by client IP using the default policy
    /// app.use_token_bucket(by::ip());
    ///
    /// // Apply rate limiting by user ID using the "burst" policy
    /// app.use_token_bucket(by::header("x-tenant-id").using("burst"));
    ///
    /// # app.run_blocking()
    /// # }
    /// ```
    ///
    /// ## Notes
    ///
    /// - This middleware is **global** and affects all routes registered
    ///   after it is applied.
    /// - Multiple rate-limiting middlewares may be installed, each with
    ///   its own partition key and policy.
    /// - A request over the limit is refused with a `429 Too Many Requests` error, which the
    ///   error handler answers - see [`App::map_err`].
    ///
    /// ## See also
    ///
    /// - [`TokenBucket`] - token bucket policy definition
    /// - [`App::with_token_bucket`] - registering token bucket policies
    /// - [`RateLimitKeyExt`] - binding partition keys to policies
    pub fn use_token_bucket<K: RateLimitKeyExt>(&mut self, source: K) -> &mut Self {
        self.attach(RateLimiting::<TokenBucket>::new(source))
    }

    /// Enables GCRA rate limiting for incoming requests.
    ///
    /// This method installs a **global middleware** that applies GCRA
    /// rate limiter to all requests passing through the application.
    ///
    /// The provided `source` defines:
    /// - **How requests are partitioned** (e.g. by IP, user, header, path)
    /// - **Which rate-limiting policy is used** (default or named)
    ///
    /// The middleware will look up a previously registered [`Gcra`]
    /// policy and apply it to each request. If no matching policy is found,
    /// the middleware is a no-op.
    ///
    /// ## Partition keys
    ///
    /// The partition key determines how requests are grouped for rate limiting.
    /// Common examples include:
    /// - Client IP address
    /// - Authenticated user ID
    /// - API key or header value
    /// - Route or tenant identifier
    ///
    /// ## Policy selection
    ///
    /// - If the key is bound **without** a policy name, the **default GCRA
    ///   policy** is used.
    /// - If the key is bound **with** `.using(name)`, the named policy with the
    ///   corresponding name is applied.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::{
    ///     App,
    ///     rate_limiting::{by, Gcra, RateLimitKeyExt},
    /// };
    ///
    /// # fn main() {
    /// let mut app = App::new()
    ///     // Register a default GCRA policy
    ///     .with_gcra(
    ///         Gcra::new(5.0, 3)
    ///     )
    ///     // Register a named policy for burst traffic
    ///     .with_gcra(
    ///         Gcra::new(10.0, 10)
    ///             .with_name("burst")
    ///     );
    ///
    /// // Apply rate limiting by client IP using the default policy
    /// app.use_gcra(by::ip());
    ///
    /// // Apply rate limiting by user ID using the "burst" policy
    /// app.use_gcra(by::header("x-tenant-id").using("burst"));
    ///
    /// # app.run_blocking()
    /// # }
    /// ```
    ///
    /// ## Notes
    ///
    /// - This middleware is **global** and affects all routes registered
    ///   after it is applied.
    /// - Multiple rate-limiting middlewares may be installed, each with
    ///   its own partition key and policy.
    /// - A request over the limit is refused with a `429 Too Many Requests` error, which the
    ///   error handler answers - see [`App::map_err`].
    ///
    /// ## See also
    ///
    /// - [`Gcra`] - GCRA policy definition
    /// - [`App::with_gcra`] - registering GCRA policies
    /// - [`RateLimitKeyExt`] - binding partition keys to policies
    pub fn use_gcra<K: RateLimitKeyExt>(&mut self, source: K) -> &mut Self {
        self.attach(RateLimiting::<Gcra>::new(source))
    }
}

impl<'a> Route<'a> {
    /// Enables fixed-window rate limiting for this route.
    ///
    /// This method installs a **route-scoped middleware** that applies a
    /// fixed-window rate limiter **only** to requests handled by this route.
    ///
    /// The provided `source` defines:
    /// - How requests are partitioned (e.g. by IP, user, header, path)
    /// - Which fixed-window policy is used (default or named)
    ///
    /// ## Policy resolution
    ///
    /// - If the partition key is bound **without** a policy name, the
    ///   default fixed-window policy is used.
    /// - If `using(name)` is specified, the named policy with the
    ///   corresponding name is applied.
    ///
    /// ## Middleware order
    ///
    /// Route-level rate limiting is executed:
    /// - **after global middleware**
    /// - **after route group middleware**
    /// - **before the route handler**
    ///
    /// This allows route-specific limits to refine or override
    /// broader rate-limiting rules.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use volga::rate_limiting::{by, RateLimitKeyExt};
    ///
    /// # let mut app = volga::App::new();
    /// app.map_get("/api/private", || async { /*...*/ })
    ///     .fixed_window(by::ip().using("burst"));
    /// ```
    ///
    /// ## Notes
    ///
    /// - Multiple rate-limiting middlewares may be attached to the same route.
    /// - A request over the limit is refused with a `429 Too Many Requests` error, which the
    ///   error handler of the route, of a group around it or of the application answers.
    pub fn fixed_window<K: RateLimitKeyExt>(self, source: K) -> Self {
        self.attach(RateLimiting::<FixedWindow>::new(source))
    }

    /// Enables sliding-window rate limiting for this route.
    ///
    /// This method installs a **route-scoped middleware** that applies a
    /// sliding-window rate limiter **only** to requests handled by this route.
    ///
    /// The provided `source` defines:
    /// - How requests are partitioned (e.g. by IP, user, header, path)
    /// - Which sliding-window policy is used (default or named)
    ///
    /// ## Policy resolution
    ///
    /// - If the partition key is bound **without** a policy name, the
    ///   default sliding-window policy is used.
    /// - If `using(name)` is specified, the named policy with the
    ///   corresponding name is applied.
    ///
    /// ## Middleware order
    ///
    /// Route-level rate limiting is executed:
    /// - **after global middleware**
    /// - **after route group middleware**
    /// - **before the route handler**
    ///
    /// This allows route-specific limits to refine or override
    /// broader rate-limiting rules.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use volga::rate_limiting::{by, RateLimitKeyExt};
    ///
    /// # let mut app = volga::App::new();
    /// app.map_get("/api/private", || async { /*...*/ })
    ///     .sliding_window(by::ip().using("burst"));
    /// ```
    ///
    /// ## Notes
    ///
    /// - Multiple rate-limiting middlewares may be attached to the same route.
    /// - A request over the limit is refused with a `429 Too Many Requests` error, which the
    ///   error handler of the route, of a group around it or of the application answers.
    pub fn sliding_window<K: RateLimitKeyExt>(self, source: K) -> Self {
        self.attach(RateLimiting::<SlidingWindow>::new(source))
    }

    /// Enables token bucket rate limiting for this route.
    ///
    /// This method installs a **route-scoped middleware** that applies a
    /// token bucket rate limiter **only** to requests handled by this route.
    ///
    /// The provided `source` defines:
    /// - How requests are partitioned (e.g. by IP, user, header, path)
    /// - Which token bucket policy is used (default or named)
    ///
    /// ## Policy resolution
    ///
    /// - If the partition key is bound **without** a policy name, the
    ///   default token bucket policy is used.
    /// - If `using(name)` is specified, the named policy with the
    ///   corresponding name is applied.
    ///
    /// ## Middleware order
    ///
    /// Route-level rate limiting is executed:
    /// - **after global middleware**
    /// - **after route group middleware**
    /// - **before the route handler**
    ///
    /// This allows route-specific limits to refine or override
    /// broader rate-limiting rules.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use volga::rate_limiting::{by, RateLimitKeyExt};
    ///
    /// # let mut app = volga::App::new();
    /// app.map_get("/api/private", || async { /*...*/ })
    ///     .token_bucket(by::ip().using("burst"));
    /// ```
    ///
    /// ## Notes
    ///
    /// - Multiple rate-limiting middlewares may be attached to the same route.
    /// - A request over the limit is refused with a `429 Too Many Requests` error, which the
    ///   error handler of the route, of a group around it or of the application answers.
    pub fn token_bucket<K: RateLimitKeyExt>(self, source: K) -> Self {
        self.attach(RateLimiting::<TokenBucket>::new(source))
    }

    /// Enables GCRA rate limiting for this route.
    ///
    /// This method installs a **route-scoped middleware** that applies a
    /// GCRA rate limiter **only** to requests handled by this route.
    ///
    /// The provided `source` defines:
    /// - How requests are partitioned (e.g. by IP, user, header, path)
    /// - Which GCRA policy is used (default or named)
    ///
    /// ## Policy resolution
    ///
    /// - If the partition key is bound **without** a policy name, the
    ///   default GCRA policy is used.
    /// - If `using(name)` is specified, the named policy with the
    ///   corresponding name is applied.
    ///
    /// ## Middleware order
    ///
    /// Route-level rate limiting is executed:
    /// - **after global middleware**
    /// - **after route group middleware**
    /// - **before the route handler**
    ///
    /// This allows route-specific limits to refine or override
    /// broader rate-limiting rules.
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use volga::rate_limiting::{by, RateLimitKeyExt};
    ///
    /// # let mut app = volga::App::new();
    /// app.map_get("/api/private", || async { /*...*/ })
    ///     .gcra(by::ip().using("burst"));
    /// ```
    ///
    /// ## Notes
    ///
    /// - Multiple rate-limiting middlewares may be attached to the same route.
    /// - A request over the limit is refused with a `429 Too Many Requests` error, which the
    ///   error handler of the route, of a group around it or of the application answers.
    pub fn gcra<K: RateLimitKeyExt>(self, source: K) -> Self {
        self.attach(RateLimiting::<Gcra>::new(source))
    }
}

impl<'a> RouteGroup<'a> {
    /// Enables fixed-window rate limiting for all routes in this group.
    ///
    /// This method installs a **group-scoped middleware** that applies a
    /// fixed-window rate limiter to every route contained within the group.
    ///
    /// Group-level rate limiting allows sharing a common rate-limiting
    /// strategy across multiple related routes.
    ///
    /// ## Policy resolution
    ///
    /// - Uses the default fixed-window policy unless overridden with `using(name)`.
    /// - Named policies must be registered via [`App::with_fixed_window`].
    ///
    /// ## Middleware order
    ///
    /// Group-level rate limiting is executed:
    /// - **after global middleware**
    /// - **before route-level middleware**
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use volga::rate_limiting::{by, RateLimitKeyExt};
    ///
    /// # let mut app = volga::App::new();
    /// app.group("/api", |api| {
    ///     api.fixed_window(by::ip());
    ///
    ///     api.map_get("/status", || async { /*...*/ });
    ///     api.map_post("/upload", || async { /*...*/ })
    ///         .fixed_window(by::header("x-tenant-id").using("burst"));
    /// });
    /// ```
    pub fn fixed_window<K: RateLimitKeyExt>(&mut self, source: K) -> &mut Self {
        self.attach(RateLimiting::<FixedWindow>::new(source))
    }

    /// Enables sliding-window rate limiting for all routes in this group.
    ///
    /// This method installs a **group-scoped middleware** that applies a
    /// sliding-window rate limiter to every route contained within the group.
    ///
    /// Group-level rate limiting allows sharing a common rate-limiting
    /// strategy across multiple related routes.
    ///
    /// ## Policy resolution
    ///
    /// - Uses the default sliding-window policy unless overridden with `using(name)`.
    /// - Named policies must be registered via [`App::with_sliding_window`].
    ///
    /// ## Middleware order
    ///
    /// Group-level rate limiting is executed:
    /// - **after global middleware**
    /// - **before route-level middleware**
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use volga::rate_limiting::{by, RateLimitKeyExt};
    ///
    /// # let mut app = volga::App::new();
    /// app.group("/api", |api| {
    ///     api.sliding_window(by::ip());
    ///
    ///     api.map_get("/status", || async { /*...*/ });
    ///     api.map_post("/upload", || async { /*...*/ })
    ///         .sliding_window(by::header("x-tenant-id").using("burst"));
    /// });
    /// ```
    pub fn sliding_window<K: RateLimitKeyExt>(&mut self, source: K) -> &mut Self {
        self.attach(RateLimiting::<SlidingWindow>::new(source))
    }

    /// Enables token bucket rate limiting for all routes in this group.
    ///
    /// This method installs a **group-scoped middleware** that applies a
    /// token bucket rate limiter to every route contained within the group.
    ///
    /// Group-level rate limiting allows sharing a common rate-limiting
    /// strategy across multiple related routes.
    ///
    /// ## Policy resolution
    ///
    /// - Uses the default token bucket policy unless overridden with `using(name)`.
    /// - Named policies must be registered via [`App::with_token_bucket`].
    ///
    /// ## Middleware order
    ///
    /// Group-level rate limiting is executed:
    /// - **after global middleware**
    /// - **before route-level middleware**
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use volga::rate_limiting::{by, RateLimitKeyExt};
    ///
    /// # let mut app = volga::App::new();
    /// app.group("/api", |api| {
    ///     api.token_bucket(by::ip());
    ///
    ///     api.map_get("/status", || async { /*...*/ });
    ///     api.map_post("/upload", || async { /*...*/ })
    ///         .sliding_window(by::header("x-tenant-id").using("burst"));
    /// });
    /// ```
    pub fn token_bucket<K: RateLimitKeyExt>(&mut self, source: K) -> &mut Self {
        self.attach(RateLimiting::<TokenBucket>::new(source))
    }

    /// Enables GCRA rate limiting for all routes in this group.
    ///
    /// This method installs a **group-scoped middleware** that applies
    /// GCRA rate limiter to every route contained within the group.
    ///
    /// Group-level rate limiting allows sharing a common rate-limiting
    /// strategy across multiple related routes.
    ///
    /// ## Policy resolution
    ///
    /// - Uses the default GCRA policy unless overridden with `using(name)`.
    /// - Named policies must be registered via [`App::with_gcra`].
    ///
    /// ## Middleware order
    ///
    /// Group-level rate limiting is executed:
    /// - **after global middleware**
    /// - **before route-level middleware**
    ///
    /// ## Example
    ///
    /// ```no_run
    /// use volga::rate_limiting::{by, RateLimitKeyExt};
    ///
    /// # let mut app = volga::App::new();
    /// app.group("/api", |api| {
    ///     api.gcra(by::ip());
    ///
    ///     api.map_get("/status", || async { /*...*/ });
    ///     api.map_post("/upload", || async { /*...*/ })
    ///         .gcra(by::header("x-tenant-id").using("burst"));
    /// });
    /// ```
    pub fn gcra<K: RateLimitKeyExt>(&mut self, source: K) -> &mut Self {
        self.attach(RateLimiting::<Gcra>::new(source))
    }
}

struct RateLimiting<T> {
    binding: RateLimitBinding,
    _marker: std::marker::PhantomData<T>,
}

impl<T> RateLimiting<T> {
    #[inline]
    fn new<K: RateLimitKeyExt>(source: K) -> Self {
        Self {
            binding: source.bind(),
            _marker: std::marker::PhantomData,
        }
    }
}

impl Middleware for RateLimiting<FixedWindow> {
    #[inline]
    fn call(
        &self,
        ctx: HttpContext,
        next: NextFn,
    ) -> impl Future<Output = HttpResult> + Send + 'static {
        check_fixed_window(ctx, self.binding.clone(), next)
    }
}

impl Middleware for RateLimiting<SlidingWindow> {
    #[inline]
    fn call(
        &self,
        ctx: HttpContext,
        next: NextFn,
    ) -> impl Future<Output = HttpResult> + Send + 'static {
        check_sliding_window(ctx, self.binding.clone(), next)
    }
}

impl Middleware for RateLimiting<TokenBucket> {
    #[inline]
    fn call(
        &self,
        ctx: HttpContext,
        next: NextFn,
    ) -> impl Future<Output = HttpResult> + Send + 'static {
        check_token_bucket(ctx, self.binding.clone(), next)
    }
}

impl Middleware for RateLimiting<Gcra> {
    #[inline]
    fn call(
        &self,
        ctx: HttpContext,
        next: NextFn,
    ) -> impl Future<Output = HttpResult> + Send + 'static {
        check_gcra(ctx, self.binding.clone(), next)
    }
}

/// The error a request over its rate limit is refused with: `429`, through the error handler
///
/// It carries nothing, so the error it becomes allocates nothing for it - refusing a request
/// is as hot a path under load as answering one.
#[derive(Debug)]
struct RateLimitExceeded;

impl fmt::Display for RateLimitExceeded {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(RATE_LIMIT_ERROR_MSG)
    }
}

impl std::error::Error for RateLimitExceeded {}

impl IntoError for RateLimitExceeded {
    #[inline]
    fn into_error(self) -> Error {
        Error::from_parts(StatusCode::TOO_MANY_REQUESTS, None, self)
    }
}

#[inline]
async fn check_fixed_window(
    ctx: HttpContext,
    binding: RateLimitBinding,
    next: NextFn,
) -> HttpResult {
    if let Some(limiter) = ctx.fixed_window_rate_limiter(binding.policy.as_deref()) {
        let key = binding.key.extract(ctx.request())?;
        if !limiter.check(key) {
            Err(RateLimitExceeded.into())
        } else {
            next(ctx).await
        }
    } else {
        next(ctx).await
    }
}

#[inline]
async fn check_sliding_window(
    ctx: HttpContext,
    binding: RateLimitBinding,
    next: NextFn,
) -> HttpResult {
    if let Some(limiter) = ctx.sliding_window_rate_limiter(binding.policy.as_deref()) {
        let key = binding.key.extract(ctx.request())?;
        if !limiter.check(key) {
            Err(RateLimitExceeded.into())
        } else {
            next(ctx).await
        }
    } else {
        next(ctx).await
    }
}

#[inline]
async fn check_token_bucket(
    ctx: HttpContext,
    binding: RateLimitBinding,
    next: NextFn,
) -> HttpResult {
    if let Some(limiter) = ctx.token_bucket_rate_limiter(binding.policy.as_deref()) {
        let key = binding.key.extract(ctx.request())?;
        if !limiter.check(key) {
            Err(RateLimitExceeded.into())
        } else {
            next(ctx).await
        }
    } else {
        next(ctx).await
    }
}

#[inline]
async fn check_gcra(ctx: HttpContext, binding: RateLimitBinding, next: NextFn) -> HttpResult {
    if let Some(limiter) = ctx.gcra_rate_limiter(binding.policy.as_deref()) {
        let key = binding.key.extract(ctx.request())?;
        if !limiter.check(key) {
            Err(RateLimitExceeded.into())
        } else {
            next(ctx).await
        }
    } else {
        next(ctx).await
    }
}

#[inline]
fn extract_partition_key_from_ip(req: &HttpRequest) -> Result<u64, Error> {
    let ip = req.extract::<ClientIp>()?;
    Ok(ip_key(req, extract_client_ip(req, ip.into_inner())))
}

#[inline]
fn ip_key(req: &HttpRequest, ip: IpAddr) -> u64 {
    match ip {
        IpAddr::V4(ip) => partition_key(req, &ip.octets()),
        IpAddr::V6(ip) => partition_key(req, &ip.octets()),
    }
}

/// Hashes `value` with the secret of the app, or with a random one of the process if none is
/// set, so that a client cannot find a value with the same key as another client.
///
/// Takes bytes because the `Hash` of a type can differ between platforms and Rust versions.
#[inline]
fn partition_key(req: &HttpRequest, value: &[u8]) -> u64 {
    static RANDOM: LazyLock<RandomState> = LazyLock::new(RandomState::new);

    let limiter = req.scope().and_then(|scope| scope.rate_limiter.as_ref());
    match limiter.and_then(|limiter| limiter.key_hasher.as_ref()) {
        Some(KeyHasher(hasher)) => hasher.hash(value),
        None => RANDOM.hash_one(value),
    }
}

/// Resolves the client address: the first hop that is not a trusted proxy.
///
/// Each hop is read from the header of the proxy after it. If a hop is missing or cannot be
/// read, returns the peer: the hops before it may be forged by the client.
fn extract_client_ip(req: &HttpRequest, remote_addr: SocketAddr) -> IpAddr {
    let peer = remote_addr.ip();

    let Some(trusted) = req.scope().and_then(|s| s.trusted_proxies.as_ref()) else {
        return peer;
    };

    let headers = req.headers();
    let mut forwarded = hops(headers, FORWARDED).map(|hop| parse_hop(forwarded_for(hop?)?));
    let mut x_forwarded_for = hops(headers, X_FORWARDED_FOR).map(|hop| parse_hop(hop?));

    let mut ip = peer;
    for _ in 0..=MAX_FORWARDED_IPS {
        let hop = match trusted.get(&ip) {
            Some(ForwardedHeader::Forwarded) => forwarded.next(),
            Some(ForwardedHeader::XForwardedFor) => x_forwarded_for.next(),
            None => return ip,
        };
        let Some(hop) = hop.flatten() else {
            break;
        };
        ip = hop;
    }
    peer
}

/// The elements of a list header from the last one to the first, `None` for a line that cannot
/// be read.
///
/// A proxy adds itself to the end of the line it has received, or in a line of its own after
/// it, and the two mean the same (RFC 9110 Section 5.3). So all the lines are one list.
#[inline]
fn hops(headers: &HeaderMap, name: HeaderName) -> impl Iterator<Item = Option<&str>> {
    headers.get_all(name).into_iter().rev().flat_map(|line| {
        let line = line
            .to_str()
            .ok()
            .filter(|line| line.len() <= MAX_FORWARDED_HEADER_LEN);

        line.unwrap_or_default()
            .rsplit(',')
            .map(str::trim)
            .filter(|hop| !hop.is_empty())
            .map(Some)
            .chain(line.is_none().then_some(None))
    })
}

/// The `for` parameter of an element of `Forwarded`, whose names are case-insensitive
/// (RFC 7239 Section 4)
#[inline]
fn forwarded_for(hop: &str) -> Option<&str> {
    hop.split(';')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("for"))
        .map(|(_, node)| node.trim().trim_matches('"'))
}

/// Reads the address of a hop, with or without a port: `192.0.2.1`, `192.0.2.1:80`,
/// `2001:db8::1`, `[2001:db8::1]` or `[2001:db8::1]:80`.
///
/// `None` for anything else, `unknown` and the obfuscated identifiers of RFC 7239 among it.
#[inline]
fn parse_hop(hop: &str) -> Option<IpAddr> {
    if let Some(hop) = hop.strip_prefix('[') {
        let (ip, port) = hop.split_once(']')?;
        let ip = ip.parse::<Ipv6Addr>().ok()?;
        return (port.is_empty() || port.starts_with(':')).then_some(IpAddr::V6(ip));
    }

    // An IPv6 address without brackets has no port: its last group would be taken for one.
    // `SocketAddr` does not parse the rest, since RFC 7239 lets a port be an identifier too
    hop.parse().ok().or_else(|| {
        let (ip, _port) = hop.rsplit_once(':')?;
        ip.parse::<Ipv4Addr>().ok().map(IpAddr::V4)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HttpBody;
    use hyper::Request;
    use std::sync::Arc;
    use std::time::Duration;

    fn create_request() -> HttpRequest {
        use crate::http::request_scope::HttpRequestScope;

        let (parts, body) = Request::get("/")
            .body(HttpBody::empty())
            .unwrap()
            .into_parts();

        HttpRequest::from_parts(parts, body).with_scope(HttpRequestScope {
            client_ip: ClientIp(SocketAddr::new(IpAddr::V4(127_u32.into()), 8080)),
            ..HttpRequestScope::default()
        })
    }

    fn create_request_with_trusted_proxy() -> HttpRequest {
        create_request_with_specific_trusted_proxy_chain(
            IpAddr::V4(127_u32.into()),
            [IpAddr::V4(127_u32.into())],
        )
    }

    fn create_request_with_forwarded_proxy() -> HttpRequest {
        create_request_with_specific_trusted_proxy_chain(
            IpAddr::V4(127_u32.into()),
            [TrustedProxy::forwarded(Ipv4Addr::from(127))],
        )
    }

    fn create_request_with_specific_trusted_proxy_chain(
        peer: IpAddr,
        trusted_proxies: impl IntoIterator<Item = impl Into<TrustedProxy>>,
    ) -> HttpRequest {
        use crate::http::request_scope::HttpRequestScope;

        let (parts, body) = Request::get("/")
            .body(HttpBody::empty())
            .unwrap()
            .into_parts();

        let trusted: TrustedProxies = trusted_proxies
            .into_iter()
            .map(Into::into)
            .map(|proxy| (proxy.ip, proxy.header))
            .collect();
        HttpRequest::from_parts(parts, body).with_scope(HttpRequestScope {
            client_ip: ClientIp(SocketAddr::new(peer, 8080)),
            trusted_proxies: Some(Arc::new(trusted)),
            ..HttpRequestScope::default()
        })
    }

    #[test]
    fn it_extracts_partition_key_from_ip() {
        let req = create_request();

        let key = extract_partition_key_from_ip(&req).unwrap();

        assert_eq!(key, ip_key(&req, IpAddr::V4(127_u32.into())));
    }

    #[test]
    fn it_extracts_forwarded_ip() {
        let mut req = create_request_with_forwarded_proxy();
        req.headers_mut().insert(
            HeaderName::from_static("forwarded"),
            "for=192.168.1.1".parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();

        assert_eq!(key, ip_key(&req, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    }

    #[test]
    fn it_extracts_x_forwarded_for_ip() {
        let mut req = create_request_with_trusted_proxy();
        req.headers_mut().insert(
            HeaderName::from_static("x-forwarded-for"),
            "192.168.1.1".parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();

        assert_eq!(key, ip_key(&req, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    }

    #[test]
    fn it_ignores_the_header_that_the_proxy_does_not_write() {
        let forged = ("forwarded", "for=6.6.6.6");
        let mut req = create_request_with_trusted_proxy();
        req.headers_mut()
            .insert(forged.0, forged.1.parse().unwrap());

        let key = extract_partition_key_from_ip(&req).unwrap();

        assert_eq!(key, ip_key(&req, IpAddr::V4(127_u32.into())));
        assert_eq!(
            client_ip_from(&[("x-forwarded-for", "192.0.2.1"), forged]),
            IpAddr::from([192, 0, 2, 1])
        );
    }

    #[test]
    fn it_reads_each_hop_from_the_header_of_its_proxy() {
        let peer = IpAddr::from([10, 0, 0, 3]);
        let mut req = create_request_with_specific_trusted_proxy_chain(
            peer,
            [
                TrustedProxy::x_forwarded_for(peer),
                TrustedProxy::forwarded([10, 0, 0, 2]),
            ],
        );
        for (name, value) in [
            ("x-forwarded-for", "6.6.6.6, 10.0.0.2"),
            ("forwarded", "for=6.6.6.6, for=192.0.2.1"),
        ] {
            req.headers_mut().insert(name, value.parse().unwrap());
        }

        let ip = extract_client_ip(&req, SocketAddr::new(peer, 8080));

        assert_eq!(ip, IpAddr::from([192, 0, 2, 1]));
    }

    #[test]
    fn it_ignores_forwarded_when_proxy_is_untrusted() {
        let mut req = create_request();
        req.headers_mut().insert(
            HeaderName::from_static("forwarded"),
            "for=192.168.1.1".parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();

        assert_eq!(key, ip_key(&req, IpAddr::V4(127_u32.into())));
    }

    #[test]
    fn it_extracts_forwarded_ip_with_quotes() {
        let mut req = create_request_with_forwarded_proxy();
        req.headers_mut().insert(
            HeaderName::from_static("forwarded"),
            r#"for="192.168.1.1""#.parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    }

    #[test]
    fn it_extracts_forwarded_ipv6_in_brackets() {
        let mut req = create_request_with_forwarded_proxy();
        req.headers_mut().insert(
            HeaderName::from_static("forwarded"),
            r#"for="[2001:db8::1]""#.parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, "2001:db8::1".parse::<IpAddr>().unwrap()));
    }

    #[test]
    fn it_extracts_forwarded_ip_ignoring_port() {
        let mut req = create_request_with_forwarded_proxy();
        req.headers_mut().insert(
            HeaderName::from_static("forwarded"),
            "for=192.168.1.1:1234".parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    }

    #[test]
    fn it_extracts_forwarded_ipv6_with_port() {
        let mut req = create_request_with_forwarded_proxy();
        req.headers_mut().insert(
            HeaderName::from_static("forwarded"),
            r#"for="[2001:db8::1]:8443""#.parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, "2001:db8::1".parse::<IpAddr>().unwrap()));
    }

    #[test]
    fn it_extracts_forwarded_from_multiple_entries_preferring_nearest_tail() {
        let mut req = create_request_with_forwarded_proxy();
        req.headers_mut().insert(
            HeaderName::from_static("forwarded"),
            "for=10.0.0.1, for=192.168.1.1".parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    }

    #[test]
    fn it_extracts_xff_from_list() {
        let mut req = create_request_with_trusted_proxy();
        req.headers_mut().insert(
            HeaderName::from_static("x-forwarded-for"),
            "10.0.0.1, 192.168.1.1".parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    }

    #[test]
    fn it_ignores_xff_unknown_and_parses_next() {
        let mut req = create_request_with_trusted_proxy();
        req.headers_mut().insert(
            HeaderName::from_static("x-forwarded-for"),
            "unknown, 192.168.1.1".parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    }

    /// Reads the address of the client from the given header lines, behind the trusted proxies
    /// `10.0.0.3`, which is the peer, and `10.0.0.2`. They write the header of the first line.
    fn client_ip_from(lines: &[(&'static str, &str)]) -> IpAddr {
        let peer = "10.0.0.3".parse().unwrap();
        let proxy: fn(IpAddr) -> TrustedProxy = match lines[0].0 {
            "forwarded" => TrustedProxy::forwarded,
            _ => TrustedProxy::x_forwarded_for,
        };
        let mut req = create_request_with_specific_trusted_proxy_chain(
            peer,
            [proxy([10, 0, 0, 2].into()), proxy(peer)],
        );
        for (name, value) in lines {
            req.headers_mut()
                .append(HeaderName::from_static(name), value.parse().unwrap());
        }

        extract_client_ip(&req, SocketAddr::new(peer, 8080))
    }

    #[test]
    fn it_reads_the_line_a_proxy_has_added_before_the_ones_of_the_client() {
        for (client, proxy) in [
            (
                ("x-forwarded-for", "6.6.6.6"),
                ("x-forwarded-for", "192.0.2.1"),
            ),
            (("forwarded", "for=6.6.6.6"), ("forwarded", "for=192.0.2.1")),
        ] {
            assert_eq!(
                client_ip_from(&[client, proxy]),
                IpAddr::from([192, 0, 2, 1]),
                "{proxy:?}"
            );
        }
    }

    #[test]
    fn it_walks_past_a_trusted_proxy_into_the_line_before() {
        let ip = client_ip_from(&[
            ("x-forwarded-for", "6.6.6.6, 192.0.2.1"),
            ("x-forwarded-for", "10.0.0.2"),
        ]);

        assert_eq!(ip, IpAddr::from([192, 0, 2, 1]));
    }

    #[test]
    fn it_reads_an_address_with_or_without_a_port() {
        for (hop, expected) in [
            ("192.0.2.1", "192.0.2.1"),
            ("192.0.2.1:4711", "192.0.2.1"),
            ("2001:db8::1", "2001:db8::1"),
            // The last group is not a port
            ("2001:db8::1:4711", "2001:db8::1:4711"),
            ("[2001:db8::1]", "2001:db8::1"),
            ("[2001:db8::1]:4711", "2001:db8::1"),
            // RFC 7239 Section 6.2 lets a port be obfuscated as well
            ("192.0.2.1:_port", "192.0.2.1"),
        ] {
            let expected = expected.parse::<IpAddr>().unwrap();

            assert_eq!(parse_hop(hop), Some(expected), "{hop}");
            assert_eq!(client_ip_from(&[("x-forwarded-for", hop)]), expected);
            assert_eq!(
                client_ip_from(&[("forwarded", &format!("for=\"{hop}\""))]),
                expected
            );
        }

        for hop in ["", "unknown", "_hidden", "[2001:db8::1", "[::1]80", "a:80"] {
            assert_eq!(parse_hop(hop), None, "{hop}");
        }
    }

    #[test]
    fn it_takes_the_peer_when_a_hop_cannot_be_read() {
        let peer = IpAddr::from([10, 0, 0, 3]);
        let huge = "192.0.2.1,".repeat(MAX_FORWARDED_HEADER_LEN);

        for lines in [
            &[("x-forwarded-for", "6.6.6.6, unknown")][..],
            &[("x-forwarded-for", "6.6.6.6, unknown, 10.0.0.2")],
            &[("forwarded", "for=6.6.6.6, for=unknown")],
            &[("forwarded", "for=6.6.6.6, for=_hidden;proto=https")],
            // Whom the second proxy has received the request from is not known
            &[("forwarded", "for=6.6.6.6, proto=https, for=10.0.0.2")],
            &[("x-forwarded-for", "6.6.6.6"), ("x-forwarded-for", &huge)],
            &[("forwarded", "for=unknown"), ("x-forwarded-for", "6.6.6.6")],
        ] {
            assert_eq!(client_ip_from(lines), peer, "{:.80}", format!("{lines:?}"));
        }
    }

    #[test]
    fn it_takes_the_peer_when_a_line_is_not_text() {
        let mut req = create_request_with_trusted_proxy();
        let name = HeaderName::from_static("x-forwarded-for");
        req.headers_mut()
            .append(name.clone(), "6.6.6.6".parse().unwrap());
        req.headers_mut().append(
            name,
            crate::headers::HeaderValue::from_bytes(b"192.0.2.1\xff").unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, IpAddr::V4(127_u32.into())));
    }

    #[test]
    fn it_reads_the_names_of_forwarded_in_any_case() {
        for hop in [
            "For=192.0.2.1",
            "FOR=\"192.0.2.1:80\";Proto=https",
            "proto=https; For=192.0.2.1",
        ] {
            assert_eq!(
                client_ip_from(&[("forwarded", hop)]),
                IpAddr::from([192, 0, 2, 1]),
                "{hop}"
            );
        }
    }

    #[test]
    fn it_ignores_xff_when_proxy_is_untrusted() {
        let mut req = create_request();
        req.headers_mut().insert(
            HeaderName::from_static("x-forwarded-for"),
            "192.168.1.1".parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, IpAddr::V4(127_u32.into())));
    }

    #[test]
    fn it_selects_first_untrusted_before_trusted_proxies_from_xff_chain() {
        let mut req = create_request_with_specific_trusted_proxy_chain(
            /* peer */ "10.0.0.3".parse().unwrap(),
            /* trusted */ [[10, 0, 0, 2], [10, 0, 0, 3]],
        );

        req.headers_mut().insert(
            HeaderName::from_static("x-forwarded-for"),
            "192.168.1.1, 10.0.0.2".parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    }

    #[test]
    fn it_falls_back_when_forwarded_header_is_too_long() {
        let mut req = create_request_with_forwarded_proxy();
        let huge = "for=192.168.1.1;proto=https,".repeat(10_000);
        req.headers_mut()
            .insert(HeaderName::from_static("forwarded"), huge.parse().unwrap());

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, IpAddr::V4(127_u32.into())));
    }

    #[test]
    fn it_caps_xff_chain_to_max_ips_using_right_tail() {
        let mut req = create_request_with_trusted_proxy();
        let mut parts = vec![];
        for i in 0..50 {
            parts.push(format!("10.0.0.{i}"));
        }
        parts.push("192.168.1.1".into());
        let header = parts.join(", ");

        req.headers_mut().insert(
            HeaderName::from_static("x-forwarded-for"),
            header.parse().unwrap(),
        );

        let key = extract_partition_key_from_ip(&req).unwrap();
        assert_eq!(key, ip_key(&req, IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1))));
    }

    #[test]
    fn it_hashes_keys_with_a_random_secret_by_default() {
        use std::hash::{BuildHasherDefault, DefaultHasher};

        let req = create_request();
        let unkeyed = BuildHasherDefault::<DefaultHasher>::default();

        assert_eq!(
            partition_key(&req, b"client"),
            partition_key(&req, b"client")
        );
        assert_ne!(
            partition_key(&req, b"client"),
            unkeyed.hash_one(b"client".as_slice())
        );
    }

    fn create_request_with_secret(secret: &str) -> HttpRequest {
        use crate::http::request_scope::HttpRequestScope;

        let app = App::new().with_rate_limit_secret(secret);
        create_request().with_scope(HttpRequestScope {
            rate_limiter: app.rate_limiter.map(Arc::new),
            ..HttpRequestScope::default()
        })
    }

    #[test]
    fn it_hashes_keys_with_the_secret_of_the_app() {
        let req = create_request_with_secret("0123456789abcdef");
        let other = create_request_with_secret("0123456789abcdeF");

        // Instances of different versions share a store, so these values must not change
        assert_eq!(
            ip_key(&req, [192, 0, 2, 1].into()),
            4_223_974_761_104_980_826
        );
        assert_eq!(partition_key(&req, b"client"), 9_899_948_723_825_872_930);

        assert_ne!(
            partition_key(&req, b"client"),
            partition_key(&other, b"client")
        );
    }

    #[test]
    #[should_panic(expected = "at least 16 bytes")]
    fn it_refuses_a_short_secret() {
        let _ = App::new().with_rate_limit_secret("0123456789abcde");
    }

    #[test]
    fn it_does_not_print_the_secret() {
        let app = App::new().with_rate_limit_secret("0123456789abcdef");

        assert!(format!("{app:?}").contains("KeyHasher(..)"));
    }

    #[test]
    fn it_adds_default_fixed_window_policy() {
        let mut global_limiter = GlobalRateLimiter {
            ..Default::default()
        };

        global_limiter.add_fixed_window(FixedWindow::new(10, Duration::from_secs(10)));

        let default = global_limiter.fixed_window(None).unwrap();

        assert_eq!(default.max_requests(), 10);
        assert_eq!(default.window_size_secs(), 10);
    }

    #[test]
    fn it_adds_default_sliding_window_policy() {
        let mut global_limiter = GlobalRateLimiter {
            ..Default::default()
        };

        global_limiter.add_sliding_window(SlidingWindow::new(10, Duration::from_secs(10)));

        let default = global_limiter.sliding_window(None).unwrap();

        assert_eq!(default.max_requests(), 10);
        assert_eq!(default.window_size_secs(), 10);
    }

    #[test]
    fn it_adds_default_token_bucket_policy() {
        let mut global_limiter = GlobalRateLimiter {
            ..Default::default()
        };

        global_limiter.add_token_bucket(TokenBucket::new(10, 1.0));

        let default = global_limiter.token_bucket(None).unwrap();

        assert_eq!(default.capacity(), 10);
        assert_eq!(default.refill_rate(), 1.0);
    }

    #[test]
    fn it_adds_default_gcra_policy() {
        let mut global_limiter = GlobalRateLimiter {
            ..Default::default()
        };

        global_limiter.add_gcra(Gcra::new(10.0, 1));

        let default = global_limiter.gcra(None).unwrap();

        assert_eq!(default.rate_per_second(), 10.0);
        assert_eq!(default.burst(), 1);
    }

    #[test]
    fn it_adds_named_fixed_window_policy() {
        let mut global_limiter = GlobalRateLimiter {
            ..Default::default()
        };

        global_limiter
            .add_fixed_window(FixedWindow::new(10, Duration::from_secs(10)).with_name("burst"));

        assert!(global_limiter.default_fixed_window.is_none());

        let default = global_limiter.fixed_window(Some("burst")).unwrap();

        assert_eq!(default.max_requests(), 10);
        assert_eq!(default.window_size_secs(), 10);
    }

    #[test]
    fn it_adds_named_sliding_window_policy() {
        let mut global_limiter = GlobalRateLimiter {
            ..Default::default()
        };

        global_limiter
            .add_sliding_window(SlidingWindow::new(10, Duration::from_secs(10)).with_name("burst"));

        assert!(global_limiter.default_sliding_window.is_none());

        let default = global_limiter.sliding_window(Some("burst")).unwrap();

        assert_eq!(default.max_requests(), 10);
        assert_eq!(default.window_size_secs(), 10);
    }

    #[test]
    fn it_adds_named_token_bucket_policy() {
        let mut global_limiter = GlobalRateLimiter {
            ..Default::default()
        };

        global_limiter.add_token_bucket(TokenBucket::new(10, 1.0).with_name("burst"));

        assert!(global_limiter.default_token_bucket.is_none());

        let default = global_limiter.token_bucket(Some("burst")).unwrap();

        assert_eq!(default.capacity(), 10);
        assert_eq!(default.refill_rate(), 1.);
    }

    #[test]
    fn it_adds_named_gcra_policy() {
        let mut global_limiter = GlobalRateLimiter {
            ..Default::default()
        };

        global_limiter.add_gcra(Gcra::new(10.0, 1).with_name("burst"));

        assert!(global_limiter.default_gcra.is_none());

        let default = global_limiter.gcra(Some("burst")).unwrap();

        assert_eq!(default.rate_per_second(), 10.0);
        assert_eq!(default.burst(), 1);
    }

    #[test]
    fn it_add_fixed_window_policy() {
        let app = App::new().with_fixed_window(FixedWindow::new(10, Duration::from_secs(10)));

        let limiter = app.rate_limiter.unwrap().default_fixed_window.unwrap();

        assert_eq!(limiter.max_requests(), 10);
        assert_eq!(limiter.window_size_secs(), 10);
    }

    #[test]
    fn it_add_named_fixed_window_policy() {
        let app = App::new()
            .with_fixed_window(FixedWindow::new(10, Duration::from_secs(10)).with_name("burst"));

        let global_limiter = app.rate_limiter.unwrap();
        let limiter = global_limiter.fixed_window(Some("burst")).unwrap();

        assert_eq!(limiter.max_requests(), 10);
        assert_eq!(limiter.window_size_secs(), 10);
    }

    #[test]
    fn it_add_sliding_window_policy() {
        let app = App::new().with_sliding_window(SlidingWindow::new(10, Duration::from_secs(10)));

        let limiter = app.rate_limiter.unwrap().default_sliding_window.unwrap();

        assert_eq!(limiter.max_requests(), 10);
        assert_eq!(limiter.window_size_secs(), 10);
    }

    #[test]
    fn it_add_named_sliding_window_policy() {
        let app = App::new().with_sliding_window(
            SlidingWindow::new(10, Duration::from_secs(10)).with_name("burst"),
        );

        let global_limiter = app.rate_limiter.unwrap();
        let limiter = global_limiter.sliding_window(Some("burst")).unwrap();

        assert_eq!(limiter.max_requests(), 10);
        assert_eq!(limiter.window_size_secs(), 10);
    }

    #[test]
    fn it_add_token_bucket_policy() {
        let app = App::new().with_token_bucket(TokenBucket::new(10, 1.0));

        let limiter = app.rate_limiter.unwrap().default_token_bucket.unwrap();

        assert_eq!(limiter.capacity(), 10);
        assert_eq!(limiter.refill_rate(), 1.0);
    }

    #[test]
    fn it_add_named_token_bucket_policy() {
        let app = App::new().with_token_bucket(TokenBucket::new(10, 1.0).with_name("burst"));

        let global_limiter = app.rate_limiter.unwrap();
        let limiter = global_limiter.token_bucket(Some("burst")).unwrap();

        assert_eq!(limiter.capacity(), 10);
        assert_eq!(limiter.refill_rate(), 1.0);
    }

    #[test]
    fn it_add_gcra_policy() {
        let app = App::new().with_gcra(Gcra::new(10.0, 3));

        let limiter = app.rate_limiter.unwrap().default_gcra.unwrap();

        assert_eq!(limiter.rate_per_second(), 10.);
        assert_eq!(limiter.burst(), 3);
    }

    #[test]
    fn it_add_named_gcra_policy() {
        let app = App::new().with_gcra(Gcra::new(10., 3).with_name("burst"));

        let global_limiter = app.rate_limiter.unwrap();
        let limiter = global_limiter.gcra(Some("burst")).unwrap();

        assert_eq!(limiter.rate_per_second(), 10.);
        assert_eq!(limiter.burst(), 3);
    }
}
