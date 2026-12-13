//! OAuth discovery client
//!
//! Fetches Authorization Server Metadata (RFC 8414), Protected Resource
//! Metadata (RFC 9728) and OpenID Connect provider configuration over
//! HTTPS, with the semantic validation the specs require.

use serde::de::DeserializeOwned;
use std::sync::Arc;

use volga_oauth_core::{
    AuthorizationServerMetadata, ProtectedResourceMetadata, authorization_server_metadata_url,
    openid_configuration_url, protected_resource_metadata_url,
};

use crate::{ClientConfig, ClientError, MetadataCache, transport::Transport};

/// Client fetching OAuth discovery documents
///
/// The transport policy comes from [`ClientConfig`]: HTTPS is enforced by
/// default, requests carry a total timeout, redirects are followed up to a
/// configurable limit and response bodies above 1 MiB are rejected. Every
/// fetched document is validated against the identifier it was requested
/// for (RFC 8414 Section 3.3 / RFC 9728 Section 3.3) - including documents served from a
/// configured [`MetadataCache`].
///
/// # Example
/// ```no_run
/// use volga_oauth_client::DiscoveryClient;
///
/// # async fn discover() -> Result<(), volga_oauth_client::ClientError> {
/// let client = DiscoveryClient::new();
///
/// let resource = client
///     .fetch_resource_metadata("https://api.example.com")
///     .await?;
/// let server = client.discover_authorization_server(&resource).await?;
///
/// assert!(server.token_endpoint.is_some());
/// # Ok(())
/// # }
/// ```
pub struct DiscoveryClient {
    transport: Transport,
    cache: Option<Arc<dyn MetadataCache>>,
}

impl std::fmt::Debug for DiscoveryClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscoveryClient")
            .field("transport", &self.transport)
            .field("cache", &self.cache.as_ref().map(|_| "dyn MetadataCache"))
            .finish()
    }
}

impl Default for DiscoveryClient {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl DiscoveryClient {
    /// Creates a discovery client with the default [`ClientConfig`]
    pub fn new() -> Self {
        Self::with_config(ClientConfig::new())
    }

    /// Creates a discovery client with the given configuration
    ///
    /// # Example
    /// ```no_run
    /// use std::time::Duration;
    /// use volga_oauth_client::{ClientConfig, DiscoveryClient};
    ///
    /// let discovery = DiscoveryClient::with_config(
    ///     ClientConfig::new().with_timeout(Duration::from_secs(5)),
    /// );
    /// ```
    pub fn with_config(config: ClientConfig) -> Self {
        Self {
            transport: Transport::new(config),
            cache: None,
        }
    }

