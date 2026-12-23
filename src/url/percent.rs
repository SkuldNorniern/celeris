//! Percent-encoding with the URL Standard's encode sets.

/// Which code points an encode set escapes, beyond C0 controls and
/// everything above U+007E.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodeSet {
    extra: &'static str,
    /// `application/x-www-form-urlencoded`: also escape everything not
    /// alphanumeric or `*-._`, and write spaces as `+`.
    form: bool,
}

pub const C0_CONTROL: EncodeSet = EncodeSet { extra: "", form: false };
pub const FRAGMENT: EncodeSet = EncodeSet { extra: " \"<>`", form: false };
pub const QUERY: EncodeSet = EncodeSet { extra: " \"#<>", form: false };
pub const SPECIAL_QUERY: EncodeSet = EncodeSet { extra: " \"#<>'", form: false };
pub const PATH: EncodeSet = EncodeSet { extra: " \"#<>?`{}", form: false };
pub const USERINFO: EncodeSet = EncodeSet { extra: " \"#<>?`{}/:;=@[\\]^|", form: false };
pub const COMPONENT: EncodeSet = EncodeSet { extra: " \"#<>?`{}/:;=@[\\]^|$%&+,", form: false };
pub const FORM_URLENCODED: EncodeSet = EncodeSet { extra: "", form: true };

impl EncodeSet {
    fn escapes(&self, byte: u8) -> bool {
        if self.form {
            return !(byte.is_ascii_alphanumeric() || matches!(byte, b'*' | b'-' | b'.' | b'_'));
        }
        byte < 0x20 || byte > 0x7E || self.extra.as_bytes().contains(&byte)
    }
}

/// UTF-8 encodes `input` and escapes the bytes `set` names as `%XX`.
pub fn percent_encode(input: &str, set: EncodeSet) -> String {
    if !input.bytes().any(|byte| set.escapes(byte)) {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        if set.form && byte == b' ' {
            out.push('+');
        } else if set.escapes(byte) {
            out.push_str(&format!("%{byte:02X}"));
        } else {
            out.push(byte as char);
        }
    }
    out
}

/// Turns `%XX` sequences back into bytes; invalid sequences stay as they are.
pub fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(high * 16 + low);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex(byte: u8) -> Option<u8> {
    (byte as char).to_digit(16).map(|d| d as u8)
}
