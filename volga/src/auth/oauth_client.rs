//! OAuth 2.1 / OIDC issuer integration for bearer authentication
//!
//! Instead of configuring a static decoding key, an application can point
//! bearer authentication at an OAuth 2.1/OIDC issuer: the server metadata
//! (RFC 8414, with an OpenID Connect Discovery fallback) and the JSON Web
//! Key Set it advertises are fetched through
//! [`volga-oauth-client`](volga_oauth_client) and used to validate incoming
//! JWTs, keyed by the `kid` of each token.
//!
//! Enable it explicitly with [`App::use_oauth`](crate::App::use_oauth)
//! after describing the issuer with [`App::with_oauth`](crate::App::with_oauth)
//! or [`App::set_oauth`](crate::App::set_oauth):
//!
//! ```no_run
//! use volga::App;
//!
//! let mut app = App::new()
//!     .with_bearer_auth(|auth| auth.with_aud(["https://api.example.com"]))
//!     .with_oauth(|oauth| oauth.with_issuer("https://auth.example.com"));
//! app.use_oauth();
//! ```
//!
//! Keys are fetched lazily on the first request and refreshed when a token
//! arrives with an unknown `kid` (key rotation), rate-limited by
//! [`with_refresh_cooldown`](OAuthConfig::with_refresh_cooldown); concurrent
//! misses share a single refresh. Known `kid`s are also re-checked once the
//! cached set is older than
//! [`with_max_key_age`](OAuthConfig::with_max_key_age), so revoked keys do
//! not stay trusted indefinitely. While the issuer is unreachable and no
//! keys have been loaded yet, protected routes answer `503`.
//!
//! When the URL tokens carry in `iss` is not one the server can reach - the
//! server runs in a container, or behind a public ingress host -
//! [`with_jwks_uri`](OAuthConfig::with_jwks_uri) names the URL to fetch the
//! keys from instead, and discovery is skipped.
//!
//! With the `config` feature the same knobs can be described in the
//! `[oauth.client]` section of the configuration file (fields present in
//! the file override builder calls; activation still requires
//! [`App::use_oauth`](crate::App::use_oauth) in code):
//!
//! ```toml
//! [oauth.client]
//! issuer = "https://auth.example.com"
//! jwks_uri = "http://auth.internal/jwks"  # optional, skips discovery
//! refresh_cooldown_secs = 60   # optional
//! max_key_age_secs = 900       # optional
//! require_https = true         # optional
//! timeout_secs = 30            # optional
//! max_redirects = 5            # optional
//! ```

use jsonwebtoken::{
    Algorithm,
    jwk::{
        AlgorithmParameters, EllipticCurve, Jwk, JwkSet, KeyAlgorithm, KeyOperations, PublicKeyUse,
    },
};
use std::{
    collections::HashMap,
    fmt::{Debug, Formatter},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use volga_oauth_client::{ClientConfig, ClientError, DiscoveryClient};

use crate::{error::Error, http::StatusCode};

/// Default minimum interval between two JWKS refresh attempts
pub const DEFAULT_REFRESH_COOLDOWN: Duration = Duration::from_secs(60);

/// Default age after which a cached key set is re-fetched even for known
/// `kid`s, so revoked or re-keyed entries do not stay trusted indefinitely
pub const DEFAULT_MAX_KEY_AGE: Duration = Duration::from_secs(15 * 60);

/// Configuration of the OAuth 2.1/OIDC issuer whose keys validate bearer
/// tokens
///
/// Configured with [`App::with_oauth`](crate::App::with_oauth) or
/// [`App::set_oauth`](crate::App::set_oauth) and activated
/// explicitly with [`App::use_oauth`](crate::App::use_oauth). The issuer is
/// mandatory; everything else has production-safe defaults. Audience,
/// required claims and the other token checks stay on
/// [`BearerAuthConfig`](super::BearerAuthConfig).
pub struct OAuthConfig {
    pub(crate) issuer: Option<String>,
    jwks_uri: Option<String>,
    client_config: ClientConfig,
    refresh_cooldown: Duration,
    max_key_age: Duration,
}

impl Default for OAuthConfig {
    #[inline]
    fn default() -> Self {
        Self {
            issuer: None,
            jwks_uri: None,
            client_config: ClientConfig::new(),
            refresh_cooldown: DEFAULT_REFRESH_COOLDOWN,
            max_key_age: DEFAULT_MAX_KEY_AGE,
        }
    }
}

impl Debug for OAuthConfig {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthConfig")
            .field("issuer", &self.issuer)
            .field("jwks_uri", &self.jwks_uri)
            .field("client_config", &self.client_config)
            .field("refresh_cooldown", &self.refresh_cooldown)
            .field("max_key_age", &self.max_key_age)
            .finish()
    }
}

