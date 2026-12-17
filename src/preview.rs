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
    Image {
        tex: TextureHandle,
        w: u32,
        h: u32,
    },
    Text {
        lines: Vec<Line>,
        truncated: bool,
    },
    Nothing(String),
    /// an archive: what is inside, at a glance (rynas's `.ql-archive`); Enter opens it
    Archive(ArchiveLook),
    /// a video or a song, played by libmpv (mpv.rs)
    Media(Box<MediaLook>),
    /// a PDF's pages, drawn by poppler (pdf.rs) as they come into view
    Pdf(Box<PdfLook>),
}

/// A PDF in the quick look: its pages' sizes, the pages drawn so far and the thread that
/// draws them, newest request first.
pub struct PdfLook {
    sizes: Vec<(f32, f32)>,
    /// each page's texture and the width it was drawn at
    pages: std::cell::RefCell<std::collections::HashMap<usize, (u32, TextureHandle)>>,
    asked: std::cell::RefCell<std::collections::HashSet<(usize, u32)>>,
    tx: std::sync::mpsc::Sender<(usize, u32)>,
    rx: Receiver<(usize, u32, Option<ColorImage>)>,
    /// 1 = the pages as wide as the view (at most 900 points)
    pub zoom: std::cell::Cell<f32>,
}

impl PdfLook {
    fn new(path: PathBuf, sizes: Vec<(f32, f32)>, ctx: &egui::Context) -> Self {
        let (tx, req) = channel::<(usize, u32)>();
        let (done, rx) = channel();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let mut queue: Vec<(usize, u32)> = Vec::new();
            loop {
                // everything asked meanwhile; the last asked is drawn first
                if queue.is_empty() {
                    match req.recv() {
                        Ok(r) => queue.push(r),
                        Err(_) => return,
                    }
                }
                while let Ok(r) = req.try_recv() {
                    queue.retain(|q| q != &r);
                    queue.push(r);
                }
                // pages scrolled past long ago are not drawn
                if queue.len() > 8 {
                    queue.drain(..queue.len() - 8);
                }
                let Some((page, w)) = queue.pop() else { continue };
                let img = crate::pdf::render(&path, page + 1, w);
                if done.send((page, w, img)).is_err() {
                    return;
                }
                c.request_repaint();
            }
        });
        PdfLook { sizes, pages: Default::default(), asked: Default::default(), tx, rx, zoom: std::cell::Cell::new(1.0) }
    }

    pub fn zoom_by(&self, f: f32) {
        self.zoom.set((self.zoom.get() * f).clamp(0.25, 4.0));
    }
}

/// A video or a song in the quick look: the player and, for a song, its facts.
pub struct MediaLook {
    player: crate::mpv::Player,
    facts: String,
    /// the seek bar held: where it was let go is sought exactly
    seeking: std::cell::Cell<Option<f64>>,
    /// full screen: when the pointer last moved (the controls show for a while after)
    moved: std::cell::Cell<f64>,
    /// the audio and subtitle tracks, read again every second (time read, tracks)
    tracks: std::cell::RefCell<(f64, Vec<crate::mpv::Track>)>,
    /// the track list open above its button
    picking: std::cell::Cell<Option<crate::mpv::TrackKind>>,
    /// the technical facts shown over the video (I), read again twice a second
    stats_on: std::cell::Cell<bool>,
    stats: std::cell::RefCell<(f64, Vec<(&'static str, String)>)>,
}

/// The first items of an archive (folders first) and its totals: files, folders, bytes.
pub struct ArchiveLook {
    rows: Vec<Entry>,
    more: usize,
    totals: (u64, u64, u64),
}

enum Loaded {
    Image(ColorImage, u32, u32),
    Text(Vec<Line>, bool),
    Nothing(String),
    Archive(ArchiveLook),
    /// what mpv opens (a path, or a stream's address) and the file's facts
    Media(String, String),
    /// a PDF (a local copy for a server's) and its pages' sizes
    Pdf(PathBuf, Vec<(f32, f32)>),
}

/// The volume of the last video or song, for the next one (mpv's scale, 0–130).
static VOLUME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0x4059_0000_0000_0000); // 100.0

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
    /// the text selected, from where the mouse went down to where it is: (line, char) each
    sel: Option<(TextPos, TextPos)>,
    /// the mouse went down on the text and is still down
    dragging: bool,
}

/// A place in a text preview: the line and the char in it.
type TextPos = (usize, usize);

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
        Preview { path, content: Content::Loading, rx: Some(rx), view: Default::default(), entry: None, place: None, looked: false, sel: None, dragging: false }
    }

    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        if let Ok(l) = rx.try_recv() {
            self.content = match l {
                Loaded::Image(img, w, h) => Content::Image { tex: ctx.load_texture("preview", img, TextureOptions::LINEAR), w, h },
                Loaded::Text(lines, truncated) => Content::Text { lines, truncated },
                Loaded::Nothing(s) => Content::Nothing(s),
                Loaded::Archive(a) => Content::Archive(a),
                Loaded::Pdf(path, sizes) => Content::Pdf(Box::new(PdfLook::new(path, sizes, ctx))),
                Loaded::Media(url, facts) => {
                    let volume = f64::from_bits(VOLUME.load(std::sync::atomic::Ordering::Relaxed));
                    match crate::mpv::Player::open(&url, ctx, volume) {
                        Some(player) => Content::Media(Box::new(MediaLook {
                            player,
                            facts,
                            seeking: Default::default(),
                            moved: Default::default(),
                            tracks: Default::default(),
                            picking: Default::default(),
                            stats_on: Default::default(),
                            stats: Default::default(),
                        })),
                        None => Content::Nothing(if facts.is_empty() { tr("This file cannot be played").into() } else { facts }),
                    }
                }
            };
            self.rx = None;
        }
    }

    /// Ctrl+A on a text: all of it.
    pub fn select_all(&mut self) {
        if let Content::Text { lines, .. } = &self.content
            && let Some(last) = lines.last()
        {
            self.sel = Some(((0, 0), (lines.len() - 1, line_text(last).chars().count())));
        }
    }

    /// The text selected, without the line numbers; None when nothing is.
    pub fn selected_text(&self) -> Option<String> {
        let Content::Text { lines, .. } = &self.content else { return None };
        let (a, b) = ordered(self.sel?);
        if a == b {
            return None;
        }
        let mut out = String::new();
        for (i, line) in lines.iter().enumerate().take(b.0 + 1).skip(a.0) {
            let t = line_text(line);
            let from = if i == a.0 { a.1 } else { 0 };
            let to = if i == b.0 { b.1 } else { usize::MAX };
            out.extend(t.chars().skip(from).take(to.saturating_sub(from)));
            if i < b.0 {
                out.push('\n');
            }
        }
        Some(out)
    }

    /// The selection on the clipboard (egui's, and the system one on Wayland, as "Copy path").
    pub fn copy_selection(&self, ctx: &egui::Context) {
        if let Some(text) = self.selected_text() {
            crate::clip::copy_text(ctx, text);
        }
    }
}

