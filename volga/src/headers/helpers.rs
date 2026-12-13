//! Evaluating the conditional headers of a request: the `304` of the static file server and
//! of the OpenAPI document, and the `412` of the static file server.

use crate::headers::{ETag, ETagRef, HeaderMap, HeaderValue, IF_NONE_MATCH};

#[cfg(feature = "static-files")]
use {
    crate::{
        headers::{IF_MODIFIED_SINCE, ResponseCaching},
        http::Method,
    },
    httpdate::parse_http_date,
    hyper::header::{IF_MATCH, IF_UNMODIFIED_SINCE},
    std::time::{Duration, SystemTime, UNIX_EPOCH},
};

/// What the conditional headers of a request decide about a static representation, before
/// its `Range` is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(feature = "static-files")]
pub(crate) enum Precondition {
    /// Nothing stops the request: answer it, reading `Range` if there is one.
    Proceed,

    /// The copy the client holds is current: `304 Not Modified`.
    NotModified,

    /// A precondition the client set does not hold: `412 Precondition Failed`.
    Failed,
}

/// Evaluates the conditional headers of a request for `caching`'s representation, in the
/// order RFC 9110 Section 13.2.2 sets: `If-Match`, then `If-Unmodified-Since` when there is
/// no `If-Match`, then `If-None-Match`, then `If-Modified-Since` when there is no
/// `If-None-Match`. `If-Range` comes last and is read with `Range`, by
/// [`crate::http::range`].
///
/// Only `GET` and `HEAD` are evaluated. A validator says the client's *copy* is current,
/// which is an answer to a request for a representation and to nothing else - RFC 9110
/// Section 13.1.3 has `If-Modified-Since` ignored outright on any other method. The fallback
/// file once answered every method, and without this guard a conditional `POST` to an
/// unknown path was told `304 Not Modified` - a write reported as a cache hit, against a tag
/// describing the shell rather than anything the request was aimed at. The file answers
/// `GET` and `HEAD` alone now, but the rule belongs to the validators rather than to whoever
/// calls them, so it stays here.
///
/// `If-None-Match` decides on its own whenever it is present: RFC 9110 Section 13.1.3 has a
/// recipient ignore `If-Modified-Since` in that case, the entity tag being the more accurate
/// validator and the date being carried only for intermediaries that predate it. Reading the
/// two as an either-or would answer `304` off the date alone after the tag has said the
/// content changed - which is what a client sees when a deploy is rolled back to a build
/// whose files are older than the response that client cached.
///
/// `If-Match` compares strongly (RFC 9110 Section 13.1.1), so a weak tag - which every tag
/// the static file server derives is - never satisfies it, and only `*` does.
#[inline]
#[cfg(feature = "static-files")]
pub(crate) fn evaluate_preconditions(
    method: &Method,
    caching: &ResponseCaching,
    headers: &HeaderMap,
) -> Precondition {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return Precondition::Proceed;
    }

    let holds = match headers.get(&IF_MATCH) {
        Some(if_match) => matches_etag_strongly(&caching.etag, if_match),
        None => !modified_since(caching.last_modified, headers.get(&IF_UNMODIFIED_SINCE)),
    };
    if !holds {
        return Precondition::Failed;
    }

    let not_modified = match headers.get(&IF_NONE_MATCH) {
        Some(if_none_match) => matches_etag(&caching.etag, if_none_match),
        None => validate_last_modified(caching.last_modified, headers),
    };
    if not_modified {
        Precondition::NotModified
    } else {
        Precondition::Proceed
    }
}

/// Returns `true` when the `If-None-Match` of a request matches `etag`, so the copy the
/// client holds is current.
#[inline]
#[cfg(feature = "openapi")]
pub(crate) fn validate_etag(etag: &ETag, headers: &HeaderMap) -> bool {
    headers
        .get(&IF_NONE_MATCH)
        .is_some_and(|if_none_match| matches_etag(etag, if_none_match))
}

/// Matches an `If-None-Match` field value against the tag of the current representation.
///
/// Split out from [`validate_etag`] so that a caller which has already looked the header up -
/// [`evaluate_preconditions`] has to, since the header's mere presence decides which
/// validator applies - does not pay for a second lookup to use it.
#[inline]
fn matches_etag(etag: &ETag, if_none_match: &HeaderValue) -> bool {
    let Ok(candidates) = if_none_match.to_str() else {
        return false;
    };

    // `*` matches any representation there is, and there is one whenever this is asked
    if candidates.trim() == "*" {
        return true;
    }

    let target_tag = etag.tag();

    candidates
        .split(',')
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .filter_map(|raw| ETagRef::parse(raw).ok())
        .any(|candidate| candidate.weak_eq_tag(target_tag))
}

/// Matches an `If-Match` field value against the tag of the current representation, with the
/// strong comparison RFC 9110 Section 13.1.1 requires there: both tags strong and equal.
#[inline]
#[cfg(feature = "static-files")]
fn matches_etag_strongly(etag: &ETag, if_match: &HeaderValue) -> bool {
    let Ok(candidates) = if_match.to_str() else {
        return false;
    };

    if candidates.trim() == "*" {
        return true;
    }

    let Ok(target) = ETagRef::parse(etag.as_ref()) else {
        return false;
    };

    candidates
        .split(',')
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
        .filter_map(|raw| ETagRef::parse(raw).ok())
        .any(|candidate| candidate.strong_eq(&target))
}

