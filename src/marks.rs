//! Colour labels, tags, ratings and comments of files, kept in extended attributes the way
//! KDE keeps them (Baloo, Dolphin): `user.xdg.tags` (the tags, separated by commas),
//! `user.baloo.rating` (0 to 10, two per star) and `user.xdg.comment`. A colour label
//! (Directory Opus's) is a tag named after its colour, so Dolphin shows it as a tag and a
//! tag "Red" given in Dolphin is a red label here. Local files only.

use crate::app::{App, Dialog};
use crate::egui::{self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Vec2};
use crate::fsx::Entry;
use crate::i18n::{tr, trf};
use crate::theme::Palette;
use std::collections::BTreeMap;
use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

pub const TAGS: &str = "user.xdg.tags";
pub const RATING: &str = "user.baloo.rating";
pub const COMMENT: &str = "user.xdg.comment";

/// The colour labels, by their tag; Ctrl+Alt+1… toggles them in this order.
pub const LABELS: [&str; 7] = ["Red", "Orange", "Yellow", "Green", "Blue", "Purple", "Grey"];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    pub tags: Vec<String>,
    /// 0 to 10, two per star
    pub rating: u8,
    pub comment: String,
}

impl Marks {
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty() && self.rating == 0 && self.comment.is_empty()
    }

    pub fn has(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
    }

    /// The colour labels among the tags, in the order of `LABELS`.
    pub fn labels(&self) -> Vec<usize> {
        (0..LABELS.len()).filter(|&i| self.has(LABELS[i])).collect()
    }

    pub fn add(&mut self, tag: &str) {
        if !tag.is_empty() && !self.has(tag) {
            self.tags.push(tag.to_string());
        }
    }

    pub fn remove(&mut self, tag: &str) {
        self.tags.retain(|t| !t.eq_ignore_ascii_case(tag));
    }
}

/// The colour label a tag stands for.
pub fn label_of(tag: &str) -> Option<usize> {
    LABELS.iter().position(|l| l.eq_ignore_ascii_case(tag))
}

/// The tags of `user.xdg.tags`: separated by commas, blanks and repeats left out.
pub fn parse_tags(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in s.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(t)) {
            out.push(t.to_string());
        }
    }
    out
}

/// The value of `user.xdg.tags` (a comma inside a tag would split it: made a space).
pub fn join_tags(tags: &[String]) -> String {
    tags.iter().map(|t| t.replace(',', " ").trim().to_string()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(",")
}

/// `user.baloo.rating`: a number from 0 to 10.
pub fn parse_rating(s: &str) -> u8 {
    s.trim().parse::<u32>().map(|n| n.min(10) as u8).unwrap_or(0)
}

/// Whether an error says the file system keeps no extended attributes.
pub fn unsupported(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::ENOTSUP) || e.raw_os_error() == Some(libc::EOPNOTSUPP)
}

/// An error of reading or writing the marks, for a toast.
pub fn describe(e: &io::Error) -> String {
    if unsupported(e) { tr("This file system does not keep tags").into() } else { crate::fsx::describe(e) }
}

