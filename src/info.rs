//! The info panel (Ctrl+I): what the item under the cursor is, its size (a folder's
//! on request), dates, permissions, owner, MIME type, media data and checksums.

use crate::app::App;
use crate::egui::{self, RichText, Vec2};
use crate::fsx::{self, Entry};
use crate::i18n::{tr, trf};
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

/// The checksum algorithms, as rynas offers them (and all four in one reading).
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Algo {
    #[default]
    Sha256,
    Sha1,
    Md5,
    Xxh128,
    All,
}

impl Algo {
    const LIST: [Algo; 5] = [Algo::Sha256, Algo::Sha1, Algo::Md5, Algo::Xxh128, Algo::All];

    fn label(self) -> &'static str {
        match self {
            Algo::Sha256 => "SHA-256",
            Algo::Sha1 => "SHA-1",
            Algo::Md5 => "MD5",
            Algo::Xxh128 => "XXH128",
            Algo::All => tr("All four"),
        }
    }
}

enum SumMsg {
    /// the part of the file read
    Progress(f32),
    Sum(String, String),
    Failed(String),
    Done,
}

/// What a pasted checksum says against the ones computed: `None` when nothing is pasted,
/// else whether it matches and which algorithm. "hash  name", as the *sum tools print it:
/// the first word counts.
pub fn verdict(pasted: &str, sums: &[(String, String)]) -> Option<Result<String, ()>> {
    let v = pasted.split_whitespace().next()?.to_ascii_lowercase();
    Some(sums.iter().find(|(_, h)| *h == v).map(|(a, _)| a.clone()).ok_or(()))
}

#[derive(Default)]
pub struct InfoState {
    pub path: Option<PathBuf>,
    pub facts: Option<crate::media::Facts>,
    facts_rx: Option<Receiver<crate::media::Facts>>,
    pub dir_size: Option<(u64, u64, bool)>,
    size_rx: Option<Receiver<(u64, u64, bool)>>,
    pub sums: Vec<(String, String)>,
    sums_rx: Option<Receiver<SumMsg>>,
    pub sums_busy: bool,
    sum_pct: f32,
    sum_error: Option<String>,
    /// the algorithm last chosen, for the next file too
    pub sum_algo: Algo,
    /// a checksum pasted to compare
    pub sum_cmp: String,
    /// the checksums computed, by file (path, size, date) and algorithm, while the file
    /// does not change
    sum_cache: std::collections::HashMap<String, Vec<(String, String)>>,
    sum_key: String,
    pub mime: String,
    pub sel_key: u64,
    /// a bigger picture than the thumbnail, for a wide panel (asked once per file)
    big: Option<egui::TextureHandle>,
    big_rx: Option<Receiver<Option<egui::ColorImage>>>,
    big_asked: bool,
    /// the video or song played in the panel, and the address of a server's file on its way
    pub player: Option<crate::mpv::Player>,
    player_rx: Option<Receiver<Result<String, String>>>,
    player_error: Option<String>,
    seeking: Option<f64>,
    /// the labels, tags, rating and comment of the item shown, read once (marks.rs)
    pub marks: Option<(PathBuf, crate::marks::Marks)>,
}

impl InfoState {
    pub fn poll(&mut self) {
        if let Some(rx) = &self.facts_rx
            && let Ok(f) = rx.try_recv()
        {
            self.facts = Some(f);
            self.facts_rx = None;
        }
        if let Some(rx) = &self.size_rx {
            while let Ok(s) = rx.try_recv() {
                self.dir_size = Some(s);
                if s.2 {
                    self.size_rx = None;
                    break;
                }
            }
        }
        if let Some(rx) = &self.sums_rx {
            let mut done = false;
            while let Ok(m) = rx.try_recv() {
                match m {
                    SumMsg::Progress(p) => self.sum_pct = p,
                    SumMsg::Sum(a, h) => self.sums.push((a, h)),
                    SumMsg::Failed(e) => {
                        self.sums.clear();
                        self.sum_error = Some(e);
                    }
                    SumMsg::Done => done = true,
                }
            }
            if done {
                self.sums_busy = false;
                self.sums_rx = None;
                if self.sum_error.is_none() && !self.sums.is_empty() {
                    if self.sum_cache.len() > 200 {
                        self.sum_cache.clear();
                    }
                    self.sum_cache.insert(self.sum_key.clone(), self.sums.clone());
                }
            }
        }
    }

