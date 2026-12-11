use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::process::Command;

use flate2::read::ZlibDecoder;
use zip::ZipArchive;

use crate::error::ProcessingError;

/// Extract clean Markdown, CSV (for `.xlsx`), or plain text from `.docx`, `.xlsx`, `.pptx`, `.html`, or `.pdf`.
pub fn read_document(path: &Path, format: &str) -> Result<String, ProcessingError> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    let fmt = format.to_ascii_lowercase();
    match ext.as_str() {
        "docx" => read_docx(path),
        "xlsx" => read_xlsx(path, fmt == "csv"),
        "pptx" => read_pptx(path),
        "html" | "htm" => {
            let raw = fs::read_to_string(path).map_err(|e| ProcessingError::ReadFile {
                path: path.to_path_buf(),
                source: e,
            })?;
            Ok(html_to_markdown(&raw))
        }
        "pdf" => read_pdf_text(path),
        other => Err(ProcessingError::UnsupportedFormat(format!(
            "unsupported document format '.{}' (supported: docx, xlsx, pptx, html, pdf)",
            other
        ))),
    }
}

fn open_zip(path: &Path) -> Result<ZipArchive<File>, ProcessingError> {
    let file = File::open(path).map_err(|e| ProcessingError::ReadFile {
        path: path.to_path_buf(),
        source: e,
    })?;
    ZipArchive::new(file)
        .map_err(|e| ProcessingError::Decode(format!("Failed to open Office ZIP archive: {}", e)))
}

fn read_zip_entry(archive: &mut ZipArchive<File>, name: &str) -> Option<String> {
    let mut entry = archive.by_name(name).ok()?;
    let mut s = String::new();
    entry.read_to_string(&mut s).ok()?;
    Some(s)
}

/// Unescape common XML/HTML entities (`&amp;`, `&lt;`, `&#123;`, `&#x1F;`, `&nbsp;`).
pub fn unescape_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        if ch == '&' {
            if let Some(semi_rel) = input[i + 1..].find(';') {
                let entity = &input[i + 1..i + 1 + semi_rel];
                let decoded: Option<char> = match entity {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    s if s.starts_with("#x") || s.starts_with("#X") => {
                        u32::from_str_radix(&s[2..], 16).ok().and_then(char::from_u32)
                    }
                    s if s.starts_with('#') => s[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                if let Some(c) = decoded {
                    out.push(c);
                    let end = i + 1 + semi_rel;
                    while let Some(&(next_i, _)) = chars.peek() {
                        chars.next();
                        if next_i == end {
                            break;
                        }
                    }
                    continue;
                }
            }
        }
        out.push(ch);
    }
    out
}

/// Extract the value of attribute `attr="..."` or `attr='...'` from an XML opening tag string.
fn xml_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let needle_dq = format!("{}=\"", attr);
    if let Some(pos) = tag.find(&needle_dq) {
        let rest = &tag[pos + needle_dq.len()..];
        return rest.split('"').next();
    }
    let needle_sq = format!("{}='", attr);
    if let Some(pos) = tag.find(&needle_sq) {
        let rest = &tag[pos + needle_sq.len()..];
        return rest.split('\'').next();
    }
    None
}

/// Extract concatenated text of all `<tag_name ...>...</tag_name>` elements inside `xml`.
fn collect_xml_text_tags(xml: &str, tag_name: &str) -> String {
    let mut out = String::new();
    let open_prefix = format!("<{}", tag_name);
    let close_tag = format!("</{}>", tag_name);
    let mut pos = 0;

    while let Some(rel) = xml[pos..].find(&open_prefix) {
        let start = pos + rel;
        let after_name = start + open_prefix.len();
        let next_ch = xml[after_name..].chars().next();
        if !matches!(next_ch, Some('>') | Some(' ') | Some('/') | Some('\t') | Some('\n')) {
            pos = after_name;
            continue;
        }
        let Some(gt_rel) = xml[after_name..].find('>') else {
            break;
        };
        let tag_end = after_name + gt_rel;
        if xml[..tag_end].ends_with('/') {
            pos = tag_end + 1;
            continue;
        }
        let content_start = tag_end + 1;
        let Some(close_rel) = xml[content_start..].find(&close_tag) else {
            break;
        };
        out.push_str(&unescape_entities(&xml[content_start..content_start + close_rel]));
        pos = content_start + close_rel + close_tag.len();
    }

    out
}

