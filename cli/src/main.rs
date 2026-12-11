use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use clap::{CommandFactory, Parser};
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;

use vladini::cli::{Cli, Command};
use vladini::config::{Preset, ProcessingConfig, StripMode};
use vladini::converter::{
    AUDIO_EXTENSIONS, ConvertFormat, MEDIA_EXTENSIONS, VIDEO_EXTENSIONS, convert_image_file,
    convert_media, is_image_extension,
};
use vladini::format::ImageFormat;
use vladini::image_ops::{
    CropOptions, crop_image_bytes, generate_favicons, paste_clipboard_image,
};
use vladini::inspect::{inspect_human, inspect_json};
use vladini::io::{
    collect_files, collect_files_matching, create_backup, read_file, resolve_output, write_file,
};
use vladini::pdf::images_to_pdf;
use vladini::pipeline::Pipeline;
use vladini::processor::jpg::JpgProcessor;
use vladini::processor::mp3::Mp3Processor;
use vladini::processor::mp4::{Mp4Processor, extract_frames};
use vladini::processor::png::PngProcessor;
use vladini::processor::wav::WavProcessor;
use vladini::processor::webp::WebpProcessor;
use vladini::report::{FileResult, Report};
use vladini::updater::run_update;
use vladini::video::{concat_media, mute_video, trim_media};

