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
