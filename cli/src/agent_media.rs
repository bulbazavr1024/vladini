use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::{DynamicImage, Rgba, RgbaImage};
use serde_json::{Value, json};

use crate::config::ProcessingConfig;
use crate::converter::{ConvertFormat, convert_image};
use crate::error::ProcessingError;
use crate::processor::decode_image;
use crate::processor::mp4::is_ffmpeg_available;

pub struct StoryboardReport {
    pub output: PathBuf,
    pub frames: usize,
    pub cols: u32,
    pub rows: u32,
    pub width: u32,
    pub height: u32,
    pub duration_secs: f64,
    pub timestamps: Vec<String>,
}

impl StoryboardReport {
    pub fn to_json(&self) -> Value {
        json!({
            "output": self.output.display().to_string(),
            "frames": self.frames,
            "cols": self.cols,
            "rows": self.rows,
            "width": self.width,
            "height": self.height,
            "duration_secs": (self.duration_secs * 100.0).round() / 100.0,
            "timestamps": self.timestamps,
        })
    }
}

pub struct DiffReport {
    pub before: PathBuf,
    pub after: PathBuf,
    pub before_dims: (u32, u32),
    pub after_dims: (u32, u32),
    pub size_mismatch: bool,
    pub total_pixels: u64,
    pub changed_pixels: u64,
    pub changed_pct: f64,
    pub mean_abs_diff: f64,
    pub bounding_box: Option<[u32; 4]>, // [x, y, width, height]
    pub diff_output: Option<PathBuf>,
}

impl DiffReport {
    pub fn to_json(&self) -> Value {
        json!({
            "before": self.before.display().to_string(),
            "after": self.after.display().to_string(),
            "before_dims": [self.before_dims.0, self.before_dims.1],
            "after_dims": [self.after_dims.0, self.after_dims.1],
            "size_mismatch": self.size_mismatch,
            "identical": self.changed_pixels == 0 && !self.size_mismatch,
            "total_pixels": self.total_pixels,
            "changed_pixels": self.changed_pixels,
            "changed_pct": (self.changed_pct * 1000.0).round() / 1000.0,
            "mean_abs_diff": (self.mean_abs_diff * 1000.0).round() / 1000.0,
            "bounding_box": self.bounding_box.map(|[x, y, w, h]| json!({
                "x": x, "y": y, "width": w, "height": h
            })),
            "diff_output": self.diff_output.as_ref().map(|p| p.display().to_string()),
        })
    }
}