impl OAuthConfig {
    /// Sets the issuer identifier URL whose metadata and keys are used to
    /// validate bearer tokens; tokens must carry the same value in `iss`
    ///
    /// Discovery first tries the RFC 8414 path
    /// (`/.well-known/oauth-authorization-server`) and falls back to OpenID
    /// Connect Discovery (`/.well-known/openid-configuration`) when the
    /// former is not served.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let mut app = App::new()
    ///     .with_oauth(|oauth| oauth.with_issuer("https://auth.example.com"));
    ///
    /// app.use_oauth();
    /// ```
    pub fn with_issuer(mut self, issuer: impl Into<String>) -> Self {
        self.issuer = Some(issuer.into());
        self
    }

    /// Fetches the JSON Web Key Set from `url` instead of discovering it
    /// from the issuer's metadata
    ///
    /// For a deployment where the URL tokens carry in `iss` is not one this
    /// server can reach: the issuer runs on the host as
    /// `http://localhost:8787` while the server reaches it from a container
    /// as `http://host.docker.internal:8787`, or a Kubernetes service sits
    /// behind a public ingress host. Discovery is skipped, since the
    /// metadata names the unreachable host twice: as its `issuer`, which
    /// must equal the URL it was fetched from, and in its `jwks_uri`.
    ///
    /// [`with_issuer`](Self::with_issuer) is still required and keeps its
    /// meaning: it is the `iss` tokens must carry. Only where the keys come
    /// from changes. The lazy first fetch, the refresh on an unknown `kid`,
    /// the [max key age](Self::with_max_key_age) and the stale set served
    /// while `url` is unreachable work as they do with discovery. The
    /// [transport policy](Self::with_client_config) applies to `url` as
    /// well, so a plain `http` URL needs `require_https(false)`.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// // tokens name the issuer as `localhost`; the server, in a
    /// // container, reaches it through the Docker host instead
    /// let mut app = App::new().with_oauth(|oauth| oauth
    ///     .with_issuer("http://localhost:8787")
    ///     .with_jwks_uri("http://host.docker.internal:8787/jwks")
    ///     .with_client_config(|client| client.require_https(false)));
    /// app.use_oauth();
    /// ```
    pub fn with_jwks_uri(mut self, url: impl Into<String>) -> Self {
        self.jwks_uri = Some(url.into());
        self
    }

    /// Adjusts the transport policy (HTTPS enforcement, timeout, redirect
    /// limit) used for discovery and JWKS requests, including those to the
    /// [`with_jwks_uri`](Self::with_jwks_uri) URL
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// // a local development issuer served over plain HTTP
    /// let app = App::new().with_oauth(|oauth| oauth
    ///     .with_issuer("http://127.0.0.1:5000")
    ///     .with_client_config(|client| client.require_https(false)));
    /// ```
    pub fn with_client_config<F>(mut self, config: F) -> Self
    where
        F: FnOnce(ClientConfig) -> ClientConfig,
    {
        self.client_config = config(self.client_config);
        self
    }

