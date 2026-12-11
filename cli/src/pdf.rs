use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use image::GenericImageView;

use crate::config::ProcessingConfig;
use crate::converter::{ConvertFormat, convert_image_file};
use crate::error::ProcessingError;
use crate::processor::decode_image;

struct PdfPage {
    jpeg_bytes: Vec<u8>,
    px_w: u32,
    px_h: u32,
}

/// Combine one or more image files into a single compact PDF 1.4 document using embedded JPEG XObjects.
pub fn images_to_pdf(
    image_paths: &[PathBuf],
    output_path: &Path,
    quality: u8,
    max_width: Option<u32>,
    max_height: Option<u32>,
) -> Result<usize, ProcessingError> {
    if image_paths.is_empty() {
        return Err(ProcessingError::Encode(
            "no input images provided for PDF generation".to_string(),
        ));
    }

    let cfg = ProcessingConfig {
        quality,
        resize_width: max_width,
        resize_height: max_height,
        no_upscale: true,
        ..Default::default()
    };

    let mut pages = Vec::with_capacity(image_paths.len());
    for path in image_paths {
        let jpeg_bytes = convert_image_file(path, ConvertFormat::Jpg, &cfg)?;
        let decoded = decode_image(&jpeg_bytes, Some(image::ImageFormat::Jpeg))?;
        let (px_w, px_h) = decoded.dimensions();
        pages.push(PdfPage {
            jpeg_bytes,
            px_w,
            px_h,
        });
    }

    let pdf_bytes = build_pdf_bytes(&pages);

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| ProcessingError::WriteFile {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }
    }
    fs::write(output_path, pdf_bytes).map_err(|e| ProcessingError::WriteFile {
        path: output_path.to_path_buf(),
        source: e,
    })?;

    Ok(pages.len())
}

fn page_points(px_w: u32, px_h: u32) -> (f64, f64) {
    // Cap longest side at 842pt (~A4 height) while keeping exact image aspect ratio
    let w = px_w as f64;
    let h = px_h as f64;
    let max_side = w.max(h);
    if max_side > 842.0 {
        let scale = 842.0 / max_side;
        (w * scale, h * scale)
    } else {
        (w, h)
    }
}

fn build_pdf_bytes(pages: &[PdfPage]) -> Vec<u8> {
    let mut buf: Vec<u8> = Vec::new();
    // Binary comment right after header per PDF 1.4 spec
    buf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    let total_objects = 2 + pages.len() * 3;
    let mut offsets: Vec<usize> = vec![0; total_objects + 1];

    // Object 1: Catalog
    offsets[1] = buf.len();
    buf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // Object 2: Pages tree
    offsets[2] = buf.len();
    let kids: String = (0..pages.len())
        .map(|i| format!("{} 0 R", 3 + i * 3))
        .collect::<Vec<_>>()
        .join(" ");
    let _ = write!(
        buf,
        "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
        kids,
        pages.len()
    );

    for (i, page) in pages.iter().enumerate() {
        let page_id = 3 + i * 3;
        let content_id = page_id + 1;
        let img_id = page_id + 2;
        let (pt_w, pt_h) = page_points(page.px_w, page.px_h);

        // Page object
        offsets[page_id] = buf.len();
        let _ = write!(
            buf,
            "{page_id} 0 obj\n\
             << /Type /Page /Parent 2 0 R /MediaBox [0 0 {pt_w:.2} {pt_h:.2}] \
             /Resources << /XObject << /Im0 {img_id} 0 R >> >> \
             /Contents {content_id} 0 R >>\n\
             endobj\n"
        );

        // Content stream drawing /Im0 across the full page
        let stream = format!("q\n{pt_w:.2} 0 0 {pt_h:.2} 0 0 cm\n/Im0 Do\nQ\n");
        offsets[content_id] = buf.len();
        let _ = write!(
            buf,
            "{content_id} 0 obj\n<< /Length {} >>\nstream\n{stream}endstream\nendobj\n",
            stream.len()
        );

        // JPEG Image XObject
        offsets[img_id] = buf.len();
        let _ = write!(
            buf,
            "{img_id} 0 obj\n\
             << /Type /XObject /Subtype /Image /Width {} /Height {} \
             /ColorSpace /DeviceRGB /BitsPerComponent 8 \
             /Filter /DCTDecode /Length {} >>\nstream\n",
            page.px_w,
            page.px_h,
            page.jpeg_bytes.len()
        );
        buf.extend_from_slice(&page.jpeg_bytes);
        buf.extend_from_slice(b"\nendstream\nendobj\n");
    }

    // Cross-reference table
    let xref_offset = buf.len();
    let _ = write!(buf, "xref\n0 {}\n", total_objects + 1);
    buf.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        let _ = write!(buf, "{:010} 00000 n \n", off);
    }

    let _ = write!(
        buf,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
        total_objects + 1,
        xref_offset
    );

    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_to_pdf_builds_valid_multipage_pdf() {
        let dir = std::env::temp_dir().join(format!("vladini_pdf_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p1 = dir.join("01.png");
        let p2 = dir.join("02.png");
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(120, 80, image::Rgb([200, 40, 40])))
            .save(&p1)
            .unwrap();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(80, 120, image::Rgb([40, 120, 200])))
            .save(&p2)
            .unwrap();

        let pdf_path = dir.join("out.pdf");
        let count = images_to_pdf(&[p1, p2], &pdf_path, 85, None, None).unwrap();
        assert_eq!(count, 2);

        let bytes = fs::read(&pdf_path).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4\n"));
        assert!(bytes.ends_with(b"%%EOF\n"));
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("/Count 2"));
        assert!(text.contains("/Filter /DCTDecode"));

        // Verify startxref and every single xref entry points accurately to `<id> 0 obj`
        let startxref_pos = text.rfind("startxref\n").unwrap() + "startxref\n".len();
        let xref_offset: usize = text[startxref_pos..].lines().next().unwrap().parse().unwrap();
        assert!(bytes[xref_offset..].starts_with(b"xref\n"));
        let xref_section = std::str::from_utf8(&bytes[xref_offset..]).unwrap();
        for (obj_id, line) in xref_section.lines().skip(3).take(8).enumerate() {
            let offset: usize = line[..10].parse().unwrap();
            let expected_header = format!("{} 0 obj\n", obj_id + 1);
            assert!(
                bytes[offset..].starts_with(expected_header.as_bytes()),
                "xref offset {} for obj {} did not match header",
                offset,
                obj_id + 1
            );
        }

        // Empty input list must error
        assert!(images_to_pdf(&[], &pdf_path, 85, None, None).is_err());

        // Large image page_points scales proportionally to <= 842pt
        let (pw, ph) = page_points(2000, 1000);
        assert!((pw - 842.0).abs() < 0.01 && (ph - 421.0).abs() < 0.01);

        let _ = fs::remove_dir_all(&dir);
    }
}
