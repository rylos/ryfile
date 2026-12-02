//! Quick look (Space), as rynas's preview.js: the file under the cursor over a dark
//! backdrop without leaving the folder; photos in the image viewer of zoom.rs (fit, wheel
//! zoom around the pointer, + - 0 1, drag to pan, double click fit/100%), text and code
//! with syntax colours, the facts of anything else. Loaded on a thread; ←/→ (and ↑/↓)
//! move to the previous and next file.

use crate::app::App;
use crate::egui::{self, Align2, Color32, ColorImage, CornerRadius, FontFamily, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use crate::fsx::Entry;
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
    pub view: crate::zoom::ImageView,
    /// the entry shown and its place among the folder's files (1-based) and their number,
    /// looked up in the pane on the first frame
    entry: Option<Entry>,
    place: Option<(usize, usize)>,
    looked: bool,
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
    /// `_dark`: the theme of the window; the quick look is dark in both, like rynas's, and
    /// so are its syntax colours.
    pub fn open(path: PathBuf, _dark: bool, ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let p = path.clone();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(load(&p, true));
            c.request_repaint();
        });
        Preview { path, content: Content::Loading, rx: Some(rx), view: Default::default(), entry: None, place: None, looked: false }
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

// the quick look's own colours (rynas's .ql-*): light on the dark backdrop in both themes
const QL_TEXT: Color32 = Color32::from_rgb(0xe4, 0xe7, 0xec);
const QL_SMALL: Color32 = Color32::from_rgb(0x98, 0xa2, 0xb3);
const QL_ICON: Color32 = Color32::from_rgb(0xc9, 0xce, 0xd8);
const QL_PRE: Color32 = Color32::from_rgb(0x1c, 0x20, 0x27);
const QL_BORDER: Color32 = Color32::from_rgb(0x2e, 0x34, 0x40);

const G_ZOOM_OUT: &str = "\u{f06ec}";
const G_ZOOM_IN: &str = "\u{f06ed}";
const G_FIT: &str = "\u{f0293}";
const G_EXTERNAL: &str = "\u{f03cc}";
const G_PREV: &str = "\u{f0141}";
const G_NEXT: &str = "\u{f0142}";

fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

/// A head button (rynas's .icon-btn on the quick look): a glyph, filled under the pointer.
fn head_button(ui: &mut egui::Ui, rect: Rect, glyph: &str, tip: &str, id: &str) -> bool {
    let r = ui.interact(rect, ui.scope_id().with(("ql", id)), Sense::click()).on_hover_text(tip);
    if r.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(7), Color32::from_white_alpha(20));
    }
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, glyph, icon_font(16.0), if r.hovered() { QL_TEXT } else { QL_ICON });
    r.clicked()
}

impl App {
    /// The next (`step` 1) or previous (-1) file of the folder, skipping folders.
    pub fn preview_step(&mut self, step: isize) {
        let p = self.pane();
        let n = p.visible.len() as isize;
        let mut i = p.cursor as isize + step;
        while i >= 0 && i < n {
            let e = &p.entries[p.visible[i as usize]];
            if !e.is_dir_like() {
                let path = e.path.clone();
                let dark = self.pal.dark;
                self.pane_mut().move_cursor(i, false);
                self.preview = Some(Preview::open(path, dark, &self.ctx));
                return;
            }
            i += step;
        }
    }