    /// Sets the minimum interval between two JWKS refresh attempts
    /// (default: 60 seconds)
    ///
    /// A token with an unknown `kid` triggers a refresh - the cooldown
    /// keeps a flood of such tokens from hammering the issuer.
    ///
    /// # Example
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::App;
    ///
    /// let mut app = App::new()
    ///     .with_oauth(|oauth| oauth
    ///         .with_issuer("https://auth.example.com")
    ///         .with_refresh_cooldown(Duration::from_secs(30)));
    ///
    /// app.use_oauth();
    /// ```
    pub fn with_refresh_cooldown(mut self, cooldown: Duration) -> Self {
        self.refresh_cooldown = cooldown;
        self
    }

    /// Sets the age after which the cached key set is re-fetched even when
    /// a token's `kid` is already known (default: 15 minutes)
    ///
    /// Without it a key the issuer has revoked or re-keyed under the same
    /// `kid` would stay trusted until an unrelated unknown-`kid` token
    /// happened to trigger a refresh. While the issuer is unreachable the
    /// stale set keeps serving.
    ///
    /// # Example
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::App;
    ///
    /// let mut app = App::new()
    ///     .with_oauth(|oauth| oauth
    ///         .with_issuer("https://auth.example.com")
    ///         .with_max_key_age(Duration::from_secs(300)));
    ///
    /// app.use_oauth();
    /// ```
    pub fn with_max_key_age(mut self, max_age: Duration) -> Self {
        self.max_key_age = max_age;
        self
    }

    /// The configured URL the key set is fetched from, skipping discovery
    #[cfg(all(test, feature = "config"))]
    pub(crate) fn jwks_uri(&self) -> Option<&str> {
        self.jwks_uri.as_deref()
    }

    /// The configured minimum interval between two JWKS refresh attempts
    #[cfg(all(test, feature = "config"))]
    pub(crate) fn refresh_cooldown(&self) -> Duration {
        self.refresh_cooldown
    }

    /// The configured age after which cached keys are re-fetched
    #[cfg(all(test, feature = "config"))]
    pub(crate) fn max_key_age(&self) -> Duration {
        self.max_key_age
    }

    /// The transport policy used for discovery and JWKS requests
    #[cfg(all(test, feature = "config"))]
    pub(crate) fn client_config(&self) -> &ClientConfig {
        &self.client_config
    }

    /// Builds the runtime key store; the caller has verified the issuer
    /// is present.
    pub(crate) fn into_store(self) -> JwksStore {
        JwksStore {
            issuer: self.issuer.expect("OAuth issuer is not configured"),
            jwks_uri: self.jwks_uri,
            client: DiscoveryClient::with_config(self.client_config),
            refresh_cooldown: self.refresh_cooldown,
            max_key_age: self.max_key_age,
            keys: RwLock::new(None),
            refresh: Arc::new(Mutex::new(None)),
        }
    }
}

/// A verification key resolved from the issuer's JWKS
///
/// The key is behind an [`Arc`]: `lookup` hands out a clone on every
/// authenticated request, and `jsonwebtoken::DecodingKey` owns its key
/// material in `Vec<u8>`s that are additionally zeroized on drop - copying
/// and wiping them per request is pure overhead for a value that never
/// changes between JWKS refreshes.
#[derive(Clone)]
pub(crate) struct KeyEntry {
    pub(crate) key: Arc<jsonwebtoken::DecodingKey>,
    pub(crate) alg: Algorithm,
}

/// The current set of verification keys, indexed by `kid`
struct Keys {
    by_kid: HashMap<String, KeyEntry>,
    /// The only key of a single-key set, used when a token carries no `kid`
    single: Option<KeyEntry>,
    /// When this set was fetched; past `max_key_age` even known kids
    /// trigger a refresh before the key is trusted again
    fetched_at: Instant,
}

impl Keys {
    fn from_set(set: &JwkSet) -> Self {
        let entries: Vec<(Option<String>, KeyEntry)> = set
            .keys
            .iter()
            .filter_map(|jwk| entry_from_jwk(jwk).map(|e| (jwk.common.key_id.clone(), e)))
            .collect();

        let single = match entries.as_slice() {
            [(_, entry)] => Some(entry.clone()),
            _ => None,
        };
        let by_kid = entries
            .into_iter()
            .filter_map(|(kid, entry)| kid.map(|kid| (kid, entry)))
            .collect();
        Self {
            by_kid,
            single,
            fetched_at: Instant::now(),
        }
    }

