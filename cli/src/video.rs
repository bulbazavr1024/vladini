use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::ProcessingError;
use crate::processor::mp4::is_ffmpeg_available;

/// Build an ffmpeg `atempo` filter chain for any positive playback speed multiplier.
/// ffmpeg's `atempo` accepts 0.5..=2.0 per stage, so values outside that range are chained.
pub fn atempo_chain(rate: f32) -> Result<String, ProcessingError> {
    if !rate.is_finite() || rate <= 0.0 {
        return Err(ProcessingError::Encode(format!(
            "speed-rate must be positive (got {})",
            rate
        )));
    }
    let mut parts = Vec::new();
    let mut r = rate as f64;
    while r > 2.0 {
        parts.push("atempo=2.0".to_string());
        r /= 2.0;
    }
    while r < 0.5 {
        parts.push("atempo=0.5".to_string());
        r /= 0.5;
    }
    parts.push(format!("atempo={:.4}", r));
    Ok(parts.join(","))
}

/// Build an ffmpeg `setpts` video speed filter for `rate` (e.g. 2.0 -> `setpts=0.500000*PTS`).
pub fn video_speed_filter(rate: f32) -> Result<String, ProcessingError> {
    if !rate.is_finite() || rate <= 0.0 {
        return Err(ProcessingError::Encode(format!(
            "speed-rate must be positive (got {})",
            rate
        )));
    }
    Ok(format!("setpts={:.6}*PTS", 1.0 / rate as f64))
}

fn ensure_ffmpeg() -> Result<(), ProcessingError> {
    if !is_ffmpeg_available() {
        return Err(ProcessingError::Encode(
            "ffmpeg not found - video/audio operations require ffmpeg".to_string(),
        ));
    }
    Ok(())
}

fn same_canonical_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => a == b,
    }
}

