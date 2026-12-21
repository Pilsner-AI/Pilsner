//! Binary host-route envelopes interoperable with Paseo's host-route codec.

pub const HOST_ROUTE_OPCODE: u8 = 0x30;
pub const MAX_HOST_ROUTE_ID_BYTES: usize = 256;
pub const MAX_HOST_ROUTE_HEADER_BYTES: usize = PREFIX_BYTES + MAX_HOST_ROUTE_ID_BYTES;

/// Logical channel limit, allowing up to six bytes of JSON expansion per byte.
pub const MAX_HOST_CHANNEL_FRAME_BYTES: usize =
    (32 * 1024 * 1024 - MAX_HOST_ROUTE_HEADER_BYTES) / 6;
pub const MAX_ROUTED_PAYLOAD_BYTES: usize = 100 * 1024 * 1024 - MAX_HOST_ROUTE_HEADER_BYTES;

const PREFIX_BYTES: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Frame<'a> {
    pub route_id: &'a str,
    pub payload: &'a [u8],
}

/// Wrap a frame without re-encoding or interpreting its payload.
pub fn encode(route_id: &str, payload: &[u8]) -> Option<Vec<u8>> {
    let id_len = route_id.len();
    if id_len == 0 || id_len > MAX_HOST_ROUTE_ID_BYTES || payload.len() > MAX_ROUTED_PAYLOAD_BYTES {
        return None;
    }

    let mut frame = Vec::with_capacity(PREFIX_BYTES + id_len + payload.len());
    frame.push(HOST_ROUTE_OPCODE);
    frame.extend_from_slice(&(id_len as u16).to_be_bytes());
    frame.extend_from_slice(route_id.as_bytes());
    frame.extend_from_slice(payload);
    Some(frame)
}

/// Read one envelope and borrow its UTF-8 ID and opaque payload from the input.
pub fn decode(bytes: &[u8]) -> Option<Frame<'_>> {
    let [HOST_ROUTE_OPCODE, high, low, tail @ ..] = bytes else {
        return None;
    };
    let length = usize::from(u16::from_be_bytes([*high, *low]));
    if length == 0 || length > MAX_HOST_ROUTE_ID_BYTES {
        return None;
    }
    let (id, payload) = tail.split_at_checked(length)?;
    if payload.len() > MAX_ROUTED_PAYLOAD_BYTES {
        return None;
    }

    let route_id = std::str::from_utf8(id).ok()?;
    // TextDecoder defaults to consuming one leading UTF-8 BOM.
    let route_id = route_id.strip_prefix('\u{feff}').unwrap_or(route_id);
    Some(Frame { route_id, payload })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_big_endian_utf8_byte_length_and_borrows_a_subview() {
        let frame = encode("a\u{e9}", &[0xff, 0x00]).unwrap();
        assert_eq!(frame, [0x30, 0, 3, b'a', 0xc3, 0xa9, 0xff, 0x00]);
        let guarded = [[0x7f].as_slice(), &frame, &[0x7d]].concat();
        let subview = &guarded[1..guarded.len() - 1];
        let decoded = decode(subview).unwrap();
        assert_eq!(decoded.route_id, "a\u{e9}");
        assert_eq!(decoded.payload, &[0xff, 0x00]);
        assert_eq!(decoded.route_id.as_ptr(), subview[3..].as_ptr());
        assert_eq!(decoded.payload.as_ptr(), subview[6..].as_ptr());
    }

    #[test]
    fn validates_wire_lengths_opcode_and_utf8() {
        for invalid in [
            &[][..],
            &[0x31, 0, 1, b'a'],
            &[0x30],
            &[0x30, 0],
            &[0x30, 0, 0],
            &[0x30, 0, 1],
            &[0x30, 0, 2, b'a'],
            &[0x30, 1, 1, b'a'],
            &[0x30, 0, 1, 0xff],
            &[0x30, 0, 1, 0xc3, 0xa9],
            &[0x30, 0, 3, 0xed, 0xa0, 0x80],
        ] {
            assert!(decode(invalid).is_none(), "{invalid:x?}");
        }
        assert!(encode("", &[]).is_none());
        let id = "\u{e9}".repeat(MAX_HOST_ROUTE_ID_BYTES / 2);
        let frame = encode(&id, &[]).unwrap();
        assert_eq!(&frame[..3], &[0x30, 1, 0]);
        assert_eq!(decode(&frame).unwrap().route_id, id);
        assert!(encode(&(id + "x"), &[]).is_none());
    }

    #[test]
    fn consumes_one_leading_bom_and_keeps_enclosed_frames_opaque() {
        let inner = encode("inner", &[0xff, HOST_ROUTE_OPCODE]).unwrap();
        for (id, expected) in [
            ("\u{feff}", ""),
            ("\u{feff}\u{feff}outer", "\u{feff}outer"),
            ("outer\u{feff}", "outer\u{feff}"),
            ("\0outer", "\0outer"),
        ] {
            let outer = encode(id, &inner).unwrap();
            let frame = decode(&outer).unwrap();
            assert_eq!(frame.route_id, expected);
            assert_eq!(frame.payload, inner);
            assert_eq!(frame.payload.as_ptr(), outer[3 + id.len()..].as_ptr());
        }
    }

    #[test]
    fn checks_the_codec_payload_limit_independently_of_id_length() {
        let mut at_limit = encode("x", &[]).unwrap();
        at_limit.resize(PREFIX_BYTES + 1 + MAX_ROUTED_PAYLOAD_BYTES + 1, 0);
        assert!(decode(&at_limit).is_none());
        let payload = &at_limit[PREFIX_BYTES + 1..];
        assert!(encode("x", payload).is_none());
        let frame = decode(&at_limit[..at_limit.len() - 1]).unwrap();
        assert_eq!(frame.payload.len(), MAX_ROUTED_PAYLOAD_BYTES);
        assert!(encode("x", frame.payload).is_some());
    }
}
