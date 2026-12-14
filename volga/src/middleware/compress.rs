//! Compression middleware
//!
//! Middleware that compresses HTTP response body

use std::{cmp::Ordering, collections::HashSet, str::FromStr};

#[cfg(feature = "compression-brotli")]
use async_compression::tokio::bufread::BrotliEncoder;

#[cfg(feature = "compression-gzip")]
use async_compression::tokio::bufread::{GzipEncoder, ZlibEncoder};

#[cfg(feature = "compression-zstd")]
use async_compression::tokio::bufread::ZstdEncoder;

use async_compression::Level;
use futures_util::TryStreamExt;
use http_body_util::StreamBody;
use hyper::body::Frame;
use hyper::header::{IF_RANGE, RANGE};
use hyper::http::response::Parts;
use tokio_util::io::{ReaderStream, StreamReader};

use crate::{
    App, HttpBody, HttpResponse, HttpResult,
    error::Error,
    headers::{
        ACCEPT_ENCODING, ACCEPT_RANGES, AcceptEncoding, CONTENT_ENCODING, CONTENT_LENGTH, Encoding,
        Header, HeaderValue, Quality, VARY,
    },
    http::StatusCode,
    middleware::{HttpContext, NextFn},
    routing::{Route, RouteGroup},
};

static SUPPORTED_ENCODINGS: &[Encoding] = &[
    Encoding::Identity,
    #[cfg(feature = "compression-brotli")]
    Encoding::Brotli,
    #[cfg(feature = "compression-gzip")]
    Encoding::Gzip,
    #[cfg(feature = "compression-gzip")]
    Encoding::Deflate,
    #[cfg(feature = "compression-zstd")]
    Encoding::Zstd,
];

macro_rules! impl_compressor {
    ($algo:ident, $encoder:ident, $level:expr) => {
        #[inline]
        fn $algo(body: HttpBody) -> HttpBody {
            let stream_reader = StreamReader::new(body.into_data_stream());
            let encoder = $encoder::with_quality(stream_reader, $level);
            let compressed_body = ReaderStream::new(encoder);
            HttpBody::boxed(StreamBody::new(
                compressed_body
                    .map_err(Error::server_error)
                    .map_ok(Frame::data),
            ))
        }
    };
}

#[cfg(feature = "compression-gzip")]
impl_compressor!(gzip, GzipEncoder, Level::Default);

#[cfg(feature = "compression-gzip")]
impl_compressor!(deflate, ZlibEncoder, Level::Default);

#[cfg(feature = "compression-brotli")]
impl_compressor!(brotli, BrotliEncoder, Level::Precise(4));

#[cfg(feature = "compression-zstd")]
impl_compressor!(zstd, ZstdEncoder, Level::Default);

impl App {
    /// Registers a middleware that compresses the responses of every route.
    ///
    /// The encoding is the one the client prefers in `Accept-Encoding` among those volga can
    /// produce (`brotli`, `gzip`, `deflate` or `zstd`, as the `compression-*` features enable them). A request without `Accept-Encoding` gets its response as it is; one
    /// whose `Accept-Encoding` names none of them is answered `406 Not Acceptable`, with the
    /// encodings there are.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ok};
    ///
    /// let mut app = App::new();
    /// app.use_compression();
    ///
    /// app.map_get("/report", || async { ok!("a long report...") });
    /// ```
    pub fn use_compression(&mut self) -> &mut Self {
        self.wrap(make_compression_fn)
    }
}

impl<'a> RouteGroup<'a> {
    /// Registers a middleware that compresses the responses of every route of this group.
    ///
    /// The encoding is the one the client prefers in `Accept-Encoding` among those volga can
    /// produce (`brotli`, `gzip`, `deflate` or `zstd`, as the `compression-*` features enable them). A request without `Accept-Encoding` gets its response as it is; one
    /// whose `Accept-Encoding` names none of them is answered `406 Not Acceptable`, with the
    /// encodings there are.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ok};
    ///
    /// let mut app = App::new();
    ///
    /// app.group("/reports", |api| {
    ///     api.with_compression();
    ///     api.map_get("/daily", || async { ok!("a long report...") });
    /// });
    /// ```
    pub fn with_compression(&mut self) -> &mut Self {
        self.attach(make_compression_fn)
    }
}

