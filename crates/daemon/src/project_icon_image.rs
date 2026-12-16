//! Bounded raster validation for repository and uploaded project icons.
//! SVG is intentionally unsupported without a passive SVG sanitizer.
use crate::inline_images::validate_bytes;
use image::{ImageFormat, guess_format};

const CUSTOM_LIMIT: usize = 512 * 1024;
const AUTO_LIMIT: usize = 32 * 1024;
const MAX_SIDE: u32 = 1024;
const MAX_FRAMES: u32 = 16;
const MAX_FRAME_PIXELS: u32 = 4 * 1024 * 1024;
const PNG: &str = "image/png";

pub(crate) fn validate(bytes: &[u8], automatic: bool) -> Option<&'static str> {
    let limit = if automatic { AUTO_LIMIT } else { CUSTOM_LIMIT };
    if bytes.is_empty() || bytes.len() > limit {
        return None;
    }
    if bytes.starts_with(b"\0\0\x01\0") {
        ico(bytes)?;
        return Some("image/x-icon");
    }
    let mime = match guess_format(bytes).ok()? {
        ImageFormat::Png => {
            png(bytes)?;
            PNG
        }
        ImageFormat::Jpeg => {
            jpeg(bytes)?;
            "image/jpeg"
        }
        ImageFormat::Gif => {
            gif(bytes)?;
            "image/gif"
        }
        ImageFormat::WebP => {
            webp(bytes)?;
            "image/webp"
        }
        _ => return None,
    };
    validate_bytes(bytes, mime).ok()?;
    Some(mime)
}

fn square(width: u32, height: u32) -> Option<u32> {
    (width != 0 && width == height && width <= MAX_SIDE).then_some(width)
}

fn le16(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?).into())
}

fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn png(bytes: &[u8]) -> Option<u32> {
    let mut rest = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    if rest.get(..8)? != b"\0\0\0\x0dIHDR" {
        return None;
    }
    let side = square(be32(rest, 8)?, be32(rest, 12)?)?;
    loop {
        let len = be32(rest, 0)? as usize;
        let end = 8usize.checked_add(len)?;
        let chunk = rest.get(4..end)?;
        let crc = be32(rest, end)?;
        if crc != png_crc(chunk) {
            return None;
        }
        rest = rest.get(end + 4..)?;
        match &chunk[..4] {
            b"acTL" | b"fcTL" | b"fdAT" => return None,
            b"IEND" => return (len == 0 && rest.is_empty()).then_some(side),
            _ => {}
        }
    }
}

fn png_crc(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < table.len() {
            let mut crc = i as u32;
            let mut bit = 0;
            while bit < 8 {
                crc = (crc >> 1) ^ if crc & 1 == 0 { 0 } else { 0xedb8_8320 };
                bit += 1;
            }
            table[i] = crc;
            i += 1;
        }
        table
    };
    !bytes.iter().fold(u32::MAX, |crc, byte| {
        (crc >> 8) ^ TABLE[((crc as u8) ^ byte) as usize]
    })
}

fn jpeg(bytes: &[u8]) -> Option<()> {
    // Walk the segments and entropy delimiters: a marker-like suffix alone is
    // insufficient, because the JPEG decoder tolerates some premature EOFs.
    let mut offset = 2;
    let mut size = None;
    let mut scans = 0;
    loop {
        if bytes.get(offset) != Some(&0xff) {
            return None;
        }
        while bytes.get(offset) == Some(&0xff) {
            offset += 1;
        }
        let marker = *bytes.get(offset)?;
        offset += 1;
        match marker {
            0xd9 => return (size.is_some() && scans > 0 && offset == bytes.len()).then_some(()),
            0x00 | 0x01 | 0xd0..=0xd8 => return None,
            _ => {}
        }
        let len = u16::from_be_bytes(bytes.get(offset..offset + 2)?.try_into().ok()?) as usize;
        if len < 2 {
            return None;
        }
        let content = bytes.get(offset + 2..offset + len)?;
        offset += len;
        match marker {
            0xc0..=0xc2 => {
                if size.is_some() {
                    return None;
                }
                let height = u16::from_be_bytes(content.get(1..3)?.try_into().ok()?);
                let width = u16::from_be_bytes(content.get(3..5)?.try_into().ok()?);
                size = Some(square(width.into(), height.into())?);
            }
            0xda => {
                scans += 1;
                if size.is_none() || scans > MAX_FRAMES {
                    return None;
                }
                let start = offset;
                loop {
                    let marker_at =
                        offset + bytes.get(offset..)?.iter().position(|b| *b == 0xff)?;
                    let mut next = marker_at + 1;
                    while bytes.get(next) == Some(&0xff) {
                        next += 1;
                    }
                    if matches!(bytes.get(next)?, 0x00 | 0xd0..=0xd7) {
                        offset = next + 1;
                    } else if marker_at > start {
                        offset = marker_at;
                        break;
                    } else {
                        return None;
                    }
                }
            }
            _ => {}
        }
    }
}

