//! Tools over whole folders, after rynas's File: the duplicate finder ([`dupes`]) and the
//! synchronization of the two panes ([`sync`]). Each reads its trees on a thread of its
//! own, local or on a server alike ([`Tree`]), and draws a window; what it finally does
//! (copies, the trash, deletions) goes through the transfer engine ([`crate::jobs`]).
//! Also the network addresses of a path ([`netpath`]).

pub mod dupes;
pub mod netpath;
pub mod sync;

use crate::app::App;
use crate::egui;
use crate::remote::{self, Fs};
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};

/// The windows of the tools, one of each at most.
#[derive(Default)]
pub struct Tools {
    pub dupes: Option<dupes::Dupes>,
    pub sync: Option<sync::SyncDlg>,
}

impl Tools {
    /// Whether a tool window is open (the panes then leave the keyboard alone).
    pub fn open(&self) -> bool {
        self.dupes.is_some() || self.sync.is_some()
    }

    /// Closes them all (Esc), stopping what they were reading.
    pub fn close(&mut self) {
        self.dupes = None;
        self.sync = None;
    }
}

/// An item of a folder as the tools see it.
#[derive(Clone, Debug)]
pub struct Item {
    pub name: String,
    pub dir: bool,
    /// a regular file (not a link, a device, a pipe)
    pub file: bool,
    pub size: u64,
    pub mtime: i64,
    /// (device, inode) of a local file: hard links to one file are one file
    pub ino: Option<(u64, u64)>,
}

/// What a folder holds: items by name; `None` for an item whose metadata cannot be read.
pub struct Listing {
    pub items: Vec<(String, Option<Item>)>,
    /// names that are not UTF-8: they cannot be named back, so they are left out
    pub skipped: u64,
}

pub trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

/// A folder tree, here or on a server, read through relative paths. A server is read on a
/// connection of the tool's own, so browsing goes on meanwhile.
pub enum Tree {
    Local(PathBuf),
    /// `smb`: a Windows share, which may be a FAT or exFAT disk keeping local times
    Remote {
        base: Vec<String>,
        fs: Box<dyn Fs>,
        smb: bool,
    },
}

/// The names the tools never look into: trash folders, a NAS's recycle bins and
/// snapshots and bookkeeping, the hidden parts of a transfer under way.
pub fn skipped_name(name: &str) -> bool {
    name == ".Trash"
        || name.starts_with(".Trash-")
        || name == "#recycle"
        || name == "#snapshot"
        || name == "@eaDir"
        || name.contains(".ryfile-part-")
        || remote::aside_of(name).is_some()
        || !remote::plain_name(name)
}

impl Tree {
    /// The tree at `root`; a server's connection is opened here (blocking).
    pub fn open(root: &Path) -> io::Result<Tree> {
        match crate::vfs::split(root) {
            Some((id, base)) => {
                let smb = crate::vfs::connection(&id).is_some_and(|c| c.kind == crate::conns::Kind::Smb);
                Ok(Tree::Remote { base, fs: crate::vfs::connect(&id)?, smb })
            }
            None => Ok(Tree::Local(root.to_path_buf())),
        }
    }

    fn parts(base: &[String], rel: &Path) -> Vec<String> {
        let mut p = base.to_vec();
        p.extend(rel.iter().map(|c| c.to_string_lossy().into_owned()));
        p
    }

