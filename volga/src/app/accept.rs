//! Accepting connections, the same way on every port the server listens on

use crate::Limit;
use std::{io, sync::Arc, time::Duration};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{OwnedSemaphorePermit, Semaphore, TryAcquireError},
};

/// How long to wait after an error before accepting again
///
/// An error such as running out of file descriptors stays until a connection closes, and the
/// listener is ready all that time, so accepting again at once would only spin.
const RETRY_DELAY: Duration = Duration::from_millis(50);

/// Accepts the next connection, trying again after an error for as long as it takes.
///
/// An error is about one connection, or about what the process is short of at the moment - file
/// descriptors above all - and never the end of the listener, so the caller does not see it.
///
/// Cancellation-safe: no connection is lost with a future that is dropped before it is ready.
pub(crate) async fn accept(listener: &TcpListener) -> TcpStream {
    // One line for a row of errors: they come every `RETRY_DELAY` while the cause stays
    #[cfg(feature = "tracing")]
    let mut reported = false;

    loop {
        match listener.accept().await {
            Ok((stream, _)) => return stream,
            // The client gave up while its connection was still in the queue: the next one is
            // not affected
            Err(err) if is_connection_error(&err) => {}
            Err(_err) => {
                #[cfg(feature = "tracing")]
                if !reported {
                    tracing::error!("failed to accept a connection, trying again: {_err:#}");
                    reported = true;
                }
                tokio::time::sleep(RETRY_DELAY).await;
            }
        }
    }
}

/// Whether `err` is about the connection that was being accepted alone
#[inline]
fn is_connection_error(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
    )
}

/// The limit of [`App::with_max_connections`](crate::App::with_max_connections), which every
/// port the server listens on counts its connections towards
#[derive(Clone, Debug)]
pub(crate) struct ConnectionLimit(Option<Arc<Semaphore>>);

impl ConnectionLimit {
    /// Creates a [`ConnectionLimit`], which limits nothing unless `limit` is a number
    #[inline]
    pub(crate) fn new(limit: Limit<usize>) -> Self {
        Self(match limit {
            Limit::Limited(n) => Some(Arc::new(Semaphore::new(n))),
            _ => None,
        })
    }

    /// Takes the place of one connection, which it gives back when the permit is dropped.
    /// `Ok(None)` when there is no limit, and an error when every place is taken.
    #[inline]
    pub(crate) fn try_acquire(&self) -> Result<Option<OwnedSemaphorePermit>, TryAcquireError> {
        let permit = self
            .0
            .as_ref()
            .map(|places| Arc::clone(places).try_acquire_owned())
            .transpose();

        #[cfg(feature = "tracing")]
        if permit.is_err() {
            tracing::warn!("incoming connection rejected: max_connections limit reached");
        }

        permit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_does_not_limit_connections_by_default() {
        for limit in [Limit::Default, Limit::Unlimited] {
            let limit = ConnectionLimit::new(limit);

            assert!(matches!(limit.try_acquire(), Ok(None)));
        }
    }

    #[test]
    fn it_shares_one_limit_between_clones() {
        let limit = ConnectionLimit::new(Limit::Limited(1));
        let other_port = limit.clone();

        let permit = limit.try_acquire().unwrap();
        assert!(permit.is_some());
        assert!(other_port.try_acquire().is_err());

        drop(permit);
        assert!(other_port.try_acquire().is_ok());
    }
}