fn gif(bytes: &[u8]) -> Option<()> {
    let side = square(le16(bytes, 6)?, le16(bytes, 8)?)?;
    let mut offset = 13 + gif_palette(*bytes.get(10)?);
    let mut frames = 0;
    loop {
        match *bytes.get(offset)? {
            0x3b => return (frames > 0 && offset + 1 == bytes.len()).then_some(()),
            0x21 => offset = gif_blocks(bytes, offset + 2)?,
            0x2c => {
                let left = le16(bytes, offset + 1)?;
                let top = le16(bytes, offset + 3)?;
                let width = le16(bytes, offset + 5)?;
                let height = le16(bytes, offset + 7)?;
                frames += 1;
                if width == 0
                    || height == 0
                    || left + width > side
                    || top + height > side
                    || frames > MAX_FRAMES.min(MAX_FRAME_PIXELS / (side * side))
                {
                    return None;
                }
                let palette = gif_palette(*bytes.get(offset + 9)?);
                offset = gif_blocks(bytes, offset + 11 + palette)?;
            }
            _ => return None,
        }
    }
}

fn gif_palette(packed: u8) -> usize {
    if packed & 0x80 == 0 {
        0
    } else {
        3 << (1 + (packed & 7))
    }
}

fn gif_blocks(bytes: &[u8], mut offset: usize) -> Option<usize> {
    loop {
        let len = *bytes.get(offset)? as usize;
        offset += 1 + len;
        if len == 0 {
            return Some(offset);
        }
    }
}

fn webp(bytes: &[u8]) -> Option<()> {
    if (le32(bytes, 4)? as usize).checked_add(8)? != bytes.len() {
        return None;
    }
    let mut rest = bytes.get(12..)?;
    let mut canvas = None;
    let mut image = None;
    while !rest.is_empty() {
        let kind = rest.get(..4)?;
        let len = le32(rest, 4)? as usize;
        let end = 8usize.checked_add(len)?;
        let data = rest.get(8..end)?;
        rest = rest.get(end.checked_add(len % 2)?..)?;
        let side = match kind {
            b"VP8X" => {
                if data.len() != 10 || data[0] & 0x02 != 0 || canvas.is_some() {
                    return None;
                }
                canvas = Some(square(
                    (le32(data, 4)? & 0x00ff_ffff) + 1,
                    u32::from_le_bytes([data[7], data[8], data[9], 0]) + 1,
                )?);
                continue;
            }
            b"VP8 " => square(le16(data, 6)? & 0x3fff, le16(data, 8)? & 0x3fff)?,
            b"VP8L" => {
                let bits = le32(data, 1)?;
                square((bits & 0x3fff) + 1, ((bits >> 14) & 0x3fff) + 1)?
            }
            b"ANIM" | b"ANMF" => return None,
            _ => continue,
        };
        if image.replace(side).is_some() {
            return None;
        }
    }
    let image = image?;
    canvas.is_none_or(|canvas| canvas == image).then_some(())
}

fn ico(bytes: &[u8]) -> Option<()> {
    let count = le16(bytes, 4)? as usize;
    if !(1..=MAX_FRAMES as usize).contains(&count) {
        return None;
    }
    let directory_end = 6 + count * 16;
    let directory = bytes.get(6..directory_end)?;
    let mut ranges = Vec::with_capacity(count);
    for entry in directory.as_chunks::<16>().0 {
        let dimension = |x| if x == 0 { 256 } else { u32::from(x) };
        let side = square(dimension(entry[0]), dimension(entry[1]))?;
        if entry[3] != 0 {
            return None;
        }
        let len = le32(entry, 8)? as usize;
        let start = le32(entry, 12)? as usize;
        let end = start.checked_add(len)?;
        if start < directory_end || len == 0 {
            return None;
        }
        ranges.push((start, end, side));
    }
    ranges.sort_unstable();
    let mut cursor = directory_end;
    for (start, end, side) in ranges {
        if start != cursor {
            return None;
        }
        cursor = end;
        let frame = bytes.get(start..end)?;
        if frame.starts_with(b"\x89PNG\r\n\x1a\n") {
            if png(frame)? != side {
                return None;
            }
            validate_bytes(frame, PNG).ok()?;
        } else {
            ico_bitmap(frame, side)?;
        }
    }
    (cursor == bytes.len()).then_some(())
}

