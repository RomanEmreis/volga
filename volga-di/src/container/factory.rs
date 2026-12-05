//! Generic factory for resolving types

use super::Error;

/// A function the container calls to construct a service
///
/// A factory's arguments are its dependencies: the container resolves each of them before the
/// call, and [`ContainerBuilder::validate`](crate::ContainerBuilder::validate) reads them from
/// the signature, so there is no list of dependencies to keep in step with the body, as there
/// is for a hand-written [`Inject`](crate::Inject).
///
/// - A factory with no arguments returns the service itself: `|| Clock::default()`.
/// - A factory with arguments returns `Result<T, Error>`: the arguments are resolved before
///   the call, and constructing the service from them may still fail. `Ok(..)` is the usual
///   body: `|clock: Clock| Ok(Session { clock })`.
/// - It takes up to five arguments, each a type implementing [`Inject`](crate::Inject) and
///   built by it; in volga that is normally `Dc<T>`, which resolves `T` from the container.
/// - A [`Container`](crate::Container) argument declares nothing, so what the factory resolves
///   through it is not checked by `validate`: it is found missing when it is first resolved.
///
/// # Example
/// ```
/// use volga_di::{Container, ContainerBuilder, Inject, error::Error};
///
/// struct Clock;
///
/// impl Inject for Clock {
///     fn inject(_: &Container) -> Result<Self, Error> {
///         Ok(Clock)
///     }
/// }
///
/// struct Session {
///     clock: Clock,
/// }
///
/// let mut builder = ContainerBuilder::new();
/// builder.register_scoped_factory(|clock: Clock| Ok(Session { clock }));
/// assert!(builder.validate().is_ok());
///
/// let container = builder.build();
/// assert!(container.resolve_shared::<Session>().is_ok());
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a factory the DI container can call",
    label = "not a factory",
    note = "a factory with no arguments returns the service itself: `|| Service::new()`",
    note = "a factory with arguments returns `Result<Service, Error>` with the DI error (`volga::di::error::Error`): `|db: Dc<Db>| Ok(Repo {{ db }})`",
    note = "it takes up to five arguments, each an `Inject` type such as `Dc<T>`, and must be `Send + Sync + 'static`"
)]
pub trait GenericFactory<Args>: Send + Sync + 'static {
    /// A type of object that will be resolved
    type Output;

    /// Calls a generic function and returns either a resolved object or error
    fn call(&self, args: Args) -> Result<Self::Output, Error>;
}

impl<F, R> GenericFactory<()> for F
where
    F: Fn() -> R + Send + Sync + 'static,
{
    type Output = R;

    #[inline]
    fn call(&self, _: ()) -> Result<Self::Output, Error> {
        Ok(self())
    }
}

macro_rules! define_generic_factory ({ $($param:ident)* } => {
    impl<F, R, $($param,)*> GenericFactory<($($param,)*)> for F
    where
        F: Fn($($param),*) -> Result<R, Error> + Send + Sync + 'static,
    {
        type Output = R;

        #[inline]
        #[allow(non_snake_case)]
        fn call(&self, ($($param,)*): ($($param,)*)) -> Result<Self::Output, Error> {
            (self)($($param,)*)
        }
    }
});

define_generic_factory! { T1 }
define_generic_factory! { T1 T2 }
define_generic_factory! { T1 T2 T3 }
define_generic_factory! { T1 T2 T3 T4 }
define_generic_factory! { T1 T2 T3 T4 T5 }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Container, ContainerBuilder, Inject};

    #[derive(Debug, Clone, Copy)]
    struct X(i32);

    #[derive(Debug, Clone, Copy)]
    struct Y(i32);

    #[derive(Debug, Clone, Copy)]
    struct Point(X, Y);

    impl Inject for X {
        fn inject(container: &Container) -> Result<Self, Error> {
            container.resolve()
        }
    }

    impl Inject for Y {
        fn inject(container: &Container) -> Result<Self, Error> {
            container.resolve()
        }
    }

    #[test]
    fn it_resolves_by_injection() {
        let mut container = ContainerBuilder::new();
        container.register_transient_factory(|| X(1));
        container.register_transient_factory(|| Y(2));
        container.register_transient_factory(|x: X, y: Y| Ok(Point(x, y)));

        let container = container.build();

        let point = container.resolve::<Point>().unwrap();

        assert_eq!(point.0.0, 1);
        assert_eq!(point.1.0, 2);
    }

    #[test]
    fn it_resolves_from_container() {
        let mut container = ContainerBuilder::new();
        container.register_transient_factory(|| X(1));
        container.register_transient_factory(|| Y(2));
        container.register_transient_factory(|c: Container| {
            let x: X = c.resolve()?;
            let y: Y = c.resolve()?;
            Ok(Point(x, y))
        });

        let container = container.build();

        let point = container.resolve::<Point>().unwrap();

        assert_eq!(point.0.0, 1);
        assert_eq!(point.1.0, 2);
    }
}