fn cpath(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn cname(name: &str) -> CString {
    CString::new(name).unwrap_or_default()
}

/// The names of the extended attributes of a file (links followed).
fn names(p: &CString) -> io::Result<Vec<u8>> {
    let mut buf = vec![0u8; 512];
    loop {
        let n = unsafe { libc::listxattr(p.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
        if n >= 0 {
            buf.truncate(n as usize);
            return Ok(buf);
        }
        let e = io::Error::last_os_error();
        if e.raw_os_error() != Some(libc::ERANGE) || buf.len() > 1 << 20 {
            return Err(e);
        }
        buf.resize(buf.len() * 4, 0);
    }
}

/// One attribute's value; None when the file has none.
fn get(p: &CString, name: &str) -> io::Result<Option<Vec<u8>>> {
    let n = cname(name);
    let mut buf = vec![0u8; 256];
    loop {
        let r = unsafe { libc::getxattr(p.as_ptr(), n.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
        if r >= 0 {
            buf.truncate(r as usize);
            return Ok(Some(buf));
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::ENODATA) => return Ok(None),
            Some(libc::ERANGE) if buf.len() < 1 << 20 => buf.resize(buf.len() * 4, 0),
            _ => return Err(e),
        }
    }
}

/// Sets an attribute, or removes it when `value` is empty.
fn set(p: &CString, name: &str, value: &str) -> io::Result<()> {
    let n = cname(name);
    let r = if value.is_empty() {
        unsafe { libc::removexattr(p.as_ptr(), n.as_ptr()) }
    } else {
        unsafe { libc::setxattr(p.as_ptr(), n.as_ptr(), value.as_ptr().cast(), value.len(), 0) }
    };
    if r == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    if value.is_empty() && e.raw_os_error() == Some(libc::ENODATA) { Ok(()) } else { Err(e) }
}

/// The marks of a file; None when it has none. A single call for a file without any
/// extended attribute (most of them).
pub fn read(path: &Path) -> io::Result<Option<Marks>> {
    let p = cpath(path)?;
    let list = names(&p)?;
    let has = |n: &str| list.split(|&b| b == 0).any(|x| x == n.as_bytes());
    let (t, r, c) = (has(TAGS), has(RATING), has(COMMENT));
    if !t && !r && !c {
        return Ok(None);
    }
    let text = |name: &str, there: bool| -> io::Result<String> {
        Ok(if there { get(&p, name)?.map(|v| String::from_utf8_lossy(&v).into_owned()).unwrap_or_default() } else { String::new() })
    };
    let m = Marks { tags: parse_tags(&text(TAGS, t)?), rating: parse_rating(&text(RATING, r)?), comment: text(COMMENT, c)?.trim().to_string() };
    Ok(if m.is_empty() { None } else { Some(m) })
}

/// Writes what changed from `old` to `new`.
pub fn write(path: &Path, old: &Marks, new: &Marks) -> io::Result<()> {
    let p = cpath(path)?;
    if old.tags != new.tags {
        set(&p, TAGS, &join_tags(&new.tags))?;
    }
    if old.rating != new.rating {
        set(&p, RATING, &if new.rating == 0 { String::new() } else { new.rating.min(10).to_string() })?;
    }
    if old.comment != new.comment {
        set(&p, COMMENT, new.comment.trim())?;
    }
    Ok(())
}

/// Gives `to` the user's attributes of `from`: tags, stars, comment and what other programs
/// keep there; with `acl` its access list too. A file system without them is no error.
pub fn copy_attrs(from: &Path, to: &Path, acl: bool) {
    let (Ok(a), Ok(b)) = (cpath(from), cpath(to)) else { return };
    let Ok(list) = names(&a) else { return };
    for n in list.split(|&c| c == 0) {
        let Ok(name) = std::str::from_utf8(n) else { continue };
        if !(name.starts_with("user.") || acl && name == "system.posix_acl_access") {
            continue;
        }
        if let Ok(Some(v)) = get(&a, name) {
            // SAFETY: valid C strings and a buffer with its length
            unsafe { libc::setxattr(b.as_ptr(), cname(name).as_ptr(), v.as_ptr().cast(), v.len(), 0) };
        }
    }
}

/// Whether a listing of `dir` reads the marks: on the local file systems that keep them,
/// never on a network one (a call more for each file would go to the server).
pub fn kept_here(dir: &Path) -> bool {
    const LOCAL: [i64; 9] = [
        0xEF53,     // ext2/3/4
        0x9123683E, // btrfs
        0x58465342, // xfs
        0x01021994, // tmpfs
        0xF2F52010, // f2fs
        0x2FC12FC1, // zfs
        0xCA451A4E, // bcachefs
        0x3153464A, // jfs
        0x52654973, // reiserfs
    ];
    let Ok(p) = cpath(dir) else { return false };
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(p.as_ptr(), &mut st) } != 0 {
        return false;
    }
    LOCAL.contains(&(st.f_type as i64))
}

/// Whether the marks of an item can be read and changed: a local file, not in the trash,
/// on a server or inside an archive.
pub fn markable(e: &Entry) -> bool {
    e.trash.is_none() && !crate::vfs::is_remote(&e.path) && !crate::arcfs::inside(&e.path)
}

// ---- drawing ----

const DOT_R: f32 = 3.5;
const DOT_STEP: f32 = 9.0;

/// How wide the label dots of an item are (0 without labels).
pub fn dots_width(e: &Entry) -> f32 {
    match e.marks.as_ref().map(|m| m.labels().len()).unwrap_or(0) {
        0 => 0.0,
        n => n as f32 * DOT_STEP,
    }
}

/// The dots of an item's colour labels, from `left_center`.
pub fn paint_dots(painter: &egui::Painter, left_center: Pos2, e: &Entry, pal: &Palette) {
    let Some(m) = &e.marks else { return };
    for (k, i) in m.labels().into_iter().enumerate() {
        painter.circle_filled(left_center + Vec2::new(DOT_R + k as f32 * DOT_STEP, 0.0), DOT_R, pal.label(i));
    }
}

/// The name a tag is shown with: a colour label's in the language of the interface.
pub fn tag_text(tag: &str) -> String {
    match label_of(tag) {
        Some(i) => tr(LABELS[i]).to_string(),
        None => tag.to_string(),
    }
}

/// A tag as a pill (a dot before a colour label); `dim` for one on only some of the items.
/// With `remove`, an × after it: true when it is clicked.
pub fn tag_chip(ui: &mut egui::Ui, pal: &Palette, tag: &str, dim: bool, remove: bool) -> (egui::Response, bool) {
    let font = FontId::proportional(12.5);
    let fg = if dim { pal.subtle } else { pal.text };
    let g = ui.painter().layout_no_wrap(tag_text(tag), font, fg);
    let label = label_of(tag);
    let lead = if label.is_some() { 12.0 } else { 0.0 };
    let tail = if remove { 16.0 } else { 0.0 };
    let size = Vec2::new(g.size().x + 18.0 + lead + tail, 22.0);
    let (rect, r) = ui.allocate_exact_size(size, egui::Sense::click());
    ui.painter().rect(rect, CornerRadius::same(11), pal.surface3, egui::Stroke::new(1.0, pal.border), egui::StrokeKind::Inside);
    let mut x = rect.left() + 9.0;
    if let Some(i) = label {
        ui.painter().circle_filled(Pos2::new(x + DOT_R, rect.center().y), DOT_R + 0.5, pal.label(i));
        x += lead;
    }
    ui.painter().galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, fg);
    let mut gone = false;
    if remove {
        let xr = Rect::from_center_size(Pos2::new(rect.right() - 13.0, rect.center().y), Vec2::splat(14.0));
        let hot = ui.rect_contains_pointer(xr);
        crate::widgets::glyph(ui.painter(), xr.center(), 11.0, "@x", if hot { pal.crit } else { pal.subtle });
        gone = r.clicked() && hot;
    }
    (r, gone)
}

/// A star `r` px from its centre to its points: filled with `fill`, else drawn as an outline.
pub fn paint_star(painter: &egui::Painter, c: Pos2, r: f32, fill: Option<Color32>, outline: Color32) {
    let pts: Vec<Pos2> = (0..10)
        .map(|i| {
            let a = std::f32::consts::PI * (i as f32 / 5.0 - 0.5);
            let d = if i % 2 == 0 { r } else { r * 0.45 };
            c + Vec2::new(a.cos() * d, a.sin() * d)
        })
        .collect();
    if let Some(col) = fill {
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(c, col);
        for p in &pts {
            mesh.colored_vertex(*p, col);
        }
        for i in 0..10u32 {
            mesh.add_triangle(0, 1 + i, 1 + (i + 1) % 10);
        }
        painter.add(mesh);
    }
    painter.add(egui::Shape::closed_line(pts, egui::Stroke::new(1.2, fill.unwrap_or(outline))));
}

/// Five stars for a rating (0 to 10); the one clicked: 1 to 5, the same again clears it.
pub fn stars(ui: &mut egui::Ui, pal: &Palette, rating: u8, enabled: bool) -> Option<u8> {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(5.0 * 18.0, 18.0), if enabled { egui::Sense::click() } else { egui::Sense::hover() });
    let at = |p: Pos2| (((p.x - rect.left()) / 18.0).floor() as i32).clamp(0, 4) as u8 + 1;
    let hover = r.hover_pos().filter(|_| enabled).map(at);
    let full = hover.map(|h| h * 2).unwrap_or(rating);
    for i in 0..5u8 {
        let c = rect.left_center() + Vec2::new(9.0 + i as f32 * 18.0, 0.0);
        // an odd rating (a half star, given elsewhere) lights its star
        paint_star(ui.painter(), c, 7.0, (full > i * 2).then(|| pal.label(2)), pal.border_strong);
    }
    if hover.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let h = hover?;
    r.clicked().then(|| if rating == h * 2 { 0 } else { h })
}

/// The leading mark of a submenu's item.
#[derive(Clone, Copy)]
pub enum Lead {
    None,
    Dot(Color32),
    Stars(u8),
}

/// The "Label" and "Rating" rows of the context menu (in the places kept for them) and
/// their submenus while the pointer is on either, as "Sort by". True when a choice was made.
pub fn sub_row(ctx: &egui::Context, pal: &Palette, row: Rect, key: &str, icon: &str, label: &str, items: &[(String, bool, Lead, String)]) -> Option<usize> {
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("ctx-menu")));
    let id = egui::Id::unique(("ctx-sub", key));
    let open_id = id.with("open");
    let hot = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| row.contains(p));
    let was_open = ctx.memory(|m| m.data.get_temp::<bool>(open_id)).unwrap_or(false);
    if hot || was_open {
        painter.rect_filled(row, CornerRadius::same(6), pal.sel);
    }
    crate::widgets::glyph(&painter, row.left_center() + Vec2::new(19.0, 0.0), 16.0, icon, if hot { pal.text } else { pal.muted });
    painter.text(row.left_center() + Vec2::new(36.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(14.0), pal.text);
    crate::widgets::glyph(&painter, row.right_center() - Vec2::new(12.0, 0.0), 13.0, "@chev", pal.subtle);
    if !hot && !was_open {
        return None;
    }
    let mut clicked = None;
    let area = egui::Area::new(id).order(egui::Order::Foreground).fixed_pos(row.right_top() + Vec2::new(4.0, -5.0)).constrain(true).show(ctx, |ui| {
        egui::Frame::menu(ui.style())
            .fill(pal.surface2)
            .corner_radius(CornerRadius::same(10))
            .stroke(egui::Stroke::new(1.0, pal.border))
            .inner_margin(egui::Margin::same(5))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for (i, (text, on, lead, keys)) in items.iter().enumerate() {
                    let (rect, r) = ui.allocate_exact_size(Vec2::new(230.0, 30.0), egui::Sense::click());
                    if r.hovered() {
                        ui.painter().rect_filled(rect, CornerRadius::same(6), pal.sel);
                    }
                    if *on {
                        crate::widgets::glyph(ui.painter(), rect.left_center() + Vec2::new(16.0, 0.0), 14.0, "@check", pal.accent);
                    }
                    let mut x = rect.left() + 34.0;
                    match lead {
                        Lead::None => {}
                        Lead::Dot(c) => {
                            ui.painter().circle_filled(Pos2::new(x + 5.0, rect.center().y), 5.0, *c);
                            x += 18.0;
                        }
                        Lead::Stars(n) => {
                            for s in 0..*n {
                                paint_star(ui.painter(), Pos2::new(x + 7.0 + s as f32 * 16.0, rect.center().y), 6.5, Some(pal.label(2)), pal.label(2));
                            }
                            x += *n as f32 * 16.0 + 6.0;
                        }
                    }
                    ui.painter().text(Pos2::new(x, rect.center().y), Align2::LEFT_CENTER, text, FontId::proportional(14.0), pal.text);
                    if !keys.is_empty() {
                        ui.painter().text(rect.right_center() - Vec2::new(10.0, 0.0), Align2::RIGHT_CENTER, keys, FontId::monospace(11.5), pal.subtle);
                    }
                    if r.clicked() {
                        clicked = Some(i);
                    }
                }
            });
    });
    let inside = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|p| area.response.rect.expand(4.0).contains(p));
    ctx.memory_mut(|m| {
        m.data.insert_temp(open_id, (inside || hot) && clicked.is_none());
        m.data.insert_temp(id.with("rect"), area.response.rect);
    });
    clicked
}

