//! The [`Slot<T>`] extractor

use super::{Container, Dc, Dependencies, error::Error as DiError};
use crate::{
    error::Error,
    http::{FromRequestHead, RequestHead, endpoints::args::sealed::PathAccess},
};
use std::{any::type_name, fmt, marker::PhantomData};

/// Fills the request's slot of `T`, registered with
/// [`App::add_scoped_slot`](crate::App::add_scoped_slot). Handlers and later middleware read
/// the value as [`Dc<T>`].
///
/// A read before the fill fails with `500`, or gives `None` as `Option<Dc<T>>`, and leaves the
/// slot empty for the fill. [`App::run`](crate::App::run) refuses to start if a middleware
/// takes `Slot<T>` of a `T` that is not registered as a slot; in `wrap`, through
/// `HttpContext::extract`, only [`fill`](Self::fill) reports it.
pub struct Slot<T> {
    /// The request's scope
    scope: Container,

    /// Neither owns nor borrows a `T`, and is `Send + Sync` whatever `T` is
    marker: PhantomData<fn() -> T>,
}

impl<T> fmt::Debug for Slot<T> {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Slot").field(&type_name::<T>()).finish()
    }
}

impl<T: Send + Sync + 'static> Slot<T> {
    /// Fills the slot and returns the value as handlers see it.
    ///
    /// # Errors
    /// [`AlreadyFilled`](DiError::AlreadyFilled) if the slot is filled in this request
    /// already, and `value` is dropped; [`NotSlot`](DiError::NotSlot) or
    /// [`NotRegistered`](DiError::NotRegistered) if `T` is not registered as a slot. `?` turns
    /// either into a `500`.
    #[inline]
    pub fn fill(self, value: T) -> Result<Dc<T>, DiError> {
        self.scope.fill(value).map(Dc::from_arc)
    }
}

impl<T: Send + Sync + 'static> FromRequestHead for Slot<T> {
    #[inline]
    fn from_head(head: &RequestHead<'_>) -> Result<Self, Error> {
        let scope: &Container = head.extensions().try_into()?;
        Ok(Self {
            scope: scope.clone(),
            marker: PhantomData,
        })
    }

    #[inline]
    fn dependencies(deps: &mut Dependencies) {
        deps.fills::<T>();
    }

    // Reads no path parameter, so a positional extractor next to it takes its own
    const PATH_ACCESS: PathAccess = PathAccess::Ignored;
}

#[cfg(test)]
mod tests {
    use super::Slot;
    use crate::di::{ContainerBuilder, Dc, error::Error as DiError};
    use crate::http::{FromRequestHead, RequestHead};
    use hyper::Request;

    struct Session(&'static str);

    #[test]
    fn it_fills_the_slot_of_the_request_scope() {
        let mut builder = ContainerBuilder::new();
        builder.register_scoped_slot::<Session>();
        let container = builder.build();

        let mut req = Request::get("/").body(()).unwrap();
        req.extensions_mut().insert(container.create_scope());
        let (parts, _) = req.into_parts();
        let head = RequestHead::from_parts(&parts);

        assert!(Dc::<Session>::from_head(&head).is_err());

        let filled = Slot::<Session>::from_head(&head)
            .unwrap()
            .fill(Session("alice"))
            .unwrap();

        assert_eq!(filled.0, "alice");

        assert_eq!(Dc::<Session>::from_head(&head).unwrap().0, "alice");
    }

    #[test]
    fn it_refuses_a_second_fill() {
        let mut builder = ContainerBuilder::new();
        builder.register_scoped_slot::<Session>();
        let container = builder.build();

        let mut req = Request::get("/").body(()).unwrap();
        req.extensions_mut().insert(container.create_scope());
        let (parts, _) = req.into_parts();
        let head = RequestHead::from_parts(&parts);

        let fill = |user| {
            Slot::<Session>::from_head(&head)
                .unwrap()
                .fill(Session(user))
        };

        assert!(fill("alice").is_ok());
        assert!(matches!(fill("bob"), Err(DiError::AlreadyFilled(_))));
        assert_eq!(Dc::<Session>::from_head(&head).unwrap().0, "alice");
    }

    #[test]
    fn it_refuses_a_type_the_container_builds() {
        let mut builder = ContainerBuilder::new();
        builder.register_scoped_factory(|| Session("built"));
        let container = builder.build();

        let mut req = Request::get("/").body(()).unwrap();
        req.extensions_mut().insert(container.create_scope());
        let (parts, _) = req.into_parts();

        let head = RequestHead::from_parts(&parts);

        let fill = Slot::<Session>::from_head(&head)
            .unwrap()
            .fill(Session("filled"));

        assert!(matches!(fill, Err(DiError::NotSlot(_))));
        assert_eq!(Dc::<Session>::from_head(&head).unwrap().0, "built");
    }

    #[test]
    fn it_shows_the_type_it_fills() {
        let mut builder = ContainerBuilder::new();
        builder.register_scoped_slot::<Session>();
        let container = builder.build();

        let mut req = Request::get("/").body(()).unwrap();
        req.extensions_mut().insert(container.create_scope());
        let (parts, _) = req.into_parts();

        let slot = Slot::<Session>::from_head(&RequestHead::from_parts(&parts)).unwrap();

        assert_eq!(
            format!("{slot:?}"),
            format!("Slot({:?})", std::any::type_name::<Session>())
        );
    }

    #[test]
    fn it_fails_without_a_container() {
        let (parts, _) = Request::get("/").body(()).unwrap().into_parts();

        assert!(Slot::<Session>::from_head(&RequestHead::from_parts(&parts)).is_err());
    }
}
