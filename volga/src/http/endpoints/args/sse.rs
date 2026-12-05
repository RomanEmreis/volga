//! Utilities for SSE (Server-Sent Events)

use crate::{ByteStream, error::Error, utils::str::memchr_split_lines};
use bytes::{BufMut, Bytes, BytesMut};
use futures_util::stream::{Stream, TryStream};
use pin_project_lite::pin_project;
use serde::Serialize;
use std::fmt::Debug;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

const ID_PREFIX: &[u8] = b"id: ";
const EVENT_PREFIX: &[u8] = b"event: ";
const DATA_PREFIX: &[u8] = b"data: ";
const DATA_LINE_BREAK: &[u8] = b"\ndata: ";
const COMMENT_PREFIX: &[u8] = b": ";
const RETRY: &[u8] = b"retry:";
const ERROR: &str = "error";
const NEW_LINE: u8 = b'\n';
const EMPTY: &[u8] = b":\n";

/// The initial capacity of the buffer a JSON `data` field is serialized into,
/// the one [`serde_json::to_vec`] starts with.
const JSON_CAPACITY: usize = 128;

pin_project! {
    /// Wrapper type for SSE streams.
    pub struct SseStream<S> {
        #[pin]
        inner: S,
    }
}

impl<S> Debug for SseStream<S> {
    #[inline]
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SseStream(...)").finish()
    }
}

impl SseStream<()> {
    /// Creates a new [`SseStream`] from an inner stream.
    ///
    /// Safe: takes `Message` items and encodes them to SSE bytes.
    #[inline]
    pub fn from_try_messages<T>(
        stream: T,
    ) -> SseStream<impl Stream<Item = Result<Message, Error>> + Send + 'static>
    where
        T: TryStream<Ok = Message, Error = Error> + Send + 'static,
    {
        use futures_util::TryStreamExt;
        SseStream::new(stream.into_stream())
    }
}

