use std::io::Cursor;

use image::GenericImageView;
use image::codecs::jpeg::JpegEncoder;

use crate::config::{ProcessingConfig, StripMode};
use crate::error::ProcessingError;
use crate::format::ImageFormat;
use crate::processor::{ImageProcessor, decode_image, encode_within_max_size, maybe_resize};

pub struct JpgProcessor;

impl ImageProcessor for JpgProcessor {
    fn supported_formats(&self) -> &[ImageFormat] {
        &[ImageFormat::Jpg]
    }

    fn process(&self, input: &[u8], config: &ProcessingConfig) -> Result<Vec<u8>, ProcessingError> {
        let needs_resize = config.resize_width.is_some() || config.resize_height.is_some();

        // Lossless path without resize: strip APP/COM metadata segments directly without re-encoding DCT pixels
        if config.no_lossy && !needs_resize {
            return strip_jpeg_metadata(input, config.strip);
        }

        let img = decode_image(input, Some(image::ImageFormat::Jpeg))?;
        let img = maybe_resize(img, config);

        let rgb = img.to_rgb8();
        let (width, height) = img.dimensions();

        if config.no_lossy {
            return encode_jpeg_rgb(rgb.as_raw(), width, height, 100);
        }

        encode_within_max_size(config, |q| encode_jpeg_rgb(rgb.as_raw(), width, height, q))
    }
}

/// Losslessly strip EXIF/XMP/IPTC/Comment segments from a JPEG without decoding or re-encoding image data.
pub fn strip_jpeg_metadata(input: &[u8], mode: StripMode) -> Result<Vec<u8>, ProcessingError> {
    if mode == StripMode::None {
        return Ok(input.to_vec());
    }
    if input.len() < 4 || input[0] != 0xFF || input[1] != 0xD8 {
        return Err(ProcessingError::Decode("Invalid JPEG signature".to_string()));
    }

    let mut out = Vec::with_capacity(input.len());
    out.extend_from_slice(&input[0..2]); // SOI

    let mut pos = 2usize;
    while pos + 1 < input.len() {
        if input[pos] != 0xFF {
            out.extend_from_slice(&input[pos..]);
            break;
        }
        // Skip 0xFF fill bytes
        while pos + 1 < input.len() && input[pos + 1] == 0xFF {
            pos += 1;
        }
        if pos + 1 >= input.len() {
            break;
        }
        let marker = input[pos + 1];

        // SOS (0xDA): entropy-coded scan data follows verbatim until end of file
        if marker == 0xDA {
            out.extend_from_slice(&input[pos..]);
            break;
        }
        // EOI (0xD9)
        if marker == 0xD9 {
            out.extend_from_slice(&input[pos..pos + 2]);
            break;
        }
        // Standalone markers without length (RST0-RST7, TEM)
        if (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            out.extend_from_slice(&input[pos..pos + 2]);
            pos += 2;
            continue;
        }

        if pos + 4 > input.len() {
            out.extend_from_slice(&input[pos..]);
            break;
        }
        let seg_len = u16::from_be_bytes([input[pos + 2], input[pos + 3]]) as usize;
        if seg_len < 2 || pos + 2 + seg_len > input.len() {
            out.extend_from_slice(&input[pos..]);
            break;
        }

        let seg_end = pos + 2 + seg_len;
        let payload = &input[pos + 4..seg_end];

        let drop_segment = match mode {
            StripMode::None => false,
            StripMode::Safe => {
                // Keep JFIF (APP0), ICC profile (APP2), Adobe (APP14); drop EXIF/XMP/IPTC/comments
                marker == 0xFE
                    || marker == 0xE1
                    || marker == 0xED
                    || (marker >= 0xE3 && marker <= 0xEF && marker != 0xEE)
            }
            StripMode::All => {
                // Keep JFIF (APP0) and Adobe color transform (APP14); drop all other APPn & COM
                let is_adobe = marker == 0xEE && payload.starts_with(b"Adobe");
                marker == 0xFE || ((0xE1..=0xEF).contains(&marker) && !is_adobe)
            }
        };

        if !drop_segment {
            out.extend_from_slice(&input[pos..seg_end]);
        }
        pos = seg_end;
    }

    Ok(out)
}

