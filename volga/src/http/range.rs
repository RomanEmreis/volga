//! Serving a file in parts: `Range` requests (RFC 9110 Section 14).
//!
//! One range is answered `206` with the slice of the file it names, read from the offset it
//! starts at. A single range that starts past the end of the file is answered `416`.
//! Everything else is answered with the whole file, `200`, which RFC 9110 Section 14.2 lets a
//! server answer any `Range` with:
//!
//! * a method other than `GET` - `HEAD` included, since range handling is defined for `GET`
//!   alone;
//! * a unit other than `bytes`, compared without regard to case;
//! * a `Range` that does not parse, or names a range ending before it starts;
//! * an `If-Range` that the response does not match;
//! * more than one range. A `multipart/byteranges` body is what serving them would take, and
//!   a client that asks for several ranges accepts the whole representation as well;
//! * an empty file, which has no byte to name, and anything that is not a regular file, such
//!   as a pipe, which has no length to count the bytes of.
//!
//! The static file server reads ranges on its own. A handler answering with [`file!`]
//! opts in with a [`RangeRequest`].
//!
//! [`file!`]: crate::file

use crate::{
    HttpBody, HttpResponse, HttpResult,
    error::Error,
    headers::{
        ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, ETAG, ETagRef, HeaderMap, HeaderValue,
        LAST_MODIFIED,
    },
    http::{
        Method, StatusCode,
        body::FILE_CHUNK_SIZE,
        endpoints::args::{FromRequestHead, RequestHead, sealed::PathAccess},
    },
};
use bytes::Bytes;
use futures_util::{TryStream, TryStreamExt, stream};
use httpdate::parse_http_date;
use hyper::header::{IF_RANGE, RANGE};
use std::io::SeekFrom;
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, Take},
};
use tokio_util::io::ReaderStream;

/// The one range unit a file is served in
const BYTES: &str = "bytes";

/// The part of a file a request asks for: its `Range` and `If-Range`, read from a `GET`.
///
/// Taken by a handler to answer with a part of the file it serves, through the ranged form
/// of [`file!`](crate::file). A request without `Range`, and a request with any method other
/// than `GET`, asks for the whole file, so this is always extracted and never refuses a
/// request.
///
/// # Example
/// ```no_run
/// use volga::{App, RangeRequest, file};
/// use tokio::fs::File;
///
/// # #[tokio::main]
/// # async fn main() -> std::io::Result<()> {
/// let mut app = App::new();
///
/// // GET /video with `Range: bytes=0-1023` -> 206, the first KiB
/// app.map_get("/video", |range: RangeRequest| async move {
///     let video = File::open("video.mp4").await?;
///     file!("video.mp4", video, range)
/// });
/// # app.run().await
/// # }
/// ```
#[derive(Debug, Clone, Default)]
pub struct RangeRequest {
    range: Option<HeaderValue>,
    if_range: Option<HeaderValue>,
}

impl RangeRequest {
    /// Reads the range a request with `method` and `headers` asks for.
    #[inline]
    pub(crate) fn new(method: &Method, headers: &HeaderMap) -> Self {
        match requested(method, headers) {
            None => Self::default(),
            Some(range) => Self {
                range: Some(range.clone()),
                if_range: headers.get(IF_RANGE).cloned(),
            },
        }
    }

    /// Returns `true` when the request asks for a part of the file rather than all of it.
    ///
    /// Whether it gets one depends on the file and on the response: see the
    /// [module documentation](self).
    #[inline]
    pub fn is_partial(&self) -> bool {
        self.range.is_some()
    }
}

impl FromRequestHead for RangeRequest {
    #[inline]
    fn from_head(head: &RequestHead<'_>) -> Result<Self, Error> {
        Ok(Self::new(head.method(), head.headers()))
    }

    // Reads no path parameter, so a positional extractor next to it takes its own
    const PATH_ACCESS: PathAccess = PathAccess::Ignored;
}

/// A run of bytes of a file, both ends included, as `Content-Range` spells it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ByteRange {
    start: u64,
    end: u64,
}

impl ByteRange {
    /// How many bytes the range covers.
    #[inline]
    fn len(&self) -> u64 {
        self.end - self.start + 1
    }
}

/// What a request is answered with, as far as its `Range` decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ranged {
    /// The whole file, `200`.
    Full,

    /// One range of it, `206`.
    Partial(ByteRange),

    /// A range that names no byte of the file, `416`.
    Unsatisfiable,
}