impl<S> SseStream<S>
where
    S: Stream<Item = Result<Message, Error>> + Send + 'static,
{
    /// Creates a new [`SseStream`].
    #[inline]
    pub fn new(inner: S) -> Self {
        Self { inner }
    }

    /// Consumes the stream of SSE messages and returns the stream of bytes.
    #[inline]
    pub fn into_bytes(self) -> impl Stream<Item = Result<Bytes, Error>> + Send + 'static {
        use futures_util::StreamExt;
        self.map(|m| m.map(Bytes::from))
    }

    /// Consumes the stream of SSE messages and returns the [`ByteStream`].
    #[inline]
    pub fn into_byte_stream(
        self,
    ) -> ByteStream<impl Stream<Item = Result<Bytes, Error>> + Send + 'static> {
        ByteStream::new(self.into_bytes())
    }

    /// Consumes the wrapper and returns the inner stream.
    #[inline]
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S> Stream for SseStream<S>
where
    S: Stream<Item = Result<Message, Error>> + Send + 'static,
{
    type Item = Result<Message, Error>;

    #[inline]
    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.project().inner.poll_next(cx) {
            Poll::Ready(Some(item)) => Poll::Ready(Some(item)),
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Creates an asynchronous SSE stream
///
/// # Example
/// ```no_run
/// use volga::{http::sse::Message, error::Error, sse_stream};
///
/// # async fn docs() {
/// let stream = sse_stream! {
///     // ...
/// # let some_error = false;
///     if some_error {
///         Err(Error::client_error("some error"))?; // terminate SSE
///     }
///
///     yield Message::new().data("ok");
/// };
/// # }
/// ```
#[macro_export]
macro_rules! sse_stream {
    { $($tt:tt)* } => {{
        $crate::http::sse::SseStream::from_try_messages(
            $crate::__async_stream::try_stream! { $($tt)* }
        )
    }};
}

/// Represents a single SSE message
///
/// An event stream ends a line at `\n`, `\r` or `\r\n`, so a line break in a value would
/// end its field and start another. `data` and comments are written one line of the value
/// per line of the field, and the client joins the lines of `data` back with `\n`; `event`
/// and `id` hold one line, and take a value up to its first line break.
///
/// # Example
/// ```no_run
/// use volga::http::sse::Message;
///
/// let msg = Message::new()
///     .data("Hello, World!");
/// ```
#[derive(Debug, Default, Clone)]
pub struct Message {
    fields: Vec<SseField>,
}

/// Represents a field kind in an SSE message
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Comment,
    Data,
    Event,
    Id,
    Retry,
}

/// Represents a single field in an SSE message
#[derive(Debug, Clone)]
struct SseField {
    kind: FieldKind,
    bytes: Bytes,
}

impl Message {
    /// Creates a new [`Message`]
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a stream that yields this message once.
    #[inline]
    pub fn once(self) -> SseStream<impl Stream<Item = Result<Message, Error>> + Send> {
        SseStream::new(futures_util::stream::iter([Ok(self)]))
    }

    /// Creates a stream that produces this message repeatedly.
    #[inline]
    pub fn repeat(self) -> SseStream<impl Stream<Item = Result<Message, Error>> + Send> {
        SseStream::new(futures_util::stream::repeat_with(move || Ok(self.clone())))
    }

    /// Creates an empty [`Message`] (":\n")
    ///
    /// This can be useful as a keep-alive mechanism if messages might not be sent regularly.
    #[inline]
    pub fn empty() -> Self {
        let mut msg = Self::default();
        msg.fields.push(SseField {
            kind: FieldKind::Comment,
            bytes: Bytes::from_static(EMPTY),
        });
        msg
    }

    /// Specifies a text `data` for a [`Message`]
    ///
    /// Each line of `value`, split at `\n`, `\r` or `\r\n`, goes on a `data` line of its own,
    /// and the client joins them back with `\n`.
    ///
    /// # Example
    /// ```no_run
    /// use volga::http::sse::Message;
    ///
    /// let msg = Message::new()
    ///     .data("Hello, World!");
    /// ```
    #[inline]
    pub fn data(mut self, value: impl AsRef<[u8]>) -> Self {
        self.remove_fields(FieldKind::Data);
        self.append(value)
    }

    /// Appends a text `data` to an existing data field in a [`Message`]
    ///
    /// The lines of `value` are written as [`Message::data`] writes them.
    ///
    /// # Example
    /// ```no_run
    /// use volga::http::sse::Message;
    ///
    /// let msg = Message::new()
    ///     .data("Hello, ")
    ///     .append("World!");
    /// ```
    #[inline]
    pub fn append(mut self, value: impl AsRef<[u8]>) -> Self {
        self.fields.push(SseField {
            kind: FieldKind::Data,
            bytes: Self::lines_field(DATA_PREFIX, value.as_ref()),
        });
        self
    }

    /// Specifies a JSON `data` for a [`Message`]
    ///
    /// # Example
    /// ```no_run
    /// use futures_util::TryStreamExt;
    /// use volga::http::sse::Message;
    /// use serde::Serialize;
    ///
    /// #[derive(Serialize)]
    /// struct Event {
    ///     msg: String
    /// }
    ///
    /// let event = Event {
    ///     msg: String::from("Hello, World!")
    /// };
    ///
    /// let msg = Message::new()
    ///     .json(event);
    /// ```
    #[inline]
    pub fn json<T: Serialize>(mut self, value: T) -> Self {
        // The value is serialized straight into the field, after its `data: `.
        // Compact JSON has no raw line break to split the value at, see `SseJsonFormatter`.
        let mut buffer = BytesMut::with_capacity(JSON_CAPACITY);
        buffer.extend_from_slice(DATA_PREFIX);

        let mut serializer =
            serde_json::Serializer::with_formatter((&mut buffer).writer(), SseJsonFormatter);
        if let Err(err) = value.serialize(&mut serializer) {
            return self.event(ERROR).data(err.to_string());
        }
        buffer.put_u8(NEW_LINE);

        self.remove_fields(FieldKind::Data);
        self.fields.push(SseField {
            kind: FieldKind::Data,
            bytes: buffer.freeze(),
        });
        self
    }

    /// Specifies the `event` field for a [`Message`]
    ///
    /// The field holds one line: `name` is taken up to its first `\n` or `\r`.
    ///
    /// # Example
    /// ```no_run
    /// use volga::http::sse::Message;
    ///
    /// let msg = Message::new()
    ///     .event("greeting")
    ///     .data("Hello, World!");
    /// ```
    #[inline]
    pub fn event(mut self, name: &str) -> Self {
        self.remove_fields(FieldKind::Event);
        self.fields.push(SseField {
            kind: FieldKind::Event,
            bytes: Self::field(EVENT_PREFIX, name.as_bytes()),
        });
        self
    }

    /// Specifies the event `id` field for a [`Message`]
    ///
    /// The field holds one line: `value` is taken up to its first `\n` or `\r`.
    ///
    /// # Example
    /// ```no_run
    /// use volga::http::sse::Message;
    ///
    /// let msg = Message::new()
    ///     .id("id")
    ///     .event("greeting")
    ///     .data("Hello, World!");
    /// ```
    #[inline]
    pub fn id(mut self, value: impl AsRef<[u8]>) -> Self {
        self.remove_fields(FieldKind::Id);
        self.fields.push(SseField {
            kind: FieldKind::Id,
            bytes: Self::field(ID_PREFIX, value.as_ref()),
        });
        self
    }

    /// Specifies the `retry` field for a [`Message`]
    ///
    /// This represents the reconnection time. If the connection to the server is lost,
    /// the client will wait for the specified time before attempting to reconnect.
    ///
    /// # Example
    /// ```no_run
    /// use volga::http::sse::Message;
    /// use std::time::Duration;
    ///
    /// let msg = Message::new()
    ///     .data("Hello, World!")
    ///     .retry(Duration::from_secs(10));
    /// ```
    #[inline]
    pub fn retry(mut self, duration: Duration) -> Self {
        let mut millis = itoa::Buffer::new();
        let millis = millis.format(duration.as_millis()).as_bytes();

        let mut buffer = BytesMut::with_capacity(RETRY.len() + millis.len() + 1);
        buffer.extend_from_slice(RETRY);
        buffer.extend_from_slice(millis);
        buffer.put_u8(NEW_LINE);

        self.remove_fields(FieldKind::Retry);
        self.fields.push(SseField {
            kind: FieldKind::Retry,
            bytes: buffer.freeze(),
        });
        self
    }

    /// Adds a new comment for a [`Message`].
    ///
    /// Multiple calls add multiple comments. Each line of `value`, split at `\n`, `\r` or
    /// `\r\n`, goes on a comment line of its own.
    ///
    /// # Example
    /// ```no_run
    /// use volga::http::sse::Message;
    ///
    /// let msg = Message::new()
    ///     .data("Hello, World!")
    ///     .comment("comment 1")
    ///     .comment("comment 2");
    /// ```
    #[inline]
    pub fn comment(mut self, value: impl AsRef<[u8]>) -> Self {
        self.fields.push(SseField {
            kind: FieldKind::Comment,
            bytes: Self::lines_field(COMMENT_PREFIX, value.as_ref()),
        });
        self
    }

    /// Removes all fields of a given kind from a [`Message`]
    #[inline]
    fn remove_fields(&mut self, kind: FieldKind) {
        self.fields.retain(|field| field.kind != kind);
    }

    /// Encodes a field of one line: `prefix`, then `value` up to its first line break.
    #[inline]
    fn field(prefix: &[u8], value: &[u8]) -> Bytes {
        let value = memchr::memchr2(b'\n', b'\r', value).map_or(value, |end| &value[..end]);

        let mut buffer = BytesMut::with_capacity(prefix.len() + value.len() + 1);
        buffer.extend_from_slice(prefix);
        buffer.extend_from_slice(value);
        buffer.put_u8(NEW_LINE);

        buffer.freeze()
    }

    /// Encodes a field of as many lines as `value` has, each after `prefix`.
    #[inline]
    fn lines_field(prefix: &[u8], value: &[u8]) -> Bytes {
        // Sized for one line, the usual case; each further line grows it by the prefix and `\n`.
        let mut buffer = BytesMut::with_capacity(prefix.len() + value.len() + 1);
        for line in memchr_split_lines(value) {
            buffer.extend_from_slice(prefix);
            buffer.extend_from_slice(line);
            buffer.put_u8(NEW_LINE);
        }

        buffer.freeze()
    }
}

/// `serde_json`'s compact formatter, writing a line break as the start of a new `data` line
/// in the two pieces it writes verbatim.
///
/// Compact output escapes every control character inside a string and puts no whitespace
/// between tokens, so what it writes never holds a raw `\n` or `\r`, except for a `RawValue`
/// (feature `raw_value`) and a number kept as text (feature `arbitrary_precision`). Either
/// feature can be enabled by any crate in the build, and neither checks text that a
/// `Serialize` impl passes through its private token. A line break in them would end the
/// `data` line early, so it starts a new one instead, as [`Message::data`] splits its value.
struct SseJsonFormatter;

impl serde_json::ser::Formatter for SseJsonFormatter {
    #[inline]
    fn write_number_str<W>(&mut self, writer: &mut W, value: &str) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        write_data_lines(writer, value.as_bytes())
    }

    #[inline]
    fn write_raw_fragment<W>(&mut self, writer: &mut W, fragment: &str) -> io::Result<()>
    where
        W: ?Sized + io::Write,
    {
        write_data_lines(writer, fragment.as_bytes())
    }
}