fn main() -> Result<()> {
    let cli = Cli::parse();

    // Init logging
    let log_level = if cli.verbose { "debug" } else { "warn" };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(log_level)).init();

    match &cli.command {
        Command::Compress {
            input,
            output,
            quality,
            speed,
            no_lossy,
            strip,
            preset,
            recursive,
            backup,
            dry_run,
            width,
            height,
            no_upscale,
            max_size,
            mute,
            speed_rate,
            jobs,
        } => {
            let config = cli.to_config(
                *quality,
                *speed,
                *no_lossy,
                *strip,
                *preset,
                *dry_run,
                *backup,
                *width,
                *height,
                *no_upscale,
                *max_size,
                *mute,
                *speed_rate,
            );
            handle_compress(input, output.as_deref(), *recursive, *jobs, &config)
        }
        Command::Convert {
            input,
            output,
            to,
            quality,
            no_lossy,
            strip,
            preset,
            bitrate,
            width,
            height,
            no_upscale,
            max_size,
            start,
            end,
            mute,
            speed_rate,
            jobs,
            recursive,
            backup,
            dry_run,
            delete_source,
        } => {
            let mut config = ProcessingConfig {
                quality: quality.unwrap_or(80),
                no_lossy: *no_lossy,
                strip: strip.unwrap_or(StripMode::None),
                backup: *backup,
                dry_run: *dry_run,
                resize_width: *width,
                resize_height: *height,
                no_upscale: *no_upscale,
                max_size: *max_size,
                audio_bitrate: bitrate.clone(),
                start: start.clone(),
                end: end.clone(),
                mute: *mute,
                speed_rate: *speed_rate,
                ..Default::default()
            };
            if let Some(p) = preset {
                p.apply(&mut config, quality.is_some(), strip.is_some());
            }
            // `convert clip.webm clip.mp3` works without --to; `--preset web` defaults to webp
            let to = to
                .clone()
                .or_else(|| {
                    let out = output.as_ref().filter(|o| !o.is_dir())?;
                    Some(out.extension()?.to_string_lossy().into_owned())
                })
                .or_else(|| matches!(preset, Some(Preset::Web)).then(|| "webp".to_string()))
                .context("Pass --to FORMAT or an output file name with an extension")?;
            handle_convert(
                input,
                output.as_deref(),
                &to,
                *recursive,
                *jobs,
                *delete_source,
                &config,
            )
        }
        Command::Inspect {
            input,
            recursive,
            json,
        } => handle_inspect(input, *recursive, *json),
        Command::Extract {
            input,
            output,
            fps,
            format,
            start,
            end,
            recursive,
        } => handle_extract(
            input,
            output,
            *fps,
            format,
            start.as_deref(),
            end.as_deref(),
            *recursive,
        ),
        Command::Trim {
            input,
            output,
            start,
            end,
            reencode,
            mute,
        } => {
            trim_media(
                input,
                output,
                start.as_deref(),
                end.as_deref(),
                *reencode,
                *mute,
            )?;
            let out_size = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
            println!(
                "Trimmed {} → {} ({:.2} MB)",
                input.display(),
                output.display(),
                out_size as f64 / 1024.0 / 1024.0
            );
            Ok(())
        }
        Command::Concat {
            inputs,
            output,
            reencode,
        } => handle_concat(inputs, output, *reencode),
        Command::Mute {
            input,
            output,
            recursive,
            backup,
        } => handle_mute(input, output.as_deref(), *recursive, *backup),
        Command::Crop {
            input,
            output,
            aspect,
            trim,
            tolerance,
            x,
            y,
            width,
            height,
            recursive,
            backup,
            dry_run,
        } => {
            let opts = CropOptions {
                aspect: aspect.clone(),
                trim: *trim,
                tolerance: *tolerance,
                x: *x,
                y: *y,
                width: *width,
                height: *height,
            };
            handle_crop(input, output.as_deref(), *recursive, *backup, *dry_run, &opts)
        }
        Command::Strip {
            input,
            output,
            mode,
            recursive,
            backup,
            dry_run,
        } => {
            let config = ProcessingConfig {
                no_lossy: true,
                strip: *mode,
                backup: *backup,
                dry_run: *dry_run,
                ..Default::default()
            };
            handle_compress(input, output.as_deref(), *recursive, None, &config)
        }
        Command::Pdf {
            inputs,
            output,
            quality,
            width,
            height,
            recursive,
        } => handle_pdf(inputs, output, *quality, *width, *height, *recursive),
        Command::Favicon {
            input,
            output,
            name,
        } => {
            let created = generate_favicons(input, output, name)?;
            println!(
                "Generated {} favicon files in {}:",
                created.len(),
                output.display()
            );
            for path in created {
                println!("  ✓ {}", path.display());
            }
            Ok(())
        }
        Command::Paste {
            output,
            quality,
            no_lossy,
            width,
            height,
            no_upscale,
            max_size,
        } => {
            let config = ProcessingConfig {
                quality: *quality,
                no_lossy: *no_lossy,
                resize_width: *width,
                resize_height: *height,
                no_upscale: *no_upscale,
                max_size: *max_size,
                ..Default::default()
            };
            let (raw_len, out_len) = paste_clipboard_image(output, &config)?;
            let pct = if raw_len > 0 {
                (1.0 - out_len as f64 / raw_len as f64) * 100.0
            } else {
                0.0
            };
            println!(
                "Saved clipboard image → {} ({:.1} KB → {:.1} KB, {:.1}% reduction)",
                output.display(),
                raw_len as f64 / 1024.0,
                out_len as f64 / 1024.0,
                pct
            );
            Ok(())
        }
        Command::Update { check } => run_update(*check),
        Command::Completions { shell } => {
            clap_complete::generate(*shell, &mut Cli::command(), "vladini", &mut std::io::stdout());
            Ok(())
        }
    }
}