/// The `Range` field of a request that may be served in part: a `GET` with exactly one.
///
/// Two `Range` fields are not a list the way two of most fields are: a `Range` is one
/// `ranges-specifier`, so two of them are no valid request for a part.
#[inline]
pub(crate) fn requested<'a>(method: &Method, headers: &'a HeaderMap) -> Option<&'a HeaderValue> {
    if *method != Method::GET {
        return None;
    }

    let mut ranges = headers.get_all(RANGE).iter();
    match (ranges.next(), ranges.next()) {
        (Some(range), None) => Some(range),
        _ => None,
    }
}

/// Decides what part of a file of `len` bytes a request is answered with.
///
/// `response` is the head the file is about to be served with: an `If-Range` is compared
/// with the `ETag` and the `Last-Modified` it carries, so the validators it is read against
/// are the ones the client is sent.
#[inline]
pub(crate) fn select(
    range: Option<&HeaderValue>,
    if_range: Option<&HeaderValue>,
    response: &HeaderMap,
    len: u64,
) -> Ranged {
    let Some(range) = range else {
        return Ranged::Full;
    };

    if len == 0 || if_range.is_some_and(|if_range| !if_range_holds(if_range, response)) {
        return Ranged::Full;
    }

    match range.to_str() {
        Ok(range) => parse(range, len),
        Err(_) => Ranged::Full,
    }
}

/// Answers with a file of `len` bytes, or the part of it `ranged` names, under `head`.
///
/// `Accept-Ranges` tells a client it may ask for a part of the file next, and the length is
/// what it plans the parts by. The compression middleware drops both when it re-encodes the
/// body, and drops the request's `Range` before it, so no `206` is re-encoded.
///
/// A `206` keeps every header of `head`: RFC 9110 Section 15.3.7 has it carry the validators
/// and the `Cache-Control` a `200` would. The file is moved to the start of the range by the
/// body, the first time it is polled, so nothing here waits on the file; a seek that fails
/// then ends the body with the error, after the head is sent.
#[inline]
pub(crate) fn respond(head: HttpResponse, file: File, ranged: Ranged, len: u64) -> HttpResult {
    let (mut parts, _) = head.into_parts();
    parts
        .headers
        .insert(ACCEPT_RANGES, HeaderValue::from_static(BYTES));

    let body = match ranged {
        Ranged::Unsatisfiable => return Err(range_not_satisfiable(len)),
        Ranged::Full => {
            parts.headers.insert(CONTENT_LENGTH, len.into());
            HttpBody::stream(read_up_to(file, len))
        }
        Ranged::Partial(range) => {
            parts.status = StatusCode::PARTIAL_CONTENT;
            parts.headers.insert(CONTENT_LENGTH, range.len().into());
            parts.headers.insert(
                CONTENT_RANGE,
                HeaderValue::try_from(format!("bytes {}-{}/{len}", range.start, range.end))?,
            );
            HttpBody::stream(slice(file, range))
        }
    };

    Ok(HttpResponse::from_parts(parts, body))
}

/// The bytes of `range` read from `file`: a seek to its start on the first poll, then reads up
/// to its length.
#[inline]
fn slice(
    mut file: File,
    range: ByteRange,
) -> impl TryStream<Ok = Bytes, Error = std::io::Error> + Send + 'static {
    stream::once(async move {
        file.seek(SeekFrom::Start(range.start)).await?;
        Ok::<_, std::io::Error>(read_up_to(file, range.len()))
    })
    .try_flatten()
}

/// Reads at most `len` bytes of `file`, in chunks no larger than that
#[inline]
fn read_up_to(file: File, len: u64) -> ReaderStream<Take<File>> {
    let chunk = len.min(FILE_CHUNK_SIZE as u64) as usize;
    ReaderStream::with_capacity(file.take(len), chunk)
}

/// Answers with `file`, or the part of it `range` asks for, under the head built by the
/// ranged form of [`file!`](crate::file), which expands to this.
///
/// A file busy with an operation, and one that is not a regular file, is served whole.
#[doc(hidden)]
pub fn __file(head: HttpResult, file: File, range: RangeRequest) -> HttpResult {
    let head = head?;

    let file = match file.try_into_std() {
        Ok(file) => file,
        Err(file) => return Ok(whole(head, file)),
    };
    // Synchronous, so the macro needs no `.await`: see the note on `file!`
    let metadata = file.metadata();
    let file = File::from_std(file);
    let metadata = metadata?;

    if !metadata.is_file() {
        return Ok(whole(head, file));
    }

    let len = metadata.len();
    let ranged = select(
        range.range.as_ref(),
        range.if_range.as_ref(),
        head.headers(),
        len,
    );

    respond(head, file, ranged, len)
}

