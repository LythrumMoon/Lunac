//! Bearer-token authentication for the loopback daemon.
//!
//! The token is generated once per process and printed in the single JSON
//! handshake line. Every HTTP and WebSocket route checks it before doing any
//! work. Comparisons are constant-time to avoid leaking the token through
//! timing differences on the loopback interface.

use sha1::{Digest, Sha1};

/// Generate a 256-bit token encoded as lowercase hex.
pub fn new_token() -> String {
    let mut bytes = [0u8; 32];
    if getrandom::getrandom(&mut bytes).is_err() {
        // getrandom is available on every supported host; this is only a
        // defensive fallback for exotic environments.
        let seed = format!(
            "{}:{}:{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            &bytes as *const _ as usize
        );
        let digest = Sha1::digest(seed.as_bytes());
        bytes[..digest.len()].copy_from_slice(&digest);
        bytes[digest.len()..].fill(0);
    }
    hex(&bytes)
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// Extract the token from an `Authorization: Bearer <token>` header.
///
/// Header names and the `Bearer` scheme are case-insensitive. The returned
/// slice borrows from `headers` and is never printed.
pub fn bearer_token(headers: &str) -> Option<&str> {
    for line in headers.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if !name.trim().eq_ignore_ascii_case("authorization") {
            continue;
        }
        let value = value.trim();
        let (scheme, token) = value.split_once(' ')?;
        if scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() {
            return Some(token.trim());
        }
    }
    None
}

/// Constant-time token check.
pub fn authorized(headers: &str, expected: &str) -> bool {
    let Some(actual) = bearer_token(headers) else {
        return false;
    };
    let a = actual.as_bytes();
    let b = expected.as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_header_is_case_insensitive_and_trimmed() {
        let headers = "Host: 127.0.0.1\r\nAUTHORIZATION:   bearer abc123  \r\n\r\n";
        assert_eq!(bearer_token(headers), Some("abc123"));
        assert!(authorized(headers, "abc123"));
    }

    #[test]
    fn wrong_or_missing_token_is_rejected() {
        assert!(!authorized("Host: x\r\n\r\n", "abc123"));
        assert!(!authorized("Authorization: Basic abc123\r\n", "abc123"));
        assert!(!authorized("Authorization: Bearer abc124\r\n", "abc123"));
    }

    #[test]
    fn generated_tokens_are_hex_and_unique_enough() {
        let a = new_token();
        let b = new_token();
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }
}
