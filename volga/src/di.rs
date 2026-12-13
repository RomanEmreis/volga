//! Tools for Dependency Injection
//!
//! A service's lifetime decides who shares an instance of it:
//!
//! - a **singleton** ([`App::add_singleton`]) - one instance for the whole app, shared by
//!   every request at once;
//! - a **scoped** service ([`App::add_scoped_factory`] and the other `add_scoped*` methods) -
//!   one instance per request, shared by every handler argument and middleware that resolves
//!   it during that request;
//! - a **transient** service ([`App::add_transient_factory`] and the other `add_transient*`
//!   methods) - a new instance every time it is resolved.
//!
//! A scoped or transient service built from other services is registered with a factory
//! whose arguments are those services: `app.add_scoped_factory(|db: Dc<Db>| Ok(Repo { db }))`.
//! The factory's signature is its list of dependencies, so the startup check below sees them
//! with nothing declared by hand. A factory with arguments returns `Result<T, Error>` with
//! the DI [`Error`](error::Error); one without them returns the service itself. A type with
//! no dependencies can use `_default`, and a hand-written [`Inject`] is the fallback for
//! construction a closure cannot express - see [`App::add_scoped`].
//!
//! [`Dc<T>`] gives a handler `&T`. A singleton or a scoped service whose state changes while
//! the app runs keeps that state behind interior mutability - a [`Mutex`](std::sync::Mutex),
//! an [`RwLock`](std::sync::RwLock), an atomic - and changes it through `&self`. See [`Dc`]
//! for an example.
//!
//! A value a middleware computes for handlers, such as a session, goes into a slot: registered
//! with [`App::add_scoped_slot`], filled through [`Slot<T>`], read as [`Dc<T>`].
//!
//! [`App::run`] checks the registrations before it starts. It refuses to start on a
//! dependency cycle, on a service depending on one nobody registered, and on a handler or a
//! middleware taking [`Dc<T>`] of a `T` nobody registered - which would otherwise answer
//! `500` on every request that reached it. `Option<Dc<T>>` takes a service that may not be
//! registered. It refuses a misused slot as well (see [`Slot`]). A service resolved while a
//! request runs - through `HttpContext::resolve`, `HttpContext::extract` or the
//! [`Container`] itself - cannot be seen at startup.

use super::{App, error::Error};
use std::{borrow::Cow, sync::Arc};
pub use {
    self::{dc::Dc, slot::Slot},
    volga_di::{Container, ContainerBuilder, Dependencies, GenericFactory, Inject},
};

pub mod dc;
mod slot;

/// Dependency injection errors
pub mod error {
    pub use volga_di::error::{Error, Issue, ValidationError};
}

impl crate::error::IntoError for error::Error {
    #[inline]
    fn into_error(self) -> Error {
        Error::server_error(self.to_string())
    }
}

/// What a handler or a middleware resolves from the container, kept until the app starts
/// together with a weak handle on it.
///
/// The app can still let go of a part after it is registered: a route, a `map_err` or a
/// fallback mapped again replaces the handler and the middleware bound to it, and a route
/// group's middleware attached to nothing goes when the group closes. A part the app no
/// longer holds when it starts can never run, so what it resolves is not checked.
pub(crate) struct HeldRequirement {
    held: Box<dyn Fn() -> bool + Send + Sync>,
    consumer: Cow<'static, str>,
    declare: fn(&mut Dependencies),
}

impl std::fmt::Debug for HeldRequirement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeldRequirement")
            .field("consumer", &self.consumer)
            .finish_non_exhaustive()
    }
}

impl App {
    /// Declares what `part` resolves from the container, for [`App::run`] to check if the
    /// app still holds `part` when it starts
    pub(crate) fn require_while_held<T>(
        &mut self,
        part: &Arc<T>,
        consumer: impl Into<Cow<'static, str>>,
        declare: fn(&mut Dependencies),
    ) where
        T: ?Sized + Send + Sync + 'static,
    {
        let part = Arc::downgrade(part);
        self.held_requirements.push(HeldRequirement {
            held: Box::new(move || part.strong_count() > 0),
            consumer: consumer.into(),
            declare,
        });
    }

    /// Declares to the container what the parts the app still holds resolve
    pub(crate) fn declare_held_requirements(mut self) -> Self {
        for requirement in std::mem::take(&mut self.held_requirements) {
            if (requirement.held)() {
                self.container
                    .require(requirement.consumer, requirement.declare);
            }
        }
        self
    }
}

