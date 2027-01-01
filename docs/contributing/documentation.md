# Documentation

Where each kind of documentation lives, and how doc comments are written.

## Where it lives

| Reader | What | Where |
|---|---|---|
| Someone deciding whether to use volga | What it is, a first example, links | `README.md`, which crates.io shows as well |
| Someone using volga | Every public item, with examples; the feature flags | Doc comments, published on [docs.rs](https://docs.rs/volga/latest/volga/) |
| Someone learning volga | Guides by topic | The [tutorial](https://romanemreis.github.io/volga-docs/), a repository of its own, updated per release |
| Someone running an example | Runnable apps | `examples/` |
| Someone using `volga-open-api` | What it is and a first example; the details | Its `README.md`, which crates.io shows; `docs/openapi/` |
| Someone working on volga | How we work, and why the code is the way it is | `docs/contributing/` and `docs/design/` |

Each fact lives in one place, and the others link to it. A catalog - the extractors, the response
macros, the feature flags - belongs to the doc comments, where it is kept next to the code.

## Doc comments

Doc comments are written for the person using the API: clean and clear, not merely short. The
documentation of tokio and axum is the reference for tone.

- The first line is one sentence saying what the item does, in the third person: "Registers
  ...", "Sets ...", "Returns ...".
- Then the behavior as the user sees it: defaults, what happens on failure (the status a
  request is answered with, the error returned), and how the item interacts with its
  neighbors.
- Each statement is made once, in plain words. Repetition, filler and reasoning about the change
  itself are left out.
- A changed doc comment still reads as one text. Reread all of it before adding to it, and rework
  what no longer fits.
- Every public item explains itself. The `App`, `Route` and `RouteGroup` forms of one method
  each say what they do in their own scope and carry their own example; a link to a sibling
  can add detail, never replace the text.
- Configuration methods and extractors get an example. Examples compile (`no_run` where they
  would start a server), carry no unused names, and assert the result where that is cheap.
  An existing example is not removed.
- Enumerable things are lists: the variants of an enum, the values a `Limit` takes, the
  parameters of a constructor.
- `# Panics`, `# Errors` and `# Security` state the condition in the user's terms: what was
  passed, what the user sees.
- A "why" stays when it changes how the API is used, such as why a cache is bypassed. Why the
  implementation is the way it is - rejected alternatives, benchmark setups, the internals of a
  dependency - goes to a code comment or to [`docs/design/`](../design/README.md).
- A deprecated alias keeps a one-line doc and no example; see
  [Naming](../design/naming.md#deprecating-a-name).

The characters allowed in docs are those of [Code style](code-style.md#characters).

## Markdown documents

The documents in `docs/` follow the same rules: dry, specific, one topic per file, and a link
rather than a second copy. A design file is updated in the same pull request as the code that
changes its rules.
