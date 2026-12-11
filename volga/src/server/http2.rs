use super::{
    Server,
    local_streams::{self, StreamExecutor},
};
use crate::app::{AppEnv, scope::Scope};
use crate::limits::{Http2Limits, Limit};
use hyper::rt::{Read, Write};
#[cfg(feature = "http1")]
use hyper_util::rt::TokioTimer;
use hyper_util::server::graceful::Watcher;
use std::sync::Arc;

// When HTTP/1 is also enabled the connection may be either protocol
// (TLS ALPN advertises both), so the auto-detecting builder is required;
// WebSockets additionally need it for upgrades
#[cfg(any(feature = "ws", feature = "http1"))]
use hyper_util::server::conn::auto::Builder;

#[cfg(not(any(feature = "ws", feature = "http1")))]
use hyper::server::conn::http2::Builder;

/// HTTP/2 impl
impl<I: Send + Read + Write + Unpin + 'static> Server<I> {
    #[inline]
    pub(super) async fn serve_core(self, scope: Scope, env: Arc<AppEnv>, watcher: Watcher) {
        let scoped_cancellation_token = scope.connection_token();
        let max_local_streams = env.http2_limits.local_streams();

        #[cfg(any(feature = "ws", feature = "http1"))]
        {
            let mut connection_builder = Builder::new(StreamExecutor::new(max_local_streams));

            #[cfg(feature = "http1")]
            {
                connection_builder
                    .http1()
                    .timer(TokioTimer::new())
                    .header_read_timeout(env.header_read_timeout);

                if let Limit::Limited(max_header_count) = env.max_header_count {
                    connection_builder.http1().max_headers(max_header_count);
                }
            }

            let http2_builder = &mut connection_builder.http2();
            #[cfg(feature = "ws")]
            http2_builder.enable_connect_protocol();

            if let Limit::Limited(max_header_size) = env.max_header_size {
                http2_builder.max_header_list_size(max_header_size as u32);
            }

            configure_http2(http2_builder, env.http2_limits);

            #[cfg(feature = "ws")]
            let connection = connection_builder.serve_connection_with_upgrades(self.io, scope);
            #[cfg(not(feature = "ws"))]
            let connection = connection_builder.serve_connection(self.io, scope);
            let connection = watcher.watch(connection);

            drop(env);

            local_streams::serve(
                connection,
                max_local_streams,
                super::TELLS_PROTOCOL,
                |result| {
                    if let Err(_err) = result {
                        #[cfg(feature = "tracing")]
                        super::log_connection_error(&*_err);
                        scoped_cancellation_token.cancel();
                    }
                },
            )
            .await;
        }
        #[cfg(not(any(feature = "ws", feature = "http1")))]
        {
            let mut connection_builder = Builder::new(StreamExecutor::new(max_local_streams));
            if let Limit::Limited(max_header_size) = env.max_header_size {
                connection_builder.max_header_list_size(max_header_size as u32);
            }

            configure_http2(&mut connection_builder, env.http2_limits);

            let connection = connection_builder.serve_connection(self.io, scope);
            let connection = watcher.watch(connection);

            drop(env);

            local_streams::serve(
                connection,
                max_local_streams,
                super::TELLS_PROTOCOL,
                |result| {
                    if let Err(_err) = result {
                        #[cfg(feature = "tracing")]
                        super::log_connection_error(&_err);
                        scoped_cancellation_token.cancel();
                    }
                },
            )
            .await;
        }
    }
}

#[inline]
#[cfg(any(feature = "ws", feature = "http1"))]
fn configure_http2<E>(
    builder: &mut hyper_util::server::conn::auto::Http2Builder<'_, E>,
    limits: Http2Limits,
) {
    match limits.max_concurrent_streams {
        Limit::Limited(limit) => builder.max_concurrent_streams(limit),
        Limit::Unlimited => builder.max_concurrent_streams(None),
        _ => builder,
    };

    match limits.max_frame_size {
        Limit::Limited(limit) => builder.max_frame_size(limit),
        Limit::Unlimited => builder.max_frame_size(None),
        _ => builder,
    };

    match limits.max_local_error_reset_streams {
        Limit::Limited(limit) => builder.max_local_error_reset_streams(limit),
        Limit::Unlimited => builder.max_local_error_reset_streams(None),
        _ => builder,
    };

    match limits.max_pending_reset_streams {
        Limit::Limited(limit) => builder.max_pending_accept_reset_streams(limit),
        Limit::Unlimited => builder.max_pending_accept_reset_streams(None),
        _ => builder,
    };
}

#[inline]
#[cfg(not(any(feature = "ws", feature = "http1")))]
fn configure_http2<E>(builder: &mut Builder<E>, limits: Http2Limits) {
    match limits.max_concurrent_streams {
        Limit::Limited(limit) => builder.max_concurrent_streams(limit),
        Limit::Unlimited => builder.max_concurrent_streams(None),
        _ => builder,
    };

    match limits.max_frame_size {
        Limit::Limited(limit) => builder.max_frame_size(limit),
        Limit::Unlimited => builder.max_frame_size(None),
        _ => builder,
    };

    match limits.max_local_error_reset_streams {
        Limit::Limited(limit) => builder.max_local_error_reset_streams(limit),
        Limit::Unlimited => builder.max_local_error_reset_streams(None),
        _ => builder,
    };

    match limits.max_pending_reset_streams {
        Limit::Limited(limit) => builder.max_pending_accept_reset_streams(limit),
        Limit::Unlimited => builder.max_pending_accept_reset_streams(None),
        _ => builder,
    };
}
