//! Quick preview (Space): photos with zoom and pan, text and code with syntax colours,
//! the facts of anything else. Loaded on a thread; ←/→ move to the next item.

use crate::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use crate::i18n::{tr, trf};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, channel};

const TEXT_MAX: usize = 1024 * 1024;
const LINES_MAX: usize = 20_000;
const HIGHLIGHT_MAX: usize = 4_000;

pub type Line = Vec<(Color32, String)>;

pub enum Content {
    Loading,
    Image { tex: TextureHandle, w: u32, h: u32 },
    Text { lines: Vec<Line>, truncated: bool },
    Nothing(String),
}

enum Loaded {
    Image(ColorImage, u32, u32),
    Text(Vec<Line>, bool),
    Nothing(String),
}

pub struct Preview {
    pub path: PathBuf,
    pub content: Content,
    rx: Option<Receiver<Loaded>>,
    pub zoom: f32,
    pub pan: egui::Vec2,
    pub fit: bool,
}

pub fn syntax_set() -> &'static syntect::parsing::SyntaxSet {
    &syntax().0
}

pub fn theme_set() -> &'static syntect::highlighting::ThemeSet {
    &syntax().1
}

fn syntax() -> &'static (syntect::parsing::SyntaxSet, syntect::highlighting::ThemeSet) {
    static S: OnceLock<(syntect::parsing::SyntaxSet, syntect::highlighting::ThemeSet)> = OnceLock::new();
    S.get_or_init(|| (syntect::parsing::SyntaxSet::load_defaults_newlines(), syntect::highlighting::ThemeSet::load_defaults()))
}

impl Preview {
    pub fn open(path: PathBuf, dark: bool, ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let p = path.clone();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(load(&p, dark));
            c.request_repaint();
        });
        Preview { path, content: Content::Loading, rx: Some(rx), zoom: 1.0, pan: egui::Vec2::ZERO, fit: true }
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        if let Ok(l) = rx.try_recv() {
            self.content = match l {
                Loaded::Image(img, w, h) => Content::Image { tex: ctx.load_texture("preview", img, TextureOptions::LINEAR), w, h },
                Loaded::Text(lines, truncated) => Content::Text { lines, truncated },
                Loaded::Nothing(s) => Content::Nothing(s),
            };
            self.rx = None;
        }
    }
}

/// A server's file: what a preview needs of it, fetched (a picture in full, the head of a
/// text), then shown like a local one.
fn load_remote(path: &Path, dark: bool) -> Loaded {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let e = match crate::vfs::stat(path) {
        Ok(e) => e,
        Err(err) => return Loaded::Nothing(crate::vfs::describe(&err)),
    };
    if e.is_dir_like() {
        let l = crate::vfs::list(path);
        return match l.error {
            Some(err) => Loaded::Nothing(err),
            None => Loaded::Nothing(trf("Folder with {} items", &[&l.entries.len()])),
        };
    }
    if crate::icons::is_image(&name) {
        if e.size > 256 << 20 {
            return Loaded::Nothing(format!("{} · {}", crate::fsx::human(e.size), crate::open::mime_of(path, false)));
        }
        return match crate::vfs::fetch(path, 256 << 20) {
            Ok(local) => load(&local, dark),
            Err(err) => Loaded::Nothing(crate::vfs::describe(&err)),
        };
    }
    let buf = match crate::vfs::read_head(path, TEXT_MAX) {
        Ok(b) => b,
        Err(err) => return Loaded::Nothing(crate::vfs::describe(&err)),
    };
    let sample = &buf[..buf.len().min(8192)];
    let looks_text = !sample.contains(&0) && (std::str::from_utf8(sample).is_ok() || std::str::from_utf8(&sample[..sample.len().saturating_sub(4)]).is_ok());
    if !buf.is_empty() && looks_text {
        let text = String::from_utf8_lossy(&buf).into_owned();
        return Loaded::Text(highlight(&text, &name, dark), e.size as usize > TEXT_MAX);
    }
    Loaded::Nothing(format!("{} · {}", crate::fsx::human(e.size), crate::open::mime_of(path, false)))
}