/// Writes the lines of `value`, each but the first after a `\ndata: `, for
/// [`SseJsonFormatter`]: the `data: ` of the first line and the `\n` of the last are
/// written by [`Message::json`].
#[inline]
fn write_data_lines<W: ?Sized + io::Write>(writer: &mut W, value: &[u8]) -> io::Result<()> {
    let mut lines = memchr_split_lines(value);
    if let Some(first) = lines.next() {
        writer.write_all(first)?;
    }
    lines.try_for_each(|line| {
        writer.write_all(DATA_LINE_BREAK)?;
        writer.write_all(line)
    })
}

impl<T: Serialize> From<T> for Message {
    #[inline]
    fn from(value: T) -> Self {
        Self::default().json(value)
    }
}

impl From<Message> for Bytes {
    #[inline]
    fn from(message: Message) -> Self {
        let len = message.fields.iter().map(|f| f.bytes.len()).sum::<usize>();
        let mut buffer = BytesMut::with_capacity(len + 1);

        for field in &message.fields {
            buffer.extend_from_slice(&field.bytes);
        }

        buffer.put_u8(NEW_LINE);
        buffer.freeze()
    }
}

#[cfg(test)]
mod tests {
    use super::{Message, SseJsonFormatter};
    use bytes::Bytes;
    use futures_util::{StreamExt, TryStreamExt, pin_mut};
    use serde::Serialize;
    use std::time::Duration;