const SUBMENUS: [&str; 2] = ["label", "rating"];

/// Whether the pointer is over one of these submenus (a press there is not outside the menu).
pub fn over_submenu(ctx: &egui::Context) -> bool {
    SUBMENUS.iter().any(|k| {
        let id = egui::Id::unique(("ctx-sub", *k));
        let open = ctx.memory(|m| m.data.get_temp::<bool>(id.with("open"))).unwrap_or(false);
        let rect = ctx.memory(|m| m.data.get_temp::<Rect>(id.with("rect")));
        open && rect.is_some_and(|r| ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| r.contains(p)))
    })
}

/// The context menu closed: the submenus with it.
pub fn close_submenus(ctx: &egui::Context) {
    for k in SUBMENUS {
        ctx.memory_mut(|m| m.data.remove::<bool>(egui::Id::unique(("ctx-sub", k)).with("open")));
    }
}

/// The tags dialog: the tags of the items (with how many of them have each), those added
/// and taken away, the folder's other tags to pick, and the comment of a single item.
pub struct TagsForm {
    pub paths: Vec<PathBuf>,
    pub have: Vec<(String, usize)>,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub input: String,
    pub fresh: bool,
    pub suggested: Vec<String>,
    pub comment: Option<String>,
}

impl TagsForm {
    /// The tags shown: (tag, on all the items).
    pub fn shown(&self) -> Vec<(String, bool)> {
        let n = self.paths.len();
        let mut v: Vec<(String, bool)> =
            self.have.iter().filter(|(t, _)| !self.removed.iter().any(|r| r.eq_ignore_ascii_case(t))).map(|(t, c)| (t.clone(), *c >= n)).collect();
        for a in &self.added {
            match v.iter_mut().find(|(t, _)| t.eq_ignore_ascii_case(a)) {
                Some(x) => x.1 = true,
                None => v.push((a.clone(), true)),
            }
        }
        v
    }

