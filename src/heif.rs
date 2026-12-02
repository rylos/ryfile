//! HEIC/HEIF photos (and AVIF, when the system libheif has a decoder for it), decoded by
//! the system libheif, loaded only when the first such photo is shown (dlopen): ryfile
//! itself links to nothing of it, starts as fast without it, and without libheif these
//! photos are files like any other (no thumbnail, no picture).

use image::DynamicImage;
use std::ffi::{c_char, c_int, c_void};
use std::path::Path;
use std::sync::OnceLock;

/// Bigger photos are not worth the wait or the memory (rynas's limit).
pub const LIMIT: u64 = 40 * 1024 * 1024;

/// A HEIF container by its name: .heic, .heif, .hif, .avif.
pub fn is_heif(name: &str) -> bool {
    matches!(crate::fsx::ext(name).as_str(), "heic" | "heif" | "hif" | "avif")
}

#[repr(C)]
struct HeifError {
    code: c_int,
    subcode: c_int,
    message: *const c_char,
}

type Ctx = c_void;
type Handle = c_void;
type Image = c_void;

/// The few functions of libheif's C API ryfile uses.
struct Lib {
    init: unsafe extern "C" fn(*mut c_void) -> HeifError,
    context_alloc: unsafe extern "C" fn() -> *mut Ctx,
    context_free: unsafe extern "C" fn(*mut Ctx),
    read_from_memory: unsafe extern "C" fn(*mut Ctx, *const c_void, usize, *const c_void) -> HeifError,
    primary: unsafe extern "C" fn(*mut Ctx, *mut *mut Handle) -> HeifError,
    handle_width: unsafe extern "C" fn(*const Handle) -> c_int,
    handle_height: unsafe extern "C" fn(*const Handle) -> c_int,
    handle_release: unsafe extern "C" fn(*const Handle),
    thumbnails: unsafe extern "C" fn(*const Handle) -> c_int,
    thumbnail_ids: unsafe extern "C" fn(*const Handle, *mut u32, c_int) -> c_int,
    thumbnail: unsafe extern "C" fn(*const Handle, u32, *mut *mut Handle) -> HeifError,
    decode: unsafe extern "C" fn(*const Handle, *mut *mut Image, c_int, c_int, *const c_void) -> HeifError,
    image_width: unsafe extern "C" fn(*const Image, c_int) -> c_int,
    image_height: unsafe extern "C" fn(*const Image, c_int) -> c_int,
    plane: unsafe extern "C" fn(*const Image, c_int, *mut c_int) -> *const u8,
    image_release: unsafe extern "C" fn(*const Image),
}

const COLORSPACE_RGB: c_int = 1;
const CHROMA_RGBA: c_int = 11;
const CHANNEL_INTERLEAVED: c_int = 10;

#[allow(clippy::missing_transmute_annotations)] // each field names its own signature
fn lib() -> Option<&'static Lib> {
    static L: OnceLock<Option<Lib>> = OnceLock::new();
    L.get_or_init(|| {
        // SAFETY: dlopen/dlsym with valid C strings; each symbol is cast to the signature
        // libheif's headers give it (heif.h, stable C API since 1.13)
        unsafe {
            let h = libc::dlopen(c"libheif.so.1".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if h.is_null() {
                return None;
            }
            macro_rules! sym {
                ($name:literal) => {{
                    let p = libc::dlsym(h, concat!($name, "\0").as_ptr().cast());
                    if p.is_null() {
                        return None;
                    }
                    std::mem::transmute::<*mut c_void, _>(p)
                }};
            }
            let lib = Lib {
                init: sym!("heif_init"),
                context_alloc: sym!("heif_context_alloc"),
                context_free: sym!("heif_context_free"),
                read_from_memory: sym!("heif_context_read_from_memory_without_copy"),
                primary: sym!("heif_context_get_primary_image_handle"),
                handle_width: sym!("heif_image_handle_get_width"),
                handle_height: sym!("heif_image_handle_get_height"),
                handle_release: sym!("heif_image_handle_release"),
                thumbnails: sym!("heif_image_handle_get_number_of_thumbnails"),
                thumbnail_ids: sym!("heif_image_handle_get_list_of_thumbnail_IDs"),
                thumbnail: sym!("heif_image_handle_get_thumbnail"),
                decode: sym!("heif_decode_image"),
                image_width: sym!("heif_image_get_width"),
                image_height: sym!("heif_image_get_height"),
                plane: sym!("heif_image_get_plane_readonly"),
                image_release: sym!("heif_image_release"),
            };
            let _ = (lib.init)(std::ptr::null_mut());
            Some(lib)
        }
    })
    .as_ref()
}

