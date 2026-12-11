use image::{DynamicImage, ExtendedColorType, GenericImageView, ImageEncoder};
use std::path::Path;
use std::process::Command;

use crate::config::{ProcessingConfig, StripMode};
use crate::error::ProcessingError;
use crate::processor::jpg::encode_jpeg_rgb;
use crate::processor::mp4::{is_ffmpeg_available, target_video_kbps};
use crate::processor::png::encode_png_image;
use crate::processor::{decode_image, encode_within_max_size, ffmpeg_scale_filter, maybe_resize};
use crate::video::{atempo_chain, video_speed_filter};

/// Input extensions `convert` picks up when walking a directory
pub const MEDIA_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff", "avif", "heic", "heif",
    "mp3", "wav", "flac", "ogg", "oga", "opus", "m4a", "aac", "aiff", "wma", "ac3", "mka",
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "flv", "wmv", "mpg", "mpeg", "3gp",
];

/// Audio-only targets: the video stream is dropped instead of being muxed as cover art
pub const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "wav", "flac", "ogg", "oga", "opus", "m4a", "aac", "aiff", "wma", "ac3", "mka",
];

/// Video extensions supported by `extract` and ffmpeg-based video operations
pub const VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "flv", "wmv", "mpg", "mpeg", "3gp",
];

/// Returns true if the extension represents an image input (including HEIC/HEIF).
pub fn is_image_extension(ext: &str) -> bool {
    matches!(ext, "heic" | "heif") || image::ImageFormat::from_extension(ext).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvertFormat {
    Png,
    Jpg,
    Webp,
    Avif,
}

impl ConvertFormat {
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "png" => Some(ConvertFormat::Png),
            "jpg" | "jpeg" => Some(ConvertFormat::Jpg),
            "webp" => Some(ConvertFormat::Webp),
            "avif" => Some(ConvertFormat::Avif),
            _ => None,
        }
    }

    pub fn extension(&self) -> &'static str {
        match self {
            ConvertFormat::Png => "png",
            ConvertFormat::Jpg => "jpg",
            ConvertFormat::Webp => "webp",
            ConvertFormat::Avif => "avif",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            ConvertFormat::Png => "PNG",
            ConvertFormat::Jpg => "JPEG",
            ConvertFormat::Webp => "WebP",
            ConvertFormat::Avif => "AVIF",
        }
    }
}

/// Convert an image file on disk to `target_format`.
/// Handles HEIC/HEIF and AVIF inputs by decoding via ffmpeg (or macOS `sips` for HEIC/HEIF).
pub fn convert_image_file(
    input_path: &Path,
    target_format: ConvertFormat,
    config: &ProcessingConfig,
) -> Result<Vec<u8>, ProcessingError> {
    let ext = input_path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    let data = if matches!(ext.as_str(), "heic" | "heif" | "avif") {
        decode_external_image_to_png(input_path, &ext)?
    } else {
        std::fs::read(input_path).map_err(|e| ProcessingError::ReadFile {
            path: input_path.to_path_buf(),
            source: e,
        })?
    };

    convert_image(&data, target_format, config)
}

