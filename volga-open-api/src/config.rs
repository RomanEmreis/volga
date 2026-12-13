//! Types and utils for OpenAPI configuration.

use super::ui::OpenApiUi;

pub(super) const DEFAULT_SPEC_PATH: &str = "/openapi.json";
const DEFAULT_SPEC_NAME: &str = "v1";
const DEFAULT_UI_PATH: &str = "/openapi";

/// OpenAPI runtime configuration.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(default)]
pub struct OpenApiConfig {
    /// Returns `true` if the OpenAPI have been exposed.
    ///
    /// This is a runtime flag set by `App::use_open_api` and is not configurable from a file.
    #[serde(skip)]
    pub exposed: bool,

    pub(super) title: String,
    pub(super) version: String,
    pub(super) description: Option<String>,
    pub(super) specs: Vec<OpenApiSpec>,
    pub(super) ui_enabled: bool,
    pub(super) ui_path: String,
    pub(super) ui_kind: OpenApiUi,
    pub(super) ui_assets_url: Option<String>,
}

/// OpenAPI spec
#[derive(Clone, Debug, serde::Deserialize)]
pub struct OpenApiSpec {
    /// Spec name. Used to distinguish between multiple OpenAPI specs.
    pub name: String,

    /// Path to OpenAPI spec JSON.
    pub spec_path: String,
}

impl Default for OpenApiConfig {
    fn default() -> Self {
        Self {
            exposed: false,
            title: "Volga API".to_string(),
            version: "0.1.0".to_string(),
            description: None,
            specs: vec![OpenApiSpec::default()],
            ui_enabled: false,
            ui_path: DEFAULT_UI_PATH.to_string(),
            ui_kind: OpenApiUi::default(),
            ui_assets_url: None,
        }
    }
}

impl Default for OpenApiSpec {
    fn default() -> Self {
        Self {
            name: DEFAULT_SPEC_NAME.to_string(),
            spec_path: DEFAULT_SPEC_PATH.to_string(),
        }
    }
}

impl<T: Into<String>> From<T> for OpenApiSpec {
    #[inline]
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl OpenApiSpec {
    /// Creates a new OpenAPI spec with the given name, served at `/{name}/openapi.json`.
    #[inline]
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            spec_path: format!("/{name}{DEFAULT_SPEC_PATH}"),
            name,
        }
    }

    /// Sets the path the spec's document is served at.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::{OpenApiConfig, OpenApiSpec};
    ///
    /// let config = OpenApiConfig::new()
    ///     .with_spec(OpenApiSpec::new("v1").with_path("/docs/v1.json"));
    /// ```
    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.spec_path = path.into();
        self
    }
}

impl OpenApiConfig {
    /// Creates a new [`OpenApiConfig`] with defaults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the OpenAPI document title.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiConfig;
    ///
    /// let config = OpenApiConfig::new().with_title("Shop API");
    /// assert_eq!(config.title(), "Shop API");
    /// ```
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Sets the OpenAPI document version.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiConfig;
    ///
    /// let config = OpenApiConfig::new().with_version("2.1.0");
    /// # let _ = config;
    /// ```
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    /// Sets the OpenAPI document description.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiConfig;
    ///
    /// let config = OpenApiConfig::new().with_description("Orders, carts and payments.");
    /// # let _ = config;
    /// ```
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Replaces the specs with `spec`, a single document.
    ///
    /// Default: one spec served at `/openapi.json`
    ///
    /// # Example
    /// ```
    /// use volga_open_api::{OpenApiConfig, OpenApiSpec};
    ///
    /// let config = OpenApiConfig::new().with_spec(OpenApiSpec::new("v1"));
    /// assert_eq!(config.specs().len(), 1);
    /// ```
    pub fn with_spec(mut self, spec: OpenApiSpec) -> Self {
        self.specs = vec![spec];
        self
    }