fn iter_xml_blocks<'a>(xml: &'a str, tag_name: &str) -> Vec<(&'a str, &'a str)> {
    let mut blocks = Vec::new();
    let open_prefix = format!("<{}", tag_name);
    let close_tag = format!("</{}>", tag_name);
    let mut pos = 0;

    while let Some(rel) = xml[pos..].find(&open_prefix) {
        let start = pos + rel;
        let after_name = start + open_prefix.len();
        let next_ch = xml[after_name..].chars().next();
        if !matches!(next_ch, Some('>') | Some(' ') | Some('/') | Some('\t') | Some('\n')) {
            pos = after_name;
            continue;
        }
        let Some(gt_rel) = xml[after_name..].find('>') else {
            break;
        };
        let tag_end = after_name + gt_rel;
        let open_tag = &xml[start..=tag_end];
        if open_tag.ends_with("/>") {
            pos = tag_end + 1;
            continue;
        }
        let content_start = tag_end + 1;
        let Some(close_rel) = xml[content_start..].find(&close_tag) else {
            break;
        };
        let inner = &xml[content_start..content_start + close_rel];
        blocks.push((open_tag, inner));
        pos = content_start + close_rel + close_tag.len();
    }

    blocks
}

fn read_docx(path: &Path) -> Result<String, ProcessingError> {
    let mut archive = open_zip(path)?;
    let xml = read_zip_entry(&mut archive, "word/document.xml").ok_or_else(|| {
        ProcessingError::Decode("Invalid .docx: missing word/document.xml".to_string())
    })?;

    // Process top-level body children (paragraphs and tables in document order)
    let body = xml
        .find("<w:body")
        .and_then(|s| xml[s..].find('>').map(|g| s + g + 1))
        .and_then(|start| xml[start..].find("</w:body>").map(|e| &xml[start..start + e]))
        .unwrap_or(&xml);

    let mut lines = Vec::new();
    let mut pos = 0;
    while pos < body.len() {
        let next_p = body[pos..].find("<w:p").map(|i| pos + i);
        let next_tbl = body[pos..].find("<w:tbl").map(|i| pos + i);

        match (next_p, next_tbl) {
            (None, None) => break,
            (Some(tp), Some(tt)) if tt < tp => {
                if let Some(end_rel) = body[tt..].find("</w:tbl>") {
                    let tbl_xml = &body[tt..tt + end_rel + 8];
                    let md_table = parse_docx_table(tbl_xml);
                    if !md_table.is_empty() {
                        lines.push(md_table);
                    }
                    pos = tt + end_rel + 8;
                } else {
                    break;
                }
            }
            (None, Some(tt)) => {
                if let Some(end_rel) = body[tt..].find("</w:tbl>") {
                    let tbl_xml = &body[tt..tt + end_rel + 8];
                    let md_table = parse_docx_table(tbl_xml);
                    if !md_table.is_empty() {
                        lines.push(md_table);
                    }
                    pos = tt + end_rel + 8;
                } else {
                    break;
                }
            }
            (Some(tp), _) => {
                // Guard against <w:pPr>, <w:pStyle>, and self-closing <w:p/>
                let after = tp + 4;
                let next_ch = body[after..].chars().next();
                if !matches!(next_ch, Some('>') | Some(' ') | Some('/')) {
                    pos = after;
                    continue;
                }
                let Some(gt_rel) = body[after..].find('>') else {
                    break;
                };
                let open_end = after + gt_rel;
                if body[tp..=open_end].ends_with("/>") {
                    pos = open_end + 1;
                    continue;
                }
                if let Some(end_rel) = body[open_end + 1..].find("</w:p>") {
                    let p_end = open_end + 1 + end_rel + 6;
                    let p_xml = &body[tp..p_end];
                    let text = collect_xml_text_tags(p_xml, "w:t");
                    let trimmed = text.trim();
                    if !trimmed.is_empty() {
                        if let Some(level) = docx_heading_level(p_xml) {
                            lines.push(format!("{} {}", "#".repeat(level), trimmed));
                        } else if p_xml.contains("<w:numPr") {
                            lines.push(format!("- {}", trimmed));
                        } else {
                            lines.push(trimmed.to_string());
                        }
                    }
                    pos = p_end;
                } else {
                    pos = open_end + 1;
                }
            }
        }
    }

    Ok(lines.join("\n\n"))
}

