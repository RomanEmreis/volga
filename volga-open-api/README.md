# Volga Open API Integration

OpenAPI 3.0 integration for the [Volga](https://crates.io/crates/volga) web framework.

`volga-open-api` generates OpenAPI specifications directly from your routes, extractors and responders - without macros, codegen or runtime reflection. It is fully optional: if you don't expose the spec endpoints, nothing is publicly served.

## Features

* OpenAPI 3.0 spec generation, with multiple specs (e.g. `v1`, `v2`)
* Swagger UI or Scalar API Reference
* Automatic schema inference from the types your handlers read
* Request and response examples
* Per-route and per-group metadata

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

The spec is served at `/openapi.json` and the UI at `/openapi`. `with_ui_kind(OpenApiUi::Scalar)` selects Scalar instead of Swagger UI; [The UI and the spec endpoints](https://github.com/RomanEmreis/volga/blob/main/docs/openapi/ui.md) covers serving its files without a CDN, the config file, caching and security.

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

## Groups

Route groups automatically inherit OpenAPI configuration, and group metadata merges with route-level metadata:

```rust
app.group("/users", |api| {
    api.open_api(|cfg| cfg.with_doc("v2"));

    api.map_get("/", list_users);
    api.map_post("/", create_user);
});
```

## Requests and Responses

What a handler reads is described by its extractors. What it answers with is described on the route, for each status:

```rust
app.map_post("/json", async |payload: Json<User>| payload)
    .open_api(|cfg| cfg.produces_json::<User>(200));

app.map_put("/form", async |payload: Form<User>| payload)
    .open_api(|cfg| cfg.produces_form::<User>(200));

app.map_post("/example", async |payload: Json<User>| payload)
    .open_api(|cfg| cfg.produces_json_example(200, User {
        name: "John".into(),
        age: 30,
    }));
```

`produces_json::<T>` describes `T::default()`, and `produces_json_example` a value of your own; `with_response_schema` takes a schema instead. `consumes_multipart()`, `produces_sse(200)` and `produces_stream(200)` describe multipart forms, server-sent events and binary streams (`type: string`, `format: binary`).

## Schema Inference

For `Deserialize` types, schemas and examples are inferred automatically, enums and types that contain themselves included.

A few types do not tell serde what they take: a struct with `#[serde(flatten)]`, an enum with `#[serde(tag = "..")]` or `#[serde(untagged)]`, a tuple. Debug builds name each such input at startup, and you can describe it by hand:

```rust
use volga::openapi::OpenApiSchema;

app.map_post("/search", search)
    .open_api(|cfg| cfg.with_request_schema(
        OpenApiSchema::object()
            .with_property("name", OpenApiSchema::string())
            .with_property("sort", OpenApiSchema::string().with_enum(["asc", "desc"]))
            .with_required(["name"])));
```

[Schemas](https://github.com/RomanEmreis/volga/blob/main/docs/openapi/schemas.md) shows how each kind of type is described, and [Paths](https://github.com/RomanEmreis/volga/blob/main/docs/openapi/paths.md) how path parameters are.

## Philosophy

`volga-open-api` follows the same principles as Volga: explicit over implicit, composable configuration, no hidden magic and no global registries. It intentionally avoids `#[derive(OpenApi)]`, proc macros, reflection and code generation: schemas are built from real `serde` behavior and actual route definitions.

## Roadmap

* Optional schema deduplication improvements
* Component reuse optimizations
* Optional Redoc support
* Optional spec export to file

## License
Volga is licensed under the MIT License. Contributions welcome!
