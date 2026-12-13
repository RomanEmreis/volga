//! WebSocket connection extractors and utils

use super::{WebSocket, WebSocketError};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::future::{Ready, ready};
use hyper_util::rt::TokioIo;
use sha1::{Digest, Sha1};
use std::future::Future;

use hyper::{
    http::{Method, Version},
    upgrade::OnUpgrade,
};

use crate::{
    HttpResult,
    error::{
        Error,
        handler::{ErrorArgsSlot, extract_error_args},
    },
    headers::{
        CONNECTION, HeaderValue, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_PROTOCOL,
        SEC_WEBSOCKET_VERSION, UPGRADE,
    },
    http::{
        RequestHead,
        endpoints::args::{FromPayload, Payload, Source},
    },
    ok, status,
};

use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::protocol::{Role, WebSocketConfig},
};

/// The extractor of a WebSocket handshake.
///
/// The `with_*` methods configure the connection; [`on`](Self::on) upgrades it.
pub struct WebSocketConnection {
    config: WebSocketConfig,
    /// Pre-extracted error handler args, produced before request parts are consumed.
    error_args: ErrorArgsSlot,
    on_upgrade: OnUpgrade,
    protocol: Option<HeaderValue>,
    sec_websocket_key: Option<HeaderValue>,
    sec_websocket_protocol: Option<HeaderValue>,
}

impl std::fmt::Debug for WebSocketConnection {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WebSocketConnection(..)")
    }
}