fn docx_heading_level(p_xml: &str) -> Option<usize> {
    let pos = p_xml.find("<w:pStyle")?;
    let end = p_xml[pos..].find('>')?;
    let tag = &p_xml[pos..=pos + end];
    let val = xml_attr(tag, "w:val")?;
    let lower = val.to_ascii_lowercase();
    if lower == "title" {
        return Some(1);
    }
    if let Some(rest) = lower.strip_prefix("heading") {
        let digits: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<usize>() {
            return Some(n.clamp(1, 6));
        }
    }
    None
}

fn parse_docx_table(tbl_xml: &str) -> String {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for (_, tr) in iter_xml_blocks(tbl_xml, "w:tr") {
        let mut cells = Vec::new();
        for (_, tc) in iter_xml_blocks(tr, "w:tc") {
            let txt = collect_xml_text_tags(tc, "w:t")
                .replace('\n', " ")
                .replace('|', "\\|");
            cells.push(txt.trim().to_string());
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
    }
    format_markdown_table(&rows)
}

fn format_markdown_table(rows: &[Vec<String>]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if cols == 0 {
        return String::new();
    }
    let mut out = String::new();
    for (idx, row) in rows.iter().enumerate() {
        out.push('|');
        for c in 0..cols {
            let cell = row.get(c).map(|s| s.as_str()).unwrap_or("");
            out.push(' ');
            out.push_str(&cell.replace('|', "\\|").replace('\n', " "));
            out.push_str(" |");
        }
        out.push('\n');
        if idx == 0 {
            out.push('|');
            for _ in 0..cols {
                out.push_str(" --- |");
            }
            out.push('\n');
        }
    }
    out.trim_end().to_string()
}

fn format_csv(rows: &[Vec<String>]) -> String {
    let mut out = String::new();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            if cell.contains(',') || cell.contains('"') || cell.contains('\n') {
                out.push('"');
                out.push_str(&cell.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(cell);
            }
        }
        out.push('\n');
    }
    out.trim_end().to_string()
}

fn col_ref_to_index(cell_ref: &str) -> Option<usize> {
    let mut idx = 0usize;
    let mut found = false;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            found = true;
            idx = idx * 26 + ((b.to_ascii_uppercase() - b'A') as usize + 1);
        } else {
            break;
        }
    }
    found.then(|| idx - 1)
}

