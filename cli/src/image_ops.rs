use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::{DynamicImage, GenericImageView};

use crate::config::{ProcessingConfig, StripMode};
use crate::converter::{ConvertFormat, convert_image};
use crate::error::ProcessingError;
use crate::processor::png::encode_png_image;
use crate::processor::decode_image;

#[derive(Debug, Clone)]
pub struct CropOptions {
    pub aspect: Option<String>,
    pub trim: bool,
    pub tolerance: u8,
    pub x: Option<u32>,
    pub y: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// Parse an aspect ratio string like `"16:9"`, `"1:1"`, `"4/3"`.
pub fn parse_aspect_ratio(s: &str) -> Result<(u32, u32), ProcessingError> {
    let sep = if s.contains(':') { ':' } else { '/' };
    let parts: Vec<&str> = s.trim().split(sep).collect();
    if parts.len() != 2 {
        return Err(ProcessingError::Encode(format!(
            "invalid aspect ratio '{}' (expected W:H, e.g. 16:9 or 1:1)",
            s
        )));
    }
    let w: u32 = parts[0]
        .trim()
        .parse()
        .map_err(|_| ProcessingError::Encode(format!("invalid aspect width in '{}'", s)))?;
    let h: u32 = parts[1]
        .trim()
        .parse()
        .map_err(|_| ProcessingError::Encode(format!("invalid aspect height in '{}'", s)))?;
    if w == 0 || h == 0 {
        return Err(ProcessingError::Encode(format!(
            "aspect ratio dimensions must be non-zero: '{}'",
            s
        )));
    }
    Ok((w, h))
}

/// Center-crop `img` to the largest sub-rectangle matching `w_ratio : h_ratio`.
pub fn crop_aspect(img: &DynamicImage, w_ratio: u32, h_ratio: u32) -> DynamicImage {
    let (iw, ih) = img.dimensions();
    if iw == 0 || ih == 0 {
        return img.clone();
    }
    let lhs = (iw as u64) * (h_ratio as u64);
    let rhs = (ih as u64) * (w_ratio as u64);

    let (cw, ch) = if lhs > rhs {
        // Image is wider than target aspect: constrain width
        let target_w = ((ih as u64) * (w_ratio as u64) / (h_ratio as u64)).max(1) as u32;
        (target_w.min(iw), ih)
    } else if lhs < rhs {
        // Image is taller than target aspect: constrain height
        let target_h = ((iw as u64) * (h_ratio as u64) / (w_ratio as u64)).max(1) as u32;
        (iw, target_h.min(ih))
    } else {
        return img.clone();
    };

    let x = (iw - cw) / 2;
    let y = (ih - ch) / 2;
    img.crop_imm(x, y, cw, ch)
}

/// Auto-trim uniform or transparent borders matching the top-left corner pixel within `tolerance`.
pub fn auto_trim(img: &DynamicImage, tolerance: u8) -> DynamicImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return img.clone();
    }

    let bg = *rgba.get_pixel(0, 0);
    let bg_transparent = bg[3] <= tolerance;
    let tol = tolerance as i16;

    let is_border = |px: &image::Rgba<u8>| -> bool {
        if bg_transparent {
            px[3] <= tolerance
        } else {
            (px[0] as i16 - bg[0] as i16).abs() <= tol
                && (px[1] as i16 - bg[1] as i16).abs() <= tol
                && (px[2] as i16 - bg[2] as i16).abs() <= tol
                && (px[3] as i16 - bg[3] as i16).abs() <= tol
        }
    };

    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut found = false;

    for y in 0..h {
        for x in 0..w {
            if !is_border(rgba.get_pixel(x, y)) {
                found = true;
                if x < min_x {
                    min_x = x;
                }
                if y < min_y {
                    min_y = y;
                }
                if x > max_x {
                    max_x = x;
                }
                if y > max_y {
                    max_y = y;
                }
            }
        }
    }

    if !found {
        return img.clone();
    }

    img.crop_imm(min_x, min_y, max_x - min_x + 1, max_y - min_y + 1)
}

