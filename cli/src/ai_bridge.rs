use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::ProcessingError;
use crate::processor::mp4::is_ffmpeg_available;

/// Extract text from an image using system `tesseract`.
pub fn ocr_image(
    input: &Path,
    lang: &str,
    psm: Option<u8>,
) -> Result<String, ProcessingError> {
    if !input.is_file() {
        return Err(ProcessingError::ReadFile {
            path: input.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "image file not found"),
        });
    }

    let mut cmd = Command::new("tesseract");
    cmd.arg(input).arg("stdout").arg("-l").arg(lang);
    if let Some(mode) = psm {
        cmd.arg("--psm").arg(mode.to_string());
    }

    let out = cmd.output().map_err(|_| {
        ProcessingError::Decode(
            "tesseract not found - install with `brew install tesseract` (macOS) or `winget install UB-Mannheim.TesseractOCR` (Windows)".to_string(),
        )
    })?;

    if !out.status.success() {
        return Err(ProcessingError::Decode(format!(
            "tesseract failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }

    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn find_whisper_binary() -> Option<&'static str> {
    for bin in ["whisper-cli", "whisper-cpp"] {
        if Command::new(bin).arg("--help").output().is_ok() {
            return Some(bin);
        }
    }
    None
}

fn discover_whisper_model(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.to_path_buf());
    }
    if let Ok(env_path) = std::env::var("WHISPER_MODEL") {
        let p = PathBuf::from(env_path.trim());
        if p.is_file() {
            return Some(p);
        }
    }

    let mut dirs = Vec::new();
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let h = PathBuf::from(home);
        dirs.push(h.join(".cache/whisper"));
        dirs.push(h.join(".local/share/whisper"));
    }
    dirs.push(PathBuf::from("/opt/homebrew/share/whisper-cpp"));
    dirs.push(PathBuf::from("/usr/local/share/whisper-cpp"));
    dirs.push(PathBuf::from("models"));

    for dir in dirs {
        if let Ok(entries) = fs::read_dir(&dir) {
            let mut bins: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    p.is_file()
                        && p.extension().and_then(|e| e.to_str()) == Some("bin")
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.contains("ggml"))
                })
                .collect();
            bins.sort();
            if let Some(first) = bins.into_iter().next() {
                return Some(first);
            }
        }
    }
    None
}

