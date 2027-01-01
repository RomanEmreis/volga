//! HTTPS/TLS protocol implementations and middlewares

use crate::{
    App,
    app::{
        AppEnv,
        accept::{ConnectionLimit, accept},
        host::{HostHeader, is_valid_host},
        shutdown::drain_connections,
    },
    error::Error,
    headers::{HeaderMap, HeaderValue},
};
use hyper::Uri;
use hyper_util::{rt::TokioIo, server::graceful::GracefulShutdown};

use std::{
    fmt,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use tokio::{
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        RootCertStore, ServerConfig,
        crypto::aws_lc_rs,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
        server::WebPkiClientVerifier,
    },
};

use crate::tls::https_redirect::HttpsRedirectionMiddleware;

#[cfg(feature = "tracing")]
use crate::server::log_connection_error;

#[cfg(feature = "http1")]
use hyper_util::rt::TokioTimer;

#[cfg(feature = "http2")]
use {crate::server::PrefaceDeadline, hyper_util::rt::TokioExecutor};

#[cfg(all(feature = "http1", feature = "http2"))]
use hyper_util::server::conn::auto;

#[cfg(all(feature = "http2", not(feature = "http1")))]
use hyper::server::conn::http2;

#[cfg(all(feature = "http1", not(feature = "http2")))]
use hyper::server::conn::http1;

/// Represents local development certificates mode
#[derive(Debug)]
#[cfg(feature = "dev-cert")]
pub enum DevCertMode {
    /// Always creates self-signed certificates if they're missing
    Auto,
    /// Asks whether to create of not self-signed certificates if they're missing
    Ask,
}

pub(super) mod https_redirect;

const CERT_FILE_NAME: &str = "cert.pem";
const KEY_FILE_NAME: &str = "key.pem";
const DEFAULT_PORT: u16 = 7879;
const DEFAULT_MAX_AGE: u64 = 31_536_000; // seconds = 1 year

/// Represents TLS (Transport Layer Security) configuration options
#[derive(Debug)]
#[non_exhaustive]
#[cfg_attr(feature = "config", derive(serde::Deserialize))]
#[cfg_attr(feature = "config", serde(default, deny_unknown_fields))]
pub struct TlsConfig {
    /// Path to a certificate
    pub cert: PathBuf,

    /// Path to a private key
    pub key: PathBuf,

    /// HTTPS redirection configuration options
    pub https_redirection_config: RedirectionConfig,

    /// HSTS configuration options
    pub(super) hsts_config: HstsConfig,

    /// Client Auth options
    pub(super) client_auth: ClientAuth,
}

/// Represents HTTPS redirection configuration options
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
#[cfg_attr(feature = "config", derive(serde::Deserialize))]
#[cfg_attr(feature = "config", serde(default, deny_unknown_fields))]
pub struct RedirectionConfig {
    /// Specifies whether HTTPS redirection is enabled
    ///
    /// Default: `false`
    pub enabled: bool,

    /// Specifies HTTP port for redirection middleware
    ///
    /// Default: `7879`
    pub http_port: u16,
}

/// Represents HSTS (HTTP Strict Transport Security Protocol) configuration options
#[derive(Debug, Clone)]
#[cfg_attr(feature = "config", derive(serde::Deserialize))]
#[cfg_attr(feature = "config", serde(default, deny_unknown_fields))]
pub struct HstsConfig {
    /// Specifies whether include a `preload` to HSTS header
    ///
    /// Default: `false`
    preload: bool,

    /// Specifies whether include an `includeSubDomains` to HSTS header
    ///
    /// Default: `false`
    include_sub_domains: bool,

    /// Max age for HSTS header in seconds.
    ///
    /// Default: 31536000 (1 year)
    #[cfg_attr(feature = "config", serde(deserialize_with = "deser_duration_secs"))]
    max_age: Duration,

    /// A list of hosts names that will not add the HSTS header.
    exclude_hosts: Vec<String>,
}

/// Represents HSTS (HTTP Strict Transport Security Protocol) header
#[derive(Debug, Clone)]
pub struct HstsHeader {
    /// Inner [`HeaderValue`]
    inner: HeaderValue,

    /// Host names that are not sent the HSTS header, normalized and lowercased
    exclude_hosts: Vec<String>,
}

/// Represents a type of Client Auth
#[derive(Debug, PartialEq)]
pub(super) enum ClientAuth {
    None,
    Optional(PathBuf),
    Required(PathBuf),
}

#[cfg(feature = "config")]
impl<'de> serde::Deserialize<'de> for ClientAuth {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Helper {
            r#type: String,
            path: Option<PathBuf>,
        }
        let h = Helper::deserialize(d)?;
        match h.r#type.as_str() {
            "None" => Ok(ClientAuth::None),
            "Optional" => h
                .path
                .map(ClientAuth::Optional)
                .ok_or_else(|| serde::de::Error::missing_field("path")),
            "Required" => h
                .path
                .map(ClientAuth::Required)
                .ok_or_else(|| serde::de::Error::missing_field("path")),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["None", "Optional", "Required"],
            )),
        }
    }
}

/// Deserializes a `Duration` from a `u64` number of seconds.
#[cfg(feature = "config")]
fn deser_duration_secs<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    use serde::Deserialize;
    let secs = u64::deserialize(d)?;
    Ok(Duration::from_secs(secs))
}

impl Default for RedirectionConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            http_port: DEFAULT_PORT,
        }
    }
}

impl Default for HstsConfig {
    fn default() -> Self {
        Self {
            preload: false,
            include_sub_domains: false,
            max_age: Duration::from_secs(DEFAULT_MAX_AGE),
            exclude_hosts: Vec::new(),
        }
    }
}

impl Default for TlsConfig {
    fn default() -> Self {
        let path = std::env::current_dir().unwrap_or_default();

        let cert = path.join(CERT_FILE_NAME);
        let key = path.join(KEY_FILE_NAME);
        Self {
            https_redirection_config: RedirectionConfig::default(),
            client_auth: ClientAuth::None,
            hsts_config: HstsConfig::default(),
            key,
            cert,
        }
    }
}

