//! The columns view (rynas's "columns", Ctrl+3): the folders above this one stand in
//! columns on the left, each with the way down marked; this folder is the column in the
//! middle, with all the usual keys and actions; the folder under the cursor peeks on the
//! right, or the file under it shows its card there. A click in another column opens that
//! folder with the row picked, as Finder does.

use super::*;

const SIDE_W: f32 = 220.0;
const CUR_W: f32 = 280.0;
const NEXT_MIN: f32 = 240.0;
const G_CHEV: &str = "\u{f0142}";
/// the listings kept: a long path, and a few folders peeked at
const KEEP: usize = 40;

type Loaded = (PathBuf, fsx::Listing);

/// The listings of the other columns, read on threads.
#[derive(Default)]
pub(crate) struct ColState {
    cache: HashMap<PathBuf, Listed>,
    /// the latest last
    order: Vec<PathBuf>,
    pending: HashSet<PathBuf>,
    chan: Option<(Sender<Loaded>, Receiver<Loaded>)>,
    /// the row each column was last scrolled to
    scrolled: HashMap<PathBuf, Option<PathBuf>>,
    /// the columns pushed right by a horizontal scroll, and the folder it was for
    shift: f32,
    shift_for: PathBuf,
}

struct Listed {
    entries: Vec<Entry>,
    error: Option<String>,
    /// the rows shown, by name and folders first, and the settings they were made for
    rows: Vec<usize>,
    rows_for: Option<(bool, bool)>,
}

impl ColState {
    fn load(&mut self, path: &Path, ctx: &egui::Context) {
        if !self.pending.insert(path.to_path_buf()) {
            return;
        }
        let (tx, _) = self.chan.get_or_insert_with(channel);
        let tx = tx.clone();
        let p = path.to_path_buf();
        let c = ctx.clone();
        std::thread::spawn(move || {
            let l = fsx::list(&p);
            if tx.send((p, l)).is_ok() {
                c.request_repaint();
            }
        });
    }

    /// Whether the listing of `path` is here (in `cache`, its rows made); asked for when not.
    fn prepare(&mut self, path: &Path, cfg: &Config, ctx: &egui::Context) -> bool {
        let Some(l) = self.cache.get_mut(path) else {
            self.load(path, ctx);
            return false;
        };
        let key = (cfg.show_hidden, cfg.folders_first);
        if l.rows_for != Some(key) {
            fsx::sort(&mut l.entries, SortKey::Name, true, cfg.folders_first);
            l.rows = (0..l.entries.len()).filter(|&i| cfg.show_hidden || !l.entries[i].hidden()).collect();
            l.rows_for = Some(key);
        }
        true
    }

    /// The listings of the folders inside `dir` read again (the pane reloads: one of them
    /// may be the one peeked at); the old one stays until then.
    pub(super) fn refresh_inside(&mut self, dir: &Path, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = self.cache.keys().filter(|p| p.parent() == Some(dir)).cloned().collect();
        for p in paths {
            self.load(&p, ctx);
        }
    }

    pub(super) fn poll(&mut self) {
        let Some((_, rx)) = &self.chan else { return };
        let got: Vec<Loaded> = rx.try_iter().collect();
        for (p, l) in got {
            self.pending.remove(&p);
            self.order.retain(|x| x != &p);
            self.order.push(p.clone());
            self.cache.insert(p, Listed { entries: l.entries, error: l.error, rows: Vec::new(), rows_for: None });
        }
        while self.order.len() > KEEP {
            let old = self.order.remove(0);
            self.cache.remove(&old);
        }
        if self.scrolled.len() > 4 * KEEP {
            self.scrolled.clear();
        }
    }
}

/// What a click in another column asks for: open `dir` with `pick` selected, or open a file.
enum ColAct {
    Go(PathBuf, Option<PathBuf>),
    Open(PathBuf),
}