impl WebSocketConnection {
    /// Sets the read buffer capacity.
    ///
    /// Default: 128KiB
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ws::{WebSocket, WebSocketConnection}};
    ///
    /// let mut app = App::new();
    ///
    /// app.map_conn("/ws", |conn: WebSocketConnection| async move {
    ///     conn.with_read_buffer_size(64 * 1024)
    ///         .on(|ws: WebSocket| async move {
    ///             // handle the connection
    ///         })
    /// });
    /// ```
    pub fn with_read_buffer_size(mut self, size: usize) -> Self {
        self.config.read_buffer_size = size;
        self
    }

    /// Sets the target minimum size of the write buffer to reach before writing the data
    /// to the underlying stream.
    ///
    /// Default: 128 KiB.
    ///
    /// If set to `0` each message will be eagerly written to the underlying stream.
    /// It is often more optimal to allow them to buffer a little, hence the default value.
    ///
    /// Note: [`flush`](futures_util::SinkExt::flush) will always fully write the buffer regardless.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ws::{WebSocket, WebSocketConnection}};
    ///
    /// let mut app = App::new();
    ///
    /// app.map_conn("/ws", |conn: WebSocketConnection| async move {
    ///     conn.with_write_buffer_size(0)
    ///         .on(|ws: WebSocket| async move {
    ///             // handle the connection
    ///         })
    /// });
    /// ```
    pub fn with_write_buffer_size(mut self, size: usize) -> Self {
        self.config.write_buffer_size = size;
        self
    }

    /// Sets the max size of the write buffer in bytes. Setting this can provide backpressure
    /// in the case the write buffer is filling up due to write errors.
    ///
    /// Default: not set/unlimited
    ///
    /// Note: The write buffer only builds up past [`with_write_buffer_size`](Self::with_write_buffer_size)
    /// when writes to the underlying stream are failing. So the **write buffer cannot
    /// fill up if you are not observing write errors even if not flushing**.
    ///
    /// Note: Should always be at least [`with_write_buffer_size`](Self::with_write_buffer_size)
    /// + 1 message and probably a little more depending on error handling strategy.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ws::{WebSocket, WebSocketConnection}};
    ///
    /// let mut app = App::new();
    ///
    /// app.map_conn("/ws", |conn: WebSocketConnection| async move {
    ///     conn.with_max_write_buffer_size(1024 * 1024)
    ///         .on(|ws: WebSocket| async move {
    ///             // handle the connection
    ///         })
    /// });
    /// ```
    pub fn with_max_write_buffer_size(mut self, max: usize) -> Self {
        self.config.max_write_buffer_size = max;
        self
    }

    /// Sets the maximum message size
    ///
    /// Default: 64 MiB
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ws::{WebSocket, WebSocketConnection}};
    ///
    /// let mut app = App::new();
    ///
    /// app.map_conn("/ws", |conn: WebSocketConnection| async move {
    ///     conn.with_max_message_size(1024 * 1024)
    ///         .on(|ws: WebSocket| async move {
    ///             // handle the connection
    ///         })
    /// });
    /// ```
    pub fn with_max_message_size(mut self, max: usize) -> Self {
        self.config.max_message_size = Some(max);
        self
    }

    /// Sets the maximum frame size
    ///
    /// Default: 16 MiB
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ws::{WebSocket, WebSocketConnection}};
    ///
    /// let mut app = App::new();
    ///
    /// app.map_conn("/ws", |conn: WebSocketConnection| async move {
    ///     conn.with_max_frame_size(64 * 1024)
    ///         .on(|ws: WebSocket| async move {
    ///             // handle the connection
    ///         })
    /// });
    /// ```
    pub fn with_max_frame_size(mut self, max: usize) -> Self {
        self.config.max_frame_size = Some(max);
        self
    }

    /// Accepts unmasked frames from the peer.
    ///
    /// Default: rejected.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ws::{WebSocket, WebSocketConnection}};
    ///
    /// let mut app = App::new();
    ///
    /// app.map_conn("/ws", |conn: WebSocketConnection| async move {
    ///     conn.with_accept_unmasked_frames()
    ///         .on(|ws: WebSocket| async move {
    ///             // handle the connection
    ///         })
    /// });
    /// ```
    pub fn with_accept_unmasked_frames(mut self) -> Self {
        self.config.accept_unmasked_frames = true;
        self
    }

    /// Rejects unmasked frames from the peer.
    ///
    /// Default: rejected.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ws::{WebSocket, WebSocketConnection}};
    ///
    /// let mut app = App::new();
    ///
    /// app.map_conn("/ws", |conn: WebSocketConnection| async move {
    ///     conn.without_accept_unmasked_frames()
    ///         .on(|ws: WebSocket| async move {
    ///             // handle the connection
    ///         })
    /// });
    /// ```
    pub fn without_accept_unmasked_frames(mut self) -> Self {
        self.config.accept_unmasked_frames = false;
        self
    }

    /// Sets the subprotocols the server speaks.
    ///
    /// The first of them, in this order, that the client offers in `Sec-WebSocket-Protocol`
    /// is the one the connection takes.
    ///
    /// Default: empty list
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ws::{WebSocket, WebSocketConnection}};
    ///
    /// let mut app = App::new();
    ///
    /// app.map_conn("/ws", |conn: WebSocketConnection| async move {
    ///     conn.with_protocols(["graphql-transport-ws"])
    ///         .on(|ws: WebSocket| async move {
    ///             // handle the connection
    ///         })
    /// });
    /// ```
    pub fn with_protocols<const N: usize>(mut self, known: [&'static str; N]) -> Self {
        if let Some(sec_websocket_protocol) = self
            .sec_websocket_protocol
            .as_ref()
            .and_then(|p| p.to_str().ok())
        {
            self.protocol =
                select_protocol(sec_websocket_protocol, &known).map(HeaderValue::from_static);
        }
        self
    }

    /// Upgrades the connection and calls `func` with the [`WebSocket`] once the handshake
    /// completes.
    pub fn on<F, Fut>(self, func: F) -> HttpResult
    where
        F: FnOnce(WebSocket) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let WebSocketConnection {
            config,
            error_args,
            protocol,
            on_upgrade,
            sec_websocket_key,
            sec_websocket_protocol: _,
        } = self;

        let response_protocol = protocol.clone();

        tokio::spawn(async move {
            let upgraded = match on_upgrade.await {
                Ok(upgraded) => TokioIo::new(upgraded),
                Err(err) => {
                    _ = error_args.call(Error::server_error(err)).await;
                    return;
                }
            };

            let stream =
                WebSocketStream::from_raw_socket(upgraded, Role::Server, Some(config)).await;

            let socket = WebSocket::new(stream, protocol);
            func(socket).await;
        });

        let http_response = if let Some(sec_websocket_key) = &sec_websocket_key {
            let accept_key = Self::generate_websocket_accept_key(sec_websocket_key.as_bytes());
            status!(101; [
                (UPGRADE, super::WEBSOCKET),
                (CONNECTION, super::UPGRADE),
                (SEC_WEBSOCKET_ACCEPT, accept_key)
            ])
        } else {
            ok!()
        };

        match (http_response, response_protocol) {
            (Ok(response), None) => Ok(response),
            (Err(err), _) => Err(err),
            (Ok(mut response), Some(protocol)) => {
                response
                    .headers_mut()
                    .insert(SEC_WEBSOCKET_PROTOCOL, protocol);
                Ok(response)
            }
        }
    }

    #[inline]
    fn generate_websocket_accept_key(key: &[u8]) -> String {
        let mut hasher = Sha1::new();
        hasher.update(key);
        hasher.update(super::WEBSOCKET_GUID.as_bytes());
        STANDARD.encode(hasher.finalize())
    }
}