/// A line of a text preview as plain text.
fn line_text(line: &Line) -> String {
    line.iter().map(|(_, s)| s.as_str()).collect()
}

/// A line of a text preview laid out in its colours, on one row.
fn line_job(line: &Line, font: &FontId) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for (c, s) in line {
        let color = if *c == Color32::PLACEHOLDER { QL_TEXT } else { *c };
        job.append(s, 0.0, egui::TextFormat { font_id: font.clone(), color, ..Default::default() });
    }
    job
}

/// A selection from its start to its end, whichever way it was made.
fn ordered((a, b): (TextPos, TextPos)) -> (TextPos, TextPos) {
    if a <= b { (a, b) } else { (b, a) }
}

/// The word around char `at` of `text` (letters, digits, `_`), as a char range; the char
/// alone when it is not part of a word.
fn word_at(text: &str, at: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let at = at.min(chars.len());
    // the char under the pointer, or the one before it at the end of the line
    let probe = if at < chars.len() { at } else { at.saturating_sub(1) };
    if chars.get(probe).is_none_or(|c| !word(*c)) {
        return (probe, (probe + 1).min(chars.len()));
    }
    let mut s = probe;
    while s > 0 && word(chars[s - 1]) {
        s -= 1;
    }
    let mut e = probe;
    while e < chars.len() && word(chars[e]) {
        e += 1;
    }
    (s, e)
}

// the quick look's own colours (rynas's .ql-*): light on the dark backdrop in both themes
const QL_TEXT: Color32 = Color32::from_rgb(0xe4, 0xe7, 0xec);
const QL_SMALL: Color32 = Color32::from_rgb(0x98, 0xa2, 0xb3);
const QL_ICON: Color32 = Color32::from_rgb(0xc9, 0xce, 0xd8);
const QL_PRE: Color32 = Color32::from_rgb(0x1c, 0x20, 0x27);
const QL_BORDER: Color32 = Color32::from_rgb(0x2e, 0x34, 0x40);
/// selected text: the accent, see-through
const QL_SEL: Color32 = Color32::from_rgba_premultiplied(0x1d, 0x3e, 0x76, 0x80);

const G_ZOOM_OUT: &str = "@zoomOut";
const G_ZOOM_IN: &str = "@zoomIn";
const G_FIT: &str = "@fit";
const G_PLAY: &str = "@play";
const G_PAUSE: &str = "@pause";
const G_VOLUME: &str = "@volume";
const G_MUTE: &str = "@mute";
const G_SUBTITLES: &str = "@subtitles";
const G_AUDIOTRACK: &str = "@audiotrack";
const G_FULLSCREEN: &str = "@fullscreen";
const G_EXTERNAL: &str = "@external";
const G_PREV: &str = "@back";
const G_NEXT: &str = "@forward";

fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

