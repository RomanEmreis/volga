# Dependency injection

How services are registered and resolved, how a middleware hands a value to a handler, and how
the app checks the graph before it starts. The container is the `volga-di` crate; the volga side
is `volga/src/di.rs`, `volga/src/di/dc.rs` and `volga/src/di/slot.rs`, behind the `di` feature.

## Registering and resolving

- `app.add_singleton(value)` registers an instance.
- `add_scoped_factory` and `add_transient_factory` register a factory closure, and are the
  documented default. Its arguments, up to five `Inject` types and normally `Dc<T>`, are the
  dependencies the startup check reads.
- `add_scoped_default` and `add_transient_default` build the service with `Default`.
- `add_scoped::<T>()` and `add_transient::<T>()` register an `Inject` implementor. A hand-written
  `Inject` with `dependencies()` is the fallback, and comes last in the docs.
- `Dc<T>` in a handler's signature resolves `T` from the container.

A factory with arguments returns `Result<T, Error>`, and one without them returns `T`. A single
return type for both was tried, through a return-type trait with a marker parameter, and it made
every `|..| Ok(..)` factory ambiguous (`E0282` / `E0283`), since the registered type is inferred
from the closure. `GenericFactory` carries a `#[diagnostic::on_unimplemented]` that states the
rule instead (#297).

`Dc<T>` derefs to `&T` only, with no `DerefMut`: a singleton is shared by every request and a
scoped service by its request. A service whose state changes keeps it behind interior mutability
(`Mutex`, `RwLock`, atomics) and changes it through `&self`. `Dc::cloned` gives a private copy.

## Lifetimes

Services, singletons especially, are released when `run()` ends and before it returns. That is
why a connection holds the app's state through a `Weak<AppEnv>` and upgrades it per request; see
[Hot path](hot-path.md#connections-hold-a-weakappenv). A change that gives a connection or a
request scope a strong reference to `AppEnv` or to the container changes when singletons are
dropped. `volga/tests/di_lifetimes.rs` guards it, and fails only with HTTP/2 on
(`--features di,test,http2`).

## Slots

A middleware hands a value to the handlers through a slot, filled once per request (#272):

```rust
app.add_scoped_slot::<Session>();

app.with(async |cookies: Cookies, db: Dc<Db>, slot: Slot<Session>, next: Next| {
    slot.fill(db.session(&cookies).await?)?;
    next.await
});

app.map_get("/me", async |session: Dc<Session>| ok!("{}", session.user));
```

A slot is registered as `ServiceEntry::Slot(index)`, numbered with the scoped cells in `build`.
Nothing builds `T`: the `Slot<T>` extractor is a clone of the request scope that calls
`Container::fill`, as `Dc<T>` calls `resolve_shared`, and it is declared with
`Dependencies::fills`. volga-di has no slot type of its own, so the two crates never offer two
`Slot`s.

Why a slot is its own registration rather than a scoped service filled before its first read:

- A read before the fill is an error (`Error::NotFilled`) and leaves the slot empty. A scoped
  default would let an early reader, such as a global `Option<Dc<T>>`, break the fill further
  down.
- A second fill is an error (`Error::AlreadyFilled`): an earlier reader may hold the first value.
- A type is either built or filled. `App::run` refuses a fill of a type registered otherwise and a
  service depending on a slot, which may be empty when the service is built.
- Scoped only. A value for the whole app is a singleton, or a `tokio::sync::OnceCell` singleton
  filled with `get_or_try_init`: a slot filled by the first request would decide for all.

## The startup check

A registration learns what it needs from the signature it is given. A handler's or a
middleware's extractors declare what they resolve from the container, and so do a factory's
arguments: `app.add_scoped_factory(|db: Dc<Db>| Ok(Repo { db }))` declares `Db`, and `App::run`
checks it at startup with nothing kept in step by hand.

`ContainerBuilder::validate` checks the declared graph for these issues, and `App::run` returns
`Err` on any of them:

- `Cycle`: services that depend on one another in a loop.
- `Missing`: a service depends on a type nothing registered.
- `Unregistered`: a handler or a middleware resolves a type nothing registered.
- `SlotDependency`: a registered service depends on a slot.
- `NotSlot`: something fills a type registered otherwise.

A cycle through types that declare nothing is not seen by the check, and panics when it is
constructed (a per-thread construction stack in `volga-di/src/container.rs`).

Extractors declare what they resolve through a `dependencies` method: on `FromRequestHead` for the
user's own, on `FromRequestRef` (hidden on `FromRequest`, crate-private on `FromPayload`). `Dc<T>`
adds `T`, signed and private cookies add their key, tuples, `Result` and `Valid` forward, and
`Option` declares nothing, since its service is optional.

A hand-written declaration - `Inject::dependencies`, `FromRequestHead::dependencies` - is the
fallback for what a signature cannot show, such as a service resolved inside `inject` or read
through `RequestHead::extract`. Nothing compares it with what the body resolves, so leaving it
out silently drops the type from the check. The documentation therefore presents the signature
first and the declaration second: a factory taking `Dc<T>` arguments, then `_default`, then a
hand-written `Inject`. A `Container` taken as an argument declares nothing, so a factory that
resolves through it is outside the check as well.

### Registration points

Every registration point - `map_route_impl`, `map_err`, `map_fallback`, the group fallback,
`map_ws` / `map_msg`, and `with` / `filter` / `map_ok` / `map_err` / `tap_req` on the app, a group
and a route - declares through `App::require_while_held(&arc, consumer, declare)`. It keeps a
`Weak` on the piece the app stores: the route's `RouteHandler`, a `MiddlewareFn`, the error or
fallback handler, the `Arc` that `map_ws` / `map_msg` wrap the user's handler in.
`AppEnv::try_from` declares only the pieces still alive (`App::declare_held_requirements`).
Remapping a route, `map_err` or a fallback drops the old handler with its middleware, and a group
keeps none of the middleware it hands out, so a dead handle means the piece can never run.

Nothing in volga calls `container.require` directly except that flush. **A new registration point
with extractor arguments calls `require_while_held` on the `Arc` it stores.** `wrap`, `attach` and
`HttpContext::resolve` resolve at run time and are not checked.
