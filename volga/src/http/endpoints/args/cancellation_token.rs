//! Extractors for [`CancellationToken`]

use std::ops::{Deref, DerefMut};
use tokio_util::sync::CancellationToken as TokioCancellationToken;

use crate::error::Error;
use crate::http::{FromRequestHead, RequestHead, endpoints::args::sealed::PathAccess};

/// The request's cancellation token, taken by a handler or middleware. See [`TokenGuard`] for
/// when it is cancelled.
pub type CancellationToken = TokenGuard;

/// The request's cancellation token: a [`tokio_util::sync::CancellationToken`] as an extractor.
///
/// It is cancelled when:
///
/// - the client gives up on the request before it is answered - it closes the connection, or
///   over HTTP/2 resets the request's stream - which drops the handler's future;
/// - the connection fails, or the shutdown timeout closes it.
///
/// A shutdown that has just started does not cancel it: the requests in flight are still
/// answered. See [`ShutdownHandle`](crate::ShutdownHandle) for that signal.
///
/// Once the request is answered, the token is left to its connection, so work a handler hands
/// off with it, such as a spawned task, keeps running until the connection fails or closes on
/// a shutdown timeout. A streamed response body whose client has gone is not signalled
/// through the token: the body is dropped, so a stream built in the response stops with it,
/// and a task sending to it through a channel sees the channel closed (`Sender::closed`).
///
/// Each request has a token of its own, a child of its connection's, so a stream reset over
/// HTTP/2 cancels that request alone. A middleware and the handler extracting it in one
/// request get the same token, and a request that never extracts it pays nothing for it.
/// Cancelling it from a handler notifies its clones and closes nothing.
///
/// # Example
/// ```no_run
/// use volga::{HttpResult, CancellationToken, ok};
///
/// async fn handle(token: CancellationToken) -> HttpResult {
///     ok!("Token cancellation status: {}", token.is_cancelled())
/// }
/// ```
#[derive(Debug)]
pub struct TokenGuard(TokioCancellationToken);

impl TokenGuard {
    /// Creates a new instance of `TokenGuard`
    #[inline]
    pub fn new(cancellation_token: TokioCancellationToken) -> Self {
        Self(cancellation_token)
    }

    /// Unwraps the inner [`tokio_util::sync::CancellationToken`]
    #[inline]
    pub fn into_inner(self) -> TokioCancellationToken {
        self.0
    }
}

impl Deref for TokenGuard {
    type Target = TokioCancellationToken;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for TokenGuard {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Clone for TokenGuard {
    #[inline]
    fn clone(&self) -> Self {
        Self::new(self.0.clone())
    }

    #[inline]
    fn clone_from(&mut self, source: &Self) {
        self.0.clone_from(&source.0);
    }
}

/// Extracts `CancellationToken` from the head of a request
impl FromRequestHead for TokenGuard {
    #[inline]
    fn from_head(head: &RequestHead<'_>) -> Result<Self, Error> {
        // Made by the first extraction, so a request that never asks for it makes nothing
        let token = head
            .scope()
            .map(|s| s.connection.request_token(s.request_id))
            .unwrap_or_default();

        Ok(Self::new(token))
    }

    // Reads no path parameter, so a positional extractor next to it takes its own
    const PATH_ACCESS: PathAccess = PathAccess::Ignored;
}

#[cfg(test)]
mod tests {
    use crate::app::request_token::ConnectionState;
    use crate::http::RequestHead;
    use crate::http::endpoints::args::cancellation_token::TokenGuard;
    use crate::http::endpoints::args::{FromPayload, FromRequestRef, Payload};
    use crate::http::request_scope::HttpRequestScope;
    use crate::{HttpBody, HttpRequest, ShutdownHandle};
    use hyper::Request;
    use tokio_util::sync::CancellationToken as TokioCancellationToken;

    /// A scope on a connection whose own token is `token`
    fn make_scope_with_token(token: TokioCancellationToken) -> HttpRequestScope {
        HttpRequestScope {
            connection: std::sync::Arc::new(ConnectionState::new(token, ShutdownHandle::new())),
            ..HttpRequestScope::default()
        }
    }

    #[tokio::test]
    async fn it_reads_from_payload() {
        let token = TokioCancellationToken::new();
        token.cancel();

        let scope = make_scope_with_token(token);
        let req = Request::get("/").body(()).unwrap();

        let (parts, _) = req.into_parts();
        let token =
            TokenGuard::from_payload(Payload::Parts(RequestHead::with_scope(&parts, &scope)))
                .await
                .unwrap();

        assert!(token.is_cancelled());
    }

    #[test]
    fn it_gets_new_token_from_parts_if_scope_missing() {
        let req = Request::get("/").body(()).unwrap();
        let (parts, _) = req.into_parts();
        assert!(TokenGuard::from_request(&RequestHead::from_parts(&parts)).is_ok());
    }

    #[test]
    fn it_gets_from_request_parts() {
        let token = TokioCancellationToken::new();
        token.cancel();

        let scope = make_scope_with_token(token);
        let req = Request::get("/").body(()).unwrap();

        let (parts, _) = req.into_parts();
        let token = TokenGuard::from_request(&RequestHead::with_scope(&parts, &scope)).unwrap();

        assert!(token.is_cancelled());
    }

    #[test]
    fn it_gets_from_request_ref() {
        let token = TokioCancellationToken::new();
        token.cancel();

        let scope = make_scope_with_token(token);
        let req = Request::get("/").body(HttpBody::empty()).unwrap();

        let (parts, body) = req.into_parts();
        let req = HttpRequest::from_parts(parts, body).with_scope(scope);

        let token = TokenGuard::from_request(&RequestHead::from_request(&req)).unwrap();

        assert!(token.is_cancelled());
    }

    #[test]
    fn it_derefs_mut() {
        let mut token = TokenGuard(TokioCancellationToken::new());

        token.cancel();

        *token = TokioCancellationToken::new();

        assert!(!token.is_cancelled());
    }

    #[test]
    fn it_clones() {
        let token = TokenGuard(TokioCancellationToken::new());
        token.cancel();

        let another_token = token.clone();

        assert!(another_token.is_cancelled());
    }

    #[test]
    fn it_clones_from() {
        let token = TokenGuard(TokioCancellationToken::new());
        token.cancel();

        let mut another_token = TokenGuard(TokioCancellationToken::new());
        another_token.clone_from(&token);

        assert!(another_token.is_cancelled());
    }
}