pub(crate) fn encode_jpeg_rgb(
    raw: &[u8],
    width: u32,
    height: u32,
    quality: u8,
) -> Result<Vec<u8>, ProcessingError> {
    let mut output = Vec::new();
    let mut cursor = Cursor::new(&mut output);
    let mut encoder = JpegEncoder::new_with_quality(&mut cursor, quality);

    encoder
        .encode(raw, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|e| ProcessingError::Encode(e.to_string()))?;

    Ok(output)
}

/// Display metadata from a JPEG file
pub fn inspect_jpg(input: &[u8]) -> Result<(), ProcessingError> {
    println!("\n═══════════════════════════════════════════════════════");
    println!("                 JPEG Metadata Inspection");
    println!("═══════════════════════════════════════════════════════\n");

    let file_size = input.len();
    println!("File size: {} bytes ({:.2} KB)\n", file_size, file_size as f64 / 1024.0);

    match image::load_from_memory_with_format(input, image::ImageFormat::Jpeg) {
        Ok(img) => {
            let (width, height) = img.dimensions();
            let color_type = img.color();
            println!("Image dimensions: {} x {} pixels", width, height);
            println!("Color type: {:?}", color_type);
            println!("Total pixels: {}\n", width * height);
        }
        Err(e) => {
            println!("Could not decode JPEG image: {}\n", e);
        }
    }

    // Parse JPEG segment markers
    println!("JPEG Segments:");
    println!("───────────────────────────────────────────────────────");

    if input.len() < 2 || input[0] != 0xFF || input[1] != 0xD8 {
        println!("  Invalid JPEG signature");
        println!("\n═══════════════════════════════════════════════════════\n");
        return Ok(());
    }

    let mut pos = 2;
    let mut segment_count = 0;

    while pos + 1 < input.len() {
        if input[pos] != 0xFF {
            pos += 1;
            continue;
        }

        let marker = input[pos + 1];

        // Skip padding bytes (0xFF followed by 0xFF)
        if marker == 0xFF {
            pos += 1;
            continue;
        }

        // Skip standalone markers (RST0-RST7, SOI, EOI)
        if marker == 0x00 {
            pos += 2;
            continue;
        }

        let (name, description) = marker_info(marker);
        segment_count += 1;

        // SOS (Start of Scan) — image data follows, stop parsing
        if marker == 0xDA {
            println!("  [0xFF{:02X}] {} - {}", marker, name, description);
            println!("      (image data follows)");
            break;
        }

        // EOI
        if marker == 0xD9 {
            println!("  [0xFF{:02X}] {} - {}", marker, name, description);
            break;
        }

        // Markers without length (RST0-RST7)
        if (0xD0..=0xD7).contains(&marker) {
            println!("  [0xFF{:02X}] {} - {}", marker, name, description);
            pos += 2;
            continue;
        }

        // Read segment length
        if pos + 3 >= input.len() {
            break;
        }
        let length = u16::from_be_bytes([input[pos + 2], input[pos + 3]]) as usize;

        println!("  [0xFF{:02X}] {} - {}", marker, name, description);
        println!("      Size: {} bytes", length);

        // Show EXIF identifier for APP1
        if marker == 0xE1 && length > 2 && pos + 4 + 6 <= input.len() {
            let id = &input[pos + 4..pos + 4 + 6.min(length - 2)];
            if id.starts_with(b"Exif\x00") {
                println!("      Contains: EXIF data");
            } else if id.starts_with(b"http:") {
                println!("      Contains: XMP data");
            }
        }

        // Show JFIF identifier for APP0
        if marker == 0xE0 && length > 2 && pos + 4 + 5 <= input.len() {
            let id = &input[pos + 4..pos + 4 + 5.min(length - 2)];
            if id.starts_with(b"JFIF\x00") {
                println!("      Contains: JFIF header");
            }
        }

        // Show comment content
        if marker == 0xFE && length > 2 {
            let end = (pos + 4 + length - 2).min(input.len());
            if let Ok(comment) = std::str::from_utf8(&input[pos + 4..end]) {
                let display = if comment.len() > 60 {
                    format!("{}...", &comment[..60])
                } else {
                    comment.to_string()
                };
                println!("      Comment: {}", display);
            }
        }

        println!();
        pos += 2 + length;
    }

    println!("───────────────────────────────────────────────────────");
    println!("Summary: {} segments found", segment_count);
    println!("\n═══════════════════════════════════════════════════════\n");

    Ok(())
}

