//! The `Host` header of a request: how many a request carries and whether a value is one,
//! as RFC 9112 Section 3.2 has a server check it

use hyper::{HeaderMap, header::HOST, header::HeaderValue};

#[cfg(feature = "http1")]
use hyper::{Uri, Version};

/// The `Host` headers of a request
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostHeader<'a> {
    /// No `Host` header
    Missing,
    /// Exactly one `Host` header
    One(&'a HeaderValue),
    /// More than one `Host` header
    Repeated,
}

impl<'a> HostHeader<'a> {
    /// Reads the `Host` headers of `headers`, without copying any of them
    #[inline]
    pub(crate) fn of(headers: &'a HeaderMap) -> Self {
        let mut hosts = headers.get_all(HOST).iter();
        match (hosts.next(), hosts.next()) {
            (None, _) => Self::Missing,
            (Some(host), None) => Self::One(host),
            (Some(_), Some(_)) => Self::Repeated,
        }
    }
}

/// Bytes that may stand in `uri-host [ ":" port ]` (RFC 3986 Section 3.2.2): unreserved, `%`,
/// sub-delims, `:` and the brackets of an IP literal
static HOST_BYTES: [bool; 256] = {
    let mut table = [false; 256];
    let mut i = 0;
    while i < table.len() {
        table[i] = (i as u8).is_ascii_alphanumeric();
        i += 1;
    }
    let other = b"-._~%!$&'()*+,;=:[]";
    let mut i = 0;
    while i < other.len() {
        table[other[i] as usize] = true;
        i += 1;
    }
    table
};

/// Whether `value` is a `Host` value an `http` or `https` URI can have: not empty, and made
/// of the bytes of `uri-host [ ":" port ]` only.
///
/// This rejects a userinfo, a path, a query or a fragment, whitespace and anything that is not
/// ASCII. As in Go's `net/http` and in ntex, the bytes are checked and the grammar is not, so
/// the brackets of an IP literal and the digits of a port are left to whoever reads the value.
#[inline]
pub(crate) fn is_valid_host(value: &[u8]) -> bool {
    !value.is_empty() && value.iter().all(|&b| HOST_BYTES[usize::from(b)])
}

/// Why an HTTP/1.x request is refused with `400` for its `Host` header
#[cfg(feature = "http1")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostError {
    /// An HTTP/1.1 request has no `Host` header
    Missing,
    /// A request has more than one `Host` header
    Repeated,
    /// The `Host` header is empty or not `uri-host [ ":" port ]`, and the target names no
    /// authority of its own
    Invalid,
}

#[cfg(feature = "http1")]
impl HostError {
    /// The text of the `400` that answers the request
    #[inline]
    pub(crate) const fn message(self) -> &'static str {
        match self {
            Self::Missing => "Missing Host header.",
            Self::Repeated => "Multiple Host headers.",
            Self::Invalid => "Invalid Host header.",
        }
    }
}

/// Checks the `Host` header of a request against RFC 9112 Section 3.2: an HTTP/1.1 request
/// carries one, no request carries more than one, and its value is `uri-host [ ":" port ]`.
///
/// The value is not checked when the target is in absolute or authority form: the authority
/// of the target is the one the request is addressed to, and its `Host` is ignored
/// (Section 3.2.2). An HTTP/1.0 request may come without `Host`. HTTP/2 and later carry the
/// authority as a pseudo-header, which hyper puts into the URI, so they are not checked.
#[cfg(feature = "http1")]
#[inline]
pub(crate) fn check_host(
    version: Version,
    uri: &Uri,
    headers: &HeaderMap,
) -> Result<(), HostError> {
    if version >= Version::HTTP_2 {
        return Ok(());
    }

    match HostHeader::of(headers) {
        HostHeader::Missing if version == Version::HTTP_11 => Err(HostError::Missing),
        HostHeader::Missing => Ok(()),
        HostHeader::Repeated => Err(HostError::Repeated),
        HostHeader::One(host) if uri.authority().is_some() || is_valid_host(host.as_bytes()) => {
            Ok(())
        }
        HostHeader::One(_) => Err(HostError::Invalid),
    }
}

#[cfg(test)]
mod tests {
    use super::{HostHeader, is_valid_host};
    use hyper::{HeaderMap, header::HOST, header::HeaderValue};