    fn select(&mut self, e: &Entry, ctx: &egui::Context) {
        if self.path.as_ref() == Some(&e.path) {
            return;
        }
        let (algo, cache) = (self.sum_algo, std::mem::take(&mut self.sum_cache));
        *self = InfoState { path: Some(e.path.clone()), sum_algo: algo, sum_cache: cache, ..Default::default() };
        self.show_known(e);
        self.mime = crate::open::mime_of(&e.path, e.is_dir_like());
        // inside an archive there is no file to read: nothing to tell
        if !e.is_dir_like()
            && !crate::arcfs::inside(&e.path)
            && (self.mime.starts_with("image/") || self.mime.starts_with("video/") || self.mime.starts_with("audio/"))
        {
            let (tx, rx) = channel();
            let p = e.path.clone();
            let c = ctx.clone();
            std::thread::spawn(move || {
                let _ = tx.send(crate::media::describe(&p));
                c.request_repaint();
            });
            self.facts_rx = Some(rx);
        }
    }

    pub fn compute_size(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let mut bytes = 0u64;
            let mut files = 0u64;
            let mut seen = std::collections::HashSet::new();
            let mut stack = paths;
            let mut last = std::time::Instant::now();
            while let Some(p) = stack.pop() {
                if crate::vfs::is_remote(&p) || crate::arcfs::inside(&p) {
                    // a server's folder (or an archive's): listed, its files counted from the listing
                    for e in crate::vfs::list(&p).entries {
                        if e.kind == fsx::Kind::Dir && !e.link_dir {
                            stack.push(e.path);
                        } else if e.kind != fsx::Kind::Dir {
                            files += 1;
                            bytes += e.size;
                        }
                    }
                    if last.elapsed().as_millis() > 200 {
                        if tx.send((bytes, files, false)).is_err() {
                            return;
                        }
                        c.request_repaint();
                        last = std::time::Instant::now();
                    }
                    continue;
                }
                let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
                use std::os::unix::fs::MetadataExt;
                if m.is_dir() {
                    if let Ok(rd) = std::fs::read_dir(&p) {
                        stack.extend(rd.flatten().map(|e| e.path()));
                    }
                } else {
                    files += 1;
                    if m.nlink() <= 1 || seen.insert((m.dev(), m.ino())) {
                        bytes += m.len();
                    }
                }
                if last.elapsed().as_millis() > 200 {
                    if tx.send((bytes, files, false)).is_err() {
                        // nobody waits for it any more: another item is shown
                        return;
                    }
                    c.request_repaint();
                    last = std::time::Instant::now();
                }
            }
            let _ = tx.send((bytes, files, true));
            c.request_repaint();
        });
        self.size_rx = Some(rx);
        self.dir_size = Some((0, 0, false));
    }

    fn key_of(e: &Entry, algo: Algo) -> String {
        format!("{}\n{}\n{}\n{:?}", e.path.display(), e.size, e.mtime, algo)
    }

    /// The checksums of the file for the algorithm chosen, when they were computed already.
    fn show_known(&mut self, e: &Entry) {
        self.sum_key = Self::key_of(e, self.sum_algo);
        self.sums = self.sum_cache.get(&self.sum_key).cloned().unwrap_or_default();
    }

    /// Another algorithm: a run under way stops, a checksum known is shown.
    pub fn set_algo(&mut self, algo: Algo, e: &Entry) {
        self.sum_algo = algo;
        self.stop_sums();
        self.show_known(e);
    }

    pub fn stop_sums(&mut self) {
        // the thread stops at its next report, nobody hearing it
        self.sums_rx = None;
        self.sums_busy = false;
        self.sum_error = None;
    }

    pub fn compute_sums(&mut self, e: &Entry, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let c = ctx.clone();
        let algo = self.sum_algo;
        self.sum_key = Self::key_of(e, algo);
        self.sums.clear();
        self.sum_error = None;
        self.sum_pct = 0.0;
        self.sums_busy = true;
        let (path, size) = (e.path.clone(), e.size);
        std::thread::spawn(move || {
            use sha1::Digest as _;
            let opened: std::io::Result<Box<dyn Read + Send>> = match crate::vfs::split(&path) {
                Some((id, parts)) => crate::vfs::connect(&id).and_then(|fs| fs.reader(&parts)).map(|r| Box::new(r) as Box<dyn Read + Send>),
                None => std::fs::File::open(&path).map(|f| Box::new(f) as Box<dyn Read + Send>),
            };
            let mut f = match opened {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx.send(SumMsg::Failed(crate::vfs::describe(&e)));
                    let _ = tx.send(SumMsg::Done);
                    c.request_repaint();
                    return;
                }
            };
            let on = |a: Algo| algo == a || algo == Algo::All;
            let mut s256 = on(Algo::Sha256).then(sha2::Sha256::new);
            let mut s1 = on(Algo::Sha1).then(sha1::Sha1::new);
            let mut m5 = on(Algo::Md5).then(md5::Md5::new);
            let mut x = on(Algo::Xxh128).then(xxhash_rust::xxh3::Xxh3::new);
            let mut buf = vec![0u8; 1 << 20];
            let mut done = 0u64;
            let mut last = std::time::Instant::now();
            loop {
                let n = match f.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        // a file read halfway has no checksum
                        let _ = tx.send(SumMsg::Failed(fsx::describe(&e)));
                        let _ = tx.send(SumMsg::Done);
                        c.request_repaint();
                        return;
                    }
                };
                let b = &buf[..n];
                if let Some(h) = &mut s256 {
                    h.update(b);
                }
                if let Some(h) = &mut s1 {
                    h.update(b);
                }
                if let Some(h) = &mut m5 {
                    h.update(b);
                }
                if let Some(h) = &mut x {
                    h.update(b);
                }
                done += n as u64;
                if last.elapsed().as_millis() > 100 {
                    last = std::time::Instant::now();
                    // nobody listens any more (another file, another algorithm, stopped)
                    if tx.send(SumMsg::Progress(if size == 0 { 0.0 } else { (done as f32 / size as f32).min(1.0) })).is_err() {
                        return;
                    }
                    c.request_repaint();
                }
            }
            let hex = |b: &[u8]| b.iter().map(|v| format!("{v:02x}")).collect::<String>();
            if let Some(h) = s256 {
                let _ = tx.send(SumMsg::Sum("SHA-256".into(), hex(&h.finalize())));
            }
            if let Some(h) = s1 {
                let _ = tx.send(SumMsg::Sum("SHA-1".into(), hex(&h.finalize())));
            }
            if let Some(h) = m5 {
                let _ = tx.send(SumMsg::Sum("MD5".into(), hex(&h.finalize())));
            }
            if let Some(h) = x {
                let _ = tx.send(SumMsg::Sum("XXH128".into(), format!("{:032x}", h.digest128())));
            }
            let _ = tx.send(SumMsg::Done);
            c.request_repaint();
        });
        self.sums_rx = Some(rx);
    }
}