    /// The items of the folder `rel`; an error when the folder cannot be read. Links are
    /// never followed: a local one is a plain item, a server's link to a folder is left out.
    pub fn list(&self, rel: &Path) -> io::Result<Listing> {
        let mut out = Listing { items: Vec::new(), skipped: 0 };
        match self {
            Tree::Local(root) => {
                use std::os::unix::fs::MetadataExt;
                for item in std::fs::read_dir(root.join(rel))? {
                    let item = item?;
                    let raw = item.file_name();
                    let Some(name) = raw.to_str() else {
                        out.skipped += 1;
                        continue;
                    };
                    if skipped_name(name) {
                        continue;
                    }
                    let meta = item.metadata().ok().map(|m| Item {
                        name: name.to_string(),
                        dir: m.is_dir(),
                        file: m.is_file(),
                        size: if m.is_dir() { 0 } else { m.len() },
                        mtime: m.mtime(),
                        ino: Some((m.dev(), m.ino())),
                    });
                    out.items.push((name.to_string(), meta));
                }
            }
            Tree::Remote { base, fs, .. } => {
                for e in fs.list(&Self::parts(base, rel))? {
                    if skipped_name(&e.name) || (e.link && e.is_dir()) {
                        continue;
                    }
                    let dir = e.is_dir();
                    let it = Item { name: e.name.clone(), dir, file: !dir && e.kind != 'l', size: if dir { 0 } else { e.size }, mtime: e.mtime, ino: None };
                    out.items.push((e.name, Some(it)));
                }
            }
        }
        Ok(out)
    }