/// DI specific impl for [`App`]
impl App {
    /// Registers singleton service
    ///
    /// > **Note:** every request shares this one instance, and [`Dc<T>`] gives it as `&T`.
    /// > State that changes after registration goes behind interior mutability inside `T`:
    /// > a [`Mutex`](std::sync::Mutex), an [`RwLock`](std::sync::RwLock) or an atomic.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// #[derive(Default, Clone)]
    /// struct Singleton;
    ///
    /// let mut app = App::new();
    /// let singleton = Singleton::default();
    /// app.add_singleton(singleton);
    /// ```
    pub fn add_singleton<T: Send + Sync + 'static>(&mut self, instance: T) -> &mut Self {
        self.container.register_singleton(instance);
        self
    }

    /// Registers a scoped service constructed by `factory`
    ///
    /// The container calls `factory` once per request, the first time the service is
    /// resolved, and every handler argument and middleware resolving it during that request
    /// shares the result.
    ///
    /// The factory's arguments are its dependencies: each is resolved before the call, and
    /// [`App::run`] reads them from the signature to check at startup that they are
    /// registered, so nothing has to be declared by hand.
    ///
    /// - A factory with no arguments returns the service: `|| Service::new()`.
    /// - A factory with arguments returns `Result<T, Error>` with the DI
    ///   [`Error`](error::Error): the arguments are resolved before the call, and constructing
    ///   the service may still fail. Return `Ok(..)` when it cannot.
    /// - It takes up to five arguments, each an [`Inject`] type, normally [`Dc<T>`].
    /// - A [`Container`] argument declares nothing, so what the factory resolves through it is
    ///   not checked at startup.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, di::Dc};
    ///
    /// #[derive(Default)]
    /// struct Db;
    ///
    /// struct Repo {
    ///     db: Dc<Db>,
    /// }
    ///
    /// struct RequestClock;
    ///
    /// let mut app = App::new();
    /// app.add_singleton(Db::default());
    ///
    /// // No arguments: returns the service
    /// app.add_scoped_factory(|| RequestClock);
    ///
    /// // With arguments: returns `Result`, and `Db` is checked at startup
    /// app.add_scoped_factory(|db: Dc<Db>| Ok(Repo { db }));
    /// ```
    pub fn add_scoped_factory<T, F, Args>(&mut self, factory: F) -> &mut Self
    where
        T: Send + Sync + 'static,
        F: GenericFactory<Args, Output = T>,
        Args: Inject,
    {
        self.container.register_scoped_factory(factory);
        self
    }

    /// Registers a scoped service constructed by [`Default::default`]
    ///
    /// > **Note:** the [`Default::default`] method will be called once per scope
    /// > and the result will be available and reused per this scope lifetime.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// #[derive(Default, Clone)]
    /// struct ScopedService;
    ///
    /// let mut app = App::new();
    /// app.add_scoped_default::<ScopedService>();
    /// ```
    pub fn add_scoped_default<T>(&mut self) -> &mut Self
    where
        T: Default + Send + Sync + 'static,
    {
        self.container.register_scoped_default::<T>();
        self
    }

    /// Registers a scoped service constructed by its own [`Inject`] implementation
    ///
    /// This is the fallback for construction a closure cannot express; a service built from
    /// other services is usually registered with [`add_scoped_factory`](Self::add_scoped_factory).
    /// [`Inject::inject`] resolves its dependencies through the [`Container`], which the
    /// startup check cannot see, so declare each of them in [`Inject::dependencies`] as well:
    /// a dependency left out there is not checked.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, di::{Container, Dependencies, Inject, error::Error}};
    ///
    /// #[derive(Default, Clone)]
    /// struct Db;
    ///
    /// struct Repo {
    ///     db: Db,
    /// }
    ///
    /// impl Inject for Repo {
    ///     fn inject(container: &Container) -> Result<Self, Error> {
    ///         Ok(Self { db: container.resolve::<Db>()? })
    ///     }
    ///
    ///     fn dependencies(deps: &mut Dependencies) {
    ///         deps.add::<Db>();
    ///     }
    /// }
    ///
    /// let mut app = App::new();
    /// app.add_singleton(Db::default());
    /// app.add_scoped::<Repo>();
    /// ```
    pub fn add_scoped<T: Inject + 'static>(&mut self) -> &mut Self {
        self.container.register_scoped::<T>();
        self
    }

    /// Registers a slot for `T`: a value per request that a middleware fills through
    /// [`Slot<T>`] and handlers read as [`Dc<T>`].
    ///
    /// The container never builds `T`, so [`App::run`] refuses to start if a registered
    /// service depends on it.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, di::{Dc, Slot}, error::Error, headers::HttpHeaders, ok};
    ///
    /// struct Session {
    ///     user: String,
    /// }
    ///
    /// async fn load_session(headers: &HttpHeaders) -> Result<Session, Error> {
    ///     // a round trip to the database
    /// #   let _ = headers;
    /// #   Ok(Session { user: "alice".into() })
    /// }
    ///
    /// let mut app = App::new();
    /// app.add_scoped_slot::<Session>();
    ///
    /// # #[cfg(feature = "middleware")]
    /// app.with(|headers: HttpHeaders, slot: Slot<Session>, next| async move {
    ///     slot.fill(load_session(&headers).await?)?;
    ///     next.await
    /// });
    ///
    /// app.map_get("/me", |session: Dc<Session>| async move { ok!("{}", session.user) });
    /// ```
    pub fn add_scoped_slot<T: Send + Sync + 'static>(&mut self) -> &mut Self {
        self.container.register_scoped_slot::<T>();
        self
    }

    /// Registers a transient service constructed by `factory`
    ///
    /// The container calls `factory` every time the service is resolved. The factory follows
    /// the rules of [`add_scoped_factory`](Self::add_scoped_factory): its arguments are its
    /// dependencies and are checked at startup, a factory with no arguments returns the
    /// service, and one with arguments returns `Result<T, Error>` with the DI
    /// [`Error`](error::Error).
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, di::Dc};
    ///
    /// #[derive(Default)]
    /// struct Config {
    ///     prefix: String,
    /// }
    ///
    /// struct IdGenerator;
    ///
    /// struct OrderId(String);
    ///
    /// let mut app = App::new();
    /// app.add_singleton(Config::default());
    ///
    /// // No arguments: returns the service
    /// app.add_transient_factory(|| IdGenerator);
    ///
    /// // With arguments: returns `Result`, and `Config` is checked at startup
    /// app.add_transient_factory(|config: Dc<Config>| Ok(OrderId(format!("{}-1", config.prefix))));
    /// ```
    pub fn add_transient_factory<T, F, Args>(&mut self, factory: F) -> &mut Self
    where
        T: Send + Sync + 'static,
        F: GenericFactory<Args, Output = T>,
        Args: Inject,
    {
        self.container.register_transient_factory(factory);
        self
    }

    /// Registers a transient service constructed by [`Default::default`]
    ///
    /// > **Note:** the [`Default::default`] method will be called
    /// > every time once this service requested.
    ///
    /// # Example
    /// ```no_run
    /// use volga::App;
    ///
    /// #[derive(Default, Clone)]
    /// struct TransientService;
    ///
    /// let mut app = App::new();
    /// app.add_transient_default::<TransientService>();
    /// ```
    pub fn add_transient_default<T>(&mut self) -> &mut Self
    where
        T: Default + Send + Sync + 'static,
    {
        self.container.register_transient_default::<T>();
        self
    }

    /// Registers a transient service constructed by its own [`Inject`] implementation
    ///
    /// The fallback for construction a closure cannot express, as for
    /// [`add_scoped`](Self::add_scoped): a service built from other services is usually
    /// registered with [`add_transient_factory`](Self::add_transient_factory), and an
    /// [`Inject`] implementation declares what it resolves in [`Inject::dependencies`] for the
    /// startup check to see it.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, di::{Container, Inject, error::Error}};
    ///
    /// struct TransientService;
    ///
    /// impl Inject for TransientService {
    ///     fn inject(_: &Container) -> Result<Self, Error> {
    ///         Ok(Self)
    ///     }
    /// }
    ///
    /// let mut app = App::new();
    /// app.add_transient::<TransientService>();
    /// ```
    pub fn add_transient<T: Inject + 'static>(&mut self) -> &mut Self {
        self.container.register_transient::<T>();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::App;
    use volga_di::{Container, Inject};

    #[derive(Default)]
    struct TestDependency;

    impl Inject for TestDependency {
        fn inject(_: &Container) -> Result<Self, volga_di::error::Error> {
            Ok(TestDependency)
        }
    }

    #[test]
    fn it_adds_singleton() {
        let mut app = App::new();
        app.add_singleton(TestDependency);

        let container = app.container.build();
        let dep = container.resolve_shared::<TestDependency>();

        assert!(dep.is_ok());
    }

    #[test]
    fn it_adds_scoped() {
        let mut app = App::new();
        app.add_scoped::<TestDependency>();

        let container = app.container.build();
        let dep = container.resolve_shared::<TestDependency>();

        assert!(dep.is_ok());
    }

    #[test]
    fn it_adds_scoped_factory() {
        let mut app = App::new();
        app.add_scoped_factory(|| TestDependency);

        let container = app.container.build();
        let dep = container.resolve_shared::<TestDependency>();

        assert!(dep.is_ok());
    }

    #[test]
    fn it_adds_scoped_default() {
        let mut app = App::new();
        app.add_scoped_default::<TestDependency>();

        let container = app.container.build();
        let dep = container.resolve_shared::<TestDependency>();

        assert!(dep.is_ok());
    }

    #[test]
    fn it_adds_transient() {
        let mut app = App::new();
        app.add_transient::<TestDependency>();

        let container = app.container.build();
        let dep = container.resolve_shared::<TestDependency>();

        assert!(dep.is_ok());
    }

    #[test]
    fn it_adds_transient_factory() {
        let mut app = App::new();
        app.add_transient_factory(|| TestDependency);

        let container = app.container.build();
        let dep = container.resolve_shared::<TestDependency>();

        assert!(dep.is_ok());
    }

    #[test]
    fn it_adds_transient_default() {
        let mut app = App::new();
        app.add_transient_default::<TestDependency>();

        let container = app.container.build();
        let dep = container.resolve_shared::<TestDependency>();

        assert!(dep.is_ok());
    }
}