    fn lookup(&self, kid: Option<&str>) -> Option<KeyEntry> {
        match kid {
            Some(kid) => self
                .by_kid
                .get(kid)
                .cloned()
                // a single-key set without kids still serves tokens that
                // name a kid - there is nothing else the kid could select
                .or_else(|| {
                    self.by_kid
                        .is_empty()
                        .then(|| self.single.clone())
                        .flatten()
                }),
            None => self.single.clone(),
        }
    }
}

/// Converts a JWK into a verification key, skipping keys that are not
/// meant for (or usable in) signature verification.
fn entry_from_jwk(jwk: &Jwk) -> Option<KeyEntry> {
    if let Some(key_use) = &jwk.common.public_key_use
        && !matches!(key_use, PublicKeyUse::Signature)
    {
        return None;
    }
    // `key_ops` is the issuer's other way of restricting a key: present
    // without `verify`, the key is not meant to check signatures
    if let Some(ops) = &jwk.common.key_operations
        && !ops.contains(&KeyOperations::Verify)
    {
        return None;
    }
    // a symmetric key in a public JWKS is a token forgery kit: anyone who
    // reads the document holds the HMAC secret
    if matches!(jwk.algorithm, AlgorithmParameters::OctetKey(_)) {
        return None;
    }
    // an explicit non-signing or unknown `alg` disqualifies the key - the
    // inferred default is only for keys that don't declare one at all
    let alg = match jwk.common.key_algorithm {
        Some(alg) => signing_algorithm(alg)?,
        None => default_alg(&jwk.algorithm)?,
    };
    let key = Arc::new(jsonwebtoken::DecodingKey::from_jwk(jwk).ok()?);
    Some(KeyEntry { key, alg })
}

/// Maps a JWK `alg` to an asymmetric JWS signing algorithm; encryption
/// algorithms (`RSA-OAEP`, ...) have no place in signature verification, and
/// symmetric ones (`HS*`) must never be driven by a public JWKS.
fn signing_algorithm(alg: KeyAlgorithm) -> Option<Algorithm> {
    match alg {
        KeyAlgorithm::ES256 => Some(Algorithm::ES256),
        KeyAlgorithm::ES384 => Some(Algorithm::ES384),
        KeyAlgorithm::RS256 => Some(Algorithm::RS256),
        KeyAlgorithm::RS384 => Some(Algorithm::RS384),
        KeyAlgorithm::RS512 => Some(Algorithm::RS512),
        KeyAlgorithm::PS256 => Some(Algorithm::PS256),
        KeyAlgorithm::PS384 => Some(Algorithm::PS384),
        KeyAlgorithm::PS512 => Some(Algorithm::PS512),
        KeyAlgorithm::EdDSA => Some(Algorithm::EdDSA),
        _ => None,
    }
}

/// Infers the signing algorithm for JWKs that omit `alg`, from the key
/// material itself; symmetric keys are never inferred - a public JWKS has
/// no business serving them.
fn default_alg(params: &AlgorithmParameters) -> Option<Algorithm> {
    match params {
        AlgorithmParameters::RSA(_) => Some(Algorithm::RS256),
        AlgorithmParameters::EllipticCurve(ec) => match ec.curve {
            EllipticCurve::P256 => Some(Algorithm::ES256),
            EllipticCurve::P384 => Some(Algorithm::ES384),
            _ => None,
        },
        AlgorithmParameters::OctetKeyPair(okp) => match okp.curve {
            EllipticCurve::Ed25519 => Some(Algorithm::EdDSA),
            _ => None,
        },
        AlgorithmParameters::OctetKey(_) => None,
        // `AlgorithmParameters` is `#[non_exhaustive]`: key types added by future
        // `jsonwebtoken` releases are treated as "cannot infer" rather than guessed.
        _ => None,
    }
}