impl<'a> Route<'a> {
    /// Registers a middleware that compresses the responses of this route.
    ///
    /// The encoding is the one the client prefers in `Accept-Encoding` among those volga can
    /// produce (`brotli`, `gzip`, `deflate` or `zstd`, as the `compression-*` features enable them). A request without `Accept-Encoding` gets its response as it is; one
    /// whose `Accept-Encoding` names none of them is answered `406 Not Acceptable`, with the
    /// encodings there are.
    ///
    /// # Example
    /// ```no_run
    /// use volga::{App, ok};
    ///
    /// let mut app = App::new();
    ///
    /// app.map_get("/report", || async { ok!("a long report...") })
    ///     .with_compression();
    /// ```
    pub fn with_compression(self) -> Self {
        self.wrap(make_compression_fn)
    }
}

async fn make_compression_fn(mut ctx: HttpContext, next: NextFn) -> HttpResult {
    let negotiated = match ctx.extract::<Header<AcceptEncoding>>() {
        Ok(accept_encoding) => negotiate(&accept_encoding.into_inner()),
        Err(_) => Negotiated::AsIs,
    };

    // A range counts the bytes of the representation as it is stored, and the client asks
    // for one of the representation it holds. When this response is re-encoded those are not
    // the same, so the range is dropped and the whole representation is sent.
    if let Negotiated::Encode(encoding) = negotiated
        && encoding != Encoding::Identity
    {
        let headers = ctx.request_mut().headers_mut();
        headers.remove(RANGE);
        headers.remove(IF_RANGE);
    }

    let http_result = next(ctx).await;
    match negotiated {
        Negotiated::AsIs => http_result,
        Negotiated::Encode(encoding) => compress(encoding, http_result),
        // None of the encodings the client accepts is one the server can produce: a
        // refusal, answered by the error handler with the encodings there are
        Negotiated::NotAcceptable => Err(Error::from(StatusCode::NOT_ACCEPTABLE)
            .with_header((VARY, ACCEPT_ENCODING))
            .with_header((ACCEPT_ENCODING, Encoding::stringify(SUPPORTED_ENCODINGS)))),
    }
}

/// What a request's `Accept-Encoding` decides about its response
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Negotiated {
    /// Sent as it is: `Accept-Encoding` is empty or does not parse
    AsIs,

    /// Sent in this encoding
    Encode(Encoding),

    /// Refused with `406`: the client accepts no encoding the server can produce
    NotAcceptable,
}

fn negotiate(accept_encoding: &HeaderValue) -> Negotiated {
    if accept_encoding.is_empty() {
        return Negotiated::AsIs;
    }

    let mut encodings_with_weights = vec![];
    if let Ok(header_value) = accept_encoding.to_str() {
        for part in header_value.split(',') {
            if let Ok(quality) = Quality::<Encoding>::from_str(part.trim()) {
                encodings_with_weights.push(quality);
            }
        }
        encodings_with_weights
            .sort_by(|a, b| b.value.partial_cmp(&a.value).unwrap_or(Ordering::Equal));
    }

    if !encodings_with_weights.is_empty() && encodings_with_weights[0].item.is_any() {
        #[cfg(feature = "compression-brotli")]
        return Negotiated::Encode(Encoding::Brotli);

        #[cfg(all(feature = "compression-gzip", not(feature = "compression-brotli")))]
        return Negotiated::Encode(Encoding::Gzip);

        #[cfg(all(
            feature = "compression-zstd",
            not(feature = "compression-brotli"),
            not(feature = "compression-gzip")
        ))]
        return Negotiated::Encode(Encoding::Zstd);

        #[cfg(all(
            not(feature = "compression-brotli"),
            not(feature = "compression-gzip"),
            not(feature = "compression-zstd"),
            not(feature = "compression-full")
        ))]
        return Negotiated::AsIs;
    }

    let supported = SUPPORTED_ENCODINGS.iter().collect::<HashSet<_>>();

    encodings_with_weights
        .into_iter()
        .find(|encoding| supported.contains(&encoding.item))
        .map_or(Negotiated::NotAcceptable, |encoding| {
            Negotiated::Encode(encoding.item)
        })
}

