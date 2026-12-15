//! Validation for untrusted inline images on the prompt wire.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{
    AnimationDecoder, ImageDecoder, ImageError, ImageFormat, Limits,
    codecs::{gif::GifDecoder, jpeg::JpegDecoder, png::PngDecoder, webp::WebPDecoder},
};
use serde_json::{Value, json};
use std::io::Cursor;

pub(super) const MAX_IMAGES: usize = 8;
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
pub(super) const MAX_TOTAL_BYTES: usize = 10 * 1024 * 1024;
const MAX_SIDE: u32 = 4096;
const MAX_PIXELS: u64 = 8 * 1024 * 1024;
const MAX_DECODE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FRAME_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_FRAMES: u64 = 128;

#[cfg(test)]
fn normalize(raw: &Value) -> Result<Vec<Value>> {
    normalize_with_budget(raw).map(|(images, _)| images)
}

pub(super) fn normalize_with_budget(raw: &Value) -> Result<(Vec<Value>, usize)> {
    if raw.is_null() {
        return Ok((Vec::new(), MAX_TOTAL_BYTES));
    }
    let images = raw.as_array().context("images must be an array")?;
    ensure!(images.len() <= MAX_IMAGES, "too many images (maximum 8)");
    let mut remaining = MAX_TOTAL_BYTES;
    let mut parsed = Vec::with_capacity(images.len());
    // Check all wire sizes before decoding any images.
    for item in images {
        let data = item["data"]
            .as_str()
            .context("image data must be a string")?;
        let mime = item["mimeType"]
            .as_str()
            .context("image MIME type must be a string")?;
        let format = match mime {
            "image/png" => ImageFormat::Png,
            "image/jpeg" => ImageFormat::Jpeg,
            "image/gif" => ImageFormat::Gif,
            "image/webp" => ImageFormat::WebP,
            _ => bail!("unsupported inline image MIME type"),
        };
        let limit = remaining.min(MAX_IMAGE_BYTES);
        ensure!(
            data.len() <= limit.div_ceil(3) * 4,
            "inline image byte limit exceeded"
        );
        ensure!(
            !data.is_empty() && data.len().is_multiple_of(4),
            "image data is not canonical base64"
        );
        let padding = data
            .as_bytes()
            .iter()
            .rev()
            .take(2)
            .take_while(|b| **b == b'=')
            .count();
        let bytes = data.len() / 4 * 3 - padding;
        ensure!(bytes <= limit, "inline image byte limit exceeded");
        remaining -= bytes;
        parsed.push((data, mime, format));
    }

    let images = parsed
        .into_iter()
        .map(|(data, mime, format)| {
            // STANDARD rejects missing/excessive padding, nonzero trailing bits,
            // whitespace, and the alternate URL-safe alphabet.
            let bytes = STANDARD
                .decode(data)
                .map_err(|_| anyhow::anyhow!("image data is not canonical base64"))?;
            ensure!(
                image::guess_format(&bytes).ok() == Some(format),
                "image MIME type does not match its data"
            );
            validate(&bytes, format)?;
            Ok(json!({"data":data,"mimeType":mime}))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((images, remaining))
}

pub(super) fn validate_bytes(bytes: &[u8], mime: &str) -> Result<()> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= MAX_IMAGE_BYTES,
        "image byte limit exceeded"
    );
    let format = image::guess_format(bytes).context("invalid uploaded image")?;
    ensure!(
        matches!(
            format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
        ) && format.to_mime_type() == mime,
        "image MIME type does not match its data"
    );
    validate(bytes, format)
}

fn validate(bytes: &[u8], format: ImageFormat) -> Result<()> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    let cursor = Cursor::new(bytes);
    match format {
        ImageFormat::Png => {
            ensure!(png_container(bytes).is_some(), "malformed inline image");
            let decoder = decoded(PngDecoder::with_limits(cursor, limits.clone()))?;
            let pixels = dimensions(decoder.dimensions())?;
            if decoded(decoder.is_apng())? {
                validate_frames(decoded(decoder.apng())?, pixels)
            } else {
                validate_pixels(decoder, limits)
            }
        }
        ImageFormat::Jpeg => {
            // The JPEG decoder is tolerant of end-of-file in entropy data.
            ensure!(bytes.ends_with(b"\xff\xd9"), "malformed inline image");
            validate_pixels(decoded(JpegDecoder::new(cursor))?, limits)
        }
        ImageFormat::Gif => {
            ensure!(bytes.last() == Some(&0x3b), "malformed inline image");
            let mut decoder = decoded(GifDecoder::new(cursor))?;
            let pixels = dimensions(decoder.dimensions())?;
            decoded(decoder.set_limits(limits))?;
            validate_frames(decoder, pixels)
        }
        ImageFormat::WebP => {
            // For extended WebP, the lossy decoder can allocate from a VP8
            // header before comparing it with the advertised canvas/frame.
            ensure!(webp_container(bytes).is_some(), "malformed inline image");
            let decoder = decoded(WebPDecoder::new(cursor))?;
            let pixels = dimensions(decoder.dimensions())?;
            if decoder.has_animation() {
                validate_frames(decoder, pixels)
            } else {
                validate_pixels(decoder, limits)
            }
        }
        _ => unreachable!("supported image formats are checked at ingress"),
    }
}

