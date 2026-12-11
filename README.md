# Vladini Workspace

A Rust workspace containing a command-line utility for image/video/audio processing.

## Project Structure

```
vladini/
├── Cargo.toml          # Workspace configuration
├── README.md           # This file
└── cli/                # CLI tool (binary + library)
    ├── src/
    ├── Cargo.toml
    ├── README.md       # CLI documentation
    ├── INSTALL.md      # Installation guide
    └── CLAUDE.md       # AI development guide
```

## Features

### Supported Formats

| Format | Compress | Convert | Inspect | Extract |
|--------|----------|---------|---------|---------|
| PNG    | ✅       | ✅      | ✅      | -       |
| JPG    | ✅       | ✅      | ✅      | -       |
| WebP   | ✅       | ✅      | ✅      | -       |
| MP3    | ✅*      | ✅**    | ✅      | -       |
| MP4    | ✅       | ✅**    | ✅      | ✅      |

*MP3 compression = metadata stripping only

**Audio/video conversion is done by ffmpeg (see Convert below)

### Operations

- **Compress**: Reduce file size with lossy/lossless algorithms, presets (`--preset web|discord|telegram`), resize (`--width/--height`, `--no-upscale`), `--max-size`, `--mute`, `--speed-rate`, and parallel jobs (`-j`)
- **Convert**: Transform between image formats (PNG ↔ JPG ↔ WebP → AVIF, plus HEIC/HEIF input), or convert audio/video (e.g. `--to mp3`, `--to mp4`, GIF) via ffmpeg. Supports presets, resizing (`--no-upscale`), `--max-size`, trimming (`--start/--end`), `--mute`, `--speed-rate`, audio bitrate (`-b`), `--dry-run`, `--delete-source`, and parallel jobs (`-j`)
- **Trim / Concat / Mute**: Fast lossless stream-copy video/audio trimming (`vladini trim`), concatenation (`vladini concat`), and audio removal (`vladini mute`)
- **Crop / Strip / Pdf / Favicon / Paste**: Center aspect-ratio crop & auto-trim borders (`vladini crop`), lossless metadata stripping (`vladini strip`), multi-page image-to-PDF (`vladini pdf`), web favicon pack generator (`vladini favicon`), and clipboard-to-compressed-image (`vladini paste`)
- **Inspect**: View detailed metadata for all media formats (native + `ffprobe`), with global `--json` output across all commands
- **Extract / Storyboard / Diff**: Extract video frames (`vladini extract`), render a timestamped video contact sheet (`vladini storyboard`), and run pixel visual UI diffs (`vladini diff`)
- **Documents / OCR / Speech**: Read `.docx`/`.xlsx`/`.pptx`/`.html`/`.pdf` as Markdown/CSV (`vladini doc`), OCR images via Tesseract (`vladini ocr`), transcribe audio/video via `whisper-cli` (`vladini transcribe`)
- **Files & Agent Integration**: Exact & visual perceptual dedupe (`vladini dedupe`), SHA-256 + magic-byte MIME (`vladini hash`), installable `SKILL.md` (`vladini skill --install`), and built-in stdio MCP server (`vladini mcp`)
- **Update & Completions**: Self-update from GitHub Releases (`vladini update`) and shell completions (`vladini completions zsh`)

## Quick Start

### Install (macOS, Apple Silicon)

```bash
brew tap bulbazavr1024/vladini https://github.com/bulbazavr1024/vladini
brew trust bulbazavr1024/vladini   # Homebrew asks to trust third-party taps once
brew install vladini          # also installs ffmpeg
brew upgrade vladini          # update to the latest release
```

From source instead: `cargo install --path cli`.

### Usage

```bash
vladini compress photo.png -q 80
vladini convert image.png --to webp
vladini convert clip.webm clip.mp3
vladini inspect video.mp4
vladini extract video.mp4 ./frames/
```

See [CLI README](cli/README.md) for complete documentation.

## Building

```bash
# Build
cargo build --release

# Run tests (when available)
cargo test
```

## System Requirements

- **Rust**: Edition 2021, version 1.70+
- **ffmpeg**: Required for MP4 processing and audio/video conversion
  - macOS: `brew install ffmpeg`
  - Linux: `apt install ffmpeg`
