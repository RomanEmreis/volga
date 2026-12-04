use hyper::header::ALLOW;
use std::sync::Arc;

use crate::{
    error::{
        Error, FallbackFunc,
        fallback::{PipelineFallbackHandler, default_fallback_handler},
        handler::{DefaultErrorHandler, PipelineErrorHandler},
    },
    http::{
        StatusCode,
        endpoints::{Endpoints, route::RoutePipeline},
    },
};

#[cfg(feature = "middleware")]
use {
    crate::{
        HttpResult,
        middleware::{HttpContext, Middlewares, NextFn},
    },
    futures_util::future::Either,
};

/// The terminal stage of the request pipeline: whatever answers the request
/// once the global middleware chain has run.
///
/// Routing happens before that chain, so which of them answers is decided
/// up front. Carrying the decision through the chain instead of acting on it
/// immediately is what keeps global middleware - and the per-request scope it
/// reads - on requests that match no route.
pub(crate) enum Terminal {
    /// The matched route's own middleware pipeline and handler.
    Route(RoutePipeline),

    /// No route matched the path: the application fallback answers.
    #[cfg(feature = "middleware")]
    Fallback(PipelineFallbackHandler),

    /// No route matched the path: the application fallback answers. It is called where it
    /// is kept, in the pipeline, rather than cloned for the request
    #[cfg(not(feature = "middleware"))]
    Fallback,

    /// No route matched the path, and the route group claiming its prefix answers with its
    /// own fallback, through the group's middleware. It runs through a pipeline the way a
    /// route does, but it is not one: once taken it leaves no terminal behind, so the
    /// middleware on the way still sees a request no route matched.
    GroupFallback(RoutePipeline),

    /// The path matched but the method did not: `405` with an `Allow` header
    /// listing the methods the path does have.
    MethodNotAllowed(Arc<str>),

    /// The path does not decode - a malformed percent-escape, or escapes that are not
    /// UTF-8 - so no route was looked up for it: `400`, through the error handler.
    MalformedPath,

    /// The matched route's pipeline has been handed off and is running. The
    /// pipeline is consumable, the fact that routing matched is not - the
    /// route's own middleware runs in this state and still has to see that it
    /// is serving an endpoint.
    #[cfg(feature = "middleware")]
    RouteTaken,
}

/// The error a request is refused with when no route answers its method: `405`, through the
/// error handler, with the methods there are - `allowed` - as the `Allow` header of whatever
/// response the handler answers with (RFC 9110 Section 15.5.6)
#[inline]
pub(crate) fn method_not_allowed(allowed: Option<&str>) -> Error {
    let err = Error::from(StatusCode::METHOD_NOT_ALLOWED);
    match allowed {
        Some(allowed) => err.with_header((ALLOW, allowed)),
        None => err,
    }
}

pub(crate) struct PipelineBuilder {
    #[cfg(feature = "middleware")]
    middlewares: Middlewares,
    /// The prefixes the static file mounts already in the chain answer under
    #[cfg(feature = "static-files")]
    static_mounts: Vec<Box<str>>,
    endpoints: Endpoints,
    error_handler: PipelineErrorHandler,
    fallback_handler: PipelineFallbackHandler,
}

impl std::fmt::Debug for PipelineBuilder {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PipelineBuilder(..)")
    }
}

pub(crate) struct Pipeline {
    #[cfg(feature = "middleware")]
    start: Option<NextFn>,
    endpoints: Endpoints,
    error_handler: PipelineErrorHandler,
    fallback_handler: PipelineFallbackHandler,
}

impl PipelineBuilder {
    #[cfg(feature = "middleware")]
    pub(super) fn new() -> Self {
        Self {
            middlewares: Middlewares::new(),
            #[cfg(feature = "static-files")]
            static_mounts: Vec::new(),
            endpoints: Endpoints::new(),
            error_handler: Arc::new(DefaultErrorHandler),
            fallback_handler: FallbackFunc::new(default_fallback_handler).into(),
        }
    }

    #[cfg(not(feature = "middleware"))]
    pub(super) fn new() -> Self {
        Self {
            endpoints: Endpoints::new(),
            error_handler: Arc::new(DefaultErrorHandler),
            fallback_handler: FallbackFunc::new(default_fallback_handler).into(),
        }
    }

