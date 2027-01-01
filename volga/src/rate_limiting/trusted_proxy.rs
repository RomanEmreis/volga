//! Reverse proxies trusted to report the client's IP address

use std::{collections::HashMap, net::IpAddr};

/// The trusted proxies by address, with the header each of them writes
pub(crate) type TrustedProxies = HashMap<IpAddr, ForwardedHeader>;

/// The header in which a proxy reports the address it received a request from
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ForwardedHeader {
    /// `X-Forwarded-For`
    XForwardedFor,
    /// `Forwarded` (RFC 7239)
    Forwarded,
}

/// A reverse proxy trusted to report the client's IP address, and the header it uses.
///
/// An IP address converts into a proxy that writes `X-Forwarded-For`.
///
/// # Example
/// ```no_run
/// use volga::{App, rate_limiting::TrustedProxy};
///
/// let app = App::new().with_trusted_proxies([
///     TrustedProxy::x_forwarded_for([10, 0, 0, 1]),
///     TrustedProxy::forwarded([10, 0, 0, 2]),
/// ]);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrustedProxy {
    pub(super) ip: IpAddr,
    pub(super) header: ForwardedHeader,
}

impl TrustedProxy {
    /// Creates a proxy that writes `X-Forwarded-For`
    #[inline]
    pub fn x_forwarded_for(ip: impl Into<IpAddr>) -> Self {
        Self {
            ip: ip.into(),
            header: ForwardedHeader::XForwardedFor,
        }
    }

    /// Creates a proxy that writes `Forwarded` ([RFC 7239](https://datatracker.ietf.org/doc/html/rfc7239))
    #[inline]
    pub fn forwarded(ip: impl Into<IpAddr>) -> Self {
        Self {
            ip: ip.into(),
            header: ForwardedHeader::Forwarded,
        }
    }
}

impl<T: Into<IpAddr>> From<T> for TrustedProxy {
    #[inline]
    fn from(ip: T) -> Self {
        Self::x_forwarded_for(ip)
    }
}