fn read_xlsx(path: &Path, as_csv: bool) -> Result<String, ProcessingError> {
    let mut archive = open_zip(path)?;

    // Parse sharedStrings.xml if present
    let shared_strings: Vec<String> = read_zip_entry(&mut archive, "xl/sharedStrings.xml")
        .map(|xml| {
            iter_xml_blocks(&xml, "si")
                .into_iter()
                .map(|(_, si)| collect_xml_text_tags(si, "t"))
                .collect()
        })
        .unwrap_or_default();

    // Parse sheet names from workbook.xml
    let sheet_names: Vec<String> = read_zip_entry(&mut archive, "xl/workbook.xml")
        .map(|xml| {
            let mut names = Vec::new();
            let mut pos = 0;
            while let Some(rel) = xml[pos..].find("<sheet ") {
                let start = pos + rel;
                let Some(gt) = xml[start..].find('>') else { break };
                let tag = &xml[start..=start + gt];
                if let Some(name) = xml_attr(tag, "name") {
                    names.push(unescape_entities(name));
                }
                pos = start + gt + 1;
            }
            names
        })
        .unwrap_or_default();

    // Collect worksheet entry paths sorted numerically (sheet1.xml, sheet2.xml, ...)
    let mut sheet_paths: Vec<(usize, String)> = (0..archive.len())
        .filter_map(|i| {
            let name = archive.by_index(i).ok()?.name().to_string();
            let rest = name.strip_prefix("xl/worksheets/sheet")?.strip_suffix(".xml")?;
            let num: usize = rest.parse().ok()?;
            Some((num, name))
        })
        .collect();
    sheet_paths.sort_by_key(|(n, _)| *n);

    if sheet_paths.is_empty() {
        return Err(ProcessingError::Decode(
            "Invalid .xlsx: no xl/worksheets/sheet*.xml found".to_string(),
        ));
    }

    let mut sections = Vec::new();
    for (idx, (_, entry_path)) in sheet_paths.iter().enumerate() {
        let Some(xml) = read_zip_entry(&mut archive, entry_path) else {
            continue;
        };
        let mut rows: Vec<Vec<String>> = Vec::new();
        for (_, row_xml) in iter_xml_blocks(&xml, "row") {
            let mut row_cells: Vec<String> = Vec::new();
            for (c_tag, c_inner) in iter_xml_blocks(row_xml, "c") {
                let cell_type = xml_attr(c_tag, "t").unwrap_or("");
                let target_col = xml_attr(c_tag, "r")
                    .and_then(col_ref_to_index)
                    .unwrap_or(row_cells.len());
                while row_cells.len() < target_col {
                    row_cells.push(String::new());
                }
                let val = if cell_type == "s" {
                    let v = collect_xml_text_tags(c_inner, "v");
                    v.trim()
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| shared_strings.get(i))
                        .cloned()
                        .unwrap_or_default()
                } else if cell_type == "inlineStr" {
                    collect_xml_text_tags(c_inner, "t")
                } else if cell_type == "b" {
                    if collect_xml_text_tags(c_inner, "v").trim() == "1" {
                        "TRUE".to_string()
                    } else {
                        "FALSE".to_string()
                    }
                } else {
                    collect_xml_text_tags(c_inner, "v")
                };
                if target_col == row_cells.len() {
                    row_cells.push(val);
                } else {
                    row_cells[target_col] = val;
                }
            }
            if row_cells.iter().any(|c| !c.is_empty()) {
                rows.push(row_cells);
            }
        }

        let title = sheet_names
            .get(idx)
            .cloned()
            .unwrap_or_else(|| format!("Sheet{}", idx + 1));
        if as_csv {
            if sheet_paths.len() > 1 {
                sections.push(format!("# {}\n{}", title, format_csv(&rows)));
            } else {
                sections.push(format_csv(&rows));
            }
        } else {
            let table = format_markdown_table(&rows);
            sections.push(format!("## {}\n\n{}", title, table));
        }
    }

    Ok(sections.join("\n\n"))
}

fn read_pptx(path: &Path) -> Result<String, ProcessingError> {
    let mut archive = open_zip(path)?;
    let mut slides: Vec<(usize, String)> = (0..archive.len())
        .filter_map(|i| {
            let name = archive.by_index(i).ok()?.name().to_string();
            let rest = name.strip_prefix("ppt/slides/slide")?.strip_suffix(".xml")?;
            let num: usize = rest.parse().ok()?;
            Some((num, name))
        })
        .collect();
    slides.sort_by_key(|(n, _)| *n);

    if slides.is_empty() {
        return Err(ProcessingError::Decode(
            "Invalid .pptx: no ppt/slides/slide*.xml found".to_string(),
        ));
    }

    let mut sections = Vec::new();
    for (num, entry_path) in slides {
        let Some(xml) = read_zip_entry(&mut archive, &entry_path) else {
            continue;
        };
        let mut lines = Vec::new();
        for (_, p_xml) in iter_xml_blocks(&xml, "a:p") {
            let text = collect_xml_text_tags(p_xml, "a:t");
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                lines.push(trimmed.to_string());
            }
        }
        sections.push(format!("## Slide {}\n\n{}", num, lines.join("\n")));
    }

    Ok(sections.join("\n\n"))
}

