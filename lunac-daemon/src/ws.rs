//! Minimal RFC 6455 server-side WebSocket support.
//!
//! EM-01 only needs one route (`/ws/events`) and a tiny event stream, so this
//! module deliberately avoids a framework: it validates the upgrade request,
//! computes the RFC 6455 accept key, decodes masked client frames and encodes
//! server frames. All of it is testable without a network.

use std::io::{self, Read};
use std::net::TcpStream;

use base64::Engine as _;
use sha1::{Digest, Sha1};

/// Case-insensitive HTTP header lookup (first matching line wins).
pub fn header_value<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    for line in headers.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case(name) {
            return Some(value.trim());
        }
    }
    None
}

/// True when the request carries a valid WebSocket upgrade pair.
pub fn is_upgrade(headers: &str) -> bool {
    let upgrade_ok = header_value(headers, "upgrade")
        .map(|v| v.eq_ignore_ascii_case("websocket"))
        .unwrap_or(false);
    let connection_ok = header_value(headers, "connection")
        .map(|v| v.split(',').any(|part| part.trim().eq_ignore_ascii_case("upgrade")))
        .unwrap_or(false);
    upgrade_ok && connection_ok && header_value(headers, "sec-websocket-key").is_some()
}

/// RFC 6455 section 4.2.2 accept key.
pub fn accept_for(key: &str) -> String {
    const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    let mut hasher = Sha1::new();
    hasher.update(key.trim().as_bytes());
    hasher.update(GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(hasher.finalize())
}

/// Complete `101 Switching Protocols` response.
pub fn handshake_response(accept: &str) -> String {
    format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         \r\n"
    )
}

/// Server-to-client text frame (unmasked).
pub fn text_frame(payload: &str) -> Vec<u8> {
    frame(0x1, payload.as_bytes())
}

/// Server-to-client pong frame (unmasked).
pub fn pong_frame(payload: &[u8]) -> Vec<u8> {
    frame(0xA, payload)
}

/// Server-to-client close frame.
pub fn close_frame() -> Vec<u8> {
    frame(0x8, &[])
}

fn frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    out.push(0x80 | opcode);
    if payload.len() < 126 {
        out.push(payload.len() as u8);
    } else if payload.len() <= u16::MAX as usize {
        out.push(126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

/// Read one client frame, unmasking it. Returns `Ok(None)` on a clean EOF.
pub fn read_client_frame(stream: &mut TcpStream) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 2];
    match stream.read_exact(&mut head) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let opcode = head[0] & 0x0f;
    let masked = head[1] & 0x80 != 0;
    let mut len = u64::from(head[1] & 0x7f);
    if len == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext)?;
        len = u64::from(u16::from_be_bytes(ext));
    } else if len == 127 {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext)?;
        len = u64::from_be_bytes(ext);
    }
    if len > 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "websocket frame too large"));
    }
    let mut mask = [0u8; 4];
    if masked {
        stream.read_exact(&mut mask)?;
    }
    let mut payload = vec![0u8; len as usize];
    stream.read_exact(&mut payload)?;
    if masked {
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    Ok(Some((opcode, payload)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc_example_accept_key() {
        assert_eq!(
            accept_for("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn upgrade_requires_all_three_headers() {
        let good = "Host: x\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Key: abc\r\n";
        assert!(is_upgrade(good));
        assert!(!is_upgrade("Upgrade: websocket\r\nSec-WebSocket-Key: abc\r\n"));
        assert!(!is_upgrade("Upgrade: websocket\r\nConnection: Upgrade\r\n"));
    }

    #[test]
    fn handshake_response_contains_accept() {
        let response = handshake_response("abc=");
        assert!(response.starts_with("HTTP/1.1 101 Switching Protocols\r\n"));
        assert!(response.contains("Sec-WebSocket-Accept: abc=\r\n"));
    }

    #[test]
    fn text_frame_layouts_are_valid() {
        assert_eq!(text_frame("hi"), vec![0x81, 0x02, b'h', b'i']);
        let long = "x".repeat(130);
        let encoded = text_frame(&long);
        assert_eq!(encoded[0], 0x81);
        assert_eq!(encoded[1], 126);
        assert_eq!(&encoded[2..4], &[0, 130]);
        assert_eq!(encoded.len(), 4 + 130);
    }
}