impl Pane {
    /// The columns of the folders above this one: (folder, the item of it on the way down),
    /// from the root (or the server's) down.
    fn column_chain(&self) -> Vec<(PathBuf, PathBuf)> {
        let Some(d) = self.dir() else { return Vec::new() };
        let mut v = Vec::new();
        if let Some((id, parts)) = crate::vfs::split(d) {
            let mut at = crate::conns::join(&id, &[]);
            for p in parts {
                let next = at.join(&p);
                v.push((at, next.clone()));
                at = next;
            }
        } else {
            let mut cur = d.to_path_buf();
            while let Some(parent) = cur.parent() {
                v.push((parent.to_path_buf(), cur.clone()));
                cur = parent.to_path_buf();
            }
            v.reverse();
        }
        v
    }

    pub(super) fn draw_columns(&mut self, ui: &mut egui::Ui, dc: &mut DrawCtx, events: &mut Vec<Event>) {
        let full = ui.available_rect_before_wrap();
        let chain = self.column_chain();
        let ctx = ui.ctx().clone();
        // this folder's column always whole, the one peeked at beside it as far as it fits
        let n = chain.len() as f32;
        let mut x0 = full.left() + (full.width() - (n * SIDE_W + CUR_W + NEXT_MIN)).min(0.0);
        let cur_left = x0 + n * SIDE_W;
        if cur_left < full.left() {
            x0 += full.left() - cur_left;
        }
        // a horizontal scroll brings the columns on the left back into view
        let here = self.dir().map(Path::to_path_buf).unwrap_or_default();
        if self.cols.shift_for != here {
            self.cols.shift_for = here;
            self.cols.shift = 0.0;
        }
        let room = (full.left() - x0).max(0.0);
        if ui.rect_contains_pointer(full) {
            let dx = ui.input(|i| i.smooth_scroll_delta.x);
            self.cols.shift = (self.cols.shift + dx).clamp(0.0, room);
        }
        x0 += self.cols.shift.min(room);
        let mut act = None;
        for (i, (dir, on)) in chain.iter().enumerate() {
            let r = Rect::from_min_size(Pos2::new(x0 + i as f32 * SIDE_W, full.top()), Vec2::new(SIDE_W, full.height()));
            if r.right() <= full.left() {
                continue;
            }
            if let Some(a) = self.side_column(ui, r.intersect(full), r, dir, Some(on), dc, events, &ctx) {
                act = Some(a);
            }
        }
        let cur = Rect::from_min_size(Pos2::new(x0 + n * SIDE_W, full.top()), Vec2::new(CUR_W, full.height()));
        self.current_column(ui, cur.intersect(full), dc, events);
        let next = Rect::from_min_max(Pos2::new(cur.right(), full.top()), full.max);
        if next.width() > 40.0 {
            // the folder under the cursor, or the file's card
            let target = if self.selected.len() <= 1 { self.cursor_entry().cloned() } else { None };
            match target {
                Some(e) if e.is_dir_like() => {
                    if let Some(a) = self.side_column(ui, next, next, &e.path, None, dc, events, &ctx) {
                        act = Some(a);
                    }
                }
                Some(e) if !dc.cfg.info_panel => file_card(ui, next, &e, dc),
                _ => {}
            }
        }
        // the lines between the columns
        let painter = ui.painter_at(full);
        for i in 0..=chain.len() {
            let x = x0 + (i as f32 + 1.0) * SIDE_W + if i == chain.len() { CUR_W - SIDE_W } else { 0.0 };
            if x > full.left() && x < full.right() {
                painter.vline(x - 0.5, full.y_range(), Stroke::new(1.0, dc.pal.border));
            }
        }
        match act {
            Some(ColAct::Go(dir, pick)) => {
                events.push(Event::Focus);
                self.go(Loc::Dir(dir), &ctx);
                self.select_after = pick.map(|p| vec![p]);
            }
            Some(ColAct::Open(p)) => events.push(Event::Open(p)),
            None => {}
        }
    }