    #[tokio::test]
    async fn it_creates_message_repeat_stream() {
        let stream = Message::new().data("hi!").repeat();
        pin_mut!(stream);
        let bytes = Bytes::from(stream.next().await.unwrap().unwrap());
        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");

        let bytes = Bytes::from(stream.next().await.unwrap().unwrap());
        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");
    }

    #[tokio::test]
    async fn it_creates_message_once_stream() {
        let stream = Message::new().data("hi!").once();
        pin_mut!(stream);

        let bytes = Bytes::from(stream.next().await.unwrap().unwrap());

        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");
        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn it_creates_sse_stream() {
        let stream = sse_stream! {
            yield Message::new().data("hi!");
            yield Message::new().data("hi!");
            yield Message::new().data("hi!");
        };

        pin_mut!(stream);

        let bytes = Bytes::from(stream.next().await.unwrap().unwrap());
        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");

        let bytes = Bytes::from(stream.next().await.unwrap().unwrap());
        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");

        let bytes = Bytes::from(stream.next().await.unwrap().unwrap());
        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");

        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn it_creates_sse_stream_with_loop() {
        let stream = sse_stream! {
            loop {
                yield Message::new().data("hi!");
            }
        };

        pin_mut!(stream);

        let bytes = Bytes::from(stream.next().await.unwrap().unwrap());
        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");

        let bytes = Bytes::from(stream.next().await.unwrap().unwrap());
        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");

        let bytes = Bytes::from(stream.next().await.unwrap().unwrap());
        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");
    }

    #[tokio::test]
    async fn it_modifies_sse_stream() {
        let stream = sse_stream! {
            yield Message::new().data("hi!");
        };

        let stream = stream.map_ok(|msg| msg.comment("some comment"));

        pin_mut!(stream);

        let bytes = Bytes::from(stream.next().await.unwrap().unwrap());
        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "data: hi!\n: some comment\n\n"
        );

        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn it_converts_into_bytes() {
        let stream = sse_stream! {
            yield Message::new().data("hi!");
        };

        let stream = stream.into_bytes();

        pin_mut!(stream);

        let bytes = stream.next().await.unwrap().unwrap();
        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");

        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn it_converts_into_byte_stream() {
        let stream = sse_stream! {
            yield Message::new().data("hi!");
        };

        let stream = stream.into_byte_stream();

        pin_mut!(stream);

        let bytes = stream.next().await.unwrap().unwrap();
        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");

        assert!(stream.next().await.is_none());
    }

    #[test]
    fn it_creates_default_message() {
        let event = Message::default();

        let bytes: Bytes = event.into();

        assert_eq!(String::from_utf8_lossy(&bytes), "\n");
    }

    #[test]
    fn it_creates_empty_message() {
        let event = Message::empty();

        let bytes: Bytes = event.into();

        assert_eq!(String::from_utf8_lossy(&bytes), ":\n\n");
    }

    #[test]
    fn it_creates_data_message_with_comment() {
        let event = Message::new().comment("some comment").data("hi!");

        let bytes: Bytes = event.into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            ": some comment\ndata: hi!\n\n"
        );
    }

    #[test]
    fn it_creates_data_message_with_multiple_comment() {
        let event = Message::new()
            .comment("some comment")
            .data("hi!")
            .comment("another comment")
            .comment("one more comment");

        let bytes: Bytes = event.into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            ": some comment\ndata: hi!\n: another comment\n: one more comment\n\n"
        );
    }

    #[test]
    fn it_creates_string_message() {
        let event = Message::new().data("hi!");

        let bytes: Bytes = event.into();

        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\n\n");
    }

    #[test]
    fn it_appends_string_data() {
        let event = Message::new().data("Hello").append("World");

        let bytes: Bytes = event.into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "data: Hello\ndata: World\n\n"
        );
    }