/// Generate a tiled contact-sheet image with timestamp badges from a video file.
pub fn generate_storyboard(
    input: &Path,
    output: &Path,
    cols: u32,
    rows: u32,
    tile_width: u32,
    start: Option<&str>,
    end: Option<&str>,
) -> Result<StoryboardReport, ProcessingError> {
    if !is_ffmpeg_available() {
        return Err(ProcessingError::Encode(
            "ffmpeg not found - storyboard requires ffmpeg".to_string(),
        ));
    }
    if cols == 0 || rows == 0 || tile_width < 16 {
        return Err(ProcessingError::Encode(
            "cols/rows must be >= 1 and width >= 16".to_string(),
        ));
    }

    let total_dur = probe_duration(input).unwrap_or(10.0);
    let start_sec = start.and_then(parse_ts).unwrap_or(0.0);
    let end_sec = end.and_then(parse_ts).unwrap_or(total_dur).min(total_dur);
    let span = (end_sec - start_sec).max(0.1);

    let max_frames = (cols * rows) as usize;
    let fps = (max_frames as f64) / span;

    let temp_dir = std::env::temp_dir().join(format!(
        "vladini_sb_{}_{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).map_err(|e| ProcessingError::WriteFile {
        path: temp_dir.clone(),
        source: e,
    })?;

    let result = (|| -> Result<StoryboardReport, ProcessingError> {
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
        if let Some(s) = start {
            cmd.arg("-ss").arg(s);
        }
        if let Some(e) = end {
            cmd.arg("-to").arg(e);
        }
        cmd.arg("-i").arg(input);
        cmd.arg("-vf")
            .arg(format!("fps={:.6},scale={}:-2", fps, tile_width));
        cmd.args(["-frames:v", &max_frames.to_string()]);
        cmd.arg(temp_dir.join("tile_%04d.png"));

        let out = cmd
            .output()
            .map_err(|e| ProcessingError::Encode(format!("Failed to execute ffmpeg: {}", e)))?;
        if !out.status.success() {
            return Err(ProcessingError::Encode(format!(
                "ffmpeg storyboard failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }

        let mut frame_paths: Vec<PathBuf> = fs::read_dir(&temp_dir)
            .map_err(|e| ProcessingError::ReadFile {
                path: temp_dir.clone(),
                source: e,
            })?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("png"))
            .collect();
        frame_paths.sort();

        if frame_paths.is_empty() {
            return Err(ProcessingError::Encode(
                "ffmpeg produced 0 frames for storyboard".to_string(),
            ));
        }

        let mut decoded_frames = Vec::with_capacity(frame_paths.len());
        for p in &frame_paths {
            let bytes = fs::read(p).map_err(|e| ProcessingError::ReadFile {
                path: p.clone(),
                source: e,
            })?;
            decoded_frames.push(decode_image(&bytes, Some(image::ImageFormat::Png))?.to_rgba8());
        }

        let (tw, th) = decoded_frames[0].dimensions();
        let actual_rows = ((decoded_frames.len() as u32) + cols - 1) / cols;
        let actual_cols = cols.min(decoded_frames.len() as u32);
        let pad = 4u32;
        let canvas_w = actual_cols * tw + (actual_cols + 1) * pad;
        let canvas_h = actual_rows * th + (actual_rows + 1) * pad;

        let mut canvas = RgbaImage::from_pixel(canvas_w, canvas_h, Rgba([20, 20, 24, 255]));
        let mut timestamps = Vec::with_capacity(decoded_frames.len());
        let frame_count = decoded_frames.len();

        for (i, frame) in decoded_frames.iter().enumerate() {
            let col = (i as u32) % actual_cols;
            let row = (i as u32) / actual_cols;
            let ox = pad + col * (tw + pad);
            let oy = pad + row * (th + pad);

            for y in 0..th.min(frame.height()) {
                for x in 0..tw.min(frame.width()) {
                    canvas.put_pixel(ox + x, oy + y, *frame.get_pixel(x, y));
                }
            }

            let ts_sec = start_sec + (i as f64 + 0.5) * (span / frame_count as f64);
            let label = format_timestamp(ts_sec);
            draw_timestamp_badge(&mut canvas, ox, oy, tw, th, &label);
            timestamps.push(label);
        }

        let mut png_buf = Vec::new();
        DynamicImage::ImageRgba8(canvas)
            .write_to(&mut std::io::Cursor::new(&mut png_buf), image::ImageFormat::Png)
            .map_err(|e| ProcessingError::Encode(e.to_string()))?;

        let target_fmt = output
            .extension()
            .and_then(|e| e.to_str())
            .and_then(ConvertFormat::from_str)
            .unwrap_or(ConvertFormat::Jpg);
        let cfg = ProcessingConfig {
            quality: 85,
            ..Default::default()
        };
        let encoded = convert_image(&png_buf, target_fmt, &cfg)?;

        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| ProcessingError::WriteFile {
                    path: parent.to_path_buf(),
                    source: e,
                })?;
            }
        }
        fs::write(output, encoded).map_err(|e| ProcessingError::WriteFile {
            path: output.to_path_buf(),
            source: e,
        })?;

        Ok(StoryboardReport {
            output: output.to_path_buf(),
            frames: frame_count,
            cols: actual_cols,
            rows: actual_rows,
            width: canvas_w,
            height: canvas_h,
            duration_secs: span,
            timestamps,
        })
    })();

    let _ = fs::remove_dir_all(&temp_dir);
    result
}