    #[cfg(feature = "middleware")]
    pub(super) fn build(mut self) -> Pipeline {
        // The global chain ends in the stage that hands the request to whatever routing
        // decided, and is only built when there is middleware to put in front of it -
        // without any, `Pipeline::execute` goes to that stage directly
        let start = (!self.middlewares.is_empty())
            .then(|| self.middlewares.compose(Arc::new(HttpContext::hand_off)));

        self.endpoints.compose();

        Pipeline {
            endpoints: self.endpoints,
            error_handler: self.error_handler,
            fallback_handler: self.fallback_handler,
            start,
        }
    }

    #[cfg(not(feature = "middleware"))]
    pub(super) fn build(self) -> Pipeline {
        Pipeline {
            endpoints: self.endpoints,
            error_handler: self.error_handler,
            fallback_handler: self.fallback_handler,
        }
    }

    #[cfg(feature = "middleware")]
    pub(crate) fn middlewares_mut(&mut self) -> &mut Middlewares {
        &mut self.middlewares
    }

    /// Takes the `prefix` for a static file mount, and returns `false` when a mount already
    /// answers under it.
    ///
    /// A mount is one middleware in the chain and it answers everything under its prefix, so
    /// a second one there would answer nothing the first did not - it would only cost every
    /// request a second look at the filesystem, and the middleware it carries would never
    /// run. Turning the static file server on is a switch, and turning a switch on twice is
    /// on.
    #[cfg(feature = "static-files")]
    pub(crate) fn claim_static_mount(&mut self, prefix: &str) -> bool {
        if self
            .static_mounts
            .iter()
            .any(|mounted| mounted.as_ref() == prefix)
        {
            return false;
        }

        self.static_mounts.push(prefix.into());
        true
    }

    pub(crate) fn endpoints_mut(&mut self) -> &mut Endpoints {
        &mut self.endpoints
    }

    pub(crate) fn endpoints(&self) -> &Endpoints {
        &self.endpoints
    }

    pub(crate) fn set_error_handler(&mut self, handler: PipelineErrorHandler) {
        self.error_handler = handler;
    }

    pub(crate) fn set_fallback_handler(&mut self, handler: PipelineFallbackHandler) {
        self.fallback_handler = handler;
    }
}

impl Pipeline {
    #[inline]
    pub(crate) fn endpoints(&self) -> &Endpoints {
        &self.endpoints
    }

    #[inline]
    pub(super) fn error_handler(&self) -> &PipelineErrorHandler {
        &self.error_handler
    }

    #[inline]
    pub(super) fn fallback_handler(&self) -> &PipelineFallbackHandler {
        &self.fallback_handler
    }

    /// Runs the global middleware chain for `ctx`, and the terminal stage at its end
    ///
    /// Not an `async fn`, which would keep `ctx` twice in its future: the future returned is
    /// the chain's own, or the terminal stage's when there is no chain.
    #[cfg(feature = "middleware")]
    pub(crate) fn execute(
        &self,
        ctx: HttpContext,
    ) -> impl Future<Output = HttpResult> + Send + use<> {
        match &self.start {
            Some(next) => Either::Left(next(ctx)),
            None => Either::Right(ctx.execute()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PipelineBuilder;
    use crate::error::{
        ErrorFunc, FallbackFunc, fallback::PipelineFallbackHandler, handler::PipelineErrorHandler,
    };
    use crate::status;

    #[test]
    fn it_sets_error_and_fallback_handlers() {
        let mut builder = PipelineBuilder::new();

        let error_handler: PipelineErrorHandler =
            ErrorFunc::new(|_err| async { status!(418) }).into();
        builder.set_error_handler(error_handler.clone());
        assert!(std::sync::Arc::ptr_eq(
            &builder.error_handler,
            &error_handler
        ));

        let fallback_handler: PipelineFallbackHandler =
            FallbackFunc::new(|| async { status!(404) }).into();
        builder.set_fallback_handler(fallback_handler.clone());
        assert!(std::sync::Arc::ptr_eq(
            &builder.fallback_handler,
            &fallback_handler
        ));
    }

    #[cfg(feature = "middleware")]
    #[test]
    fn it_builds_without_middleware_pipeline() {
        let pipeline = PipelineBuilder::new().build();
        assert!(pipeline.start.is_none());
    }
}