/// Crop an image using `--trim`, `--aspect`, and/or manual `--x/--y/--width/--height`.
pub fn apply_crop(img: DynamicImage, opts: &CropOptions) -> Result<DynamicImage, ProcessingError> {
    let has_manual = opts.x.is_some()
        || opts.y.is_some()
        || opts.width.is_some()
        || opts.height.is_some();

    if !opts.trim && opts.aspect.is_none() && !has_manual {
        return Err(ProcessingError::Encode(
            "pass at least one of --trim, --aspect W:H, or --x/--y/--width/--height".to_string(),
        ));
    }

    let mut out = img;

    if opts.trim {
        out = auto_trim(&out, opts.tolerance);
    }

    if has_manual {
        let (iw, ih) = out.dimensions();
        let x = opts.x.unwrap_or(0);
        let y = opts.y.unwrap_or(0);
        if x >= iw || y >= ih {
            return Err(ProcessingError::Encode(format!(
                "crop offset ({}, {}) is outside image bounds ({}x{})",
                x, y, iw, ih
            )));
        }
        let cw = opts.width.unwrap_or(iw - x).min(iw - x);
        let ch = opts.height.unwrap_or(ih - y).min(ih - y);
        if cw == 0 || ch == 0 {
            return Err(ProcessingError::Encode(
                "crop width and height must be non-zero".to_string(),
            ));
        }
        out = out.crop_imm(x, y, cw, ch);
    }

    if let Some(ref aspect) = opts.aspect {
        let (wr, hr) = parse_aspect_ratio(aspect)?;
        out = crop_aspect(&out, wr, hr);
    }

    Ok(out)
}

/// Decode, crop, and re-encode an image preserving its target extension format.
pub fn crop_image_bytes(
    input: &[u8],
    output_ext: &str,
    opts: &CropOptions,
) -> Result<Vec<u8>, ProcessingError> {
    let img = decode_image(input, None)?;
    let cropped = apply_crop(img, opts)?;

    let mut buf = Vec::new();
    match output_ext.to_ascii_lowercase().as_str() {
        "png" => {
            let cfg = ProcessingConfig {
                no_lossy: true,
                strip: StripMode::All,
                ..Default::default()
            };
            return encode_png_image(&cropped, &cfg);
        }
        "jpg" | "jpeg" => {
            let rgb = cropped.to_rgb8();
            return crate::processor::jpg::encode_jpeg_rgb(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                92,
            );
        }
        "webp" => {
            let rgba = cropped.to_rgba8();
            let enc = webp::Encoder::from_rgba(rgba.as_raw(), rgba.width(), rgba.height());
            return Ok(enc.encode(90.0).to_vec());
        }
        _ => {
            let fmt = image::ImageFormat::from_extension(output_ext)
                .unwrap_or(image::ImageFormat::Png);
            cropped
                .write_to(&mut Cursor::new(&mut buf), fmt)
                .map_err(|e| ProcessingError::Encode(e.to_string()))?;
            Ok(buf)
        }
    }
}

