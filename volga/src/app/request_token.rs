//! The cancellation token of a request
//!
//! A request's [`CancellationToken`](crate::CancellationToken) is cancelled when its response is
//! no longer wanted: the future answering it or the body of its response is dropped before it
//! finishes, or its connection fails or is closed by the shutdown timeout. A token for each
//! connection alone could not say the first: an HTTP/2 client resetting one stream, or closing
//! its connection cleanly, ends the connection without an error, and a connection's token
//! cancelled for one stream would cancel every other request on it.
//!
//! A request's token is created when it is first extracted, as a child of its connection's, so a
//! request that never asks for it creates nothing. What makes it free is where it is kept: the
//! request scope, which an extractor reads, is dropped once the handler's arguments are read,
//! and the future of the request, which sees the request abandoned, shares nothing with it. So
//! the token goes to [`ConnectionState`], keyed by the number of the request on its connection,
//! and the [`RequestGuard`] in the future of the request takes it back when the request is
//! answered or dropped. A request that took no token pays two loads of an atomic counter when it
//! ends, and nothing else.

use std::{
    pin::Pin,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};

use bytes::Bytes;
use hyper::body::{Body, Frame, SizeHint};
use tokio_util::sync::CancellationToken;

use crate::{HttpBody, HttpResult, ShutdownHandle, error::Error};

/// What the requests of one connection share
#[derive(Debug)]
pub(crate) struct ConnectionState {
    /// Cancelled when the connection fails, or when the shutdown timeout closes it
    token: CancellationToken,
    /// The server's shutdown handle, cloned once for the connection.
    ///
    /// A [`ShutdownHandle`] is a [`CancellationToken`], and cloning or dropping one locks the
    /// token's mutex - the same mutex for every clone of it, since they are one token. Cloned
    /// from the server's handle per request, it put one mutex in front of every request on
    /// every worker, twice. Kept here, a request touches only the count of this connection's
    /// `Arc`, and the token is cloned only for a handler that extracts it.
    shutdown: ShutdownHandle,
    /// The tokens of the requests in flight that extracted one
    requests: RequestTokens,
}

/// The tokens of the requests in flight on one connection that extracted one
#[derive(Debug, Default)]
struct RequestTokens {
    /// How many there are, read without the lock when a request ends: zero for a connection
    /// whose requests take no token, which is most of them
    len: AtomicUsize,
    /// A request's number and its token. A connection has few requests in flight, and fewer
    /// that took a token, so a list is searched faster than a map is hashed.
    entries: Mutex<Vec<(u64, CancellationToken)>>,
}

impl ConnectionState {
    /// Creates the state of a connection whose own token is `token`: a child of the token the
    /// server cancels when its shutdown runs out of time
    pub(crate) fn new(token: CancellationToken, shutdown: ShutdownHandle) -> Self {
        Self {
            token,
            shutdown,
            requests: RequestTokens::default(),
        }
    }

    /// The connection's own token, cancelled when the connection fails
    #[inline]
    pub(crate) fn token(&self) -> &CancellationToken {
        &self.token
    }

    /// The server's shutdown handle
    #[inline]
    pub(crate) fn shutdown(&self) -> &ShutdownHandle {
        &self.shutdown
    }

    /// The token of request `id`, created by the first call for it
    ///
    /// A request extracted again - by a middleware and then by the handler, say - gets the
    /// same token. A request a handler kept and reads from after it has been answered gets a
    /// token that only its connection cancels, and that stays here until the connection
    /// closes, since nothing is left to take it back.
    pub(crate) fn request_token(&self, id: u64) -> CancellationToken {
        let mut entries = self.requests.lock();
        if let Some((_, token)) = entries.iter().find(|(entry, _)| *entry == id) {
            return token.clone();
        }

        let token = self.token.child_token();
        entries.push((id, token.clone()));
        // Under the lock, so the count never says less than the list holds when it is read
        // without it; the request that pushed it reads it later on the same task
        self.requests.len.fetch_add(1, Ordering::Relaxed);
        token
    }

    /// Takes the token of request `id` back, if it extracted one
    #[inline]
    fn take(&self, id: u64) -> Option<CancellationToken> {
        if self.requests.len.load(Ordering::Relaxed) == 0 {
            return None;
        }
        self.take_slow(id)
    }

    #[cold]
    fn take_slow(&self, id: u64) -> Option<CancellationToken> {
        let mut entries = self.requests.lock();
        let index = entries.iter().position(|(entry, _)| *entry == id)?;
        let (_, token) = entries.swap_remove(index);
        self.requests.len.fetch_sub(1, Ordering::Relaxed);
        Some(token)
    }
}

impl RequestTokens {
    /// Locks the list. A panic while it was held left it whole, since it panics in neither
    /// `push` nor `swap_remove` past their allocation, so a poisoned lock is taken as it is.
    #[inline]
    fn lock(&self) -> MutexGuard<'_, Vec<(u64, CancellationToken)>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Held by the future of request `id` until it is answered: cancels the request's token if the
/// future is dropped first, and hands the token on to the body of the response if it is not
#[derive(Debug)]
pub(crate) struct RequestGuard {
    connection: Arc<ConnectionState>,
    id: u64,
}

impl RequestGuard {
    /// Creates the guard of request `id` on `connection`
    #[inline]
    pub(crate) fn new(connection: Arc<ConnectionState>, id: u64) -> Self {
        Self { connection, id }
    }