/// A head button (rynas's .icon-btn on the quick look): a glyph, filled under the pointer.
/// A PDF's pages one under the other, drawn as they come into view (and the pages around);
/// Ctrl+wheel and + - 0 zoom. The page in the middle of the view is told at the bottom.
fn pdf_look(ui: &mut egui::Ui, body: Rect, d: &PdfLook) {
    let ctx = ui.ctx().clone();
    while let Ok((page, w, img)) = d.rx.try_recv() {
        if let Some(img) = img {
            let tex = ctx.load_texture(format!("pdf-{page}"), img, TextureOptions::LINEAR);
            d.pages.borrow_mut().insert(page, (w, tex));
        }
    }
    if ui.rect_contains_pointer(body) {
        // Ctrl+wheel and the touchpad's pinch, as egui turns them into a zoom
        let z = ui.input(|i| i.zoom_delta());
        if z != 1.0 {
            d.zoom_by(z);
        }
    }
    let ppp = ctx.pixels_per_point();
    let width = ((body.width() - 40.0).min(900.0) * d.zoom.get()).max(120.0);
    // drawn at the width shown, by steps of 128 pixels (a zoom does not redraw every frame)
    let px = (((width * ppp) / 128.0).ceil() as u32 * 128).clamp(256, 4096);
    const GAP: f32 = 16.0;
    let heights: Vec<f32> = d.sizes.iter().map(|(w, h)| width * h / w).collect();
    let total: f32 = heights.iter().sum::<f32>() + GAP * heights.len() as f32;
    let mut shown_page = 0;
    egui::ScrollArea::both().id_salt("ql-pdf").auto_shrink([false, false]).show_viewport(ui, |ui, view| {
        let full_w = width.max(ui.available_width());
        ui.set_min_size(Vec2::new(full_w, total));
        let origin = ui.min_rect().min;
        let left = origin.x + (full_w - width) / 2.0;
        let mid = view.center().y;
        let ahead = view.height();
        let mut y = 0.0;
        for (i, h) in heights.iter().enumerate() {
            let top = y;
            y += h + GAP;
            if top <= mid {
                shown_page = i;
            }
            if top + h < view.top() - ahead || top > view.bottom() + ahead {
                continue;
            }
            let r = Rect::from_min_size(Pos2::new(left, origin.y + top), Vec2::new(width, *h));
            let have = d.pages.borrow().get(&i).map(|(w, t)| (*w, t.id()));
            if have.is_none_or(|(w, _)| w != px) && d.asked.borrow_mut().insert((i, px)) {
                let _ = d.tx.send((i, px));
            }
            match have {
                Some((_, id)) => {
                    ui.painter().image(id, r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                None => {
                    ui.painter().rect_filled(r, CornerRadius::ZERO, Color32::from_gray(245));
                    ui.put(Rect::from_center_size(r.center(), Vec2::splat(24.0)), egui::Spinner::new().color(Color32::from_gray(120)));
                }
            }
        }
    });
    // the page now in view, of how many
    let label = trf("Page {} of {}", &[&(shown_page + 1), &d.sizes.len()]);
    let font = crate::widgets::tnum(12.0);
    let g = ui.painter().layout_no_wrap(label, font, QL_TEXT);
    let pill = Rect::from_center_size(Pos2::new(body.center().x, body.bottom() - 22.0), g.size() + Vec2::new(20.0, 10.0));
    ui.painter().rect_filled(pill, CornerRadius::same(10), Color32::from_black_alpha(170));
    ui.painter().galley(pill.center() - g.size() / 2.0, g, QL_TEXT);
}

/// The technical facts of what plays, in a box at the top left of the video.
fn stats_box(ui: &egui::Ui, area: Rect, m: &MediaLook) {
    let now = ui.input(|i| i.time);
    {
        let mut st = m.stats.borrow_mut();
        if now - st.0 > 0.5 || st.1.is_empty() {
            *st = (now, m.player.stats());
        }
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    let st = m.stats.borrow();
    if st.1.is_empty() {
        return;
    }
    let font = crate::widgets::tnum(12.0);
    let painter = ui.painter();
    let rows: Vec<_> =
        st.1.iter()
            .map(|(k, v)| (painter.layout_no_wrap(tr(k).to_string(), font.clone(), QL_SMALL), painter.layout_no_wrap(v.clone(), font.clone(), QL_TEXT)))
            .collect();
    let kw = rows.iter().map(|(k, _)| k.size().x).fold(0.0, f32::max);
    let vw = rows.iter().map(|(_, v)| v.size().x).fold(0.0, f32::max);
    let line = 18.0;
    let size = Vec2::new(kw + 14.0 + vw, line * rows.len() as f32) + Vec2::splat(24.0);
    let r = Rect::from_min_size(area.min + Vec2::splat(12.0), size);
    painter.rect_filled(r, CornerRadius::same(10), Color32::from_black_alpha(190));
    let mut y = r.top() + 12.0;
    for (k, v) in rows {
        painter.galley(Pos2::new(r.left() + 12.0, y), k, QL_SMALL);
        painter.galley(Pos2::new(r.left() + 12.0 + kw + 14.0, y), v, QL_TEXT);
        y += line;
    }
}

/// The list of the audio tracks or of the subtitles, above their button; a click picks one.
fn track_menu(
    ui: &egui::Ui,
    button: Rect,
    p: &crate::mpv::Player,
    kind: crate::mpv::TrackKind,
    tracks: &[crate::mpv::Track],
    open: &std::cell::Cell<Option<crate::mpv::TrackKind>>,
) {
    use crate::mpv::TrackKind;
    let pal = crate::theme::DARK;
    let id = egui::Id::unique(if kind == TrackKind::Sub { "ql-tracks-sub" } else { "ql-tracks-audio" });
    let area = egui::Area::new(id).order(egui::Order::Foreground).pivot(Align2::RIGHT_BOTTOM).fixed_pos(Pos2::new(button.right(), button.top() - 6.0)).show(
        ui.ctx(),
        |ui| {
            crate::ui::menu_frame(ui, &pal).show(ui, |ui| {
                ui.set_min_width(220.0);
                ui.spacing_mut().item_spacing.y = 0.0;
                let none_on = !tracks.iter().any(|t| t.kind == kind && t.selected);
                if kind == TrackKind::Sub && crate::widgets::menu_row(ui, &pal, if none_on { "@check" } else { "" }, tr("No subtitles"), "", false).clicked() {
                    p.pick(kind, None);
                    open.set(None);
                }
                for t in tracks.iter().filter(|t| t.kind == kind) {
                    if crate::widgets::menu_row(ui, &pal, if t.selected { "@check" } else { "" }, &t.label, "", false).clicked() {
                        p.pick(kind, Some(t.id));
                        open.set(None);
                    }
                }
            });
        },
    );
    // a click elsewhere closes it (but not the one on its own button)
    if ui.input(|i| i.pointer.any_click()) && !area.response.hovered() && !ui.rect_contains_pointer(button) {
        open.set(None);
    }
}

fn head_button(ui: &mut egui::Ui, rect: Rect, glyph: &str, tip: &str, id: &str) -> bool {
    let r = ui.interact(rect, ui.scope_id().with(("ql", id)), Sense::click()).on_hover_text(tip);
    if r.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(7), Color32::from_white_alpha(20));
    }
    crate::widgets::glyph(ui.painter(), rect.center(), 16.0, glyph, if r.hovered() { QL_TEXT } else { QL_ICON });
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

    /// Enter (or the open button) on the quick look: the file with its application, from a
    /// local copy when it is on a server or inside an archive; an archive opens as a folder.
    pub fn open_previewed(&mut self, path: PathBuf) {
        // a file chooser: the file looked at is the one picked (saving: its name)
        if self.chooser.is_some() {
            self.chooser_open(&path);
            return;
        }
        if self.pane().entries.iter().any(|e| e.path == path && crate::arcfs::browsable(e)) {
            self.open_path(&path);
        } else if crate::arcfs::fetched(&path) {
            self.open_remote(vec![path], None);
        } else if let Err(e) = crate::open::open_default(&[path]) {
            self.toast(e, true);
        }
    }

    /// The keys of the quick look: Esc and Space close it, the arrows move, Enter opens the
    /// file, + - 0 1 zoom the picture; on a text Ctrl+A selects it all and Ctrl+C (`clip`,
    /// caught before egui) copies the selection.
    pub fn preview_keys(&mut self, ctx: &egui::Context, clip: Option<crate::app::ClipAct>) {
        use egui::Key;
        if let Some(pv) = &mut self.preview
            && matches!(pv.content, Content::Text { .. })
        {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::A)) {
                pv.select_all();
            }
            if matches!(clip, Some(crate::app::ClipAct::Copy)) {
                pv.copy_selection(ctx);
            }
        }
        let pressed = |key: Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
        // a video or a song: Space and K pause, M mutes, F fills the screen, Shift+←/→ and
        // J/L go back or on (5 and 10 s); Esc leaves the full screen first
        if let Some(pv) = &self.preview
            && let Content::Media(m) = &pv.content
        {
            let p = &m.player;
            if pressed(Key::Space) || pressed(Key::K) {
                p.toggle_pause();
            }
            if pressed(Key::M) {
                p.toggle_mute();
            }
            // as in mpv: # the next audio track, V the next subtitles
            if ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == "#"))) {
                p.cycle(crate::mpv::TrackKind::Audio);
            }
            if pressed(Key::V) {
                p.cycle(crate::mpv::TrackKind::Sub);
            }
            if pressed(Key::I) {
                m.stats_on.set(!m.stats_on.get());
            }
            if pressed(Key::J) {
                p.seek_by(-10.0);
            }
            if pressed(Key::L) {
                p.seek_by(10.0);
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::ArrowLeft)) {
                p.seek_by(-5.0);
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::ArrowRight)) {
                p.seek_by(5.0);
            }
            if pressed(Key::F) {
                self.toggle_media_fullscreen();
            }
            if self.media_fullscreen && pressed(Key::Escape) {
                self.toggle_media_fullscreen();
            }
        }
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
            self.open_previewed(p.path);
            return;
        }
        let Some(pv) = &mut self.preview else { return };
        if let Content::Pdf(d) = &pv.content {
            let typed: Vec<String> = ctx.input(|i| i.events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.clone()) } else { None }).collect());
            for t in typed {
                match t.as_str() {
                    "+" | "=" => d.zoom_by(1.25),
                    "-" | "_" => d.zoom_by(0.8),
                    "0" => d.zoom.set(1.0),
                    _ => {}
                }
            }
            return;
        }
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

    /// The window full screen for a video, and back.
    pub fn toggle_media_fullscreen(&mut self) {
        self.media_fullscreen = !self.media_fullscreen;
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.media_fullscreen));
    }

    pub fn draw_preview(&mut self, ctx: &egui::Context) {
        if !matches!(self.preview.as_ref().map(|p| &p.content), Some(Content::Media(_))) && self.media_fullscreen {
            self.toggle_media_fullscreen();
        }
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
        let pal = self.pal;
        let Some(pv) = &mut self.preview else { return };
        let screen = ctx.content_rect();
        // the text menu's Copy and Select all, done once the text is drawn
        let (mut text_copy, mut text_all) = (false, false);
        let mut close = false;
        let mut step = 0;
        let mut open = false;
        let mut fullscreen = false;
        let name = pv.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let open_tip = match &self.chooser {
            Some(_) => tr("Choose this file (Enter)"),
            None => tr("Open with the default application (Enter)"),
        };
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
        // a video full screen: the picture alone on black, the controls over it while the
        // pointer moves
        if self.media_fullscreen
            && let Content::Media(m) = &pv.content
        {
            let mut leave = false;
            egui::Area::new(egui::Id::unique("quick-look-full")).order(egui::Order::Foreground).fixed_pos(screen.min).show(ctx, |ui| {
                ui.allocate_rect(screen, Sense::click());
                ui.painter().rect_filled(screen, CornerRadius::ZERO, Color32::BLACK);
                leave = media_look(ui, screen, m, pv.entry.as_ref(), true);
            });
            if leave {
                self.toggle_media_fullscreen();
            }
            return;
        }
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
            if head_button(ui, btn(x), G_EXTERNAL, open_tip, "open") {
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
                        let cw = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
                        // the numbers and two spaces: drawn apart, never selected
                        let num_w = cw * (digits + 2) as f32;
                        ui.spacing_mut().item_spacing.y = 0.0;
                        egui::ScrollArea::both().auto_shrink([false, false]).show_rows(ui, line_h, rows, |ui, range| {
                            // show_rows lays out from the first row in view: line 0 is above it
                            let origin = ui.max_rect().min - Vec2::new(0.0, range.start as f32 * line_h);
                            let sel = pv.sel.map(ordered);
                            for i in range {
                                if i >= n {
                                    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), line_h), Sense::hover());
                                    if i == n + 1 {
                                        ui.painter().text(
                                            rect.left_center(),
                                            Align2::LEFT_CENTER,
                                            format!("… {}", tr("Only the first megabyte is shown")),
                                            font.clone(),
                                            QL_SMALL,
                                        );
                                    }
                                    continue;
                                }
                                let g = ui.painter().layout_job(line_job(&lines[i], &font));
                                let (rect, _) = ui.allocate_exact_size(Vec2::new((num_w + g.size().x + cw).max(ui.available_width()), line_h), Sense::hover());
                                let text_x = rect.left() + num_w;
                                if let Some((a, b)) = sel
                                    && a != b
                                    && (a.0..=b.0).contains(&i)
                                {
                                    let x = |c: usize| g.pos_from_cursor(egui::text::CCursor::new(c)).min.x;
                                    let from = if i == a.0 { x(a.1) } else { 0.0 };
                                    // a selection going on past the line covers its end, as a browser shows it
                                    let to = if i == b.0 { x(b.1) } else { g.size().x + cw * 0.5 };
                                    if to > from {
                                        let r = Rect::from_min_max(Pos2::new(text_x + from, rect.top()), Pos2::new(text_x + to, rect.bottom()));
                                        ui.painter().rect_filled(r, CornerRadius::ZERO, QL_SEL);
                                    }
                                }
                                ui.painter().text(
                                    Pos2::new(rect.left() + num_w - 2.0 * cw, rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    (i + 1).to_string(),
                                    font.clone(),
                                    QL_SMALL.gamma_multiply(0.7),
                                );
                                ui.painter().galley(Pos2::new(text_x, rect.center().y - g.size().y / 2.0), g, QL_TEXT);
                            }
                            if n == 0 {
                                return;
                            }
                            // the mouse over the text in view: drag, double click a word, triple click a line
                            let resp = ui.interact(ui.clip_rect(), ui.scope_id().with("ql-text"), Sense::click_and_drag());
                            let pos_at = |ui: &egui::Ui, p: Pos2| -> TextPos {
                                let row = ((p.y - origin.y) / line_h).floor();
                                if row < 0.0 {
                                    return (0, 0);
                                }
                                let row = row as usize;
                                if row >= n {
                                    return (n - 1, line_text(&lines[n - 1]).chars().count());
                                }
                                let g = ui.painter().layout_job(line_job(&lines[row], &font));
                                let c = g.cursor_from_pos(Vec2::new(p.x - origin.x - num_w, g.size().y / 2.0));
                                (row, c.index.0)
                            };
                            if resp.hovered() || pv.dragging {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                            }
                            let (pressed, down, shift, ptr) =
                                ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.modifiers.shift, i.pointer.interact_pos()));
                            if let Some(p) = ptr {
                                if pressed && resp.hovered() {
                                    let at = pos_at(ui, p);
                                    pv.sel = Some(match pv.sel {
                                        Some((anchor, _)) if shift => (anchor, at),
                                        _ => (at, at),
                                    });
                                    pv.dragging = true;
                                } else if pv.dragging && down {
                                    let at = pos_at(ui, p);
                                    if let Some(s) = &mut pv.sel {
                                        s.1 = at;
                                    }
                                    // past the top or the bottom the text scrolls along
                                    let clip = ui.clip_rect();
                                    let dy = if p.y < clip.top() {
                                        (clip.top() - p.y).min(40.0)
                                    } else if p.y > clip.bottom() {
                                        -(p.y - clip.bottom()).min(40.0)
                                    } else {
                                        0.0
                                    };
                                    if dy != 0.0 {
                                        ui.scroll_with_delta(Vec2::new(0.0, dy));
                                        ui.ctx().request_repaint();
                                    }
                                }
                                if resp.triple_clicked() {
                                    let (row, _) = pos_at(ui, p);
                                    pv.sel = Some(((row, 0), (row, line_text(&lines[row]).chars().count())));
                                } else if resp.double_clicked() {
                                    let (row, c) = pos_at(ui, p);
                                    let (s, e) = word_at(&line_text(&lines[row]), c);
                                    pv.sel = Some(((row, s), (row, e)));
                                }
                            }
                            if !down {
                                pv.dragging = false;
                            }
                            resp.context_menu(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                let has = pv.sel.is_some_and(|(a, b)| a != b);
                                if has && crate::widgets::menu_row(ui, &pal, "@copy", tr("Copy"), "Ctrl+C", false).clicked() {
                                    text_copy = true;
                                    ui.close();
                                }
                                if crate::widgets::menu_row(ui, &pal, "@check", tr("Select all"), "Ctrl+A", false).clicked() {
                                    text_all = true;
                                    ui.close();
                                }
                            });
                        });
                    });
                }
                Content::Archive(a) => {
                    if archive_look(&mut child, body, a, pv.entry.as_ref()) {
                        open = true;
                    }
                }
                Content::Media(m) => {
                    if media_look(&mut child, body, m, pv.entry.as_ref(), false) {
                        fullscreen = true;
                    }
                }
                Content::Pdf(d) => pdf_look(&mut child, body, d),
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
                crate::widgets::glyph(ui.painter(), r.center(), 22.0, glyph, Color32::WHITE);
                if resp.clicked() {
                    step = d;
                }
            }
        });
        if text_all {
            pv.select_all();
        }
        if text_copy {
            pv.copy_selection(ctx);
        }
        if fullscreen {
            self.toggle_media_fullscreen();
        }
        if close {
            self.preview = None;
        } else if open {
            if let Some(p) = self.preview.take() {
                self.open_previewed(p.path);
            }
        } else if step != 0 {
            self.preview_step(step);
        }
    }
}