/// Trim a video or audio file. Uses fast lossless stream copy (`-c copy`) by default,
/// or re-encodes when `reencode` is true for frame-accurate cuts.
pub fn trim_media(
    input: &Path,
    output: &Path,
    start: Option<&str>,
    end: Option<&str>,
    reencode: bool,
    mute: bool,
) -> Result<(), ProcessingError> {
    ensure_ffmpeg()?;

    if start.is_none() && end.is_none() {
        return Err(ProcessingError::Encode(
            "pass at least one of --start or --end to trim".to_string(),
        ));
    }
    if same_canonical_path(input, output) {
        return Err(ProcessingError::Encode(
            "input and output are the same file - pass a different output path".to_string(),
        ));
    }
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| ProcessingError::WriteFile {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }
    }

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    if let Some(s) = start {
        cmd.arg("-ss").arg(s);
    }
    if let Some(e) = end {
        cmd.arg("-to").arg(e);
    }
    cmd.arg("-i").arg(input);

    if mute {
        cmd.arg("-an");
    }
    if !reencode {
        if mute {
            cmd.args(["-c:v", "copy"]);
        } else {
            cmd.args(["-c", "copy"]);
        }
    }
    cmd.arg(output);

    let out = cmd
        .output()
        .map_err(|e| ProcessingError::Encode(format!("Failed to execute ffmpeg: {}", e)))?;
    if !out.status.success() {
        return Err(ProcessingError::Encode(format!(
            "ffmpeg trim failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

/// Concatenate 2+ media files into `output`. Tries instant stream copy first unless `reencode` is set,
/// and automatically falls back to re-encoding if inputs have mismatched streams.
pub fn concat_media(
    inputs: &[PathBuf],
    output: &Path,
    reencode: bool,
) -> Result<(), ProcessingError> {
    ensure_ffmpeg()?;

    if inputs.len() < 2 {
        return Err(ProcessingError::Encode(
            "concat requires at least 2 input files".to_string(),
        ));
    }
    for inp in inputs {
        if !inp.is_file() {
            return Err(ProcessingError::ReadFile {
                path: inp.clone(),
                source: std::io::Error::new(std::io::ErrorKind::NotFound, "input file not found"),
            });
        }
        if same_canonical_path(inp, output) {
            return Err(ProcessingError::Encode(format!(
                "output {} matches one of the inputs - choose a different output path",
                output.display()
            )));
        }
    }
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| ProcessingError::WriteFile {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }
    }

    let list_path = std::env::temp_dir().join(format!(
        "vladini_concat_{}_{:?}.txt",
        std::process::id(),
        std::thread::current().id()
    ));

    let mut list_body = String::new();
    for inp in inputs {
        let abs = inp.canonicalize().unwrap_or_else(|_| inp.clone());
        let raw = abs.to_string_lossy();
        // Windows canonicalize() produces `\\?\C:\...` verbatim paths that ffmpeg concat rejects
        let normalized = if cfg!(windows) {
            raw.strip_prefix(r"\\?\").unwrap_or(&raw).replace('\\', "/")
        } else {
            raw.into_owned()
        };
        let escaped = normalized.replace('\'', "'\\''");
        list_body.push_str(&format!("file '{}'\n", escaped));
    }
    fs::write(&list_path, &list_body).map_err(|e| ProcessingError::WriteFile {
        path: list_path.clone(),
        source: e,
    })?;

    let run_concat_demuxer = |copy: bool| -> Result<std::process::Output, ProcessingError> {
        let mut cmd = Command::new("ffmpeg");
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
        cmd.args(["-f", "concat", "-safe", "0", "-i"]).arg(&list_path);
        if copy {
            cmd.args(["-c", "copy"]);
        }
        cmd.arg(output);
        cmd.output()
            .map_err(|e| ProcessingError::Encode(format!("Failed to execute ffmpeg: {}", e)))
    };

    let result = (|| -> Result<(), ProcessingError> {
        if !reencode {
            let out = run_concat_demuxer(true)?;
            if out.status.success() {
                return Ok(());
            }
            log::warn!(
                "Fast concat stream-copy failed ({}); retrying with re-encode",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }

        let out = run_concat_demuxer(false)?;
        if out.status.success() {
            return Ok(());
        }
        Err(ProcessingError::Encode(format!(
            "ffmpeg concat failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    })();

    let _ = fs::remove_file(&list_path);
    result
}

/// Remove audio track from a video without re-encoding video (`-c:v copy -an`).
/// Supports in-place overwrite safely via a sibling temporary file.
pub fn mute_video(input: &Path, output: &Path) -> Result<(), ProcessingError> {
    ensure_ffmpeg()?;

    let in_place = same_canonical_path(input, output);
    let actual_output = if in_place {
        let ext = input
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("mp4");
        let parent = input.parent().unwrap_or_else(|| Path::new("."));
        parent.join(format!(
            ".vladini_mute_{}_{:?}.{}",
            std::process::id(),
            std::thread::current().id(),
            ext
        ))
    } else {
        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| ProcessingError::WriteFile {
                    path: parent.to_path_buf(),
                    source: e,
                })?;
            }
        }
        output.to_path_buf()
    };

    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(input)
        .args(["-c:v", "copy", "-an"])
        .arg(&actual_output)
        .output()
        .map_err(|e| ProcessingError::Encode(format!("Failed to execute ffmpeg: {}", e)))?;

    if !out.status.success() {
        if in_place {
            let _ = fs::remove_file(&actual_output);
        }
        return Err(ProcessingError::Encode(format!(
            "ffmpeg mute failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }

    if in_place {
        fs::rename(&actual_output, input).map_err(|e| {
            let _ = fs::remove_file(&actual_output);
            ProcessingError::WriteFile {
                path: input.to_path_buf(),
                source: e,
            }
        })?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atempo_chain_splits_extremes() {
        assert_eq!(atempo_chain(2.0).unwrap(), "atempo=2.0000");
        assert_eq!(atempo_chain(4.0).unwrap(), "atempo=2.0,atempo=2.0000");
        assert_eq!(atempo_chain(0.25).unwrap(), "atempo=0.5,atempo=0.5000");
        assert!(atempo_chain(0.0).is_err());
        assert!(atempo_chain(-1.0).is_err());
    }

    #[test]
    fn trim_concat_and_mute_roundtrip() {
        if !is_ffmpeg_available() {
            eprintln!("skipped: ffmpeg not installed");
            return;
        }
        let dir = std::env::temp_dir().join(format!("vladini_video_ops_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let clip = dir.join("clip.mp4");
        let status = Command::new("ffmpeg")
            .args([
                "-nostdin", "-y", "-loglevel", "error",
                "-f", "lavfi", "-i", "testsrc=s=64x48:d=2",
                "-f", "lavfi", "-i", "sine=frequency=440:duration=2",
                "-c:v", "libx264", "-c:a", "aac",
            ])
            .arg(&clip)
            .status()
            .unwrap();
        assert!(status.success());

        // Trim
        let trimmed = dir.join("trimmed.mp4");
        trim_media(&clip, &trimmed, Some("0.5"), Some("1.5"), false, false).unwrap();
        assert!(fs::metadata(&trimmed).unwrap().len() > 0);

        // Mute
        let muted = dir.join("muted.mp4");
        mute_video(&clip, &muted).unwrap();
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "stream=codec_type", "-of", "csv=p=0"])
            .arg(&muted)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&probe.stdout).trim(), "video");

        // Concat
        let merged = dir.join("merged.mp4");
        concat_media(&[clip.clone(), clip.clone()], &merged, false).unwrap();
        let dur_out = Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"])
            .arg(&merged)
            .output()
            .unwrap();
        let dur: f64 = String::from_utf8_lossy(&dur_out.stdout).trim().parse().unwrap();
        assert!(dur >= 3.5, "expected ~4s merged clip, got {}s", dur);

        // In-place mute overwrites safely
        let in_place = dir.join("inplace.mp4");
        fs::copy(&clip, &in_place).unwrap();
        mute_video(&in_place, &in_place).unwrap();
        let probe2 = Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "stream=codec_type", "-of", "csv=p=0"])
            .arg(&in_place)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&probe2.stdout).trim(), "video");

        // Error guards: trim without start/end, trim onto self, concat < 2 files
        assert!(trim_media(&clip, &dir.join("bad.mp4"), None, None, false, false).is_err());
        assert!(trim_media(&clip, &clip, Some("0.5"), None, false, false).is_err());
        assert!(concat_media(&[clip.clone()], &dir.join("one.mp4"), false).is_err());
        assert!(concat_media(&[clip.clone(), clip.clone()], &clip, false).is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