fn handle_compress(
    input: &Path,
    output: Option<&Path>,
    recursive: bool,
    jobs: Option<usize>,
    config: &ProcessingConfig,
) -> Result<()> {
    // Build pipeline
    let mut pipeline = Pipeline::new();
    pipeline.register(Box::new(PngProcessor));
    pipeline.register(Box::new(JpgProcessor));
    pipeline.register(Box::new(Mp3Processor));
    pipeline.register(Box::new(WavProcessor));
    pipeline.register(Box::new(WebpProcessor));
    pipeline.register(Box::new(Mp4Processor));

    // Collect files
    let files = collect_files(input, recursive).context("Failed to collect input files")?;

    if files.is_empty() {
        println!("No supported files found.");
        return Ok(());
    }

    println!("Found {} file(s) to process.", files.len());

    if config.dry_run {
        println!("[dry-run] Would process:");
        for f in &files {
            let out = resolve_output(f, input, output);
            println!("  {} → {}", f.display(), out.display());
        }
        return Ok(());
    }

    // Progress bar
    let pb = ProgressBar::new(files.len() as u64);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{bar:40.cyan/blue}] {pos}/{len} {msg}")
            .unwrap()
            .progress_chars("█▓░"),
    );

    let report = Mutex::new(Report::new());
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.unwrap_or(0))
        .build()?;

    // Process files in parallel
    pool.install(|| {
        files.par_iter().for_each(|input_path| {
            let output_path = resolve_output(input_path, input, output);

            let result = (|| -> std::result::Result<FileResult, anyhow::Error> {
                let data = read_file(input_path)?;
                let original_size = data.len() as u64;

                let compressed = pipeline.process_file(input_path, &data, config)?;
                let compressed_size = compressed.len() as u64;

                // Always write when stripping metadata on audio or applying explicit transforms
                let format = ImageFormat::from_path(input_path);
                let force_write = (matches!(format, Some(ImageFormat::Mp3) | Some(ImageFormat::Wav))
                    && !matches!(config.strip, StripMode::None))
                    || config.mute
                    || config.speed_rate.is_some()
                    || config.resize_width.is_some()
                    || config.resize_height.is_some();

                // Skip if compressed is larger (unless metadata strip or explicit transform)
                if compressed_size >= original_size && !force_write {
                    log::debug!(
                        "Skipping {} — compressed ({}) >= original ({})",
                        input_path.display(),
                        compressed_size,
                        original_size
                    );
                    return Ok(FileResult {
                        path: input_path.clone(),
                        original_size,
                        compressed_size: original_size,
                        skipped: true,
                        error: None,
                    });
                }

                if config.backup {
                    create_backup(&output_path)?;
                }
                write_file(&output_path, &compressed)?;

                Ok(FileResult {
                    path: input_path.clone(),
                    original_size,
                    compressed_size,
                    skipped: false,
                    error: None,
                })
            })();

            match result {
                Ok(file_result) => {
                    if !file_result.skipped {
                        pb.set_message(format!(
                            "{} ({:.1}%)",
                            input_path.file_name().unwrap().to_string_lossy(),
                            file_result.savings_pct()
                        ));
                    }
                    report.lock().unwrap().add(file_result);
                }
                Err(e) => {
                    log::error!("Error processing {}: {}", input_path.display(), e);
                    report.lock().unwrap().add(FileResult {
                        path: input_path.clone(),
                        original_size: 0,
                        compressed_size: 0,
                        skipped: false,
                        error: Some(e.to_string()),
                    });
                }
            }

            pb.inc(1);
        })
    });

    pb.finish_with_message("Done!");
    report.lock().unwrap().print_summary();

    Ok(())
}