/// Transcribe audio or video via `ffmpeg` (16kHz mono WAV) + `whisper-cli`.
/// `format`: `"txt"`, `"srt"`, `"vtt"`, or `"json"`.
pub fn transcribe_media(
    input: &Path,
    model: Option<&Path>,
    lang: &str,
    format: &str,
) -> Result<String, ProcessingError> {
    if !input.is_file() {
        return Err(ProcessingError::ReadFile {
            path: input.to_path_buf(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "media file not found"),
        });
    }
    if !is_ffmpeg_available() {
        return Err(ProcessingError::Encode(
            "ffmpeg not found - transcribe requires ffmpeg to convert audio to 16kHz WAV".to_string(),
        ));
    }
    let whisper_bin = find_whisper_binary().ok_or_else(|| {
        ProcessingError::Encode(
            "whisper-cli not found - install with `brew install whisper-cpp` (macOS) or from https://github.com/ggml-org/whisper.cpp/releases".to_string(),
        )
    })?;

    let model_path = discover_whisper_model(model).ok_or_else(|| {
        ProcessingError::Encode(
            "No whisper ggml model found. Pass --model <path>, set WHISPER_MODEL, or download one:\n  \
             mkdir -p ~/.cache/whisper && curl -L https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.bin -o ~/.cache/whisper/ggml-base.bin".to_string(),
        )
    })?;
    if !model_path.is_file() {
        return Err(ProcessingError::ReadFile {
            path: model_path,
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "whisper model file not found"),
        });
    }

    let (flag, out_ext) = match format.to_ascii_lowercase().as_str() {
        "txt" | "text" => ("-otxt", "txt"),
        "srt" => ("-osrt", "srt"),
        "vtt" => ("-ovtt", "vtt"),
        "json" => ("-oj", "json"),
        other => {
            return Err(ProcessingError::Encode(format!(
                "unsupported transcribe format '{}' (use txt, srt, vtt, or json)",
                other
            )));
        }
    };

    let temp_dir = std::env::temp_dir().join(format!(
        "vladini_whisper_{}_{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).map_err(|e| ProcessingError::WriteFile {
        path: temp_dir.clone(),
        source: e,
    })?;

    let result = (|| -> Result<String, ProcessingError> {
        let wav_path = temp_dir.join("audio.wav");
        let ff_out = Command::new("ffmpeg")
            .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
            .arg(input)
            .args(["-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
            .arg(&wav_path)
            .output()
            .map_err(|e| ProcessingError::Encode(format!("Failed to run ffmpeg: {}", e)))?;
        if !ff_out.status.success() {
            return Err(ProcessingError::Encode(format!(
                "ffmpeg audio extraction failed: {}",
                String::from_utf8_lossy(&ff_out.stderr).trim()
            )));
        }

        let out_prefix = temp_dir.join("transcript");
        let w_out = Command::new(whisper_bin)
            .arg("-m")
            .arg(&model_path)
            .arg("-f")
            .arg(&wav_path)
            .arg("-l")
            .arg(lang)
            .arg(flag)
            .arg("-of")
            .arg(&out_prefix)
            .output()
            .map_err(|e| ProcessingError::Encode(format!("Failed to run {}: {}", whisper_bin, e)))?;
        if !w_out.status.success() {
            return Err(ProcessingError::Encode(format!(
                "{} failed: {}",
                whisper_bin,
                String::from_utf8_lossy(&w_out.stderr).trim()
            )));
        }

        let produced = temp_dir.join(format!("transcript.{}", out_ext));
        let text = fs::read_to_string(&produced).map_err(|e| ProcessingError::ReadFile {
            path: produced,
            source: e,
        })?;
        Ok(text.trim().to_string())
    })();

    let _ = fs::remove_dir_all(&temp_dir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_and_transcribe_error_guards() {
        assert!(ocr_image(Path::new("/nonexistent/file.png"), "eng", None).is_err());
        assert!(transcribe_media(Path::new("/nonexistent/audio.mp3"), None, "auto", "txt").is_err());
    }

    #[test]
    fn ocr_reads_synthetic_digits_when_tesseract_installed() {
        if Command::new("tesseract").arg("--version").output().is_err() {
            eprintln!("skipped: tesseract not installed");
            return;
        }
        let dir = std::env::temp_dir().join(format!("vladini_ocr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Render bold high-contrast digits "2026" on white background using 8x scaled 5x7 pixels
        let mut img = image::RgbaImage::from_pixel(320, 120, image::Rgba([255, 255, 255, 255]));
        let glyphs: [[u8; 7]; 4] = [
            [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111], // 2
            [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110], // 0
            [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111], // 2
            [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110], // 6
        ];
        let scale = 8u32;
        for (idx, rows) in glyphs.iter().enumerate() {
            let ox = 40 + (idx as u32) * 60;
            let oy = 32;
            for (ry, bits) in rows.iter().enumerate() {
                for rx in 0..5u32 {
                    if (bits >> (4 - rx)) & 1 == 1 {
                        for sy in 0..scale {
                            for sx in 0..scale {
                                img.put_pixel(
                                    ox + rx * scale + sx,
                                    oy + (ry as u32) * scale + sy,
                                    image::Rgba([0, 0, 0, 255]),
                                );
                            }
                        }
                    }
                }
            }
        }
        let img_path = dir.join("digits.png");
        image::DynamicImage::ImageRgba8(img).save(&img_path).unwrap();

        let text = ocr_image(&img_path, "eng", Some(7)).unwrap();
        assert!(text.contains("2026"), "expected OCR to read '2026', got {:?}", text);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn transcribe_media_reads_synthesized_speech_when_whisper_ready() {
        if !is_ffmpeg_available()
            || find_whisper_binary().is_none()
            || discover_whisper_model(None).is_none()
        {
            eprintln!("skipped: whisper-cli or ggml model not installed");
            return;
        }
        let dir = std::env::temp_dir().join(format!("vladini_tr_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let speech = dir.join("speech.aiff");
        let status = Command::new("say")
            .arg("-o")
            .arg(&speech)
            .arg("Hello world, this is a live transcription test.")
            .status()
            .unwrap();
        assert!(status.success());

        let txt = transcribe_media(&speech, None, "en", "txt").unwrap();
        let lower = txt.to_ascii_lowercase();
        assert!(
            lower.contains("hello") && lower.contains("world") && lower.contains("test"),
            "unexpected transcript: {:?}",
            txt
        );

        let srt = transcribe_media(&speech, None, "en", "srt").unwrap();
        assert!(srt.contains("-->"), "expected SRT timestamps, got {:?}", srt);

        let _ = fs::remove_dir_all(&dir);
    }
}