impl fmt::Display for HstsConfig {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "max-age={}", self.max_age.as_secs())?;

        if self.include_sub_domains {
            f.write_str("; includeSubDomains")?;
        }

        if self.preload {
            f.write_str("; preload")?;
        }

        Ok(())
    }
}

impl HstsConfig {
    /// Enables `preload` in the HSTS header.
    ///
    /// # Panics
    /// if `max_age` is less than 1 year (31,536,000 seconds).
    ///
    /// Default: disabled.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tls(|tls| tls.with_hsts(|hsts| hsts.with_preload()));
    /// ```
    pub fn with_preload(mut self) -> Self {
        assert!(
            validate_max_age(self.max_age),
            "HSTS preload requires max_age >= 1 year (got {:?}).",
            self.max_age
        );
        self.preload = true;
        self
    }

    /// Disables `preload` in the HSTS header.
    ///
    /// Default: disabled.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tls(|tls| tls.with_hsts(|hsts| hsts.without_preload()));
    /// ```
    pub fn without_preload(mut self) -> Self {
        self.preload = false;
        self
    }

    /// Enables `includeSubDomains` in the HSTS header.
    ///
    /// Default: disabled.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tls(|tls| tls.with_hsts(|hsts| hsts.with_sub_domains()));
    /// ```
    pub fn with_sub_domains(mut self) -> Self {
        self.include_sub_domains = true;
        self
    }

    /// Disables `includeSubDomains` in the HSTS header.
    ///
    /// Default: disabled.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tls(|tls| tls.with_hsts(|hsts| hsts.without_sub_domains()));
    /// ```
    pub fn without_sub_domains(mut self) -> Self {
        self.include_sub_domains = false;
        self
    }

    /// Configures `max_age` for HSTS header
    ///
    /// # Panics
    ///
    /// Panics if `max_age` is less than 1 year (31,536,000 seconds) and `preload` is enabled.
    ///
    /// Default: 1 year (31,536,000 seconds)
    ///
    /// # Example
    /// ```no_run
    /// use std::time::Duration;
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tls(|tls| tls.with_hsts(|hsts| hsts.with_max_age(Duration::from_secs(63_072_000))));
    /// ```
    pub fn with_max_age(mut self, max_age: Duration) -> Self {
        assert!(
            !self.preload || validate_max_age(max_age),
            "HSTS preload is enabled but max_age {:?} < 1 year.",
            max_age
        );
        self.max_age = max_age;
        self
    }

    /// Configures a list of host names that will not add the HSTS header.
    ///
    /// A host is matched by its name alone: a browser keeps an HSTS policy per host name and
    /// applies it whatever port the host is reached on, so `example.com` also excludes
    /// `example.com:8443`, and a port written here is ignored. Case, surrounding whitespace
    /// and a trailing dot are ignored as well.
    ///
    /// Default: empty list
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tls(|tls| tls.with_hsts(|hsts| hsts.with_exclude_hosts(["localhost", "127.0.0.1"])));
    /// ```
    pub fn with_exclude_hosts<I, S>(mut self, hosts: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.exclude_hosts = hosts.into_iter().map(|h| h.as_ref().to_owned()).collect();
        self
    }
}

#[inline(always)]
fn validate_max_age(max_age: Duration) -> bool {
    max_age >= Duration::from_secs(DEFAULT_MAX_AGE)
}

impl HstsHeader {
    /// Creates a new [`HstsHeader`]
    #[inline]
    pub(super) fn new(config: HstsConfig) -> Self {
        let mut value = String::with_capacity(64);

        use std::fmt::Write;
        write!(&mut value, "max-age={}", config.max_age.as_secs()).expect("valid HSTS header");

        if config.include_sub_domains {
            value.push_str("; includeSubDomains");
        }

        if config.preload {
            value.push_str("; preload");
        }

        let header_value = HeaderValue::from_str(&value).expect("valid HSTS header");

        // Normalized here rather than where the hosts are configured: a configuration read from
        // a file never passes through `HstsConfig::with_exclude_hosts`, and this is the one
        // point every configuration goes through on its way to a running server
        let exclude_hosts = config
            .exclude_hosts
            .iter()
            .map(|host| normalize_host(host).to_ascii_lowercase())
            .collect();

        Self {
            exclude_hosts,
            inner: header_value,
        }
    }

    /// Providea clone of the HSTS HTTP header value
    #[inline]
    pub(super) fn value(&self) -> HeaderValue {
        self.inner.clone()
    }

    /// Whether a request is to be answered with the header: every request is, except one
    /// addressed to an excluded host
    #[inline]
    pub(crate) fn applies_to(&self, uri: &Uri, headers: &HeaderMap) -> bool {
        if self.exclude_hosts.is_empty() {
            return true;
        }

        request_authority(uri, headers).is_none_or(|authority| {
            let host = normalize_host(authority);
            !self
                .exclude_hosts
                .iter()
                .any(|excluded| excluded.eq_ignore_ascii_case(host))
        })
    }
}

impl TlsConfig {
    /// Creates a new, default TLS configuration
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a configuration by loading cert and key files with default names from a specified folder
    pub fn from_pem(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        let cert = path.join(CERT_FILE_NAME);
        let key = path.join(KEY_FILE_NAME);
        Self {
            https_redirection_config: RedirectionConfig::default(),
            client_auth: ClientAuth::None,
            hsts_config: HstsConfig::default(),
            key,
            cert,
        }
    }

    /// Creates a configuration by specifying a path to cert and key files specifically
    pub fn from_pem_files(cert_file_path: &str, key_file_path: &str) -> Self {
        Self {
            key: key_file_path.into(),
            cert: cert_file_path.into(),
            client_auth: ClientAuth::None,
            https_redirection_config: RedirectionConfig::default(),
            hsts_config: HstsConfig::default(),
        }
    }

