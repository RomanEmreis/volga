//! Utilities and reusable helpers

use crate::error::Error;

pub mod str;

/// Awaits a call running on the blocking pool, putting a panic back where it came from
#[inline]
pub(crate) async fn join_blocking<R>(handle: tokio::task::JoinHandle<R>) -> Result<R, Error> {
    match handle.await {
        Ok(response) => Ok(response),
        Err(err) if err.is_panic() => std::panic::resume_unwind(err.into_panic()),
        // A blocking task is cancelled only when the runtime shuts down before it starts
        Err(err) => Err(Error::server_error(err)),
    }
}

#[cfg(any(feature = "openapi", feature = "static-files"))]
/// Encodes bytes as lowercase hexadecimal.
pub(crate) fn lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }

    out
}

#[cfg(test)]
mod blocking_tests {
    use super::join_blocking;

    #[tokio::test]
    async fn blocking_join_answers_a_cancelled_call_with_a_server_error() {
        let handle = tokio::spawn(std::future::pending::<()>());
        handle.abort();

        let err = join_blocking(handle).await.unwrap_err();
        assert!(err.is_server_error());
    }
}

#[cfg(test)]
#[cfg(any(feature = "openapi", feature = "static-files"))]
mod tests {
    use super::lower_hex;

    #[test]
    fn it_encodes_empty_bytes_as_empty_hex() {
        assert_eq!(lower_hex(&[]), "");
    }

    #[test]
    fn it_encodes_ascii_bytes_as_lower_hex() {
        assert_eq!(lower_hex(b"Volga"), "566f6c6761");
    }

    #[test]
    fn it_encodes_mixed_bytes_as_lower_hex() {
        assert_eq!(lower_hex(&[0x00, 0x0f, 0x10, 0xab, 0xff]), "000f10abff");
    }
}
