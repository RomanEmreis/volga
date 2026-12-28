//! HTTP Body utilities

use crate::{
    ByteStream,
    error::{BoxError, Error},
};
use bytes::Bytes;
use futures_util::{TryStream, TryStreamExt};
use hyper::body::Frame;
use pin_project_lite::pin_project;
use serde::Serialize;
use tokio::{fs::File, io::AsyncRead};
use tokio_util::io::ReaderStream;

use http_body_util::{BodyDataStream, BodyExt, Empty, Full, StreamBody};

use std::{
    borrow::Cow,
    pin::Pin,
    task::{Context, Poll},
};

pub use hyper::body::{Body, Incoming, SizeHint};

/// A boxed body
pub type BoxBody = http_body_util::combinators::BoxBody<Bytes, Error>;

/// A boxed body that is !Sync
pub type UnsyncBoxBody = http_body_util::combinators::UnsyncBoxBody<Bytes, Error>;

/// Represents a [`ByteStream`] of [`HttpBody`]
pub type HttpBodyStream = ByteStream<BodyDataStream<HttpBody>>;

/// How much of a file is read at once.
///
/// Each read of a file is a trip to the blocking pool, so a small chunk spends more on the
/// trips than on the bytes. A large one costs memory: hyper queues up to 16 chunks of a
/// response its client is slow to read.
const FILE_CHUNK_SIZE: usize = 16 * 1024;

mod into_body;
mod limited;

use limited::Limited;

pin_project! {
    /// Represents a response/request body
    pub struct HttpBody {
        #[pin]
        inner: InnerBody
    }
}

pin_project! {
    #[project = InnerBodyProj]
    pub(crate) enum InnerBody {
        Empty {
            #[pin]
            inner: Empty<Bytes>
        },
        Full {
            #[pin]
            inner: Full<Bytes>
        },
        Incoming {
            #[pin]
            inner: Incoming
        },
        Limited {
            #[pin]
            inner: Limited<Incoming>
        },
        Boxed {
            #[pin]
            inner: UnsyncBoxBody
        },
        BoxedLimited {
            #[pin]
            inner: Limited<UnsyncBoxBody>
        },
        FullLimited {
            #[pin]
            inner: Limited<Full<Bytes>>
        },
    }
}

impl Body for HttpBody {
    type Data = Bytes;
    type Error = Error;

    #[inline]
    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.project().inner.project() {
            InnerBodyProj::Empty { inner } => inner.poll_frame(cx).map_err(Error::client_error),
            InnerBodyProj::Full { inner } => inner.poll_frame(cx).map_err(Error::client_error),
            InnerBodyProj::Incoming { inner } => inner.poll_frame(cx).map_err(Error::client_error),
            InnerBodyProj::Limited { inner } => inner.poll_frame(cx),
            InnerBodyProj::BoxedLimited { inner } => inner.poll_frame(cx),
            InnerBodyProj::Boxed { inner } => inner.poll_frame(cx),
            InnerBodyProj::FullLimited { inner } => inner.poll_frame(cx),
        }
    }

    #[inline]
    fn is_end_stream(&self) -> bool {
        match &self.inner {
            InnerBody::Empty { inner } => inner.is_end_stream(),
            InnerBody::Full { inner } => inner.is_end_stream(),
            InnerBody::Incoming { inner } => inner.is_end_stream(),
            InnerBody::Limited { inner } => inner.is_end_stream(),
            InnerBody::BoxedLimited { inner } => inner.is_end_stream(),
            InnerBody::Boxed { inner } => inner.is_end_stream(),
            InnerBody::FullLimited { inner } => inner.is_end_stream(),
        }
    }

    #[inline]
    fn size_hint(&self) -> SizeHint {
        match &self.inner {
            InnerBody::Empty { inner } => inner.size_hint(),
            InnerBody::Full { inner } => inner.size_hint(),
            InnerBody::Incoming { inner } => inner.size_hint(),
            InnerBody::Limited { inner } => inner.size_hint(),
            InnerBody::BoxedLimited { inner } => inner.size_hint(),
            InnerBody::Boxed { inner } => inner.size_hint(),
            InnerBody::FullLimited { inner } => inner.size_hint(),
        }
    }
}

impl HttpBody {
    /// Creates a new [`HttpBody`]
    #[inline]
    pub fn new(inner: UnsyncBoxBody) -> Self {
        Self {
            inner: InnerBody::Boxed { inner },
        }
    }