/// What an archive holds, as rynas's quick look shows it: the totals, an "Open as folder"
/// button (true when clicked), the first 400 items.
/// "1:05" or "1:02:05".
pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// A bar of the media controls: the track, filled to `frac`, with a knob under the pointer;
/// the fraction pointed at while it is pressed or dragged.
fn bar(ui: &mut egui::Ui, rect: Rect, id: &str, frac: f32) -> (egui::Response, Option<f32>) {
    bar_in(ui, rect, id, frac, [Color32::from_white_alpha(46), QL_TEXT, Color32::WHITE])
}

/// [`bar`] in other colours: the track, its filled part, the knob.
pub fn bar_in(ui: &mut egui::Ui, rect: Rect, id: &str, frac: f32, [track_c, fill, knob]: [Color32; 3]) -> (egui::Response, Option<f32>) {
    let r = ui.interact(rect, ui.scope_id().with(id), Sense::click_and_drag());
    let track = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 4.0));
    let p = ui.painter();
    p.rect_filled(track, CornerRadius::same(2), track_c);
    let x = track.left() + track.width() * frac.clamp(0.0, 1.0);
    p.rect_filled(Rect::from_min_max(track.min, Pos2::new(x, track.bottom())), CornerRadius::same(2), fill);
    if r.hovered() || r.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        p.circle_filled(Pos2::new(x, track.center().y), 6.0, knob);
    }
    let at = (r.dragged() || r.clicked() || r.drag_stopped())
        .then(|| r.interact_pointer_pos().map(|q| ((q.x - track.left()) / track.width()).clamp(0.0, 1.0)))
        .flatten();
    (r, at)
}

