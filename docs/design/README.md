# Design

Why volga's API and internals are the way they are. Each file covers one topic: the rules of the
public API first, then the internals that keep them, with the reasons for both. Read the topic
before changing it. A change that breaks one of its rules starts as an issue, and the file is
updated in the same pull request as the code.

| Topic | Covers |
|---|---|
| [Naming](naming.md) | Builder prefixes and receivers, type aliases, deprecating a name, a new config subsystem |
| [Errors](errors.md) | `map_ok` and `map_err`, error scopes, framework rejections, error headers, `IntoError` |
| [Extraction](extraction.md) | What a user implements, the sealed bounds, extractors that cannot read one request together |
| [Middleware](middleware.md) | The middleware shapes and the rule for their arguments |
| [Routing](routing.md) | Routes, groups, fallbacks, the two shapes of a handler |
| [Dependency injection](di.md) | Registration, lifetimes, slots, the startup check |
| [Hot path](hot-path.md) | The request in its future, how to measure, connections, HTTP/2 streams |

For where the code lives, see [Architecture](../architecture.md).

## Principles

- **Explicit over magic.** Handlers, middleware and routes do what they look like they do.
  Macros cut boilerplate; they do not add behavior.
- **No position-dependent costs.** What a signature costs does not depend on the order of its
  arguments, and no hidden allocation or hot-path branch buys an ergonomic shortcut. When a
  combination needs extra machinery to work, refusing it at compile time comes first.
- **A compile error over a runtime surprise.** A combination that cannot work fails the build,
  or the app's startup, with a message that says why: extractors that cannot read one request
  together, a handler reading path parameters its route does not declare, a service nothing
  registered.
- **The request's internals stay private.** Neither the request's `Extensions` nor the `Parts`
  that holds them is public; values travel through extractors and slots.
- **Measure what a request pays.** A change on the request path reports the size of the request
  future before and after; see [Hot path](hot-path.md#measuring).
- **Weigh what a stricter rule costs.** Refusing what never worked is fine. Refusing what compiles
  today needs a look at the code that depends on it, such as downstream crates, and the gain has
  to outweigh the breakage.