/// Decode HEIC/HEIF/AVIF into lossless PNG bytes via ffmpeg (or built-in `sips` on macOS).
fn decode_external_image_to_png(input_path: &Path, ext: &str) -> Result<Vec<u8>, ProcessingError> {
    if is_ffmpeg_available() {
        let out = Command::new("ffmpeg")
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"])
            .arg(input_path)
            .args(["-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "-"])
            .output();
        if let Ok(output) = out {
            if output.status.success() && !output.stdout.is_empty() {
                return Ok(output.stdout);
            }
            log::debug!(
                "ffmpeg failed to decode {}: {}",
                input_path.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
    }

    #[cfg(target_os = "macos")]
    {
        if matches!(ext, "heic" | "heif") {
            let temp_png = std::env::temp_dir().join(format!(
                "vladini_sips_{}_{:?}.png",
                std::process::id(),
                std::thread::current().id()
            ));
            let status = Command::new("sips")
                .args(["-s", "format", "png"])
                .arg(input_path)
                .arg("--out")
                .arg(&temp_png)
                .output()
                .map_err(|e| ProcessingError::Decode(format!("Failed to execute sips: {}", e)))?;
            if status.status.success() {
                let bytes = std::fs::read(&temp_png).map_err(|e| ProcessingError::ReadFile {
                    path: temp_png.clone(),
                    source: e,
                });
                let _ = std::fs::remove_file(&temp_png);
                return bytes;
            }
            let _ = std::fs::remove_file(&temp_png);
        }
    }

    Err(ProcessingError::Decode(format!(
        "Cannot decode .{} image (requires ffmpeg with {} support{})",
        ext,
        ext,
        if cfg!(target_os = "macos") {
            " or macOS sips"
        } else {
            ""
        }
    )))
}

/// Convert image from one format to another
pub fn convert_image(
    input: &[u8],
    target_format: ConvertFormat,
    config: &ProcessingConfig,
) -> Result<Vec<u8>, ProcessingError> {
    let img = decode_image(input, None)?;
    let img = maybe_resize(img, config);

    log::debug!(
        "Converting image: {}x{} pixels to {}",
        img.width(),
        img.height(),
        target_format.as_str()
    );

    let output = match target_format {
        ConvertFormat::Png => convert_to_png(&img, config)?,
        ConvertFormat::Jpg => convert_to_jpg(&img, config)?,
        ConvertFormat::Webp => convert_to_webp(&img, config)?,
        ConvertFormat::Avif => convert_to_avif(&img, config)?,
    };

    log::debug!(
        "Conversion complete: {} bytes ({})",
        output.len(),
        target_format.as_str()
    );

    Ok(output)
}

/// Convert to PNG format (lossy via imagequant + oxipng, or lossless via oxipng)
fn convert_to_png(img: &DynamicImage, config: &ProcessingConfig) -> Result<Vec<u8>, ProcessingError> {
    encode_png_image(img, config)
}

/// Convert to JPEG format
fn convert_to_jpg(img: &DynamicImage, config: &ProcessingConfig) -> Result<Vec<u8>, ProcessingError> {
    let rgb_img = img.to_rgb8();
    let (width, height) = (rgb_img.width(), rgb_img.height());

    if config.no_lossy {
        return encode_jpeg_rgb(rgb_img.as_raw(), width, height, 100);
    }

    encode_within_max_size(config, |q| encode_jpeg_rgb(rgb_img.as_raw(), width, height, q))
}

/// Convert to WebP format
fn convert_to_webp(img: &DynamicImage, config: &ProcessingConfig) -> Result<Vec<u8>, ProcessingError> {
    let rgba = img.to_rgba8();
    let (width, height) = img.dimensions();

    encode_within_max_size(config, |q| {
        let encoder = webp::Encoder::from_rgba(rgba.as_raw(), width, height);
        let encoded = if config.no_lossy {
            encoder.encode_lossless()
        } else {
            encoder.encode(q as f32)
        };
        Ok(encoded.to_vec())
    })
}

/// Convert to AVIF format (pure-Rust ravif encoder via `image` crate)
fn convert_to_avif(img: &DynamicImage, config: &ProcessingConfig) -> Result<Vec<u8>, ProcessingError> {
    let rgba = img.to_rgba8();
    let (width, height) = img.dimensions();
    // ravif speed: 1 (slowest/best) ..= 10 (fastest); default speed 3 -> ravif 6 for practical speed
    let avif_speed = (config.speed.clamp(1, 10) as u8).max(4);

    let encode_at = |q: u8| -> Result<Vec<u8>, ProcessingError> {
        let mut output = Vec::new();
        let encoder = image::codecs::avif::AvifEncoder::new_with_speed_quality(
            &mut output,
            avif_speed,
            q.clamp(1, 100),
        );
        encoder
            .write_image(rgba.as_raw(), width, height, ExtendedColorType::Rgba8)
            .map_err(|e| ProcessingError::Encode(format!("Failed to encode AVIF: {}", e)))?;
        Ok(output)
    };

    if config.no_lossy {
        return encode_at(100);
    }

    encode_within_max_size(config, encode_at)
}

/// Convert any audio/video file with ffmpeg. Container and codecs are picked by ffmpeg
/// from the output extension, so every format the installed ffmpeg supports works.
pub fn convert_media(input: &Path, output: &Path, config: &ProcessingConfig) -> Result<(), ProcessingError> {
    if !is_ffmpeg_available() {
        return Err(ProcessingError::Encode(
            "ffmpeg not found - audio/video conversion requires ffmpeg".to_string(),
        ));
    }

    // ffmpeg truncates the output before reading the input, so same file = lost source
    if let (Ok(a), Ok(b)) = (input.canonicalize(), output.canonicalize()) {
        if a == b {
            return Err(ProcessingError::Encode(
                "input and output are the same file - pass a different output path".to_string(),
            ));
        }
    }

    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).map_err(|e| ProcessingError::WriteFile {
            path: parent.to_path_buf(),
            source: e,
        })?;
    }

    let ext = output
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    // As input options: fast seek, and --end is a position in the source rather than a duration
    if let Some(start) = &config.start {
        cmd.arg("-ss").arg(start);
    }
    if let Some(end) = &config.end {
        cmd.arg("-to").arg(end);
    }
    cmd.arg("-i").arg(input);

    if config.strip != StripMode::None {
        cmd.args(["-map_metadata", "-1"]);
    }

    if AUDIO_EXTENSIONS.contains(&ext.as_str()) {
        cmd.arg("-vn");
        if let Some(rate) = config.speed_rate {
            cmd.arg("-af").arg(atempo_chain(rate)?);
        }
        match &config.audio_bitrate {
            Some(bitrate) => cmd.arg("-b:a").arg(bitrate),
            // Vorbis rejects fixed bitrates outside a per-channel range; VBR quality 0-10 always works
            None if matches!(ext.as_str(), "ogg" | "oga" | "mka") => {
                cmd.arg("-q:a").arg((config.quality / 10).to_string())
            }
            // quality 0-100 -> 32-256 kbps (opus caps mono at 256k), but never above the source:
            // re-encoding can't add quality, only size. Lossless codecs (wav, flac) ignore it
            None => {
                let kbps = (config.quality as u32 * 256 / 100).min(source_kbps(input).unwrap_or(u32::MAX));
                cmd.arg("-b:a").arg(format!("{}k", kbps.max(32)))
            }
        };
    } else {
        if config.mute {
            cmd.arg("-an");
        } else {
            if let Some(bitrate) = &config.audio_bitrate {
                cmd.arg("-b:a").arg(bitrate);
            }
            if ext != "gif" {
                if let Some(rate) = config.speed_rate {
                    cmd.arg("-af").arg(atempo_chain(rate)?);
                }
            }
        }

        let audio_kbps = if config.mute {
            0
        } else {
            config
                .audio_bitrate
                .as_deref()
                .and_then(parse_kbps)
                .unwrap_or(128)
        };
        let clip_duration = effective_duration_secs(input, config.start.as_deref(), config.end.as_deref())
            .map(|d| match config.speed_rate {
                Some(rate) if rate > 0.0 => d / rate as f64,
                _ => d,
            });

        if ext != "gif" {
            if let Some(vkbps) = config
                .max_size
                .and_then(|limit| clip_duration.and_then(|d| target_video_kbps(limit, d, audio_kbps)))
            {
                log::debug!("Using ffmpeg target bitrate {}k for --max-size", vkbps);
                cmd.arg("-b:v").arg(format!("{}k", vkbps));
                cmd.arg("-maxrate").arg(format!("{}k", vkbps));
                cmd.arg("-bufsize").arg(format!("{}k", vkbps * 2));
            } else {
                // Same quality -> CRF mapping as MP4 compression; -b:v 0 puts VP9/AV1 into pure CRF mode
                let crf = (((100 - config.quality) as f32 * 0.33 + 18.0) as u32).clamp(18, 35);
                cmd.arg("-crf").arg(crf.to_string()).args(["-b:v", "0"]);
            }
        }

        let mut vparts = Vec::new();
        if let Some(rate) = config.speed_rate {
            vparts.push(video_speed_filter(rate)?);
        }
        if let Some(scale) = ffmpeg_scale_filter(config) {
            vparts.push(scale);
        }
        let filter = if ext == "gif" {
            // Palette built from the clip itself; the default fixed palette looks washed out
            let prefix = if vparts.is_empty() {
                String::new()
            } else {
                vparts.join(",") + ","
            };
            Some(format!("{}split[a][b];[a]palettegen[p];[b][p]paletteuse", prefix))
        } else if vparts.is_empty() {
            None
        } else {
            Some(vparts.join(","))
        };
        if let Some(filter) = filter {
            cmd.arg("-vf").arg(filter);
        }
    }

    cmd.arg(output);

    log::debug!("Executing: ffmpeg {:?}", cmd.get_args().collect::<Vec<_>>());

    let result = cmd
        .output()
        .map_err(|e| ProcessingError::Encode(format!("Failed to execute ffmpeg: {}", e)))?;

    if !result.status.success() {
        return Err(ProcessingError::Encode(format!(
            "ffmpeg failed: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        )));
    }

    Ok(())
}

/// Overall bitrate of a media file in kbps, if ffprobe can tell
fn source_kbps(input: &Path) -> Option<u32> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=bit_rate", "-of", "csv=p=0"])
        .arg(input)
        .output()
        .ok()?;
    let bps: u64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    u32::try_from(bps.div_ceil(1000)).ok()
}

/// Duration of a media file in seconds (adjusted for `--start` / `--end` if provided).
fn effective_duration_secs(input: &Path, start: Option<&str>, end: Option<&str>) -> Option<f64> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
        .arg(input)
        .output()
        .ok()?;
    let total: f64 = String::from_utf8_lossy(&out.stdout).trim().parse().ok()?;
    let s = start.and_then(parse_timestamp_secs).unwrap_or(0.0);
    let e = end.and_then(parse_timestamp_secs).unwrap_or(total).min(total);
    let dur = e - s;
    (dur > 0.0).then_some(dur)
}

fn parse_timestamp_secs(s: &str) -> Option<f64> {
    let parts: Vec<f64> = s.trim().split(':').map(|p| p.parse::<f64>().ok()).collect::<Option<_>>()?;
    match parts.as_slice() {
        [sec] => Some(*sec),
        [min, sec] => Some(min * 60.0 + sec),
        [hr, min, sec] => Some(hr * 3600.0 + min * 60.0 + sec),
        _ => None,
    }
}

fn parse_kbps(s: &str) -> Option<u32> {
    let t = s.trim().to_ascii_lowercase();
    if let Some(n) = t.strip_suffix('k') {
        n.parse().ok()
    } else if let Some(n) = t.strip_suffix('m') {
        n.parse::<u32>().ok().map(|v| v * 1000)
    } else {
        t.parse::<u32>().ok().map(|bps| bps / 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn convert_media_webm_to_audio() {
        if !is_ffmpeg_available() {
            eprintln!("skipped: ffmpeg not installed");
            return;
        }
        let dir = std::env::temp_dir().join(format!("vladini_convert_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let webm = dir.join("in.webm");
        // Clip with both video and audio, so the mp3 target has to drop the video stream
        let status = Command::new("ffmpeg")
            .args(["-nostdin", "-y", "-loglevel", "error",
                   "-f", "lavfi", "-i", "color=c=red:s=64x64:d=1",
                   "-f", "lavfi", "-i", "sine=frequency=440:duration=1"])
            .arg(&webm)
            .status()
            .unwrap();
        assert!(status.success());

        // m4a/ogg would silently keep the video stream without -vn; output dir doesn't exist yet.
        // Mono source at both quality extremes: vorbis and opus reject out-of-range bitrates.
        for (ext, quality) in [("mp3", 0), ("m4a", 100), ("ogg", 0), ("ogg", 100), ("opus", 100)] {
            let out = dir.join(format!("out/in.{}", ext));
            let config = ProcessingConfig { quality, ..Default::default() };
            convert_media(&webm, &out, &config).unwrap_or_else(|e| panic!("{} q{}: {}", ext, quality, e));

            let probe = Command::new("ffprobe")
                .args(["-v", "error", "-show_entries", "stream=codec_type", "-of", "csv=p=0"])
                .arg(&out)
                .output()
                .unwrap();
            assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "audio", "{}", ext);
        }
        let mp3 = dir.join("out/in.mp3");

        // Converting a file onto itself must be refused, not truncate the source
        let size = std::fs::metadata(&mp3).unwrap().len();
        assert!(convert_media(&mp3, &mp3, &ProcessingConfig::default()).is_err());
        assert_eq!(std::fs::metadata(&mp3).unwrap().len(), size);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn convert_media_never_inflates_audio() {
        if !is_ffmpeg_available() {
            eprintln!("skipped: ffmpeg not installed");
            return;
        }
        let dir = std::env::temp_dir().join(format!("vladini_inflate_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Typical YouTube-style audio webm: opus well below the default mp3 bitrate
        let webm = dir.join("talk.webm");
        let status = Command::new("ffmpeg")
            .args(["-nostdin", "-y", "-loglevel", "error",
                   "-f", "lavfi", "-i", "anoisesrc=d=5:a=0.1", "-ac", "2", "-c:a", "libopus", "-b:a", "64k"])
            .arg(&webm)
            .status()
            .unwrap();
        assert!(status.success());

        let mp3 = dir.join("talk.mp3");
        convert_media(&webm, &mp3, &ProcessingConfig::default()).unwrap();
        let (src, out) = (std::fs::metadata(&webm).unwrap().len(), std::fs::metadata(&mp3).unwrap().len());
        // mp3 bitrates come in fixed steps, so allow landing on the next one up
        assert!(out as f64 <= src as f64 * 1.15, "{} -> {} bytes", src, out);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn probe(path: &Path, entries: &str) -> String {
        let out = Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", entries, "-of", "csv=p=0"])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn convert_media_options() {
        if !is_ffmpeg_available() {
            eprintln!("skipped: ffmpeg not installed");
            return;
        }
        let dir = std::env::temp_dir().join(format!("vladini_options_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("src.mkv");
        let status = Command::new("ffmpeg")
            .args(["-nostdin", "-y", "-loglevel", "error",
                   "-f", "lavfi", "-i", "testsrc=s=64x48:d=2",
                   "-f", "lavfi", "-i", "sine=duration=2",
                   "-metadata", "title=Song"])
            .arg(&src)
            .status()
            .unwrap();
        assert!(status.success());

        // Trim + resize + palette gif
        let gif = dir.join("clip.gif");
        let config = ProcessingConfig {
            resize_width: Some(32),
            start: Some("0.5".into()),
            end: Some("1.5".into()),
            ..Default::default()
        };
        convert_media(&src, &gif, &config).unwrap();
        assert_eq!(probe(&gif, "stream=codec_name,width,height"), "gif,32,24");
        let secs: f64 = probe(&gif, "format=duration").parse().unwrap();
        assert!((0.8..1.2).contains(&secs), "duration {}", secs);

        // Explicit bitrate wins over quality; tags survive unless stripped
        let mp3 = dir.join("song.mp3");
        let config = ProcessingConfig {
            strip: StripMode::None,
            audio_bitrate: Some("96k".into()),
            ..Default::default()
        };
        convert_media(&src, &mp3, &config).unwrap();
        assert_eq!(probe(&mp3, "stream=bit_rate"), "96000");
        assert_eq!(probe(&mp3, "format_tags=title"), "Song");

        convert_media(&src, &mp3, &ProcessingConfig::default()).unwrap();
        assert_eq!(probe(&mp3, "format_tags=title"), "");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn convert_image_png_lossy_and_avif_and_max_size() {
        use std::io::Cursor;

        // Build a synthetic 64x64 photo-like textured PNG (many unique colors, non-trivial entropy)
        let mut img = image::RgbaImage::new(64, 64);
        let mut seed: u32 = 0x1234_5678;
        for (x, y, px) in img.enumerate_pixels_mut() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let r = ((x * 3) as u8).wrapping_add((seed >> 24) as u8 & 0x3f);
            let g = ((y * 3) as u8).wrapping_add((seed >> 16) as u8 & 0x3f);
            let b = (((x ^ y) * 3) as u8).wrapping_add((seed >> 8) as u8 & 0x3f);
            *px = image::Rgba([r, g, b, 255]);
        }
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .unwrap();

        // Lossy PNG conversion should quantize and be smaller than lossless truecolor
        let lossy_png = convert_image(&png_bytes, ConvertFormat::Png, &ProcessingConfig {
            quality: 60,
            ..Default::default()
        }).unwrap();
        let lossless_png = convert_image(&png_bytes, ConvertFormat::Png, &ProcessingConfig {
            no_lossy: true,
            ..Default::default()
        }).unwrap();
        assert!(lossy_png.len() < lossless_png.len(), "{} vs {}", lossy_png.len(), lossless_png.len());

        // AVIF conversion produces valid ISO BMFF ftyp box with "avif" brand
        let avif = convert_image(&png_bytes, ConvertFormat::Avif, &ProcessingConfig {
            quality: 75,
            speed: 8,
            ..Default::default()
        }).unwrap();
        assert!(avif.len() > 16);
        assert_eq!(&avif[4..12], b"ftypavif");

        // JPEG conversion with --max-size fits within target
        let jpg_full = convert_image(&png_bytes, ConvertFormat::Jpg, &ProcessingConfig {
            quality: 95,
            ..Default::default()
        }).unwrap();
        let cap = (jpg_full.len() as u64 * 2) / 3;
        let jpg_capped = convert_image(&png_bytes, ConvertFormat::Jpg, &ProcessingConfig {
            quality: 95,
            max_size: Some(cap),
            ..Default::default()
        }).unwrap();
        assert!(jpg_capped.len() as u64 <= cap, "{} > {}", jpg_capped.len(), cap);
    }

    #[test]
    fn extract_frames_supports_mkv_format_and_trim() {
        if !is_ffmpeg_available() {
            eprintln!("skipped: ffmpeg not installed");
            return;
        }
        let dir = std::env::temp_dir().join(format!("vladini_extract_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mkv = dir.join("clip.mkv");
        let status = Command::new("ffmpeg")
            .args(["-nostdin", "-y", "-loglevel", "error",
                   "-f", "lavfi", "-i", "testsrc=s=64x48:d=3"])
            .arg(&mkv)
            .status()
            .unwrap();
        assert!(status.success());

        let count = crate::processor::mp4::extract_frames(
            &mkv,
            &dir,
            1.0,
            "jpg",
            Some("0.5"),
            Some("2.5"),
        )
        .unwrap();
        assert!((1..=3).contains(&count), "expected 1..=3 frames, got {}", count);
        assert!(dir.join("clip_frames/frame_0001.jpg").is_file());

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