/// Lazily initialized, self-refreshing view of the issuer's JWKS
pub(crate) struct JwksStore {
    issuer: String,
    /// Where the key set is fetched from when discovery is skipped
    jwks_uri: Option<String>,
    client: DiscoveryClient,
    refresh_cooldown: Duration,
    max_key_age: Duration,
    keys: RwLock<Option<Arc<Keys>>>,
    /// Time of the last refresh attempt; the lock also single-flights
    /// concurrent refreshes. The task of a refresh owns it, hence the `Arc`
    refresh: Arc<Mutex<Option<Instant>>>,
}

impl Debug for JwksStore {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JwksStore")
            .field("issuer", &self.issuer)
            .field("jwks_uri", &self.jwks_uri)
            .field("refresh_cooldown", &self.refresh_cooldown)
            .finish_non_exhaustive()
    }
}

impl JwksStore {
    /// The issuer identifier this store serves keys for
    #[cfg(test)]
    pub(crate) fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The URL the key set is fetched from, when discovery is skipped
    #[cfg(test)]
    pub(crate) fn jwks_uri(&self) -> Option<&str> {
        self.jwks_uri.as_deref()
    }

    /// Resolves the verification key for a token's `kid`, refreshing the
    /// key set when the store is empty or the `kid` is unknown
    ///
    /// An unknown `kid` after a (possibly rate-limited) refresh is an
    /// invalid token (401-class error); a store that has never managed to
    /// load keys is a server-side problem (503-class error).
    pub(crate) async fn key_for(self: &Arc<Self>, kid: Option<&str>) -> Result<KeyEntry, Error> {
        if let Some(keys) = self.current()
            && let Some(entry) = keys.lookup(kid)
        {
            if keys.fetched_at.elapsed() < self.max_key_age {
                return Ok(entry);
            }
            // a stale hit gives the issuer a chance to revoke or re-key
            // this kid before it is trusted again; when the refresh fails
            // (or the cooldown suppresses it) the stale set keeps serving -
            // an issuer outage must not take token validation down with it
            if let Err(_err) = self.refresh().await {
                #[cfg(feature = "tracing")]
                tracing::warn!(
                    issuer = %self.issuer,
                    "JWKS refresh failed; serving keys older than the configured max age: {_err:#}"
                );
            }
            return self
                .current()
                .and_then(|keys| keys.lookup(kid))
                .ok_or_else(|| {
                    // the refreshed set no longer advertises this key
                    Error::from_jwt_error(jsonwebtoken::errors::ErrorKind::InvalidToken.into())
                });
        }

        self.refresh().await?;

        match self.current() {
            Some(keys) => keys.lookup(kid).ok_or_else(|| {
                // the freshest view the cooldown allows does not know this
                // kid - the token is signed with a key the issuer does not
                // (or no longer does) advertise
                Error::from_jwt_error(jsonwebtoken::errors::ErrorKind::InvalidToken.into())
            }),
            None => Err(Error::server_error(
                "OAuth issuer keys are not available yet",
            )),
        }
    }

    fn current(&self) -> Option<Arc<Keys>> {
        self.keys.read().expect("JWKS lock poisoned").clone()
    }