    fn headers(hosts: &[&'static str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for host in hosts {
            headers.append(HOST, HeaderValue::from_static(host));
        }
        headers
    }

    #[test]
    fn it_counts_host_headers() {
        assert_eq!(HostHeader::of(&headers(&[])), HostHeader::Missing);
        assert_eq!(
            HostHeader::of(&headers(&["example.com"])),
            HostHeader::One(&HeaderValue::from_static("example.com"))
        );
        assert_eq!(
            HostHeader::of(&headers(&["example.com", "example.com"])),
            HostHeader::Repeated
        );
    }

    #[test]
    fn it_accepts_the_bytes_of_a_host() {
        for host in [
            "localhost",
            "localhost:",
            "example.com",
            "Example.COM.:8443",
            "127.0.0.1:3000",
            "[::1]",
            "[::1]:8080",
            "[fe80::1%25eth0]",
            "[v1.fe80::a+en1]",
            "xn--bcher-kva.example",
            "my_host~1",
            "a%20b",
        ] {
            assert!(is_valid_host(host.as_bytes()), "{host:?}");
        }
    }

    #[test]
    fn it_refuses_what_no_host_is_made_of() {
        for host in [
            "",
            "a b",
            "user@example.com",
            "example.com/",
            "example.com?",
            "example.com#",
            "\"example.com\"",
            "example.com\t",
            "ex\u{e4}mple.com",
        ] {
            assert!(!is_valid_host(host.as_bytes()), "{host:?}");
        }
    }

    #[cfg(feature = "http1")]
    mod http1 {
        use super::headers;
        use crate::app::host::{HostError, check_host};
        use hyper::{Uri, Version};

        fn check(version: Version, target: &str, hosts: &[&'static str]) -> Result<(), HostError> {
            let uri: Uri = target.parse().unwrap();
            check_host(version, &uri, &headers(hosts))
        }

        #[test]
        fn it_accepts_one_valid_host() {
            assert_eq!(check(Version::HTTP_11, "/ping", &["localhost"]), Ok(()));
            assert_eq!(
                check(Version::HTTP_11, "/ping", &["example.com:8080"]),
                Ok(())
            );
            assert_eq!(check(Version::HTTP_10, "/ping", &["127.0.0.1"]), Ok(()));
        }

        #[test]
        fn it_refuses_http11_without_host() {
            assert_eq!(
                check(Version::HTTP_11, "/ping", &[]),
                Err(HostError::Missing)
            );
            assert_eq!(
                check(Version::HTTP_11, "http://example.com/ping", &[]),
                Err(HostError::Missing)
            );
        }

        #[test]
        fn it_accepts_http10_without_host() {
            assert_eq!(check(Version::HTTP_10, "/ping", &[]), Ok(()));
        }

        #[test]
        fn it_refuses_repeated_host() {
            let hosts = &["example.com", "example.com"];
            assert_eq!(
                check(Version::HTTP_11, "/ping", hosts),
                Err(HostError::Repeated)
            );
            assert_eq!(
                check(Version::HTTP_10, "/ping", hosts),
                Err(HostError::Repeated)
            );
            assert_eq!(
                check(Version::HTTP_11, "http://example.com/ping", hosts),
                Err(HostError::Repeated)
            );
        }

        #[test]
        fn it_refuses_empty_or_invalid_host_in_origin_form() {
            for host in ["", "a b", "user@example.com", "example.com/path"] {
                assert_eq!(
                    check(Version::HTTP_11, "/ping", &[host]),
                    Err(HostError::Invalid),
                    "{host:?}"
                );
            }
        }

        #[test]
        fn it_ignores_host_value_when_target_names_authority() {
            assert_eq!(
                check(Version::HTTP_11, "http://example.com/ping", &[""]),
                Ok(())
            );
            assert_eq!(check(Version::HTTP_11, "example.com:443", &["a b"]), Ok(()));
        }

        #[test]
        fn it_does_not_check_http2() {
            assert_eq!(check(Version::HTTP_2, "/ping", &[]), Ok(()));
            assert_eq!(check(Version::HTTP_2, "/ping", &["a", "b"]), Ok(()));
        }
    }
}