fn decoded<T>(result: image::ImageResult<T>) -> Result<T> {
    result.map_err(|error| match error {
        ImageError::Limits(_) => anyhow::anyhow!("inline image exceeds the decoder limits"),
        _ => anyhow::anyhow!("malformed inline image"),
    })
}

fn dimensions((width, height): (u32, u32)) -> Result<u64> {
    let pixels = u64::from(width) * u64::from(height);
    ensure!(
        (1..=MAX_SIDE).contains(&width) && (1..=MAX_SIDE).contains(&height) && pixels <= MAX_PIXELS,
        "inline image dimensions exceed the limit"
    );
    Ok(pixels)
}

fn validate_pixels(mut decoder: impl ImageDecoder, mut limits: Limits) -> Result<()> {
    dimensions(decoder.dimensions())?;
    decoded(limits.reserve(decoder.total_bytes()))?;
    decoded(decoder.set_limits(limits))?;
    let mut pixels = vec![0; decoder.total_bytes() as usize];
    decoded(decoder.read_image(&mut pixels))
}

fn validate_frames<'a>(decoder: impl AnimationDecoder<'a>, pixels: u64) -> Result<()> {
    let mut frames = decoder.into_frames();
    let limit = MAX_FRAMES.min(MAX_FRAME_PIXELS / pixels);
    for count in 0..=limit {
        match frames.next() {
            Some(frame) => {
                ensure!(
                    count < limit,
                    "inline image animation exceeds the frame limit"
                );
                decoded(frame)?;
            }
            None => {
                ensure!(count > 0, "malformed inline image");
                return Ok(());
            }
        }
    }
    unreachable!()
}

fn png_container(bytes: &[u8]) -> Option<()> {
    // The pixel decoder can return before reading the final container chunks.
    let mut rest = bytes.get(8..)?;
    loop {
        let header = rest.get(..8)?;
        let size = u32::from_be_bytes(header[..4].try_into().ok()?) as usize;
        let after = rest.get(12usize.checked_add(size)?..)?;
        if &header[4..] == b"IEND" {
            return (size == 0 && after.is_empty() && rest[8..12] == [0xae, 0x42, 0x60, 0x82])
                .then_some(());
        }
        rest = after;
    }
}

fn webp_container(bytes: &[u8]) -> Option<()> {
    let declared = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    if declared.checked_add(8)? != bytes.len() {
        return None;
    }
    let mut rest = bytes.get(12..)?;
    while !rest.is_empty() {
        let (kind, chunk, after) = webp_chunk(rest)?;
        if kind == b"ANMF" {
            let mut frame = chunk.get(16..)?;
            while !frame.is_empty() {
                let (kind, chunk, after) = webp_chunk(frame)?;
                check_webp_bitstream(kind, chunk)?;
                frame = after;
            }
        } else {
            check_webp_bitstream(kind, chunk)?;
        }
        rest = after;
    }
    Some(())
}

fn webp_chunk(bytes: &[u8]) -> Option<(&[u8], &[u8], &[u8])> {
    let size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    let end = 8usize.checked_add(size)?;
    Some((
        bytes.get(..4)?,
        bytes.get(8..end)?,
        bytes.get(end.checked_add(size % 2)?..)?,
    ))
}