/// Serves `file` under `head` as it is, as the plain form of [`file!`](crate::file) does.
#[inline]
fn whole(head: HttpResponse, file: File) -> HttpResponse {
    let (parts, _) = head.into_parts();
    HttpResponse::from_parts(parts, HttpBody::file(file))
}

/// The error a range that names no byte of a file of `len` bytes is refused with: `416`,
/// through the error handler, with the length the client can ask again within
/// (RFC 9110 Section 15.5.17).
#[inline]
pub(crate) fn range_not_satisfiable(len: u64) -> Error {
    Error::from(StatusCode::RANGE_NOT_SATISFIABLE)
        .with_header((CONTENT_RANGE, format!("bytes */{len}")))
}

/// Returns `true` when an `If-Range` value still describes the response about to be sent,
/// so the range the request asks for may be served from it (RFC 9110 Section 13.1.5).
///
/// An entity tag is compared strongly, so a weak one - on either side - never matches and
/// the full representation is sent. A date matches only the `Last-Modified` the response
/// carries, exactly. A value that is neither, or a response without the validator it names,
/// does not match.
#[inline]
fn if_range_holds(if_range: &HeaderValue, response: &HeaderMap) -> bool {
    let Ok(value) = if_range.to_str() else {
        return false;
    };

    let value = value.trim();
    // RFC 9110 Section 13.1.5: an entity tag is told from a date by a DQUOTE in its first
    // three characters - `"x"` or `W/"x"`.
    if value.bytes().take(3).any(|b| b == b'"') {
        let Ok(candidate) = ETagRef::parse(value) else {
            return false;
        };

        response
            .get(ETAG)
            .and_then(|etag| etag.to_str().ok())
            .and_then(|etag| ETagRef::parse(etag).ok())
            .is_some_and(|etag| etag.strong_eq(&candidate))
    } else {
        let Ok(date) = parse_http_date(value) else {
            return false;
        };

        response
            .get(LAST_MODIFIED)
            .and_then(|last_modified| last_modified.to_str().ok())
            .and_then(|last_modified| parse_http_date(last_modified).ok())
            .is_some_and(|last_modified| last_modified == date)
    }
}

/// Reads a `Range` field value against a file of `len` bytes, `len` not zero.
#[inline]
fn parse(value: &str, len: u64) -> Ranged {
    let Some((unit, set)) = value.trim().split_once('=') else {
        return Ranged::Full;
    };
    if !unit.eq_ignore_ascii_case(BYTES) {
        return Ranged::Full;
    }

    // A list may carry empty elements (RFC 9110 Section 5.6.1), which name nothing
    let mut specs = set
        .split(',')
        .map(str::trim)
        .filter(|spec| !spec.is_empty());
    let (Some(spec), None) = (specs.next(), specs.next()) else {
        return Ranged::Full;
    };

    parse_spec(spec, len).unwrap_or(Ranged::Full)
}

/// Reads one `range-spec`; `None` when it does not parse or is invalid.
#[inline]
fn parse_spec(spec: &str, len: u64) -> Option<Ranged> {
    let (first, last) = spec.split_once('-')?;
    let last_byte = len - 1;

    // `-N`: the last N bytes, or the whole file when it is shorter than that
    if first.is_empty() {
        let suffix = position(last)?;
        if suffix == 0 {
            return Some(Ranged::Unsatisfiable);
        }

        return Some(Ranged::Partial(ByteRange {
            start: len.saturating_sub(suffix),
            end: last_byte,
        }));
    }

    let start = position(first)?;
    let end = if last.is_empty() {
        last_byte
    } else {
        let end = position(last)?;
        if end < start {
            return None;
        }
        end.min(last_byte)
    };

    if start > last_byte {
        return Some(Ranged::Unsatisfiable);
    }

    Some(Ranged::Partial(ByteRange { start, end }))
}

