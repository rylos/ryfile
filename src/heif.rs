//! HEIC/HEIF photos (and AVIF, when the system libheif has a decoder for it): decoded with
//! the system libheif through `libheif-rs`, behind the cargo feature `heif` (on by default).
//! Built without it, these photos are files like any other: no thumbnail, no picture.

use image::DynamicImage;
use std::path::Path;

/// Bigger photos are not worth the wait or the memory (rynas's limit).
pub const LIMIT: u64 = 40 * 1024 * 1024;

/// A HEIF container by its name: .heic, .heif, .hif, .avif.
pub fn is_heif(name: &str) -> bool {
    matches!(crate::fsx::ext(name).as_str(), "heic" | "heif" | "hif" | "avif")
}

/// Whether this build decodes them.
pub const AVAILABLE: bool = cfg!(feature = "heif");

/// The photo of a HEIF file, turned as it says, at most `max` pixels on its long side.
pub fn open(path: &Path, max: u32) -> Option<DynamicImage> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > LIMIT {
        return None;
    }
    decode(&std::fs::read(path).ok()?, max)
}

/// `open` for the bytes of a file (a picture fetched from a server).
#[cfg(feature = "heif")]
pub fn decode(bytes: &[u8], max: u32) -> Option<DynamicImage> {
    use libheif_rs::{ColorSpace, HeifContext, ItemId, LibHeif, RgbChroma};
    let lib = LibHeif::new();
    let ctx = HeifContext::read_from_bytes(bytes).ok()?;
    let primary = ctx.primary_image_handle().ok()?;
    // a thumbnail kept in the file, when it is big enough: a 12 MP photo is not decoded
    // for a tile of 256 pixels
    let mut handle = primary;
    if max <= 512 && handle.number_of_thumbnails() > 0 {
        let mut ids: Vec<ItemId> = vec![0; handle.number_of_thumbnails()];
        let n = handle.thumbnail_ids(&mut ids);
        if let Some(t) = ids[..n].iter().filter_map(|id| handle.thumbnail(*id).ok()).find(|t| t.width().max(t.height()) >= max) {
            handle = t;
        }
    }
    let img = lib.decode(&handle, ColorSpace::Rgb(RgbChroma::Rgba), None).ok()?;
    let planes = img.planes();
    let plane = planes.interleaved?;
    let (w, h) = (plane.width, plane.height);
    let row = w as usize * 4;
    let mut out = Vec::with_capacity(row * h as usize);
    for y in 0..h as usize {
        out.extend_from_slice(plane.data.get(y * plane.stride..y * plane.stride + row)?);
    }
    let img = DynamicImage::ImageRgba8(image::RgbaImage::from_raw(w, h, out)?);
    Some(if w.max(h) > max { img.resize(max, max, image::imageops::FilterType::Triangle) } else { img })
}

#[cfg(not(feature = "heif"))]
pub fn decode(_bytes: &[u8], _max: u32) -> Option<DynamicImage> {
    None
}

/// The size of the photo, without decoding it.
#[cfg(feature = "heif")]
pub fn dimensions(path: &Path) -> Option<(u32, u32)> {
    let bytes = std::fs::read(path).ok()?;
    let ctx = libheif_rs::HeifContext::read_from_bytes(&bytes).ok()?;
    let h = ctx.primary_image_handle().ok()?;
    Some((h.width(), h.height()))
}

#[cfg(not(feature = "heif"))]
pub fn dimensions(_path: &Path) -> Option<(u32, u32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(is_heif("IMG_0001.HEIC"));
        assert!(is_heif("a.heif"));
        assert!(!is_heif("a.jpg"));
    }

    /// A HEIC made by the system's heif-enc, when it is there, decoded back.
    #[cfg(feature = "heif")]
    #[test]
    fn decodes_a_photo() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("a.png");
        let heic = dir.path().join("a.heic");
        image::RgbaImage::from_pixel(64, 48, image::Rgba([200, 30, 30, 255])).save(&png).unwrap();
        let made = std::process::Command::new("heif-enc").arg("-o").arg(&heic).arg(&png).output();
        if !made.is_ok_and(|o| o.status.success()) {
            eprintln!("heif-enc missing or without an encoder: skipped");
            return;
        }
        assert_eq!(dimensions(&heic), Some((64, 48)));
        let img = open(&heic, 4096).expect("decoded");
        assert_eq!((img.width(), img.height()), (64, 48));
        let small = open(&heic, 32).unwrap();
        assert_eq!(small.width().max(small.height()), 32);
    }
}