    /// A column of another folder: `on` marks the way down. `clip` is the part shown.
    #[allow(clippy::too_many_arguments)]
    fn side_column(
        &mut self,
        ui: &mut egui::Ui,
        clip: Rect,
        rect: Rect,
        dir: &Path,
        on: Option<&Path>,
        dc: &mut DrawCtx,
        events: &mut Vec<Event>,
        ctx: &egui::Context,
    ) -> Option<ColAct> {
        let pal = dc.pal;
        let cfg = dc.cfg;
        let row_h = row_h(cfg);
        // the column itself: a drop target, and no menu of the pane's folder
        let bg = ui.interact(clip, egui::Id::unique(("mcol-bg", dir)), Sense::click());
        if bg.dnd_hover_payload::<DragPayload>().is_some() {
            ui.painter_at(clip).rect(
                clip.shrink(1.0),
                CornerRadius::same(4),
                pal.accent.gamma_multiply(0.12),
                Stroke::new(1.5, pal.accent),
                StrokeKind::Inside,
            );
        }
        crate::dnd::over(&bg, dir);
        if let Some(p) = bg.dnd_release_payload::<DragPayload>() {
            events.push(Event::Drop { target: dir.to_path_buf(), paths: p.paths.clone() });
        }
        if !self.cols.prepare(dir, cfg, ctx) {
            ui.painter_at(clip).text(rect.center(), Align2::CENTER_CENTER, tr("Loading…"), FontId::proportional(13.0), pal.subtle);
            return None;
        }
        let listed = &self.cols.cache[dir];
        if listed.rows.is_empty() {
            let (msg, col) = match &listed.error {
                Some(e) => (e.as_str(), pal.crit),
                None => (tr("Empty folder"), pal.subtle),
            };
            ui.painter_at(clip).text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(13.0), col);
            return None;
        }
        // scrolled once to the row on the way down, in the middle
        let want = on.map(Path::to_path_buf);
        let mut sa = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt(("mcol", dir));
        if self.cols.scrolled.get(dir) != Some(&want) {
            let spacing = ui.spacing().item_spacing.y;
            let at = want.as_ref().and_then(|w| listed.rows.iter().position(|&i| &listed.entries[i].path == w)).unwrap_or(0);
            sa = sa.vertical_scroll_offset((at as f32 * (row_h + spacing) - rect.height() / 2.0 + row_h / 2.0).max(0.0));
        }
        let mut act = None;
        let here = self.dir().map(Path::to_path_buf);
        let mut sprung = None;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt(("mcol-ui", dir)).layout(egui::Layout::top_down(egui::Align::Min)));
        child.set_clip_rect(clip);
        sa.show_rows(&mut child, row_h, listed.rows.len(), |ui, range| {
            let width = ui.available_width();
            for k in range {
                let e = &listed.entries[listed.rows[k]];
                let (r, resp) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::click());
                let dir_like = e.is_dir_like();
                let mut drop_hover = dir_like && resp.dnd_hover_payload::<DragPayload>().is_some_and(|p| !p.paths.contains(&e.path));
                // a folder of another column springs open too: the pane goes there
                if drop_hover
                    && let Some(p) = resp.dnd_hover_payload::<DragPayload>()
                    && crate::spring::can_open(&p.paths, &e.path, here.as_deref())
                {
                    let (lit, open) = crate::spring::hold(ctx, resp.id.with(&e.path));
                    drop_hover = lit;
                    if open {
                        sprung = Some(e.path.clone());
                    }
                }
                let bg = if drop_hover {
                    pal.accent.gamma_multiply(0.35)
                } else if on == Some(e.path.as_path()) {
                    pal.sel
                } else if resp.hovered() {
                    pal.surface2
                } else {
                    Color32::TRANSPARENT
                };
                paint_mrow(ui, r, e, cfg, pal, bg, dc.cut.contains(&e.path));
                if resp.double_clicked() && !dir_like {
                    act = Some(ColAct::Open(e.path.clone()));
                } else if resp.clicked() {
                    act = Some(ColAct::Go(dir.to_path_buf(), Some(e.path.clone())));
                }
                if dir_like {
                    crate::dnd::over(&resp, &e.path);
                }
                if dir_like
                    && let Some(p) = resp.dnd_release_payload::<DragPayload>()
                    && !p.paths.contains(&e.path)
                {
                    events.push(Event::Drop { target: e.path.clone(), paths: p.paths.clone() });
                }
            }
        });
        self.cols.scrolled.insert(dir.to_path_buf(), want);
        if let Some(p) = sprung {
            self.spring_to = Some(p);
        }
        act
    }

    /// This folder's column: the pane's rows, with the selection, the cursor, renaming,
    /// dragging and the context menu as in the list.
    fn current_column(&mut self, ui: &mut egui::Ui, rect: Rect, dc: &mut DrawCtx, events: &mut Vec<Event>) {
        if self.visible.is_empty() {
            self.empty_state(ui, rect, dc);
            return;
        }
        let row_h = row_h(dc.cfg);
        let n = self.visible.len();
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt("mcol-current").layout(egui::Layout::top_down(egui::Align::Min)));
        child.set_clip_rect(rect);
        let mut sa = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("mcol-current-sa");
        let off_id = egui::Id::unique(("mcol-current-off", self.dir().map(Path::to_path_buf)));
        if self.scroll_to_cursor {
            let spacing = child.spacing().item_spacing.y;
            let target = self.cursor as f32 * (row_h + spacing);
            let view_h = rect.height() - 4.0;
            let cur = child.ctx().memory(|m| m.data.get_temp::<f32>(off_id)).unwrap_or(0.0);
            let off = if target < cur {
                target
            } else if target + row_h > cur + view_h {
                target + row_h - view_h + 2.0
            } else {
                cur
            };
            sa = sa.vertical_scroll_offset(off.max(0.0));
            self.scroll_to_cursor = false;
        }
        let out = sa.show_rows(&mut child, row_h, n, |ui, range| {
            let width = ui.available_width();
            for vis in range {
                let (r, resp) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::click_and_drag());
                self.band(r, vis);
                let Some(e) = self.entry_at(vis) else { continue };
                let hover = e.is_dir_like() && resp.dnd_hover_payload::<DragPayload>().is_some_and(|p| !p.paths.contains(&e.path));
                let path = e.path.clone();
                let drop_hover = self.spring_lit(ui.ctx(), &resp, &path, hover);
                let Some(e) = self.entry_at(vis) else { continue };
                let selected = self.selected.contains(&e.path);
                let bg = if drop_hover {
                    dc.pal.accent.gamma_multiply(0.35)
                } else if selected {
                    dc.pal.sel
                } else if resp.hovered() {
                    dc.pal.surface2
                } else {
                    Color32::TRANSPARENT
                };
                let renaming = self.rename.as_ref().is_some_and(|x| x.path == e.path);
                let e = e.clone();
                paint_mrow(ui, r, &e, dc.cfg, dc.pal, bg, dc.cut.contains(&e.path));
                if vis == self.cursor && dc.focused {
                    ui.painter().rect_stroke(
                        r.shrink2(Vec2::new(4.5, 0.5)),
                        CornerRadius::same(6),
                        Stroke::new(1.0, dc.pal.accent.gamma_multiply(0.8)),
                        StrokeKind::Inside,
                    );
                }
                if renaming {
                    let left = r.left() + if dc.cfg.icons { 34.0 } else { 10.0 };
                    self.rename_box(ui, Rect::from_min_max(Pos2::new(left, r.top() + 1.0), Pos2::new(r.right() - 8.0, r.bottom() - 1.0)));
                }
                self.row_interact(ui, &resp, vis, events, dc);
            }
        });
        child.ctx().memory_mut(|m| m.data.insert_temp(off_id, out.state.clamped_offset().y));
    }
}