/// Reads a byte position: one or more ASCII digits and nothing else, which leaves out the
/// sign and the whitespace `u64::from_str` would let through. A position past what a `u64`
/// holds is past the end of any file, so it reads as `u64::MAX` rather than as malformed.
#[inline]
fn position(digits: &str) -> Option<u64> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    Some(digits.parse().unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use std::time::{Duration, UNIX_EPOCH};

    const LEN: u64 = 100;

    fn last_modified() -> String {
        httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(1_700_000_000))
    }

    fn range(start: u64, end: u64) -> Ranged {
        Ranged::Partial(ByteRange { start, end })
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    /// The head of a response served with `etag` and the fixed `Last-Modified`
    fn response(etag: &str) -> HeaderMap {
        headers(&[("etag", etag), ("last-modified", &last_modified())])
    }

    /// Selects what a `GET` with `pairs` is answered with, under a response tagged `etag`
    fn select_for(etag: &str, pairs: &[(&'static str, &str)]) -> Ranged {
        let request = headers(pairs);
        let request = RangeRequest::new(&Method::GET, &request);

        select(
            request.range.as_ref(),
            request.if_range.as_ref(),
            &response(etag),
            LEN,
        )
    }

    /// A file of `len` bytes, removed when the first of the two is dropped
    async fn file_of(len: usize) -> (tempfile::NamedTempFile, File) {
        let temp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(temp.path(), vec![b'a'; len]).unwrap();
        let file = File::open(temp.path()).await.unwrap();
        (temp, file)
    }

    #[tokio::test]
    async fn it_sends_no_more_than_content_length_of_a_file_that_grew() {
        // The length was read before the file grew past it
        let (_temp, file) = file_of(LEN as usize + 50).await;

        let response = respond(crate::ok!().unwrap(), file, Ranged::Full, LEN).unwrap();
        let (parts, body) = response.into_parts();

        assert_eq!(parts.headers[CONTENT_LENGTH], "100");
        assert_eq!(body.collect().await.unwrap().to_bytes().len(), 100);
    }

    #[tokio::test]
    async fn it_reads_up_to_the_length_in_large_chunks() {
        const CHUNK: usize = FILE_CHUNK_SIZE;
        let cases: [(usize, &[usize]); 4] = [
            (0, &[]),
            (1, &[1]),
            (CHUNK, &[CHUNK]),
            (CHUNK + 7, &[CHUNK, 7]),
        ];

        for (len, expected) in cases {
            for longer in [0, CHUNK] {
                let (_temp, file) = file_of(len + longer).await;

                let sizes: Vec<_> = read_up_to(file, len as u64)
                    .map_ok(|chunk| chunk.len())
                    .try_collect()
                    .await
                    .unwrap();

                assert_eq!(sizes, expected);
            }
        }
    }

    #[test]
    fn it_reads_a_closed_range() {
        assert_eq!(parse("bytes=0-9", LEN), range(0, 9));
        assert_eq!(parse("bytes=10-10", LEN), range(10, 10));
    }

    #[test]
    fn it_reads_an_open_range_to_the_end() {
        assert_eq!(parse("bytes=90-", LEN), range(90, 99));
        assert_eq!(parse("bytes=0-", LEN), range(0, 99));
    }

    #[test]
    fn it_reads_a_suffix_range() {
        assert_eq!(parse("bytes=-10", LEN), range(90, 99));
    }

    #[test]
    fn it_serves_the_whole_file_for_a_suffix_longer_than_it() {
        assert_eq!(parse("bytes=-500", LEN), range(0, 99));
    }

    #[test]
    fn it_clamps_an_end_past_the_file() {
        assert_eq!(parse("bytes=50-500", LEN), range(50, 99));
        assert_eq!(
            parse("bytes=50-99999999999999999999999999", LEN),
            range(50, 99)
        );
    }

    #[test]
    fn it_reads_the_unit_without_regard_to_case() {
        assert_eq!(parse("Bytes=0-9", LEN), range(0, 9));
        assert_eq!(parse("BYTES=0-9", LEN), range(0, 9));
    }

    #[test]
    fn it_skips_empty_list_elements() {
        assert_eq!(parse("bytes=, 0-9 ,", LEN), range(0, 9));
    }

    #[test]
    fn it_refuses_a_range_past_the_end() {
        assert_eq!(parse("bytes=100-", LEN), Ranged::Unsatisfiable);
        assert_eq!(parse("bytes=100-200", LEN), Ranged::Unsatisfiable);
        assert_eq!(
            parse("bytes=99999999999999999999999999-", LEN),
            Ranged::Unsatisfiable
        );
    }

    #[test]
    fn it_refuses_an_empty_suffix() {
        assert_eq!(parse("bytes=-0", LEN), Ranged::Unsatisfiable);
    }

    #[test]
    fn it_ignores_an_unknown_unit() {
        assert_eq!(parse("items=0-9", LEN), Ranged::Full);
        assert_eq!(parse("bytesx=0-9", LEN), Ranged::Full);
    }

    #[test]
    fn it_ignores_a_malformed_range() {
        for value in [
            "",
            "bytes",
            "bytes=",
            "bytes=-",
            "bytes=abc",
            "bytes=a-9",
            "bytes=0-b",
            "bytes=+1-9",
            "bytes=1-+9",
            "bytes= 0 - 9",
            "bytes=0--9",
            "bytes=0-9-",
            "bytes 0-9",
        ] {
            assert_eq!(parse(value, LEN), Ranged::Full, "{value:?}");
        }
    }

    #[test]
    fn it_ignores_a_range_that_ends_before_it_starts() {
        assert_eq!(parse("bytes=9-0", LEN), Ranged::Full);
    }

    #[test]
    fn it_serves_the_whole_file_for_several_ranges() {
        assert_eq!(parse("bytes=0-9,20-29", LEN), Ranged::Full);
        assert_eq!(parse("bytes=0-0,-1", LEN), Ranged::Full);
    }

    #[test]
    fn it_reads_range_for_get_only() {
        let request = headers(&[("range", "bytes=0-9")]);

        assert!(RangeRequest::new(&Method::GET, &request).is_partial());

        for method in [Method::HEAD, Method::POST, Method::PUT] {
            assert!(
                !RangeRequest::new(&method, &request).is_partial(),
                "{method}"
            );
        }
    }

    #[test]
    fn it_serves_the_whole_file_without_a_range() {
        assert_eq!(select_for("W/\"tag\"", &[]), Ranged::Full);
    }

    #[test]
    fn it_ignores_two_range_fields() {
        assert_eq!(
            select_for(
                "W/\"tag\"",
                &[("range", "bytes=0-9"), ("range", "bytes=10-19")]
            ),
            Ranged::Full
        );
    }

    #[test]
    fn it_ignores_a_range_of_an_empty_file() {
        let range = HeaderValue::from_static("bytes=0-");

        assert_eq!(
            select(Some(&range), None, &HeaderMap::new(), 0),
            Ranged::Full
        );
    }

    #[test]
    fn it_serves_the_range_while_if_range_dates_match() {
        assert_eq!(
            select_for(
                "W/\"tag\"",
                &[("range", "bytes=0-9"), ("if-range", &last_modified())]
            ),
            range(0, 9)
        );
    }

    #[test]
    fn it_serves_the_whole_file_once_the_if_range_date_moved() {
        let date = httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_secs(1_699_999_999));

        assert_eq!(
            select_for("W/\"tag\"", &[("range", "bytes=0-9"), ("if-range", &date)]),
            Ranged::Full
        );
    }

    #[test]
    fn it_serves_the_whole_file_for_an_if_range_date_without_a_last_modified() {
        let request = headers(&[("range", "bytes=0-9"), ("if-range", &last_modified())]);

        assert_eq!(
            select(
                request.get(RANGE),
                request.get(IF_RANGE),
                &headers(&[("etag", "\"tag\"")]),
                LEN
            ),
            Ranged::Full
        );
    }

    #[test]
    fn it_serves_the_range_while_a_strong_if_range_tag_matches() {
        assert_eq!(
            select_for(
                "\"tag\"",
                &[("range", "bytes=0-9"), ("if-range", "\"tag\"")]
            ),
            range(0, 9)
        );
    }

    #[test]
    fn it_serves_the_whole_file_for_a_weak_if_range_tag() {
        // Strong comparison: a weak tag on either side never matches
        assert_eq!(
            select_for(
                "\"tag\"",
                &[("range", "bytes=0-9"), ("if-range", "W/\"tag\"")]
            ),
            Ranged::Full
        );
        assert_eq!(
            select_for(
                "W/\"tag\"",
                &[("range", "bytes=0-9"), ("if-range", "\"tag\"")]
            ),
            Ranged::Full
        );
    }

    #[test]
    fn it_serves_the_whole_file_for_another_if_range_tag() {
        assert_eq!(
            select_for(
                "\"tag\"",
                &[("range", "bytes=0-9"), ("if-range", "\"other\"")]
            ),
            Ranged::Full
        );
    }

    #[test]
    fn it_serves_the_whole_file_for_a_malformed_if_range() {
        assert_eq!(
            select_for(
                "\"tag\"",
                &[("range", "bytes=0-9"), ("if-range", "not a date")]
            ),
            Ranged::Full
        );
    }

    #[test]
    fn it_counts_the_bytes_of_a_range() {
        assert_eq!(ByteRange { start: 0, end: 0 }.len(), 1);
        assert_eq!(ByteRange { start: 10, end: 19 }.len(), 10);
    }
}