    /// The connection of the request and the number of the request on it, for its scope
    #[inline]
    pub(crate) fn scope(&self) -> (Arc<ConnectionState>, u64) {
        (Arc::clone(&self.connection), self.id)
    }

    /// The request is answered with `response`. If it extracted a token, the token is
    /// cancelled if the body of the response is dropped before it ends; an error, which the
    /// connection answers by closing the stream or itself, cancels it at once.
    ///
    /// The token is taken here, so the guard dropped at the end finds none.
    #[inline]
    pub(crate) fn complete(self, response: HttpResult) -> HttpResult {
        let Some(token) = self.connection.take(self.id) else {
            return response;
        };

        match response {
            Ok(mut response) => {
                let body = std::mem::replace(response.body_mut(), HttpBody::empty());
                *response.body_mut() = HttpBody::boxed(CancelOnDropBody::new(body, token));
                Ok(response)
            }
            Err(err) => {
                token.cancel();
                Err(err)
            }
        }
    }
}

impl Drop for RequestGuard {
    #[inline]
    fn drop(&mut self) {
        if let Some(token) = self.connection.take(self.id) {
            token.cancel();
        }
    }
}

/// The body of a response whose request extracted its token: cancels the token if it is
/// dropped before it ends
struct CancelOnDropBody {
    inner: HttpBody,
    token: CancellationToken,
    ended: bool,
}

impl CancelOnDropBody {
    #[inline]
    fn new(inner: HttpBody, token: CancellationToken) -> Self {
        Self {
            inner,
            token,
            ended: false,
        }
    }
}

impl Body for CancelOnDropBody {
    type Data = Bytes;
    type Error = Error;

    #[inline]
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let frame = Pin::new(&mut self.inner).poll_frame(cx);
        if let Poll::Ready(None) = frame {
            self.ended = true;
        }
        frame
    }

    #[inline]
    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    #[inline]
    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for CancelOnDropBody {
    #[inline]
    fn drop(&mut self) {
        // A body that says it has ended may be dropped without being polled to `None`
        if !self.ended && !self.inner.is_end_stream() {
            self.token.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;

    fn connection() -> Arc<ConnectionState> {
        Arc::new(ConnectionState::new(
            CancellationToken::new(),
            ShutdownHandle::new(),
        ))
    }

    fn response(body: HttpBody) -> HttpResult {
        Ok(crate::HttpResponse::from_inner(hyper::Response::new(body)))
    }

    #[test]
    fn it_takes_nothing_from_a_request_that_took_no_token() {
        let connection = connection();
        assert!(connection.take(0).is_none());

        connection.request_token(1);
        assert!(connection.take(0).is_none());
        assert!(connection.take(1).is_some());
        assert!(connection.take(1).is_none());
    }

    #[test]
    fn it_cancels_the_token_of_a_request_dropped_before_its_answer() {
        let connection = connection();
        let guard = RequestGuard::new(Arc::clone(&connection), 7);
        let (scope_connection, id) = guard.scope();
        let token = scope_connection.request_token(id);

        drop(guard);

        assert!(token.is_cancelled());
        assert!(connection.take(7).is_none());
    }

    #[test]
    fn it_leaves_the_tokens_of_other_requests_alone() {
        let connection = connection();
        let other = connection.request_token(8);

        drop(RequestGuard::new(Arc::clone(&connection), 7));

        assert!(!other.is_cancelled());
    }

    #[tokio::test]
    async fn it_leaves_the_token_of_a_body_read_to_its_end() {
        let connection = connection();
        let guard = RequestGuard::new(Arc::clone(&connection), 1);
        let token = connection.request_token(1);

        let response = guard.complete(response(HttpBody::full("a body"))).unwrap();
        assert!(!token.is_cancelled());

        let body = response.into_parts().1.collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], b"a body");
        assert!(!token.is_cancelled());
    }

    #[test]
    fn it_leaves_the_token_of_a_body_that_has_ended() {
        let connection = connection();
        let guard = RequestGuard::new(Arc::clone(&connection), 1);
        let token = connection.request_token(1);

        drop(guard.complete(response(HttpBody::empty())));

        assert!(!token.is_cancelled());
    }

    #[test]
    fn it_cancels_the_token_of_a_body_dropped_before_its_end() {
        let connection = connection();
        let guard = RequestGuard::new(Arc::clone(&connection), 1);
        let token = connection.request_token(1);

        let response = guard.complete(response(HttpBody::full("a body"))).unwrap();
        assert_eq!(response.body().size_hint().exact(), Some(6));
        drop(response);

        assert!(token.is_cancelled());
    }

    #[test]
    fn it_cancels_the_token_of_a_request_answered_with_an_error() {
        let connection = connection();
        let guard = RequestGuard::new(Arc::clone(&connection), 1);
        let token = connection.request_token(1);

        assert!(guard.complete(Err(Error::server_error("failed"))).is_err());

        assert!(token.is_cancelled());
    }

    #[test]
    fn it_leaves_a_response_alone_when_no_token_was_taken() {
        let guard = RequestGuard::new(connection(), 1);
        let response = guard.complete(response(HttpBody::full("a body"))).unwrap();
        assert_eq!(response.body().size_hint().exact(), Some(6));
    }

    #[test]
    fn it_makes_the_tokens_of_requests_children_of_the_connection() {
        let connection = connection();
        let token = connection.request_token(1);

        connection.token().cancel();

        assert!(token.is_cancelled());
    }
}