/// A row of a column: icon, name (ellipsized), and an arrow for a folder.
fn paint_mrow(ui: &egui::Ui, r: Rect, e: &Entry, cfg: &Config, pal: &Palette, bg: Color32, cut: bool) {
    let painter = ui.painter_at(r);
    painter.rect_filled(r.shrink2(Vec2::new(4.0, 0.0)), CornerRadius::same(6), bg);
    let (px, _) = text_px(cfg);
    let tint = crate::views::tint(e, cfg);
    let mut color = if cfg.colors { pal.tint(tint) } else { pal.text };
    if cut || e.hidden() {
        color = color.gamma_multiply(if cut { 0.45 } else { 0.62 });
    }
    let cy = r.center().y;
    let mut x = r.left() + 12.0;
    if cfg.icons {
        painter.text(Pos2::new(x + 8.0, cy), Align2::CENTER_CENTER, icons::glyph(e), icon_font(px + 1.0), color);
        x += 22.0;
    }
    let dir = e.is_dir_like();
    let dots = crate::marks::dots_width(e);
    let right = r.right() - if dir { 24.0 } else { 10.0 } - if dots > 0.0 { dots + 6.0 } else { 0.0 };
    let font = if tint.bold() && cfg.colors { FontId::new(px, FontFamily::Name("bold".into())) } else { FontId::proportional(px) };
    let mut job = egui::text::LayoutJob::simple_singleline(e.name.clone(), font, color);
    job.wrap = egui::text::TextWrapping { max_width: (right - x).max(10.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let gw = galley.size().x;
    painter.galley(Pos2::new(x, cy - galley.size().y / 2.0), galley, color);
    crate::marks::paint_dots(&painter, Pos2::new(x + gw + 6.0, cy), e, pal);
    if dir {
        painter.text(Pos2::new(r.right() - 14.0, cy), Align2::CENTER_CENTER, G_CHEV, icon_font(12.0), pal.subtle);
    }
}

/// The card of the file under the cursor: its thumbnail or icon, name, kind, size, date.
fn file_card(ui: &mut egui::Ui, rect: Rect, e: &Entry, dc: &mut DrawCtx) {
    let pal = dc.pal;
    let painter = ui.painter_at(rect);
    let inner = rect.shrink(16.0);
    if inner.width() < 40.0 {
        return;
    }
    let boxr = Rect::from_min_size(inner.min, Vec2::new(inner.width(), 200.0_f32.min(inner.height() * 0.6)));
    painter.rect(boxr, CornerRadius::same(10), pal.bg, Stroke::new(1.0, pal.border), StrokeKind::Inside);
    let mut drawn = false;
    if dc.cfg.thumbnails
        && crate::thumbs::can_thumb(&e.name)
        && let Some(tex) = dc.thumbs.get(&e.path, e.mtime)
    {
        let ts = tex.resolution_vec2();
        let room = boxr.shrink(8.0).size();
        let scale = (room.x / ts.x).min(room.y / ts.y);
        painter.image(tex.id(), Rect::from_center_size(boxr.center(), ts * scale), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        drawn = true;
    }
    if !drawn {
        let color = if dc.cfg.colors { pal.tint(crate::views::tint(e, dc.cfg)) } else { pal.text };
        painter.text(boxr.center(), Align2::CENTER_CENTER, icons::glyph(e), icon_font(64.0), color);
    }
    let mut y = boxr.bottom() + 12.0;
    let mut job = egui::text::LayoutJob::simple(e.name.clone(), FontId::new(14.0, FontFamily::Name("bold".into())), pal.text, inner.width());
    job.halign = egui::Align::Center;
    job.wrap.break_anywhere = true;
    job.wrap.max_rows = 3;
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    let h = galley.size().y;
    painter.galley(Pos2::new(inner.center().x, y), galley, pal.text);
    y += h + 6.0;
    let sub = format!("{} · {}", icons::kind_label(e), fsx::human(e.size));
    painter.text(Pos2::new(inner.center().x, y), Align2::CENTER_TOP, sub, FontId::proportional(12.0), pal.muted);
    y += 18.0;
    painter.text(Pos2::new(inner.center().x, y), Align2::CENTER_TOP, fsx::iso_date(e.mtime), FontId::proportional(12.0), pal.muted);
}