/// Whether the system has libheif (checked, and loaded, on first use).
pub fn available() -> bool {
    lib().is_some()
}

/// The photo of a HEIF file, turned as it says, at most `max` pixels on its long side.
pub fn open(path: &Path, max: u32) -> Option<DynamicImage> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > LIMIT {
        return None;
    }
    decode(&std::fs::read(path).ok()?, max)
}

/// A context over `bytes`, freed when dropped.
struct Context<'a> {
    lib: &'static Lib,
    ctx: *mut Ctx,
    _bytes: &'a [u8],
}

impl<'a> Context<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        let lib = lib()?;
        // SAFETY: a fresh context reading memory that outlives it (the borrow of `bytes`)
        unsafe {
            let ctx = (lib.context_alloc)();
            if ctx.is_null() {
                return None;
            }
            let c = Context { lib, ctx, _bytes: bytes };
            let e = (lib.read_from_memory)(ctx, bytes.as_ptr().cast(), bytes.len(), std::ptr::null());
            (e.code == 0).then_some(c)
        }
    }

    fn primary(&self) -> Option<HandleRef> {
        let mut h = std::ptr::null_mut();
        // SAFETY: the context is valid; the handle is released by HandleRef
        let e = unsafe { (self.lib.primary)(self.ctx, &mut h) };
        (e.code == 0 && !h.is_null()).then_some(HandleRef { lib: self.lib, h })
    }
}

impl Drop for Context<'_> {
    fn drop(&mut self) {
        // SAFETY: allocated by heif_context_alloc, freed once
        unsafe { (self.lib.context_free)(self.ctx) }
    }
}

struct HandleRef {
    lib: &'static Lib,
    h: *mut Handle,
}

impl Drop for HandleRef {
    fn drop(&mut self) {
        // SAFETY: a handle libheif gave, released once
        unsafe { (self.lib.handle_release)(self.h) }
    }
}

/// `open` for the bytes of a file (a picture fetched from a server).
pub fn decode(bytes: &[u8], max: u32) -> Option<DynamicImage> {
    let ctx = Context::new(bytes)?;
    let lib = ctx.lib;
    let mut handle = ctx.primary()?;
    // SAFETY: calls on valid handles and images; every image and handle is released
    unsafe {
        // a thumbnail kept in the file, when it is big enough: a 12 MP photo is not decoded
        // for a tile of 256 pixels
        let n = (lib.thumbnails)(handle.h);
        if max <= 512 && n > 0 {
            let mut ids = vec![0u32; n as usize];
            let got = (lib.thumbnail_ids)(handle.h, ids.as_mut_ptr(), n).max(0) as usize;
            for id in &ids[..got.min(ids.len())] {
                let mut t = std::ptr::null_mut();
                if (lib.thumbnail)(handle.h, *id, &mut t).code == 0 && !t.is_null() {
                    let th = HandleRef { lib, h: t };
                    if ((lib.handle_width)(t).max((lib.handle_height)(t)) as u32) >= max {
                        handle = th;
                        break;
                    }
                }
            }
        }
        let mut img = std::ptr::null_mut();
        if (lib.decode)(handle.h, &mut img, COLORSPACE_RGB, CHROMA_RGBA, std::ptr::null()).code != 0 || img.is_null() {
            return None;
        }
        let w = (lib.image_width)(img, CHANNEL_INTERLEAVED);
        let h = (lib.image_height)(img, CHANNEL_INTERLEAVED);
        let mut stride: c_int = 0;
        let data = (lib.plane)(img, CHANNEL_INTERLEAVED, &mut stride);
        let out = if data.is_null() || w <= 0 || h <= 0 || stride < w * 4 {
            None
        } else {
            let row = w as usize * 4;
            let mut out = Vec::with_capacity(row * h as usize);
            for y in 0..h as usize {
                out.extend_from_slice(std::slice::from_raw_parts(data.add(y * stride as usize), row));
            }
            Some(out)
        };
        (lib.image_release)(img);
        let img = DynamicImage::ImageRgba8(image::RgbaImage::from_raw(w as u32, h as u32, out?)?);
        let (w, h) = (w as u32, h as u32);
        Some(if w.max(h) > max { img.resize(max, max, image::imageops::FilterType::Triangle) } else { img })
    }
}

/// The size of the photo, without decoding it.
pub fn dimensions(path: &Path) -> Option<(u32, u32)> {
    let bytes = std::fs::read(path).ok()?;
    let ctx = Context::new(&bytes)?;
    let h = ctx.primary()?;
    // SAFETY: a valid handle
    unsafe { Some(((ctx.lib.handle_width)(h.h) as u32, (ctx.lib.handle_height)(h.h) as u32)) }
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