/// Convert HTML into compact Markdown suitable for AI agent consumption.
pub fn html_to_markdown(html: &str) -> String {
    // Strip comments and non-content blocks first
    let mut cleaned = strip_html_comments(html);
    for tag in ["script", "style", "noscript", "svg", "head"] {
        cleaned = strip_tag_block(&cleaned, tag);
    }

    let mut out = String::new();
    let bytes = cleaned.as_bytes();
    let mut i = 0;
    let mut link_href: Option<String> = None;
    let mut link_text = String::new();

    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(gt_rel) = cleaned[i..].find('>') {
                let raw_tag = &cleaned[i + 1..i + gt_rel];
                let tag_trim = raw_tag.trim();
                let is_close = tag_trim.starts_with('/');
                let name = tag_trim
                    .trim_start_matches('/')
                    .split(|c: char| c.is_whitespace() || c == '/')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();

                if !is_close {
                    match name.as_str() {
                        "h1" => out.push_str("\n\n# "),
                        "h2" => out.push_str("\n\n## "),
                        "h3" => out.push_str("\n\n### "),
                        "h4" => out.push_str("\n\n#### "),
                        "h5" => out.push_str("\n\n##### "),
                        "h6" => out.push_str("\n\n###### "),
                        "p" | "div" | "section" | "article" | "blockquote" | "tr" => {
                            out.push_str("\n\n");
                        }
                        "br" => out.push('\n'),
                        "li" => out.push_str("\n- "),
                        "td" | "th" => out.push_str(" | "),
                        "pre" => out.push_str("\n\n```\n"),
                        "code" => out.push('`'),
                        "a" => {
                            link_href = xml_attr(raw_tag, "href").map(|s| s.to_string());
                            link_text.clear();
                        }
                        _ => {}
                    }
                } else {
                    match name.as_str() {
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" => out.push_str("\n\n"),
                        "pre" => out.push_str("\n```\n\n"),
                        "code" => out.push('`'),
                        "a" => {
                            let label = link_text.trim();
                            if let Some(href) = link_href.take() {
                                if !label.is_empty() && !href.is_empty() && !href.starts_with("javascript:") {
                                    out.push_str(&format!("[{}]({})", label, href));
                                } else {
                                    out.push_str(label);
                                }
                            }
                            link_text.clear();
                        }
                        _ => {}
                    }
                }
                i += gt_rel + 1;
                continue;
            }
        }

        // Accumulate text until next `<`
        let next_lt = cleaned[i..].find('<').map(|rel| i + rel).unwrap_or(cleaned.len());
        let text = unescape_entities(&cleaned[i..next_lt]);
        if link_href.is_some() {
            link_text.push_str(&text);
        } else {
            out.push_str(&text);
        }
        i = next_lt;
    }

    // Collapse excessive whitespace / blank lines
    let mut result = Vec::new();
    let mut empty_run = 0usize;
    for line in out.lines() {
        let collapsed: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            empty_run += 1;
            if empty_run <= 1 && !result.is_empty() {
                result.push(String::new());
            }
        } else {
            empty_run = 0;
            result.push(collapsed);
        }
    }
    result.join("\n").trim().to_string()
}

fn strip_html_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while let Some(rel) = input[pos..].find("<!--") {
        out.push_str(&input[pos..pos + rel]);
        if let Some(end_rel) = input[pos + rel + 4..].find("-->") {
            pos = pos + rel + 4 + end_rel + 3;
        } else {
            return out;
        }
    }
    out.push_str(&input[pos..]);
    out
}

fn strip_tag_block(input: &str, tag: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let open = format!("<{}", tag);
    let close = format!("</{}>", tag);
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find(&open) {
        let start = pos + rel;
        let after = start + open.len();
        let next_ch = lower[after..].chars().next();
        if !matches!(next_ch, Some('>') | Some(' ') | Some('\t') | Some('\n')) {
            out.push_str(&input[pos..after]);
            pos = after;
            continue;
        }
        out.push_str(&input[pos..start]);
        if let Some(end_rel) = lower[after..].find(&close) {
            pos = after + end_rel + close.len();
        } else {
            return out;
        }
    }
    out.push_str(&input[pos..]);
    out
}

