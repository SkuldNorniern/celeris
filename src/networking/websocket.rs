//! WebSocket wire protocol (RFC 6455): the opening handshake, frame
//! encoding with client masking, and frame decoding with fragmentation.
//! Sockets built on these run in the client that drives them.

use std::fmt::Write as _;

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// The `Sec-WebSocket-Accept` value for a `Sec-WebSocket-Key`.
pub fn accept_key(key: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, format!("{key}{GUID}").as_bytes());
    base64_encode(digest.as_ref())
}

/// Standard (padded) base64.
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A fresh 16-byte key, base64 encoded, for the handshake.
pub fn new_key() -> String {
    let mut bytes = [0u8; 16];
    let _ = ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes);
    base64_encode(&bytes)
}

/// The client's opening handshake request.
pub fn handshake_request(host: &str, path: &str, key: &str, protocols: &[String], origin: &str) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nOrigin: {origin}\r\n"
    );
    if !protocols.is_empty() {
        let _ = write!(out, "Sec-WebSocket-Protocol: {}\r\n", protocols.join(", "));
    }
    out.push_str("\r\n");
    out
}

/// What the server's handshake response said, once its header block is in.
#[derive(Debug, PartialEq)]
pub struct Handshake {
    pub status: u16,
    pub protocol: String,
}

/// Parses a response header block and checks it against `key`.
pub fn check_handshake(head: &str, key: &str) -> Result<Handshake, String> {
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| "bad status line".to_string())?;
    if status != 101 {
        return Err(format!("handshake refused with status {status}"));
    }
    let (mut accept, mut protocol, mut upgrade) = (None, String::new(), false);
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "sec-websocket-accept" => accept = Some(value.to_string()),
            "sec-websocket-protocol" => protocol = value.to_string(),
            "upgrade" => upgrade = value.eq_ignore_ascii_case("websocket"),
            _ => {}
        }
    }
    if !upgrade {
        return Err("missing Upgrade: websocket".into());
    }
    if accept.as_deref() != Some(accept_key(key).as_str()) {
        return Err("Sec-WebSocket-Accept does not match the key".into());
    }
    Ok(Handshake { status, protocol })
}

/// One complete message after reassembly.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close { code: u16, reason: String },
}

