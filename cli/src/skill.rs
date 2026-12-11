use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

pub const SKILL_MD: &str = r#"---
name: vladini
description: Local Swiss-army CLI for media (images, video, audio), Office/PDF/HTML document reading, OCR, transcription, visual UI diffs, video storyboards, and file dedupe/hashing. Use whenever you need to inspect, convert, compress, crop, diff, transcribe, OCR, or extract text/frames from binary files.
---

# vladini — Agent Swiss-Army CLI

Always pass `--json` when calling `vladini` programmatically to get clean structured JSON (and suppress progress bars).

## High-Value Commands for AI Agents

- **Inspect any media/file:** `vladini inspect <file-or-dir> --json`
- **Read Office / HTML / PDF docs as Markdown/CSV:** `vladini doc <file.docx|xlsx|pptx|html|pdf> [--format md|csv]`
- **Video overview in 1 image (contact sheet with timestamps):** `vladini storyboard <video> <sheet.jpg> --cols 4 --rows 4 --json`
- **Visual UI regression diff:** `vladini diff <before.png> <after.png> [diff.png] --json`
- **OCR screenshot/scan:** `vladini ocr <image> [--lang eng+rus] --json`
- **Transcribe audio/video (whisper-cli):** `vladini transcribe <media> [--format txt|srt|vtt|json]`
- **True MIME type + SHA-256:** `vladini hash <files...> --json`
- **Find exact or visually similar duplicates:** `vladini dedupe <dir> [-r] [--visual] --json`

## Media Processing Commands

- **Compress (with presets & max size):** `vladini compress <in> [out] [--preset web|discord|telegram] [--max-size 2M] [--width 1600 --no-upscale] [--mute] [--speed-rate 2.0] -j 4 --json`
- **Convert (PNG/JPG/WebP/AVIF, HEIC input, any ffmpeg audio/video/GIF):** `vladini convert <in> [out] [--to FORMAT] [--start 1:30 --end 2:45] [--delete-source] [--dry-run] --json`
- **Fast lossless video ops:** `vladini trim <in> <out> --start 0:10 --end 0:45`, `vladini concat a.mp4 b.mp4 -o out.mp4`, `vladini mute clip.mp4`
- **Image utilities:** `vladini crop <in> [out] [--aspect 16:9 | --trim]`, `vladini strip <in>`, `vladini pdf <imgs...> -o out.pdf`, `vladini favicon logo.png ./public/`, `vladini paste shot.webp`
- **Extract frames:** `vladini extract <video> <out_dir> --fps 1 --format jpg [--start ... --end ...]`
- **MCP server (stdio):** `vladini mcp`
- **Self-update:** `vladini update`
"#;

/// Write `SKILL.md` to `custom_dir` or default `~/.agents/skills/vladini/SKILL.md`.
pub fn install_skill(custom_dir: Option<&Path>) -> Result<PathBuf> {
    let target_dir = match custom_dir {
        Some(dir) => dir.to_path_buf(),
        None => {
            let home = std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .context("Cannot determine home directory ($HOME / %USERPROFILE%)")?;
            PathBuf::from(home).join(".agents").join("skills").join("vladini")
        }
    };
    fs::create_dir_all(&target_dir)
        .with_context(|| format!("Failed to create {}", target_dir.display()))?;
    let skill_path = target_dir.join("SKILL.md");
    fs::write(&skill_path, SKILL_MD)
        .with_context(|| format!("Failed to write {}", skill_path.display()))?;
    Ok(skill_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_skill_writes_valid_skill_md() {
        let dir = std::env::temp_dir().join(format!("vladini_skill_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = install_skill(Some(&dir)).unwrap();
        assert!(path.is_file());
        let body = fs::read_to_string(&path).unwrap();
        assert!(body.starts_with("---\nname: vladini\n"));
        assert!(body.contains("vladini mcp"));
        let _ = fs::remove_dir_all(&dir);
    }
}