/// Extract text from a PDF: uses `pdftotext` when installed, else pure-Rust stream parser (`FlateDecode` + `Tj`/`TJ`).
fn read_pdf_text(path: &Path) -> Result<String, ProcessingError> {
    if let Ok(out) = Command::new("pdftotext").arg(path).arg("-").output() {
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
        }
    }

    let bytes = fs::read(path).map_err(|e| ProcessingError::ReadFile {
        path: path.to_path_buf(),
        source: e,
    })?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(ProcessingError::Decode("Not a valid PDF file".to_string()));
    }

    let mut extracted = Vec::new();
    let mut pos = 0;
    while let Some(rel) = find_bytes(&bytes[pos..], b"stream") {
        let s_pos = pos + rel;
        let mut data_start = s_pos + 6;
        if bytes.get(data_start) == Some(&b'\r') {
            data_start += 1;
        }
        if bytes.get(data_start) == Some(&b'\n') {
            data_start += 1;
        }
        let Some(end_rel) = find_bytes(&bytes[data_start..], b"endstream") else {
            break;
        };
        let stream_data = &bytes[data_start..data_start + end_rel];
        let header_start = s_pos.saturating_sub(512);
        let header = &bytes[header_start..s_pos];
        // Skip binary image XObjects (JPEG/JP2/etc.) so raw image bytes are never parsed as text
        if find_bytes(header, b"/Subtype /Image").is_some()
            || find_bytes(header, b"/Subtype/Image").is_some()
            || find_bytes(header, b"/DCTDecode").is_some()
            || find_bytes(header, b"/JPXDecode").is_some()
        {
            pos = data_start + end_rel + 9;
            continue;
        }
        let is_flate = find_bytes(header, b"FlateDecode").is_some();

        let decoded: Vec<u8> = if is_flate {
            let mut z = ZlibDecoder::new(stream_data);
            let mut out = Vec::new();
            if z.read_to_end(&mut out).is_ok() {
                out
            } else {
                Vec::new()
            }
        } else {
            stream_data.to_vec()
        };

        let chunk = extract_pdf_text_operators(&decoded);
        if !chunk.is_empty() {
            extracted.push(chunk);
        }

        pos = data_start + end_rel + 9;
    }

    Ok(extracted.join("\n\n"))
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn extract_pdf_text_operators(stream: &[u8]) -> String {
    let text = String::from_utf8_lossy(stream);
    let mut out = String::new();
    let mut search_pos = 0;

    // Only parse text operators inside PDF `BT ... ET` text objects
    while let Some(bt_rel) = text[search_pos..].find("BT") {
        let bt_pos = search_pos + bt_rel;
        let before_ok = bt_pos == 0 || text.as_bytes()[bt_pos - 1].is_ascii_whitespace();
        let after_bt = bt_pos + 2;
        let after_ok = after_bt >= text.len() || text.as_bytes()[after_bt].is_ascii_whitespace();
        if !before_ok || !after_ok {
            search_pos = after_bt;
            continue;
        }
        let Some(et_rel) = text[after_bt..].find("ET") else {
            break;
        };
        let block = &text[after_bt..after_bt + et_rel];
        parse_bt_block(block, &mut out);
        search_pos = after_bt + et_rel + 2;
    }

    out.trim().to_string()
}