fn handle_convert(
    input: &Path,
    output: Option<&Path>,
    target_format_str: &str,
    recursive: bool,
    jobs: Option<usize>,
    delete_source: bool,
    config: &ProcessingConfig,
) -> Result<()> {
    // png/jpg/webp/avif go through the image encoders, everything else through ffmpeg
    let image_format = ConvertFormat::from_str(target_format_str);
    if image_format.is_some() && (config.start.is_some() || config.end.is_some()) {
        anyhow::bail!("--start/--end only apply to audio/video targets");
    }
    let target_ext = match image_format {
        Some(format) => format.extension().to_string(),
        None => target_format_str.to_ascii_lowercase(),
    };

    // In a mixed folder, only pick up files that can become the target:
    // no cover art -> mp3, no phone clips -> jpg, no songs -> gif
    let audio_target = AUDIO_EXTENSIONS.contains(&target_ext.as_str());
    let image_target = target_ext != "gif" && is_image_extension(&target_ext);
    let files = collect_files_matching(input, recursive, |p| {
        let Some(ext) = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()) else {
            return false;
        };
        MEDIA_EXTENSIONS.contains(&ext.as_str())
            && if audio_target {
                !is_image_extension(&ext)
            } else if image_target {
                is_image_extension(&ext)
            } else {
                !(target_ext == "gif" && AUDIO_EXTENSIONS.contains(&ext.as_str()))
            }
    })
    .context("Failed to collect input files")?;

    if files.is_empty() {
        println!("No supported files found.");
        return Ok(());
    }

    // Mirrors the input tree under the output dir, same as compress
    let outputs: Vec<PathBuf> = files
        .iter()
        .map(|f| resolve_output(f, input, output).with_extension(&target_ext))
        .collect();
    let mut output_uses: HashMap<&PathBuf, usize> = HashMap::new();
    for out in &outputs {
        *output_uses.entry(out).or_default() += 1;
    }

    if config.dry_run {
        println!(
            "[dry-run] Would convert {} file(s) to {}:",
            files.len(),
            target_ext
        );
        for (src, dst) in files.iter().zip(&outputs) {
            if src == dst {
                println!("  [skip] {} (already {})", src.display(), target_ext);
            } else if output_uses[dst] > 1 {
                println!("  [conflict] {} → {}", src.display(), dst.display());
            } else if delete_source {
                println!("  {} → {} (and delete source)", src.display(), dst.display());
            } else {
                println!("  {} → {}", src.display(), dst.display());
            }
        }
        return Ok(());
    }

    println!("Converting {} file(s) to {}...", files.len(), target_ext);

    let pb = ProgressBar::new(files.len() as u64);
    pb.set_style(
        ProgressStyle::default_bar()
            .template("{spinner:.green} [{bar:40.cyan/blue}] {pos}/{len} {msg}")
            .unwrap()
            .progress_chars("█▓░"),
    );

    let report = Mutex::new(Report::new());

    // 0 = rayon default (one thread per core)
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.unwrap_or(0))
        .build()?;

    pool.install(|| {
        files
            .par_iter()
            .zip(&outputs)
            .for_each(|(input_path, output_path)| {
                let result = (|| -> std::result::Result<FileResult, anyhow::Error> {
                    // clip.mkv + clip.mp3 -> clip.mp4 would race on (or overwrite a source) one file
                    if output_uses[output_path] > 1 {
                        anyhow::bail!(
                            "several inputs convert to {} - convert them separately",
                            output_path.display()
                        );
                    }

                    // Already in the target format (no output given) — nothing to do
                    if output_path == input_path {
                        return Ok(FileResult {
                            path: input_path.clone(),
                            original_size: 0,
                            compressed_size: 0,
                            skipped: true,
                            error: None,
                        });
                    }

                    let original_size = std::fs::metadata(input_path)?.len();

                    if config.backup && output_path.exists() {
                        create_backup(output_path)?;
                    }
                    match image_format {
                        Some(format) => write_file(
                            output_path,
                            &convert_image_file(input_path, format, config)?,
                        )?,
                        None => convert_media(input_path, output_path, config)?,
                    }
                    let converted_size = std::fs::metadata(output_path)?.len();

                    if delete_source && converted_size > 0 {
                        let same_file = match (input_path.canonicalize(), output_path.canonicalize()) {
                            (Ok(a), Ok(b)) => a == b,
                            _ => input_path == output_path,
                        };
                        if !same_file {
                            std::fs::remove_file(input_path).with_context(|| {
                                format!(
                                    "Converted, but failed to delete source {}",
                                    input_path.display()
                                )
                            })?;
                        }
                    }

                    Ok(FileResult {
                        path: input_path.clone(),
                        original_size,
                        compressed_size: converted_size,
                        skipped: false,
                        error: None,
                    })
                })();

                match result {
                    Ok(file_result) => {
                        pb.set_message(format!(
                            "{} → {}",
                            input_path.file_name().unwrap().to_string_lossy(),
                            target_ext
                        ));
                        report.lock().unwrap().add(file_result);
                    }
                    Err(e) => {
                        log::error!("Error converting {}: {}", input_path.display(), e);
                        report.lock().unwrap().add(FileResult {
                            path: input_path.clone(),
                            original_size: 0,
                            compressed_size: 0,
                            skipped: false,
                            error: Some(e.to_string()),
                        });
                    }
                }

                pb.inc(1);
            })
    });

    pb.finish_with_message("Done!");
    report.lock().unwrap().print_summary();

    Ok(())
}