    /// The size, date and kind of `rel` now; `None` when it is not there.
    pub fn stat(&self, rel: &Path) -> io::Result<Option<(u64, i64, bool)>> {
        let r = match self {
            Tree::Local(root) => std::fs::symlink_metadata(root.join(rel)).map(|m| {
                use std::os::unix::fs::MetadataExt;
                (if m.is_dir() { 0 } else { m.len() }, m.mtime(), m.is_dir())
            }),
            Tree::Remote { base, fs, .. } => fs.stat(&Self::parts(base, rel)).map(|e| (if e.is_dir() { 0 } else { e.size }, e.mtime, e.is_dir())),
        };
        match r {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn reader(&self, rel: &Path) -> io::Result<Box<dyn ReadSeek>> {
        match self {
            Tree::Local(root) => Ok(Box::new(std::fs::File::open(root.join(rel))?)),
            Tree::Remote { base, fs, .. } => Ok(Box::new(fs.reader(&Self::parts(base, rel))?)),
        }
    }

    /// Whether the tree is on a filesystem that keeps local times (FAT, exFAT, and FUSE
    /// ones such as exfat-fuse), or may be (a Windows share): there a whole hour of
    /// difference is the daylight saving time of whoever wrote the file, not a newer file.
    pub fn local_time(&self) -> bool {
        let root = match self {
            Tree::Local(root) => root,
            Tree::Remote { smb, .. } => return *smb,
        };
        use std::os::unix::ffi::OsStrExt;
        const MSDOS: i64 = 0x4d44;
        const EXFAT: i64 = 0x2011_bab0;
        const FUSE: i64 = 0x6573_5546;
        let Ok(c) = std::ffi::CString::new(root.as_os_str().as_bytes()) else { return false };
        // SAFETY: zeroed out-parameter, valid C string
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
            return false;
        }
        #[allow(clippy::unnecessary_cast)]
        let kind = st.f_type as i64;
        matches!(kind, MSDOS | EXFAT | FUSE)
    }
}

/// A path for the eye: relative ones as they are, remote roots as their address.
pub fn shown(root: &Path) -> String {
    if crate::vfs::is_remote(root) { crate::vfs::display(root) } else { crate::fsx::tilde(root) }
}

impl App {
    /// The tool windows, each frame.
    pub fn draw_tools(&mut self, ctx: &egui::Context) {
        self.draw_dupes(ctx);
        self.draw_sync(ctx);
    }
}

// ---- the controls the tool windows share (rynas's .btn, .btn.primary, .btn.danger) ----

/// A button filled with `fill` (the accent for the main action, red for one that deletes).
pub fn filled(ui: &mut egui::Ui, pal: &crate::theme::Palette, label: &str, fill: egui::Color32, enabled: bool) -> egui::Response {
    // rynas's main buttons are outlines: the accent one, or the red one for what deletes
    let kind = if fill == pal.crit { crate::widgets::Btn::Danger } else { crate::widgets::Btn::Primary };
    crate::widgets::btn(ui, pal, None, label, kind, enabled, false)
}

/// A plain button of the dialogs' foot.
pub fn plain(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    let pal = crate::widgets::pal_of(ui);
    crate::widgets::btn(ui, &pal, None, label, crate::widgets::Btn::Normal, enabled, false)
}

/// A small button (rynas's .btn.small).
pub fn small(ui: &mut egui::Ui, label: &str, enabled: bool) -> egui::Response {
    let pal = crate::widgets::pal_of(ui);
    crate::widgets::btn(ui, &pal, None, label, crate::widgets::Btn::Normal, enabled, true)
}

/// One line of text that keeps its end: when it is too wide, its start gives way to "…"
/// (a path, whose last folders tell it apart).
pub fn tail(ui: &egui::Ui, text: &str, font: egui::FontId, color: egui::Color32, width: f32) -> std::sync::Arc<egui::Galley> {
    let fits = |s: String| ui.painter().layout_no_wrap(s, font.clone(), color);
    let g = fits(text.to_string());
    if g.size().x <= width {
        return g;
    }
    let chars: Vec<char> = text.chars().collect();
    let cut = |from: usize| std::iter::once('…').chain(chars[from.min(chars.len())..].iter().copied()).collect::<String>();
    let (mut lo, mut hi) = (1, chars.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if fits(cut(mid)).size().x <= width {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    fits(cut(lo))
}

/// One line of text cut with "…" to `width`; struck through in `strike`'s colour.
pub fn line(ui: &egui::Ui, text: &str, font: egui::FontId, color: egui::Color32, width: f32, strike: Option<egui::Color32>) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    let mut fmt = egui::TextFormat { font_id: font, color, ..Default::default() };
    if let Some(c) = strike {
        fmt.strikethrough = egui::Stroke::new(1.0, c);
    }
    job.append(text, 0.0, fmt);
    job.wrap = egui::text::TextWrapping { max_width: width.max(10.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    ui.painter().layout_job(job)
}

/// A check box drawn in `rect`: filled with `color` when on, dimmed when it cannot be ticked.
pub fn check(ui: &egui::Ui, pal: &crate::theme::Palette, rect: egui::Rect, on: bool, enabled: bool, color: egui::Color32) {
    let r = egui::Rect::from_center_size(rect.center(), egui::vec2(14.0, 14.0));
    let p = ui.painter();
    if on {
        p.rect_filled(r, 3.0, color);
        let fg = if pal.dark { pal.bg } else { egui::Color32::WHITE };
        p.line(
            vec![r.left_center() + egui::vec2(3.0, 0.0), r.center_bottom() + egui::vec2(-1.0, -3.5), r.right_top() + egui::vec2(-3.0, 3.5)],
            egui::Stroke::new(1.8, fg),
        );
    } else {
        let c = if enabled { pal.muted } else { pal.border };
        p.rect_stroke(r, 3.0, egui::Stroke::new(1.2, c), egui::StrokeKind::Inside);
    }
}

/// The list box of a tool (rynas's .dup-list, .sync-list): sunken, bordered, rounded.
pub fn list_frame(pal: &crate::theme::Palette) -> egui::Frame {
    egui::Frame::NONE.fill(pal.bg).stroke(egui::Stroke::new(1.0, pal.border)).corner_radius(8).inner_margin(egui::Margin {
        left: 8,
        right: 8,
        top: 4,
        bottom: 6,
    })
}

/// A date and time as the lists show it.
pub fn when(t: i64) -> String {
    crate::fsx::eza_date(t, true)
}

/// A list of paths for a confirmation: the first ones, then how many more.
pub fn some_of(list: &[String], max: usize) -> String {
    let mut s: Vec<String> = list.iter().take(max).cloned().collect();
    if list.len() > max {
        s.push(crate::i18n::trf("and {} more", &[&crate::fsx::human_count((list.len() - max) as u64)]));
    }
    s.join("\n")
}