    /// Create a new [`HttpBody`] from the incoming request stream
    #[inline]
    pub(crate) fn incoming(inner: Incoming) -> Self {
        Self {
            inner: InnerBody::Incoming { inner },
        }
    }

    /// Create a new limited [`HttpBody`] from the incoming request stream
    #[inline]
    pub(crate) fn limited(inner: HttpBody, limit: usize) -> Self {
        match inner.inner {
            InnerBody::Incoming { inner } => Self {
                inner: InnerBody::Limited {
                    inner: Limited::new(inner, limit),
                },
            },
            InnerBody::Empty { inner } => Self {
                inner: InnerBody::Empty { inner },
            },
            InnerBody::Full { inner } => Self {
                inner: InnerBody::FullLimited {
                    inner: Limited::new(inner, limit),
                },
            },
            InnerBody::Limited { inner } => Self {
                inner: InnerBody::Limited { inner },
            },
            InnerBody::BoxedLimited { inner } => Self {
                inner: InnerBody::BoxedLimited { inner },
            },
            InnerBody::Boxed { inner } => Self {
                inner: InnerBody::BoxedLimited {
                    inner: Limited::new(inner, limit),
                },
            },
            InnerBody::FullLimited { inner } => Self {
                inner: InnerBody::FullLimited { inner },
            },
        }
    }

    /// Wraps the `inner` into [`HttpBody`] as boxed trait object
    #[allow(dead_code)]
    pub(crate) fn boxed<B>(inner: B) -> Self
    where
        B: Body<Data = Bytes, Error = Error> + Send + 'static,
    {
        let inner = inner.boxed_unsync();
        Self {
            inner: InnerBody::Boxed { inner },
        }
    }

    /// Consumes the [`HttpBody`] and returns the body as a boxed trait object
    #[inline]
    pub fn into_boxed(self) -> UnsyncBoxBody {
        match self.inner {
            InnerBody::Boxed { inner } => inner,
            InnerBody::Empty { inner } => inner.map_err(Error::client_error).boxed_unsync(),
            InnerBody::Full { inner } => inner.map_err(Error::client_error).boxed_unsync(),
            InnerBody::FullLimited { inner } => inner.boxed_unsync(),
            InnerBody::BoxedLimited { inner } => inner.boxed_unsync(),
            InnerBody::Limited { inner } => inner.boxed_unsync(),
            InnerBody::Incoming { inner } => inner.map_err(Error::client_error).boxed_unsync(),
        }
    }

    /// Converts this body into a boxed representation.
    #[inline]
    pub fn into_boxed_http_body(self) -> Self {
        match self.inner {
            InnerBody::Boxed { .. } => self,
            _ => Self::new(self.into_boxed()),
        }
    }

    /// Consumes this [`HttpBody`] into [`BodyDataStream`]
    #[inline]
    pub fn into_data_stream(self) -> BodyDataStream<HttpBody> {
        BodyExt::into_data_stream(self)
    }

    /// Consumes the [`HttpBody`] and returns the body as a boxed trait object that is !Sync.
    #[inline]
    pub fn into_boxed_unsync(self) -> UnsyncBoxBody {
        self.boxed_unsync()
    }

    /// Creates a new [`HttpBody`] from any string object.
    /// There is no allocating or copying.
    #[inline]
    pub fn text<S>(s: S) -> Self
    where
        S: Into<Cow<'static, str>>,
    {
        match s.into() {
            Cow::Borrowed(st) => Self::from_static_text(st),
            Cow::Owned(owned) => Self::full(owned),
        }
    }

    /// Creates a new [`HttpBody`] from a static slice of bytes.
    /// There is no allocating or copying.
    #[inline(always)]
    pub fn from_static(s: &'static [u8]) -> Self {
        Self::full(Bytes::from_static(s))
    }

    /// Creates a new [`HttpBody`] from a static str.
    /// There is no allocating or copying.
    #[inline(always)]
    pub fn from_static_text(s: &'static str) -> Self {
        Self::from_static(s.as_bytes())
    }

    /// Creates a new [`HttpBody`] from `&str` object
    /// by copying it without `String` or `Box<str>` allocation.
    #[inline(always)]
    pub fn text_ref(s: &str) -> Self {
        Self::from_slice(s.as_bytes())
    }

    /// Creates a new [`HttpBody`] from a slice of bytes
    /// by copying it without `Vec<u8>` or `Box<[u8]>` allocation.
    #[inline(always)]
    pub fn from_slice(s: &[u8]) -> Self {
        Self::full(Bytes::copy_from_slice(s))
    }