    /// The tags typed in the field (several separated by commas), added.
    pub fn take_input(&mut self) {
        for t in parse_tags(&std::mem::take(&mut self.input)) {
            self.add(&t);
        }
    }

    pub fn add(&mut self, t: &str) {
        self.removed.retain(|r| !r.eq_ignore_ascii_case(t));
        if !self.added.iter().any(|a| a.eq_ignore_ascii_case(t)) {
            self.added.push(t.to_string());
        }
    }

    pub fn remove(&mut self, t: &str) {
        self.added.retain(|a| !a.eq_ignore_ascii_case(t));
        if !self.removed.iter().any(|r| r.eq_ignore_ascii_case(t)) {
            self.removed.push(t.to_string());
        }
    }
}

// ---- actions ----

impl App {
    /// The items the marks act on (the selection, or the item under the cursor); None, with
    /// a toast, when some of them is not a local file.
    fn mark_targets(&mut self) -> Option<Vec<PathBuf>> {
        let entries = self.pane().target_entries();
        if entries.is_empty() {
            return None;
        }
        if !entries.iter().all(markable) {
            self.toast(tr("Labels and tags work on local files only"), true);
            return None;
        }
        Some(entries.into_iter().map(|e| e.path).collect())
    }

    /// Ctrl+Alt+1…7: the colour label `i` on all the items, or off all of them when they all
    /// have it.
    pub fn toggle_label(&mut self, i: usize) {
        let Some(paths) = self.mark_targets() else { return };
        let tag = LABELS[i];
        let all = paths.iter().all(|p| self.marks_of(p).has(tag));
        self.change_marks(&paths, |m| if all { m.remove(tag) } else { m.add(tag) });
    }

