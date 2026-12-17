//! Thumbnails for the grid: the freedesktop.org cache (~/.cache/thumbnails), shared
//! with every other file manager; missing ones are made here for images, and with
//! ffmpegthumbnailer for videos when it is installed. Worker threads, newest request first.

use crate::egui::{self, ColorImage, TextureHandle, TextureOptions};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

const SIZE: u32 = 256;
const WORKERS: usize = 3;
/// 256×256 RGBA textures: 600 of them are at most ~150 MB of video memory
const MAX_CACHED: usize = 600;

pub enum State {
    Loading,
    Ready(TextureHandle),
    Failed,
}

struct Queue {
    items: Mutex<VecDeque<(PathBuf, i64)>>,
    cv: Condvar,
}

pub struct Thumbs {
    map: HashMap<PathBuf, State>,
    order: VecDeque<PathBuf>,
    queue: Arc<Queue>,
    rx: Receiver<(PathBuf, Option<ColorImage>)>,
    started: bool,
    tx: Sender<(PathBuf, Option<ColorImage>)>,
    ctx: egui::Context,
}

fn md5_hex(s: &str) -> String {
    use md5::{Digest, Md5};
    let d = Md5::digest(s.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn cache_file(path: &Path) -> PathBuf {
    crate::config::cache_dir().join("thumbnails/large").join(format!("{}.png", md5_hex(&crate::fsx::file_uri(path))))
}

fn fail_file(path: &Path) -> PathBuf {
    crate::config::cache_dir().join("thumbnails/fail/ryfile").join(format!("{}.png", md5_hex(&crate::fsx::file_uri(path))))
}

pub fn can_thumb(name: &str) -> bool {
    crate::icons::is_image(name)
        || (crate::icons::is_video(name) && crate::open::has("ffmpegthumbnailer"))
        || (crate::pdf::is_pdf(name) && crate::pdf::available())
}

impl Thumbs {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, rx) = channel();
        Thumbs {
            map: HashMap::new(),
            order: VecDeque::new(),
            queue: Arc::new(Queue { items: Mutex::new(VecDeque::new()), cv: Condvar::new() }),
            rx,
            started: false,
            tx,
            ctx,
        }
    }

    fn start(&mut self) {
        self.started = true;
        for i in 0..WORKERS {
            let q = self.queue.clone();
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            std::thread::Builder::new()
                .name(format!("ryfile-thumb-{i}"))
                .spawn(move || {
                    loop {
                        let (path, mtime) = {
                            let mut g = q.items.lock().unwrap();
                            loop {
                                if let Some(x) = g.pop_back() {
                                    break x;
                                }
                                g = q.cv.wait(g).unwrap();
                            }
                        };
                        let img = make(&path, mtime);
                        if tx.send((path, img)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                })
                .expect("thumbnail thread");
        }
    }

    /// The thumbnail of a file; asks for it when it is not there yet.
    pub fn get(&mut self, path: &Path, mtime: i64) -> Option<&TextureHandle> {
        // inside an archive there are no thumbnails (rynas's)
        if crate::arcfs::inside(path) {
            return None;
        }
        if !self.map.contains_key(path) {
            if !self.started {
                self.start();
            }
            self.map.insert(path.to_path_buf(), State::Loading);
            self.order.push_back(path.to_path_buf());
            let mut q = self.queue.items.lock().unwrap();
            q.push_back((path.to_path_buf(), mtime));
            // only what is on screen matters: drop the oldest requests
            while q.len() > 400 {
                if let Some((p, _)) = q.pop_front() {
                    self.map.remove(&p);
                }
            }
            drop(q);
            self.queue.cv.notify_one();
            if self.order.len() > MAX_CACHED
                && let Some(old) = self.order.pop_front()
            {
                self.map.remove(&old);
            }
        }
        match self.map.get(path) {
            Some(State::Ready(t)) => Some(t),
            _ => None,
        }
    }

    /// Takes in what the workers made.
    pub fn poll(&mut self) {
        while let Ok((path, img)) = self.rx.try_recv() {
            let state = match img {
                Some(img) => State::Ready(self.ctx.load_texture(path.to_string_lossy(), img, TextureOptions::LINEAR)),
                None => State::Failed,
            };
            if self.map.contains_key(&path) {
                self.map.insert(path, state);
            }
        }
    }

    pub fn forget(&mut self, path: &Path) {
        self.map.remove(path);
    }
}

/// The Thumb::MTime key of a cached thumbnail.
fn thumb_mtime(p: &Path) -> Option<i64> {
    let f = std::fs::File::open(p).ok()?;
    let dec = png::Decoder::new(std::io::BufReader::new(f));
    let reader = dec.read_info().ok()?;
    let info = reader.info();
    info.uncompressed_latin1_text.iter().find(|t| t.keyword == "Thumb::MTime").and_then(|t| t.text.trim().parse().ok())
}

fn load_png(p: &Path) -> Option<ColorImage> {
    let img = image::open(p).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

/// A picture on a server: read whole (32 MB at most), its thumbnail kept in ryfile's own
/// cache (the shared one is for file:// addresses).
fn remote_thumb(path: &Path, mtime: i64) -> Option<ColorImage> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if !crate::icons::is_image(&name) {
        return None;
    }
    let key = xxhash_rust::xxh3::xxh3_64(crate::vfs::display(path).as_bytes());
    let cached = crate::config::cache_dir().join(format!("ryfile/thumbs/{key:016x}-{mtime}.png"));
    if let Some(img) = load_png(&cached) {
        return Some(img);
    }
    let bytes = crate::vfs::read_head(path, 32 << 20).ok()?;
    let img = if crate::heif::is_heif(&name) {
        crate::heif::decode(&bytes, SIZE)?
    } else {
        image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.decode().ok()?
    };
    let t = img.thumbnail(SIZE, SIZE).to_rgba8();
    if let Some(d) = cached.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = t.save_with_format(&cached, image::ImageFormat::Png);
    let size = [t.width() as usize, t.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, t.as_raw()))
}

fn make(path: &Path, mtime: i64) -> Option<ColorImage> {
    if crate::vfs::is_remote(path) {
        return remote_thumb(path, mtime);
    }
    let cached = cache_file(path);
    // valid when its Thumb::MTime is the file's (a file replaced by an older one too)
    if thumb_mtime(&cached).is_some_and(|t| t == mtime)
        && let Some(img) = load_png(&cached)
    {
        return Some(img);
    }
    if std::fs::metadata(fail_file(path)).map(|m| m.mtime() >= mtime).unwrap_or(false) {
        return None;
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let made = if crate::icons::is_image(&name) {
        image_thumb(path, mtime, &cached)
    } else if crate::icons::is_video(&name) {
        video_thumb(path, &cached)
    } else if crate::pdf::is_pdf(&name) {
        crate::pdf::first_page(path, SIZE).and_then(|t| store(path, mtime, &cached, t))
    } else {
        None
    };
    if made.is_none() {
        let f = fail_file(path);
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(f, b"");
    }
    made
}

/// A picture file decoded and turned upright: HEIC/HEIF through libheif (at most `max`
/// pixels on its long side, from the thumbnail it keeps when that is enough), the other
/// formats with the image crate.
pub fn decode_file(path: &Path, max: u32) -> Option<image::DynamicImage> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if crate::heif::is_heif(&name) {
        return crate::heif::open(path, max);
    }
    let img = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?;
    Some(orient(img, path))
}

fn image_thumb(path: &Path, mtime: i64, cached: &Path) -> Option<ColorImage> {
    let img = decode_file(path, SIZE)?;
    store(path, mtime, cached, img.thumbnail(SIZE, SIZE).to_rgba8())
}

/// A thumbnail written to the shared cache with the keys the spec asks for, and returned.
fn store(path: &Path, mtime: i64, cached: &Path, t: image::RgbaImage) -> Option<ColorImage> {
    // the shared cache, with the keys the spec asks for
    if let Some(d) = cached.parent() {
        let _ = std::fs::create_dir_all(d);
        let _ = std::fs::set_permissions(d, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    }
    let tmp = cached.with_extension(format!("ryfile-{}.tmp", std::process::id()));
    let file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp);
    if let Ok(file) = file {
        let w = std::io::BufWriter::new(file);
        let mut enc = png::Encoder::new(w, t.width(), t.height());
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let _ = enc.add_text_chunk("Thumb::URI".into(), crate::fsx::file_uri(path));
        let _ = enc.add_text_chunk("Thumb::MTime".into(), mtime.to_string());
        let _ = enc.add_text_chunk("Software".into(), "ryfile".into());
        let ok = enc.write_header().and_then(|mut wr| wr.write_image_data(t.as_raw()).and_then(|_| wr.finish())).is_ok();
        if ok {
            let _ = std::fs::rename(&tmp, cached);
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    let size = [t.width() as usize, t.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, t.as_raw()))
}

/// A photo turned the way its EXIF Orientation says.
pub fn orient(img: image::DynamicImage, path: &Path) -> image::DynamicImage {
    let o = orientation(path).unwrap_or(1);
    match o {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

fn orientation(path: &Path) -> Option<u32> {
    use nom_exif::{ExifTag, MediaKind, MediaParser, MediaSource};
    let ext = crate::fsx::ext(&path.to_string_lossy());
    if !matches!(ext.as_str(), "jpg" | "jpeg" | "jfif" | "tif" | "tiff" | "webp" | "png") {
        return None;
    }
    let ms = std::fs::File::open(path).map_err(nom_exif::Error::from).and_then(MediaSource::seekable).ok()?;
    if !matches!(ms.kind(), MediaKind::Image) {
        return None;
    }
    let mut parser = MediaParser::new();
    let iter = parser.parse_exif(ms).ok()?;
    let e = nom_exif::Exif::from(iter);
    let v = e.get(ExifTag::Orientation)?;
    v.as_u16().map(u32::from).or_else(|| v.as_u32())
}

/// A bigger picture of a local photo or video than the thumbnail (the info panel made wide),
/// `px` on its longer side; not cached. A video's frame comes from ffmpegthumbnailer.
pub fn large(path: &Path, px: u32) -> Option<ColorImage> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    if crate::icons::is_image(&name) {
        let img = orient(decode_file(path, px)?, path);
        let t = img.thumbnail(px, px).to_rgba8();
        return Some(ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw()));
    }
    if crate::pdf::is_pdf(&name) && crate::pdf::available() {
        let t = crate::pdf::first_page(path, px)?;
        return Some(ColorImage::from_rgba_unmultiplied([t.width() as usize, t.height() as usize], t.as_raw()));
    }
    if !crate::icons::is_video(&name) || !crate::open::has("ffmpegthumbnailer") {
        return None;
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let out = dir.join(format!("ryfile-frame-{}-{}.png", std::process::id(), md5_hex(&path.to_string_lossy())));
    let ok = std::process::Command::new("ffmpegthumbnailer")
        .arg("-i")
        .arg(path)
        .arg("-o")
        .arg(&out)
        .args(["-s", &px.to_string(), "-c", "png"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    let img = if ok { load_png(&out) } else { None };
    let _ = std::fs::remove_file(&out);
    img
}

fn video_thumb(path: &Path, cached: &Path) -> Option<ColorImage> {
    if let Some(d) = cached.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let status = std::process::Command::new("ffmpegthumbnailer")
        .arg("-i")
        .arg(path)
        .arg("-o")
        .arg(cached)
        .args(["-s", &SIZE.to_string(), "-c", "png", "-f"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    let _ = std::io::stdout().flush();
    load_png(cached)
}