    /// Creates a new [`HttpBody`] from JSON object
    #[inline]
    pub fn json<T: Serialize>(content: T) -> Result<HttpBody, Error> {
        let content = serde_json::to_vec(&content)?;
        Ok(Self {
            inner: InnerBody::Full {
                inner: Full::from(content),
            },
        })
    }

    /// Creates a new [`HttpBody`] from a Form Data object
    #[inline]
    pub fn form<T: Serialize>(content: T) -> Result<HttpBody, Error> {
        let content = serde_urlencoded::to_string(&content)?;
        Ok(Self {
            inner: InnerBody::Full {
                inner: Full::from(content),
            },
        })
    }

    /// Creates a new [`HttpBody`] from an object that is convertable to a byte array
    #[inline]
    pub fn full<T: Into<Bytes>>(chunk: T) -> HttpBody {
        Self {
            inner: InnerBody::Full {
                inner: Full::new(chunk.into()),
            },
        }
    }

    /// Creates an empty [`HttpBody`]
    #[inline]
    pub fn empty() -> HttpBody {
        Self {
            inner: InnerBody::Empty {
                inner: Empty::<Bytes>::new(),
            },
        }
    }

    /// Creates a new [`HttpBody`] from [`File`] stream
    #[inline]
    pub fn file(content: File) -> HttpBody {
        Self::stream(ReaderStream::with_capacity(content, FILE_CHUNK_SIZE))
    }

    /// Reads `reader` to its end, as `HttpBody::file` does, but with a chunk no larger than
    /// `len`, so that a small file is not given a whole one.
    ///
    /// `len` sizes the chunks and does not limit what is read: a part of a file is passed as
    /// a `Take` of it.
    #[inline]
    pub(crate) fn file_reader<R: AsyncRead>(reader: R, len: u64) -> ReaderStream<R> {
        let capacity =
            usize::try_from(len).map_or(FILE_CHUNK_SIZE, |len| len.clamp(1, FILE_CHUNK_SIZE));
        ReaderStream::with_capacity(reader, capacity)
    }

    /// Creates a new [`HttpBody`] from a `Stream<Item = Bytes>`.
    #[inline]
    pub fn stream_bytes<S>(stream: S) -> HttpBody
    where
        S: futures_util::Stream<Item = Bytes> + Send + 'static,
    {
        use futures_util::StreamExt;

        Self::stream(stream.map(Ok::<_, Error>))
    }