/// Pack one or more PNG images `(width, height, png_bytes)` into a standard multi-size `.ico` file.
pub fn build_ico(entries: &[(u32, u32, Vec<u8>)]) -> Vec<u8> {
    let count = entries.len() as u16;
    let mut out = Vec::new();

    // ICONDIR header (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (ICO)
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6u32 + (entries.len() as u32) * 16;
    for (w, h, png) in entries {
        let bw = if *w >= 256 { 0u8 } else { *w as u8 };
        let bh = if *h >= 256 { 0u8 } else { *h as u8 };
        out.push(bw);
        out.push(bh);
        out.push(0); // color palette count
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // color planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(png.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }

    for (_, _, png) in entries {
        out.extend_from_slice(png);
    }

    out
}

/// Generate a complete web favicon pack from a source image into `output_dir`.
pub fn generate_favicons(
    input_path: &Path,
    output_dir: &Path,
    site_name: &str,
) -> Result<Vec<PathBuf>, ProcessingError> {
    let raw = fs::read(input_path).map_err(|e| ProcessingError::ReadFile {
        path: input_path.to_path_buf(),
        source: e,
    })?;
    let img = decode_image(&raw, None)?;
    let square = crop_aspect(&img, 1, 1);

    fs::create_dir_all(output_dir).map_err(|e| ProcessingError::WriteFile {
        path: output_dir.to_path_buf(),
        source: e,
    })?;

    let lossless_cfg = ProcessingConfig {
        no_lossy: true,
        strip: StripMode::All,
        ..Default::default()
    };

    let render_png = |size: u32| -> Result<Vec<u8>, ProcessingError> {
        let resized = square.resize_exact(size, size, image::imageops::FilterType::Lanczos3);
        encode_png_image(&resized, &lossless_cfg)
    };

    let png16 = render_png(16)?;
    let png32 = render_png(32)?;
    let png48 = render_png(48)?;
    let png180 = render_png(180)?;
    let png192 = render_png(192)?;
    let png512 = render_png(512)?;

    let ico = build_ico(&[(16, 16, png16.clone()), (32, 32, png32.clone()), (48, 48, png48)]);

    let manifest = serde_json::json!({
        "name": site_name,
        "short_name": site_name,
        "icons": [
            {
                "src": "/android-chrome-192x192.png",
                "sizes": "192x192",
                "type": "image/png"
            },
            {
                "src": "/android-chrome-512x512.png",
                "sizes": "512x512",
                "type": "image/png"
            }
        ],
        "theme_color": "#ffffff",
        "background_color": "#ffffff",
        "display": "standalone"
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| ProcessingError::Encode(e.to_string()))?;

    let files: Vec<(&str, Vec<u8>)> = vec![
        ("favicon.ico", ico),
        ("favicon-16x16.png", png16),
        ("favicon-32x32.png", png32),
        ("apple-touch-icon.png", png180),
        ("android-chrome-192x192.png", png192),
        ("android-chrome-512x512.png", png512),
        ("site.webmanifest", manifest_bytes),
    ];

    let mut written = Vec::with_capacity(files.len());
    for (name, bytes) in files {
        let path = output_dir.join(name);
        fs::write(&path, bytes).map_err(|e| ProcessingError::WriteFile {
            path: path.clone(),
            source: e,
        })?;
        written.push(path);
    }

    Ok(written)
}

/// Read an image from the OS clipboard as PNG bytes and convert/compress it to `output_path`.
pub fn paste_clipboard_image(
    output_path: &Path,
    config: &ProcessingConfig,
) -> Result<(usize, usize), ProcessingError> {
    let ext = output_path
        .extension()
        .and_then(|e| e.to_str())
        .ok_or_else(|| {
            ProcessingError::UnsupportedFormat(
                "output path must have an extension (.png, .jpg, .webp, .avif)".to_string(),
            )
        })?;
    let target_format = ConvertFormat::from_str(ext).ok_or_else(|| {
        ProcessingError::UnsupportedFormat(format!(
            "unsupported paste output format '.{}' (use png, jpg, webp, or avif)",
            ext
        ))
    })?;

    let png_bytes = read_clipboard_png()?;
    let raw_len = png_bytes.len();
    let encoded = convert_image(&png_bytes, target_format, config)?;

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| ProcessingError::WriteFile {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }
    }
    fs::write(output_path, &encoded).map_err(|e| ProcessingError::WriteFile {
        path: output_path.to_path_buf(),
        source: e,
    })?;

    Ok((raw_len, encoded.len()))
}

fn read_clipboard_png() -> Result<Vec<u8>, ProcessingError> {
    let temp = std::env::temp_dir().join(format!("vladini_clip_{}.png", std::process::id()));
    let _ = fs::remove_file(&temp);

    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "try\n\
             set pngData to the clipboard as «class PNGf»\n\
             set f to open for access POSIX file \"{}\" with write permission\n\
             set eof of f to 0\n\
             write pngData to f\n\
             close access f\n\
             on error errMsg\n\
             error errMsg\n\
             end try",
            temp.to_string_lossy().replace('"', "\\\"")
        );
        let out = Command::new("osascript")
            .arg("-e")
            .arg(script)
            .output()
            .map_err(|e| ProcessingError::Decode(format!("Failed to execute osascript: {}", e)))?;
        if !out.status.success() {
            let _ = fs::remove_file(&temp);
            return Err(ProcessingError::Decode(
                "Clipboard does not contain an image (copy an image or screenshot first)".to_string(),
            ));
        }
        let bytes = fs::read(&temp).map_err(|e| ProcessingError::ReadFile {
            path: temp.clone(),
            source: e,
        });
        let _ = fs::remove_file(&temp);
        return bytes;
    }

    #[cfg(target_os = "windows")]
    {
        let ps = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             $img = [System.Windows.Forms.Clipboard]::GetImage(); \
             if ($null -eq $img) {{ exit 1 }}; \
             $img.Save('{}', [System.Drawing.Imaging.ImageFormat]::Png)",
            temp.to_string_lossy().replace('\'', "''")
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .output()
            .map_err(|e| ProcessingError::Decode(format!("Failed to execute powershell: {}", e)))?;
        if !out.status.success() {
            let _ = fs::remove_file(&temp);
            return Err(ProcessingError::Decode(
                "Clipboard does not contain an image (copy an image or screenshot first)".to_string(),
            ));
        }
        let bytes = fs::read(&temp).map_err(|e| ProcessingError::ReadFile {
            path: temp.clone(),
            source: e,
        });
        let _ = fs::remove_file(&temp);
        return bytes;
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = temp;
        for (bin, args) in [
            ("wl-paste", &["--type", "image/png"][..]),
            ("xclip", &["-selection", "clipboard", "-t", "image/png", "-o"][..]),
        ] {
            if let Ok(out) = Command::new(bin).args(args).output() {
                if out.status.success() && !out.stdout.is_empty() {
                    return Ok(out.stdout);
                }
            }
        }
        Err(ProcessingError::Decode(
            "Clipboard image read failed (install wl-clipboard or xclip and copy an image)".to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_aspect_and_auto_trim_work() {
        // 200x100 -> 1:1 should become 100x100
        let wide = DynamicImage::new_rgba8(200, 100);
        let sq = crop_aspect(&wide, 1, 1);
        assert_eq!(sq.dimensions(), (100, 100));

        // 100x100 transparent canvas with a 20x30 opaque red box at (10, 15)
        let mut rgba = image::RgbaImage::from_pixel(100, 100, image::Rgba([0, 0, 0, 0]));
        for y in 15..45 {
            for x in 10..30 {
                rgba.put_pixel(x, y, image::Rgba([255, 0, 0, 255]));
            }
        }
        let trimmed = auto_trim(&DynamicImage::ImageRgba8(rgba), 5);
        assert_eq!(trimmed.dimensions(), (20, 30));
    }

    #[test]
    fn generate_favicons_creates_valid_pack() {
        let dir = std::env::temp_dir().join(format!("vladini_fav_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let src = dir.join("logo.png");
        let img = image::RgbaImage::from_pixel(256, 128, image::Rgba([30, 144, 255, 255]));
        DynamicImage::ImageRgba8(img).save(&src).unwrap();

        let out_dir = dir.join("favs");
        let created = generate_favicons(&src, &out_dir, "MyApp").unwrap();
        assert_eq!(created.len(), 7);

        let ico = fs::read(out_dir.join("favicon.ico")).unwrap();
        // ICO header: 00 00 01 00 03 00 (3 embedded sizes)
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 3, 0]);

        let manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(out_dir.join("site.webmanifest")).unwrap()).unwrap();
        assert_eq!(manifest["name"], "MyApp");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn crop_edge_cases_solid_border_uniform_and_manual_rect() {
        assert_eq!(parse_aspect_ratio("16:9").unwrap(), (16, 9));
        assert_eq!(parse_aspect_ratio("4/3").unwrap(), (4, 3));
        assert!(parse_aspect_ratio("0:9").is_err());
        assert!(parse_aspect_ratio("bad").is_err());

        // Solid white border around a 12x8 black box
        let mut solid = image::RgbaImage::from_pixel(40, 30, image::Rgba([255, 255, 255, 255]));
        for y in 5..13 {
            for x in 10..22 {
                solid.put_pixel(x, y, image::Rgba([0, 0, 0, 255]));
            }
        }
        assert_eq!(auto_trim(&DynamicImage::ImageRgba8(solid), 5).dimensions(), (12, 8));

        // Completely uniform image must not panic or collapse to 0x0
        let uniform = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            20,
            20,
            image::Rgba([128, 128, 128, 255]),
        ));
        assert_eq!(auto_trim(&uniform, 10).dimensions(), (20, 20));

        // Manual crop + out-of-bounds guard + empty options guard
        let manual = apply_crop(
            uniform.clone(),
            &CropOptions {
                aspect: None,
                trim: false,
                tolerance: 10,
                x: Some(5),
                y: Some(5),
                width: Some(10),
                height: Some(8),
            },
        )
        .unwrap();
        assert_eq!(manual.dimensions(), (10, 8));

        assert!(apply_crop(
            uniform.clone(),
            &CropOptions {
                aspect: None,
                trim: false,
                tolerance: 10,
                x: Some(50),
                y: None,
                width: None,
                height: None,
            },
        )
        .is_err());

        assert!(apply_crop(
            uniform,
            &CropOptions {
                aspect: None,
                trim: false,
                tolerance: 10,
                x: None,
                y: None,
                width: None,
                height: None,
            },
        )
        .is_err());
    }
}
