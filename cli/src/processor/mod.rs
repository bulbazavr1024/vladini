pub mod png;
pub mod jpg;
pub mod mp3;
pub mod wav;
pub mod webp;
pub mod mp4;

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder, ImageReader};

use crate::config::ProcessingConfig;
use crate::error::ProcessingError;
use crate::format::ImageFormat;

pub trait ImageProcessor: Send + Sync {
    fn supported_formats(&self) -> &[ImageFormat];
    fn process(&self, input: &[u8], config: &ProcessingConfig) -> Result<Vec<u8>, ProcessingError>;
}

/// Decode an image from memory and apply EXIF orientation metadata so rotated phone photos stay upright.
pub fn decode_image(
    input: &[u8],
    format: Option<image::ImageFormat>,
) -> Result<DynamicImage, ProcessingError> {
    let reader = match format {
        Some(fmt) => ImageReader::with_format(Cursor::new(input), fmt),
        None => ImageReader::new(Cursor::new(input))
            .with_guessed_format()
            .map_err(|e| ProcessingError::Decode(e.to_string()))?,
    };
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| ProcessingError::Decode(e.to_string()))?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder)
        .map_err(|e| ProcessingError::Decode(e.to_string()))?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Resize image according to config. Returns the image unchanged if no resize is requested.
/// If only width or height is set, the other dimension is calculated to preserve aspect ratio.
/// When `config.no_upscale` is set, dimensions are never increased beyond the original size.
pub fn maybe_resize(img: DynamicImage, config: &ProcessingConfig) -> DynamicImage {
    let (orig_w, orig_h) = (img.width(), img.height());
    match (config.resize_width, config.resize_height) {
        (None, None) => img,
        (Some(w), Some(h)) => {
            if config.no_upscale {
                let target_w = w.min(orig_w);
                let target_h = h.min(orig_h);
                if target_w == orig_w && target_h == orig_h {
                    return img;
                }
                img.resize_exact(target_w, target_h, image::imageops::FilterType::Lanczos3)
            } else {
                img.resize_exact(w, h, image::imageops::FilterType::Lanczos3)
            }
        }
        (Some(w), None) => {
            if config.no_upscale && orig_w <= w {
                return img;
            }
            img.resize(w, u32::MAX, image::imageops::FilterType::Lanczos3)
        }
        (None, Some(h)) => {
            if config.no_upscale && orig_h <= h {
                return img;
            }
            img.resize(u32::MAX, h, image::imageops::FilterType::Lanczos3)
        }
    }
}

/// Encode using `config.quality`, then binary-search lower qualities if `config.max_size` is exceeded.
pub fn encode_within_max_size(
    config: &ProcessingConfig,
    encode: impl Fn(u8) -> Result<Vec<u8>, ProcessingError>,
) -> Result<Vec<u8>, ProcessingError> {
    let initial = encode(config.quality)?;
    let Some(limit) = config.max_size else {
        return Ok(initial);
    };
    if config.no_lossy || initial.len() as u64 <= limit || config.quality <= 1 {
        if initial.len() as u64 > limit {
            log::warn!(
                "Output ({} bytes) still exceeds --max-size ({} bytes)",
                initial.len(),
                limit
            );
        }
        return Ok(initial);
    }

    let mut lo: u8 = 1;
    let mut hi: u8 = config.quality - 1;
    let mut best_fit: Option<Vec<u8>> = None;
    let mut smallest = initial;

    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let candidate = encode(mid)?;
        if candidate.len() < smallest.len() {
            smallest = candidate.clone();
        }
        if candidate.len() as u64 <= limit {
            best_fit = Some(candidate);
            if mid == u8::MAX {
                break;
            }
            lo = mid + 1;
        } else {
            if mid == 0 {
                break;
            }
            hi = mid - 1;
        }
    }

    if let Some(fit) = best_fit {
        Ok(fit)
    } else {
        log::warn!(
            "Smallest output ({} bytes) still exceeds --max-size ({} bytes); consider adding --width/--height",
            smallest.len(),
            limit
        );
        Ok(smallest)
    }
}