fn compress(encoding: Encoding, http_result: HttpResult) -> HttpResult {
    // A `206` is a slice of the representation as it is stored, and its `Content-Range`
    // counts the bytes of that one: re-encoding it would send something no range names
    if let Ok(response) = &http_result
        && response.status() == StatusCode::PARTIAL_CONTENT
    {
        return http_result;
    }

    if let Ok(response) = http_result {
        let (mut parts, body) = response.into_parts();
        parts.headers.append(VARY, ACCEPT_ENCODING.into());

        // `identity` sends the bytes as they are, so their length and ranges still hold
        if encoding == Encoding::Identity {
            return Ok(HttpResponse::from_parts(parts, body));
        }

        parts.headers.remove(CONTENT_LENGTH);
        parts.headers.remove(ACCEPT_RANGES);

        let body = compress_body(&mut parts, encoding, body);

        Ok(HttpResponse::from_parts(parts, body))
    } else {
        http_result
    }
}

fn compress_body(parts: &mut Parts, encoding: Encoding, body: HttpBody) -> HttpBody {
    match encoding {
        #[cfg(feature = "compression-brotli")]
        Encoding::Brotli => {
            parts
                .headers
                .append(CONTENT_ENCODING, Encoding::Brotli.into());
            brotli(body)
        }
        #[cfg(feature = "compression-gzip")]
        Encoding::Gzip => {
            parts
                .headers
                .append(CONTENT_ENCODING, Encoding::Gzip.into());
            gzip(body)
        }
        #[cfg(feature = "compression-gzip")]
        Encoding::Deflate => {
            parts
                .headers
                .append(CONTENT_ENCODING, Encoding::Deflate.into());
            deflate(body)
        }
        #[cfg(feature = "compression-zstd")]
        Encoding::Zstd => {
            parts
                .headers
                .append(CONTENT_ENCODING, Encoding::Zstd.into());
            zstd(body)
        }
        _ => body,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HttpBody;
    use http_body_util::BodyExt;
    use serde_json::json;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    #[cfg(feature = "compression-brotli")]
    async fn in_compress_brotli() {
        use async_compression::tokio::write::BrotliDecoder;

        let body = HttpBody::json(json!({ "age": 33, "name": "John" }));
        let body = brotli(body.unwrap());

        let mut decoder = BrotliDecoder::new(Vec::new());
        decoder
            .write_all(&body.collect().await.unwrap().to_bytes())
            .await
            .unwrap();
        decoder.shutdown().await.unwrap();
        let body = decoder.into_inner();

        assert_eq!(body, b"{\"age\":33,\"name\":\"John\"}".to_vec());
    }

    #[tokio::test]
    #[cfg(feature = "compression-gzip")]
    async fn in_compress_gzip() {
        use async_compression::tokio::write::GzipDecoder;

        let body = HttpBody::json(json!({ "age": 33, "name": "John" }));
        let body = gzip(body.unwrap());

        let mut decoder = GzipDecoder::new(Vec::new());
        decoder
            .write_all(&body.collect().await.unwrap().to_bytes())
            .await
            .unwrap();
        decoder.shutdown().await.unwrap();
        let body = decoder.into_inner();

        assert_eq!(body, b"{\"age\":33,\"name\":\"John\"}".to_vec());
    }

    #[tokio::test]
    #[cfg(feature = "compression-gzip")]
    async fn in_compress_deflate() {
        use async_compression::tokio::write::ZlibDecoder;

        let body = HttpBody::json(json!({ "age": 33, "name": "John" }));
        let body = deflate(body.unwrap());

        let mut decoder = ZlibDecoder::new(Vec::new());
        decoder
            .write_all(&body.collect().await.unwrap().to_bytes())
            .await
            .unwrap();
        decoder.shutdown().await.unwrap();
        let body = decoder.into_inner();

        assert_eq!(body, b"{\"age\":33,\"name\":\"John\"}".to_vec());
    }

    #[tokio::test]
    #[cfg(feature = "compression-zstd")]
    async fn in_compress_zstd() {
        use async_compression::tokio::write::ZstdDecoder;

        let body = HttpBody::json(json!({ "age": 33, "name": "John" }));
        let body = zstd(body.unwrap());

        let mut decoder = ZstdDecoder::new(Vec::new());
        decoder
            .write_all(&body.collect().await.unwrap().to_bytes())
            .await
            .unwrap();
        decoder.shutdown().await.unwrap();
        let body = decoder.into_inner();

        assert_eq!(body, b"{\"age\":33,\"name\":\"John\"}".to_vec());
    }
}