/// What a total size computed for a selection belongs to: the selected paths, hashed.
pub fn selection_key(p: &crate::pane::Pane) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut v: Vec<&PathBuf> = p.selected.iter().collect();
    v.sort();
    v.hash(&mut h);
    h.finish()
}

impl App {
    pub fn draw_info(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let ctx = ui.ctx().clone();
        let p = self.pane();
        let multi = p.selected.len() > 1;
        let (sel_n, sel_bytes) = if multi { p.selection_summary() } else { (0, 0) };
        let sel_key: u64 = if multi { selection_key(p) } else { 0 };
        let entry = if !multi { p.cursor_entry().cloned() } else { None };
        let mut copied = false;
        let mut act = None;
        // the quick look plays on its own
        if self.preview.is_some() {
            self.info.player = None;
        }
        let most = (ctx.content_rect().width() * 0.5).max(500.0);
        let resp = egui::Panel::right("info")
            .resizable(true)
            .default_size(290.0)
            .size_range(200.0..=most)
            .frame(egui::Frame::NONE.fill(pal.surface).inner_margin(egui::Margin::same(16)))
            .show(ui, |ui| {
                // rynas's `.info`: the surface, a line on its left
                let edge = ui.max_rect().expand(16.0);
                ui.painter().vline(edge.left() + 0.5, edge.y_range(), egui::Stroke::new(1.0, pal.border));
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    if multi {
                        ui.label(RichText::new(trf("{} items selected", &[&sel_n])).font(crate::widgets::bold(14.7)).color(pal.text));
                        ui.label(trf("Files: {}", &[&fsx::human(sel_bytes)]));
                        ui.add_space(6.0);
                        match self.info.dir_size {
                            // the total belongs to this very selection
                            Some((b, f, done)) if self.info.path.is_none() && self.info.sel_key == sel_key => {
                                ui.label(trf("In total: {} in {} files{}", &[&fsx::human(b), &fsx::human_count(f), &if done { "" } else { "…" }]));
                            }
                            _ => {
                                if crate::widgets::btn(ui, &pal, Some("@drive"), tr("Calculate the total size"), crate::widgets::Btn::Normal, true, true)
                                    .clicked()
                                {
                                    self.info.path = None;
                                    self.info.sel_key = sel_key;
                                    let paths: Vec<PathBuf> = self.pane().targets();
                                    self.info.compute_size(paths, &ctx);
                                }
                            }
                        }
                        return;
                    }
                    let Some(e) = entry else {
                        ui.label(RichText::new(tr("Nothing selected")).color(pal.subtle));
                        return;
                    };
                    self.info.select(&e, &ctx);
                    // a large icon, the thumbnail, a bigger picture or the video playing
                    let tint = crate::icons::tint(&e);
                    let color = if self.cfg.colors { pal.tint(tint) } else { pal.text };
                    let mut pick = None;
                    let width = ui.available_width();
                    self.media_poll(&e, &ctx, width);
                    let thumb = if self.cfg.thumbnails && crate::thumbs::can_thumb(&e.name) { self.thumbs.get(&e.path, e.mtime).cloned() } else { None };
                    let picture = self.info.big.clone().or(thumb);
                    // the box follows the picture's shape (`.preview-box`, 170 px without one)
                    let aspect = match self.info.player.as_ref().and_then(|p| p.video_size()) {
                        Some((w, h)) => Some((w / h) as f32),
                        None => picture.as_ref().map(|t| t.aspect_ratio()),
                    };
                    let height = match aspect {
                        Some(a) if a > 0.0 => ((width - 16.0) / a + 16.0).clamp(120.0, (width * 1.25).min(ctx.content_rect().height() * 0.6)),
                        _ => 170.0,
                    };
                    // the box (`.preview-box`): on the page's background, a border, 10 px corners;
                    // a folder's opens the icon picker (`.preview-box.pick`)
                    let pickable = e.is_dir_like() && e.trash.is_none() && !crate::arcfs::inside(&e.path);
                    let (boxed, br) = ui.allocate_exact_size(Vec2::new(width, height), if pickable { egui::Sense::click() } else { egui::Sense::hover() });
                    let stroke = if pickable && br.hovered() { pal.accent } else { pal.border };
                    ui.painter().rect(boxed, egui::CornerRadius::same(10), pal.bg, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
                    let inner = boxed.shrink(8.0);
                    let fit = |s: Vec2| egui::Rect::from_center_size(inner.center(), s * (inner.width() / s.x).min(inner.height() / s.y));
                    let video = self.info.player.as_ref().and_then(|p| p.video_size());
                    if let (Some(p), Some((w, h))) = (&self.info.player, video) {
                        let r = fit(Vec2::new(w as f32, h as f32));
                        ui.painter().rect_filled(r, egui::CornerRadius::ZERO, egui::Color32::BLACK);
                        p.paint(ui.painter(), r);
                    } else if let Some(tex) = &picture {
                        let r = fit(tex.resolution_vec2());
                        ui.painter().image(tex.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
                    } else {
                        let ic = crate::icons::icon_color(&e, color, &pal);
                        ui.painter().text(boxed.center(), egui::Align2::CENTER_CENTER, crate::icons::glyph(&e), crate::widgets::icons(64.0), ic);
                    }
                    if let Some(p) = &self.info.player
                        && video.is_none()
                    {
                        // a song (or a video still opening): mpv's render side on one pixel
                        p.paint(ui.painter(), egui::Rect::from_min_size(boxed.min, Vec2::splat(1.0)));
                    }
                    // ▶ over a video or a song that can play here
                    let playable = !e.is_dir_like() && crate::media::is_av(&fsx::ext(&e.name)) && !crate::arcfs::inside(&e.path) && crate::mpv::available();
                    if playable && self.info.player.is_none() && self.info.player_rx.is_none() {
                        let pr = egui::Rect::from_center_size(boxed.center(), Vec2::splat(46.0));
                        let r = ui.interact(pr, ui.scope_id().with("info-play"), egui::Sense::click()).on_hover_text(tr("Play here"));
                        ui.painter().circle_filled(pr.center(), 23.0, egui::Color32::from_black_alpha(if r.hovered() { 200 } else { 150 }));
                        crate::widgets::glyph(ui.painter(), pr.center() + Vec2::new(2.0, 0.0), 20.0, "@play", egui::Color32::WHITE);
                        if r.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if r.clicked() {
                            self.info_play(&e, &ctx);
                        }
                    } else if self.info.player_rx.is_some() {
                        ui.put(egui::Rect::from_center_size(boxed.center(), Vec2::splat(22.0)), egui::Spinner::new());
                    }
                    if self.info.player.is_some() {
                        ui.add_space(6.0);
                        self.info_controls(ui);
                    }
                    if let Some(err) = &self.info.player_error {
                        ui.label(RichText::new(err).size(12.0).color(pal.crit));
                    }
                    if pickable {
                        if br.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        if br.on_hover_text(tr("Change icon")).clicked() {
                            pick = Some((e.path.clone(), boxed));
                        }
                    }
                    ui.add_space(14.0);
                    ui.add(egui::Label::new(RichText::new(&e.name).font(crate::widgets::bold(14.7)).color(pal.text)).wrap());
                    ui.add_space(2.0);
                    ui.label(RichText::new(crate::icons::kind_label(&e)).size(12.0).color(pal.muted));
                    if let Some((path, anchor)) = pick {
                        self.pick_icon(path, anchor);
                    }
                    ui.add_space(14.0);
                    let mut rows: Vec<(String, String)> = Vec::new();
                    if e.is_dir_like() {
                        if let Some((b, f, done)) = self.info.dir_size {
                            rows.push((tr("Size").into(), trf("{} · {} files{}", &[&fsx::human(b), &fsx::human_count(f), &if done { "" } else { "…" }])))
                        }
                    } else {
                        rows.push((tr("Size").into(), trf("{} ({} bytes)", &[&fsx::human(e.size), &fsx::human_count(e.size)])));
                    }
                    if let Some(t) = &e.trash {
                        rows.push((tr("Deleted").into(), t.deleted.clone()));
                        rows.push((tr("From").into(), t.original.display().to_string()));
                    }
                    rows.push((tr("Modified").into(), fsx::iso_date(e.mtime)));
                    if let Ok(m) = std::fs::symlink_metadata(&e.path) {
                        use std::os::unix::fs::MetadataExt;
                        rows.push((tr("Accessed").into(), fsx::iso_date(m.atime())));
                        if let Ok(c) = m.created()
                            && let Ok(d) = c.duration_since(std::time::UNIX_EPOCH)
                        {
                            rows.push((tr("Created").into(), fsx::iso_date(d.as_secs() as i64)));
                        }
                    }
                    rows.push((tr("Permissions").into(), format!("{}  {:04o}", fsx::mode_string(e.kind, e.mode), e.mode & 0o7777)));
                    if let Some((archive, _)) = crate::arcfs::archive_of(&e.path).filter(|(_, inner)| !inner.is_empty()) {
                        // rynas's facts of an item inside an archive: no owner, the archive
                        rows.push((tr("Owner").into(), "—".into()));
                        rows.push((tr("Archive").into(), archive.file_name().unwrap_or_default().to_string_lossy().into_owned()));
                    } else if crate::vfs::is_remote(&e.path) {
                        rows.push((tr("Server").into(), crate::vfs::conn_name(&e.path).unwrap_or_default()));
                    } else {
                        rows.push((tr("Owner").into(), format!("{} : {}", fsx::user_name(e.uid), fsx::group_name(e.gid))));
                    }
                    if let Some(t) = &e.link_target {
                        rows.push((tr("Link to").into(), t.clone()));
                    }
                    rows.push((tr("Type").into(), self.info.mime.clone()));
                    if let Some(facts) = &self.info.facts {
                        // the media facts are named in English (their keys): translated here
                        rows.extend(facts.iter().map(|(k, v)| (tr(k).to_string(), v.clone())));
                    }
                    facts(ui, &pal, &rows);
                    if crate::marks::markable(&e) {
                        self.draw_marks(ui, &e);
                    }
                    ui.add_space(14.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                        if e.is_dir_like()
                            && self.info.dir_size.is_none()
                            && crate::widgets::btn(ui, &pal, Some("@drive"), tr("Calculate size"), crate::widgets::Btn::Normal, true, true).clicked()
                        {
                            self.info.compute_size(vec![e.path.clone()], &ctx);
                        }
                        // named for what it does with this file: plays it, shows the picture, or a preview
                        let (look_g, look_l) = if crate::media::is_av(&fsx::ext(&e.name)) {
                            ("@play", tr("Play"))
                        } else if crate::icons::is_image(&e.name) {
                            ("@eye", tr("View"))
                        } else {
                            ("@eye", tr("Preview"))
                        };
                        if !e.is_dir_like()
                            && crate::widgets::btn(ui, &pal, Some(look_g), look_l, crate::widgets::Btn::Normal, true, true)
                                .on_hover_text(tr("Space"))
                                .clicked()
                        {
                            act = Some(InfoAct::Preview(e.path.clone()));
                        }
                        if crate::widgets::btn(ui, &pal, Some("@external"), tr("Open"), crate::widgets::Btn::Normal, true, true).clicked() {
                            act = Some(InfoAct::Open(e.path.clone()));
                        }
                        if editable(&e) && crate::widgets::btn(ui, &pal, Some("@rename"), tr("Edit"), crate::widgets::Btn::Normal, true, true).clicked() {
                            act = Some(InfoAct::Edit(e.path.clone()));
                        }
                        if crate::widgets::btn(ui, &pal, Some("@link"), tr("Copy path"), crate::widgets::Btn::Normal, true, true).clicked() {
                            crate::clip::copy_text(&ctx, crate::vfs::display(&e.path));
                            copied = true;
                        }
                    });
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(if crate::vfs::is_remote(&e.path) { crate::vfs::display(&e.path) } else { fsx::tilde(&e.path) })
                                .size(11.5)
                                .color(pal.subtle),
                        )
                        .wrap(),
                    );
                    if !e.is_dir_like() && e.kind == fsx::Kind::File && !crate::arcfs::inside(&e.path) {
                        self.draw_checksum(ui, &e);
                    }
                    let _ = Vec2::ZERO;
                });
            });
        self.info_width = resp.response.rect.width();
        match act {
            Some(InfoAct::Preview(p)) => {
                self.info.player = None;
                self.preview = Some(crate::preview::Preview::open(p, self.pal.dark, &ctx));
            }
            Some(InfoAct::Open(p)) => {
                if self.pane().entries.iter().any(|e| e.path == p && e.is_dir_like()) {
                    self.open_path(&p);
                } else {
                    self.open_previewed(p);
                }
            }
            Some(InfoAct::Edit(p)) => self.edit_file(p),
            None => {}
        }
        if copied {
            self.toast(trf("Copied {} as text", &[&crate::app::plural(1, "path", "paths")]), false);
        }
    }
}