/// Compare two images pixel-by-pixel and optionally render a highlighted visual diff image.
pub fn visual_diff(
    before_path: &Path,
    after_path: &Path,
    diff_output: Option<&Path>,
    threshold: u8,
) -> Result<DiffReport, ProcessingError> {
    let b_bytes = fs::read(before_path).map_err(|e| ProcessingError::ReadFile {
        path: before_path.to_path_buf(),
        source: e,
    })?;
    let a_bytes = fs::read(after_path).map_err(|e| ProcessingError::ReadFile {
        path: after_path.to_path_buf(),
        source: e,
    })?;

    let img_b = decode_image(&b_bytes, None)?.to_rgba8();
    let img_a = decode_image(&a_bytes, None)?.to_rgba8();
    let before_dims = img_b.dimensions();
    let after_dims = img_a.dimensions();
    let size_mismatch = before_dims != after_dims;

    let max_w = before_dims.0.max(after_dims.0);
    let max_h = before_dims.1.max(after_dims.1);
    let total_pixels = (max_w as u64) * (max_h as u64);

    let mut diff_img = diff_output.map(|_| RgbaImage::new(max_w, max_h));
    let mut changed_pixels = 0u64;
    let mut sum_diff = 0u64;
    let mut min_x = max_w;
    let mut min_y = max_h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;

    for y in 0..max_h {
        for x in 0..max_w {
            let pb = (x < before_dims.0 && y < before_dims.1).then(|| *img_b.get_pixel(x, y));
            let pa = (x < after_dims.0 && y < after_dims.1).then(|| *img_a.get_pixel(x, y));

            let (delta, is_changed) = match (pb, pa) {
                (Some(b), Some(a)) => {
                    let dr = (a[0] as i16 - b[0] as i16).unsigned_abs() as u8;
                    let dg = (a[1] as i16 - b[1] as i16).unsigned_abs() as u8;
                    let db = (a[2] as i16 - b[2] as i16).unsigned_abs() as u8;
                    let da = (a[3] as i16 - b[3] as i16).unsigned_abs() as u8;
                    let m = dr.max(dg).max(db).max(da);
                    (m, m > threshold)
                }
                _ => (255u8, true),
            };

            sum_diff += delta as u64;
            if is_changed {
                changed_pixels += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }

            if let Some(ref mut out) = diff_img {
                if is_changed {
                    out.put_pixel(x, y, Rgba([255, 48, 48, 255]));
                } else if let Some(a) = pa {
                    let lum = ((a[0] as u32 * 30 + a[1] as u32 * 59 + a[2] as u32 * 11) / 100) as u8;
                    let dimmed = lum / 3;
                    out.put_pixel(x, y, Rgba([dimmed, dimmed, dimmed, 255]));
                } else {
                    out.put_pixel(x, y, Rgba([0, 0, 0, 255]));
                }
            }
        }
    }

    let bbox = if changed_pixels > 0 {
        Some([min_x, min_y, max_x - min_x + 1, max_y - min_y + 1])
    } else {
        None
    };

    if let (Some(out_path), Some(mut canvas)) = (diff_output, diff_img) {
        if let Some([bx, by, bw, bh]) = bbox {
            draw_rect_outline(&mut canvas, bx, by, bw, bh, Rgba([0, 220, 255, 255]));
        }
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| ProcessingError::WriteFile {
                    path: parent.to_path_buf(),
                    source: e,
                })?;
            }
        }
        DynamicImage::ImageRgba8(canvas)
            .save(out_path)
            .map_err(|e| ProcessingError::Encode(e.to_string()))?;
    }

    let changed_pct = if total_pixels > 0 {
        (changed_pixels as f64 / total_pixels as f64) * 100.0
    } else {
        0.0
    };
    let mean_abs_diff = if total_pixels > 0 {
        sum_diff as f64 / total_pixels as f64
    } else {
        0.0
    };

    Ok(DiffReport {
        before: before_path.to_path_buf(),
        after: after_path.to_path_buf(),
        before_dims,
        after_dims,
        size_mismatch,
        total_pixels,
        changed_pixels,
        changed_pct,
        mean_abs_diff,
        bounding_box: bbox,
        diff_output: diff_output.map(Path::to_path_buf),
    })
}

fn draw_rect_outline(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, color: Rgba<u8>) {
    let (iw, ih) = img.dimensions();
    let x1 = (x + w).min(iw).saturating_sub(1);
    let y1 = (y + h).min(ih).saturating_sub(1);
    for px in x..=x1 {
        if y < ih {
            img.put_pixel(px, y, color);
        }
        if y1 < ih {
            img.put_pixel(px, y1, color);
        }
    }
    for py in y..=y1 {
        if x < iw {
            img.put_pixel(x, py, color);
        }
        if x1 < iw {
            img.put_pixel(x1, py, color);
        }
    }
}

fn probe_duration(input: &Path) -> Option<f64> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
        .arg(input)
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn parse_ts(s: &str) -> Option<f64> {
    let parts: Vec<f64> = s.trim().split(':').map(|p| p.parse::<f64>().ok()).collect::<Option<_>>()?;
    match parts.as_slice() {
        [sec] => Some(*sec),
        [min, sec] => Some(min * 60.0 + sec),
        [hr, min, sec] => Some(hr * 3600.0 + min * 60.0 + sec),
        _ => None,
    }
}

fn format_timestamp(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{:02}:{:02}:{:02}", h, m, s)
    } else {
        format!("{:02}:{:02}", m, s)
    }
}

/// 5x7 pixel font for digits `0-9` and `:` (zero external font dependencies).
fn glyph_5x7(c: char) -> [u8; 7] {
    match c {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        ':' => [0b00000, 0b00100, 0b00100, 0b00000, 0b00100, 0b00100, 0b00000],
        _ => [0; 7],
    }
}