    /// Ctrl+Alt+0: no colour label on the items.
    pub fn clear_labels(&mut self) {
        let Some(paths) = self.mark_targets() else { return };
        self.change_marks(&paths, |m| m.tags.retain(|t| label_of(t).is_none()));
    }

    /// The rating of the items, 0 to 5 stars.
    pub fn set_rating(&mut self, stars: u8) {
        let Some(paths) = self.mark_targets() else { return };
        self.change_marks(&paths, |m| m.rating = stars.min(5) * 2);
    }

    /// The "Label" row of an item's context menu and its submenu: a colour toggles on all
    /// the items, checked when all of them have it. True when a choice was made.
    pub fn label_row(&mut self, ctx: &egui::Context, row: Rect) -> bool {
        let all: Vec<Marks> = self.pane().target_entries().into_iter().map(|e| e.marks.map(|m| *m).unwrap_or_default()).collect();
        let pal = self.pal;
        let mut items: Vec<(String, bool, Lead, String)> = LABELS
            .iter()
            .enumerate()
            .map(|(i, l)| (tr(l).to_string(), !all.is_empty() && all.iter().all(|m| m.has(l)), Lead::Dot(pal.label(i)), format!("Ctrl+Alt+{}", i + 1)))
            .collect();
        items.push((tr("No label").into(), false, Lead::None, "Ctrl+Alt+0".into()));
        match sub_row(ctx, &pal, row, "label", "@tag", tr("Label"), &items) {
            Some(i) if i < LABELS.len() => self.toggle_label(i),
            Some(_) => self.clear_labels(),
            None => return false,
        }
        true
    }