    /// Creates a new [`HttpBody`] from stream
    #[inline]
    pub fn stream<S>(stream: S) -> HttpBody
    where
        S: TryStream + Send + 'static,
        S::Ok: Into<Bytes>,
        S::Error: Into<BoxError>,
    {
        let stream_body = StreamBody::new(
            stream
                .map_err(Error::client_error)
                .map_ok(|msg| Frame::data(msg.into())),
        );
        Self {
            inner: InnerBody::Boxed {
                inner: stream_body.boxed_unsync(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FILE_CHUNK_SIZE;
    use crate::HttpBody;
    use http_body_util::BodyExt;
    use hyper::body::Body;
    use serde::{Serialize, Serializer};
    use std::borrow::Cow;

    struct FailStruct;

    impl Serialize for FailStruct {
        fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            Err(serde::ser::Error::custom("oops..."))
        }
    }

    #[tokio::test]
    async fn it_returns_err_if_body_limit_exceeded() {
        let body = HttpBody::full("Hello, World!").into_boxed_http_body();
        let body = HttpBody::limited(body, 5);

        let collected = body.collect().await;

        assert!(collected.is_err());
    }

    #[tokio::test]
    async fn it_returns_ok_if_body_within_limit() {
        let body = HttpBody::full("Hello, World!");
        let body = HttpBody::limited(body, 100);

        let collected = body.collect().await;

        assert!(collected.is_ok());
    }

    #[tokio::test]
    async fn it_returns_error_body_if_unable_to_serialize_json() {
        let content = FailStruct;
        let body = HttpBody::json(content);

        assert!(body.is_err());
    }

    #[tokio::test]
    async fn it_returns_error_body_if_unable_to_serialize_form() {
        let content = FailStruct;
        let body = HttpBody::form(content);

        assert!(body.is_err());
    }

    #[tokio::test]
    async fn it_returns_empty_body() {
        let body = HttpBody::empty();

        let collected = body.collect().await;
        assert!(collected.is_ok());

        let size = collected.unwrap().size_hint();
        assert_eq!(size.lower(), 0);
        assert_eq!(size.upper(), None)
    }

    #[tokio::test]
    async fn it_works_with_static_str() {
        let body = HttpBody::from_static_text("Hello, World!");

        let collected = body.collect().await;

        assert_eq!(
            String::from_utf8(collected.unwrap().to_bytes().into()).unwrap(),
            "Hello, World!"
        );
    }

    #[tokio::test]
    async fn it_works_with_static_bytes() {
        let body = HttpBody::from_static(b"Hello, World!");

        let collected = body.collect().await;

        assert_eq!(
            String::from_utf8(collected.unwrap().to_bytes().into()).unwrap(),
            "Hello, World!"
        );
    }

    #[tokio::test]
    async fn it_works_with_string() {
        let body = HttpBody::text(String::from("Hello, World!"));

        let collected = body.collect().await;

        assert_eq!(
            String::from_utf8(collected.unwrap().to_bytes().into()).unwrap(),
            "Hello, World!"
        );
    }

    #[tokio::test]
    async fn it_works_with_static_str_to_text() {
        let body = HttpBody::text("Hello, World!");

        let collected = body.collect().await;

        assert_eq!(
            String::from_utf8(collected.unwrap().to_bytes().into()).unwrap(),
            "Hello, World!"
        );
    }

    #[tokio::test]
    async fn it_works_with_cow() {
        let body = HttpBody::text(Cow::<'static, str>::Borrowed("Hello, World!"));

        let collected = body.collect().await;

        assert_eq!(
            String::from_utf8(collected.unwrap().to_bytes().into()).unwrap(),
            "Hello, World!"
        );
    }

    #[tokio::test]
    async fn it_works_with_str() {
        let string = String::from("Hello, World!");
        let body = HttpBody::text_ref(string.as_str());

        let collected = body.collect().await;

        assert_eq!(
            String::from_utf8(collected.unwrap().to_bytes().into()).unwrap(),
            "Hello, World!"
        );
    }

    #[tokio::test]
    async fn it_works_with_slice() {
        let string = String::from("Hello, World!");
        let body = HttpBody::from_slice(string.as_bytes());

        let collected = body.collect().await;

        assert_eq!(
            String::from_utf8(collected.unwrap().to_bytes().into()).unwrap(),
            "Hello, World!"
        );
    }

    /// The sizes of the chunks `body` is read in
    async fn chunk_sizes(mut body: HttpBody) -> Vec<usize> {
        let mut sizes = Vec::new();
        while let Some(frame) = body.frame().await {
            sizes.push(frame.unwrap().into_data().unwrap().len());
        }
        sizes
    }

    async fn file_of(len: usize) -> (tempfile::NamedTempFile, tokio::fs::File) {
        let temp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(temp.path(), vec![b'a'; len]).unwrap();
        let file = tokio::fs::File::open(temp.path()).await.unwrap();
        (temp, file)
    }

    #[tokio::test]
    async fn it_reads_file_in_large_chunks() {
        let (_temp, file) = file_of(FILE_CHUNK_SIZE * 2 + 7).await;

        let sizes = chunk_sizes(HttpBody::file(file)).await;

        assert_eq!(sizes, [FILE_CHUNK_SIZE, FILE_CHUNK_SIZE, 7]);
    }

    #[tokio::test]
    async fn it_reads_file_of_known_length_to_its_end() {
        for len in [0, 1, FILE_CHUNK_SIZE, FILE_CHUNK_SIZE + 1] {
            let (_temp, file) = file_of(len).await;

            let body = HttpBody::stream(HttpBody::file_reader(file, len as u64));
            let sizes = chunk_sizes(body).await;

            assert_eq!(sizes.iter().sum::<usize>(), len);
            assert!(sizes.iter().all(|size| *size <= FILE_CHUNK_SIZE));
        }
    }

    #[tokio::test]
    async fn it_sizes_the_chunk_by_a_small_length() {
        // The reader holds more than `len`, so the first read shows how large the chunk is
        let content = vec![b'a'; FILE_CHUNK_SIZE * 2];

        for (len, chunk) in [(0, 1), (100, 100), (u64::MAX, FILE_CHUNK_SIZE)] {
            let body = HttpBody::stream(HttpBody::file_reader(
                std::io::Cursor::new(content.clone()),
                len,
            ));
            let sizes = chunk_sizes(body).await;

            assert_eq!(sizes[0], chunk);
            assert_eq!(sizes.iter().sum::<usize>(), content.len());
        }
    }
}
