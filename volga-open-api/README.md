# Volga Open API Integration

OpenAPI 3.0 integration for the **Volga** web framework.

`volga-open-api` generates OpenAPI specifications directly from your routes, extractors and responders - without macros, codegen or runtime reflection.

It is fully optional and designed to stay out of your way.

## Features

* OpenAPI 3.0 spec generation
* Multiple specs (e.g. `v1`, `v2`)
* Swagger UI or Scalar API Reference
* Automatic schema inference
* Support for request/response examples
* Per-route and per-group metadata
* Zero required macros
* Zero runtime reflection
* Fully optional via feature flag

## Philosophy

`volga-open-api` follows the same principles as Volga:

* No hidden magic
* No global registries
* No derive macros required
* No reflection
* Explicit > implicit
* Composable configuration

OpenAPI is generated from actual route definitions and extractor/response types.

If you don't expose the spec endpoints, nothing is publicly served.

## Installation

Add the feature to your `Cargo.toml`:

```toml
volga = { version = "...", features = ["openapi"] }
```

Or use the standalone crate:

```toml
volga-open-api = "..."
```

## Basic Usage

```rust
use volga::App;

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let mut app = App::new()
        .with_open_api(|config| config
            .with_title("Example API")
            .with_version("1.0.0")
            .with_ui());

    app.use_open_api();

    app.map_get("/hello", async || "Hello, World!");

    app.run().await
}
```

Spec will be available at:

```
/openapi.json
/openapi
```

## Multiple Specs (API Versioning)

```rust
app.with_open_api(|config| config
    .with_specs(["v1", "v2"])
    .with_ui())
```

Bind routes to specific documents:

```rust
app.map_post("/users", handler)
    .open_api(|cfg| cfg.with_doc("v2"));
```

Routes default to the first spec unless explicitly assigned.

## UI

`with_ui()` serves Swagger UI at `/openapi` (`with_ui_path` moves it). `with_ui_kind` selects another UI:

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

`with_ui_kind` does not enable the UI by itself, so a config file with `ui_enabled = false` keeps it off.

The files come from jsDelivr at the pinned versions. `with_ui_assets_url` loads them from a base URL of your own instead, so serving a copy of the package's folder - with the static file server, say - runs the UI with no CDN:

```rust
app.with_open_api(|config| config
    .with_ui()
    .with_ui_kind(OpenApiUi::Scalar)
    .with_ui_assets_url("/assets/scalar")) // -> /assets/scalar/standalone.js
```

The Scalar page turns off what talks to Scalar's own servers: the AI agent, which uploads the document with the first message, the developer tools and telemetry. It sets no proxy, so test requests go from the browser to the API directly.

In a config file:

```toml
[openapi]
ui_enabled = true
ui_kind = "scalar"                # or "swagger"
ui_assets_url = "/assets/scalar"  # optional
```

## Groups

Route groups automatically inherit OpenAPI configuration:

```rust
app.group("/users", |api| {
    api.open_api(|cfg| cfg.with_doc("v2"));

    api.map_get("/", list_users);
    api.map_post("/", create_user);
});
```

Group metadata merges with route-level metadata.

## Request / Response Schema Generation

### JSON

```rust
app.map_post("/json", async |payload: Json<User>| payload)
    .open_api(|cfg| cfg.produces_json::<User>());
```

### Form

```rust
app.map_put("/form", async |payload: Form<User>| payload)
    .open_api(|cfg| cfg.produces_form::<User>());
```

### Examples

```rust
app.map_post("/json", async |payload: Json<User>| payload)
    .open_api(|cfg| cfg.produces_json_example(User {
        name: "John".into(),
        age: 30,
    }));
```

## Multipart / Streams / SSE

```rust
cfg.consumes_multipart();
cfg.produces_sse();
cfg.produces_stream();
```

Binary streams use:

```
type: string
format: binary
```

## Automatic Schema Inference

For `Deserialize` types, schemas and examples are inferred automatically.

For `Serialize`-only types, response schema must be specified explicitly.

### Types serde reads as a map

serde reads a struct with a `#[serde(flatten)]` field as a map, so that it can collect the keys the struct does not name for the flattened member - and a map does not say which keys it takes. None of such a struct's fields can be inferred, including the ones declared beside the flattened member: a request body is described as an object without properties (or as any value, when the struct sits inside it, as in a `Vec`), and query parameters are not described at all. Debug builds name each such input at startup. A struct that renames what it expects with `#[serde(expecting = "..")]` is not recognized as one, and is described as before.

Describe them by hand instead:

```rust
use volga::openapi::OpenApiSchema;

let schema = OpenApiSchema::object()
    .with_property("name", OpenApiSchema::string())
    .with_property("page", OpenApiSchema::integer())
    .with_required(["name", "page"]);

app.map_post("/search", search)
    .open_api(|cfg| cfg.with_request_schema(schema.clone()));

app.map_get("/search", search_by_query)
    .open_api(|cfg| cfg.with_query_schema(schema));
```

Path parameters are named by the route template whatever the extractor describes; spell their types there - `{id:integer}`.

### Types that check their value

A type is described by deserializing it from placeholders: `0`, an empty string, and so on. A type that refuses its placeholder, such as `Uuid`, `IpAddr`, `NonZeroU32` or one with `#[serde(try_from = "..")]`, is described by what it reads: a `Uuid` is a string. What it checks is not published; describe the input by hand, with `with_request_schema` or `with_query_schema`, to add a `format`.

A request body in which such a field is required has no example, since the server would refuse one with a placeholder.

### Types that contain themselves

A struct that contains itself, through a `Vec` or an `Option<Box<_>>`, directly or by way of other structs, is described down to the level where it repeats. There it is published as an object without properties, with the name of the struct for a title:

```rust
#[derive(Deserialize)]
struct Category {
    name: String,
    children: Vec<Category>,
}
```

```json
{
  "type": "object",
  "properties": {
    "name": { "type": "string" },
    "children": {
      "type": "array",
      "items": { "type": "object", "title": "Category" }
    }
  },
  "required": ["name", "children"]
}
```

### Routes naming one position differently

OpenAPI takes one templated path for one position, so routes that name a path parameter differently - `GET /users/{id}` beside `POST /users/{name}` - are described under one path in each document: named the way most of the routes described there are written, the first in alphabetical order on a tie. The other routes' path parameters are renamed to match. The wire does not notice, since a path parameter is read by position, but the handler reads its own name, so debug builds name each renamed route at startup. Naming the parameters alike describes every route under its own names.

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

## Roadmap

* Optional schema deduplication improvements
* Better enum support
* Component reuse optimizations
* Optional Redoc support
* Optional spec export to file

## Why Not Macros?

`volga-open-api` intentionally avoids:

* `#[derive(OpenApi)]`
* Proc macros
* Reflection
* Code generation

Schemas are built using real `serde` behavior and actual route definitions.

## License
Volga is licensed under the MIT License. Contributions welcome!