/// Returns the first of `known`, in the server's order, that the client offers in
/// `offered`, a comma-separated `Sec-WebSocket-Protocol` value.
///
/// Each known protocol is compared with a fresh iterator over `offered`: one shared
/// iterator would be consumed by the first comparisons and miss values for the next ones.
#[inline]
fn select_protocol(offered: &str, known: &[&'static str]) -> Option<&'static str> {
    known
        .iter()
        .copied()
        .find(|&proto| offered.split(',').any(|value| value.trim() == proto))
}

#[inline]
fn header_contains_token(value: &HeaderValue, token: &str) -> bool {
    let bytes = value.as_bytes();
    let token = token.as_bytes();

    let mut start = 0;

    while start < bytes.len() {
        let mut end = start;
        while end < bytes.len() && bytes[end] != b',' {
            end += 1;
        }

        let mut slice = &bytes[start..end];
        while slice.first().is_some_and(|b| b.is_ascii_whitespace()) {
            slice = &slice[1..];
        }
        while slice.last().is_some_and(|b| b.is_ascii_whitespace()) {
            slice = &slice[..slice.len() - 1];
        }

        if slice.len() == token.len()
            && slice
                .iter()
                .zip(token.iter())
                .all(|(a, b)| a.eq_ignore_ascii_case(b))
        {
            return true;
        }

        start = end + 1;
    }

    false
}

impl WebSocketConnection {
    /// Checks the handshake in the head of the request and takes what the upgrade needs
    fn from_head(head: RequestHead<'_>) -> Result<Self, Error> {
        let parts = head.parts();
        let sec_websocket_key = if parts.version <= Version::HTTP_11 {
            if parts.method != Method::GET {
                return Err(WebSocketError::invalid_method());
            }

            if !matches!(parts.headers.get(&UPGRADE), Some(upgrade) if header_contains_token(upgrade, super::WEBSOCKET))
            {
                return Err(WebSocketError::invalid_upgrade_header());
            }

            if !matches!(parts.headers.get(&CONNECTION), Some(conn) if header_contains_token(conn, super::UPGRADE))
            {
                return Err(WebSocketError::invalid_connection_header());
            }

            if !matches!(parts.headers.get(&SEC_WEBSOCKET_VERSION), Some(version) if version == super::VERSION)
            {
                return Err(WebSocketError::invalid_version_header());
            }

            let key = parts
                .headers
                .get(&SEC_WEBSOCKET_KEY)
                .ok_or(WebSocketError::websocket_key_missing())?
                .clone();
            Some(key)
        } else {
            if parts.method != Method::CONNECT {
                return Err(WebSocketError::invalid_method());
            }

            let protocol = parts
                .extensions
                .get::<hyper::ext::Protocol>()
                .ok_or(WebSocketError::invalid_connect_protocol())?;

            if !protocol.as_str().eq_ignore_ascii_case(super::WEBSOCKET) {
                return Err(WebSocketError::invalid_connect_protocol());
            }

            None
        };

        let on_upgrade = parts
            .extensions
            .get::<OnUpgrade>()
            .ok_or(WebSocketError::not_upgradable_connection())?
            .clone();

        let error_handler = head
            .scope()
            .map(|s| &s.error_handler)
            .ok_or(Error::server_error(
                "Server error: error handler is missing",
            ))?;

        let error_args = extract_error_args(error_handler, &head);

        let sec_websocket_protocol = parts.headers.get(&SEC_WEBSOCKET_PROTOCOL).cloned();

        Ok(Self {
            config: Default::default(),
            error_args,
            protocol: None,
            on_upgrade,
            sec_websocket_key,
            sec_websocket_protocol,
        })
    }
}

impl FromPayload for WebSocketConnection {
    type Future = Ready<Result<Self, Error>>;

    const SOURCE: Source = Source::Parts;

    #[inline]
    fn from_payload(payload: Payload<'_>) -> Self::Future {
        let Payload::Parts(head) = payload else {
            unreachable!()
        };
        ready(Self::from_head(head))
    }
}

#[cfg(test)]
mod tests {
    use super::WebSocketConnection;
    use crate::error::ErrorFunc;
    use crate::error::handler::PipelineErrorHandler;
    use crate::headers::SEC_WEBSOCKET_PROTOCOL;
    use crate::http::RequestHead;
    use crate::http::{
        endpoints::args::{FromPayload, Payload},
        request_scope::HttpRequestScope,
    };
    use hyper::http::HeaderValue;
    use hyper::{Request, Version};

    #[tokio::test]
    async fn it_creates_ws_connection_from_payload() {
        let mut req = Request::get("/ws")
            .version(Version::HTTP_11)
            .header("upgrade", "websocket")
            .header("connection", "Upgrade")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "123abc")
            .body(())
            .unwrap();

        let error_handler = PipelineErrorHandler::from(ErrorFunc::new(|_| async move {}));

        let u = hyper::upgrade::on(&mut req);
        req.extensions_mut().insert(u);
        let scope = HttpRequestScope {
            error_handler: error_handler.clone(),
            ..HttpRequestScope::default()
        };

        let (parts, _) = req.into_parts();

        let conn = WebSocketConnection::from_payload(Payload::Parts(RequestHead::with_scope(
            &parts, &scope,
        )))
        .await
        .unwrap();

        assert_eq!(conn.protocol, None);
        assert_eq!(
            conn.sec_websocket_key,
            parts.headers.get("Sec-WebSocket-Key").cloned()
        );
    }

    #[tokio::test]
    async fn it_tries_to_create_not_upgradable_ws_connection_from_payload() {
        let req = Request::get("/ws")
            .version(Version::HTTP_11)
            .header("upgrade", "websocket")
            .header("connection", "Upgrade")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "123abc")
            .body(())
            .unwrap();

        let error_handler = PipelineErrorHandler::from(ErrorFunc::new(|_| async move {}));
        let scope = HttpRequestScope {
            error_handler: error_handler.clone(),
            ..HttpRequestScope::default()
        };

        let (parts, _) = req.into_parts();

        let conn = WebSocketConnection::from_payload(Payload::Parts(RequestHead::with_scope(
            &parts, &scope,
        )))
        .await;

        assert!(conn.is_err());
    }

    #[tokio::test]
    async fn it_tries_to_create_ws_connection_with_missing_err_handler_from_payload() {
        let mut req = Request::get("/ws")
            .version(Version::HTTP_11)
            .header("upgrade", "websocket")
            .header("connection", "Upgrade")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "123abc")
            .body(())
            .unwrap();

        let u = hyper::upgrade::on(&mut req);
        req.extensions_mut().insert(u);

        let (parts, _) = req.into_parts();

        let conn =
            WebSocketConnection::from_payload(Payload::Parts(RequestHead::from_parts(&parts)))
                .await;

        assert!(conn.is_err());
    }

    #[tokio::test]
    async fn it_tries_to_create_ws_connection_without_upgrade_header_from_payload() {
        let mut req = Request::get("/ws")
            .version(Version::HTTP_11)
            .header("connection", "Upgrade")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "123abc")
            .body(())
            .unwrap();

        let error_handler = PipelineErrorHandler::from(ErrorFunc::new(|_| async move {}));

        let u = hyper::upgrade::on(&mut req);
        req.extensions_mut().insert(u);
        let scope = HttpRequestScope {
            error_handler: error_handler.clone(),
            ..HttpRequestScope::default()
        };

        let (parts, _) = req.into_parts();

        let conn = WebSocketConnection::from_payload(Payload::Parts(RequestHead::with_scope(
            &parts, &scope,
        )))
        .await;

        assert!(conn.is_err());
    }

    #[tokio::test]
    async fn it_tries_to_create_ws_connection_without_connection_header_from_payload() {
        let mut req = Request::get("/ws")
            .version(Version::HTTP_11)
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-key", "123abc")
            .body(())
            .unwrap();

        let error_handler = PipelineErrorHandler::from(ErrorFunc::new(|_| async move {}));

        let u = hyper::upgrade::on(&mut req);
        req.extensions_mut().insert(u);
        let scope = HttpRequestScope {
            error_handler: error_handler.clone(),
            ..HttpRequestScope::default()
        };

        let (parts, _) = req.into_parts();

        let conn = WebSocketConnection::from_payload(Payload::Parts(RequestHead::with_scope(
            &parts, &scope,
        )))
        .await;

        assert!(conn.is_err());
    }

    #[tokio::test]
    async fn it_tries_to_create_ws_connection_without_sec_websocket_version_header_from_payload() {
        let mut req = Request::get("/ws")
            .version(Version::HTTP_11)
            .header("upgrade", "websocket")
            .header("connection", "Upgrade")
            .header("sec-websocket-key", "123abc")
            .body(())
            .unwrap();

        let error_handler = PipelineErrorHandler::from(ErrorFunc::new(|_| async move {}));

        let u = hyper::upgrade::on(&mut req);
        req.extensions_mut().insert(u);
        let scope = HttpRequestScope {
            error_handler: error_handler.clone(),
            ..HttpRequestScope::default()
        };

        let (parts, _) = req.into_parts();

        let conn = WebSocketConnection::from_payload(Payload::Parts(RequestHead::with_scope(
            &parts, &scope,
        )))
        .await;

        assert!(conn.is_err());
    }

    #[tokio::test]
    async fn it_tries_to_create_ws_connection_without_sec_websocket_key_header_from_payload() {
        let mut req = Request::get("/ws")
            .version(Version::HTTP_11)
            .header("upgrade", "websocket")
            .header("connection", "Upgrade")
            .header("sec-websocket-version", "13")
            .body(())
            .unwrap();

        let error_handler = PipelineErrorHandler::from(ErrorFunc::new(|_| async move {}));

        let u = hyper::upgrade::on(&mut req);
        req.extensions_mut().insert(u);
        let scope = HttpRequestScope {
            error_handler: error_handler.clone(),
            ..HttpRequestScope::default()
        };

        let (parts, _) = req.into_parts();

        let conn = WebSocketConnection::from_payload(Payload::Parts(RequestHead::with_scope(
            &parts, &scope,
        )))
        .await;

        assert!(conn.is_err());
    }

    #[tokio::test]
    async fn it_creates_wt_connection_from_payload() {
        let mut req = Request::connect("/ws")
            .version(Version::HTTP_2)
            .header(SEC_WEBSOCKET_PROTOCOL, "foo-ws")
            .body(())
            .unwrap();

        let error_handler = PipelineErrorHandler::from(ErrorFunc::new(|_| async move {}));

        let u = hyper::upgrade::on(&mut req);
        req.extensions_mut().insert(u);
        req.extensions_mut()
            .insert(hyper::ext::Protocol::from_static("websocket"));
        let scope = HttpRequestScope {
            error_handler: error_handler.clone(),
            ..HttpRequestScope::default()
        };

        let (parts, _) = req.into_parts();

        let conn = WebSocketConnection::from_head(RequestHead::with_scope(&parts, &scope)).unwrap();

        let conn = conn
            .with_max_frame_size(1024)
            .with_accept_unmasked_frames()
            .with_protocols(["foo-ws"])
            .with_max_message_size(1024)
            .with_read_buffer_size(1024)
            .with_max_write_buffer_size(1024)
            .with_write_buffer_size(1024)
            .with_max_frame_size(1024);

        assert_eq!(conn.protocol, Some(HeaderValue::from_static("foo-ws")));
        assert_eq!(conn.sec_websocket_key, None);
        assert!(conn.config.accept_unmasked_frames);
        assert_eq!(conn.config.max_message_size, Some(1024usize));
        assert_eq!(conn.config.max_write_buffer_size, 1024);
        assert_eq!(conn.config.read_buffer_size, 1024);
        assert_eq!(conn.config.write_buffer_size, 1024);
        assert_eq!(conn.config.max_frame_size, Some(1024usize));
    }

    fn conn_offering(protocols: Option<&str>) -> WebSocketConnection {
        let mut builder = Request::connect("/ws").version(Version::HTTP_2);
        if let Some(protocols) = protocols {
            builder = builder.header(SEC_WEBSOCKET_PROTOCOL, protocols);
        }
        let mut req = builder.body(()).unwrap();

        let u = hyper::upgrade::on(&mut req);
        req.extensions_mut().insert(u);
        req.extensions_mut()
            .insert(hyper::ext::Protocol::from_static("websocket"));
        let scope = HttpRequestScope {
            error_handler: PipelineErrorHandler::from(ErrorFunc::new(|_| async move {})),
            ..HttpRequestScope::default()
        };

        let (parts, _) = req.into_parts();

        WebSocketConnection::from_head(RequestHead::with_scope(&parts, &scope)).unwrap()
    }

    #[test]
    fn it_selects_a_later_known_protocol_the_client_offers() {
        let conn = conn_offering(Some("b")).with_protocols(["a", "b"]);

        assert_eq!(conn.protocol, Some(HeaderValue::from_static("b")));
    }

    #[test]
    fn it_selects_the_first_known_protocol_in_the_server_order() {
        let conn = conn_offering(Some("b, a")).with_protocols(["a", "b"]);

        assert_eq!(conn.protocol, Some(HeaderValue::from_static("a")));
    }

    #[test]
    fn it_selects_no_protocol_without_overlap() {
        let conn = conn_offering(Some("c, d")).with_protocols(["a", "b"]);

        assert_eq!(conn.protocol, None);
    }

    #[test]
    fn it_selects_no_protocol_when_the_client_offers_none() {
        let conn = conn_offering(None).with_protocols(["a", "b"]);

        assert_eq!(conn.protocol, None);
    }

    #[test]
    fn it_ignores_whitespace_around_offered_protocols() {
        let conn = conn_offering(Some("  c ,\tb  ,a")).with_protocols(["b", "a"]);

        assert_eq!(conn.protocol, Some(HeaderValue::from_static("b")));
    }

    #[test]
    fn it_generates_websocket_accept_key() {
        let key = WebSocketConnection::generate_websocket_accept_key(b"123");

        assert_eq!(key, "V5hz1RKy1V4JclILDswC1e3Fek0=");
    }
}
