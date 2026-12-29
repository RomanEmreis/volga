# The UI and the spec endpoints

Which UI is served and where its files come from, how the pages are cached, and who can see them.

## Choosing the UI

`with_ui()` serves Swagger UI at `/openapi` (`with_ui_path` moves it). `with_ui_kind` selects
another UI:

```rust
use volga::openapi::OpenApiUi;

app.with_open_api(|config| config
    .with_specs(["v1", "v2"])
    .with_ui()
    .with_ui_kind(OpenApiUi::Scalar))
```

| `OpenApiUi` | Files loaded from the base URL |
|---|---|
| `Swagger` (default) | `swagger-ui.css`, `swagger-ui-bundle.js`, `swagger-ui-standalone-preset.js` from `swagger-ui-dist` 5.31.2 |
| `Scalar` | `standalone.js` from `dist/browser` of `@scalar/api-reference` 1.85.0 |

`with_ui_kind` does not enable the UI by itself, so a config file with `ui_enabled = false` keeps
it off.

The files come from jsDelivr at the pinned versions. `with_ui_assets_url` loads them from a base
URL of your own instead, so serving a copy of the package's folder - with the static file server,
say - runs the UI with no CDN:

```rust
app.with_open_api(|config| config
    .with_ui()
    .with_ui_kind(OpenApiUi::Scalar)
    .with_ui_assets_url("/assets/scalar")) // -> /assets/scalar/standalone.js
```

The Scalar page turns off what talks to Scalar's own servers: the AI agent, which uploads the
document with the first message, the developer tools and telemetry. It sets no proxy, so test
requests go from the browser to the API directly.

In a config file:

```toml
[openapi]
ui_enabled = true
ui_kind = "scalar"                # or "swagger"
ui_assets_url = "/assets/scalar"  # optional
```

## Caching

The UI page is served with:

* `ETag`
* `Cache-Control`
* `stale-while-revalidate`

Spec JSON endpoints are cache-friendly.

## Security

OpenAPI endpoints are not exposed unless `use_open_api()` is called.

You can:

* Expose only JSON spec
* Serve UI behind auth
* Export spec without exposing endpoints
