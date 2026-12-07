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

/// Parse one complete client frame from a growing buffer.
///
/// The caller may feed partial reads; an incomplete frame returns `Ok(None)`
/// and stays buffered. This is what keeps a read timeout from swallowing the
/// first half of a WebSocket frame (and with it a user's keystroke).
fn parse_client_frame(buffer: &mut Vec<u8>) -> io::Result<Option<(u8, Vec<u8>)>> {
    if buffer.len() < 2 {
        return Ok(None);
    }
    let opcode = buffer[0] & 0x0f;
    let masked = buffer[1] & 0x80 != 0;
    let mut header_len = 2usize;
    let mut len = u64::from(buffer[1] & 0x7f);
    if len == 126 {
        if buffer.len() < 4 {
            return Ok(None);
        }
        len = u64::from(u16::from_be_bytes([buffer[2], buffer[3]]));
        header_len = 4;
    } else if len == 127 {
        if buffer.len() < 10 {
            return Ok(None);
        }
        len = u64::from_be_bytes([
            buffer[2], buffer[3], buffer[4], buffer[5], buffer[6], buffer[7], buffer[8], buffer[9],
        ]);
        header_len = 10;
    }
    if len > 1024 * 1024 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "websocket frame too large"));
    }
    let mask_len = if masked { 4 } else { 0 };
    let total = header_len + mask_len + len as usize;
    if buffer.len() < total {
        return Ok(None);
    }
    let mask_start = header_len;
    let payload_start = header_len + mask_len;
    let mut payload = buffer[payload_start..total].to_vec();
    if masked {
        let mask = [
            buffer[mask_start],
            buffer[mask_start + 1],
            buffer[mask_start + 2],
            buffer[mask_start + 3],
        ];
        for (index, byte) in payload.iter_mut().enumerate() {
            *byte ^= mask[index % 4];
        }
    }
    buffer.drain(..total);
    Ok(Some((opcode, payload)))
}

/// Read one client frame without losing a partially received frame.
///
/// Terminal keystrokes arrive as tiny masked text frames, but a timed read can
/// split one across two `read` calls. Keep the unfinished bytes in `buffer`
/// for the next poll instead of dropping input.
pub fn read_client_frame_buffered(
    stream: &mut TcpStream,
    buffer: &mut Vec<u8>,
) -> io::Result<Option<(u8, Vec<u8>)>> {
    if let Some(frame) = parse_client_frame(buffer)? {
        return Ok(Some(frame));
    }
    let mut chunk = [0u8; 4096];
    match stream.read(&mut chunk) {
        Ok(0) => Ok(None),
        Ok(read) => {
            buffer.extend_from_slice(&chunk[..read]);
            parse_client_frame(buffer)
        }
        Err(error) => Err(error),
    }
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

    #[test]
    fn buffered_parser_waits_for_a_split_frame_then_unmasks_it() {
        // A masked client text frame: "中文".
        let payload = "中文".as_bytes();
        let mask = [0x12, 0x34, 0x56, 0x78];
        let mut frame = vec![0x81, 0x80 | payload.len() as u8];
        frame.extend_from_slice(&mask);
        frame.extend(
            payload
                .iter()
                .enumerate()
                .map(|(index, byte)| byte ^ mask[index % 4]),
        );

        let mut buffer = frame[..3].to_vec();
        assert!(parse_client_frame(&mut buffer).unwrap_or(None).is_none());
        buffer.extend_from_slice(&frame[3..]);
        let (opcode, decoded) = parse_client_frame(&mut buffer)
            .unwrap_or(None)
            .expect("complete frame should parse");
        assert_eq!(opcode, 0x1);
        assert_eq!(String::from_utf8(decoded).unwrap_or_default(), "中文");
        assert!(buffer.is_empty());
    }
}
