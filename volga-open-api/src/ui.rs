//! Helpers for OpenAPI UI.

use super::config::{DEFAULT_SPEC_PATH, OpenApiSpec};
use serde_json::{Map, Value, json};

const SWAGGER_UI_CDN_BASE: &str = "https://cdn.jsdelivr.net/npm/swagger-ui-dist@5.31.2";
const SCALAR_CDN_BASE: &str =
    "https://cdn.jsdelivr.net/npm/@scalar/api-reference@1.85.0/dist/browser";

/// The page that renders the OpenAPI documents.
///
/// Selected with [`OpenApiConfig::with_ui_kind`](crate::OpenApiConfig::with_ui_kind), or with
/// `ui_kind = "scalar"` in the `[openapi]` section of a config file. Each UI loads its files
/// from jsDelivr at a pinned version, or from the base URL set with
/// [`OpenApiConfig::with_ui_assets_url`](crate::OpenApiConfig::with_ui_assets_url).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum OpenApiUi {
    /// [Swagger UI](https://github.com/swagger-api/swagger-ui) 5.31.2.
    ///
    /// Loads `swagger-ui.css`, `swagger-ui-bundle.js` and `swagger-ui-standalone-preset.js`,
    /// the files at the root of the `swagger-ui-dist` package.
    #[default]
    Swagger,

    /// [Scalar API Reference](https://github.com/scalar/scalar) 1.85.0.
    ///
    /// Loads `standalone.js`, the file in `dist/browser` of the `@scalar/api-reference`
    /// package. The page turns off what talks to Scalar's own servers: the AI agent, which
    /// uploads the document with the first message, the developer tools and telemetry. It sets
    /// no proxy, so test requests go from the browser to the API directly.
    Scalar,
}

impl OpenApiUi {
    /// Generates the page of this UI for the given specs.
    ///
    /// `assets_url` is the base URL the UI's files are loaded from; `None` loads them from
    /// jsDelivr, at the version the variant names.
    ///
    /// # Example
    /// ```
    /// use volga_open_api::{OpenApiSpec, OpenApiUi};
    ///
    /// let html = OpenApiUi::Scalar.html(&[OpenApiSpec::new("v1")], "Docs", Some("/assets/scalar"));
    ///
    /// assert!(html.contains(r#"src="/assets/scalar/standalone.js""#));
    /// ```
    pub fn html(self, specs: &[OpenApiSpec], title: &str, assets_url: Option<&str>) -> String {
        match self {
            Self::Swagger => swagger_html(specs, title, assets_url.unwrap_or(SWAGGER_UI_CDN_BASE)),
            Self::Scalar => scalar_html(specs, title, assets_url.unwrap_or(SCALAR_CDN_BASE)),
        }
    }
}

/// Generates the Swagger UI page, with its files loaded from jsDelivr.
///
/// The same as `OpenApiUi::Swagger.html(specs, ui_title, None)`; see [`OpenApiUi::html`] for
/// the other UIs and for files served from elsewhere.
pub fn ui_html(specs: &[OpenApiSpec], ui_title: &str) -> String {
    OpenApiUi::Swagger.html(specs, ui_title, None)
}