fn ico_bitmap(frame: &[u8], side: u32) -> Option<()> {
    // Only the uncompressed BITMAPINFOHEADER layout with explicit XOR and
    // AND planes is accepted; paletted or compressed frames are unsupported.
    let depth = le16(frame, 14)?;
    if le32(frame, 0)? != 40
        || le32(frame, 4)? != side
        || le32(frame, 8)? != side * 2
        || le16(frame, 12)? != 1
        || !matches!(depth, 24 | 32)
        || le32(frame, 16)? != 0
        || le32(frame, 32)? != 0
    {
        return None;
    }
    let xor = (side * depth).div_ceil(32) * 4 * side;
    let and = side.div_ceil(32) * 4 * side;
    (frame.len() == (40 + xor + and) as usize).then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, Frame, RgbaImage, codecs::gif::GifEncoder};
    use std::io::Cursor;

    fn raster(format: ImageFormat, width: u32, height: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(width, height)
            .write_to(&mut out, format)
            .unwrap();
        out.into_inner()
    }

    fn ico_fixture(side: u8, frame: &[u8]) -> Vec<u8> {
        let mut ico = b"\0\0\x01\0\x01\0".to_vec();
        ico.extend([side, side, 0, 0, 1, 0, 32, 0]);
        ico.extend((frame.len() as u32).to_le_bytes());
        ico.extend(22_u32.to_le_bytes());
        ico.extend_from_slice(frame);
        ico
    }

    #[test]
    fn decodes_raster_formats_and_rejects_truncation_and_nonsquare_images() {
        for (format, mime) in [
            (ImageFormat::Png, PNG),
            (ImageFormat::Gif, "image/gif"),
            (ImageFormat::Jpeg, "image/jpeg"),
            (ImageFormat::WebP, "image/webp"),
        ] {
            let data = raster(format, 8, 8);
            assert_eq!(validate(&data, true), Some(mime));
            assert_eq!(validate(&data, false), Some(mime));
            assert_eq!(validate(&data[..data.len() - 1], false), None, "{mime}");
            assert_eq!(validate(&raster(format, 8, 7), false), None, "{mime}");
        }
        assert_eq!(
            validate(b"<svg xmlns='http://www.w3.org/2000/svg'/>", true),
            None
        );
        assert_eq!(validate(b"\xff\xd8\xff\xe0\xff\xd9", false), None);
    }

    #[test]
    fn distinguishes_input_byte_and_decoder_bounds() {
        let mut data = raster(ImageFormat::Png, 8, 8);
        let iend = data.split_off(data.len() - 12);
        let mut chunk = b"tEXtcomment\0".to_vec();
        chunk.resize(AUTO_LIMIT, b'a');
        data.extend(((chunk.len() - 4) as u32).to_be_bytes());
        data.extend(&chunk);
        data.extend(png_crc(&chunk).to_be_bytes());
        data.extend(iend);
        assert_eq!(validate(&data, true), None);
        assert_eq!(validate(&data, false), Some(PNG));
        let crc_at = data.len() - 13;
        data[crc_at] ^= 1;
        assert_eq!(validate(&data, false), None);
        assert_eq!(validate(&vec![0; CUSTOM_LIMIT + 1], false), None);
        assert_eq!(validate(&raster(ImageFormat::Png, 1025, 1025), false), None);

        let oversized_webp = b"RIFF\x16\0\0\0WEBPVP8 \x0a\0\0\0\0\0\0\x9d\x01\x2a\xff\x3f\xff\x3f";
        assert_eq!(validate(oversized_webp, false), None);
    }

    #[test]
    fn verifies_all_gif_frames_with_a_fixed_budget() {
        let animation = |count| {
            let mut bytes = Vec::new();
            let mut encoder = GifEncoder::new(&mut bytes);
            for _ in 0..count {
                encoder
                    .encode_frame(Frame::new(RgbaImage::new(2, 2)))
                    .unwrap();
            }
            drop(encoder);
            bytes
        };
        assert_eq!(validate(&animation(2), true), Some("image/gif"));
        assert_eq!(validate(&animation(MAX_FRAMES + 1), true), None);

        let mut broken = animation(2);
        let mut second_image = 0;
        for (i, &byte) in broken.iter().enumerate() {
            if byte == 0x2c {
                second_image = i;
            }
        }
        broken[second_image + 5] = 10;
        assert_eq!(validate(&broken, true), None);
    }

    #[test]
    fn accepts_png_and_uncompressed_bitmap_ico_but_checks_directory_and_payload() {
        let png = raster(ImageFormat::Png, 8, 8);
        let ico = ico_fixture(8, &png);
        assert_eq!(validate(&ico, true), Some("image/x-icon"));
        assert_eq!(validate(&ico_fixture(7, &png), true), None);
        assert_eq!(validate(&ico[..ico.len() - 1], false), None);
        let mut invalid = ico.clone();
        invalid[18..22].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(validate(&invalid, false), None);

        let mut dib = vec![0; 40 + 8 * 8 * 4 + 8 * 4];
        dib[0] = 40;
        dib[4] = 8;
        dib[8] = 16;
        dib[12] = 1;
        dib[14] = 32;
        assert_eq!(validate(&ico_fixture(8, &dib), false), Some("image/x-icon"));
        dib[16] = 1;
        assert_eq!(validate(&ico_fixture(8, &dib), false), None);
    }
}
