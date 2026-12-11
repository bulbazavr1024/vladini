use std::path::PathBuf;

use clap::{Parser, Subcommand};
use clap_complete::Shell;

use crate::config::{Preset, ProcessingConfig, StripMode, parse_byte_size};

/// CLI tool for image/video compression, conversion, documents, and AI-agent workflows
#[derive(Debug, Parser)]
#[command(name = "vladini", version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,

    /// Verbose output
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Machine-readable JSON output (disables progress bars and prose summaries)
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Compress images or videos
    Compress {
        /// Input file or directory
        input: PathBuf,

        /// Output file or directory (default: overwrite in-place)
        output: Option<PathBuf>,

        /// Quantization quality 0-100 (default: 80, or preset default)
        #[arg(short, long, value_parser = clap::value_parser!(u8).range(0..=100))]
        quality: Option<u8>,

        /// Speed vs quality: 1 (slowest/best) to 10 (fastest/worst)
        #[arg(short, long, default_value_t = 3, value_parser = clap::value_parser!(i32).range(1..=10))]
        speed: i32,

        /// Skip lossy compression — only lossless optimization + strip metadata
        #[arg(long)]
        no_lossy: bool,

        /// Metadata strip mode (default: all)
        #[arg(long)]
        strip: Option<StripMode>,

        /// Apply a preset: web, discord, or telegram
        #[arg(long)]
        preset: Option<Preset>,

        /// Process directories recursively
        #[arg(short, long)]
        recursive: bool,

        /// Create .bak backup before overwriting
        #[arg(long)]
        backup: bool,

        /// Show what would be done without writing files
        #[arg(long)]
        dry_run: bool,

        /// Resize width in pixels (preserves aspect ratio if height is omitted)
        #[arg(long)]
        width: Option<u32>,

        /// Resize height in pixels (preserves aspect ratio if width is omitted)
        #[arg(long)]
        height: Option<u32>,

        /// Never upscale images or videos beyond their original dimensions
        #[arg(long)]
        no_upscale: bool,

        /// Target maximum output file size, e.g. 500K, 2M, 10MB
        #[arg(long, value_parser = parse_byte_size)]
        max_size: Option<u64>,

        /// Remove audio track from videos
        #[arg(long)]
        mute: bool,

        /// Playback speed multiplier for videos (e.g. 2.0 = 2x faster, 0.5 = 2x slower)
        #[arg(long)]
        speed_rate: Option<f32>,

        /// Max files processed in parallel (default: CPU cores)
        #[arg(short, long)]
        jobs: Option<usize>,
    },

    /// Convert images, audio and video between formats (audio/video via ffmpeg)
    Convert {
        /// Input file or directory
        input: PathBuf,

        /// Output file or directory (default: next to the input)
        output: Option<PathBuf>,

        /// Target format: png, jpg, webp, avif, or any ffmpeg extension (mp3, flac, ogg, m4a, mp4, webm, mkv, gif, ...).
        /// Defaults to the output file's extension
        #[arg(long, short = 't', value_name = "FORMAT")]
        to: Option<String>,

        /// Quality for lossy formats (0-100, default: 80)
        #[arg(short, long, value_parser = clap::value_parser!(u8).range(0..=100))]
        quality: Option<u8>,

        /// Use lossless compression where applicable
        #[arg(long)]
        no_lossy: bool,

        /// Metadata strip mode (default: none — audio/video tags kept)
        #[arg(long)]
        strip: Option<StripMode>,

        /// Apply a preset: web, discord, or telegram
        #[arg(long)]
        preset: Option<Preset>,

        /// Audio bitrate, e.g. 192k (overrides --quality for audio)
        #[arg(long, short = 'b')]
        bitrate: Option<String>,

        /// Resize width in pixels (preserves aspect ratio if height is omitted)
        #[arg(long)]
        width: Option<u32>,

        /// Resize height in pixels (preserves aspect ratio if width is omitted)
        #[arg(long)]
        height: Option<u32>,

        /// Never upscale images or videos beyond their original dimensions
        #[arg(long)]
        no_upscale: bool,

        /// Target maximum output file size, e.g. 500K, 2M, 10MB
        #[arg(long, value_parser = parse_byte_size)]
        max_size: Option<u64>,

        /// Start position for audio/video, e.g. 90 or 1:30
        #[arg(long)]
        start: Option<String>,

        /// End position in the source for audio/video, e.g. 2:45
        #[arg(long)]
        end: Option<String>,

        /// Remove audio track from video outputs
        #[arg(long)]
        mute: bool,

        /// Playback speed multiplier for audio/video (e.g. 2.0 = 2x faster, 0.5 = 2x slower)
        #[arg(long)]
        speed_rate: Option<f32>,

        /// Max files converted in parallel (default: CPU cores)
        #[arg(short, long)]
        jobs: Option<usize>,

        /// Process directories recursively
        #[arg(short, long)]
        recursive: bool,

        /// Create .bak backup before overwriting
        #[arg(long)]
        backup: bool,

        /// Show what would be done without writing or deleting files
        #[arg(long)]
        dry_run: bool,

        /// Delete source file after successful conversion
        #[arg(long)]
        delete_source: bool,
    },

    /// Display file metadata without processing (supports all media via ffprobe)
    Inspect {
        /// Input file or directory
        input: PathBuf,

        /// Process directories recursively
        #[arg(short, long)]
        recursive: bool,
    },

    /// Extract frames from videos (mp4, mov, mkv, webm, avi, ...) to images
    Extract {
        /// Input video file or directory
        input: PathBuf,

        /// Output directory for frames
        output: PathBuf,

        /// Frames per second to extract (default: 1). Use 0 to extract all frames
        #[arg(long, short = 'f', default_value_t = 1.0)]
        fps: f32,

        /// Output image format for extracted frames (png, jpg, webp)
        #[arg(long, default_value = "png")]
        format: String,

        /// Start position in the video, e.g. 90 or 1:30
        #[arg(long)]
        start: Option<String>,

        /// End position in the video, e.g. 2:45
        #[arg(long)]
        end: Option<String>,

        /// Process directories recursively
        #[arg(short, long)]
        recursive: bool,
    },

    /// Trim video or audio without re-encoding (instant stream copy by default)
    Trim {
        /// Input video or audio file
        input: PathBuf,

        /// Output file path
        output: PathBuf,

        /// Start position, e.g. 10 or 1:30
        #[arg(long)]
        start: Option<String>,

        /// End position in the source, e.g. 2:45
        #[arg(long)]
        end: Option<String>,

        /// Re-encode instead of stream copy for frame-accurate cuts
        #[arg(long)]
        reencode: bool,

        /// Remove audio track
        #[arg(long)]
        mute: bool,
    },

    /// Concatenate multiple videos or audio files (or a directory of clips) into one file
    Concat {
        /// Input files (2+) or a single directory containing media files
        #[arg(required = true)]
        inputs: Vec<PathBuf>,

        /// Output file path
        #[arg(short, long)]
        output: PathBuf,

        /// Force re-encoding (automatic fallback if stream copy fails)
        #[arg(long)]
        reencode: bool,
    },

    /// Remove audio track from video(s) instantly without re-encoding video
    Mute {
        /// Input video file or directory
        input: PathBuf,

        /// Output file or directory (default: overwrite in-place)
        output: Option<PathBuf>,

        /// Process directories recursively
        #[arg(short, long)]
        recursive: bool,

        /// Create .bak backup before overwriting
        #[arg(long)]
        backup: bool,
    },

    /// Crop images by aspect ratio, exact rectangle, or auto-trim uniform/transparent borders
    Crop {
        /// Input image file or directory
        input: PathBuf,

        /// Output file or directory (default: overwrite in-place)
        output: Option<PathBuf>,

        /// Center-crop to aspect ratio, e.g. 16:9, 1:1, 9:16, 4:3
        #[arg(long)]
        aspect: Option<String>,

        /// Auto-trim uniform or transparent borders around the image
        #[arg(long)]
        trim: bool,

        /// Color tolerance for --trim (0-255, default: 10)
        #[arg(long, default_value_t = 10)]
        tolerance: u8,

        /// Left offset in pixels for manual crop
        #[arg(long)]
        x: Option<u32>,

        /// Top offset in pixels for manual crop
        #[arg(long)]
        y: Option<u32>,

        /// Crop width in pixels for manual crop
        #[arg(long)]
        width: Option<u32>,

        /// Crop height in pixels for manual crop
        #[arg(long)]
        height: Option<u32>,

        /// Process directories recursively
        #[arg(short, long)]
        recursive: bool,

        /// Create .bak backup before overwriting
        #[arg(long)]
        backup: bool,

        /// Show what would be done without writing files
        #[arg(long)]
        dry_run: bool,
    },

    /// Strip metadata (EXIF, GPS, ID3, MP4 tags) losslessly without re-compressing
    Strip {
        /// Input file or directory
        input: PathBuf,

        /// Output file or directory (default: overwrite in-place)
        output: Option<PathBuf>,

        /// Strip mode: all or safe (default: all)
        #[arg(long, default_value = "all")]
        mode: StripMode,

        /// Process directories recursively
        #[arg(short, long)]
        recursive: bool,

        /// Create .bak backup before overwriting
        #[arg(long)]
        backup: bool,

        /// Show what would be done without writing files
        #[arg(long)]
        dry_run: bool,
    },

    /// Combine images (files or directories) into a single compact PDF
    Pdf {
        /// Input image files and/or directories
        #[arg(required = true)]
        inputs: Vec<PathBuf>,

        /// Output PDF file path
        #[arg(short, long)]
        output: PathBuf,

        /// JPEG quality for embedded pages (0-100, default: 85)
        #[arg(short, long, default_value_t = 85, value_parser = clap::value_parser!(u8).range(1..=100))]
        quality: u8,

        /// Max page image width in pixels before embedding
        #[arg(long)]
        width: Option<u32>,

        /// Max page image height in pixels before embedding
        #[arg(long)]
        height: Option<u32>,

        /// Process input directories recursively
        #[arg(short, long)]
        recursive: bool,
    },

    /// Generate a web favicon pack (favicon.ico, PNG sizes, apple-touch-icon, site.webmanifest)
    Favicon {
        /// Source logo/icon image (PNG, JPG, WebP, ...)
        input: PathBuf,

        /// Output directory for generated favicon files
        output: PathBuf,

        /// Site name written into site.webmanifest
        #[arg(long, default_value = "App")]
        name: String,
    },

    /// Save an image from the system clipboard directly to a compressed/converted file
    Paste {
        /// Output image file path (format inferred from extension: png, jpg, webp, avif)
        output: PathBuf,

        /// Quality for lossy formats (0-100, default: 80)
        #[arg(short, long, default_value_t = 80, value_parser = clap::value_parser!(u8).range(0..=100))]
        quality: u8,

        /// Use lossless encoding where applicable
        #[arg(long)]
        no_lossy: bool,

        /// Resize width in pixels
        #[arg(long)]
        width: Option<u32>,

        /// Resize height in pixels
        #[arg(long)]
        height: Option<u32>,

        /// Never upscale beyond clipboard image dimensions
        #[arg(long)]
        no_upscale: bool,

        /// Target maximum output file size, e.g. 500K, 2M
        #[arg(long, value_parser = parse_byte_size)]
        max_size: Option<u64>,
    },

    /// Generate a contact-sheet grid of video frames with timestamps (ideal for AI agents)
    Storyboard {
        /// Input video file
        input: PathBuf,

        /// Output contact-sheet image path (e.g. sheet.jpg or sheet.png)
        output: PathBuf,

        /// Number of columns in the grid (default: 4)
        #[arg(long, default_value_t = 4)]
        cols: u32,

        /// Number of rows in the grid (default: 4)
        #[arg(long, default_value_t = 4)]
        rows: u32,

        /// Width of each thumbnail tile in pixels (default: 320)
        #[arg(long, default_value_t = 320)]
        width: u32,

        /// Start position in the video, e.g. 0:10
        #[arg(long)]
        start: Option<String>,

        /// End position in the video, e.g. 2:00
        #[arg(long)]
        end: Option<String>,
    },

    /// Visual pixel diff between two images (returns changed %, bounding box, and optional diff image)
    Diff {
        /// Baseline ("before") image
        before: PathBuf,

        /// Updated ("after") image
        after: PathBuf,

        /// Optional path to write visual diff image highlighting changes in red
        output: Option<PathBuf>,

        /// Per-channel pixel difference threshold 0-255 (default: 10)
        #[arg(long, default_value_t = 10)]
        threshold: u8,
    },

    /// Convert documents (docx, xlsx, pptx, html, pdf) to clean Markdown, CSV, or plain text
    Doc {
        /// Input document path (.docx, .xlsx, .pptx, .html, .htm, .pdf)
        input: PathBuf,

        /// Output format: md (default), csv (xlsx only), or txt
        #[arg(long, default_value = "md")]
        format: String,

        /// Optional output file path (defaults to stdout)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },

    /// Extract text from an image using Tesseract OCR
    Ocr {
        /// Input image file
        input: PathBuf,

        /// Tesseract language(s), e.g. eng or eng+rus (default: eng)
        #[arg(short, long, default_value = "eng")]
        lang: String,

        /// Page segmentation mode (Tesseract --psm)
        #[arg(long)]
        psm: Option<u8>,
    },

    /// Transcribe audio or video to text/SRT/VTT/JSON via ffmpeg + whisper-cli
    Transcribe {
        /// Input audio or video file
        input: PathBuf,

        /// Path to ggml whisper model (.bin); defaults to $WHISPER_MODEL or auto-discovered model
        #[arg(short, long)]
        model: Option<PathBuf>,

        /// Language code, e.g. auto, en, ru (default: auto)
        #[arg(short, long, default_value = "auto")]
        lang: String,

        /// Output format: txt (default), srt, vtt, json
        #[arg(short, long, default_value = "txt")]
        format: String,

        /// Optional output file path (defaults to stdout)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },

    /// Find exact duplicates (SHA-256) or visually similar images (--visual dHash)
    Dedupe {
        /// Directory to scan
        input: PathBuf,

        /// Scan subdirectories recursively
        #[arg(short, long)]
        recursive: bool,

        /// Compare images visually using 64-bit perceptual dHash instead of exact SHA-256
        #[arg(long)]
        visual: bool,

        /// Max Hamming distance (0-64) for --visual matches (default: 6)
        #[arg(long, default_value_t = 6)]
        threshold: u32,
    },

    /// Show SHA-256 hash, byte size, and real MIME type (detected by magic bytes)
    Hash {
        /// One or more files to inspect
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
    },

    /// Print or install the vladini SKILL.md guide for AI agents (Claude, Codex, Antigravity)
    Skill {
        /// Install SKILL.md to ~/.agents/skills/vladini/SKILL.md (or custom dir)
        #[arg(long)]
        install: bool,

        /// Custom target directory for --install
        #[arg(long)]
        dir: Option<PathBuf>,
    },

    /// Run vladini as a stdio MCP (Model Context Protocol) server for AI agents
    Mcp,

    /// Check for updates or self-update vladini from GitHub Releases
    Update {
        /// Only check if a newer release is available without installing
        #[arg(long)]
        check: bool,
    },

    /// Generate shell completion script (zsh, bash, fish, powershell, elvish)
    Completions {
        /// Target shell
        shell: Shell,
    },
}

impl Cli {
    #[allow(clippy::too_many_arguments)]
    pub fn to_config(
        &self,
        cmd_quality: Option<u8>,
        cmd_speed: i32,
        cmd_no_lossy: bool,
        cmd_strip: Option<StripMode>,
        cmd_preset: Option<Preset>,
        cmd_dry_run: bool,
        cmd_backup: bool,
        cmd_resize_width: Option<u32>,
        cmd_resize_height: Option<u32>,
        cmd_no_upscale: bool,
        cmd_max_size: Option<u64>,
        cmd_mute: bool,
        cmd_speed_rate: Option<f32>,
    ) -> ProcessingConfig {
        let mut config = ProcessingConfig {
            quality: cmd_quality.unwrap_or(80),
            speed: cmd_speed,
            no_lossy: cmd_no_lossy,
            strip: cmd_strip.unwrap_or(StripMode::All),
            dry_run: cmd_dry_run,
            backup: cmd_backup,
            extract_frames: false,
            fps: 0.0,
            resize_width: cmd_resize_width,
            resize_height: cmd_resize_height,
            no_upscale: cmd_no_upscale,
            max_size: cmd_max_size,
            mute: cmd_mute,
            speed_rate: cmd_speed_rate,
            ..Default::default()
        };
        if let Some(preset) = cmd_preset {
            preset.apply(&mut config, cmd_quality.is_some(), cmd_strip.is_some());
        }
        config
    }
}