fn swagger_html(specs: &[OpenApiSpec], title: &str, base: &str) -> String {
    let config_js = if specs.len() <= 1 {
        let url = specs
            .first()
            .map(|s| s.spec_path.as_str())
            .unwrap_or(DEFAULT_SPEC_PATH);

        format!(r#"url: {},"#, js_string(url))
    } else {
        // urls: [{url, name}, ...] + primaryName
        let urls = specs
            .iter()
            .map(|s| {
                format!(
                    r#"{{ url: {}, name: {} }}"#,
                    js_string(&s.spec_path),
                    js_string(&s.name),
                )
            })
            .collect::<Vec<_>>()
            .join(",\n          ");

        let primary = js_string(&specs[0].name);

        format!(
            r#"urls: [
            {urls}
        ],
        "urls.primaryName": {primary},"#
        )
    };

    format!(
        r##"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>{title}</title>
    <link rel="stylesheet" href="{base}/swagger-ui.css" crossorigin="anonymous" referrerpolicy="no-referrer" />
  </head>
  <body>
    <div id="swagger-ui"></div>

    <script src="{base}/swagger-ui-bundle.js" crossorigin="anonymous" referrerpolicy="no-referrer"></script>
    <script src="{base}/swagger-ui-standalone-preset.js" crossorigin="anonymous" referrerpolicy="no-referrer"></script>

    <script>
      window.onload = function() {{
        SwaggerUIBundle({{
          {config_js}
          dom_id: "#swagger-ui",
          presets: [
            SwaggerUIBundle.presets.apis,
            SwaggerUIStandalonePreset
          ],
          layout: "StandaloneLayout"
        }});
      }};
    </script>
  </body>
</html>"##,
        title = html_escape(title),
        base = html_escape(trim_base(base)),
    )
}

fn scalar_html(specs: &[OpenApiSpec], title: &str, base: &str) -> String {
    let mut config = Map::new();
    match specs {
        [] => config.insert("url".into(), DEFAULT_SPEC_PATH.into()),
        [spec] => config.insert("url".into(), spec.spec_path.as_str().into()),
        _ => config.insert(
            "sources".into(),
            specs
                .iter()
                .map(|s| json!({ "title": s.name, "url": s.spec_path }))
                .collect(),
        ),
    };
    config.insert("agent".into(), json!({ "disabled": true }));
    config.insert("showDeveloperTools".into(), "never".into());
    config.insert("telemetry".into(), false.into());

    let config = script_safe_json(Value::Object(config).to_string());

    format!(
        r##"<!doctype html>
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>{title}</title>
  </head>
  <body>
    <div id="app"></div>

    <script src="{base}/standalone.js" crossorigin="anonymous" referrerpolicy="no-referrer"></script>

    <script>
      Scalar.createApiReference("#app", {config});
    </script>
  </body>
</html>"##,
        title = html_escape(title),
        base = html_escape(trim_base(base)),
    )
}

#[inline]
fn trim_base(base: &str) -> &str {
    base.trim_end_matches('/')
}

#[inline]
fn js_string(s: &str) -> String {
    // returns a valid JS string literal: "\"...\"" with escapes
    script_safe_json(Value::from(s).to_string())
}

/// Makes JSON safe to put in an inline `<script>`.
///
/// JSON quoting alone does not stop the HTML parser, which ends a script at `</script>`
/// whatever the JS around it, so `<`, `>` and `&` are written as JSON escapes, which mean
/// the same inside a JSON string, the only place JSON allows them. U+2028 and U+2029 end a
/// line in JS engines older than ES2019, which a string literal must not contain.
fn script_safe_json(json: String) -> String {
    if !json.contains(['<', '>', '&', '\u{2028}', '\u{2029}']) {
        return json;
    }

    let mut out = String::with_capacity(json.len() + 16);
    for ch in json.chars() {
        match ch {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(ch),
        }
    }
    out
}