fn handle_inspect(input: &Path, recursive: bool, json_output: bool) -> Result<()> {
    let files = collect_files_matching(input, recursive, |p| {
        p.extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|ext| MEDIA_EXTENSIONS.contains(&ext.as_str()))
    })
    .context("Failed to collect input files")?;

    if files.is_empty() {
        if json_output {
            println!("[]");
        } else {
            println!("No supported files found.");
        }
        return Ok(());
    }

    if json_output {
        if input.is_file() && files.len() == 1 {
            let val = inspect_json(&files[0])?;
            println!("{}", serde_json::to_string_pretty(&val)?);
        } else {
            let mut entries = Vec::with_capacity(files.len());
            for f in &files {
                entries.push(inspect_json(f)?);
            }
            println!("{}", serde_json::to_string_pretty(&entries)?);
        }
        return Ok(());
    }

    for file_path in &files {
        inspect_human(file_path)?;
    }

    Ok(())
}

fn handle_extract(
    input: &Path,
    output: &Path,
    fps: f32,
    format: &str,
    start: Option<&str>,
    end: Option<&str>,
    recursive: bool,
) -> Result<()> {
    let is_video = |p: &Path| {
        p.extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|ext| VIDEO_EXTENSIONS.contains(&ext.as_str()))
    };

    let video_files = if input.is_file() {
        if !is_video(input) {
            anyhow::bail!(
                "Unsupported video format for frame extraction: {}",
                input.display()
            );
        }
        vec![input.to_path_buf()]
    } else if input.is_dir() {
        let videos = collect_files_matching(input, recursive, is_video)
            .context("Failed to collect input video files")?;
        if videos.is_empty() {
            println!("No supported video files found.");
            return Ok(());
        }
        videos
    } else {
        anyhow::bail!("Input path does not exist: {}", input.display());
    };

    let total = video_files.len();
    let mut total_frames = 0usize;
    let mut errors = 0usize;

    for (i, video_path) in video_files.iter().enumerate() {
        println!(
            "[{}/{}] Extracting {} frames from {} at {} fps...",
            i + 1,
            total,
            format,
            video_path.display(),
            fps
        );
        match extract_frames(video_path, output, fps, format, start, end) {
            Ok(count) => {
                println!("  ✓ Extracted {} frames", count);
                total_frames += count;
            }
            Err(e) => {
                log::error!("Error extracting {}: {}", video_path.display(), e);
                eprintln!("  ✗ Error: {}", e);
                errors += 1;
            }
        }
    }

    println!("--- Summary ---");
    println!(
        "Videos: {} | Frames extracted: {} | Errors: {}",
        total, total_frames, errors
    );

    if errors > 0 && errors == total {
        anyhow::bail!("All extractions failed");
    }

    Ok(())
}

fn handle_concat(inputs: &[PathBuf], output: &Path, reencode: bool) -> Result<()> {
    let files = if inputs.len() == 1 && inputs[0].is_dir() {
        let mut found = collect_files_matching(&inputs[0], false, |p| {
            p.extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .is_some_and(|ext| {
                    VIDEO_EXTENSIONS.contains(&ext.as_str())
                        || AUDIO_EXTENSIONS.contains(&ext.as_str())
                })
        })
        .context("Failed to collect media files from directory")?;
        found.sort();
        found
    } else {
        inputs.to_vec()
    };

    concat_media(&files, output, reencode)?;
    let out_size = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    println!(
        "Concatenated {} file(s) → {} ({:.2} MB)",
        files.len(),
        output.display(),
        out_size as f64 / 1024.0 / 1024.0
    );
    Ok(())
}

