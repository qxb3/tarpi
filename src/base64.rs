//! Base64 without an extra crate: RFC 4648 encoding, and decoding that
//! also accepts URL-safe alphabets, missing padding and whitespace.
//!
//! Used by clipboard OSC 52, PNG character-card chunks, image data URIs and
//! the Kitty graphics protocol, so all of them agree on one implementation.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        out.push(ALPHABET[(n >> 18) as usize & 63] as char);
        out.push(ALPHABET[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            ALPHABET[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            ALPHABET[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Decode a base64 payload (standard or URL-safe, whitespace ignored).
pub fn decode(input: &str) -> Option<Vec<u8>> {
    let mut vals: Vec<u8> = Vec::with_capacity(input.len() * 3 / 4);
    let mut pad = 0usize;
    for b in input.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => {
                pad += 1;
                continue;
            }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        };
        if pad > 0 {
            return None;
        }
        vals.push(v);
    }
    if vals.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    let mut i = 0;
    while i + 3 < vals.len() {
        let n = (vals[i] as u32) << 18
            | (vals[i + 1] as u32) << 12
            | (vals[i + 2] as u32) << 6
            | vals[i + 3] as u32;
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
        i += 4;
    }
    match vals.len() - i {
        2 => {
            let n = (vals[i] as u32) << 18 | (vals[i + 1] as u32) << 12;
            out.push((n >> 16) as u8);
        }
        3 => {
            let n = (vals[i] as u32) << 18 | (vals[i + 1] as u32) << 12 | (vals[i + 2] as u32) << 6;
            out.push((n >> 16) as u8);
            out.push((n >> 8) as u8);
        }
        _ => {}
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{decode, encode};

    #[test]
    fn encode_matches_rfc4648() {
        assert_eq!(encode(b""), "");
        assert_eq!(encode(b"f"), "Zg==");
        assert_eq!(encode(b"fo"), "Zm8=");
        assert_eq!(encode(b"foo"), "Zm9v");
        assert_eq!(encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn round_trips_with_and_without_padding() {
        for data in [&b""[..], b"a", b"ab", b"abc", b"hello world"] {
            let enc = encode(data);
            assert_eq!(decode(&enc).unwrap(), data);
        }
        assert_eq!(decode("aGVsbG8gd29ybGQ").unwrap(), b"hello world");
        assert_eq!(decode("aGVs\nbG8g d29ybGQ=").unwrap(), b"hello world");
        assert_eq!(decode("_-7dzA").unwrap(), vec![0xff, 0xee, 0xdd, 0xcc]);
    }
}