    /// The "Rating" row of an item's context menu and its submenu, 0 to 5 stars.
    pub fn rating_row(&mut self, ctx: &egui::Context, row: Rect) -> bool {
        let ratings: Vec<u8> = self.pane().target_entries().iter().map(|e| e.marks.as_ref().map_or(0, |m| m.rating)).collect();
        let same = ratings.first().filter(|r| ratings.iter().all(|x| x == *r)).copied();
        let items: Vec<(String, bool, Lead, String)> = (0..=5u8)
            .map(|n| {
                (
                    if n == 0 { tr("No rating").to_string() } else { String::new() },
                    same.is_some_and(|r| r.div_ceil(2) == n),
                    if n == 0 { Lead::None } else { Lead::Stars(n) },
                    String::new(),
                )
            })
            .collect();
        let pal = self.pal;
        match sub_row(ctx, &pal, row, "rating", "@star", tr("Rating"), &items) {
            Some(n) => self.set_rating(n as u8),
            None => return false,
        }
        true
    }

    /// The tags dialog for the items.
    pub fn edit_tags(&mut self) {
        let Some(paths) = self.mark_targets() else { return };
        let mut count: BTreeMap<String, (String, usize)> = BTreeMap::new();
        for p in &paths {
            for t in self.marks_of(p).tags {
                count.entry(t.to_lowercase()).or_insert((t, 0)).1 += 1;
            }
        }
        let have: Vec<(String, usize)> = count.into_values().collect();
        // the other tags of the folder, to pick with a click
        let mut suggested: Vec<String> = Vec::new();
        for e in &self.pane().entries {
            for t in e.marks.iter().flat_map(|m| m.tags.iter()) {
                if label_of(t).is_none() && !suggested.iter().any(|s| s.eq_ignore_ascii_case(t)) {
                    suggested.push(t.clone());
                }
            }
        }
        suggested.sort_by_key(|s| s.to_lowercase());
        let comment = if paths.len() == 1 { Some(self.marks_of(&paths[0]).comment) } else { None };
        self.dialog =
            Dialog::Tags(Box::new(TagsForm { paths, have, added: Vec::new(), removed: Vec::new(), input: String::new(), fresh: true, suggested, comment }));
    }

    /// The dialog's choices written on the items.
    pub fn save_tags(&mut self, f: &TagsForm) {
        let (added, removed, comment) = (f.added.clone(), f.removed.clone(), f.comment.clone());
        self.change_marks(&f.paths, |m| {
            for r in &removed {
                m.remove(r);
            }
            for a in &added {
                m.add(a);
            }
            if let Some(c) = &comment {
                m.comment = c.trim().to_string();
            }
        });
    }

