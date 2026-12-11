use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::Value;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_vladini")
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("vladini_int_{}_{}", name, std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_json(args: &[&str]) -> Value {
    let out = Command::new(bin()).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "vladini {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid JSON from vladini {:?}: {}\nraw stdout: {}",
            args,
            e,
            String::from_utf8_lossy(&out.stdout)
        )
    })
}

fn save_textured_png(path: &PathBuf, w: u32, h: u32) {
    let mut img = image::RgbaImage::new(w, h);
    let mut seed: u32 = 0xCAFE_BABE;
    for (x, y, px) in img.enumerate_pixels_mut() {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let r = ((x * 3) as u8).wrapping_add((seed >> 24) as u8 & 0x3f);
        let g = ((y * 3) as u8).wrapping_add((seed >> 16) as u8 & 0x3f);
        let b = (((x ^ y) * 3) as u8).wrapping_add((seed >> 8) as u8 & 0x3f);
        *px = image::Rgba([r, g, b, 255]);
    }
    image::DynamicImage::ImageRgba8(img).save(path).unwrap();
}

#[test]
fn cli_compress_convert_dry_run_delete_source_crop_strip_pdf_favicon() {
    let dir = temp_dir("img_flow");
    let src_png = dir.join("photo.png");
    save_textured_png(&src_png, 120, 80);

    // 1. compress --json --preset web
    let out_png = dir.join("compressed.png");
    let rep = run_json(&[
        "--json",
        "compress",
        src_png.to_str().unwrap(),
        out_png.to_str().unwrap(),
        "--preset",
        "web",
    ]);
    assert_eq!(rep["processed"], 1);
    assert_eq!(rep["errors"], 0);
    assert!(out_png.is_file());

    // 2. convert --dry-run --delete-source must NOT write output or delete input
    let dry_out = dir.join("dry.webp");
    let dry = run_json(&[
        "--json",
        "convert",
        src_png.to_str().unwrap(),
        dry_out.to_str().unwrap(),
        "--dry-run",
        "--delete-source",
    ]);
    assert_eq!(dry["dry_run"], true);
    assert!(!dry_out.exists());
    assert!(src_png.is_file());

    // 3. convert --delete-source deletes input after verified output
    let temp_src = dir.join("to_delete.png");
    fs::copy(&src_png, &temp_src).unwrap();
    let avif_out = dir.join("out.avif");
    let conv = run_json(&[
        "--json",
        "convert",
        temp_src.to_str().unwrap(),
        avif_out.to_str().unwrap(),
        "--delete-source",
    ]);
    assert_eq!(conv["processed"], 1);
    assert!(avif_out.is_file());
    assert!(!temp_src.exists());

    // 4. crop --aspect 1:1 + inspect --json
    let sq_out = dir.join("square.png");
    let crop = run_json(&[
        "--json",
        "crop",
        src_png.to_str().unwrap(),
        sq_out.to_str().unwrap(),
        "--aspect",
        "1:1",
    ]);
    assert_eq!(crop["processed"], 1);
    let insp = run_json(&["--json", "inspect", sq_out.to_str().unwrap()]);
    assert_eq!(insp["width"], 80);
    assert_eq!(insp["height"], 80);

    // 5. strip on JPEG with injected EXIF removes EXIF losslessly
    let jpg_with_exif = dir.join("exif.jpg");
    {
        let mut base = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(40, 40, image::Rgb([50, 90, 140])))
            .write_to(&mut std::io::Cursor::new(&mut base), image::ImageFormat::Jpeg)
            .unwrap();
        let exif = b"Exif\0\0SECRET_GPS_LOCATION";
        let mut raw = Vec::new();
        raw.extend_from_slice(&base[0..2]);
        raw.extend_from_slice(&[0xFF, 0xE1]);
        raw.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        raw.extend_from_slice(exif);
        raw.extend_from_slice(&base[2..]);
        fs::write(&jpg_with_exif, raw).unwrap();
    }
    let stripped_jpg = dir.join("stripped.jpg");
    let strip_rep = run_json(&[
        "--json",
        "strip",
        jpg_with_exif.to_str().unwrap(),
        stripped_jpg.to_str().unwrap(),
    ]);
    assert_eq!(strip_rep["processed"], 1);
    let stripped_bytes = fs::read(&stripped_jpg).unwrap();
    assert!(!stripped_bytes.windows(b"SECRET_GPS".len()).any(|w| w == b"SECRET_GPS"));

    // 6. pdf + favicon
    let pdf_out = dir.join("bundle.pdf");
    let pdf_rep = run_json(&[
        "--json",
        "pdf",
        src_png.to_str().unwrap(),
        sq_out.to_str().unwrap(),
        "-o",
        pdf_out.to_str().unwrap(),
    ]);
    assert_eq!(pdf_rep["pages"], 2);
    assert!(pdf_out.is_file());

    let fav_dir = dir.join("favicons");
    let fav_rep = run_json(&[
        "--json",
        "favicon",
        sq_out.to_str().unwrap(),
        fav_dir.to_str().unwrap(),
        "--name",
        "IntTest",
    ]);
    assert_eq!(fav_rep["files"].as_array().unwrap().len(), 7);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_agent_tools_diff_doc_dedupe_hash_skill_completions_and_mcp() {
    let dir = temp_dir("agent_flow");
    let p1 = dir.join("a.png");
    let p2 = dir.join("b.png");
    save_textured_png(&p1, 48, 48);
    fs::copy(&p1, &p2).unwrap();

    // diff --json
    let diff_out = dir.join("diff.png");
    let diff = run_json(&[
        "--json",
        "diff",
        p1.to_str().unwrap(),
        p2.to_str().unwrap(),
        diff_out.to_str().unwrap(),
    ]);
    assert_eq!(diff["identical"], true);
    assert!(diff_out.is_file());

    // doc --json on HTML
    let html_p = dir.join("page.html");
    fs::write(&html_p, "<html><body><h1>Title</h1><script>x()</script><p>Body</p></body></html>")
        .unwrap();
    let doc = run_json(&["--json", "doc", html_p.to_str().unwrap()]);
    assert!(doc["content"].as_str().unwrap().contains("# Title"));
    assert!(!doc["content"].as_str().unwrap().contains("x()"));

    // dedupe --json (exact + visual)
    let dedupe = run_json(&["--json", "dedupe", dir.to_str().unwrap()]);
    assert_eq!(dedupe["duplicate_groups"], 1);
    let visual = run_json(&["--json", "dedupe", dir.to_str().unwrap(), "--visual"]);
    assert!(visual["duplicate_groups"].as_u64().unwrap() >= 1);

    // hash --json
    let hash = run_json(&["--json", "hash", p1.to_str().unwrap()]);
    assert_eq!(hash["mime"], "image/png");
    assert_eq!(hash["sha256"].as_str().unwrap().len(), 64);

    // skill --install --dir
    let skill_dir = dir.join("skills");
    let sk = run_json(&["--json", "skill", "--install", "--dir", skill_dir.to_str().unwrap()]);
    assert!(PathBuf::from(sk["installed"].as_str().unwrap()).is_file());

    // completions zsh
    let comp = Command::new(bin()).args(["completions", "zsh"]).output().unwrap();
    assert!(comp.status.success());
    assert!(String::from_utf8_lossy(&comp.stdout).contains("_vladini"));

    // mcp stdio JSON-RPC roundtrip
    let mut child = Command::new(bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize"}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#).unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list"}}"#).unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"hash_file","arguments":{{"path":"{}"}}}}}}"#,
            p1.to_string_lossy().replace('\\', "\\\\")
        )
        .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // Notification produces no output -> exactly 3 responses
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 10);
    assert_eq!(lines[2]["result"]["isError"], false);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn cli_video_commands_trim_mute_concat_storyboard_extract_inspect() {
    if Command::new("ffmpeg").arg("-version").output().is_err() {
        eprintln!("skipped: ffmpeg not installed");
        return;
    }
    let dir = temp_dir("video_flow");
    let clip = dir.join("clip.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-nostdin", "-y", "-loglevel", "error",
            "-f", "lavfi", "-i", "testsrc=s=160x90:d=2",
            "-f", "lavfi", "-i", "sine=frequency=440:duration=2",
            "-c:v", "libx264", "-c:a", "aac",
        ])
        .arg(&clip)
        .status()
        .unwrap();
    assert!(status.success());

    let trimmed = dir.join("trim.mp4");
    let tr = run_json(&[
        "--json", "trim", clip.to_str().unwrap(), trimmed.to_str().unwrap(),
        "--start", "0.2", "--end", "1.4",
    ]);
    assert!(tr["output_bytes"].as_u64().unwrap() > 0);

    let muted = dir.join("mute.mp4");
    let mu = run_json(&["--json", "mute", clip.to_str().unwrap(), muted.to_str().unwrap()]);
    assert_eq!(mu.as_array().unwrap().len(), 1);

    let merged = dir.join("merged.mp4");
    let cc = run_json(&[
        "--json", "concat", clip.to_str().unwrap(), clip.to_str().unwrap(),
        "-o", merged.to_str().unwrap(),
    ]);
    assert!(cc["output_bytes"].as_u64().unwrap() > 0);

    let sheet = dir.join("sheet.jpg");
    let sb = run_json(&[
        "--json", "storyboard", clip.to_str().unwrap(), sheet.to_str().unwrap(),
        "--cols", "2", "--rows", "2", "--width", "160",
    ]);
    assert!(sb["frames"].as_u64().unwrap() >= 2);
    assert!(sheet.is_file());

    let frames_dir = dir.join("frames");
    let ex = run_json(&[
        "--json", "extract", clip.to_str().unwrap(), frames_dir.to_str().unwrap(),
        "--fps", "1", "--format", "jpg",
    ]);
    assert!(ex["frames"].as_u64().unwrap() >= 1);

    let insp = run_json(&["--json", "inspect", clip.to_str().unwrap()]);
    assert_eq!(insp["kind"], "media");
    assert!(insp["duration_secs"].as_f64().unwrap() > 1.5);

    let _ = fs::remove_dir_all(&dir);
}