- **Memory**: Scales with file size (processes in RAM)

## Architecture

The workspace has a single member, the `cli` crate, which is both a library and a binary:

```
CLI (vladini)
├── Library: src/lib.rs   (pipeline, processors, converter, config)
└── Binary: src/main.rs   (uses the library as vladini::...)
```

### Library Components

- **Pipeline**: Format detection and routing
- **Processors**: Format-specific implementations (PNG, WebP, MP3, MP4)
- **Converter**: Image format conversion (`image` crate) and audio/video conversion (ffmpeg)
- **Config**: Processing configuration

### Binary (main.rs)

- Subcommand parsing (clap)
- Progress bars (indicatif)
- Parallel file processing (rayon)
- File I/O utilities

## Development

### Adding Format Support

1. Add format to `cli/src/format.rs`
2. Create processor in `cli/src/processor/<format>.rs`
3. Implement `ImageProcessor` trait
4. Register in CLI handlers
5. Test with the CLI
6. Update documentation

See [CLAUDE.md](cli/CLAUDE.md) for detailed development guide.

### Code Organization

- **cli/src/**: Binary and library code
  - `main.rs`: CLI entry point
  - `lib.rs`: Library exports
  - `config.rs`: Processing configuration
  - `converter.rs`: Format conversion (images and audio/video)
  - `error.rs`: Error types
  - `format.rs`: Format detection
  - `pipeline.rs`: Processing pipeline
  - `processor/`: Format processors

## Typical Workflows

### Batch Image Optimization

```bash
# Compress all PNGs in a directory
vladini compress ./photos/ ./optimized/ -q 85 -r

# Resize and compress for web
vladini compress ./photos/ -r -q 80 --width 1200

# Resize to exact dimensions
vladini compress photo.png --width 800 --height 600

# Convert all JPGs to WebP
for f in *.jpg; do
  vladini convert "$f" --to webp
done
```

### Video Processing

```bash
# Compress video with high quality
vladini compress video.mp4 output.mp4 -q 90 -s 2

# Extract frames (1 per second)
vladini extract video.mp4 ./frames/ --fps 1

# Extract all frames
vladini extract video.mp4 ./frames/ --fps 0
```

### Audio/Video Conversion

```bash
# Extract audio from a video (format from the output extension)
vladini convert clip.webm clip.mp3

# Folder of FLAC to MP3 at 192 kbps
vladini convert ./music ./out --to mp3 -b 192k

# Cut a fragment to MP3
vladini convert talk.mp4 fragment.mp3 --start 1:30 --end 2:45

# Video to GIF
vladini convert clip.mp4 clip.gif --width 480 --start 5 --end 8

# Photos folder to WebP at 1600px width
vladini convert ./photos ./out --to webp --width 1600
```

## Performance

### Compression Ratios

Typical size reductions:
- **PNG**: 50-90% (lossy + lossless)
- **WebP**: 40-80% (lossy)
- **MP4**: 70-95% (lossy re-encoding)
- **MP3**: 0-5% (metadata removal only)

### Processing Speed

- **Images**: 1-10 images/second (depends on size and quality)
- **Videos**: Slower than real-time (depends on resolution and speed preset)
- **Parallel processing**: Scales with CPU cores

## Releasing

Bump `version` in `cli/Cargo.toml`, commit, then push a matching tag:

```bash
git tag v0.2.1 && git push origin main v0.2.1
```

GitHub Actions (`.github/workflows/release.yml`) builds both `macos-arm64` and `windows-x86_64` archives with `SHA256SUMS.txt`, attaches them to a GitHub Release,
and commits the updated Homebrew formula (`Formula/vladini.rb`) to `main` — run `git pull` afterwards.
Standalone copies update with `vladini update` (and Homebrew copies with `brew upgrade vladini`).

## License

GPL-3.0-or-later

## Documentation

- [CLI README](cli/README.md) - Command-line usage
- [CLI INSTALL](cli/INSTALL.md) - Installation guide
- [CLAUDE.md](cli/CLAUDE.md) - AI development context

## Contributing

This is a personal project, but suggestions are welcome.

## Known Limitations

- MP4 processing and audio/video conversion require ffmpeg
- Large files loaded entirely into RAM
- No streaming processing yet

## Troubleshooting

### MP4 Processing Fails

- Ensure ffmpeg is installed: `ffmpeg -version`
- Check file permissions
- Verify MP4 is not corrupted: `ffmpeg -i file.mp4`

### Out of Memory

- Reduce image size before processing
- Process files one at a time (not in parallel)
- Use lossless mode (`--no-lossy`)

### Dependencies Won't Build

- Update Rust: `rustup update`
- Clean build: `cargo clean && cargo build`
- Check ffmpeg: `brew install ffmpeg` (macOS)

## Changelog

### v0.5.1 (2026-12-11)
- Fixed `vladini strip` / `compress --no-lossy` on JPEG to strip EXIF/XMP/IPTC/COM segments losslessly without re-encoding pixels
- Fixed `vladini doc` PDF extractor to skip binary image XObjects (`/DCTDecode`) and strictly parse `BT ... ET` text objects, and fixed `.docx` self-closing `<w:p/>` handling
- Fixed Windows `\\?\` verbatim path handling in `vladini concat`
- Added comprehensive unit & CLI binary integration test suite (49 tests)

### v0.5.0 (2026-12-11)
- Added global `--json` flag across all commands (auto-hides progress bars in non-TTY / JSON mode)
- Added `vladini mcp` (built-in stdio JSON-RPC 2.0 MCP server with 10 typed tools) and `vladini skill [--install]`
- Added `vladini storyboard` (timestamped video contact sheets) and `vladini diff` (visual pixel diff + bounding box)
- Added `vladini doc` (`.docx`, `.xlsx`, `.pptx`, `.html`, `.pdf` → Markdown/CSV)
- Added `vladini ocr` (`tesseract`), `vladini transcribe` (`ffmpeg` + `whisper-cli`), `vladini dedupe` (SHA-256 & perceptual `dHash`), and `vladini hash` (SHA-256 + magic-byte MIME)

### v0.4.0 (2026-12-11)
- Added video/audio tools: `trim` (lossless stream-copy by default), `concat`, `mute`, plus `--mute` and `--speed-rate` in `compress` and `convert`
- Added image/doc tools: `crop` (`--aspect`, `--trim`, manual rect), `strip`, `pdf` (multi-page image-to-PDF), `favicon` (multi-size `.ico`, PNGs, `site.webmanifest`), and `paste` (clipboard to compressed image)
- Added `--preset web|discord|telegram` for `compress` and `convert`
- Expanded `inspect` to all media formats via `ffprobe` and added `--json` output

### v0.3.0 (2026-12-11)
- Added `vladini update` (with `--check` and `SHA256SUMS.txt` verification) and Windows x86_64 release builds in CI
- Added `vladini completions <shell>` for shell autocompletion
- Added `--max-size`, `--no-upscale`, and EXIF auto-orientation for `compress` and `convert`
- Added `compress` resize support for MP4 and `-j/--jobs` parallelism
- Added AVIF output, HEIC/HEIF input, lossy PNG encoding, `--dry-run`, and `--delete-source` to `convert`
- Expanded `extract` to all ffmpeg video formats with `--format`, `--start`, and `--end`

### v0.2.0 (2026-09-29)
- Renamed the tool to `vladini`
- Homebrew install/upgrade from GitHub Releases built by CI
- Removed the HTTP server (`server/` crate and API); the project is now CLI-only
- Merged the `core` crate into `cli` (single workspace member, code imports `vladini::...`)
- `convert` now handles audio/video via ffmpeg (e.g. `convert clip.webm clip.mp3`); `--to` is optional and defaults to the output file's extension
- `convert` options: `--strip` (default `none`, tags kept), `-b/--bitrate`, `--width/--height`, `--start/--end` trimming, `-j/--jobs`, GIF output; directories are mirrored under the output dir and already-converted files are skipped

### v0.1.0 (2026-02-06)
- Initial workspace structure
- CLI tool with compress, convert, inspect, extract commands
- Web server with REST API
- Support for PNG, WebP, MP3, MP4 formats
- Parallel processing
- Metadata stripping
- Format conversion (PNG/JPG/WebP)