/// The facts of the info panel (`.facts`: 12.5 px, the name faint on the left, the value
/// on the right, 6 px between rows).
fn facts(ui: &mut egui::Ui, pal: &crate::theme::Palette, rows: &[(String, String)]) {
    let w = ui.available_width();
    let key_w = rows
        .iter()
        .map(|(k, _)| ui.painter().layout_no_wrap(k.clone(), egui::FontId::proportional(12.5), pal.subtle).size().x)
        .fold(0.0, f32::max)
        .min(w * 0.45);
    for (k, v) in rows {
        let vw = (w - key_w - 12.0).max(40.0);
        let mut job = egui::text::LayoutJob::simple(v.clone(), egui::FontId::proportional(12.5), pal.text, vw);
        job.halign = egui::Align::RIGHT;
        let vg = ui.painter().layout_job(job);
        let kg = ui.painter().layout_no_wrap(k.clone(), egui::FontId::proportional(12.5), pal.subtle);
        let h = vg.size().y.max(kg.size().y);
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::hover());
        ui.painter().galley(r.left_top(), kg, pal.subtle);
        ui.painter().galley(egui::pos2(r.right(), r.top()), vg, pal.text);
        ui.add_space(6.0);
    }
}

impl App {
    /// The rating (stars to click), the tags (Edit opens the tags dialog) and the comment of
    /// a local item, in the facts' style; read once for each item.
    fn draw_marks(&mut self, ui: &mut egui::Ui, e: &Entry) {
        let pal = self.pal;
        if self.info.marks.as_ref().is_none_or(|(p, _)| p != &e.path) {
            self.info.marks = Some((e.path.clone(), self.marks_of(&e.path)));
        }
        let Some((_, m)) = self.info.marks.clone() else { return };
        let w = ui.available_width();
        let key = |ui: &mut egui::Ui, r: egui::Rect, text: &str| {
            ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(12.5), pal.subtle);
        };
        // the rating: the stars on the right
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, 18.0), egui::Sense::hover());
        key(ui, r, tr("Rating"));
        let stars = egui::Rect::from_min_max(egui::pos2(r.right() - 90.0, r.top()), r.right_bottom());
        let picked = ui.scope_builder(egui::UiBuilder::new().max_rect(stars), |ui| crate::marks::stars(ui, &pal, m.rating, true)).inner;
        if let Some(n) = picked {
            let p = e.path.clone();
            self.change_marks(&[p], |m| m.rating = n * 2);
        }
        ui.add_space(6.0);
        // the tags: Edit on the right, the tags under it
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, 18.0), egui::Sense::hover());
        key(ui, r, tr("Tags"));
        let edit = ui.scope_builder(egui::UiBuilder::new().max_rect(r).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
            crate::widgets::link(ui, &pal, if m.tags.is_empty() { tr("Add…") } else { tr("Edit…") }).clicked()
        });
        if edit.inner {
            // the dialog acts on the item shown here
            let path = e.path.clone();
            let p = self.pane_mut();
            if !p.selected.contains(&path) {
                p.selected.clear();
            }
            self.edit_tags();
        }
        if !m.tags.is_empty() {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                for t in &m.tags {
                    crate::marks::tag_chip(ui, &pal, t, false, false);
                }
            });
        }
        ui.add_space(6.0);
        if !m.comment.is_empty() {
            facts(ui, &pal, &[(tr("Comment").into(), m.comment.clone())]);
        }
    }

    /// rynas's checksum box: the algorithm and Compute, a bar while the file is read, then
    /// the checksum (a click copies it) and a field to paste another one and compare.
    fn draw_checksum(&mut self, ui: &mut egui::Ui, e: &Entry) {
        let pal = self.pal;
        let ctx = ui.ctx().clone();
        ui.add_space(8.0);
        let y = ui.cursor().top();
        ui.painter().hline(ui.max_rect().x_range(), y, egui::Stroke::new(1.0, pal.border));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("Checksum")).color(pal.subtle).size(12.5));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.info.sums_busy
                    && self.info.sums.is_empty()
                    && crate::widgets::btn(ui, &pal, None, tr("Compute"), crate::widgets::Btn::Normal, true, true).clicked()
                {
                    self.info.compute_sums(e, &ctx);
                }
                let mut algo = self.info.sum_algo;
                egui::ComboBox::from_id_salt("sum-algo").selected_text(algo.label()).width(96.0).show_ui(ui, |ui| {
                    for a in Algo::LIST {
                        ui.selectable_value(&mut algo, a, a.label());
                    }
                });
                if algo != self.info.sum_algo {
                    self.info.set_algo(algo, e);
                }
            });
        });
        if self.info.sums_busy {
            ui.horizontal(|ui| {
                let w = ui.available_width() - 30.0;
                ui.add(egui::ProgressBar::new(self.info.sum_pct).desired_width(w).desired_height(4.0).fill(pal.accent));
                if crate::ui::tool_button(ui, "@stop", tr("Cancel"), true, false, &pal).clicked() {
                    self.info.stop_sums();
                }
            });
        }
        if let Some(err) = &self.info.sum_error {
            ui.label(RichText::new(err).color(pal.crit).size(12.0));
        }
        if self.info.sums.is_empty() {
            return;
        }
        let many = self.info.sums.len() > 1;
        for (algo, sum) in self.info.sums.clone() {
            if many {
                ui.label(RichText::new(&algo).color(pal.subtle).size(11.5));
            }
            let r = egui::Frame::NONE
                .fill(pal.surface2)
                .stroke(egui::Stroke::new(1.0, pal.border))
                .corner_radius(7)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(egui::Label::new(RichText::new(&sum).monospace().size(11.0)).wrap().selectable(false));
                })
                .response
                .interact(egui::Sense::click())
                .on_hover_cursor(egui::CursorIcon::Copy)
                .on_hover_text(tr("Copy"));
            if r.hovered() {
                ui.painter().rect_stroke(r.rect, 7.0, egui::Stroke::new(1.0, pal.accent), egui::StrokeKind::Inside);
            }
            if r.clicked() {
                crate::clip::copy_text(&ctx, sum.clone());
                self.toast(trf("{} copied", &[&algo]), false);
            }
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.info.sum_cmp)
                .hint_text(tr("Paste a checksum to compare"))
                .font(egui::FontId::monospace(11.5))
                .desired_width(f32::INFINITY),
        );
        match verdict(&self.info.sum_cmp, &self.info.sums) {
            None => {}
            Some(Ok(algo)) => {
                let t = if many { trf("Match ({})", &[&algo]) } else { tr("Match").to_string() };
                ui.label(RichText::new(t).strong().color(pal.ok));
            }
            Some(Err(())) => {
                ui.label(RichText::new(tr("Different")).strong().color(pal.crit));
            }
        }
    }
}

