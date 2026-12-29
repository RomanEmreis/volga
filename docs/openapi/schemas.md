# Schemas

How `volga-open-api` infers the schema of what a handler reads, what it cannot infer, and how to
describe that by hand.

A type is described by deserializing it from placeholders - `0`, an empty string, and so on - and
recording what it asks serde for. Nothing is derived, so the document shows the type the way serde
reads it, with `rename` and `skip` applied.

| Type | Described as |
|---|---|
| A struct | An object with its fields; an `Option` is nullable and not required |
| A newtype, such as `struct UserId(u64)` | What it wraps |
| [An enum without data](#enums) | A string with the names it takes |
| [An enum with data](#enums) | `oneOf` its variants |
| [`Uuid`, `NonZeroU32` and other types that check their value](#types-that-check-their-value) | What it reads, a string or an integer |
| [A type that contains itself](#types-that-contain-themselves) | Its shape, down to the level where it repeats |
| A map | An object without properties |
| `serde_json::Value` | Any value |
| [An enum with `tag` or `untagged`, a tuple](#tagged-and-untagged-enums) | Any value, reported at startup |
| [A struct with `flatten`](#types-serde-reads-as-a-map) | An object without properties, reported at startup |

## Describing by hand

Debug builds name each input that cannot be described in full at startup, and where in it the
problem is. Describing the input by hand replaces what was inferred, and ends the warning:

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

This is about what a handler reads. What it answers with is described on the route, by an example:
`produces_json::<T>(200)` takes `T::default()`, and `produces_json_example(200, value)` a value of
your own. `with_response_schema` takes a schema instead.

## Enums

An enum without data is a string with the names it takes:

```rust
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    New,
    Shipped,
}
```

```json
{ "type": "string", "enum": ["new", "shipped"] }
```

One with data is `oneOf` its variants, each an object whose only key is the name of the variant:

```rust
#[derive(Deserialize)]
enum Payment {
    Cash,
    Card { number: String },
}
```

```json
{
  "oneOf": [
    { "type": "string", "enum": ["Cash"] },
    {
      "type": "object",
      "properties": {
        "Card": {
          "type": "object",
          "properties": { "number": { "type": "string" } },
          "required": ["number"]
        }
      },
      "required": ["Card"],
      "additionalProperties": false
    }
  ]
}
```

A tuple variant is described as an array of its length, without the types of its items.

### Tagged and untagged enums

An enum with `#[serde(tag = "..")]`, with or without `content`, or with `#[serde(untagged)]` is
read as any value first, and only then matched against its variants, so they cannot be inferred. A
field of such a type is described as any value, and the fields beside it as usual. The same goes
for a tuple. `with_enum` and `one_of` describe it by hand:

```rust
use volga::openapi::OpenApiSchema;

// #[serde(tag = "type", rename_all = "snake_case")]
// enum Payment { Cash, Card { number: String } }
let payment = OpenApiSchema::one_of([
    OpenApiSchema::object()
        .with_property("type", OpenApiSchema::string().with_enum(["cash"]))
        .with_required(["type"]),
    OpenApiSchema::object()
        .with_property("type", OpenApiSchema::string().with_enum(["card"]))
        .with_property("number", OpenApiSchema::string())
        .with_required(["type", "number"]),
]);

app.map_post("/pay", pay)
    .open_api(|cfg| cfg.with_request_schema(payment));
```

## Types that check their value

A type that refuses its placeholder, such as `Uuid`, `IpAddr`, `NonZeroU32` or one with
`#[serde(try_from = "..")]`, is described by what it reads: a `Uuid` is a string. What it checks
is not published; describe the input by hand, with `with_request_schema` or `with_query_schema`,
to add a `format`.

A request body in which such a field is required has no example, since the server would refuse one
with a placeholder.

## Types that contain themselves

A struct or an enum that contains itself, through a `Vec` or an `Option<Box<_>>`, directly or by
way of other types, is described down to the level where it repeats. There it is published without
its shape, with its name for a title:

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

A type inside another one is published this way as well when describing it takes more than 1000
schemas, as it may for types that refer to one another a lot.

## Types serde reads as a map

serde reads a struct with a `#[serde(flatten)]` field as a map, so that it can collect the keys
the struct does not name for the flattened member - and a map does not say which keys it takes.
None of such a struct's fields can be inferred, including the ones declared beside the flattened
member: a request body is described as an object without properties (or as any value, when the
struct sits inside it, as in a `Vec`), and query parameters are not described at all.

A struct that renames what it expects, with `#[serde(expecting = "..")]`, is not told from a map:
it is described as an object without properties wherever it is, and is not reported.
