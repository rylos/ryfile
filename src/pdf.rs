//! PDF pages drawn by poppler's tools (pdfinfo, pdftoppm), when they are installed: the
//! quick look's pages and the thumbnails' first page.

use eframe::egui::ColorImage;
use std::path::Path;
use std::process::{Command, Stdio};

/// The most pages listed (a longer document shows its first ones).
const PAGES_MAX: usize = 2000;

pub fn available() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAS.get_or_init(|| crate::open::has("pdftoppm") && crate::open::has("pdfinfo"))
}

pub fn is_pdf(name: &str) -> bool {
    crate::fsx::ext(name).eq_ignore_ascii_case("pdf")
}

/// The pages' sizes in points (width, height), turned as they are shown.
pub fn pages(path: &Path) -> Option<Vec<(f32, f32)>> {
    let out = Command::new("pdfinfo").args(["-f", "1", "-l", &PAGES_MAX.to_string()]).arg(path).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let sizes = parse_pages(&String::from_utf8_lossy(&out.stdout));
    (!sizes.is_empty()).then_some(sizes)
}

/// pdfinfo's "Page    3 size:  586.2 x 823.079 pts" and "Page    3 rot:   90" lines;
/// without them (one page documents of old poppler) its "Page size:" line.
fn parse_pages(text: &str) -> Vec<(f32, f32)> {
    let mut sizes: Vec<(f32, f32)> = Vec::new();
    let mut single = None;
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("Page") else { continue };
        let rest = rest.trim_start();
        if let Some(s) = rest.strip_prefix("size:") {
            single = size_of(s);
            continue;
        }
        let mut it = rest.splitn(2, char::is_whitespace);
        let (Some(_n), Some(tail)) = (it.next(), it.next()) else { continue };
        let tail = tail.trim_start();
        if let Some(s) = tail.strip_prefix("size:") {
            if let Some(sz) = size_of(s) {
                sizes.push(sz);
            }
        } else if let Some(r) = tail.strip_prefix("rot:")
            && let Ok(deg) = r.trim().parse::<i32>()
            && deg.rem_euclid(180) == 90
            && let Some(last) = sizes.last_mut()
        {
            *last = (last.1, last.0);
        }
    }
    if sizes.is_empty()
        && let Some(s) = single
    {
        sizes.push(s);
    }
    sizes
}

fn size_of(s: &str) -> Option<(f32, f32)> {
    let mut it = s.split_whitespace();
    let w: f32 = it.next()?.parse().ok()?;
    let _x = it.next()?;
    let h: f32 = it.next()?.parse().ok()?;
    (w > 0.0 && h > 0.0).then_some((w, h))
}

/// Page `page` (from 1) drawn `width` pixels wide.
pub fn render(path: &Path, page: usize, width: u32) -> Option<ColorImage> {
    let p = page.to_string();
    let out = Command::new("pdftoppm")
        .args(["-png", "-f", &p, "-l", &p, "-scale-to-x", &width.to_string(), "-scale-to-y", "-1"])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() || out.stdout.is_empty() {
        return None;
    }
    let img = image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png).ok()?.to_rgba8();
    Some(ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw()))
}

/// The first page fitted in `px` × `px`, for a thumbnail.
pub fn first_page(path: &Path, px: u32) -> Option<image::RgbaImage> {
    let out = Command::new("pdftoppm")
        .args(["-png", "-f", "1", "-l", "1", "-scale-to", &px.to_string()])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(image::load_from_memory_with_format(&out.stdout, image::ImageFormat::Png).ok()?.to_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdfinfo_pages() {
        let t = "Pages:           3\nPage    1 size:  572.027 x 806.071 pts\nPage    1 rot:   0\nPage    2 size:  595 x 842 pts (A4)\nPage    2 rot:   90\nPage    3 size:  586.2 x 823.079 pts\n";
        assert_eq!(parse_pages(t), [(572.027, 806.071), (842.0, 595.0), (586.2, 823.079)]);
        assert_eq!(parse_pages("Pages: 1\nPage size:       595 x 842 pts (A4)\n"), [(595.0, 842.0)]);
        assert!(parse_pages("Pages: 0\n").is_empty());
    }
}
