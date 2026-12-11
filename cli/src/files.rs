use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use image::DynamicImage;
use rayon::prelude::*;
use serde_json::{Value, json};
use walkdir::WalkDir;

use crate::converter::is_image_extension;
use crate::error::ProcessingError;
use crate::processor::decode_image;
use crate::updater::sha256_hex;

pub struct FileHashInfo {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub sha256: String,
    pub mime: &'static str,
}

impl FileHashInfo {
    pub fn to_json(&self) -> Value {
        json!({
            "path": self.path.display().to_string(),
            "size_bytes": self.size_bytes,
            "sha256": self.sha256,
            "mime": self.mime,
        })
    }
}

pub struct DuplicateGroup {
    pub key: String,
    pub files: Vec<PathBuf>,
    pub reclaimable_bytes: u64,
}

pub struct DedupeReport {
    pub mode: &'static str,
    pub scanned_files: usize,
    pub groups: Vec<DuplicateGroup>,
    pub total_reclaimable_bytes: u64,
}

impl DedupeReport {
    pub fn to_json(&self) -> Value {
        let groups: Vec<Value> = self
            .groups
            .iter()
            .map(|g| {
                json!({
                    "key": g.key,
                    "reclaimable_bytes": g.reclaimable_bytes,
                    "files": g.files.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({
            "mode": self.mode,
            "scanned_files": self.scanned_files,
            "duplicate_groups": self.groups.len(),
            "total_reclaimable_bytes": self.total_reclaimable_bytes,
            "groups": groups,
        })
    }
}

/// Detect true MIME type from magic bytes (never trusting the file extension alone).
pub fn detect_mime(bytes: &[u8], path: Option<&Path>) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return "image/gif";
    }
    if bytes.starts_with(b"BM") {
        return "image/bmp";
    }
    if bytes.starts_with(b"II*\x00") || bytes.starts_with(b"MM\x00*") {
        return "image/tiff";
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        return match brand {
            b"avif" | b"avis" => "image/avif",
            b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1" => "image/heic",
            b"qt  " => "video/quicktime",
            b"M4A " => "audio/mp4",
            _ => "video/mp4",
        };
    }
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        // EBML: WebM vs Matroska
        if bytes[..bytes.len().min(64)].windows(4).any(|w| w == b"webm") {
            return "video/webm";
        }
        return "video/x-matroska";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"AVI " {
        return "video/x-msvideo";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return "audio/wav";
    }
    if bytes.starts_with(b"fLaC") {
        return "audio/flac";
    }
    if bytes.starts_with(b"OggS") {
        return "audio/ogg";
    }
    if bytes.starts_with(b"ID3") || (bytes.len() >= 2 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0) {
        return "audio/mpeg";
    }
    if bytes.starts_with(b"%PDF-") {
        return "application/pdf";
    }
    if bytes.starts_with(b"PK\x03\x04") {
        if let Some(ext) = path.and_then(|p| p.extension()).and_then(|e| e.to_str()) {
            match ext.to_ascii_lowercase().as_str() {
                "docx" => return "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "xlsx" => return "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "pptx" => return "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                "epub" => return "application/epub+zip",
                _ => {}
            }
        }
        return "application/zip";
    }
    if bytes.starts_with(&[0x1F, 0x8B]) {
        return "application/gzip";
    }
    if bytes.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return "application/zstd";
    }
    if bytes.starts_with(b"7z\xBC\xAF\x27\x1C") {
        return "application/x-7z-compressed";
    }
    if bytes.starts_with(b"SQLite format 3\0") {
        return "application/vnd.sqlite3";
    }
    if bytes.starts_with(b"\x00asm") {
        return "application/wasm";
    }
    if bytes.starts_with(b"\x7FELF") {
        return "application/x-elf";
    }
    if bytes.starts_with(b"MZ") {
        return "application/vnd.microsoft.portable-executable";
    }
    if bytes.starts_with(&[0xCF, 0xFA, 0xED, 0xFE]) || bytes.starts_with(&[0xCE, 0xFA, 0xED, 0xFE]) {
        return "application/x-mach-binary";
    }
    if let Ok(s) = std::str::from_utf8(&bytes[..bytes.len().min(4096)]) {
        let t = s.trim_start();
        if t.starts_with("<!DOCTYPE html") || t.starts_with("<html") || t.starts_with("<HTML") {
            return "text/html";
        }
        if t.starts_with("<?xml") || t.starts_with("<svg") {
            return if t.contains("<svg") { "image/svg+xml" } else { "application/xml" };
        }
        if (t.starts_with('{') || t.starts_with('[')) && serde_json::from_slice::<Value>(bytes).is_ok() {
            return "application/json";
        }
        if !bytes.iter().take(4096).any(|&b| b == 0) {
            return "text/plain";
        }
    }
    "application/octet-stream"
}

/// Compute SHA-256, byte size, and true MIME type for a file.
pub fn hash_file(path: &Path) -> Result<FileHashInfo, ProcessingError> {
    let bytes = fs::read(path).map_err(|e| ProcessingError::ReadFile {
        path: path.to_path_buf(),
        source: e,
    })?;
    let size_bytes = bytes.len() as u64;
    let mime = detect_mime(&bytes, Some(path));
    let sha256 = sha256_hex(&bytes);
    Ok(FileHashInfo {
        path: path.to_path_buf(),
        size_bytes,
        sha256,
        mime,
    })
}

/// 64-bit perceptual difference hash (dHash) of an image: invariant to resizing and minor compression.
pub fn dhash_image(img: &DynamicImage) -> u64 {
    let gray = img
        .resize_exact(9, 8, image::imageops::FilterType::Triangle)
        .to_luma8();
    let mut hash = 0u64;
    let mut bit = 0u32;
    for y in 0..8 {
        for x in 0..8 {
            let left = gray.get_pixel(x, y)[0];
            let right = gray.get_pixel(x + 1, y)[0];
            if left > right {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

fn walk_files(dir: &Path, recursive: bool) -> Vec<PathBuf> {
    let max_depth = if recursive { usize::MAX } else { 1 };
    WalkDir::new(dir)
        .max_depth(max_depth)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .collect()
}

/// Find exact duplicate files by grouping on file size first, then SHA-256.
pub fn find_exact_duplicates(dir: &Path, recursive: bool) -> Result<DedupeReport, ProcessingError> {
    let all_files = walk_files(dir, recursive);
    let scanned_files = all_files.len();

    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for p in all_files {
        if let Ok(meta) = fs::metadata(&p) {
            by_size.entry(meta.len()).or_default().push(p);
        }
    }

    let candidates: Vec<(u64, PathBuf)> = by_size
        .into_iter()
        .filter(|(_, paths)| paths.len() >= 2)
        .flat_map(|(sz, paths)| paths.into_iter().map(move |p| (sz, p)))
        .collect();

    let hashed: Vec<(String, u64, PathBuf)> = candidates
        .par_iter()
        .filter_map(|(sz, p)| {
            let bytes = fs::read(p).ok()?;
            Some((sha256_hex(&bytes), *sz, p.clone()))
        })
        .collect();

    let mut by_hash: HashMap<String, (u64, Vec<PathBuf>)> = HashMap::new();
    for (h, sz, p) in hashed {
        by_hash.entry(h).or_insert((sz, Vec::new())).1.push(p);
    }

    let mut groups: Vec<DuplicateGroup> = by_hash
        .into_iter()
        .filter(|(_, (_, paths))| paths.len() >= 2)
        .map(|(h, (sz, mut paths))| {
            paths.sort();
            let reclaimable = sz * (paths.len() as u64 - 1);
            DuplicateGroup {
                key: h,
                files: paths,
                reclaimable_bytes: reclaimable,
            }
        })
        .collect();
    groups.sort_by(|a, b| b.reclaimable_bytes.cmp(&a.reclaimable_bytes));
    let total_reclaimable_bytes = groups.iter().map(|g| g.reclaimable_bytes).sum();

    Ok(DedupeReport {
        mode: "sha256",
        scanned_files,
        groups,
        total_reclaimable_bytes,
    })
}

/// Find visually similar images via 64-bit dHash within Hamming distance `<= threshold`.
pub fn find_visual_duplicates(
    dir: &Path,
    recursive: bool,
    threshold: u32,
) -> Result<DedupeReport, ProcessingError> {
    let image_files: Vec<PathBuf> = walk_files(dir, recursive)
        .into_iter()
        .filter(|p| {
            p.extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .is_some_and(|ext| is_image_extension(&ext))
        })
        .collect();
    let scanned_files = image_files.len();

    let items: Vec<(PathBuf, u64, u64)> = image_files
        .par_iter()
        .filter_map(|p| {
            let bytes = fs::read(p).ok()?;
            let sz = bytes.len() as u64;
            let img = decode_image(&bytes, None).ok()?;
            Some((p.clone(), sz, dhash_image(&img)))
        })
        .collect();

    // Union-find clustering for pairs with Hamming distance <= threshold
    let n = items.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for i in 0..n {
        for j in (i + 1)..n {
            if (items[i].2 ^ items[j].2).count_ones() <= threshold {
                let ri = find(&mut parent, i);
                let rj = find(&mut parent, j);
                if ri != rj {
                    parent[rj] = ri;
                }
            }
        }
    }

    let mut clusters: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let r = find(&mut parent, i);
        clusters.entry(r).or_default().push(i);
    }

    let mut groups: Vec<DuplicateGroup> = clusters
        .into_values()
        .filter(|idxs| idxs.len() >= 2)
        .map(|idxs| {
            let mut entries: Vec<(PathBuf, u64)> = idxs
                .iter()
                .map(|&i| (items[i].0.clone(), items[i].1))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let max_sz = entries.iter().map(|(_, s)| *s).max().unwrap_or(0);
            let sum_sz: u64 = entries.iter().map(|(_, s)| *s).sum();
            let key = format!("{:016x}", items[idxs[0]].2);
            DuplicateGroup {
                key,
                files: entries.into_iter().map(|(p, _)| p).collect(),
                reclaimable_bytes: sum_sz.saturating_sub(max_sz),
            }
        })
        .collect();
    groups.sort_by(|a, b| b.reclaimable_bytes.cmp(&a.reclaimable_bytes));
    let total_reclaimable_bytes = groups.iter().map(|g| g.reclaimable_bytes).sum();

    Ok(DedupeReport {
        mode: "visual-dhash",
        scanned_files,
        groups,
        total_reclaimable_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_mime_magic_bytes() {
        assert_eq!(detect_mime(b"\x89PNG\r\n\x1a\nxxxx", None), "image/png");
        assert_eq!(detect_mime(&[0xFF, 0xD8, 0xFF, 0xE0], None), "image/jpeg");
        assert_eq!(detect_mime(b"RIFF\x00\x00\x00\x00WEBP", None), "image/webp");
        assert_eq!(detect_mime(b"GIF89a...", None), "image/gif");
        assert_eq!(detect_mime(b"\x00\x00\x00\x1cftypavif", None), "image/avif");
        assert_eq!(detect_mime(b"\x00\x00\x00\x18ftypheic", None), "image/heic");
        assert_eq!(detect_mime(b"\x00\x00\x00\x18ftypisom", None), "video/mp4");
        assert_eq!(detect_mime(b"fLaC\x00\x00", None), "audio/flac");
        assert_eq!(detect_mime(b"OggS\x00\x00", None), "audio/ogg");
        assert_eq!(detect_mime(b"%PDF-1.4\n...", None), "application/pdf");
        assert_eq!(
            detect_mime(b"PK\x03\x04xxxx", Some(Path::new("report.docx"))),
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        );
        assert_eq!(detect_mime(b"\x1F\x8B\x08\x00", None), "application/gzip");
        assert_eq!(detect_mime(b"SQLite format 3\0", None), "application/vnd.sqlite3");
        assert_eq!(detect_mime(b"\x00asm\x01\x00\x00\x00", None), "application/wasm");
        assert_eq!(detect_mime(b"{\"ok\":true}", None), "application/json");
        assert_eq!(detect_mime(b"<html><body>hi</body></html>", None), "text/html");
        assert_eq!(detect_mime(b"plain utf8 text", None), "text/plain");
        assert_eq!(detect_mime(&[0x00, 0x01, 0x02, 0x03], None), "application/octet-stream");
    }

    #[test]
    fn dhash_distinguishes_inverted_images() {
        let mut grad = image::RgbaImage::new(64, 64);
        let mut inv = image::RgbaImage::new(64, 64);
        for (x, y, px) in grad.enumerate_pixels_mut() {
            let v = (x * 4) as u8;
            *px = image::Rgba([v, v, v, 255]);
            inv.put_pixel(x, y, image::Rgba([255 - v, 255 - v, 255 - v, 255]));
        }
        let h1 = dhash_image(&DynamicImage::ImageRgba8(grad));
        let h2 = dhash_image(&DynamicImage::ImageRgba8(inv));
        assert!((h1 ^ h2).count_ones() >= 48, "expected distant hashes, dist={}", (h1 ^ h2).count_ones());
    }

    #[test]
    fn exact_and_visual_dedupe_find_duplicates() {
        let dir = std::env::temp_dir().join(format!("vladini_dedupe_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut img = image::RgbaImage::new(64, 64);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgba([(x * 4) as u8, (y * 4) as u8, 80, 255]);
        }
        let d = DynamicImage::ImageRgba8(img);
        let p1 = dir.join("a.png");
        let p2 = dir.join("b.png");
        let p3 = dir.join("c_resized.jpg");
        d.save(&p1).unwrap();
        fs::copy(&p1, &p2).unwrap();
        d.resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
            .to_rgb8()
            .save(&p3)
            .unwrap();

        let exact = find_exact_duplicates(&dir, false).unwrap();
        assert_eq!(exact.groups.len(), 1);
        assert_eq!(exact.groups[0].files.len(), 2);

        let visual = find_visual_duplicates(&dir, false, 6).unwrap();
        assert_eq!(visual.groups.len(), 1);
        assert_eq!(visual.groups[0].files.len(), 3);

        let _ = fs::remove_dir_all(&dir);
    }
}