    /// Refetches the JWKS (and the metadata naming it, unless a `jwks_uri`
    /// is configured) unless a refresh ran within the cooldown; concurrent
    /// callers wait for the in-flight refresh and return without issuing
    /// their own
    ///
    /// The fetch runs in a task of its own, which holds the lock until it is
    /// done. A caller is a request, dropped as soon as its client disconnects,
    /// and a fetch dropped with it would have spent the cooldown on nothing:
    /// for the rest of it every request would be answered from the keys there
    /// were before, or `503` with none. Every request the task makes has the
    /// timeout of [`ClientConfig`], so the lock is always given back.
    async fn refresh(self: &Arc<Self>) -> Result<(), Error> {
        let mut last_attempt = Arc::clone(&self.refresh).lock_owned().await;
        if let Some(at) = *last_attempt
            && at.elapsed() < self.refresh_cooldown
        {
            // within the cooldown the current view is authoritative
            return Ok(());
        }
        *last_attempt = Some(Instant::now());

        let store = Arc::clone(self);
        let fetch = async move {
            let result = store.fetch_latest().await;
            if result.is_err() && store.current().is_none() {
                // the cooldown protects an existing key set from unknown-kid
                // floods; a failed initial load has nothing to protect - the
                // next request should retry instead of serving 503 for the
                // whole window (still one attempt at a time via the lock)
                *last_attempt = None;
            }
            result
        };

        // what the fetch logs belongs to the request that started it
        #[cfg(feature = "tracing")]
        let fetch = tracing::Instrument::in_current_span(fetch);

        tokio::spawn(fetch).await.unwrap_or_else(|err| {
            Err(Error::server_error(format!(
                "OAuth issuer keys could not be fetched: {err}"
            )))
        })
    }

    /// Fetches the JWKS, from the configured `jwks_uri` or from the one
    /// the issuer metadata names, and swaps in the new key set
    async fn fetch_latest(&self) -> Result<(), Error> {
        let document = match &self.jwks_uri {
            Some(url) => self
                .client
                .fetch_jwks_from_url(url)
                .await
                .map_err(jwks_error)?,
            None => self.discover_jwks().await?,
        };
        let set: JwkSet = serde_json::from_value(document).map_err(|err| {
            Error::server_error(format!("OAuth issuer served an invalid JWKS: {err}"))
        })?;

        *self.keys.write().expect("JWKS lock poisoned") = Some(Arc::new(Keys::from_set(&set)));
        Ok(())
    }

    /// Discovers the issuer metadata and fetches the JWKS it names
    async fn discover_jwks(&self) -> Result<serde_json::Value, Error> {
        // re-discover metadata every time: a rotation may come along with
        // a jwks_uri move
        let metadata = match self.client.fetch_server_metadata(&self.issuer).await {
            Err(ClientError::Http(status)) if status.as_u16() == 404 => {
                self.client.fetch_oidc_metadata(&self.issuer).await
            }
            other => other,
        }
        .map_err(discovery_error)?;

        self.client
            .fetch_jwks(&metadata)
            .await
            .map_err(discovery_error)
    }
}

/// Issuer communication failures are the resource server's infrastructure
/// problem (503-class), never the client's token.
fn discovery_error(err: ClientError) -> Error {
    Error::server_error(format!("OAuth issuer discovery failed: {err}"))
}

/// The same for a key set fetched from the configured `jwks_uri`, where no
/// discovery took place.
fn jwks_error(err: ClientError) -> Error {
    Error::server_error(format!("OAuth JWKS fetch failed: {err}"))
}