fn handle_mute(input: &Path, output: Option<&Path>, recursive: bool, backup: bool) -> Result<()> {
    let is_video = |p: &Path| {
        p.extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|ext| VIDEO_EXTENSIONS.contains(&ext.as_str()))
    };
    let files = collect_files_matching(input, recursive, is_video)
        .context("Failed to collect video files")?;
    if files.is_empty() {
        println!("No supported video files found.");
        return Ok(());
    }

    for f in &files {
        let out = resolve_output(f, input, output);
        if backup && out.exists() {
            create_backup(&out)?;
        }
        mute_video(f, &out)?;
        println!("  ✓ Muted {} → {}", f.display(), out.display());
    }
    Ok(())
}

fn handle_crop(
    input: &Path,
    output: Option<&Path>,
    recursive: bool,
    backup: bool,
    dry_run: bool,
    opts: &CropOptions,
) -> Result<()> {
    let files = collect_files_matching(input, recursive, |p| {
        p.extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|ext| is_image_extension(&ext))
    })
    .context("Failed to collect image files")?;

    if files.is_empty() {
        println!("No supported image files found.");
        return Ok(());
    }

    if dry_run {
        println!("[dry-run] Would crop {} file(s):", files.len());
        for f in &files {
            let out = resolve_output(f, input, output);
            println!("  {} → {}", f.display(), out.display());
        }
        return Ok(());
    }

    let report = Mutex::new(Report::new());
    files.par_iter().for_each(|input_path| {
        let output_path = resolve_output(input_path, input, output);
        let result = (|| -> Result<FileResult> {
            let data = read_file(input_path)?;
            let orig = data.len() as u64;
            let ext = output_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("png");
            let cropped = crop_image_bytes(&data, ext, opts)?;
            let out_len = cropped.len() as u64;
            if backup && output_path.exists() {
                create_backup(&output_path)?;
            }
            write_file(&output_path, &cropped)?;
            Ok(FileResult {
                path: input_path.clone(),
                original_size: orig,
                compressed_size: out_len,
                skipped: false,
                error: None,
            })
        })();

        match result {
            Ok(res) => report.lock().unwrap().add(res),
            Err(e) => report.lock().unwrap().add(FileResult {
                path: input_path.clone(),
                original_size: 0,
                compressed_size: 0,
                skipped: false,
                error: Some(e.to_string()),
            }),
        }
    });

    report.lock().unwrap().print_summary();
    Ok(())
}

fn handle_pdf(
    inputs: &[PathBuf],
    output: &Path,
    quality: u8,
    width: Option<u32>,
    height: Option<u32>,
    recursive: bool,
) -> Result<()> {
    let mut images = Vec::new();
    for item in inputs {
        if item.is_dir() {
            let mut found = collect_files_matching(item, recursive, |p| {
                p.extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase())
                    .is_some_and(|ext| is_image_extension(&ext))
            })
            .with_context(|| format!("Failed to scan directory {}", item.display()))?;
            found.sort();
            images.extend(found);
        } else if item.is_file() {
            images.push(item.clone());
        } else {
            anyhow::bail!("Input path does not exist: {}", item.display());
        }
    }

    if images.is_empty() {
        anyhow::bail!("No supported images found for PDF generation");
    }

    let pages = images_to_pdf(&images, output, quality, width, height)?;
    let size = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
    println!(
        "Created PDF {} with {} page(s) ({:.2} MB)",
        output.display(),
        pages,
        size as f64 / 1024.0 / 1024.0
    );
    Ok(())
}