    /// Sets the cert and key files with default names, `cert.pem` and `key.pem`, from the
    /// specified folder
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// // reads `tls/cert.pem` and `tls/key.pem`
    /// let app = App::new().with_tls(|tls| tls.set_pem("tls"));
    /// ```
    pub fn set_pem(mut self, path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        self.key = path.join(KEY_FILE_NAME);
        self.cert = path.join(CERT_FILE_NAME);
        self
    }

    /// Sets the path to the certificate file
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_tls(|tls| tls
    ///     .with_cert_path("/etc/volga/fullchain.pem")
    ///     .with_key_path("/etc/volga/privkey.pem"));
    /// ```
    pub fn with_cert_path(mut self, path: impl AsRef<Path>) -> Self {
        self.cert = path.as_ref().into();
        self
    }

    /// Sets the path to the private key file
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_tls(|tls| tls
    ///     .with_cert_path("/etc/volga/fullchain.pem")
    ///     .with_key_path("/etc/volga/privkey.pem"));
    /// ```
    pub fn with_key_path(mut self, path: impl AsRef<Path>) -> Self {
        self.key = path.as_ref().into();
        self
    }

    /// Configures the trust anchor for optional TLS client authentication.
    ///
    /// Default: `None`
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tls(|tls| tls.with_optional_client_auth("/etc/volga/client-ca.pem"));
    /// ```
    pub fn with_optional_client_auth(mut self, path: impl AsRef<Path>) -> Self {
        self.client_auth = ClientAuth::Optional(path.as_ref().into());
        self
    }

    /// Configures the trust anchor for required TLS client authentication.
    ///
    /// Default: `None`
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tls(|tls| tls.with_required_client_auth("/etc/volga/client-ca.pem"));
    /// ```
    pub fn with_required_client_auth(mut self, path: impl AsRef<Path>) -> Self {
        self.client_auth = ClientAuth::Required(path.as_ref().into());
        self
    }

    /// Configures web server to redirect HTTP requests to HTTPS
    ///
    /// Default: `false`
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_tls(|tls| tls.with_https_redirection());
    /// ```
    pub fn with_https_redirection(mut self) -> Self {
        self.https_redirection_config.enabled = true;
        self
    }

    /// Configures the port for HTTP listener that redirects to HTTPS
    ///
    /// Default: `7879`
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new().with_tls(|tls| tls
    ///     .with_https_redirection()
    ///     .with_http_port(8080));
    /// ```
    pub fn with_http_port(mut self, port: u16) -> Self {
        self.https_redirection_config.http_port = port;
        self
    }

    /// Configures HSTS header.
    /// If HSTS has already been preconfigured, it does not overwrite it
    ///
    /// Default values:
    /// - preload: `false`
    /// - include_sub_domains: `false`
    /// - max-age: 1 year (31,536,000 seconds)
    /// - exclude_hosts: empty list
    ///
    /// # Example
    /// ```no_run
    /// use volga::tls::TlsConfig;
    ///
    /// let tls = TlsConfig::new()
    ///     .with_hsts(|hsts| hsts.without_preload());
    /// ```
    pub fn with_hsts<T>(mut self, config: T) -> Self
    where
        T: FnOnce(HstsConfig) -> HstsConfig,
    {
        self.hsts_config = config(self.hsts_config);
        self
    }

    /// Configures HSTS header
    ///
    /// Default values:
    /// - preload: `false`
    /// - include_sub_domains: `false`
    /// - max-age: 1 year (31,536,000 seconds)
    /// - exclude_hosts: empty list
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, tls::{HstsConfig, TlsConfig}};
    ///
    /// let tls = TlsConfig::new().set_hsts(HstsConfig::default().with_sub_domains());
    /// let app = App::new().set_tls(tls);
    /// ```
    pub fn set_hsts(mut self, hsts_config: HstsConfig) -> Self {
        self.hsts_config = hsts_config;
        self
    }

    /// Enables self-signed TLS certificates during local development.
    ///
    /// - With [`DevCertMode::Auto`] - if certificates are missing, it will automatically generate them.
    /// - With [`DevCertMode::Ask`] - if certificates are missing, the user will be prompted to generate them.
    /// - In release mode, this function does nothing.
    ///
    /// If TLS was already preconfigured, it does not overwrite it
    /// ```no_run
    /// use volga::{App, tls::DevCertMode};
    ///
    /// let app = App::new()
    ///     .with_tls(|tls| tls
    ///         .with_dev_cert(DevCertMode::Ask));
    /// ```
    #[cfg(feature = "dev-cert")]
    pub fn with_dev_cert(self, _mode: DevCertMode) -> Self {
        // do nothing for release mode
        #[cfg(not(debug_assertions))]
        {
            return self;
        }
        #[cfg(debug_assertions)]
        {
            use volga_dev_cert::{DEV_CERT_NAMES, ask_generate, dev_cert_exists, generate};

            if dev_cert_exists() {
                return self.use_dev_cert();
            }

            #[inline]
            fn generate_impl(tls: TlsConfig) -> TlsConfig {
                if let Err(_err) = generate(
                    DEV_CERT_NAMES
                        .iter()
                        .map(|n| n.to_string())
                        .collect::<Vec<_>>(),
                ) {
                    #[cfg(feature = "tracing")]
                    tracing::error!("Failed to generate self-signed TLS certificates: {_err:#}");
                    return tls;
                }
                tls.use_dev_cert()
            }

            match _mode {
                DevCertMode::Auto => generate_impl(self),
                DevCertMode::Ask => match ask_generate() {
                    Ok(true) => generate_impl(self),
                    Ok(false) => self,
                    Err(_err) => {
                        #[cfg(feature = "tracing")]
                        tracing::error!("Failed to ask for certificate generation: {_err:#}");
                        self
                    }
                },
            }
        }
    }

    /// Enables default self-signed development certificates
    #[inline]
    #[cfg(feature = "dev-cert")]
    pub(super) fn use_dev_cert(self) -> Self {
        self.with_cert_path(volga_dev_cert::get_cert_path())
            .with_key_path(volga_dev_cert::get_signing_key_path())
    }

    pub(super) fn build(self) -> Result<ServerConfig, Error> {
        let certs = Self::load_cert_file(&self.cert)?;
        let key = Self::load_key_file(&self.key)?;

        // aws-lc-rs is named rather than taken from the process-wide default
        // provider, which rustls picks only when exactly one provider is
        // compiled in: another crate enabling `rustls/ring` would leave none
        let provider = Arc::new(aws_lc_rs::default_provider());
        let builder = ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(Error::from)?;

        let builder = match self.client_auth {
            ClientAuth::None => builder.with_no_client_auth(),
            ClientAuth::Optional(trust_anchor) => {
                let verifier = WebPkiClientVerifier::builder_with_provider(
                    Self::read_trust_anchor(trust_anchor)?.into(),
                    provider,
                )
                .allow_unauthenticated()
                .build()
                .map_err(Error::from)?;
                builder.with_client_cert_verifier(verifier)
            }
            ClientAuth::Required(trust_anchor) => {
                let verifier = WebPkiClientVerifier::builder_with_provider(
                    Self::read_trust_anchor(trust_anchor)?.into(),
                    provider,
                )
                .build()
                .map_err(Error::from)?;
                builder.with_client_cert_verifier(verifier)
            }
        };

        let mut config = builder.with_single_cert(certs, key).map_err(Error::from)?;

        config.alpn_protocols = vec![
            #[cfg(feature = "http2")]
            b"h2".into(),
            b"http/1.1".into(),
        ];

        Ok(config)
    }

    #[inline]
    fn load_cert_file<'a>(path: impl AsRef<Path>) -> Result<Vec<CertificateDer<'a>>, Error> {
        CertificateDer::pem_file_iter(path)
            .map_err(Error::from)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(Error::from)
    }

    #[inline]
    fn load_key_file<'a>(path: impl AsRef<Path>) -> Result<PrivateKeyDer<'a>, Error> {
        PrivateKeyDer::from_pem_file(path).map_err(Error::from)
    }

    fn read_trust_anchor(path: impl AsRef<Path>) -> Result<RootCertStore, Error> {
        let trust_anchors = Self::load_cert_file(path)?;
        let mut store = RootCertStore::empty();
        let (added, _skipped) = store.add_parsable_certificates(trust_anchors);
        if added == 0 {
            return Err(Error::server_error(
                "TLS config error: certificate parse error",
            ));
        }
        Ok(store)
    }
}

impl crate::error::IntoError for tokio_rustls::rustls::Error {
    #[inline]
    fn into_error(self) -> Error {
        Error::server_error(format!("TLS config error: {self}"))
    }
}

impl crate::error::IntoError for tokio_rustls::rustls::pki_types::pem::Error {
    fn into_error(self) -> Error {
        Error::server_error(format!("TLS config error: {self}"))
    }
}

impl crate::error::IntoError for tokio_rustls::rustls::server::VerifierBuilderError {
    #[inline]
    fn into_error(self) -> Error {
        Error::server_error(format!("TLS config error: {self}"))
    }
}

/// TLS specific impl for [`AppInstance`]
impl AppEnv {
    #[inline]
    pub(super) fn acceptor(&self) -> Option<TlsAcceptor> {
        self.acceptor.clone()
    }
}

/// TLS specific impl for [`App`]
impl App {
    /// Configures web server with specified TLS configuration
    ///
    /// Default: `None`
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// let app = App::new()
    ///     .with_tls(|tls| tls.with_https_redirection());
    /// ```
    ///
    /// If TLS was already preconfigured, it does not overwrite it
    /// ```no_run
    /// use volga::App;
    /// use volga::tls::TlsConfig;
    ///
    /// let app = App::new()
    ///     .set_tls(TlsConfig::new().with_https_redirection()) // enables HTTP -> HTTPS redirection
    ///     .with_tls(|tls| tls.with_http_port(5001));           // sets a specific HTTP port, redirections remain enabled
    /// ```
    pub fn with_tls<T>(mut self, config: T) -> Self
    where
        T: FnOnce(TlsConfig) -> TlsConfig,
    {
        let tls = self.tls_config.unwrap_or_default();
        self.tls_config = Some(config(tls));
        self
    }

    /// Configures a web server with a specified TLS configuration
    ///
    /// Default: `None`
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, tls::TlsConfig};
    ///
    /// let app = App::new().set_tls(TlsConfig::from_pem("tls"));
    /// ```
    pub fn set_tls(mut self, config: TlsConfig) -> Self {
        self.tls_config = Some(config);
        self
    }

    /// If the [`TlsConfig`] has been specified, it configures HSTS header.
    /// If HSTS has already been preconfigured, it does not overwrite it
    ///
    /// Default values:
    /// - preload: `false`
    /// - include_sub_domains: `false`
    /// - max-age: 1 year (31,536,000 seconds)
    /// - exclude_hosts: empty list
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    /// use volga::tls::TlsConfig;
    ///
    /// let app = App::new()
    ///     .set_tls(TlsConfig::new())
    ///     .with_hsts(|hsts| hsts.with_preload().with_sub_domains());
    /// ```
    pub fn with_hsts<T>(mut self, config: T) -> Self
    where
        T: FnOnce(HstsConfig) -> HstsConfig,
    {
        self.tls_config = self
            .tls_config
            .map(|tls| tls.set_hsts(config(HstsConfig::default())));
        self
    }

    /// If the [`TlsConfig`] has been specified, it configures HSTS header
    ///
    /// Default values:
    /// - preload: `false`
    /// - include_sub_domains: `false`
    /// - max-age: 1 year (31,536,000 seconds)
    /// - exclude_hosts: empty list
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    /// use volga::tls::{TlsConfig, HstsConfig};
    ///
    /// let app = App::new()
    ///     .set_tls(TlsConfig::new())
    ///     .set_hsts(HstsConfig::default());
    /// ```
    pub fn set_hsts(mut self, hsts_config: HstsConfig) -> Self {
        self.tls_config = self.tls_config.map(|config| config.set_hsts(hsts_config));
        self
    }

    /// Serves the HTTPS redirection on `http_port` until the server shuts down.
    ///
    /// The returned task ends once the listener's own connections have drained or been closed,
    /// so the caller awaits it to return with none of them still running. The connections are
    /// held to the limits of the server's own port: they count towards `connections`, and have
    /// `header_read_timeout` to send the head of a request.
    #[must_use = "the redirection listener has to be awaited for its connections to be drained"]
    pub(super) fn run_https_redirection_middleware(
        socket: SocketAddr,
        http_port: u16,
        shutdown_tx: Arc<watch::Sender<()>>,
        shutdown_timeout: Duration,
        header_read_timeout: Option<Duration>,
        connections: ConnectionLimit,
    ) -> JoinHandle<()> {
        tokio::spawn(async move {
            let https_port = socket.port();
            let socket = SocketAddr::new(socket.ip(), http_port);
            #[cfg(feature = "tracing")]
            tracing::info!("listening on: http://{socket}");

            if let Ok(tcp_listener) = TcpListener::bind(socket).await {
                let graceful_shutdown = GracefulShutdown::new();
                let force_close = CancellationToken::new();
                loop {
                    let stream = tokio::select! {
                        _ = shutdown_tx.closed() => break,
                        stream = accept(&tcp_listener) => stream,
                    };
                    let Ok(permit) = connections.try_acquire() else {
                        continue;
                    };
                    Self::serve_http_redirection(
                        https_port,
                        stream,
                        permit,
                        header_read_timeout,
                        &graceful_shutdown,
                        force_close.child_token(),
                    );
                }
                let _drained =
                    drain_connections(graceful_shutdown, shutdown_timeout, &force_close).await;
                #[cfg(feature = "tracing")]
                if _drained {
                    tracing::info!("shutting down HTTPS redirection...");
                }
            } else {
                #[cfg(feature = "tracing")]
                tracing::error!("unable to start HTTPS redirection listener");
            }
        })
    }

    #[inline]
    fn serve_http_redirection(
        https_port: u16,
        stream: TcpStream,
        permit: Option<OwnedSemaphorePermit>,
        header_read_timeout: Option<Duration>,
        graceful_shutdown: &GracefulShutdown,
        closed: CancellationToken,
    ) {
        // Telling HTTP/1 from HTTP/2, or waiting for the HTTP/2 preface, is timed apart from
        // the head of a request, as it is on the server's own port
        #[cfg(feature = "http2")]
        let stream = PrefaceDeadline::new(stream, header_read_timeout, false);
        let io = TokioIo::new(stream);
        let watcher = graceful_shutdown.watcher();

        tokio::spawn(async move {
            let _permit = permit;

            #[cfg(all(feature = "http1", not(feature = "http2")))]
            let mut connection_builder = http1::Builder::new();
            #[cfg(all(feature = "http1", not(feature = "http2")))]
            connection_builder
                .timer(TokioTimer::new())
                .header_read_timeout(header_read_timeout);

            // A plain-HTTP port is where a browser arrives with HTTP/1.1, so with HTTP/2 enabled
            // as well the listener has to tell the two apart rather than expect HTTP/2 alone
            #[cfg(all(feature = "http1", feature = "http2"))]
            let mut connection_builder = auto::Builder::new(TokioExecutor::new());
            #[cfg(all(feature = "http1", feature = "http2"))]
            connection_builder
                .http1()
                .timer(TokioTimer::new())
                .header_read_timeout(header_read_timeout);

            #[cfg(all(feature = "http2", not(feature = "http1")))]
            let connection_builder = http2::Builder::new(TokioExecutor::new());

            let connection = connection_builder
                .serve_connection(io, HttpsRedirectionMiddleware::new(https_port));

            tokio::select! {
                result = watcher.watch(connection) => {
                    if let Err(_err) = result {
                        #[cfg(all(feature = "tracing", feature = "http1", feature = "http2"))]
                        log_connection_error(&*_err);
                        #[cfg(all(
                            feature = "tracing",
                            not(all(feature = "http1", feature = "http2"))
                        ))]
                        log_connection_error(&_err);
                    }
                },
                _ = closed.cancelled() => {},
            }
        });
    }
}