    #[test]
    fn it_creates_multiline_string_data() {
        let event = Message::new().data("Hello \nbeautiful \nworld!");

        let bytes: Bytes = event.into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "data: Hello \ndata: beautiful \ndata: world!\n\n"
        );
    }

    #[test]
    fn it_creates_string_event() {
        let event = Message::new().event("greet").data("hi!");

        let bytes: Bytes = event.into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "event: greet\ndata: hi!\n\n"
        );
    }

    #[test]
    fn it_creates_string_event_with_id() {
        let event = Message::new().id("some id").event("greet").data("hi!");

        let bytes: Bytes = event.into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "id: some id\nevent: greet\ndata: hi!\n\n"
        );
    }

    #[test]
    fn it_creates_message_with_retry() {
        let event = Message::new().data("hi!").retry(Duration::from_secs(5));

        let bytes: Bytes = event.into();

        assert_eq!(String::from_utf8_lossy(&bytes), "data: hi!\nretry:5000\n\n");
    }

    #[test]
    fn it_creates_json_event() {
        let event = Message::new().json(Test {
            value: "test".into(),
        });

        let bytes: Bytes = event.into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "data: {\"value\":\"test\"}\n\n"
        );
    }

    #[test]
    fn it_converts_json_into_event() {
        let data = Test {
            value: "test".into(),
        };
        let event: Message = data.into();

        let bytes: Bytes = event.into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "data: {\"value\":\"test\"}\n\n"
        );
    }

    #[test]
    fn it_creates_data_message_with_empty_value() {
        let bytes: Bytes = Message::new().data("").into();

        assert_eq!(String::from_utf8_lossy(&bytes), "data: \n\n");
    }

    #[test]
    fn it_creates_multiline_data_with_empty_lines() {
        let bytes: Bytes = Message::new().data("\nHello\n\nworld!\n").into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "data: \ndata: Hello\ndata: \ndata: world!\ndata: \n\n"
        );
    }

    #[test]
    fn it_creates_data_with_multibyte_characters() {
        let bytes: Bytes = Message::new().data("Привет,\nмир! 🦀").into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "data: Привет,\ndata: мир! 🦀\n\n"
        );
    }

    #[test]
    fn it_appends_multiline_data() {
        let bytes: Bytes = Message::new()
            .id("1")
            .data("a\nb")
            .append("c\n")
            .comment("note")
            .into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "id: 1\ndata: a\ndata: b\ndata: c\ndata: \n: note\n\n"
        );
    }

    #[test]
    fn it_replaces_data_and_keeps_order_of_other_fields() {
        let bytes: Bytes = Message::new()
            .data("old")
            .append("older")
            .event("greet")
            .json("new")
            .into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "event: greet\ndata: \"new\"\n\n"
        );
    }

    #[test]
    fn it_escapes_newlines_inside_json_strings() {
        let event = Message::new().json(Test {
            value: "line 1\nline 2\r\n\u{2028}Привет 🦀".into(),
        });

        let bytes: Bytes = event.into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "data: {\"value\":\"line 1\\nline 2\\r\\n\u{2028}Привет 🦀\"}\n\n"
        );
    }

    #[test]
    fn it_creates_large_json_event() {
        let value = "x".repeat(64 * 1024);
        let event = Message::new().id("42").json(Test {
            value: value.clone(),
        });

        let bytes: Bytes = event.into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            format!("id: 42\ndata: {{\"value\":\"{value}\"}}\n\n")
        );
    }

    #[test]
    fn it_splits_verbatim_json_into_data_lines_as_data_does() {
        use serde_json::ser::Formatter;

        // A `RawValue` with whitespace between its tokens, as `raw_value` writes it verbatim.
        let fragment = "{\"a\":\r\n1,\n\r\"b\":[2]}\r";

        let mut out = b"data: ".to_vec();
        SseJsonFormatter
            .write_raw_fragment(&mut out, fragment)
            .unwrap();
        out.extend_from_slice(b"\n\n");

        let expected: Bytes = Message::new().data(fragment).into();
        assert_eq!(out, expected);
        assert_eq!(
            String::from_utf8_lossy(&out),
            "data: {\"a\":\ndata: 1,\ndata: \ndata: \"b\":[2]}\ndata: \n\n"
        );

        let mut out = Vec::new();
        SseJsonFormatter
            .write_number_str(&mut out, "1\n2\r3")
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out), "1\ndata: 2\ndata: 3");

        let mut out = Vec::new();
        SseJsonFormatter.write_number_str(&mut out, "12.5").unwrap();
        assert_eq!(String::from_utf8_lossy(&out), "12.5");
    }

    #[test]
    fn it_creates_error_event_when_json_fails() {
        let mut map = std::collections::BTreeMap::new();
        map.insert(vec![1u8], 1);

        let bytes: Bytes = Message::new().data("stale").json(map).into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "event: error\ndata: key must be a string\n\n"
        );
    }

    #[test]
    fn it_splits_data_at_every_line_break() {
        let bytes: Bytes = Message::new()
            .data("a\r\nb\rc\n\rd\r")
            .append("\r\n")
            .into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "data: a\ndata: b\ndata: c\ndata: \ndata: d\ndata: \ndata: \ndata: \n\n"
        );
    }

    #[test]
    fn it_splits_comment_into_comment_lines() {
        let bytes: Bytes = Message::new()
            .comment("a\nb\r\nc")
            .comment("")
            .data("hi!")
            .into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            ": a\n: b\n: c\n: \ndata: hi!\n\n"
        );
    }

    #[test]
    fn it_takes_event_and_id_up_to_the_first_line_break() {
        let bytes: Bytes = Message::new()
            .id("42\n")
            .event("update\r\n")
            .data("hi!")
            .into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "id: 42\nevent: update\ndata: hi!\n\n"
        );

        let bytes: Bytes = Message::new().id("\r1").event("a\rb\nc").into();

        assert_eq!(String::from_utf8_lossy(&bytes), "id: \nevent: a\n\n");
    }

    #[test]
    fn it_splits_json_error_message_into_data_lines() {
        struct Fails;

        impl Serialize for Fails {
            fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("bad\r\nevent: x"))
            }
        }

        let bytes: Bytes = Message::new().json(Fails).into();

        assert_eq!(
            String::from_utf8_lossy(&bytes),
            "event: error\ndata: bad\ndata: event: x\n\n"
        );
    }

    #[test]
    fn it_keeps_every_value_in_a_field_of_its_own() {
        let value = "a\rid: 1\nevent: x\r\nretry: 1\n\r: z";
        let bytes: Bytes = Message::new()
            .id(value)
            .event(value)
            .data(value)
            .comment(value)
            .append(value)
            .into();

        let lines = ["a", "id: 1", "event: x", "retry: 1", "", ": z"];
        let mut expected = vec![("id", "a"), ("event", "a")];
        expected.extend(lines.map(|line| ("data", line)));
        expected.extend(lines.map(|line| (":", line)));
        expected.extend(lines.map(|line| ("data", line)));

        let fields = client_fields(&bytes);
        assert_eq!(
            fields
                .iter()
                .map(|(name, value)| (name.as_str(), value.as_str()))
                .collect::<Vec<_>>(),
            expected
        );

        // The client joins the `data` lines with `\n`: the value, its line breaks as `\n`.
        let data = fields
            .iter()
            .filter(|(name, _)| name == "data")
            .map(|(_, value)| value.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let value = value.replace("\r\n", "\n").replace('\r', "\n");
        assert_eq!(data, format!("{value}\n{value}"));
    }

    /// Reads one event as a client does (HTML Living Standard, "Interpreting an event
    /// stream"): the `(name, value)` of each of its lines, in order, a comment as `":"`.
    fn client_fields(bytes: &[u8]) -> Vec<(String, String)> {
        let text = std::str::from_utf8(bytes)
            .unwrap()
            .replace("\r\n", "\n")
            .replace('\r', "\n");

        // The event ends with an empty line, and has none before it, which would end it early.
        let lines = text
            .strip_suffix("\n\n")
            .expect("an event ends with an empty line");
        assert!(!lines.contains("\n\n"), "an empty line inside the event");

        lines
            .split('\n')
            .map(|line| {
                let (name, value) = match line.strip_prefix(':') {
                    Some(comment) => (":", comment),
                    None => line.split_once(':').unwrap_or((line, "")),
                };
                let value = value.strip_prefix(' ').unwrap_or(value);
                (name.to_owned(), value.to_owned())
            })
            .collect()
    }

    #[derive(Serialize)]
    struct Test {
        value: String,
    }
}