fn check_webp_bitstream(kind: &[u8], data: &[u8]) -> Option<()> {
    let size = match kind {
        b"VP8 " => (
            u32::from(u16::from_le_bytes(data.get(6..8)?.try_into().ok()?) & 0x3fff),
            u32::from(u16::from_le_bytes(data.get(8..10)?.try_into().ok()?) & 0x3fff),
        ),
        b"VP8L" => {
            let header = u32::from_le_bytes(data.get(1..5)?.try_into().ok()?);
            ((header & 0x3fff) + 1, ((header >> 14) & 0x3fff) + 1)
        }
        _ => return Some(()),
    };
    dimensions(size).ok().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, Frame, RgbaImage, codecs::gif::GifEncoder};

    fn image_bytes(format: ImageFormat) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        DynamicImage::new_rgb8(2, 2)
            .write_to(&mut cursor, format)
            .unwrap();
        cursor.into_inner()
    }

    fn wire(bytes: &[u8], mime: &str) -> Value {
        json!({"data":STANDARD.encode(bytes),"mimeType":mime})
    }

    #[test]
    fn normalizes_four_supported_formats_and_removes_extra_fields() {
        assert!(normalize(&Value::Null).unwrap().is_empty());
        let mut fixtures = Vec::new();
        for (format, mime) in [
            (ImageFormat::Png, "image/png"),
            (ImageFormat::Jpeg, "image/jpeg"),
            (ImageFormat::Gif, "image/gif"),
            (ImageFormat::WebP, "image/webp"),
        ] {
            fixtures.push(wire(&image_bytes(format), mime));
        }
        let mut with_extra = fixtures.clone();
        with_extra[0]["path"] = "/tmp/unused".into();
        assert_eq!(normalize(&json!(with_extra)).unwrap(), fixtures);
    }

    #[test]
    fn rejects_noncanonical_encoding_before_image_validation() {
        for data in ["AB==", "AAAAAA", "__8=", "AAA=AAAA", " Q==", "A===", ""] {
            let raw = json!([{"data":data,"mimeType":"image/png"}]);
            assert_eq!(
                normalize(&raw).unwrap_err().to_string(),
                "image data is not canonical base64"
            );
        }
        assert!(normalize(&json!({"data":"AAAA","mimeType":"image/png"})).is_err());
        assert!(normalize(&json!([{"data":"AAAA","mimeType":"image/svg+xml"}])).is_err());
    }

    #[test]
    fn rejects_mime_mismatch_and_truncated_containers() {
        let png = image_bytes(ImageFormat::Png);
        assert_eq!(
            normalize(&json!([wire(&png, "image/jpeg")]))
                .unwrap_err()
                .to_string(),
            "image MIME type does not match its data"
        );
        for (format, mime) in [
            (ImageFormat::Png, "image/png"),
            (ImageFormat::Jpeg, "image/jpeg"),
            (ImageFormat::Gif, "image/gif"),
            (ImageFormat::WebP, "image/webp"),
        ] {
            let mut bytes = image_bytes(format);
            bytes.pop();
            assert!(normalize(&json!([wire(&bytes, mime)])).is_err());
        }
        // The magic bytes and end marker can both be present with no pixel data.
        assert!(normalize(&json!([wire(b"\xff\xd8\xff\xe0\xff\xd9", "image/jpeg")])).is_err());
        let mut damaged = png;
        let idat = damaged
            .windows(4)
            .position(|chunk| chunk == b"IDAT")
            .unwrap();
        damaged[idat + 4] ^= 0xff;
        assert!(normalize(&json!([wire(&damaged, "image/png")])).is_err());
    }

    #[test]
    fn bounds_encoded_lengths_and_aggregate_byte_count_before_decoding() {
        let small = wire(&image_bytes(ImageFormat::Png), "image/png");
        assert!(normalize(&json!(vec![small.clone(); MAX_IMAGES])).is_ok());
        assert!(normalize(&json!(vec![small; MAX_IMAGES + 1])).is_err());

        let large = wire(&vec![0; MAX_IMAGE_BYTES], "image/png");
        assert_eq!(
            normalize(&json!([large.clone(), large.clone(), large]))
                .unwrap_err()
                .to_string(),
            "inline image byte limit exceeded"
        );
        let single = wire(&vec![0; MAX_IMAGE_BYTES + 1], "image/png");
        assert_eq!(
            normalize(&json!([single])).unwrap_err().to_string(),
            "inline image byte limit exceeded"
        );
    }

    #[test]
    fn oversized_headers_reject_without_allocating_pixels() {
        let mut gif = image_bytes(ImageFormat::Gif);
        gif[6..8].copy_from_slice(&u16::MAX.to_le_bytes());
        gif[8..10].copy_from_slice(&u16::MAX.to_le_bytes());
        assert_eq!(
            normalize(&json!([wire(&gif, "image/gif")]))
                .unwrap_err()
                .to_string(),
            "inline image dimensions exceed the limit"
        );

        // Small RIFF container and VP8 chunk with disproportionate dimensions.
        let webp = b"RIFF\x16\0\0\0WEBPVP8 \x0a\0\0\0\0\0\0\x9d\x01\x2a\xff\x3f\xff\x3f";
        assert!(webp_container(webp).is_none());
        assert!(normalize(&json!([wire(webp, "image/webp")])).is_err());
    }

    #[test]
    fn decodes_animation_frames_and_caps_frame_count() {
        let mut bytes = Vec::new();
        let mut encoder = GifEncoder::new(&mut bytes);
        for _ in 0..2 {
            encoder
                .encode_frame(Frame::new(RgbaImage::new(2, 2)))
                .unwrap();
        }
        drop(encoder);
        assert_eq!(
            normalize(&json!([wire(&bytes, "image/gif")]))
                .unwrap()
                .len(),
            1
        );

        let mut bytes = Vec::new();
        let mut encoder = GifEncoder::new(&mut bytes);
        for _ in 0..=MAX_FRAMES {
            encoder
                .encode_frame(Frame::new(RgbaImage::new(2, 2)))
                .unwrap();
        }
        drop(encoder);
        assert_eq!(
            normalize(&json!([wire(&bytes, "image/gif")]))
                .unwrap_err()
                .to_string(),
            "inline image animation exceeds the frame limit"
        );
    }
}
