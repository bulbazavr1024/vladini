use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use anyhow::Result;
use serde_json::{Value, json};

use crate::agent_media::{generate_storyboard, visual_diff};
use crate::ai_bridge::{ocr_image, transcribe_media};
use crate::config::{ProcessingConfig, parse_byte_size};
use crate::converter::{ConvertFormat, convert_image_file, convert_media};
use crate::doc::read_document;
use crate::files::{find_exact_duplicates, find_visual_duplicates, hash_file};
use crate::inspect::inspect_json;
use crate::io::write_file;
use crate::pdf::images_to_pdf;

const PROTOCOL_VERSION: &str = "2024-11-05";

/// Run a JSON-RPC 2.0 stdio MCP server exposing vladini's core tools to AI agents.
pub fn run_mcp_server() -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("Parse error: {}", e) }
                });
                writeln!(out, "{}", err)?;
                out.flush()?;
                continue;
            }
        };

        if let Some(resp) = handle_rpc_message(&msg) {
            writeln!(out, "{}", resp)?;
            out.flush()?;
        }
    }

    Ok(())
}

/// Handle a single JSON-RPC 2.0 message; returns `None` for notifications (messages without `id`).
pub fn handle_rpc_message(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");

    // Notifications (no id) require no response
    let id = id?;

    let result = match method {
        "initialize" => Ok(json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "vladini",
                "version": env!("CARGO_PKG_VERSION"),
            }
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            Ok(execute_tool(name, &args))
        }
        other => Err((-32601, format!("Method not found: {}", other))),
    };

    Some(match result {
        Ok(val) => json!({ "jsonrpc": "2.0", "id": id, "result": val }),
        Err((code, message)) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": message }
        }),
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "inspect_media",
            "description": "Inspect metadata (dimensions, duration, codecs, bitrate, tags) of any image, audio, or video file.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        },
        {
            "name": "read_document",
            "description": "Convert .docx, .xlsx, .pptx, .html, or .pdf into clean Markdown or CSV text.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "format": { "type": "string", "enum": ["md", "csv", "txt"], "default": "md" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "video_storyboard",
            "description": "Generate a single tiled contact-sheet image with timestamps from a video so an agent can inspect the whole clip at once.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": { "type": "string" },
                    "output": { "type": "string" },
                    "cols": { "type": "integer", "default": 4 },
                    "rows": { "type": "integer", "default": 4 },
                    "width": { "type": "integer", "default": 320 },
                    "start": { "type": "string" },
                    "end": { "type": "string" }
                },
                "required": ["input", "output"]
            }
        },
        {
            "name": "visual_diff",
            "description": "Compare two screenshots/images pixel-by-pixel; returns changed %, bounding box, and optional highlighted diff image.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "before": { "type": "string" },
                    "after": { "type": "string" },
                    "output": { "type": "string" },
                    "threshold": { "type": "integer", "default": 10 }
                },
                "required": ["before", "after"]
            }
        },
        {
            "name": "ocr_image",
            "description": "Extract text from an image using Tesseract OCR.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "lang": { "type": "string", "default": "eng" },
                    "psm": { "type": "integer" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "transcribe_media",
            "description": "Transcribe audio or video to text, SRT, VTT, or JSON using ffmpeg + whisper-cli.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "model": { "type": "string" },
                    "lang": { "type": "string", "default": "auto" },
                    "format": { "type": "string", "enum": ["txt", "srt", "vtt", "json"], "default": "txt" }
                },
                "required": ["path"]
            }
        },
        {
            "name": "convert_media",
            "description": "Convert an image (png/jpg/webp/avif, including heic input) or audio/video file to another format.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "input": { "type": "string" },
                    "output": { "type": "string" },
                    "quality": { "type": "integer", "default": 80 },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" },
                    "max_size": { "type": "string" },
                    "start": { "type": "string" },
                    "end": { "type": "string" },
                    "mute": { "type": "boolean", "default": false }
                },
                "required": ["input", "output"]
            }
        },
        {
            "name": "images_to_pdf",
            "description": "Combine one or more images into a single compact multi-page PDF.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "inputs": { "type": "array", "items": { "type": "string" } },
                    "output": { "type": "string" },
                    "quality": { "type": "integer", "default": 85 },
                    "width": { "type": "integer" }
                },
                "required": ["inputs", "output"]
            }
        },
        {
            "name": "find_duplicates",
            "description": "Find exact (SHA-256) or visually similar (--visual dHash) duplicate files in a directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string" },
                    "recursive": { "type": "boolean", "default": false },
                    "visual": { "type": "boolean", "default": false },
                    "threshold": { "type": "integer", "default": 6 }
                },
                "required": ["dir"]
            }
        },
        {
            "name": "hash_file",
            "description": "Return SHA-256 digest, byte size, and true MIME type (detected via magic bytes) for a file.",
            "inputSchema": {
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }
        }
    ])
}