#[inline]
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{OpenApiUi, SCALAR_CDN_BASE, SWAGGER_UI_CDN_BASE, script_safe_json, ui_html};
    use crate::config::OpenApiSpec;
    use serde_json::{Value, json};

    /// Parses the configuration object the Scalar page passes to `createApiReference`.
    fn scalar_config(html: &str) -> Value {
        let start = html
            .find(r##"createApiReference("#app", "##)
            .expect("createApiReference call")
            + r##"createApiReference("#app", "##.len();
        let end = html[start..].find(");").expect("end of call") + start;
        serde_json::from_str(&html[start..end]).expect("config is JSON")
    }

    #[test]
    fn ui_html_uses_single_url_config_for_one_spec() {
        let html = ui_html(&[OpenApiSpec::new("v1")], "Docs");

        assert!(html.contains("url: \"/v1/openapi.json\""));
        assert!(!html.contains("urls.primaryName"));
        assert!(html.contains("<title>Docs</title>"));
        assert!(html.contains(SWAGGER_UI_CDN_BASE));
        assert!(html.contains("crossorigin=\"anonymous\""));
        assert!(html.contains("referrerpolicy=\"no-referrer\""));
    }

    #[test]
    fn ui_html_uses_urls_config_for_multiple_specs() {
        let html = ui_html(&[OpenApiSpec::new("v1"), OpenApiSpec::new("admin")], "Docs");

        assert!(html.contains("urls: ["));
        assert!(html.contains("{ url: \"/v1/openapi.json\", name: \"v1\" }"));
        assert!(html.contains("{ url: \"/admin/openapi.json\", name: \"admin\" }"));
        assert!(html.contains("\"urls.primaryName\": \"v1\""));
    }

    #[test]
    fn ui_html_falls_back_to_default_path_for_empty_specs() {
        let html = ui_html(&[], "Docs");
        assert!(html.contains("url: \"/openapi.json\""));
    }

    #[test]
    fn ui_html_escapes_title_html() {
        let html = ui_html(
            &[OpenApiSpec::new("v1")],
            r#"</title><script>alert(1)</script>"#,
        );

        assert!(
            html.contains("<title>&lt;/title&gt;&lt;script&gt;alert(1)&lt;/script&gt;</title>")
        );
        assert!(!html.contains("</title><script>alert(1)</script>"));
    }

    #[test]
    fn ui_html_pins_exact_swagger_ui_version() {
        let html = ui_html(&[OpenApiSpec::new("v1")], "Docs");

        assert!(html.contains("/npm/swagger-ui-dist@5.31.2/swagger-ui.css"));
        assert!(html.contains("/npm/swagger-ui-dist@5.31.2/swagger-ui-bundle.js"));
        assert!(html.contains("/npm/swagger-ui-dist@5.31.2/swagger-ui-standalone-preset.js"));
        assert!(!html.contains("unpkg.com/swagger-ui-dist@5/"));
    }

    #[test]
    fn ui_html_is_swagger_from_cdn() {
        let specs = [OpenApiSpec::new("v1"), OpenApiSpec::new("v2")];

        assert_eq!(
            ui_html(&specs, "Docs"),
            OpenApiUi::Swagger.html(&specs, "Docs", None)
        );
    }

    #[test]
    fn swagger_ui_is_the_default_kind() {
        assert_eq!(OpenApiUi::default(), OpenApiUi::Swagger);
    }

    #[test]
    fn swagger_ui_escapes_spec_names_and_paths_in_script() {
        let html = OpenApiUi::Swagger.html(
            &[
                OpenApiSpec::new("</script><script>alert(1)</script>"),
                OpenApiSpec::new("v2").with_path("/v2/</script>.json"),
            ],
            "Docs",
            None,
        );

        assert!(!html.contains("</script><script>alert(1)"));
        assert!(!html.contains("/v2/</script>.json"));
        assert!(html.contains(
            r#"name: "\u003c/script\u003e\u003cscript\u003ealert(1)\u003c/script\u003e""#
        ));
        assert!(html.contains(r#"url: "/v2/\u003c/script\u003e.json""#));
    }

    #[test]
    fn swagger_ui_loads_files_from_assets_url() {
        let html =
            OpenApiUi::Swagger.html(&[OpenApiSpec::new("v1")], "Docs", Some("/assets/swagger/"));

        assert!(html.contains(r#"href="/assets/swagger/swagger-ui.css""#));
        assert!(html.contains(r#"src="/assets/swagger/swagger-ui-bundle.js""#));
        assert!(html.contains(r#"src="/assets/swagger/swagger-ui-standalone-preset.js""#));
        assert!(!html.contains(SWAGGER_UI_CDN_BASE));
    }

    #[test]
    fn scalar_ui_uses_url_for_one_spec() {
        let html = OpenApiUi::Scalar.html(&[OpenApiSpec::new("v1")], "Docs", None);
        let config = scalar_config(&html);

        assert_eq!(config["url"], "/v1/openapi.json");
        assert!(config.get("sources").is_none());
        assert!(html.contains("<title>Docs</title>"));
    }

    #[test]
    fn scalar_ui_falls_back_to_default_path_for_empty_specs() {
        let html = OpenApiUi::Scalar.html(&[], "Docs", None);

        assert_eq!(scalar_config(&html)["url"], "/openapi.json");
    }

    #[test]
    fn scalar_ui_uses_sources_for_multiple_specs() {
        let html = OpenApiUi::Scalar.html(
            &[
                OpenApiSpec::new("v1"),
                OpenApiSpec::new("admin").with_path("/docs/admin.json"),
            ],
            "Docs",
            None,
        );
        let config = scalar_config(&html);

        assert_eq!(
            config["sources"],
            json!([
                { "title": "v1", "url": "/v1/openapi.json" },
                { "title": "admin", "url": "/docs/admin.json" },
            ])
        );
        assert!(config.get("url").is_none());
    }

    #[test]
    fn scalar_ui_turns_off_calls_to_scalar_servers() {
        let html = OpenApiUi::Scalar.html(&[OpenApiSpec::new("v1")], "Docs", None);
        let config = scalar_config(&html);

        assert_eq!(config["agent"], json!({ "disabled": true }));
        assert_eq!(config["showDeveloperTools"], "never");
        assert_eq!(config["telemetry"], false);
        assert!(config.get("proxyUrl").is_none());
    }

    #[test]
    fn scalar_ui_pins_exact_version() {
        let html = OpenApiUi::Scalar.html(&[OpenApiSpec::new("v1")], "Docs", None);

        assert!(html.contains(&format!(r#"src="{SCALAR_CDN_BASE}/standalone.js""#)));
        assert!(html.contains("/npm/@scalar/api-reference@1.85.0/dist/browser/standalone.js"));
        assert!(html.contains("crossorigin=\"anonymous\""));
        assert!(html.contains("referrerpolicy=\"no-referrer\""));
    }

    #[test]
    fn scalar_ui_loads_bundle_from_assets_url() {
        let html =
            OpenApiUi::Scalar.html(&[OpenApiSpec::new("v1")], "Docs", Some("/assets/scalar"));

        assert!(html.contains(r#"src="/assets/scalar/standalone.js""#));
        assert!(!html.contains(SCALAR_CDN_BASE));
    }

    #[test]
    fn scalar_ui_escapes_title_and_assets_url_html() {
        let html = OpenApiUi::Scalar.html(
            &[OpenApiSpec::new("v1")],
            "</title><script>alert(1)</script>",
            Some(r#"/a"><script>alert(1)</script>"#),
        );

        assert!(
            html.contains("<title>&lt;/title&gt;&lt;script&gt;alert(1)&lt;/script&gt;</title>")
        );
        assert!(
            html.contains(
                r#"src="/a&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;/standalone.js""#
            )
        );
        assert!(!html.contains("<script>alert(1)</script>"));
    }

    #[test]
    fn scalar_ui_escapes_spec_names_and_paths_in_script() {
        let html = OpenApiUi::Scalar.html(
            &[
                OpenApiSpec::new("</script><script>alert(1)</script>"),
                OpenApiSpec::new("v2").with_path("/v2/</script>.json"),
            ],
            "Docs",
            None,
        );

        assert!(!html.contains("</script><script>alert(1)"));
        assert!(!html.contains("/v2/</script>.json"));

        let config = scalar_config(&html);
        assert_eq!(
            config["sources"][0]["title"],
            "</script><script>alert(1)</script>"
        );
        assert_eq!(config["sources"][1]["url"], "/v2/</script>.json");
    }

    #[test]
    fn script_safe_json_escapes_what_ends_a_script_or_a_line() {
        assert_eq!(
            script_safe_json("\"<a>&\u{2028}\u{2029}\"".to_string()),
            r#""\u003ca\u003e\u0026\u2028\u2029""#
        );
        assert_eq!(script_safe_json("\"plain\"".to_string()), "\"plain\"");
    }
}