    /// The marks of an item as they are on disk now.
    pub fn marks_of(&self, path: &Path) -> Marks {
        read(path).ok().flatten().unwrap_or_default()
    }

    /// Changes the marks of the items with `f`, then shows them in every pane and the info
    /// panel; the first error in a toast.
    pub fn change_marks(&mut self, paths: &[PathBuf], f: impl Fn(&mut Marks)) {
        let mut failed: Option<(usize, String)> = None;
        let mut fresh: Vec<(PathBuf, Option<Box<Marks>>)> = Vec::new();
        for p in paths {
            let old = match read(p) {
                Ok(m) => m.unwrap_or_default(),
                Err(e) if unsupported(&e) => {
                    failed.get_or_insert((0, describe(&e))).0 += 1;
                    continue;
                }
                Err(_) => Marks::default(),
            };
            let mut new = old.clone();
            f(&mut new);
            if new == old {
                continue;
            }
            match write(p, &old, &new) {
                Ok(()) => fresh.push((p.clone(), (!new.is_empty()).then(|| Box::new(new)))),
                Err(e) => failed.get_or_insert((0, describe(&e))).0 += 1,
            }
        }
        if !fresh.is_empty() {
            let cfg = self.cfg.clone();
            let map: std::collections::HashMap<&PathBuf, &Option<Box<Marks>>> = fresh.iter().map(|(p, m)| (p, m)).collect();
            for t in &mut self.tabs {
                for pane in &mut t.panes {
                    let mut hit = false;
                    for e in pane.entries.iter_mut() {
                        if let Some(m) = map.get(&e.path) {
                            e.marks = (*m).clone();
                            hit = true;
                        }
                    }
                    if hit {
                        pane.refresh(&cfg);
                    }
                }
            }
            self.info.marks = None;
        }
        if let Some((n, e)) = failed {
            let what = if n == 1 { e } else { trf("{} items: {}", &[&n, &e]) };
            self.toast(trf("The tags could not be saved: {}", &[&what]), true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_parsed_and_joined() {
        assert_eq!(parse_tags("Red, work ,,red,Holiday 2026"), vec!["Red", "work", "Holiday 2026"]);
        assert!(parse_tags("").is_empty());
        assert_eq!(join_tags(&["Red".into(), "a,b".into(), " ".into()]), "Red,a b");
        assert_eq!(parse_tags(&join_tags(&["x".into(), "Blue".into()])), vec!["x", "Blue"]);
        assert_eq!(parse_rating("6"), 6);
        assert_eq!(parse_rating(" 12\n"), 10);
        assert_eq!(parse_rating("x"), 0);
    }

    #[test]
    fn labels_are_tags() {
        let mut m = Marks { tags: vec!["work".into(), "green".into(), "Red".into()], ..Default::default() };
        assert_eq!(m.labels(), vec![0, 3]);
        m.add("RED");
        assert_eq!(m.tags.len(), 3);
        m.remove("Green");
        assert_eq!(m.labels(), vec![0]);
        assert_eq!(label_of("grey"), Some(6));
        assert_eq!(label_of("work"), None);
    }

    #[test]
    fn marks_round_trip_on_a_file() {
        let dir = std::env::temp_dir().join(format!("ryfile-marks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.txt");
        std::fs::write(&f, b"x").unwrap();
        let m = Marks { tags: vec!["Red".into(), "work".into()], rating: 6, comment: "hello".into() };
        match write(&f, &Marks::default(), &m) {
            Err(e) if unsupported(&e) || e.raw_os_error() == Some(libc::EPERM) => {
                // no user attributes here: nothing to test
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
            r => r.unwrap(),
        }
        assert_eq!(read(&f).unwrap(), Some(m.clone()));
        // what KDE writes and reads
        let p = cpath(&f).unwrap();
        assert_eq!(get(&p, TAGS).unwrap().unwrap(), b"Red,work");
        assert_eq!(get(&p, RATING).unwrap().unwrap(), b"6");
        let none = Marks::default();
        write(&f, &m, &none).unwrap();
        assert_eq!(read(&f).unwrap(), None);
        // removing what is not there is no error
        write(&f, &m, &none).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