/// A video (fitted, a click pauses, a double click fills the screen) or a song (its icon and
/// facts), with the controls under it. True: the full screen asked for.
/// `full`: the whole screen is the picture's, the controls float over its foot and hide with
/// the pointer 2.5 s after it stops.
fn media_look(ui: &mut egui::Ui, body: Rect, m: &MediaLook, entry: Option<&Entry>, full: bool) -> bool {
    let mut fullscreen = false;
    m.player.drain();
    let p = &m.player;
    let controls = if full {
        Rect::from_min_max(Pos2::new(body.left() + 24.0, body.bottom() - 68.0), Pos2::new(body.right() - 24.0, body.bottom() - 24.0))
    } else {
        Rect::from_min_max(Pos2::new(body.left(), body.bottom() - 44.0), body.max)
    };
    let area = if full { body } else { Rect::from_min_max(body.min, Pos2::new(body.right(), controls.top() - 10.0)) };
    let now_t = ui.input(|i| i.time);
    let moving = ui.input(|i| i.pointer.delta() != Vec2::ZERO || i.pointer.any_pressed());
    if moving {
        m.moved.set(now_t);
    }
    let over_controls = ui.rect_contains_pointer(controls);
    let show_controls = !full || over_controls || p.paused() || now_t - m.moved.get() < 2.5;
    if full && !show_controls {
        ui.ctx().set_cursor_icon(egui::CursorIcon::None);
    } else if full {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(500));
    }
    match p.video_size() {
        Some((w, h)) => {
            let k = (area.width() / w as f32).min(area.height() / h as f32);
            let r = Rect::from_center_size(area.center(), Vec2::new(w as f32 * k, h as f32 * k));
            ui.painter().rect_filled(r, CornerRadius::ZERO, Color32::BLACK);
            p.paint(ui.painter(), r);
            let resp = ui.interact(r, ui.scope_id().with("ql-video"), Sense::click());
            if resp.double_clicked() {
                fullscreen = true;
            } else if resp.clicked() {
                p.toggle_pause();
            }
        }
        // no picture (yet): mpv's render side is made all the same, on one pixel, so that
        // it opens the file with a video output
        None if p.loading() => {
            p.paint(ui.painter(), Rect::from_min_size(area.min, Vec2::splat(1.0)));
            ui.put(Rect::from_center_size(area.center(), Vec2::splat(24.0)), egui::Spinner::new().color(QL_ICON));
        }
        None => {
            p.paint(ui.painter(), Rect::from_min_size(area.min, Vec2::splat(1.0)));
            let glyph = entry.map(crate::icons::glyph).unwrap_or("\u{f0214}");
            let c = area.center();
            ui.painter().text(c - Vec2::new(0.0, 40.0), Align2::CENTER_CENTER, glyph, icon_font(96.0), QL_ICON);
            let g = ui.painter().layout(m.facts.clone(), FontId::proportional(14.0), QL_ICON, area.width() * 0.8);
            ui.painter().galley(Pos2::new(c.x - g.size().x / 2.0, c.y + 24.0), g, QL_ICON);
        }
    }
    if m.stats_on.get() {
        stats_box(ui, area, m);
    }
    if !show_controls {
        return fullscreen;
    }
    // the controls: play, time, the seek bar, length, volume, full screen
    let shade = if full { Color32::from_black_alpha(170) } else { Color32::from_white_alpha(14) };
    ui.painter().rect_filled(controls, CornerRadius::same(10), shade);
    let row = controls.shrink2(Vec2::new(8.0, 7.0));
    let btn = |x: f32| Rect::from_center_size(Pos2::new(x + 15.0, row.center().y), Vec2::splat(30.0));
    let paused = p.paused() || p.at_end();
    let mut x = row.left();
    if head_button(ui, btn(x), if paused { G_PLAY } else { G_PAUSE }, &format!("{} (K)", if paused { tr("Play") } else { tr("Pause") }), "ql-play") {
        p.toggle_pause();
    }
    x += 38.0;
    let font = crate::widgets::tnum(12.0);
    let dur = p.duration();
    let pos = m.seeking.get().unwrap_or_else(|| p.position());
    let now = ui.painter().text(Pos2::new(x, row.center().y), Align2::LEFT_CENTER, clock(pos), font.clone(), QL_TEXT);
    let mut right = row.right();
    if head_button(
        ui,
        Rect::from_center_size(Pos2::new(right - 15.0, row.center().y), Vec2::splat(30.0)),
        G_FULLSCREEN,
        &format!("{} (F)", tr("Full screen")),
        "ql-fs",
    ) {
        fullscreen = true;
    }
    right -= 38.0;
    // the volume: 0 to 100, remembered for the next file
    let vol_r = Rect::from_min_max(Pos2::new(right - 80.0, row.top()), Pos2::new(right, row.bottom()));
    let muted = p.muted();
    let vol = if muted { 0.0 } else { p.volume() };
    let (_, at) = bar(ui, vol_r, "ql-vol", (vol / 100.0) as f32);
    if let Some(f) = at {
        let v = f64::from(f) * 100.0;
        p.set_volume(v);
        VOLUME.store(v.to_bits(), std::sync::atomic::Ordering::Relaxed);
    }
    right = vol_r.left() - 4.0;
    if head_button(
        ui,
        Rect::from_center_size(Pos2::new(right - 15.0, row.center().y), Vec2::splat(30.0)),
        if muted || vol == 0.0 { G_MUTE } else { G_VOLUME },
        &format!("{} (M)", if muted { tr("Sound on") } else { tr("Mute") }),
        "ql-mute",
    ) {
        p.toggle_mute();
    }
    right -= 38.0;
    // the technical facts (I)
    let ir = Rect::from_center_size(Pos2::new(right - 15.0, row.center().y), Vec2::splat(30.0));
    if m.stats_on.get() {
        ui.painter().rect_filled(ir, CornerRadius::same(7), Color32::from_white_alpha(30));
    }
    if head_button(ui, ir, "@info", &format!("{} (I)", tr("Technical details")), "ql-stats") {
        m.stats_on.set(!m.stats_on.get());
    }
    right -= 38.0;
    // the subtitles and the audio tracks, when there is a choice
    let tracks = {
        let now = ui.input(|i| i.time);
        let mut t = m.tracks.borrow_mut();
        if t.1.is_empty() && now - t.0 > 0.3 || now - t.0 > 1.0 {
            *t = (now, p.tracks());
        }
        t.1.clone()
    };
    use crate::mpv::TrackKind;
    for (kind, glyph, tip, key) in [(TrackKind::Sub, G_SUBTITLES, tr("Subtitles"), "V"), (TrackKind::Audio, G_AUDIOTRACK, tr("Audio track"), "#")] {
        let n = tracks.iter().filter(|t| t.kind == kind).count();
        if n == 0 || kind == TrackKind::Audio && n < 2 {
            continue;
        }
        let r = Rect::from_center_size(Pos2::new(right - 15.0, row.center().y), Vec2::splat(30.0));
        if m.picking.get() == Some(kind) {
            ui.painter().rect_filled(r, CornerRadius::same(7), Color32::from_white_alpha(30));
        }
        if head_button(ui, r, glyph, &format!("{tip} ({key})"), if kind == TrackKind::Sub { "ql-subs" } else { "ql-audio" }) {
            m.picking.set(if m.picking.get() == Some(kind) { None } else { Some(kind) });
        }
        if m.picking.get() == Some(kind) {
            track_menu(ui, r, p, kind, &tracks, &m.picking);
        }
        right -= 38.0;
    }
    right -= 4.0;
    let len = ui.painter().text(Pos2::new(right, row.center().y), Align2::RIGHT_CENTER, dur.map(clock).unwrap_or_default(), font, QL_SMALL);
    let seek_r = Rect::from_min_max(Pos2::new(now.right() + 14.0, row.top()), Pos2::new(len.left() - 14.0, row.bottom()));
    if let Some(d) = dur
        && seek_r.width() > 20.0
    {
        let (r, at) = bar(ui, seek_r, "ql-seek", (pos / d) as f32);
        if let Some(hover) = r.hover_pos() {
            let f = ((hover.x - seek_r.left()) / seek_r.width()).clamp(0.0, 1.0);
            r.clone().on_hover_text_at_pointer(clock(f64::from(f) * d));
        }
        if let Some(f) = at {
            let t = f64::from(f) * d;
            if r.drag_stopped() || r.clicked() {
                p.seek_exact(t);
                m.seeking.set(None);
            } else {
                // while dragging: keyframes, quick
                if m.seeking.get().is_none_or(|s| (s - t).abs() > 0.2) {
                    p.seek_to(t);
                }
                m.seeking.set(Some(t));
            }
        }
    }
    // the clock moves even when no frame comes (a song)
    if !paused {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }
    fullscreen
}