/// Build an ffmpeg `scale=...` video filter string (even dimensions for H.264/VP9).
pub fn ffmpeg_scale_filter(config: &ProcessingConfig) -> Option<String> {
    match (config.resize_width, config.resize_height) {
        (None, None) => None,
        (Some(w), Some(h)) if config.no_upscale => Some(format!(
            "scale=trunc(min(iw\\,{w})/2)*2:trunc(min(ih\\,{h})/2)*2"
        )),
        (Some(w), None) if config.no_upscale => {
            Some(format!("scale=trunc(min(iw\\,{w})/2)*2:-2"))
        }
        (None, Some(h)) if config.no_upscale => {
            Some(format!("scale=-2:trunc(min(ih\\,{h})/2)*2"))
        }
        (w, h) => Some(format!(
            "scale={}:{}",
            w.map_or(-2, |w| (w as i64 / 2 * 2).max(2)),
            h.map_or(-2, |h| (h as i64 / 2 * 2).max(2))
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maybe_resize_respects_no_upscale() {
        let img = DynamicImage::new_rgba8(200, 100);

        let upscale_cfg = ProcessingConfig {
            resize_width: Some(400),
            no_upscale: false,
            ..Default::default()
        };
        let resized = maybe_resize(img.clone(), &upscale_cfg);
        assert_eq!((resized.width(), resized.height()), (400, 200));

        let no_upscale_cfg = ProcessingConfig {
            resize_width: Some(400),
            no_upscale: true,
            ..Default::default()
        };
        let kept = maybe_resize(img.clone(), &no_upscale_cfg);
        assert_eq!((kept.width(), kept.height()), (200, 100));

        let shrink_cfg = ProcessingConfig {
            resize_width: Some(100),
            no_upscale: true,
            ..Default::default()
        };
        let shrunk = maybe_resize(img, &shrink_cfg);
        assert_eq!((shrunk.width(), shrunk.height()), (100, 50));
    }

    #[test]
    fn encode_within_max_size_binary_searches_quality() {
        let cfg = ProcessingConfig {
            quality: 80,
            max_size: Some(35),
            ..Default::default()
        };
        // Synthetic encoder where output length == quality
        let out = encode_within_max_size(&cfg, |q| Ok(vec![0u8; q as usize])).unwrap();
        assert_eq!(out.len(), 35);

        // When even quality 1 exceeds limit, returns smallest (len 10)
        let tight = ProcessingConfig {
            quality: 80,
            max_size: Some(5),
            ..Default::default()
        };
        let out = encode_within_max_size(&tight, |q| Ok(vec![0u8; q as usize + 9])).unwrap();
        assert_eq!(out.len(), 10);
    }

    #[test]
    fn ffmpeg_scale_filter_handles_no_upscale() {
        let cfg = ProcessingConfig {
            resize_width: Some(1280),
            no_upscale: true,
            ..Default::default()
        };
        assert_eq!(
            ffmpeg_scale_filter(&cfg).as_deref(),
            Some("scale=trunc(min(iw\\,1280)/2)*2:-2")
        );
    }

    #[test]
    fn decode_image_applies_exif_orientation_90_cw() {
        // Encode a 40x20 JPEG and inject a minimal EXIF APP1 segment with Orientation = 6 (90° CW)
        let img = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(40, 20, image::Rgb([10, 20, 30])));
        let mut base = Vec::new();
        img.write_to(&mut Cursor::new(&mut base), image::ImageFormat::Jpeg).unwrap();

        // Little-endian TIFF header + 1 IFD0 entry: tag 0x0112 (Orientation), type SHORT(3), count 1, value 6
        let exif_payload: &[u8] = &[
            b'E', b'x', b'i', b'f', 0x00, 0x00,
            b'I', b'I', 0x2A, 0x00, 0x08, 0x00, 0x00, 0x00,
            0x01, 0x00, // 1 entry
            0x12, 0x01, // tag 0x0112 (Orientation)
            0x03, 0x00, // SHORT
            0x01, 0x00, 0x00, 0x00, // count = 1
            0x06, 0x00, 0x00, 0x00, // value = 6 (Rotate 90 CW)
            0x00, 0x00, 0x00, 0x00, // next IFD = 0
        ];
        let seg_len = (exif_payload.len() + 2) as u16;
        let mut with_exif = Vec::new();
        with_exif.extend_from_slice(&base[0..2]); // SOI
        with_exif.extend_from_slice(&[0xFF, 0xE1]); // APP1
        with_exif.extend_from_slice(&seg_len.to_be_bytes());
        with_exif.extend_from_slice(exif_payload);
        with_exif.extend_from_slice(&base[2..]);

        let decoded = decode_image(&with_exif, Some(image::ImageFormat::Jpeg)).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (20, 40));
    }

    #[test]
    fn maybe_resize_height_and_exact_with_no_upscale() {
        let img = DynamicImage::new_rgba8(100, 50);

        let h_keep = maybe_resize(
            img.clone(),
            &ProcessingConfig {
                resize_height: Some(200),
                no_upscale: true,
                ..Default::default()
            },
        );
        assert_eq!((h_keep.width(), h_keep.height()), (100, 50));

        let both_clamp = maybe_resize(
            img,
            &ProcessingConfig {
                resize_width: Some(80),
                resize_height: Some(200),
                no_upscale: true,
                ..Default::default()
            },
        );
        assert_eq!((both_clamp.width(), both_clamp.height()), (80, 50));
    }
}
