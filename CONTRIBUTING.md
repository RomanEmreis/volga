# Contributing

Thanks for your interest in contributing! ❤️  
All kinds of contributions are welcome - ideas, bug reports, documentation fixes,
and code improvements.

This project is currently maintained by a small team (often just one person),
so please keep that in mind when interacting or proposing changes.

## Reporting issues

Before opening an issue:
- Please check if a similar issue already exists.
- Include clear steps to reproduce (if applicable).
- For feature requests, describe the problem you're trying to solve.

If you're unsure, feel free to open a discussion first.

## Pull Requests

A few simple guidelines:

- All changes should go through a pull request.
- Keep PRs focused and reasonably small.
- Follow existing code style and conventions.
- Add tests where it makes sense.
- Clearly describe *why* the change is needed, not just *what* changed.

Draft PRs are totally fine if you want early feedback.

### The description

Fill in the [template](.github/PULL_REQUEST_TEMPLATE.md); its comments say what goes where.
Dry and to the point:

- The title names the release it ships in (`0.2.0:`) or the kind of change (`fix:`, `doc:`),
  and the main change in one clause. Decision IDs in parentheses are fine; the rest goes in
  the body.
- The summary starts with `Closes #N` when there is an issue, then says what changed and why
  in a few sentences, one per change, citing decisions rather than retelling them.
- Every checkbox stays, ticked or not. A note under a box only where it needs one: what
  breaks, what was not run.
- Notes for reviewers are short bullets: non-obvious choices, intentional omissions, what
  needs a closer look.
- The description is proportional to the diff: a small change gets a short one.

## Documentation

Doc comments are written for the person using the API: clean and clear, not merely short.

- The first line is one sentence saying what the item does, in the third person: "Registers
  ...", "Sets ...", "Returns ...".
- Then the behavior as the user sees it: defaults, what happens on failure (the status a
  request is answered with, the error returned), and how the item interacts with its
  neighbors.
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
  dependency - goes to a code comment or `docs/api-design.md`.
- Characters come from a US keyboard: `-` instead of an em dash, `->` instead of an arrow.

## Breaking changes

Breaking changes are welcome, but:
- Please open an issue or discussion first.
- Clearly explain the motivation and impact.
- Migration guidance is highly appreciated.

## Communication

Be kind, constructive, and respectful.
By participating in this project, you agree to follow the Code of Conduct.

Thank you for helping make this project better! 🚀