    /// Attaches a [`MetadataCache`] consulted before each fetch and updated
    /// after each successful one
    ///
    /// The transport's HTTPS policy applies to cached lookups as well: a
    /// URL the client would refuse to fetch is rejected even when the
    /// cache holds a document for it.
    ///
    /// # Example
    /// ```no_run
    /// use std::{collections::HashMap, sync::{Arc, Mutex}};
    /// use serde_json::Value;
    /// use volga_oauth_client::{DiscoveryClient, MetadataCache};
    ///
    /// #[derive(Default)]
    /// struct InMemory(Mutex<HashMap<String, Value>>);
    ///
    /// impl MetadataCache for InMemory {
    ///     fn get(&self, url: &str) -> Option<Value> {
    ///         self.0.lock().ok()?.get(url).cloned()
    ///     }
    ///
    ///     fn put(&self, url: &str, document: &Value) {
    ///         if let Ok(mut map) = self.0.lock() {
    ///             map.insert(url.to_owned(), document.clone());
    ///         }
    ///     }
    /// }
    ///
    /// let discovery = DiscoveryClient::new().with_cache(Arc::new(InMemory::default()));
    /// ```
    pub fn with_cache(mut self, cache: Arc<dyn MetadataCache>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// Fetches Authorization Server Metadata (RFC 8414 Section 3) for `issuer`
    ///
    /// The metadata URL is derived per RFC 8414 Section 3.1
    /// (`/.well-known/oauth-authorization-server` inserted between host and
    /// path). The `issuer` in the returned document must match the
    /// requested one (RFC 8414 Section 3.3); a mismatch fails with
    /// [`ClientError::Validation`].
    pub async fn fetch_server_metadata(
        &self,
        issuer: &str,
    ) -> Result<AuthorizationServerMetadata, ClientError> {
        let url = authorization_server_metadata_url(issuer)
            .map_err(|err| ClientError::validation(err.to_string()))?;

        self.fetch_document(&url, |metadata: &AuthorizationServerMetadata| {
            validate_identifier("issuer", &metadata.issuer, issuer)
        })
        .await
    }

    /// Fetches the OpenID Connect provider configuration for `issuer`
    ///
    /// Same document shape and the same issuer validation as
    /// [`fetch_server_metadata`](Self::fetch_server_metadata), but at the
    /// OIDC Discovery path (`/.well-known/openid-configuration` appended
    /// **after** the issuer's path).
    pub async fn fetch_oidc_metadata(
        &self,
        issuer: &str,
    ) -> Result<AuthorizationServerMetadata, ClientError> {
        let url = openid_configuration_url(issuer)
            .map_err(|err| ClientError::validation(err.to_string()))?;

        self.fetch_document(&url, |metadata: &AuthorizationServerMetadata| {
            validate_identifier("issuer", &metadata.issuer, issuer)
        })
        .await
    }

    /// Fetches Protected Resource Metadata (RFC 9728 Section 3) for `resource`
    ///
    /// The metadata URL is derived per RFC 9728 Section 3.1. The `resource` in the
    /// returned document must match the requested one (RFC 9728 Section 3.3).
    pub async fn fetch_resource_metadata(
        &self,
        resource: &str,
    ) -> Result<ProtectedResourceMetadata, ClientError> {
        let url = protected_resource_metadata_url(resource)
            .map_err(|err| ClientError::validation(err.to_string()))?;

        self.fetch_document(&url, |metadata: &ProtectedResourceMetadata| {
            validate_identifier("resource", &metadata.resource, resource)
        })
        .await
    }

    /// Fetches Protected Resource Metadata from an explicit URL - typically
    /// the `resource_metadata` parameter of a `WWW-Authenticate` challenge
    /// (RFC 9728 Section 5.1)
    ///
    /// When `expected_resource` is given, the document's `resource` must
    /// match it; pass `None` when the resource identifier is not known
    /// upfront and validate the returned value yourself.
    pub async fn fetch_resource_metadata_from_url(
        &self,
        url: &str,
        expected_resource: Option<&str>,
    ) -> Result<ProtectedResourceMetadata, ClientError> {
        self.fetch_document(url, |metadata: &ProtectedResourceMetadata| {
            expected_resource.map_or(Ok(()), |expected| {
                validate_identifier("resource", &metadata.resource, expected)
            })
        })
        .await
    }

    /// Discovers the authorization server protecting `resource_metadata`
    ///
    /// Takes the first advertised `authorization_servers` entry and fetches
    /// its metadata from the RFC 8414 path, falling back to the OIDC
    /// Discovery path when the former is not served (`404`) - authorization
    /// servers commonly publish only one of the two.
    pub async fn discover_authorization_server(
        &self,
        resource_metadata: &ProtectedResourceMetadata,
    ) -> Result<AuthorizationServerMetadata, ClientError> {
        let issuer = resource_metadata
            .authorization_servers
            .first()
            .ok_or_else(|| {
                ClientError::validation(
                    "resource metadata advertises no authorization servers".to_owned(),
                )
            })?;

        match self.fetch_server_metadata(issuer).await {
            Err(ClientError::Http(status)) if status == http::StatusCode::NOT_FOUND => {
                self.fetch_oidc_metadata(issuer).await
            }
            other => other,
        }
    }

    /// Fetches the JSON Web Key Set advertised by `metadata` via `jwks_uri`
    /// (RFC 8414 Section 2)
    ///
    /// Fails with [`ClientError::Validation`] when the metadata declares no
    /// `jwks_uri`. See [`fetch_jwks_from_url`](Self::fetch_jwks_from_url)
    /// for the caching semantics.
    pub async fn fetch_jwks(
        &self,
        metadata: &AuthorizationServerMetadata,
    ) -> Result<serde_json::Value, ClientError> {
        let url = metadata
            .jwks_uri
            .as_deref()
            .ok_or_else(|| ClientError::validation("server metadata declares no jwks_uri"))?;
        self.fetch_jwks_from_url(url).await
    }

    /// Fetches a JSON Web Key Set from an explicit URL
    ///
    /// The document is returned as raw JSON - this crate does not interpret
    /// keys. Unlike the metadata fetches, a configured [`MetadataCache`] is
    /// deliberately **bypassed** in both directions: signing keys rotate,
    /// and a cache hit would keep serving retired keys - freshness policy
    /// belongs to the caller. The transport policy (HTTPS enforcement,
    /// timeout, body size limit) still applies.
    pub async fn fetch_jwks_from_url(&self, url: &str) -> Result<serde_json::Value, ClientError> {
        self.transport.get_json(url).await
    }

    /// Fetches and deserializes a document, going through the cache when
    /// one is configured; `validate` runs the caller's semantic checks on
    /// both fresh and cached documents.
    async fn fetch_document<T: DeserializeOwned>(
        &self,
        url: &str,
        validate: impl FnOnce(&T) -> Result<(), ClientError>,
    ) -> Result<T, ClientError> {
        // the HTTPS policy applies to cached documents too - a cache hit
        // must not resolve a URL the transport would refuse to fetch
        self.transport.check_scheme(url)?;

        if let Some(cache) = &self.cache
            && let Some(document) = cache.get(url)
        {
            let document: T = serde_json::from_value(document)?;
            validate(&document)?;
            return Ok(document);
        }

        let raw = self.transport.get_json(url).await?;
        if let Some(cache) = &self.cache {
            let document: T = serde_json::from_value(raw.clone())?;
            validate(&document)?;
            // only an accepted document is stored - one malformed or
            // lying response must not poison the cache
            cache.put(url, &raw);
            Ok(document)
        } else {
            let document: T = serde_json::from_value(raw)?;
            validate(&document)?;
            Ok(document)
        }
    }
}

/// Compares a returned identifier against the requested one; RFC 8414
/// Section 3.3 / RFC 9728 Section 3.3 require the returned value to be **identical** to
/// the identifier used for discovery, so no normalization is applied - a
/// value differing only in case, default port or trailing slash still
/// binds to a distinct identifier and is rejected.
fn validate_identifier(field: &str, returned: &str, requested: &str) -> Result<(), ClientError> {
    if returned == requested {
        Ok(())
    } else {
        Err(ClientError::validation(format!(
            "{field} mismatch: requested '{requested}', document declares '{returned}'"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::Mutex;
    use volga_oauth_core::protected_resource_metadata_url;

    struct StaticCache(Mutex<std::collections::HashMap<String, Value>>);

    impl StaticCache {
        fn with_document(url: &str, document: Value) -> Arc<Self> {
            Arc::new(Self(Mutex::new(
                [(url.to_owned(), document)].into_iter().collect(),
            )))
        }
    }

    impl MetadataCache for StaticCache {
        fn get(&self, url: &str) -> Option<Value> {
            self.0.lock().unwrap().get(url).cloned()
        }

        fn put(&self, url: &str, document: &Value) {
            self.0
                .lock()
                .unwrap()
                .insert(url.to_owned(), document.clone());
        }
    }

    #[tokio::test]
    async fn it_enforces_https_before_consulting_the_cache() {
        let resource = "http://api.example.com";
        let url = protected_resource_metadata_url(resource).unwrap();
        let cache = StaticCache::with_document(
            &url,
            json!({ "resource": resource, "authorization_servers": ["http://auth.example.com"] }),
        );

        // a strict client must reject the plain-http URL even though the
        // cache could satisfy it without any network I/O
        let strict = DiscoveryClient::new().with_cache(cache.clone());
        assert!(matches!(
            strict.fetch_resource_metadata(resource).await,
            Err(ClientError::InsecureUrl(_))
        ));

        // a relaxed client serves the same entry straight from the cache
        let relaxed = DiscoveryClient::with_config(crate::ClientConfig::new().require_https(false))
            .with_cache(cache);
        let metadata = relaxed.fetch_resource_metadata(resource).await.unwrap();
        assert_eq!(metadata.resource, resource);
    }

    #[tokio::test]
    async fn it_requires_a_jwks_uri_in_metadata() {
        let metadata = AuthorizationServerMetadata::new("https://auth.example.com");
        let err = DiscoveryClient::new()
            .fetch_jwks(&metadata)
            .await
            .unwrap_err();
        assert!(
            matches!(&err, ClientError::Validation(reason) if reason.contains("jwks_uri")),
            "error was: {err}"
        );
    }

    #[tokio::test]
    async fn it_enforces_https_for_jwks_urls() {
        // no server involved - the URL is rejected before any I/O
        let err = DiscoveryClient::new()
            .fetch_jwks_from_url("http://auth.example.com/jwks")
            .await
            .unwrap_err();
        assert!(
            matches!(err, ClientError::InsecureUrl(_)),
            "error was: {err}"
        );
    }

    #[test]
    fn it_requires_identical_identifiers() {
        assert!(
            validate_identifier(
                "issuer",
                "https://auth.example.com",
                "https://auth.example.com"
            )
            .is_ok()
        );
        // equivalent under URI normalization is still not identical
        assert!(
            validate_identifier(
                "issuer",
                "https://AUTH.example.com:443",
                "https://auth.example.com"
            )
            .is_err()
        );
        assert!(
            validate_identifier(
                "issuer",
                "https://auth.example.com/",
                "https://auth.example.com"
            )
            .is_err()
        );
        assert!(matches!(
            validate_identifier("issuer", "https://other.example.com", "https://auth.example.com"),
            Err(ClientError::Validation(reason)) if reason.contains("issuer mismatch")
        ));
    }
}