fn archive_look(ui: &mut egui::Ui, body: Rect, a: &ArchiveLook, entry: Option<&Entry>) -> bool {
    let mut clicked = false;
    let w = body.width().min(640.0);
    let area = Rect::from_min_size(Pos2::new(body.center().x - w / 2.0, body.top() + 8.0), Vec2::new(w, body.height() - 16.0));
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(egui::Layout::top_down(egui::Align::Min)));
    egui::Frame::NONE.fill(QL_PRE).stroke(Stroke::new(1.0, QL_BORDER)).corner_radius(CornerRadius::same(10)).inner_margin(egui::Margin::same(14)).show(
        &mut ui,
        |ui| {
            ui.set_width(w - 28.0);
            ui.horizontal(|ui| {
                let glyph = entry.map(crate::icons::glyph).unwrap_or("@archive");
                ui.label(egui::RichText::new(glyph).font(icon_font(30.0)).color(QL_ICON));
                ui.vertical(|ui| {
                    let name = entry.map(|e| e.name.clone()).unwrap_or_default();
                    ui.label(egui::RichText::new(name).font(FontId::new(14.0, FontFamily::Name("bold".into()))).color(QL_TEXT));
                    let (files, dirs, bytes) = a.totals;
                    let sum = format!(
                        "{} · {} · {}",
                        crate::app::plural(files as usize, "file", "files"),
                        crate::app::plural(dirs as usize, "folder", "folders"),
                        trf("{} unpacked", &[&crate::fsx::human(bytes)])
                    );
                    ui.label(egui::RichText::new(sum).size(12.0).color(QL_SMALL));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = tr("Open as folder");
                    let g = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(13.0), Color32::WHITE);
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(g.size().x + 44.0, 30.0), Sense::click());
                    let fill = if resp.hovered() { Color32::from_rgb(0x4c, 0x8d, 0xf6) } else { Color32::from_rgb(0x3b, 0x7d, 0xed) };
                    ui.painter().rect_filled(r, CornerRadius::same(7), fill);
                    crate::widgets::glyph(ui.painter(), r.left_center() + Vec2::new(16.0, 0.0), 14.0, "@forward", Color32::WHITE);
                    ui.painter().galley(Pos2::new(r.left() + 30.0, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
                    if resp.clicked() {
                        clicked = true;
                    }
                });
            });
            ui.add_space(8.0);
            egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                for e in &a.rows {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(crate::icons::glyph(e)).font(icon_font(15.0)).color(QL_ICON));
                        ui.label(egui::RichText::new(&e.name).size(13.0).color(QL_TEXT));
                        if !e.is_dir_like() {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(egui::RichText::new(crate::fsx::human(e.size)).size(12.0).color(QL_SMALL));
                            });
                        }
                    });
                }
                if a.more > 0 {
                    ui.label(egui::RichText::new(trf("{} more", &[&crate::fsx::human_count(a.more as u64)])).size(12.0).color(QL_SMALL));
                }
            });
        },
    );
    clicked
}