    /// The keys of the quick look: Esc and Space close it, the arrows move, Enter opens the
    /// file, + - 0 1 zoom the picture.
    pub fn preview_keys(&mut self, ctx: &egui::Context) {
        use egui::Key;
        let pressed = |key: Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        if pressed(Key::Escape) || pressed(Key::Space) {
            self.preview = None;
            return;
        }
        if pressed(Key::ArrowDown) || pressed(Key::ArrowRight) {
            self.preview_step(1);
            return;
        }
        if pressed(Key::ArrowUp) || pressed(Key::ArrowLeft) {
            self.preview_step(-1);
            return;
        }
        if pressed(Key::Enter)
            && let Some(p) = self.preview.take()
        {
            if crate::vfs::is_remote(&p.path) {
                self.open_remote(vec![p.path], None);
            } else if let Err(e) = crate::open::open_default(&[p.path]) {
                self.toast(e, true);
            }
            return;
        }
        let Some(pv) = &mut self.preview else { return };
        if !matches!(pv.content, Content::Image { .. }) {
            return;
        }
        // by the character typed: + is Shift+= on many layouts
        let typed: Vec<String> = ctx.input(|i| i.events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.clone()) } else { None }).collect());
        for t in typed {
            match t.as_str() {
                "+" | "=" => pv.view.zoom_in(),
                "-" | "_" => pv.view.zoom_out(),
                "0" => pv.view.fit(),
                "1" => pv.view.actual(),
                _ => {}
            }
        }
    }

    pub fn draw_preview(&mut self, ctx: &egui::Context) {
        if self.preview.is_none() {
            return;
        }
        // the entry and its place among the files, once
        if let Some(pv) = &self.preview
            && !pv.looked
        {
            let p = self.pane();
            let files: Vec<&Entry> = p.visible.iter().map(|&i| &p.entries[i]).filter(|e| !e.is_dir_like()).collect();
            let place = files.iter().position(|e| e.path == pv.path).map(|i| (i + 1, files.len()));
            let entry = p.entries.iter().find(|e| e.path == pv.path).cloned().or_else(|| Entry::read(&pv.path).ok());
            if let Some(pv) = &mut self.preview {
                pv.looked = true;
                pv.place = place;
                pv.entry = entry;
            }
        }
        let (has_prev, has_next) = {
            let p = self.pane();
            let c = p.cursor;
            let file = |&i: &usize| !p.entries[i].is_dir_like();
            (p.visible.iter().take(c).any(file), p.visible.iter().skip(c + 1).any(file))
        };
        let Some(pv) = &mut self.preview else { return };
        let screen = ctx.content_rect();
        let mut close = false;
        let mut step = 0;
        let mut open = false;
        let name = pv.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let details = match &pv.entry {
            Some(e) => {
                let mut d = vec![crate::icons::kind_label(e)];
                if !e.is_dir_like() {
                    d.push(crate::fsx::human(e.size));
                }
                d.push(crate::fsx::eza_date(e.mtime, true).trim().to_string());
                if let Some((i, n)) = pv.place {
                    d.push(format!("{i}/{n}"));
                }
                d.join(" · ")
            }
            None => String::new(),
        };
        egui::Area::new(egui::Id::unique("quick-look")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
            // the backdrop: a click on it closes
            let bg = ui.allocate_rect(screen, Sense::click());
            ui.painter().rect_filled(screen, CornerRadius::ZERO, Color32::from_rgba_unmultiplied(4, 5, 8, 209));
            if bg.clicked() {
                close = true;
            }
            // the head: name and facts on the left, the buttons on the right
            let head = Rect::from_min_size(screen.min, Vec2::new(screen.width(), 56.0)).shrink2(Vec2::new(16.0, 12.0));
            let mut x = head.right();
            let btn = |x: f32| Rect::from_center_size(Pos2::new(x - 15.0, head.center().y), Vec2::splat(30.0));
            if head_button(ui, btn(x), crate::ui::G_CLOSE, &format!("{} (Esc)", tr("Close")), "close") {
                close = true;
            }
            x -= 32.0;
            if head_button(ui, btn(x), G_EXTERNAL, tr("Open with the default application (Enter)"), "open") {
                open = true;
            }
            x -= 32.0;
            if let Content::Image { .. } = &pv.content {
                x -= 8.0;
                if head_button(ui, btn(x), G_FIT, &format!("{} (0)", tr("Fit to window")), "fit") {
                    pv.view.fit();
                }
                x -= 32.0;
                if head_button(ui, btn(x), G_ZOOM_IN, &format!("{} (+)", tr("Zoom in")), "zin") {
                    pv.view.zoom_in();
                }
                x -= 32.0;
                // the percentage: a click shows the picture at 100%
                let pr = Rect::from_center_size(Pos2::new(x - 26.0, head.center().y), Vec2::new(52.0, 28.0));
                let r = ui.interact(pr, ui.scope_id().with("ql-pct"), Sense::click()).on_hover_text("100% (1)");
                if r.hovered() {
                    ui.painter().rect_filled(pr, CornerRadius::same(6), Color32::from_white_alpha(20));
                }
                ui.painter().text(pr.center(), Align2::CENTER_CENTER, format!("{:.0}%", pv.view.scale * 100.0), FontId::proportional(12.0), QL_ICON);
                if r.clicked() {
                    pv.view.actual();
                }
                x -= 54.0;
                if head_button(ui, btn(x), G_ZOOM_OUT, &format!("{} (−)", tr("Zoom out")), "zout") {
                    pv.view.zoom_out();
                }
                x -= 32.0;
            }
            let text_w = (x - head.left() - 12.0).max(40.0);
            let painter = ui.painter_at(Rect::from_min_max(head.min, Pos2::new(head.left() + text_w, head.bottom())));
            let title = painter.layout(name.clone(), FontId::new(14.0, FontFamily::Name("bold".into())), QL_TEXT, f32::INFINITY);
            painter.galley(Pos2::new(head.left(), head.top() - 2.0), title, QL_TEXT);
            painter.text(Pos2::new(head.left(), head.bottom() + 2.0), Align2::LEFT_BOTTOM, &details, FontId::proportional(12.0), QL_SMALL);

            // the body
            let body = Rect::from_min_max(Pos2::new(screen.left() + 60.0, screen.top() + 56.0), Pos2::new(screen.right() - 60.0, screen.bottom() - 24.0));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
            match &pv.content {
                Content::Loading => {
                    child.put(Rect::from_center_size(body.center(), Vec2::splat(24.0)), egui::Spinner::new().color(QL_ICON));
                }
                Content::Image { tex, w, h } => {
                    if pv.view.show(&mut child, tex, Vec2::new(*w as f32, *h as f32)) {
                        close = true;
                    }
                }
                Content::Text { lines, truncated } => {
                    let frame = egui::Frame::NONE
                        .fill(QL_PRE)
                        .stroke(Stroke::new(1.0, QL_BORDER))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(18, 16));
                    frame.show(&mut child, |ui| {
                        ui.set_min_size(body.size() - Vec2::new(36.0, 32.0));
                        let n = lines.len();
                        let font = FontId::monospace(12.5);
                        let digits = n.to_string().len();
                        let line_h = 19.0;
                        let rows = n + usize::from(*truncated) * 2;
                        egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, line_h, rows, |ui, range| {
                            for i in range {
                                let mut job = egui::text::LayoutJob::default();
                                if i < n {
                                    job.append(
                                        &format!("{:>digits$}  ", i + 1),
                                        0.0,
                                        egui::TextFormat { font_id: font.clone(), color: QL_SMALL.gamma_multiply(0.7), ..Default::default() },
                                    );
                                    for (c, s) in &lines[i] {
                                        let color = if *c == Color32::PLACEHOLDER { QL_TEXT } else { *c };
                                        job.append(s, 0.0, egui::TextFormat { font_id: font.clone(), color, ..Default::default() });
                                    }
                                } else if i == n + 1 {
                                    job.append(
                                        &format!("… {}", tr("Only the first megabyte is shown")),
                                        0.0,
                                        egui::TextFormat { font_id: font.clone(), color: QL_SMALL, ..Default::default() },
                                    );
                                }
                                ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), line_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                    ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Extend));
                                });
                            }
                        });
                    });
                }
                Content::Nothing(s) => {
                    let glyph = pv.entry.as_ref().map(crate::icons::glyph).unwrap_or("\u{f0214}");
                    let c = body.center();
                    child.painter().text(c - Vec2::new(0.0, 40.0), Align2::CENTER_CENTER, glyph, icon_font(96.0), QL_ICON);
                    let g = child.painter().layout(s.clone(), FontId::proportional(14.0), QL_ICON, body.width() * 0.8);
                    child.painter().galley(Pos2::new(c.x - g.size().x / 2.0, c.y + 24.0), g, QL_ICON);
                }
            }
            // previous and next file
            let mid = screen.center().y;
            for (show, glyph, x, d) in [(has_prev, G_PREV, screen.left() + 8.0 + 22.0, -1), (has_next, G_NEXT, screen.right() - 8.0 - 22.0, 1)] {
                if !show {
                    continue;
                }
                let r = Rect::from_center_size(Pos2::new(x, mid), Vec2::new(44.0, 64.0));
                let resp = ui.interact(r, ui.scope_id().with(("ql-nav", d)), Sense::click());
                ui.painter().rect_filled(r, CornerRadius::same(10), Color32::from_white_alpha(if resp.hovered() { 36 } else { 15 }));
                ui.painter().text(r.center(), Align2::CENTER_CENTER, glyph, icon_font(22.0), Color32::WHITE);
                if resp.clicked() {
                    step = d;
                }
            }
        });
        if close {
            self.preview = None;
        } else if open {
            if let Some(p) = self.preview.take() {
                if crate::vfs::is_remote(&p.path) {
                    self.open_remote(vec![p.path], None);
                } else if let Err(e) = crate::open::open_default(&[p.path]) {
                    self.toast(e, true);
                }
            }
        } else if step != 0 {
            self.preview_step(step);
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
        if let Some(img) = crate::thumbs::decode_file(path, 4096) {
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