/// A client frame: always masked, as RFC 6455 requires of clients.
pub fn encode_frame(message: &Message, mask: [u8; 4]) -> Vec<u8> {
    let (opcode, payload): (u8, Vec<u8>) = match message {
        Message::Text(text) => (0x1, text.as_bytes().to_vec()),
        Message::Binary(bytes) => (0x2, bytes.clone()),
        Message::Ping(bytes) => (0x9, bytes.clone()),
        Message::Pong(bytes) => (0xA, bytes.clone()),
        Message::Close { code, reason } => {
            let mut body = code.to_be_bytes().to_vec();
            body.extend_from_slice(reason.as_bytes());
            (0x8, body)
        }
    };
    let mut out = vec![0x80 | opcode];
    let len = payload.len();
    if len < 126 {
        out.push(0x80 | len as u8);
    } else if len <= u16::MAX as usize {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    out
}

/// Turns received bytes into messages. Fragmented messages are joined;
/// control frames may arrive between their fragments.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
    /// The opcode and bytes of a data message still missing its last fragment.
    partial: Option<(u8, Vec<u8>)>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next complete message, or `None` if more bytes are needed.
    pub fn next_message(&mut self) -> Result<Option<Message>, String> {
        loop {
            let Some((fin, opcode, payload)) = self.take_frame()? else { return Ok(None) };
            if opcode >= 0x8 {
                if !fin {
                    return Err("fragmented control frame".into());
                }
                return Ok(Some(match opcode {
                    0x8 => {
                        let code = payload.get(..2).map(|c| u16::from_be_bytes([c[0], c[1]])).unwrap_or(1005);
                        let reason = String::from_utf8_lossy(payload.get(2..).unwrap_or(&[])).into_owned();
                        Message::Close { code, reason }
                    }
                    0x9 => Message::Ping(payload),
                    0xA => Message::Pong(payload),
                    _ => return Err(format!("unknown opcode {opcode:#x}")),
                }));
            }
            let (opcode, mut bytes) = match (opcode, self.partial.take()) {
                (0x0, Some(partial)) => partial,
                (0x0, None) => return Err("continuation without a message".into()),
                (op, Some(_)) => return Err(format!("new message (opcode {op:#x}) before the last fragment")),
                (op, None) => (op, Vec::new()),
            };
            bytes.extend_from_slice(&payload);
            if !fin {
                self.partial = Some((opcode, bytes));
                continue;
            }
            return Ok(Some(match opcode {
                0x1 => Message::Text(String::from_utf8(bytes).map_err(|_| "invalid UTF-8 in text message")?),
                _ => Message::Binary(bytes),
            }));
        }
    }

    /// One frame's (fin, opcode, unmasked payload), if the buffer holds it all.
    fn take_frame(&mut self) -> Result<Option<(bool, u8, Vec<u8>)>, String> {
        if self.buf.len() < 2 {
            return Ok(None);
        }
        let fin = self.buf[0] & 0x80 != 0;
        let opcode = self.buf[0] & 0x0F;
        let masked = self.buf[1] & 0x80 != 0;
        let (len, mut at) = match self.buf[1] & 0x7F {
            126 => {
                if self.buf.len() < 4 {
                    return Ok(None);
                }
                (u64::from(u16::from_be_bytes([self.buf[2], self.buf[3]])), 4)
            }
            127 => {
                if self.buf.len() < 10 {
                    return Ok(None);
                }
                let mut b = [0u8; 8];
                b.copy_from_slice(&self.buf[2..10]);
                (u64::from_be_bytes(b), 10)
            }
            n => (u64::from(n), 2),
        };
        let mask = if masked {
            if self.buf.len() < at + 4 {
                return Ok(None);
            }
            at += 4;
            Some([self.buf[at - 4], self.buf[at - 3], self.buf[at - 2], self.buf[at - 1]])
        } else {
            None
        };
        let len = usize::try_from(len).map_err(|_| "frame too large")?;
        if self.buf.len() < at + len {
            return Ok(None);
        }
        let mut payload = self.buf[at..at + len].to_vec();
        if let Some(mask) = mask {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        self.buf.drain(..at + len);
        Ok(Some((fin, opcode, payload)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_key_matches_the_rfc_example() {
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    #[test]
    fn client_frames_are_masked_and_decode_back() {
        let frame = encode_frame(&Message::Text("hello".into()), [1, 2, 3, 4]);
        assert_eq!(frame[1] & 0x80, 0x80);
        assert_ne!(&frame[6..], b"hello");
        // A server would send the same text unmasked.
        let mut server = vec![0x81, 5];
        server.extend_from_slice(b"hello");
        let mut decoder = Decoder::default();
        decoder.push(&server);
        assert_eq!(decoder.next_message().unwrap(), Some(Message::Text("hello".into())));
        decoder.push(&frame);
        assert_eq!(decoder.next_message().unwrap(), Some(Message::Text("hello".into())));
    }

    #[test]
    fn long_payloads_use_the_16_and_64_bit_lengths() {
        for size in [125usize, 126, 65_535, 65_536] {
            let bytes = vec![7u8; size];
            let frame = encode_frame(&Message::Binary(bytes.clone()), [9, 9, 9, 9]);
            let mut decoder = Decoder::default();
            decoder.push(&frame);
            assert_eq!(decoder.next_message().unwrap(), Some(Message::Binary(bytes)), "size {size}");
        }
    }

    #[test]
    fn fragments_join_and_control_frames_may_interleave() {
        let mut decoder = Decoder::default();
        decoder.push(&[0x01, 0x03, b'a', b'b', b'c']);
        decoder.push(&[0x89, 0x00]);
        assert_eq!(decoder.next_message().unwrap(), Some(Message::Ping(vec![])));
        decoder.push(&[0x80, 0x02, b'd', b'e']);
        assert_eq!(decoder.next_message().unwrap(), Some(Message::Text("abcde".into())));
    }

    #[test]
    fn partial_frames_wait_for_more_bytes() {
        let mut decoder = Decoder::default();
        decoder.push(&[0x82, 0x05, b'h']);
        assert_eq!(decoder.next_message().unwrap(), None);
        decoder.push(b"ello");
        assert_eq!(decoder.next_message().unwrap(), Some(Message::Binary(b"hello".to_vec())));
    }

    #[test]
    fn close_frames_carry_code_and_reason() {
        let mut decoder = Decoder::default();
        decoder.push(&[0x88, 0x05, 0x03, 0xE8, b'b', b'y', b'e']);
        assert_eq!(decoder.next_message().unwrap(), Some(Message::Close { code: 1000, reason: "bye".into() }));
    }

    #[test]
    fn handshake_checks_the_accept_header() {
        let key = "dGhlIHNhbXBsZSBub25jZQ==";
        let head = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\nSec-WebSocket-Protocol: chat\r\n";
        assert_eq!(check_handshake(head, key).unwrap(), Handshake { status: 101, protocol: "chat".into() });
        assert!(check_handshake(&head.replace("s3pP", "xxxx"), key).is_err());
        assert!(check_handshake("HTTP/1.1 403 Forbidden\r\n", key).is_err());
    }
}
