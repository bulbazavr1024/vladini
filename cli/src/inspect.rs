use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::Result;
use image::GenericImageView;
use serde_json::{Value, json};

use crate::format::ImageFormat;
use crate::io::read_file;
use crate::processor::decode_image;
use crate::processor::jpg::inspect_jpg;
use crate::processor::mp3::inspect_mp3;
use crate::processor::mp4::inspect_mp4;
use crate::processor::png::inspect_png;
use crate::processor::wav::inspect_wav;
use crate::processor::webp::inspect_webp;

fn ffprobe_json(path: &Path) -> Option<Value> {
    let out = Command::new("ffprobe")
        .args(["-v", "quiet", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

/// Print human-readable metadata for any supported image, audio, or video file.
pub fn inspect_human(path: &Path) -> Result<()> {
    println!("\nFile: {}", path.display());

    if let Some(fmt) = ImageFormat::from_path(path) {
        let data = read_file(path)?;
        match fmt {
            ImageFormat::Mp3 => inspect_mp3(&data)?,
            ImageFormat::Png => inspect_png(&data)?,
            ImageFormat::Jpg => inspect_jpg(&data)?,
            ImageFormat::Webp => inspect_webp(&data)?,
            ImageFormat::Mp4 => inspect_mp4(&data)?,
            ImageFormat::Wav => inspect_wav(&data)?,
        }
        return Ok(());
    }

    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);

    // Fallback 1: ffprobe handles all audio/video/container formats (mkv, mov, webm, flac, ogg, avif, heic, ...)
    if let Some(probe) = ffprobe_json(path) {
        println!("\n═══════════════════════════════════════════════════════");
        println!("               Media Metadata Inspection");
        println!("═══════════════════════════════════════════════════════\n");
        println!("File size: {} bytes ({:.2} MB)\n", size, size as f64 / 1024.0 / 1024.0);

        if let Some(fmt) = probe.get("format") {
            if let Some(name) = fmt.get("format_long_name").and_then(|v| v.as_str()) {
                println!("Format: {}", name);
            }
            if let Some(dur) = fmt.get("duration").and_then(|v| v.as_str()) {
                if let Ok(secs) = dur.parse::<f64>() {
                    println!("Duration: {:.2} seconds", secs);
                }
            }
            if let Some(br) = fmt.get("bit_rate").and_then(|v| v.as_str()) {
                if let Ok(bps) = br.parse::<u64>() {
                    println!("Bitrate: {} kbps", bps / 1000);
                }
            }
            if let Some(tags) = fmt.get("tags").and_then(|v| v.as_object()) {
                if !tags.is_empty() {
                    println!("\nTags:");
                    for (k, v) in tags {
                        if let Some(s) = v.as_str() {
                            println!("  {}: {}", k, s);
                        }
                    }
                }
            }
        }

        if let Some(streams) = probe.get("streams").and_then(|v| v.as_array()) {
            println!("\nStreams ({}):", streams.len());
            for (idx, s) in streams.iter().enumerate() {
                let codec_type = s.get("codec_type").and_then(|v| v.as_str()).unwrap_or("unknown");
                let codec_name = s.get("codec_name").and_then(|v| v.as_str()).unwrap_or("unknown");
                print!("  #{} [{}] {}", idx, codec_type, codec_name);
                if let (Some(w), Some(h)) = (
                    s.get("width").and_then(|v| v.as_u64()),
                    s.get("height").and_then(|v| v.as_u64()),
                ) {
                    print!(" {}x{}", w, h);
                }
                if let Some(sr) = s.get("sample_rate").and_then(|v| v.as_str()) {
                    print!(" {} Hz", sr);
                }
                if let Some(ch) = s.get("channels").and_then(|v| v.as_u64()) {
                    print!(" {}ch", ch);
                }
                println!();
            }
        }

        println!("\n═══════════════════════════════════════════════════════\n");
        return Ok(());
    }

    // Fallback 2: native `image` crate (e.g. GIF, BMP, TIFF when ffprobe is absent)
    if let Ok(data) = read_file(path) {
        if let Ok(img) = decode_image(&data, None) {
            let (w, h) = img.dimensions();
            println!("  Size: {} bytes | Dimensions: {}x{} | Color: {:?}", size, w, h, img.color());
            return Ok(());
        }
    }

    println!("  Unsupported file format (install ffprobe/ffmpeg for extended media inspection)");
    Ok(())
}

/// Build structured JSON metadata for any image, audio, or video file.
pub fn inspect_json(path: &Path) -> Result<Value> {
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    let mut obj = serde_json::Map::new();
    obj.insert("path".into(), json!(path.display().to_string()));
    obj.insert("size_bytes".into(), json!(size));
    obj.insert("extension".into(), json!(ext));

    // Try native image decode first for fast, accurate image dimensions
    if matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff"
    ) {
        if let Ok(data) = read_file(path) {
            if let Ok(img) = decode_image(&data, None) {
                let (w, h) = img.dimensions();
                obj.insert("kind".into(), json!("image"));
                obj.insert("width".into(), json!(w));
                obj.insert("height".into(), json!(h));
                obj.insert("color_type".into(), json!(format!("{:?}", img.color())));
                return Ok(Value::Object(obj));
            }
        }
    }

    // Use ffprobe for audio, video, and extended image formats (heic, avif, ...)
    if let Some(probe) = ffprobe_json(path) {
        obj.insert("kind".into(), json!("media"));
        if let Some(fmt) = probe.get("format") {
            if let Some(name) = fmt.get("format_name").and_then(|v| v.as_str()) {
                obj.insert("format".into(), json!(name));
            }
            if let Some(dur) = fmt
                .get("duration")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<f64>().ok())
            {
                obj.insert("duration_secs".into(), json!(dur));
            }
            if let Some(bps) = fmt
                .get("bit_rate")
                .and_then(|v| v.as_str())
                .and_then(|s| s.parse::<u64>().ok())
            {
                obj.insert("bit_rate".into(), json!(bps));
            }
            if let Some(tags) = fmt.get("tags") {
                obj.insert("tags".into(), tags.clone());
            }
        }
        if let Some(streams) = probe.get("streams").and_then(|v| v.as_array()) {
            let summary: Vec<Value> = streams
                .iter()
                .map(|s| {
                    let mut m = serde_json::Map::new();
                    for key in [
                        "codec_type",
                        "codec_name",
                        "width",
                        "height",
                        "r_frame_rate",
                        "sample_rate",
                        "channels",
                        "bit_rate",
                    ] {
                        if let Some(v) = s.get(key) {
                            m.insert(key.into(), v.clone());
                        }
                    }
                    Value::Object(m)
                })
                .collect();
            obj.insert("streams".into(), Value::Array(summary));
        }
        return Ok(Value::Object(obj));
    }

    obj.insert("kind".into(), json!("unknown"));
    Ok(Value::Object(obj))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_json_reads_png_dimensions() {
        let dir = std::env::temp_dir().join(format!("vladini_inspect_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p = dir.join("sample.png");
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(32, 16))
            .save(&p)
            .unwrap();

        let val = inspect_json(&p).unwrap();
        assert_eq!(val["kind"], "image");
        assert_eq!(val["width"], 32);
        assert_eq!(val["height"], 16);
        assert_eq!(val["extension"], "png");

        let _ = fs::remove_dir_all(&dir);
    }
}
