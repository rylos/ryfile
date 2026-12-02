//! The info panel (Ctrl+I): what the item under the cursor is, its size (a folder's
//! on request), dates, permissions, owner, MIME type, media data and checksums.

use crate::app::App;
use crate::egui::{self, RichText, Vec2};
use crate::fsx::{self, Entry};
use crate::i18n::{tr, trf};
use std::io::Read;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

#[derive(Default)]
pub struct InfoState {
    pub path: Option<PathBuf>,
    pub facts: Option<crate::media::Facts>,
    facts_rx: Option<Receiver<crate::media::Facts>>,
    pub dir_size: Option<(u64, u64, bool)>,
    size_rx: Option<Receiver<(u64, u64, bool)>>,
    pub sums: Vec<(String, String)>,
    sums_rx: Option<Receiver<(String, String)>>,
    pub sums_busy: bool,
    pub mime: String,
    pub sel_key: u64,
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
            while let Ok(s) = rx.try_recv() {
                if s.0 == "done" {
                    self.sums_busy = false;
                } else {
                    self.sums.push(s);
                }
            }
        }
    }

    fn select(&mut self, e: &Entry, ctx: &egui::Context) {
        if self.path.as_ref() == Some(&e.path) {
            return;
        }
        *self = InfoState { path: Some(e.path.clone()), ..Default::default() };
        self.mime = crate::open::mime_of(&e.path, e.is_dir_like());
        if !e.is_dir_like() && !crate::vfs::is_remote(&e.path) && (self.mime.starts_with("image/") || self.mime.starts_with("video/") || self.mime.starts_with("audio/")) {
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
                if crate::vfs::is_remote(&p) {
                    // a server's folder: listed, its files counted from the listing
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

    pub fn compute_sums(&mut self, path: PathBuf, ctx: &egui::Context) {
        let (tx, rx) = channel();
        let c = ctx.clone();
        self.sums.clear();
        self.sums_busy = true;
        std::thread::spawn(move || {
            use sha1::Digest as _;
            let opened: std::io::Result<Box<dyn Read + Send>> = match crate::vfs::split(&path) {
                Some((id, parts)) => crate::vfs::connect(&id).and_then(|fs| fs.reader(&parts)).map(|r| Box::new(r) as Box<dyn Read + Send>),
                None => std::fs::File::open(&path).map(|f| Box::new(f) as Box<dyn Read + Send>),
            };
            let mut f = match opened {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx.send((tr("error").into(), crate::vfs::describe(&e)));
                    let _ = tx.send(("done".into(), String::new()));
                    return;
                }
            };
            let mut s256 = sha2::Sha256::new();
            let mut s1 = sha1::Sha1::new();
            let mut m5 = md5::Md5::new();
            let mut x = xxhash_rust::xxh3::Xxh3::new();
            let mut buf = vec![0u8; 1 << 20];
            loop {
                let n = match f.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        // a file read halfway has no checksum
                        let _ = tx.send((tr("error").into(), fsx::describe(&e)));
                        let _ = tx.send(("done".into(), String::new()));
                        c.request_repaint();
                        return;
                    }
                };
                s256.update(&buf[..n]);
                s1.update(&buf[..n]);
                m5.update(&buf[..n]);
                x.update(&buf[..n]);
            }
            let hex = |b: &[u8]| b.iter().map(|v| format!("{v:02x}")).collect::<String>();
            let _ = tx.send(("SHA-256".into(), hex(&s256.finalize())));
            let _ = tx.send(("SHA-1".into(), hex(&s1.finalize())));
            let _ = tx.send(("MD5".into(), hex(&m5.finalize())));
            let _ = tx.send(("XXH128".into(), format!("{:032x}", x.digest128())));
            let _ = tx.send(("done".into(), String::new()));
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
        egui::Panel::right("info")
            .resizable(true)
            .default_size(280.0)
            .size_range(200.0..=500.0)
            .frame(egui::Frame::NONE.fill(pal.surface_nav).inner_margin(egui::Margin::same(10)))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    if multi {
                        ui.label(RichText::new(trf("{} items selected", &[&sel_n])).strong().size(15.0));
                        ui.label(trf("Files: {}", &[&fsx::human(sel_bytes)]));
                        ui.add_space(6.0);
                        match self.info.dir_size {
                            // the total belongs to this very selection
                            Some((b, f, done)) if self.info.path.is_none() && self.info.sel_key == sel_key => {
                                ui.label(trf("In total: {} in {} files{}", &[&fsx::human(b), &fsx::human_count(f), &if done { "" } else { "…" }]));
                            }
                            _ => {
                                if ui.button(tr("Calculate the total size")).clicked() {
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
                    // a large icon or the thumbnail
                    let tint = crate::icons::tint(&e);
                    let color = if self.cfg.colors { pal.tint(tint) } else { pal.text };
                    let mut pick = None;
                    ui.vertical_centered(|ui| {
                        let mut shown = false;
                        if self.cfg.thumbnails
                            && crate::thumbs::can_thumb(&e.name)
                            && let Some(tex) = self.thumbs.get(&e.path, e.mtime)
                        {
                            let s = tex.resolution_vec2();
                            let k = (ui.available_width().min(240.0) / s.x).min(180.0 / s.y);
                            ui.image((tex.id(), s * k));
                            shown = true;
                        }
                        if !shown {
                            let ic = crate::icons::icon_color(&e, color, &pal);
                            // a folder's icon opens the icon picker (rynas's .preview-box.pick)
                            let pickable = e.is_dir_like() && e.trash.is_none();
                            let label = egui::Label::new(crate::ui::icon_text(crate::icons::glyph(&e), 64.0, ic)).sense(if pickable { egui::Sense::click() } else { egui::Sense::hover() });
                            if pickable {
                                ui.add_space(7.0);
                            }
                            let r = ui.add(label);
                            if pickable {
                                let boxed = r.rect.expand2(Vec2::new(14.0, 6.0));
                                let stroke = if r.hovered() { pal.accent } else { pal.border };
                                ui.painter().rect_stroke(boxed, egui::CornerRadius::same(10), egui::Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
                                if r.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if r.on_hover_text(tr("Change icon")).clicked() {
                                    pick = Some((e.path.clone(), boxed));
                                }
                            }
                        }
                        ui.add_space(4.0);
                        ui.label(RichText::new(&e.name).strong().size(14.5).color(color));
                        ui.label(RichText::new(crate::icons::kind_label(&e)).color(pal.subtle));
                    });
                    if let Some((path, anchor)) = pick {
                        self.pick_icon(path, anchor);
                    }
                    ui.add_space(8.0);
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
                    if crate::vfs::is_remote(&e.path) {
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
                    egui::Grid::new("info-grid").num_columns(2).spacing([10.0, 5.0]).show(ui, |ui| {
                        for (k, v) in rows {
                            ui.label(RichText::new(k).color(pal.subtle).size(12.0));
                            ui.add(egui::Label::new(RichText::new(v).size(12.5)).wrap());
                            ui.end_row();
                        }
                    });
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if e.is_dir_like() && self.info.dir_size.is_none() && ui.button(tr("Calculate size")).clicked() {
                            self.info.compute_size(vec![e.path.clone()], &ctx);
                        }
                        if ui.button(tr("Copy path")).clicked() {
                            ctx.copy_text(crate::vfs::display(&e.path));
                        }
                        if !e.is_dir_like()
                            && e.kind == fsx::Kind::File
                            && !self.info.sums_busy
                            && self.info.sums.is_empty()
                            && ui.button(tr("Checksums")).clicked()
                        {
                            self.info.compute_sums(e.path.clone(), &ctx);
                        }
                    });
                    ui.add(egui::Label::new(RichText::new(if crate::vfs::is_remote(&e.path) { crate::vfs::display(&e.path) } else { fsx::tilde(&e.path) }).size(11.5).color(pal.subtle)).wrap());
                    if self.info.sums_busy {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr("Reading the file…"));
                        });
                    }
                    for (algo, sum) in self.info.sums.clone() {
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&algo).color(pal.subtle).size(11.5));
                            if ui.small_button(tr("copy")).clicked() {
                                ctx.copy_text(sum.clone());
                                self.toast(trf("{} copied", &[&algo]), false);
                            }
                        });
                        ui.add(egui::Label::new(RichText::new(&sum).monospace().size(11.0)).wrap());
                    }
                    let _ = Vec2::ZERO;
                });
            });
    }
}