/// An archive's look: its items read like a folder's.
fn load_archive(path: &Path) -> Loaded {
    let ms = match crate::arcfs::members_of(path) {
        Ok(m) => m,
        Err(e) => return Loaded::Nothing(e),
    };
    let mut rows = crate::arcfs::children(&ms, "", path);
    rows.sort_by(|a, b| b.is_dir_like().cmp(&a.is_dir_like()).then_with(|| crate::fsx::natural_cmp(&a.name, &b.name)));
    let more = rows.len().saturating_sub(400);
    rows.truncate(400);
    Loaded::Archive(ArchiveLook { rows, more, totals: crate::arcfs::usage(&ms, "") })
}

/// A file inside an archive: taken out to the cache and shown like a local one.
fn load_member(path: &Path, dark: bool) -> Loaded {
    let Some(e) = crate::arcfs::stat(path) else { return Loaded::Nothing(tr("Item not found in the archive").into()) };
    if e.is_dir_like() {
        let l = crate::fsx::list(path);
        return match l.error {
            Some(err) => Loaded::Nothing(err),
            None => Loaded::Nothing(trf("Folder with {} items", &[&l.entries.len()])),
        };
    }
    // an archive inside another one is a file like any other (rynas's)
    if e.size > 256 << 20 || crate::arcfs::format(&e.name).is_some() {
        return Loaded::Nothing(format!("{} · {}", crate::fsx::human(e.size), crate::open::mime_of(path, false)));
    }
    match crate::arcfs::fetch(path, 256 << 20) {
        Ok(local) => load(&local, dark),
        Err(err) => Loaded::Nothing(crate::vfs::describe(&err)),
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
    if !e.is_dir_like() && crate::arcfs::format(&name).is_some() && e.size <= 256 << 20 {
        return load_archive(path);
    }
    if e.is_dir_like() {
        let l = crate::vfs::list(path);
        return match l.error {
            Some(err) => Loaded::Nothing(err),
            None => Loaded::Nothing(trf("Folder with {} items", &[&l.entries.len()])),
        };
    }
    if crate::stream::streams(path) && crate::mpv::available() {
        // played where it is, as by the external players
        return match crate::stream::serve(path) {
            Ok(url) => Loaded::Media(url, song_facts(path, &name)),
            Err(err) => Loaded::Nothing(crate::vfs::describe(&err)),
        };
    }
    if crate::icons::is_image(&name) || crate::pdf::is_pdf(&name) && crate::pdf::available() {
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
    if crate::arcfs::inside(path) {
        return load_member(path, dark);
    }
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
    if crate::arcfs::format(&name).is_some() {
        return load_archive(path);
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
    if crate::media::is_av(&crate::fsx::ext(&name)) && crate::mpv::available() {
        return Loaded::Media(path.to_string_lossy().into_owned(), song_facts(path, &name));
    }
    if crate::pdf::is_pdf(&name)
        && crate::pdf::available()
        && let Some(sizes) = crate::pdf::pages(path)
    {
        return Loaded::Pdf(path.to_path_buf(), sizes);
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

/// What is shown under a song's icon (a video shows itself): its tags and format.
fn song_facts(path: &Path, name: &str) -> String {
    if crate::icons::is_video(name) {
        return String::new();
    }
    crate::media::describe(path).into_iter().map(|(k, v)| format!("{}: {v}", tr(&k))).collect::<Vec<_>>().join("\n")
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
            out.push(vec![(Color32::PLACEHOLDER, line.trim_end_matches(['\n', '\r']).to_string())]);
            continue;
        }
        match h.highlight_line(line, ss) {
            Ok(ranges) => out.push(
                ranges
                    .into_iter()
                    .map(|(st, s)| (Color32::from_rgb(st.foreground.r, st.foreground.g, st.foreground.b), s.trim_end_matches(['\n', '\r']).to_string()))
                    .collect(),
            ),
            Err(_) => out.push(vec![(Color32::PLACEHOLDER, line.trim_end().to_string())]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_copies_the_text_without_numbers() {
        let lines: Vec<Line> = vec![vec![(Color32::RED, "fn ".into()), (Color32::BLUE, "main()".into())], vec![(Color32::PLACEHOLDER, "\tx = 1;".into())]];
        let mut pv = Preview {
            path: PathBuf::new(),
            content: Content::Text { lines, truncated: false },
            rx: None,
            view: Default::default(),
            entry: None,
            place: None,
            looked: true,
            sel: None,
            dragging: false,
        };
        assert_eq!(pv.selected_text(), None);
        pv.sel = Some(((1, 3), (0, 3)));
        assert_eq!(pv.selected_text().as_deref(), Some("main()\n\tx "));
        pv.select_all();
        assert_eq!(pv.selected_text().as_deref(), Some("fn main()\n\tx = 1;"));
        assert_eq!(word_at("let foo_bar = 1", 6), (4, 11));
        assert_eq!(word_at("a = b", 2), (2, 3));
        assert_eq!(word_at("abc", 3), (0, 3));
    }
}