/// The panel's buttons under the facts.
enum InfoAct {
    Preview(PathBuf),
    Open(PathBuf),
    Edit(PathBuf),
}

/// A file the editor opens: not a picture, a video, a song or an archive, not too big.
fn editable(e: &Entry) -> bool {
    e.kind == fsx::Kind::File
        && e.size <= crate::editor::MAX_SIZE
        && !crate::icons::is_image(&e.name)
        && !crate::media::is_av(&fsx::ext(&e.name))
        && crate::arcfs::format(&e.name).is_none()
        && !crate::arcfs::inside(&e.path)
}

impl App {
    /// The bigger picture and the player's address, when they come; the bigger picture asked
    /// for once the panel is wider than the thumbnail.
    fn media_poll(&mut self, e: &Entry, ctx: &egui::Context, width: f32) {
        if let Some(rx) = &self.info.big_rx
            && let Ok(img) = rx.try_recv()
        {
            self.info.big = img.map(|i| ctx.load_texture("info-big", i, egui::TextureOptions::LINEAR));
            self.info.big_rx = None;
        }
        if let Some(rx) = &self.info.player_rx
            && let Ok(r) = rx.try_recv()
        {
            self.info.player_rx = None;
            match r {
                Ok(url) => self.start_player(&url, ctx),
                Err(err) => self.info.player_error = Some(err),
            }
        }
        let want = width * ctx.pixels_per_point() > 300.0;
        if want
            && !self.info.big_asked
            && self.cfg.thumbnails
            && crate::thumbs::can_thumb(&e.name)
            && !crate::vfs::is_remote(&e.path)
            && !crate::arcfs::inside(&e.path)
        {
            self.info.big_asked = true;
            let (tx, rx) = channel();
            let (p, c) = (e.path.clone(), ctx.clone());
            std::thread::spawn(move || {
                let _ = tx.send(crate::thumbs::large(&p, 1024));
                c.request_repaint();
            });
            self.info.big_rx = Some(rx);
        }
        if let Some(p) = &self.info.player {
            p.drain();
            if !p.paused() {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
    }

    /// ▶: a local file plays at once, a server's from the stream's address (on a thread).
    fn info_play(&mut self, e: &Entry, ctx: &egui::Context) {
        self.info.player_error = None;
        if !crate::vfs::is_remote(&e.path) {
            let url = e.path.to_string_lossy().into_owned();
            self.start_player(&url, ctx);
            return;
        }
        let (tx, rx) = channel();
        let (p, c) = (e.path.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(crate::stream::serve(&p).map_err(|e| crate::vfs::describe(&e)));
            c.request_repaint();
        });
        self.info.player_rx = Some(rx);
    }

    fn start_player(&mut self, url: &str, ctx: &egui::Context) {
        match crate::mpv::Player::open(url, ctx, 100.0) {
            Some(p) => self.info.player = Some(p),
            None => self.info.player_error = Some(tr("This file cannot be played").into()),
        }
    }

    /// Under the picture: play/pause, the time, the seek bar, mute, stop.
    fn info_controls(&mut self, ui: &mut egui::Ui) {
        let pal = self.pal;
        let Some(p) = &self.info.player else { return };
        let mut stop = false;
        let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 26.0), egui::Sense::hover());
        let icon_btn = |ui: &mut egui::Ui, x: f32, glyph: &str, tip: &str, id: &str| -> bool {
            let r = egui::Rect::from_center_size(egui::pos2(x, row.center().y), Vec2::splat(24.0));
            let resp = ui.interact(r, ui.scope_id().with(id), egui::Sense::click()).on_hover_text(tip);
            if resp.hovered() {
                ui.painter().rect_filled(r, egui::CornerRadius::same(5), pal.surface3);
            }
            crate::widgets::glyph(ui.painter(), r.center(), 14.0, glyph, if resp.hovered() { pal.text } else { pal.muted });
            resp.clicked()
        };
        let paused = p.paused() || p.at_end();
        if icon_btn(ui, row.left() + 12.0, if paused { "@play" } else { "@pause" }, if paused { tr("Play") } else { tr("Pause") }, "info-pp") {
            p.toggle_pause();
        }
        if icon_btn(ui, row.right() - 12.0, "@stop", tr("Stop"), "info-stop") {
            stop = true;
        }
        let muted = p.muted();
        if icon_btn(ui, row.right() - 38.0, if muted { "@mute" } else { "@volume" }, if muted { tr("Sound on") } else { tr("Mute") }, "info-mute") {
            p.toggle_mute();
        }
        let font = crate::widgets::tnum(11.0);
        let pos = self.info.seeking.unwrap_or_else(|| p.position());
        let t = ui.painter().text(egui::pos2(row.left() + 30.0, row.center().y), egui::Align2::LEFT_CENTER, crate::preview::clock(pos), font, pal.muted);
        if let Some(d) = p.duration() {
            let r = egui::Rect::from_min_max(egui::pos2(t.right() + 10.0, row.top()), egui::pos2(row.right() - 56.0, row.bottom()));
            if r.width() > 20.0 {
                let (resp, at) = crate::preview::bar_in(ui, r, "info-seek", (pos / d) as f32, [pal.border_strong, pal.accent, pal.accent]);
                if let Some(h) = resp.hover_pos() {
                    let f = ((h.x - r.left()) / r.width()).clamp(0.0, 1.0);
                    resp.clone().on_hover_text_at_pointer(format!("{} / {}", crate::preview::clock(f64::from(f) * d), crate::preview::clock(d)));
                }
                if let Some(f) = at {
                    let to = f64::from(f) * d;
                    if resp.drag_stopped() || resp.clicked() {
                        p.seek_exact(to);
                        self.info.seeking = None;
                    } else {
                        if self.info.seeking.is_none_or(|s| (s - to).abs() > 0.2) {
                            p.seek_to(to);
                        }
                        self.info.seeking = Some(to);
                    }
                }
            }
        }
        if stop {
            self.info.player = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_checksum_is_compared() {
        let sums = vec![("SHA-256".to_string(), "ab12".to_string()), ("MD5".to_string(), "ff00".to_string())];
        assert_eq!(verdict("", &sums), None);
        assert_eq!(verdict("  AB12  file.iso", &sums), Some(Ok("SHA-256".to_string())));
        assert_eq!(verdict("ff00", &sums), Some(Ok("MD5".to_string())));
        assert_eq!(verdict("ff01", &sums), Some(Err(())));
    }
}