/// Reduces a host, or the authority naming it, to the host name HSTS compares: surrounding
/// whitespace, a userinfo, any port and a trailing dot are dropped, so
/// `user@Example.com.:8443` becomes `Example.com`. Borrow-only - case is preserved, so
/// compare results with [`str::eq_ignore_ascii_case`], or lowercase once when storing, as
/// `HstsHeader::new` does.
#[inline]
fn normalize_host(host: &str) -> &str {
    authority_host(host.trim()).trim_end_matches('.')
}

/// The host of an authority, borrowed from it: a userinfo and any port are dropped, so
/// `user@Example.com.:8443` becomes `Example.com.`, and an IPv6 literal keeps its brackets.
#[inline]
fn authority_host(authority: &str) -> &str {
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);

    match host.strip_prefix('[') {
        // An IPv6 literal carries colons of its own, so its port can only follow the bracket
        Some(literal) => literal.find(']').map_or(host, |end| &host[..end + 2]),
        None => host.split_once(':').map_or(host, |(name, _)| name),
    }
}

/// The authority a request is addressed to: the one its target carries, if any, and its
/// `Host` header otherwise.
///
/// Reading the header alone finds nothing over HTTP/2, which sends the host as the
/// `:authority` pseudo-header - it lands in the request URI and never becomes a `Host` header
/// (RFC 9113 Section 8.3.1). An HTTP/1.1 target in absolute form carries one as well, and
/// RFC 9112 Section 3.2.2 has it take precedence over `Host`.
///
/// A `Host` header that appears more than once, or whose value is empty or not made of the
/// bytes of `uri-host [ ":" port ]`, yields `None`: RFC 9112 Section 3.2 has such a request
/// rejected rather than read. Nothing is copied: the value returned borrows the request.
#[inline]
fn request_authority<'a>(uri: &'a Uri, headers: &'a HeaderMap) -> Option<&'a str> {
    if let Some(authority) = uri.authority() {
        return Some(authority.as_str());
    }

    match HostHeader::of(headers) {
        HostHeader::One(host) if is_valid_host(host.as_bytes()) => host.to_str().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CERT_FILE_NAME, ClientAuth, DEFAULT_MAX_AGE, DEFAULT_PORT, HstsConfig, KEY_FILE_NAME,
        RedirectionConfig, TlsConfig, authority_host, normalize_host,
    };
    use super::{HeaderMap, HeaderValue, Uri, request_authority};
    use crate::headers::HOST;
    use crate::{App, tls::HstsHeader};
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn it_creates_new_tls_config() {
        let tls_config = TlsConfig::new();

        let path = std::env::current_dir().unwrap_or_default();

        assert_eq!(tls_config.key, path.join(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, path.join(CERT_FILE_NAME));
        assert_eq!(tls_config.client_auth, ClientAuth::None);

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 0);
        assert_eq!(
            tls_config.hsts_config.max_age,
            Duration::from_secs(DEFAULT_MAX_AGE)
        );
        assert!(!tls_config.hsts_config.preload);
        assert!(!tls_config.hsts_config.include_sub_domains);

        assert!(!tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_does_not_take_the_process_default_crypto_provider() {
        use tokio_rustls::rustls::{
            CipherSuite,
            crypto::{CryptoProvider, aws_lc_rs},
        };

        fn suites(provider: &CryptoProvider) -> Vec<CipherSuite> {
            provider.cipher_suites.iter().map(|s| s.suite()).collect()
        }

        // a process default that differs from aws-lc-rs's own provider:
        // a config taking the default, as `ServerConfig::builder` does,
        // would end up with this one. Nothing else in this test binary
        // installs a default, since the server no longer reads it
        let mut narrowed = aws_lc_rs::default_provider();
        narrowed.cipher_suites.truncate(1);
        let _ = narrowed.install_default();
        let default = CryptoProvider::get_default().expect("a process default is installed");
        let expected = suites(&aws_lc_rs::default_provider());
        assert_ne!(suites(default), expected);

        let tls = || TlsConfig::from_pem_files("tests/tls/server.pem", "tests/tls/server.key");
        for config in [
            tls(),
            tls().with_optional_client_auth("tests/tls/ca.pem"),
            tls().with_required_client_auth("tests/tls/ca.pem"),
        ] {
            let config = config.build().unwrap();
            assert_eq!(suites(config.crypto_provider()), expected);
        }
    }

    #[test]
    fn it_creates_default_tls_config() {
        let tls_config = TlsConfig::default();

        let path = std::env::current_dir().unwrap_or_default();

        assert_eq!(tls_config.key, path.join(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, path.join(CERT_FILE_NAME));
        assert_eq!(tls_config.client_auth, ClientAuth::None);

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 0);
        assert_eq!(
            tls_config.hsts_config.max_age,
            Duration::from_secs(DEFAULT_MAX_AGE)
        );
        assert!(!tls_config.hsts_config.preload);
        assert!(!tls_config.hsts_config.include_sub_domains);

        assert!(!tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_creates_tls_config_from_pem() {
        let tls_config = TlsConfig::from_pem("tls");

        let path = PathBuf::from("tls");

        assert_eq!(tls_config.key, path.join(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, path.join(CERT_FILE_NAME));
        assert_eq!(tls_config.client_auth, ClientAuth::None);

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 0);
        assert_eq!(
            tls_config.hsts_config.max_age,
            Duration::from_secs(DEFAULT_MAX_AGE)
        );
        assert!(!tls_config.hsts_config.preload);
        assert!(!tls_config.hsts_config.include_sub_domains);

        assert!(!tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_creates_tls_config_with_set_hsts() {
        let tls_config = TlsConfig::from_pem("tls").set_hsts(HstsConfig {
            max_age: Duration::from_secs(1),
            preload: false,
            include_sub_domains: false,
            exclude_hosts: vec!["example.com".to_string()],
        });

        let path = PathBuf::from("tls");

        assert_eq!(tls_config.key, path.join(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, path.join(CERT_FILE_NAME));
        assert_eq!(tls_config.client_auth, ClientAuth::None);

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 1);
        assert_eq!(tls_config.hsts_config.max_age, Duration::from_secs(1));
        assert!(!tls_config.hsts_config.preload);
        assert!(!tls_config.hsts_config.include_sub_domains);

        assert!(!tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_creates_tls_config_with_hsts() {
        let tls_config = TlsConfig::from_pem("tls").with_hsts(|hsts| {
            hsts.with_exclude_hosts(["example.com"])
                .without_preload()
                .without_sub_domains()
                .with_max_age(Duration::from_secs(1))
        });

        let path = PathBuf::from("tls");

        assert_eq!(tls_config.key, path.join(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, path.join(CERT_FILE_NAME));
        assert_eq!(tls_config.client_auth, ClientAuth::None);

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 1);
        assert_eq!(tls_config.hsts_config.max_age, Duration::from_secs(1));
        assert!(!tls_config.hsts_config.preload);
        assert!(!tls_config.hsts_config.include_sub_domains);

        assert!(!tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_creates_tls_config_with_hsts_preload() {
        let tls_config = TlsConfig::from_pem("tls").with_hsts(|h| h.with_preload());

        let path = PathBuf::from("tls");

        assert_eq!(tls_config.key, path.join(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, path.join(CERT_FILE_NAME));
        assert_eq!(tls_config.client_auth, ClientAuth::None);

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 0);
        assert_eq!(
            tls_config.hsts_config.max_age,
            Duration::from_secs(DEFAULT_MAX_AGE)
        );
        assert!(tls_config.hsts_config.preload);
        assert!(!tls_config.hsts_config.include_sub_domains);

        assert!(!tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_creates_tls_config_with_hsts_sub_domains() {
        let tls_config = TlsConfig::from_pem("tls").with_hsts(|h| h.with_sub_domains());

        let path = PathBuf::from("tls");

        assert_eq!(tls_config.key, path.join(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, path.join(CERT_FILE_NAME));
        assert_eq!(tls_config.client_auth, ClientAuth::None);

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 0);
        assert_eq!(
            tls_config.hsts_config.max_age,
            Duration::from_secs(DEFAULT_MAX_AGE)
        );
        assert!(!tls_config.hsts_config.preload);
        assert!(tls_config.hsts_config.include_sub_domains);

        assert!(!tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_creates_tls_config_with_hsts_max_age() {
        let tls_config =
            TlsConfig::from_pem("tls").with_hsts(|h| h.with_max_age(Duration::from_secs(5)));

        let path = PathBuf::from("tls");

        assert_eq!(tls_config.key, path.join(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, path.join(CERT_FILE_NAME));
        assert_eq!(tls_config.client_auth, ClientAuth::None);

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 0);
        assert_eq!(tls_config.hsts_config.max_age, Duration::from_secs(5));
        assert!(!tls_config.hsts_config.preload);
        assert!(!tls_config.hsts_config.include_sub_domains);

        assert!(!tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_creates_tls_config_with_hsts_exclude_hosts() {
        let tls_config =
            TlsConfig::from_pem("tls").with_hsts(|h| h.with_exclude_hosts(["example.com"]));

        let path = PathBuf::from("tls");

        assert_eq!(tls_config.key, path.join(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, path.join(CERT_FILE_NAME));
        assert_eq!(tls_config.client_auth, ClientAuth::None);

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 1);
        assert_eq!(
            tls_config.hsts_config.max_age,
            Duration::from_secs(DEFAULT_MAX_AGE)
        );
        assert!(!tls_config.hsts_config.preload);
        assert!(!tls_config.hsts_config.include_sub_domains);

        assert!(!tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_creates_default_hsts_config() {
        let hsts_config = HstsConfig::default();

        assert_eq!(hsts_config.exclude_hosts.len(), 0);
        assert_eq!(hsts_config.max_age, Duration::from_secs(DEFAULT_MAX_AGE));
        assert!(!hsts_config.preload);
        assert!(!hsts_config.include_sub_domains);
    }

    #[test]
    fn it_creates_default_redirect_config() {
        let https_redirection_config = RedirectionConfig::default();

        assert!(!https_redirection_config.enabled);
        assert_eq!(https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_displays_hsts_config() {
        let hsts_config = HstsConfig::default();

        let hsts_string = hsts_config.to_string();

        assert_eq!(hsts_string, "max-age=31536000");
    }

    #[test]
    fn it_creates_app_with_tls_config_and_hsts_custom_config() {
        let app = App::new()
            .with_tls(|tls| tls.with_https_redirection())
            .with_hsts(|hsts| {
                hsts.with_max_age(Duration::from_secs(1))
                    .without_preload()
                    .without_sub_domains()
                    .with_exclude_hosts(["example.com"])
            });

        let tls_config = app.tls_config.unwrap();

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 1);
        assert_eq!(tls_config.hsts_config.max_age, Duration::from_secs(1));
        assert!(!tls_config.hsts_config.preload);
        assert!(!tls_config.hsts_config.include_sub_domains);

        assert!(tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_creates_app_with_tls_config_and_sets_hsts_custom_config() {
        let hsts = HstsConfig::default()
            .with_max_age(Duration::from_secs(1))
            .without_preload()
            .without_sub_domains()
            .with_exclude_hosts(["example.com"]);

        let app = App::new()
            .with_tls(|tls| tls.with_https_redirection())
            .set_hsts(hsts);

        let tls_config = app.tls_config.unwrap();

        assert_eq!(tls_config.hsts_config.exclude_hosts.len(), 1);
        assert_eq!(tls_config.hsts_config.max_age, Duration::from_secs(1));
        assert!(!tls_config.hsts_config.preload);
        assert!(!tls_config.hsts_config.include_sub_domains);

        assert!(tls_config.https_redirection_config.enabled);
        assert_eq!(tls_config.https_redirection_config.http_port, DEFAULT_PORT);
    }

    #[test]
    fn it_sets_tls_key_and_cert() {
        let app = App::new().with_tls(|tls| {
            tls.with_key_path(KEY_FILE_NAME)
                .with_cert_path(CERT_FILE_NAME)
        });

        let tls_config = app.tls_config.unwrap();

        assert_eq!(tls_config.key, PathBuf::from(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, PathBuf::from(CERT_FILE_NAME));
    }

    #[test]
    fn it_sets_tls_pem() {
        let app = App::new().with_tls(|tls| tls.set_pem("tls"));

        let path = PathBuf::from("tls");
        let tls_config = app.tls_config.unwrap();

        assert_eq!(tls_config.key, path.join(KEY_FILE_NAME));
        assert_eq!(tls_config.cert, path.join(CERT_FILE_NAME));
    }

    #[test]
    fn it_creates_hsts_header() {
        let hsts_config = HstsConfig::default().with_exclude_hosts(["www.example.com"]);

        let hsts_header = HstsHeader::new(hsts_config);

        assert_eq!(hsts_header.exclude_hosts, &["www.example.com"]);
        assert_eq!(hsts_header.inner, "max-age=31536000");
    }

    #[test]
    fn it_normalizes_host_without_allocating() {
        assert_eq!(normalize_host(" example.com. "), "example.com");
        assert_eq!(authority_host("user@Example.com.:8443"), "Example.com.");
        assert_eq!(authority_host("[::1]:8443"), "[::1]");
        assert_eq!(authority_host("example.com"), "example.com");
        assert_eq!(normalize_host("Example.COM:443"), "Example.COM");
        assert_eq!(normalize_host("example.com:80"), "example.com");
        assert_eq!(normalize_host("example.com:8443"), "example.com");
        assert_eq!(normalize_host("example.com.:8443"), "example.com");
        assert_eq!(normalize_host("user@example.com:8443"), "example.com");
        assert_eq!(normalize_host("[::1]:8443"), "[::1]");
        assert_eq!(normalize_host("[::1]"), "[::1]");
        assert_eq!(normalize_host("127.0.0.1:8443"), "127.0.0.1");
    }

    #[test]
    fn it_normalizes_excluded_hosts() {
        let hsts_config = HstsConfig::default().with_exclude_hosts([
            "www.ExAmplE.com.",
            "www.ExAmplE.net:80",
            "www.ExAmplE.org:443",
            "www.ExAmplE.io:8443",
        ]);

        assert_eq!(
            HstsHeader::new(hsts_config).exclude_hosts,
            &[
                "www.example.com",
                "www.example.net",
                "www.example.org",
                "www.example.io"
            ]
        );
    }

    #[test]
    #[cfg(feature = "config")]
    fn it_normalizes_excluded_hosts_read_from_a_config_file() {
        let tls_config: TlsConfig = serde_json::from_value(serde_json::json!({
            "hsts_config": { "exclude_hosts": ["Example.COM.:443"] }
        }))
        .unwrap();

        let hsts_header = HstsHeader::new(tls_config.hsts_config);

        assert_eq!(hsts_header.exclude_hosts, &["example.com"]);
    }

    fn hsts_excluding(hosts: &[&str]) -> HstsHeader {
        HstsHeader::new(HstsConfig::default().with_exclude_hosts(hosts))
    }

    #[test]
    fn it_does_not_apply_hsts_to_a_host_named_by_the_host_header() {
        let (uri, headers) = uri_and_headers("/", &["Example.com:8443"]);

        assert!(!hsts_excluding(&["example.com"]).applies_to(&uri, &headers));
    }

    #[test]
    fn it_does_not_apply_hsts_to_a_host_named_by_the_request_target() {
        // An HTTP/2 request carries its host only as `:authority`
        let (uri, headers) = uri_and_headers("https://example.com:8443/", &[]);

        assert!(!hsts_excluding(&["example.com:443"]).applies_to(&uri, &headers));
    }

    #[test]
    fn it_applies_hsts_to_a_host_that_is_not_excluded() {
        let (uri, headers) = uri_and_headers("https://example.org/", &[]);
        assert!(hsts_excluding(&["example.com"]).applies_to(&uri, &headers));

        let (uri, headers) = uri_and_headers("/", &["sub.example.com"]);
        assert!(hsts_excluding(&["example.com"]).applies_to(&uri, &headers));
    }

    #[test]
    fn it_applies_hsts_to_a_request_with_no_host() {
        let (uri, headers) = uri_and_headers("/", &[]);

        assert!(hsts_excluding(&["example.com"]).applies_to(&uri, &headers));
    }

    #[test]
    fn it_applies_hsts_to_every_request_when_nothing_is_excluded() {
        let (uri, headers) = uri_and_headers("https://example.com/", &[]);

        assert!(hsts_excluding(&[]).applies_to(&uri, &headers));
    }

    #[test]
    #[should_panic]
    fn it_panics_on_with_preload_if_max_age_is_less_than_year() {
        let _ = HstsConfig::default()
            .with_max_age(Duration::from_secs(3600))
            .with_preload();
    }

    #[test]
    #[should_panic]
    fn it_panics_on_with_max_age_less_than_year_if_preload_enabled() {
        let _ = HstsConfig::default()
            .with_max_age(Duration::from_secs(3600))
            .with_preload();
    }

    fn uri_and_headers(uri: &'static str, hosts: &[&'static str]) -> (Uri, HeaderMap) {
        let mut headers = HeaderMap::new();
        for host in hosts {
            headers.append(HOST, HeaderValue::from_static(host));
        }
        (Uri::from_static(uri), headers)
    }

    #[test]
    fn it_reads_the_authority_from_the_request_target() {
        // What HTTP/2 hands over: `:authority` in the URI, no `Host` header
        let (uri, headers) = uri_and_headers("http://example.com:8080/path", &[]);

        assert_eq!(request_authority(&uri, &headers), Some("example.com:8080"));
    }

    #[test]
    fn it_reads_the_authority_from_the_host_header() {
        let (uri, headers) = uri_and_headers("/path", &["example.com"]);

        assert_eq!(request_authority(&uri, &headers), Some("example.com"));
    }

    #[test]
    fn it_prefers_the_request_target_to_the_host_header() {
        let (uri, headers) = uri_and_headers("http://example.com/path", &["example.net"]);

        assert_eq!(request_authority(&uri, &headers), Some("example.com"));
    }

    #[test]
    fn it_finds_no_authority_without_a_host() {
        let (uri, headers) = uri_and_headers("/path", &[]);

        assert_eq!(request_authority(&uri, &headers), None);
    }

    #[test]
    fn it_finds_no_authority_in_more_than_one_host_header() {
        let (uri, headers) = uri_and_headers("/path", &["example.com", "example.net"]);

        assert_eq!(request_authority(&uri, &headers), None);
    }

    #[test]
    fn it_finds_no_authority_in_a_host_header_that_is_not_visible_ascii() {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_bytes(b"exampl\xe9.com").unwrap());

        assert_eq!(
            request_authority(&Uri::from_static("/path"), &headers),
            None
        );
    }

    #[test]
    fn it_finds_no_authority_in_an_empty_or_invalid_host_header() {
        for host in ["", "exa mple.com", "user@example.com", "example.com/path"] {
            let (uri, headers) = uri_and_headers("/path", &[host]);

            assert_eq!(request_authority(&uri, &headers), None, "{host:?}");
        }
    }
}