fn draw_timestamp_badge(canvas: &mut RgbaImage, ox: u32, oy: u32, tw: u32, th: u32, label: &str) {
    let scale = if tw >= 320 { 2u32 } else { 1u32 };
    let char_w = 5 * scale;
    let char_h = 7 * scale;
    let gap = scale;
    let pad_x = 4 * scale;
    let pad_y = 3 * scale;
    let text_w = (label.len() as u32) * (char_w + gap).saturating_sub(0);
    let text_w = text_w.saturating_sub(gap);
    let box_w = text_w + pad_x * 2;
    let box_h = char_h + pad_y * 2;

    if box_w + 4 > tw || box_h + 4 > th {
        return;
    }

    let bx = ox + tw - box_w - 4;
    let by = oy + th - box_h - 4;

    // Semi-transparent dark pill background
    for y in by..(by + box_h) {
        for x in bx..(bx + box_w) {
            let p = *canvas.get_pixel(x, y);
            canvas.put_pixel(
                x,
                y,
                Rgba([p[0] / 4, p[1] / 4, p[2] / 4, 255]),
            );
        }
    }

    // White bitmap text
    let mut cx = bx + pad_x;
    let cy = by + pad_y;
    for ch in label.chars() {
        let rows = glyph_5x7(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5u32 {
                if (bits >> (4 - rx)) & 1 == 1 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            canvas.put_pixel(
                                cx + rx * scale + sx,
                                cy + (ry as u32) * scale + sy,
                                Rgba([255, 255, 255, 255]),
                            );
                        }
                    }
                }
            }
        }
        cx += char_w + gap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visual_diff_detects_changed_region_and_bbox() {
        let dir = std::env::temp_dir().join(format!("vladini_diff_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p1 = dir.join("before.png");
        let p2 = dir.join("after.png");
        let diff_p = dir.join("diff.png");

        let img1 = RgbaImage::from_pixel(50, 40, Rgba([100, 100, 100, 255]));
        let mut img2 = img1.clone();
        for y in 10..20 {
            for x in 15..25 {
                img2.put_pixel(x, y, Rgba([255, 0, 0, 255]));
            }
        }
        DynamicImage::ImageRgba8(img1).save(&p1).unwrap();
        DynamicImage::ImageRgba8(img2).save(&p2).unwrap();

        let rep = visual_diff(&p1, &p2, Some(&diff_p), 10).unwrap();
        assert_eq!(rep.total_pixels, 2000);
        assert_eq!(rep.changed_pixels, 100);
        assert_eq!(rep.bounding_box, Some([15, 10, 10, 10]));
        assert!(diff_p.is_file());

        // Identical images -> 0 changed pixels, no bbox, JSON identical: true
        let same = visual_diff(&p1, &p1, None, 10).unwrap();
        assert_eq!(same.changed_pixels, 0);
        assert_eq!(same.bounding_box, None);
        assert_eq!(same.to_json()["identical"], true);

        // Threshold filters minor differences
        let p_slight = dir.join("slight.png");
        let slight = RgbaImage::from_pixel(50, 40, Rgba([105, 100, 100, 255]));
        DynamicImage::ImageRgba8(slight).save(&p_slight).unwrap();
        assert_eq!(visual_diff(&p1, &p_slight, None, 10).unwrap().changed_pixels, 0);
        assert_eq!(visual_diff(&p1, &p_slight, None, 2).unwrap().changed_pixels, 2000);

        // Mismatched dimensions flag size_mismatch
        let p_big = dir.join("big.png");
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(60, 40, Rgba([100, 100, 100, 255])))
            .save(&p_big)
            .unwrap();
        let mismatch = visual_diff(&p1, &p_big, None, 10).unwrap();
        assert!(mismatch.size_mismatch);
        assert_eq!(mismatch.changed_pixels, 400);

        // Storyboard invalid args
        assert!(generate_storyboard(&p1, &dir.join("s.jpg"), 0, 2, 160, None, None).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn storyboard_generates_grid_from_video() {
        if !is_ffmpeg_available() {
            eprintln!("skipped: ffmpeg not installed");
            return;
        }
        let dir = std::env::temp_dir().join(format!("vladini_sb_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let vid = dir.join("clip.mp4");
        let status = Command::new("ffmpeg")
            .args(["-nostdin", "-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=s=160x90:d=4", "-c:v", "libx264"])
            .arg(&vid)
            .status()
            .unwrap();
        assert!(status.success());

        let sheet = dir.join("sheet.jpg");
        let rep = generate_storyboard(&vid, &sheet, 2, 2, 160, None, None).unwrap();
        assert!(rep.frames >= 2);
        assert!(sheet.is_file());

        let _ = fs::remove_dir_all(&dir);
    }
}