/// Returns `true` when the representation changed after an `If-Unmodified-Since` date, which
/// fails that precondition. No date, or one that does not parse, fails nothing: RFC 9110
/// Section 13.1.4 has an invalid date ignored.
#[inline]
#[cfg(feature = "static-files")]
fn modified_since(last_modified: SystemTime, if_unmodified_since: Option<&HeaderValue>) -> bool {
    if_unmodified_since
        .and_then(|value| value.to_str().ok())
        .and_then(|value| parse_http_date(value).ok())
        .is_some_and(|date| truncate_to_secs(last_modified) > date)
}

/// Returns `true` when the file has not changed since the `If-Modified-Since` of a request.
#[inline]
#[cfg(feature = "static-files")]
fn validate_last_modified(last_modified: SystemTime, headers: &HeaderMap) -> bool {
    headers
        .get(&IF_MODIFIED_SINCE)
        .and_then(|if_modified_since| if_modified_since.to_str().ok())
        .and_then(|if_modified_since| parse_http_date(if_modified_since).ok())
        .is_some_and(|value| truncate_to_secs(last_modified) <= value)
}

/// Drops the sub-second part of a timestamp.
///
/// An HTTP-date carries whole seconds (RFC 9110 Section 5.6.7), so that is the precision the
/// client echoes back in `If-Modified-Since` - while a modern filesystem reports an `mtime`
/// with nanoseconds. Comparing the two as they are makes any file whose `mtime` has a
/// fractional part look strictly newer than the very `Last-Modified` it was just served
/// with, and it would never validate.
#[inline]
#[cfg(feature = "static-files")]
fn truncate_to_secs(time: SystemTime) -> SystemTime {
    match time.duration_since(UNIX_EPOCH) {
        Ok(since_epoch) => UNIX_EPOCH + Duration::from_secs(since_epoch.as_secs()),
        // Older than the epoch, so out of range for an HTTP-date anyway.
        Err(_) => time,
    }
}

#[cfg(test)]
#[cfg(feature = "openapi")]
mod openapi_tests {
    use super::*;
    use crate::headers::{ETag, HeaderMap, HeaderValue, IF_NONE_MATCH};

    #[test]
    fn it_validates_etag_list() {
        let mut headers = HeaderMap::new();
        headers.insert(
            IF_NONE_MATCH,
            HeaderValue::from_static("\"123\",\"321\",\"111\""),
        );

        assert!(validate_etag(&ETag::strong("123"), &headers));
    }

    #[test]
    fn it_validates_etag_not_present_in_list() {
        let mut headers = HeaderMap::new();
        headers.insert(
            IF_NONE_MATCH,
            HeaderValue::from_static("\"123\",\"321\",\"111\""),
        );

        assert!(!validate_etag(&ETag::strong("555"), &headers));
    }

    #[test]
    fn it_validates_etag_single() {
        let mut headers = HeaderMap::new();
        headers.insert(IF_NONE_MATCH, HeaderValue::from_static("\"123\""));

        assert!(validate_etag(&ETag::strong("123"), &headers));
    }

    #[test]
    fn it_validates_etag_single_different_value() {
        let mut headers = HeaderMap::new();
        headers.insert(IF_NONE_MATCH, HeaderValue::from_static("\"123\""));

        assert!(!validate_etag(&ETag::strong("555"), &headers));
    }

    #[test]
    fn it_validates_etag_when_if_none_match_missing() {
        let headers = HeaderMap::new();

        assert!(!validate_etag(&ETag::strong("123"), &headers));
    }
}

#[cfg(test)]
#[cfg(feature = "static-files")]
mod tests {
    use super::*;
    use crate::headers::{ETag, HeaderMap, HeaderValue, IF_MODIFIED_SINCE};
    use std::time::Duration;

    #[test]
    fn it_validates_a_last_modified_it_just_emitted() {
        // A file whose mtime carries nanoseconds - the norm on ext4, APFS and NTFS.
        let modified = UNIX_EPOCH + Duration::from_nanos(1_700_000_000_721_955_581);

        // The client echoes back exactly what `Last-Modified` carried, whole seconds.
        let mut headers = HeaderMap::new();
        headers.insert(
            IF_MODIFIED_SINCE,
            HeaderValue::from_str(&httpdate::fmt_http_date(modified)).unwrap(),
        );

        assert!(validate_last_modified(modified, &headers));
    }

    #[test]
    fn it_rejects_a_last_modified_older_than_the_file() {
        let modified = UNIX_EPOCH + Duration::from_nanos(1_700_000_000_721_955_581);
        let stale = modified - Duration::from_secs(1);

        let mut headers = HeaderMap::new();
        headers.insert(
            IF_MODIFIED_SINCE,
            HeaderValue::from_str(&httpdate::fmt_http_date(stale)).unwrap(),
        );

        assert!(!validate_last_modified(modified, &headers));
    }