fn marker_info(marker: u8) -> (&'static str, &'static str) {
    match marker {
        0xC0 => ("SOF0", "Baseline DCT"),
        0xC1 => ("SOF1", "Extended Sequential DCT"),
        0xC2 => ("SOF2", "Progressive DCT"),
        0xC3 => ("SOF3", "Lossless (Sequential)"),
        0xC4 => ("DHT", "Define Huffman Table"),
        0xC8 => ("JPG", "JPEG Extensions"),
        0xC9 => ("SOF9", "Extended Sequential DCT (Arithmetic)"),
        0xCA => ("SOF10", "Progressive DCT (Arithmetic)"),
        0xCB => ("SOF11", "Lossless (Arithmetic)"),
        0xCC => ("DAC", "Define Arithmetic Coding"),
        0xD0..=0xD7 => ("RST", "Restart Marker"),
        0xD8 => ("SOI", "Start of Image"),
        0xD9 => ("EOI", "End of Image"),
        0xDA => ("SOS", "Start of Scan"),
        0xDB => ("DQT", "Define Quantization Table"),
        0xDC => ("DNL", "Define Number of Lines"),
        0xDD => ("DRI", "Define Restart Interval"),
        0xDE => ("DHP", "Define Hierarchical Progression"),
        0xDF => ("EXP", "Expand Reference Component"),
        0xE0 => ("APP0", "Application Segment (JFIF)"),
        0xE1 => ("APP1", "Application Segment (EXIF/XMP)"),
        0xE2 => ("APP2", "Application Segment (ICC Profile)"),
        0xE3..=0xEF => ("APPn", "Application Segment"),
        0xFE => ("COM", "Comment"),
        _ => ("???", "Unknown Marker"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jpeg_with_exif_and_comment() -> Vec<u8> {
        let img = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            48,
            48,
            image::Rgb([80, 120, 200]),
        ));
        let mut base = Vec::new();
        img.write_to(&mut Cursor::new(&mut base), image::ImageFormat::Jpeg)
            .unwrap();

        let mut out = Vec::new();
        out.extend_from_slice(&base[0..2]); // SOI
        // APP1 EXIF segment
        let exif = b"Exif\0\0FAKE_GPS_COORDS_55.75_37.61";
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(exif);
        // COM segment
        let com = b"SecretCameraComment";
        out.extend_from_slice(&[0xFF, 0xFE]);
        out.extend_from_slice(&((com.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(com);
        out.extend_from_slice(&base[2..]);
        out
    }

    #[test]
    fn lossless_jpeg_strip_removes_exif_and_comments_without_inflating() {
        let raw = make_jpeg_with_exif_and_comment();
        let cfg = ProcessingConfig {
            no_lossy: true,
            strip: StripMode::All,
            ..Default::default()
        };
        let stripped = JpgProcessor.process(&raw, &cfg).unwrap();
        assert!(stripped.len() < raw.len());
        assert!(!stripped.windows(b"FAKE_GPS".len()).any(|w| w == b"FAKE_GPS"));
        assert!(!stripped.windows(b"SecretCamera".len()).any(|w| w == b"SecretCamera"));
        // Output remains a valid decodable 48x48 JPEG
        let decoded = image::load_from_memory_with_format(&stripped, image::ImageFormat::Jpeg).unwrap();
        assert_eq!(decoded.dimensions(), (48, 48));

        // StripMode::None leaves bytes intact
        let kept = strip_jpeg_metadata(&raw, StripMode::None).unwrap();
        assert_eq!(kept, raw);
    }
}