fn load(path: &Path, dark: bool) -> Loaded {
    if crate::vfs::is_remote(path) {
        return load_remote(path, dark);
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return Loaded::Nothing(crate::fsx::describe(&e)),
    };
    if meta.is_dir() {
        let n = std::fs::read_dir(path).map(|r| r.count()).unwrap_or(0);
        return Loaded::Nothing(trf("Folder with {} items", &[&n]));
    }
    if crate::icons::is_image(&name) {
        let img = image::ImageReader::open(path).ok().and_then(|r| r.with_guessed_format().ok()).and_then(|r| r.decode().ok());
        if let Some(img) = img {
            let img = crate::thumbs::orient(img, path);
            let (w, h) = (img.width(), img.height());
            // a texture no bigger than what a screen shows sharply when zoomed
            let img = if w.max(h) > 4096 { img.resize(4096, 4096, image::imageops::FilterType::Triangle) } else { img };
            let rgba = img.to_rgba8();
            let size = [rgba.width() as usize, rgba.height() as usize];
            return Loaded::Image(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()), w, h);
        }
        return Loaded::Nothing(tr("This image cannot be decoded").into());
    }
    // text: anything that reads as UTF-8 in its first megabyte
    let mut buf = Vec::new();
    if let Ok(f) = std::fs::File::open(path) {
        use std::io::Read;
        let _ = f.take(TEXT_MAX as u64).read_to_end(&mut buf);
    }
    let sample = &buf[..buf.len().min(8192)];
    let looks_text = !sample.contains(&0) && (std::str::from_utf8(sample).is_ok() || std::str::from_utf8(&sample[..sample.len().saturating_sub(4)]).is_ok());
    if !buf.is_empty() && looks_text {
        let text = String::from_utf8_lossy(&buf).into_owned();
        let truncated = meta.len() as usize > TEXT_MAX;
        return Loaded::Text(highlight(&text, &name, dark), truncated);
    }
    let facts = crate::media::describe(path);
    if facts.is_empty() {
        Loaded::Nothing(format!("{} · {}", crate::fsx::human(meta.len()), crate::open::mime_of(path, false)))
    } else {
        Loaded::Nothing(facts.into_iter().map(|(k, v)| format!("{}: {v}", tr(&k))).collect::<Vec<_>>().join("\n"))
    }
}

pub fn highlight(text: &str, name: &str, dark: bool) -> Vec<Line> {
    use syntect::easy::HighlightLines;
    let (ss, ts) = syntax();
    let ext = crate::fsx::ext(name);
    let syn = ss
        .find_syntax_by_extension(&ext)
        .or_else(|| ss.find_syntax_by_extension(name))
        .or_else(|| text.lines().next().and_then(|l| ss.find_syntax_by_first_line(l)))
        .unwrap_or_else(|| ss.find_syntax_plain_text());
    let theme = &ts.themes[if dark { "base16-ocean.dark" } else { "InspiredGitHub" }];
    let mut h = HighlightLines::new(syn, theme);
    let mut out = Vec::new();
    let plain = syn.name == "Plain Text";
    for line in syntect::util::LinesWithEndings::from(text).take(LINES_MAX) {
        // highlighting costs: past the first lines (or very long ones) plain text
        if plain || out.len() >= HIGHLIGHT_MAX || line.len() > 2000 {
            out.push(vec![(Color32::PLACEHOLDER, line.trim_end_matches(['\n', '\r']).replace('\t', "    "))]);
            continue;
        }
        match h.highlight_line(line, ss) {
            Ok(ranges) => out.push(
                ranges
                    .into_iter()
                    .map(|(st, s)| {
                        (Color32::from_rgb(st.foreground.r, st.foreground.g, st.foreground.b), s.trim_end_matches(['\n', '\r']).replace('\t', "    "))
                    })
                    .collect(),
            ),
            Err(_) => out.push(vec![(Color32::PLACEHOLDER, line.trim_end().to_string())]),
        }
    }
    out
}