    #[test]
    fn it_validates_last_modified() {
        let now = SystemTime::now();
        let mut headers = HeaderMap::new();
        headers.insert(
            IF_MODIFIED_SINCE,
            HeaderValue::from_str(&httpdate::fmt_http_date(now)).unwrap(),
        );

        assert!(validate_last_modified(
            now - Duration::from_secs(10),
            &headers
        ));
    }

    #[test]
    fn it_validates_last_modified_resource_has_been_updated() {
        let now = SystemTime::now();
        let mut headers = HeaderMap::new();
        headers.insert(
            IF_MODIFIED_SINCE,
            HeaderValue::from_str(&httpdate::fmt_http_date(now)).unwrap(),
        );

        assert!(!validate_last_modified(
            now + Duration::from_secs(10),
            &headers
        ));
    }

    fn caching(etag: ETag) -> ResponseCaching {
        ResponseCaching::from_parts(
            etag,
            UNIX_EPOCH + Duration::from_secs(1_700_000_000),
            crate::headers::CacheControl::EMPTY,
        )
    }

    fn date(caching: &ResponseCaching, shift: i64) -> HeaderValue {
        let time = if shift >= 0 {
            caching.last_modified + Duration::from_secs(shift as u64)
        } else {
            caching.last_modified - Duration::from_secs(shift.unsigned_abs())
        };
        HeaderValue::from_str(&httpdate::fmt_http_date(time)).unwrap()
    }

    fn evaluate(caching: &ResponseCaching, pairs: &[(&'static str, HeaderValue)]) -> Precondition {
        let mut headers = HeaderMap::new();
        for (name, value) in pairs {
            headers.append(*name, value.clone());
        }
        evaluate_preconditions(&Method::GET, caching, &headers)
    }

    #[test]
    fn it_proceeds_without_preconditions() {
        assert_eq!(
            evaluate(&caching(ETag::weak("a")), &[]),
            Precondition::Proceed
        );
    }

    #[test]
    fn it_matches_if_match_strongly() {
        let strong = caching(ETag::strong("a"));
        let weak = caching(ETag::weak("a"));

        let cases = [
            (&strong, "\"a\"", Precondition::Proceed),
            (&strong, "\"b\", \"a\"", Precondition::Proceed),
            (&strong, "W/\"a\"", Precondition::Failed),
            (&strong, "\"b\"", Precondition::Failed),
            (&weak, "\"a\"", Precondition::Failed),
            (&weak, "W/\"a\"", Precondition::Failed),
            (&weak, "*", Precondition::Proceed),
        ];

        for (caching, if_match, expected) in cases {
            assert_eq!(
                evaluate(caching, &[("if-match", HeaderValue::from_static(if_match))]),
                expected,
                "{if_match}"
            );
        }
    }

    #[test]
    fn it_fails_if_unmodified_since_once_the_file_changed() {
        let caching = caching(ETag::weak("a"));

        assert_eq!(
            evaluate(&caching, &[("if-unmodified-since", date(&caching, -1))]),
            Precondition::Failed
        );
        assert_eq!(
            evaluate(&caching, &[("if-unmodified-since", date(&caching, 0))]),
            Precondition::Proceed
        );
        assert_eq!(
            evaluate(
                &caching,
                &[(
                    "if-unmodified-since",
                    HeaderValue::from_static("not a date")
                )]
            ),
            Precondition::Proceed
        );
    }

    #[test]
    fn it_ignores_if_unmodified_since_next_to_if_match() {
        let caching = caching(ETag::weak("a"));

        assert_eq!(
            evaluate(
                &caching,
                &[
                    ("if-match", HeaderValue::from_static("*")),
                    ("if-unmodified-since", date(&caching, -1)),
                ]
            ),
            Precondition::Proceed
        );
    }

    #[test]
    fn it_fails_before_it_answers_not_modified() {
        let caching = caching(ETag::weak("a"));

        assert_eq!(
            evaluate(
                &caching,
                &[
                    ("if-match", HeaderValue::from_static("\"b\"")),
                    ("if-none-match", HeaderValue::from_static("W/\"a\"")),
                ]
            ),
            Precondition::Failed
        );
    }

    #[test]
    fn it_answers_not_modified_to_if_none_match_any() {
        let caching = caching(ETag::weak("a"));

        assert_eq!(
            evaluate(
                &caching,
                &[("if-none-match", HeaderValue::from_static("*"))]
            ),
            Precondition::NotModified
        );
    }

    #[test]
    fn it_proceeds_for_a_method_other_than_get_or_head() {
        let mut headers = HeaderMap::new();
        headers.insert(IF_MATCH, HeaderValue::from_static("\"b\""));

        assert_eq!(
            evaluate_preconditions(&Method::POST, &caching(ETag::weak("a")), &headers),
            Precondition::Proceed
        );
    }

    #[test]
    fn it_validates_last_modified_when_if_modified_since_missing() {
        let now = SystemTime::now();
        let headers = HeaderMap::new();

        assert!(!validate_last_modified(now, &headers));
    }
}