fn tool_ok(text: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_err(msg: impl ToString) -> Value {
    json!({
        "content": [{ "type": "text", "text": msg.to_string() }],
        "isError": true
    })
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("missing required string argument '{}'", key))
}

fn execute_tool(name: &str, args: &Value) -> Value {
    let run = || -> Result<String, String> {
        match name {
            "inspect_media" => {
                let p = PathBuf::from(req_str(args, "path")?);
                let val = inspect_json(&p).map_err(|e| e.to_string())?;
                serde_json::to_string_pretty(&val).map_err(|e| e.to_string())
            }
            "read_document" => {
                let p = PathBuf::from(req_str(args, "path")?);
                let fmt = args.get("format").and_then(|v| v.as_str()).unwrap_or("md");
                read_document(&p, fmt).map_err(|e| e.to_string())
            }
            "video_storyboard" => {
                let inp = PathBuf::from(req_str(args, "input")?);
                let out = PathBuf::from(req_str(args, "output")?);
                let cols = args.get("cols").and_then(|v| v.as_u64()).unwrap_or(4) as u32;
                let rows = args.get("rows").and_then(|v| v.as_u64()).unwrap_or(4) as u32;
                let width = args.get("width").and_then(|v| v.as_u64()).unwrap_or(320) as u32;
                let start = args.get("start").and_then(|v| v.as_str());
                let end = args.get("end").and_then(|v| v.as_str());
                let rep = generate_storyboard(&inp, &out, cols, rows, width, start, end)
                    .map_err(|e| e.to_string())?;
                serde_json::to_string_pretty(&rep.to_json()).map_err(|e| e.to_string())
            }
            "visual_diff" => {
                let before = PathBuf::from(req_str(args, "before")?);
                let after = PathBuf::from(req_str(args, "after")?);
                let out = args.get("output").and_then(|v| v.as_str()).map(PathBuf::from);
                let threshold = args.get("threshold").and_then(|v| v.as_u64()).unwrap_or(10) as u8;
                let rep = visual_diff(&before, &after, out.as_deref(), threshold)
                    .map_err(|e| e.to_string())?;
                serde_json::to_string_pretty(&rep.to_json()).map_err(|e| e.to_string())
            }
            "ocr_image" => {
                let p = PathBuf::from(req_str(args, "path")?);
                let lang = args.get("lang").and_then(|v| v.as_str()).unwrap_or("eng");
                let psm = args.get("psm").and_then(|v| v.as_u64()).map(|v| v as u8);
                ocr_image(&p, lang, psm).map_err(|e| e.to_string())
            }
            "transcribe_media" => {
                let p = PathBuf::from(req_str(args, "path")?);
                let model = args.get("model").and_then(|v| v.as_str()).map(PathBuf::from);
                let lang = args.get("lang").and_then(|v| v.as_str()).unwrap_or("auto");
                let fmt = args.get("format").and_then(|v| v.as_str()).unwrap_or("txt");
                transcribe_media(&p, model.as_deref(), lang, fmt).map_err(|e| e.to_string())
            }
            "convert_media" => {
                let inp = PathBuf::from(req_str(args, "input")?);
                let out = PathBuf::from(req_str(args, "output")?);
                let ext = out
                    .extension()
                    .and_then(|e| e.to_str())
                    .ok_or_else(|| "output path must have an extension".to_string())?;
                let max_size = match args.get("max_size").and_then(|v| v.as_str()) {
                    Some(s) => Some(parse_byte_size(s)?),
                    None => None,
                };
                let cfg = ProcessingConfig {
                    quality: args.get("quality").and_then(|v| v.as_u64()).unwrap_or(80) as u8,
                    resize_width: args.get("width").and_then(|v| v.as_u64()).map(|v| v as u32),
                    resize_height: args.get("height").and_then(|v| v.as_u64()).map(|v| v as u32),
                    max_size,
                    start: args.get("start").and_then(|v| v.as_str()).map(String::from),
                    end: args.get("end").and_then(|v| v.as_str()).map(String::from),
                    mute: args.get("mute").and_then(|v| v.as_bool()).unwrap_or(false),
                    ..Default::default()
                };
                if let Some(fmt) = ConvertFormat::from_str(ext) {
                    let bytes = convert_image_file(&inp, fmt, &cfg).map_err(|e| e.to_string())?;
                    write_file(&out, &bytes).map_err(|e| e.to_string())?;
                } else {
                    convert_media(&inp, &out, &cfg).map_err(|e| e.to_string())?;
                }
                let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                serde_json::to_string_pretty(&json!({
                    "output": out.display().to_string(),
                    "output_bytes": size,
                }))
                .map_err(|e| e.to_string())
            }
            "images_to_pdf" => {
                let arr = args
                    .get("inputs")
                    .and_then(|v| v.as_array())
                    .ok_or_else(|| "missing required array argument 'inputs'".to_string())?;
                let inputs: Vec<PathBuf> = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(PathBuf::from))
                    .collect();
                let out = PathBuf::from(req_str(args, "output")?);
                let quality = args.get("quality").and_then(|v| v.as_u64()).unwrap_or(85) as u8;
                let width = args.get("width").and_then(|v| v.as_u64()).map(|v| v as u32);
                let pages = images_to_pdf(&inputs, &out, quality, width, None)
                    .map_err(|e| e.to_string())?;
                serde_json::to_string_pretty(&json!({
                    "output": out.display().to_string(),
                    "pages": pages,
                }))
                .map_err(|e| e.to_string())
            }
            "find_duplicates" => {
                let dir = PathBuf::from(req_str(args, "dir")?);
                let recursive = args.get("recursive").and_then(|v| v.as_bool()).unwrap_or(false);
                let visual = args.get("visual").and_then(|v| v.as_bool()).unwrap_or(false);
                let threshold = args.get("threshold").and_then(|v| v.as_u64()).unwrap_or(6) as u32;
                let rep = if visual {
                    find_visual_duplicates(&dir, recursive, threshold)
                } else {
                    find_exact_duplicates(&dir, recursive)
                }
                .map_err(|e| e.to_string())?;
                serde_json::to_string_pretty(&rep.to_json()).map_err(|e| e.to_string())
            }
            "hash_file" => {
                let p = PathBuf::from(req_str(args, "path")?);
                let info = hash_file(&p).map_err(|e| e.to_string())?;
                serde_json::to_string_pretty(&info.to_json()).map_err(|e| e.to_string())
            }
            other => Err(format!("unknown tool '{}'", other)),
        }
    };

    match run() {
        Ok(text) => tool_ok(text),
        Err(err) => tool_err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_initialize_list_and_hash_tool() {
        let init = handle_rpc_message(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}))
            .unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "vladini");

        let list = handle_rpc_message(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
            .unwrap();
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 10);

        let dir = std::env::temp_dir().join(format!("vladini_mcp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("hello.txt");
        std::fs::write(&f, b"abc").unwrap();

        let call = handle_rpc_message(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "hash_file",
                "arguments": { "path": f.to_string_lossy() }
            }
        }))
        .unwrap();
        assert_eq!(call["result"]["isError"], false);
        let text = call["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));

        // Notification without id produces None
        assert!(handle_rpc_message(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());

        // Unknown method -> JSON-RPC -32601
        let bad_method = handle_rpc_message(&json!({"jsonrpc": "2.0", "id": 4, "method": "nope"})).unwrap();
        assert_eq!(bad_method["error"]["code"], -32601);

        // Unknown tool -> isError: true
        let bad_tool = handle_rpc_message(&json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "nonexistent_tool", "arguments": {} }
        }))
        .unwrap();
        assert_eq!(bad_tool["result"]["isError"], true);

        // Test inspect_media, visual_diff, convert_media, images_to_pdf, read_document, find_duplicates via MCP
        let p1 = dir.join("img1.png");
        let p2 = dir.join("img2.png");
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(32, 24, image::Rgba([10, 20, 30, 255])))
            .save(&p1)
            .unwrap();
        std::fs::copy(&p1, &p2).unwrap();

        let insp = handle_rpc_message(&json!({
            "jsonrpc": "2.0", "id": 6, "method": "tools/call",
            "params": { "name": "inspect_media", "arguments": { "path": p1.to_string_lossy() } }
        })).unwrap();
        assert_eq!(insp["result"]["isError"], false);
        assert!(insp["result"]["content"][0]["text"].as_str().unwrap().contains("\"width\": 32"));

        let diff_call = handle_rpc_message(&json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": "visual_diff", "arguments": { "before": p1.to_string_lossy(), "after": p2.to_string_lossy() } }
        })).unwrap();
        assert_eq!(diff_call["result"]["isError"], false);
        assert!(diff_call["result"]["content"][0]["text"].as_str().unwrap().contains("\"identical\": true"));

        let out_webp = dir.join("converted.webp");
        let conv = handle_rpc_message(&json!({
            "jsonrpc": "2.0", "id": 8, "method": "tools/call",
            "params": { "name": "convert_media", "arguments": { "input": p1.to_string_lossy(), "output": out_webp.to_string_lossy() } }
        })).unwrap();
        assert_eq!(conv["result"]["isError"], false);
        assert!(out_webp.is_file());

        let out_pdf = dir.join("pack.pdf");
        let pdf_call = handle_rpc_message(&json!({
            "jsonrpc": "2.0", "id": 9, "method": "tools/call",
            "params": { "name": "images_to_pdf", "arguments": { "inputs": [p1.to_string_lossy()], "output": out_pdf.to_string_lossy() } }
        })).unwrap();
        assert_eq!(pdf_call["result"]["isError"], false);
        assert!(out_pdf.is_file());

        let html_p = dir.join("doc.html");
        std::fs::write(&html_p, "<h1>MCP Doc</h1><p>Works</p>").unwrap();
        let doc_call = handle_rpc_message(&json!({
            "jsonrpc": "2.0", "id": 10, "method": "tools/call",
            "params": { "name": "read_document", "arguments": { "path": html_p.to_string_lossy() } }
        })).unwrap();
        assert_eq!(doc_call["result"]["isError"], false);
        assert!(doc_call["result"]["content"][0]["text"].as_str().unwrap().contains("# MCP Doc"));

        let dedupe_call = handle_rpc_message(&json!({
            "jsonrpc": "2.0", "id": 11, "method": "tools/call",
            "params": { "name": "find_duplicates", "arguments": { "dir": dir.to_string_lossy() } }
        })).unwrap();
        assert_eq!(dedupe_call["result"]["isError"], false);
        assert!(dedupe_call["result"]["content"][0]["text"].as_str().unwrap().contains("\"duplicate_groups\": 1"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