    /// Replaces the specs with `specs`, one document each; a route is bound to a document with
    /// [`OpenApiRouteConfig::with_doc`](crate::OpenApiRouteConfig::with_doc), by the spec's
    /// name. An empty list keeps the default spec.
    ///
    /// Default: one spec served at `/openapi.json`
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiConfig;
    ///
    /// let config = OpenApiConfig::new().with_specs(["public", "admin"]);
    /// assert_eq!(config.specs().len(), 2);
    /// ```
    pub fn with_specs<I, S>(mut self, specs: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OpenApiSpec>,
    {
        let specs: Vec<_> = specs.into_iter().map(Into::into).collect();
        self.specs = if specs.is_empty() {
            vec![OpenApiSpec::default()]
        } else {
            specs
        };
        self
    }

    /// Enables the OpenAPI UI.
    ///
    /// The UI is Swagger UI unless [`with_ui_kind`](Self::with_ui_kind) selects another.
    ///
    /// Default: `false`
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiConfig;
    ///
    /// let config = OpenApiConfig::new().with_ui();
    /// assert!(config.ui_enabled());
    /// ```
    pub fn with_ui(mut self) -> Self {
        self.ui_enabled = true;
        self
    }

    /// Sets the path where the OpenAPI UI is served.
    ///
    /// Default: `/openapi`
    ///
    /// # Example
    /// ```
    /// use volga_open_api::OpenApiConfig;
    ///
    /// let config = OpenApiConfig::new().with_ui().with_ui_path("/docs");
    /// assert_eq!(config.ui_path(), "/docs");
    /// ```
    pub fn with_ui_path(mut self, path: impl Into<String>) -> Self {
        self.ui_path = path.into();
        self
    }

    /// Selects which UI renders the documents.
    ///
    /// It does not enable the UI, [`with_ui`](Self::with_ui) does, so a config file that keeps
    /// the UI off (`ui_enabled = false`) keeps it off whatever the kind.
    ///
    /// Default: [`OpenApiUi::Swagger`]
    ///
    /// # Example
    /// ```
    /// use volga_open_api::{OpenApiConfig, OpenApiUi};
    ///
    /// let config = OpenApiConfig::new()
    ///     .with_ui()
    ///     .with_ui_kind(OpenApiUi::Scalar);
    ///
    /// assert_eq!(config.ui_kind(), OpenApiUi::Scalar);
    /// ```
    pub fn with_ui_kind(mut self, kind: OpenApiUi) -> Self {
        self.ui_kind = kind;
        self
    }

    /// Sets the base URL the UI loads its files from, in place of jsDelivr.
    ///
    /// The UI loads the files of its package from this URL, under the names they have
    /// there, so serving a copy of the package's folder - with the static file server, say -
    /// is all it takes to run the UI with no CDN. The files are listed on each
    /// [`OpenApiUi`] variant.
    ///
    /// Default: jsDelivr, at the version the selected [`OpenApiUi`] names
    ///
    /// # Example
    /// ```
    /// use volga_open_api::{OpenApiConfig, OpenApiUi};
    ///
    /// // `/assets/scalar/standalone.js` is `dist/browser/standalone.js`
    /// // of `@scalar/api-reference`
    /// let config = OpenApiConfig::new()
    ///     .with_ui()
    ///     .with_ui_kind(OpenApiUi::Scalar)
    ///     .with_ui_assets_url("/assets/scalar");
    ///
    /// assert_eq!(config.ui_assets_url(), Some("/assets/scalar"));
    /// ```
    pub fn with_ui_assets_url(mut self, url: impl Into<String>) -> Self {
        self.ui_assets_url = Some(url.into());
        self
    }

    /// Returns the title.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Returns a list of registered OpenAPI specs.
    pub fn specs(&self) -> &[OpenApiSpec] {
        &self.specs
    }

    /// Returns `true` if UI is enabled.
    pub fn ui_enabled(&self) -> bool {
        self.ui_enabled
    }

    /// Returns UI URL path.
    pub fn ui_path(&self) -> &str {
        &self.ui_path
    }

    /// Returns the UI that renders the documents.
    pub fn ui_kind(&self) -> OpenApiUi {
        self.ui_kind
    }

    /// Returns the base URL the UI loads its files from, if it is not jsDelivr.
    pub fn ui_assets_url(&self) -> Option<&str> {
        self.ui_assets_url.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_SPEC_PATH, OpenApiConfig, OpenApiSpec};
    use crate::OpenApiUi;

    #[test]
    fn default_config_contains_single_default_spec_and_ui_disabled() {
        let config = OpenApiConfig::default();

        assert_eq!(config.title(), "Volga API");
        assert_eq!(config.specs().len(), 1);
        assert_eq!(config.specs()[0].name, "v1");
        assert_eq!(config.specs()[0].spec_path, DEFAULT_SPEC_PATH);
        assert!(!config.ui_enabled());
        assert_eq!(config.ui_path(), "/openapi");
        assert_eq!(config.ui_kind(), OpenApiUi::Swagger);
        assert_eq!(config.ui_assets_url(), None);
    }

    #[test]
    fn with_ui_kind_selects_the_ui_without_enabling_it() {
        let config = OpenApiConfig::new().with_ui_kind(OpenApiUi::Scalar);

        assert_eq!(config.ui_kind(), OpenApiUi::Scalar);
        assert!(!config.ui_enabled());

        let config = config.with_ui();
        assert_eq!(config.ui_kind(), OpenApiUi::Scalar);
        assert!(config.ui_enabled());
    }

    #[test]
    fn with_ui_assets_url_sets_the_base_url() {
        let config = OpenApiConfig::new().with_ui_assets_url("/assets/swagger");

        assert_eq!(config.ui_assets_url(), Some("/assets/swagger"));
        assert_eq!(config.ui_kind(), OpenApiUi::Swagger);
    }

    #[test]
    fn ui_kind_and_assets_url_deserialize_from_config() {
        let config: OpenApiConfig = serde_json::from_str(
            r#"{ "ui_enabled": true, "ui_kind": "scalar", "ui_assets_url": "/assets/scalar" }"#,
        )
        .expect("valid config");

        assert!(config.ui_enabled());
        assert_eq!(config.ui_kind(), OpenApiUi::Scalar);
        assert_eq!(config.ui_assets_url(), Some("/assets/scalar"));

        let config: OpenApiConfig =
            serde_json::from_str(r#"{ "ui_kind": "swagger" }"#).expect("valid config");
        assert_eq!(config.ui_kind(), OpenApiUi::Swagger);
        assert_eq!(config.ui_assets_url(), None);

        assert!(serde_json::from_str::<OpenApiConfig>(r#"{ "ui_kind": "redoc" }"#).is_err());
    }

    #[test]
    fn spec_new_builds_path_from_spec_name() {
        let spec = OpenApiSpec::new("admin");
        assert_eq!(spec.name, "admin");
        assert_eq!(spec.spec_path, "/admin/openapi.json");
    }

    #[test]
    fn with_specs_accepts_mixed_inputs() {
        let config = OpenApiConfig::new().with_specs([
            OpenApiSpec::new("v1").with_path("/docs/v1.json"),
            OpenApiSpec::from("v2"),
        ]);

        assert_eq!(config.specs().len(), 2);
        assert_eq!(config.specs()[0].spec_path, "/docs/v1.json");
        assert_eq!(config.specs()[1].name, "v2");
        assert_eq!(config.specs()[1].spec_path, "/v2/openapi.json");
    }

    #[test]
    fn with_spec_replaces_existing_specs() {
        let config = OpenApiConfig::new().with_spec(OpenApiSpec::new("admin"));

        assert_eq!(config.specs().len(), 1);
        assert_eq!(config.specs()[0].name, "admin");
        assert_eq!(config.specs()[0].spec_path, "/admin/openapi.json");
    }

    #[test]
    fn with_title_version_and_description_override_defaults() {
        let config = OpenApiConfig::new()
            .with_title("Custom API")
            .with_version("2.5.1")
            .with_description("custom description");

        assert_eq!(config.title(), "Custom API");
        assert_eq!(config.version, "2.5.1");
        assert_eq!(config.description.as_deref(), Some("custom description"));
    }

    #[test]
    fn with_specs_restores_default_when_given_empty_list() {
        let config = OpenApiConfig::new().with_specs(Vec::<OpenApiSpec>::new());

        assert_eq!(config.specs().len(), 1);
        assert_eq!(config.specs()[0].name, "v1");
        assert_eq!(config.specs()[0].spec_path, DEFAULT_SPEC_PATH);
    }
}