fn parse_bt_block(block: &str, out: &mut String) {
    let bytes = block.as_bytes();
    let mut i = 0;
    let mut in_array = false;
    let mut array_buf = String::new();

    while i < bytes.len() {
        match bytes[i] {
            b'[' => {
                in_array = true;
                array_buf.clear();
                i += 1;
            }
            b']' if in_array => {
                in_array = false;
                i += 1;
                let rest = block[i..].trim_start();
                if rest.starts_with("TJ") && !array_buf.is_empty() {
                    out.push_str(&array_buf);
                    out.push('\n');
                }
                array_buf.clear();
            }
            b'(' => {
                i += 1;
                let mut depth = 1usize;
                let mut lit = String::new();
                while i < bytes.len() && depth > 0 {
                    match bytes[i] {
                        b'\\' if i + 1 < bytes.len() => {
                            i += 1;
                            match bytes[i] {
                                b'n' => lit.push('\n'),
                                b'r' => lit.push('\r'),
                                b't' => lit.push('\t'),
                                other => lit.push(other as char),
                            }
                            i += 1;
                        }
                        b'(' => {
                            depth += 1;
                            lit.push('(');
                            i += 1;
                        }
                        b')' => {
                            depth -= 1;
                            if depth > 0 {
                                lit.push(')');
                            }
                            i += 1;
                        }
                        other => {
                            if other >= 0x20 || other == b'\n' || other == b'\t' {
                                lit.push(other as char);
                            }
                            i += 1;
                        }
                    }
                }
                if in_array {
                    array_buf.push_str(&lit);
                } else {
                    let rest = block[i..].trim_start();
                    if rest.starts_with("Tj") || rest.starts_with('\'') || rest.starts_with('"') {
                        out.push_str(&lit);
                        out.push('\n');
                    }
                }
            }
            _ => i += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn html_to_markdown_strips_scripts_and_keeps_structure() {
        let html = r#"
            <html><head><title>Skip</title><style>body{color:red}</style></head>
            <body>
              <h1>Hello &amp; Welcome</h1>
              <script>alert("no")</script>
              <p>Visit <a href="https://example.com">Example</a>.</p>
              <ul><li>First</li><li>Second</li></ul>
            </body></html>
        "#;
        let md = html_to_markdown(html);
        assert!(md.contains("# Hello & Welcome"));
        assert!(md.contains("[Example](https://example.com)"));
        assert!(md.contains("- First"));
        assert!(!md.contains("alert"));
        assert!(!md.contains("color:red"));
    }

    #[test]
    fn docx_xlsx_pptx_readers_work() {
        let dir = std::env::temp_dir().join(format!("vladini_doc_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // Synthetic .docx
        let docx = dir.join("test.docx");
        {
            let mut z = zip::ZipWriter::new(File::create(&docx).unwrap());
            z.start_file("word/document.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<w:document><w:body>
                <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Report Title</w:t></w:r></w:p>
                <w:p><w:r><w:t>Body text here.</w:t></w:r></w:p>
            </w:body></w:document>"#).unwrap();
            z.finish().unwrap();
        }
        let md = read_document(&docx, "md").unwrap();
        assert!(md.contains("# Report Title"));
        assert!(md.contains("Body text here."));

        // Synthetic .xlsx
        let xlsx = dir.join("test.xlsx");
        {
            let mut z = zip::ZipWriter::new(File::create(&xlsx).unwrap());
            z.start_file("xl/workbook.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<workbook><sheets><sheet name="Sales" sheetId="1"/></sheets></workbook>"#).unwrap();
            z.start_file("xl/sharedStrings.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<sst><si><t>Item</t></si><si><t>Price</t></si><si><t>Apple</t></si></sst>"#).unwrap();
            z.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<worksheet><sheetData>
                <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>
                <row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2"><v>42</v></c></row>
            </sheetData></worksheet>"#).unwrap();
            z.finish().unwrap();
        }
        let table = read_document(&xlsx, "md").unwrap();
        assert!(table.contains("## Sales"));
        assert!(table.contains("| Apple | 42 |"));
        let csv = read_document(&xlsx, "csv").unwrap();
        assert!(csv.contains("Item,Price\nApple,42"));

        // Synthetic .pptx
        let pptx = dir.join("test.pptx");
        {
            let mut z = zip::ZipWriter::new(File::create(&pptx).unwrap());
            z.start_file("ppt/slides/slide1.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<p:sld><a:p><a:r><a:t>Slide One Heading</a:t></a:r></a:p></p:sld>"#).unwrap();
            z.finish().unwrap();
        }
        let slides = read_document(&pptx, "md").unwrap();
        assert!(slides.contains("## Slide 1"));
        assert!(slides.contains("Slide One Heading"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn docx_tables_self_closing_p_xlsx_sparse_pptx_numeric_and_pdf_streams() {
        use flate2::Compression;
        use flate2::write::ZlibEncoder;

        let dir = std::env::temp_dir().join(format!("vladini_doc_edge_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // .docx with self-closing <w:p/>, bullet list, table, and entities
        let docx = dir.join("rich.docx");
        {
            let mut z = zip::ZipWriter::new(File::create(&docx).unwrap());
            z.start_file("word/document.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<w:document><w:body>
                <w:p/>
                <w:p><w:pPr><w:numPr/></w:pPr><w:r><w:t>Bullet &amp; Item</w:t></w:r></w:p>
                <w:tbl>
                  <w:tr><w:tc><w:p><w:r><w:t>ColA</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>ColB</w:t></w:r></w:p></w:tc></w:tr>
                  <w:tr><w:tc><w:p><w:r><w:t>V1</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>V2</w:t></w:r></w:p></w:tc></w:tr>
                </w:tbl>
            </w:body></w:document>"#).unwrap();
            z.finish().unwrap();
        }
        let md = read_document(&docx, "md").unwrap();
        assert!(md.contains("- Bullet & Item"), "got: {}", md);
        assert!(md.contains("| ColA | ColB |"), "got: {}", md);
        assert!(md.contains("| V1 | V2 |"), "got: {}", md);

        // .xlsx with sparse columns (A1, C1), inlineStr, boolean, and CSV comma quoting
        let xlsx = dir.join("sparse.xlsx");
        {
            let mut z = zip::ZipWriter::new(File::create(&xlsx).unwrap());
            z.start_file("xl/workbook.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<workbook><sheets><sheet name="Data" sheetId="1"/></sheets></workbook>"#).unwrap();
            z.start_file("xl/worksheets/sheet1.xml", SimpleFileOptions::default()).unwrap();
            z.write_all(br#"<worksheet><sheetData>
                <row r="1">
                  <c r="A1" t="inlineStr"><is><t>Hello, World</t></is></c>
                  <c r="C1" t="b"><v>1</v></c>
                </row>
            </sheetData></worksheet>"#).unwrap();
            z.finish().unwrap();
        }
        let csv = read_document(&xlsx, "csv").unwrap();
        assert_eq!(csv, "\"Hello, World\",,TRUE");

        // .pptx numeric slide sort (slide2 must come before slide10)
        let pptx = dir.join("order.pptx");
        {
            let mut z = zip::ZipWriter::new(File::create(&pptx).unwrap());
            for (n, txt) in [(10, "Tenth"), (2, "Second"), (1, "First")] {
                z.start_file(format!("ppt/slides/slide{}.xml", n), SimpleFileOptions::default()).unwrap();
                z.write_all(format!("<p:sld><a:p><a:r><a:t>{}</a:t></a:r></a:p></p:sld>", txt).as_bytes()).unwrap();
            }
            z.finish().unwrap();
        }
        let slides = read_document(&pptx, "md").unwrap();
        let i1 = slides.find("First").unwrap();
        let i2 = slides.find("Second").unwrap();
        let i10 = slides.find("Tenth").unwrap();
        assert!(i1 < i2 && i2 < i10);

        // .pdf with FlateDecode BT..ET (Tj + TJ) AND a /DCTDecode image stream that must be skipped
        let pdf = dir.join("sample.pdf");
        {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(b"BT /F1 12 Tf (Hello PDF) Tj [(Foo ) -20 (Bar)] TJ ET").unwrap();
            let compressed = enc.finish().unwrap();

            let mut bytes = Vec::new();
            bytes.extend_from_slice(b"%PDF-1.4\n1 0 obj\n<< /Filter /FlateDecode /Length ");
            bytes.extend_from_slice(compressed.len().to_string().as_bytes());
            bytes.extend_from_slice(b" >>\nstream\n");
            bytes.extend_from_slice(&compressed);
            bytes.extend_from_slice(b"\nendstream\nendobj\n");
            // Embedded image stream containing deceptive BT (GARBAGE) Tj ET bytes
            bytes.extend_from_slice(b"2 0 obj\n<< /Subtype /Image /Filter /DCTDecode /Length 22 >>\nstream\nBT (IMAGE_GARBAGE) Tj ET\nendstream\nendobj\n%%EOF\n");
            fs::write(&pdf, bytes).unwrap();
        }
        let pdf_txt = read_document(&pdf, "md").unwrap();
        assert!(pdf_txt.contains("Hello PDF"), "got: {}", pdf_txt);
        assert!(pdf_txt.contains("Foo Bar"), "got: {}", pdf_txt);
        assert!(!pdf_txt.contains("IMAGE_GARBAGE"), "image stream leaked into text: {}", pdf_txt);

        // Unsupported extension
        assert!(read_document(&dir.join("x.xyz"), "md").is_err());

        let _ = fs::remove_dir_all(&dir);
    }
}