impl crate::error::IntoError for ClientError {
    /// Converts a [`ClientError`] into a [`volga::Error`](crate::error::Error),
    /// so a handler that talks to an authorization server can propagate the
    /// failure with `?`.
    ///
    /// None of these are the inbound request's fault - this application was
    /// the *client* of the call that failed - so the status describes where
    /// the failure sits rather than echoing whatever the authorization
    /// server answered:
    ///
    /// * `503` when the server could not be reached at all;
    /// * `502` when it answered, but unusably - a protocol error, an
    ///   unexpected status, or a body that would not parse;
    /// * `500` for everything else, which is this application's own
    ///   configuration: an insecure URL, metadata that fails validation, a
    ///   signing key that cannot produce an assertion.
    ///
    /// A handler that wants to surface an authorization server's own error
    /// code to its caller should match on [`ClientError::Protocol`] instead
    /// of relying on this.
    fn into_error(self) -> Error {
        let status = match &self {
            ClientError::Transport(_) => StatusCode::SERVICE_UNAVAILABLE,
            ClientError::Protocol(_) | ClientError::Http(_) | ClientError::Decode(_) => {
                StatusCode::BAD_GATEWAY
            }
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };

        Error::from_parts(status, None, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rsa_jwk(kid: Option<&str>, alg: Option<&str>) -> serde_json::Value {
        // public components of the RSA test key used across the auth tests
        let mut jwk = json!({
            "kty": "RSA",
            "n": "q1ma_MoK5uWwsPxUNsVH1e-ybz_TzUGiFqUKbYkLTpXr9kpXi0i5SZOkGXHnLz1ch4gmOMuvvoLNwRyBzZGkOOd8IoLZAe4OAdmpQ2T0pY6szvUCK3WpIa06P7n20msOuc8bzm6CFM9fJU5_vHzeLGAj4Vi2GoFz4Lm3zUlZcY2zQWu2kdJZt6HbAM4s-nv1m3gqX-m5gTOjBP7oxEdNsOGZnl5v8h8uZ_U-CP2emvr67HW-Pph8OjVvXbyhBNGAbEljoXjJMLcqB5ULxXC4AspE-EfAZD5pCQO2ssUVPjw07qLNFd6gTJ7q41k2bNrS_SmYqWMeWttwEGS5Tjm3Xw",
            "e": "AQAB"
        });
        if let Some(kid) = kid {
            jwk["kid"] = kid.into();
        }
        if let Some(alg) = alg {
            jwk["alg"] = alg.into();
        }
        jwk
    }

    fn set_from(keys: Vec<serde_json::Value>) -> JwkSet {
        serde_json::from_value(json!({ "keys": keys })).unwrap()
    }

    #[test]
    fn it_defaults_and_builds_config() {
        let config = OAuthConfig::default();
        assert!(config.issuer.is_none());
        assert_eq!(config.refresh_cooldown, DEFAULT_REFRESH_COOLDOWN);
        assert_eq!(config.max_key_age, DEFAULT_MAX_KEY_AGE);

        let config = OAuthConfig::default()
            .with_issuer("https://auth.example.com")
            .with_client_config(|client| client.require_https(false))
            .with_refresh_cooldown(Duration::from_secs(5))
            .with_max_key_age(Duration::from_secs(120));
        assert_eq!(config.issuer.as_deref(), Some("https://auth.example.com"));
        assert_eq!(config.refresh_cooldown, Duration::from_secs(5));
        assert_eq!(config.max_key_age, Duration::from_secs(120));

        let store = config.into_store();
        assert_eq!(store.issuer(), "https://auth.example.com");
        // discovery unless a key set URL is configured
        assert_eq!(store.jwks_uri(), None);
        assert!(format!("{store:?}").contains("auth.example.com"));
    }

    #[test]
    fn it_keeps_the_issuer_alongside_an_explicit_jwks_uri() {
        let config = OAuthConfig::default()
            .with_issuer("http://localhost:8787")
            .with_jwks_uri("http://host.docker.internal:8787/jwks");
        assert!(format!("{config:?}").contains("host.docker.internal"));

        let store = config.into_store();
        // the issuer is still the `iss` tokens must carry; only the keys
        // come from elsewhere
        assert_eq!(store.issuer(), "http://localhost:8787");
        assert_eq!(
            store.jwks_uri(),
            Some("http://host.docker.internal:8787/jwks")
        );
        assert!(format!("{store:?}").contains("host.docker.internal"));
    }

    #[test]
    #[should_panic(expected = "OAuth issuer is not configured")]
    fn it_panics_building_a_store_without_issuer() {
        let _ = OAuthConfig::default().into_store();
    }

    #[test]
    fn it_indexes_keys_by_kid() {
        let keys = Keys::from_set(&set_from(vec![
            rsa_jwk(Some("a"), Some("RS256")),
            rsa_jwk(Some("b"), Some("RS384")),
        ]));

        assert_eq!(keys.lookup(Some("a")).unwrap().alg, Algorithm::RS256);
        assert_eq!(keys.lookup(Some("b")).unwrap().alg, Algorithm::RS384);
        assert!(keys.lookup(Some("c")).is_none());
        // several keys - a token without kid cannot pick one
        assert!(keys.lookup(None).is_none());
    }

    #[test]
    fn it_serves_a_single_key_set_without_kids() {
        let keys = Keys::from_set(&set_from(vec![rsa_jwk(None, Some("RS256"))]));
        // no kid in the token: the only key applies
        assert!(keys.lookup(None).is_some());
        // a kid in the token: nothing else the kid could have selected
        assert!(keys.lookup(Some("whatever")).is_some());
    }

    #[test]
    fn it_infers_algorithms_for_keys_without_alg() {
        let keys = Keys::from_set(&set_from(vec![rsa_jwk(Some("a"), None)]));
        assert_eq!(keys.lookup(Some("a")).unwrap().alg, Algorithm::RS256);
    }

    #[test]
    fn it_skips_unusable_keys() {
        let mut encryption_key = rsa_jwk(Some("enc"), Some("RS256"));
        encryption_key["use"] = "enc".into();
        // symmetric keys are never accepted from a public JWKS - with or
        // without an explicit `alg`, the published `k` would hand every
        // reader the HMAC signing secret
        let symmetric = json!({ "kty": "oct", "kid": "sym", "k": "c2VjcmV0" });
        let symmetric_hs256 =
            json!({ "kty": "oct", "kid": "sym-hs", "k": "c2VjcmV0", "alg": "HS256" });
        // an explicit non-signing alg must not fall back to the inferred
        // default - the issuer did not advertise this key for signing
        let oaep = rsa_jwk(Some("oaep"), Some("RSA-OAEP"));
        // `key_ops` without `verify` is the issuer restricting the key
        // away from signature checks, same as `use: enc`
        let mut ops_encrypt = rsa_jwk(Some("ops-enc"), Some("RS256"));
        ops_encrypt["key_ops"] = json!(["encrypt"]);

        let keys = Keys::from_set(&set_from(vec![
            encryption_key,
            symmetric,
            symmetric_hs256,
            oaep,
            ops_encrypt,
        ]));
        assert!(keys.lookup(Some("enc")).is_none());
        assert!(keys.lookup(Some("sym")).is_none());
        assert!(keys.lookup(Some("sym-hs")).is_none());
        assert!(keys.lookup(Some("oaep")).is_none());
        assert!(keys.lookup(Some("ops-enc")).is_none());
        assert!(keys.lookup(None).is_none());
    }

    #[test]
    fn it_accepts_keys_declaring_the_verify_operation() {
        let mut jwk = rsa_jwk(Some("ops-verify"), Some("RS256"));
        jwk["key_ops"] = json!(["verify"]);

        let keys = Keys::from_set(&set_from(vec![jwk]));
        assert!(keys.lookup(Some("ops-verify")).is_some());
    }

    #[test]
    fn it_converts_client_errors_by_where_the_failure_sits() {
        use volga_oauth_client::{OAuthError, OAuthErrorCode};

        let cases = [
            // unreachable
            (
                ClientError::transport(std::io::Error::other("connection reset")),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            // answered, but unusably - never the inbound request's fault,
            // so the authorization server's own status is not echoed back
            (
                ClientError::Protocol(OAuthError::new(OAuthErrorCode::InvalidGrant)),
                StatusCode::BAD_GATEWAY,
            ),
            (
                ClientError::Http(StatusCode::IM_A_TEAPOT),
                StatusCode::BAD_GATEWAY,
            ),
            (
                serde_json::from_str::<serde_json::Value>("{")
                    .unwrap_err()
                    .into(),
                StatusCode::BAD_GATEWAY,
            ),
            // this application's own configuration
            (
                ClientError::InsecureUrl("http://auth.example.com".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                ClientError::validation("issuer mismatch"),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                ClientError::signing(std::io::Error::other("unusable key")),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];

        for (client_error, expected) in cases {
            let message = client_error.to_string();
            let err: Error = client_error.into();
            assert_eq!(err.status(), expected, "{message}");
            // the cause survives the conversion
            assert_eq!(err.to_string(), message);
        }
    }
}
