//! The controls of rynas's File app, drawn with the sizes, radii and colours of its CSS
//! (files-app/app.css): the dialog (`.dlg`: a head with an icon tile and the title, the
//! body, a foot with buttons on the left and on the right), the field with its label above
//! (`.field`, `.input`), the buttons (`.btn`, `.primary`, `.danger`, `.ghost`, `.small`), the
//! icon button (`.icon-btn`), the segmented buttons (`.seg`), the switch, the check box
//! (`.check`), the drop-down (`select`), the section title (`.side-title`), the hint, the
//! progress bar (`.pbar`), the state chip (`.chip`), the item list (`.item-list`), the
//! settings row and the side navigation of the settings.

use crate::egui::{self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use crate::theme::Palette;

/// A switch like rynas's: 36×20, the knob on the right and the accent colour when on.
pub fn switch(ui: &mut egui::Ui, on: &mut bool, pal: &Palette) -> egui::Response {
    let (rect, mut r) = ui.allocate_exact_size(Vec2::new(36.0, 20.0), Sense::click());
    if r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(r.id, *on);
    let bg = if *on { pal.accent } else { pal.surface3 };
    let border = if *on { pal.accent } else { pal.border_strong };
    ui.painter().rect(rect, CornerRadius::same(10), bg, Stroke::new(1.0, border), StrokeKind::Inside);
    let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
    let knob = if *on { pal.on_accent } else { pal.muted };
    ui.painter().circle_filled(Pos2::new(x, rect.center().y), 7.0, knob);
    r
}

/// One settings row: the label and its hint on the left (wrapped to the room the control
/// leaves), `control` on the right and centred on the row's height, a thin line under it
/// (unless `last`).
pub fn row(ui: &mut egui::Ui, pal: &Palette, label: &str, hint: &str, last: bool, control: impl FnOnce(&mut egui::Ui)) {
    const PAD: f32 = 10.0;
    let id = ui.scope_id().with(("set-row", label));
    let w = ui.available_width();
    let left = ui.cursor().left();
    let top = ui.cursor().top();
    // the height the row had: the control is centred on it (a frame late when it changes)
    let prev_h = ui.ctx().data(|d| d.get_temp::<f32>(id)).unwrap_or(24.0);
    let ctl_rect = Rect::from_min_max(Pos2::new(left, top + PAD), Pos2::new(left + w, top + PAD + prev_h));
    let mut cui =
        ui.new_child(egui::UiBuilder::new().max_rect(ctl_rect).id_salt(("set-row-ctl", label)).layout(egui::Layout::right_to_left(egui::Align::Center)));
    control(&mut cui);
    let used = cui.min_rect();
    let text_w = (w - used.width() - 20.0).max(80.0);
    let lg = ui.painter().layout(label.to_string(), FontId::proportional(14.0), pal.text, text_w);
    let hg = (!hint.is_empty()).then(|| ui.painter().layout(hint.to_string(), FontId::proportional(12.0), pal.subtle, text_w));
    let text_h = lg.size().y + hg.as_ref().map(|g| g.size().y + 2.0).unwrap_or(0.0);
    let h = text_h.max(used.height()).max(20.0);
    if (h - prev_h).abs() > 0.5 {
        ui.ctx().data_mut(|d| d.insert_temp(id, h));
        ui.ctx().request_repaint();
    }
    let mut y = top + PAD + (h - text_h) / 2.0;
    let lh = lg.size().y;
    ui.painter().galley(Pos2::new(left, y), lg, pal.text);
    if let Some(g) = hg {
        y += lh + 2.0;
        ui.painter().galley(Pos2::new(left, y), g, pal.subtle);
    }
    ui.allocate_rect(Rect::from_min_size(Pos2::new(left, top), Vec2::new(w, h + 2.0 * PAD)), Sense::hover());
    if !last {
        ui.painter().hline(left..=left + w, top + h + 2.0 * PAD, Stroke::new(1.0, pal.border));
    }
}

/// A row of buttons of which one is on (rynas's `.seg`).
pub fn seg<T: PartialEq + Clone>(ui: &mut egui::Ui, pal: &Palette, value: &mut T, options: &[(T, &str)]) -> bool {
    seg_sized(ui, pal, value, options, 13.0, 9.0, 26.0)
}

/// `.seg` with its buttons' font size, side padding and height (the connection dialog's
/// kind: 13.3 px, 14 px, 30 px).
pub fn seg_sized<T: PartialEq + Clone>(ui: &mut egui::Ui, pal: &Palette, value: &mut T, options: &[(T, &str)], size: f32, pad: f32, h: f32) -> bool {
    let mut changed = false;
    let font = FontId::proportional(size);
    let widths: Vec<f32> =
        options.iter().map(|(_, l)| ui.fonts_mut(|f| f.layout_no_wrap(l.to_string(), font.clone(), Color32::WHITE).size().x) + 2.0 * pad).collect();
    let total: f32 = widths.iter().sum();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, h), Sense::hover());
    ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, pal.border), StrokeKind::Inside);
    let mut x = rect.left();
    for (i, ((v, label), w)) in options.iter().zip(widths).enumerate() {
        let r = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(w, rect.height()));
        let resp = ui.interact(r, ui.scope_id().with(("seg", i, label)), Sense::click());
        let on = *value == *v;
        let radius = if i == 0 {
            CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 }
        } else if i + 1 == options.len() {
            CornerRadius { nw: 0, sw: 0, ne: 8, se: 8 }
        } else {
            CornerRadius::ZERO
        };
        if on {
            ui.painter().rect_filled(r.shrink(1.0), radius, pal.accent_soft());
        } else if resp.hovered() {
            ui.painter().rect_filled(r.shrink(1.0), radius, pal.surface2);
        }
        if i > 0 {
            ui.painter().vline(r.left(), r.y_range(), Stroke::new(1.0, pal.border));
        }
        let fg = if on {
            pal.accent
        } else if resp.hovered() {
            pal.text
        } else {
            pal.muted
        };
        ui.painter().text(r.center(), Align2::CENTER_CENTER, label, font.clone(), fg);
        if resp.clicked() && !on {
            *value = v.clone();
            changed = true;
        }
        x += w;
    }
    changed
}

/// An item of a dialog's side navigation: an icon and a label, filled when chosen.
pub fn nav(ui: &mut egui::Ui, pal: &Palette, glyph_name: &str, label: &str, on: bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    if on {
        ui.painter().rect_filled(rect, CornerRadius::same(7), pal.accent_soft());
    } else if r.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(7), pal.surface2);
    }
    let fg = if on || r.hovered() { pal.text } else { pal.muted };
    glyph(ui.painter(), rect.left_center() + Vec2::new(18.0, 0.0), 15.0, glyph_name, fg);
    ui.painter().text(rect.left_center() + Vec2::new(36.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(14.0), fg);
    r.clicked()
}

/// A section title inside a dialog page.
pub fn title(ui: &mut egui::Ui, pal: &Palette, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).size(15.0).strong().color(pal.text));
    ui.add_space(2.0);
}

// ---------------------------------------------------------------------------------------
// fonts and text

/// The icon font at `size`.
pub fn icons(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

/// Paints a glyph `size` px around `center`: one of rynas's line icons when written
/// `@name` (lineicons.rs), else a glyph of the icon font.
pub fn glyph(painter: &egui::Painter, center: Pos2, size: f32, glyph: &str, color: Color32) {
    match glyph.strip_prefix('@') {
        Some(name) => {
            crate::lineicons::paint(painter, center, size, name, color);
        }
        None => {
            painter.text(center, Align2::CENTER_CENTER, glyph, icons(size), color);
        }
    }
}

/// Inter at 600, rynas's bold (titles, buttons, the last crumb).
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

/// Inter with all its digits as wide (rynas's `tabular-nums`): numbers that change in place
/// keep their width and do not shake.
pub fn tnum(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("tnum".into()))
}

/// `tnum` at the bold weight.
pub fn tnum_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("tnum-bold".into()))
}

/// Text in small capitals: upper-cased, spaced by `spacing` em (rynas's `text-transform:
/// uppercase; letter-spacing`), for the side titles, the list header, the chips.
pub fn caps(ui: &egui::Ui, text: &str, size: f32, spacing: f32, color: Color32, strong: bool) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    let font_id = if strong { bold(size) } else { FontId::proportional(size) };
    job.append(&text.to_uppercase(), 0.0, egui::TextFormat { font_id, color, extra_letter_spacing: size * spacing, ..Default::default() });
    ui.painter().layout_job(job)
}

/// A hint under a control (`.hint`: 12 px, the faint text).
pub fn hint(ui: &mut egui::Ui, pal: &Palette, text: &str) -> egui::Response {
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(pal.subtle)).wrap())
}

/// A paragraph of a dialog's body (`.dlg-body p`: the muted text, 6 px above and below).
pub fn para(ui: &mut egui::Ui, pal: &Palette, text: &str) {
    ui.add_space(6.0);
    ui.add(egui::Label::new(RichText::new(text).size(14.0).color(pal.muted)).wrap());
    ui.add_space(6.0);
}

/// The placeholder of an input, in the faint colour.
pub fn placeholder(pal: &Palette, text: &str) -> RichText {
    RichText::new(text).color(pal.subtle)
}

// ---------------------------------------------------------------------------------------
// dialogs

/// The width of rynas's dialogs (`dialog.dlg { max-width: 560px }`), and of the wide ones.
pub const DLG_W: f32 = 560.0;
pub const DLG_WIDE: f32 = 760.0;

/// The colour of a dialog's icon tile: the accent, or red for what deletes (`.dlg-icon.danger`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Danger,
}

/// rynas's dialog frame: the surface, a strong border, 14 px corners and the popup shadow.
pub fn dlg_frame(pal: &Palette) -> egui::Frame {
    egui::Frame::NONE.fill(pal.surface).stroke(Stroke::new(1.0, pal.border_strong)).corner_radius(CornerRadius::same(14)).shadow(egui::Shadow {
        offset: [0, 10],
        blur: 40,
        spread: 0,
        color: Color32::from_black_alpha(if pal.dark { 140 } else { 46 }),
    })
}

/// A modal dialog over a dimmed window (`dialog.dlg` and its backdrop), `width` wide (less on
/// a narrow window). The content draws its parts with `head`, `body` and `foot`.
pub fn modal<R>(ctx: &egui::Context, id: egui::Id, pal: &Palette, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::ModalResponse<R> {
    let w = width.min(ctx.content_rect().width() * 0.94);
    egui::Modal::new(id).frame(dlg_frame(pal)).backdrop_color(Color32::from_rgba_unmultiplied(5, 7, 10, 140)).show(ctx, |ui| {
        ui.set_width(w);
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        add(ui)
    })
}

/// The icon tile of a dialog's head (`.dlg-icon`): 36 px, 10 px corners, the soft accent.
pub fn icon_tile(ui: &mut egui::Ui, pal: &Palette, glyph_name: &str, tone: Tone, size: f32) {
    let (r, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let (bg, fg) = match tone {
        Tone::Accent => (pal.accent_soft(), pal.accent),
        Tone::Danger => (pal.crit_soft(), pal.crit),
    };
    let radius = if size >= 34.0 { 10 } else { 8 };
    ui.painter().rect_filled(r, CornerRadius::same(radius), bg);
    glyph(ui.painter(), r.center(), size * 0.53, glyph_name, fg);
}

/// A dialog's head (`.dlg-head`): the icon tile and the title.
pub fn head(ui: &mut egui::Ui, pal: &Palette, glyph: &str, title: &str, tone: Tone) {
    head_x(ui, pal, glyph, title, tone, false);
}

/// `head` with a close button on the right when `close`; true when it is clicked.
pub fn head_x(ui: &mut egui::Ui, pal: &Palette, glyph: &str, title: &str, tone: Tone, close: bool) -> bool {
    let mut clicked = false;
    egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 18, top: 16, bottom: 8 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            icon_tile(ui, pal, glyph, tone, 36.0);
            if close {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    clicked = icon_btn(ui, pal, crate::ui::G_CLOSE, crate::i18n::tr("Close"), true, false).clicked();
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(title).font(bold(16.0)).color(pal.text)).truncate());
                    });
                });
            } else {
                ui.add(egui::Label::new(RichText::new(title).font(bold(16.0)).color(pal.text)).truncate());
            }
        });
    });
    clicked
}

/// A dialog's body (`.dlg-body`: 18 px at the sides, 6 above, 12 below).
pub fn body<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::NONE
        .inner_margin(egui::Margin { left: 18, right: 18, top: 6, bottom: 12 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            add(ui)
        })
        .inner
}

/// A dialog's foot (`.dlg-foot`): `left` from the left edge (Test, a link), `right` from the
/// right edge, laid out right to left: the main button first, then Cancel.
pub fn foot(ui: &mut egui::Ui, left: impl FnOnce(&mut egui::Ui), right: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 18, top: 12, bottom: 16 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            left(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
        });
    });
}

/// A field (`.field`): its label above (12 px, muted), 5 px, then the control; 10 px above.
pub fn field<R>(ui: &mut egui::Ui, pal: &Palette, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.add_space(10.0);
    ui.add(egui::Label::new(RichText::new(label).size(12.0).color(pal.muted)).truncate());
    ui.add_space(5.0);
    add(ui)
}

/// A text input (`.input`): 34 px high, 7 px corners, the strong border (the accent when
/// focused), the page's background; `width` 0 takes the room there is. `edit` carries the
/// text, its id, a placeholder (`placeholder`), password mode.
pub fn input(ui: &mut egui::Ui, pal: &Palette, edit: egui::TextEdit<'_>, width: f32) -> egui::Response {
    let w = if width > 0.0 { width } else { ui.available_width() };
    let bg = ui.painter().add(egui::Shape::Noop);
    let edit = edit
        .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 7)))
        .font(FontId::proportional(14.0))
        .text_color(pal.text)
        .align(Align2::LEFT_CENTER)
        .desired_width(w - 20.0)
        .min_size(Vec2::new(w, 34.0));
    let r = ui.add(edit);
    let stroke = if r.has_focus() { pal.accent } else { pal.border_strong };
    let fill = if ui.is_enabled() { pal.bg } else { pal.surface2 };
    ui.painter().set(bg, egui::epaint::RectShape::new(r.rect, CornerRadius::same(7), fill, Stroke::new(1.0, stroke), StrokeKind::Inside));
    r
}

/// The width a [`select`] needs to show its longest option whole (the text at 14 px, the
/// padding and the arrow: the same 46 px `select` leaves around it), never under `min`.
pub fn select_width<T>(ui: &egui::Ui, options: &[(T, &str)], min: f32) -> f32 {
    let widest = options
        .iter()
        .map(|(_, l)| ui.painter().layout_no_wrap((*l).to_owned(), egui::FontId::proportional(14.0), Color32::WHITE).size().x)
        .fold(0.0, f32::max);
    (widest.ceil() + 48.0).max(min)
}

/// A drop-down (`.field select`): the input's look, a list of choices. True when changed.
pub fn select<T: PartialEq + Clone>(
    ui: &mut egui::Ui,
    pal: &Palette,
    id: impl std::hash::Hash + std::fmt::Debug,
    value: &mut T,
    options: &[(T, &str)],
    width: f32,
) -> bool {
    let w = if width > 0.0 { width } else { ui.available_width() };
    let cur = options.iter().find(|(v, _)| v == value).map(|(_, l)| *l).unwrap_or("");
    let mut changed = false;
    ui.scope(|ui| {
        let v = ui.visuals_mut();
        for st in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            st.bg_fill = pal.bg;
            st.weak_bg_fill = pal.bg;
            st.corner_radius = CornerRadius::same(7);
            st.expansion = 0.0;
            st.fg_stroke = Stroke::new(1.0, pal.text);
        }
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border_strong);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.border_strong);
        v.widgets.active.bg_stroke = Stroke::new(1.0, pal.accent);
        v.widgets.open.bg_stroke = Stroke::new(1.0, pal.accent);
        ui.spacing_mut().button_padding = Vec2::new(10.0, 8.0);
        ui.spacing_mut().interact_size.y = 34.0;
        // a name longer than the box is cut short with an ellipsis: the box keeps its width
        let cur = fit(ui, cur, w - 46.0);
        egui::ComboBox::from_id_salt(id).selected_text(RichText::new(cur).size(14.0)).width(w - 2.0).show_ui(ui, |ui| {
            ui.set_min_width(w - 12.0);
            for (val, l) in options {
                if ui.selectable_label(*val == *value, *l).clicked() && *val != *value {
                    *value = val.clone();
                    changed = true;
                }
            }
        });
    });
    changed
}

/// A text cut short with an ellipsis to fit `width` at 14 px.
fn fit(ui: &egui::Ui, text: &str, width: f32) -> String {
    let w = |t: &str| ui.painter().layout_no_wrap(t.to_string(), FontId::proportional(14.0), Color32::PLACEHOLDER).size().x;
    if w(text) <= width {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let t: String = chars[..mid].iter().collect::<String>() + "…";
        if w(&t) <= width { lo = mid } else { hi = mid - 1 }
    }
    chars[..lo].iter().collect::<String>().trim_end().to_string() + "…"
}

// ---------------------------------------------------------------------------------------
// buttons

/// The kinds of `.btn`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    /// the outline in the muted colour
    Normal,
    /// the accent outline: the dialog's main action
    Primary,
    /// the red outline: what deletes
    Danger,
    /// no outline, the muted text
    Ghost,
}

/// A button (`.btn`): 32 px high, 12 px at the sides, 7 px corners, Inter at 600.
pub fn button(ui: &mut egui::Ui, pal: &Palette, label: &str, kind: Btn) -> egui::Response {
    btn(ui, pal, None, label, kind, true, false)
}

/// `button` with an icon before the label, greyed out when not `enabled`, the small one
/// (`.btn.small`: 3 px × 9 px, 0.92 em) when `small`.
pub fn btn(ui: &mut egui::Ui, pal: &Palette, glyph: Option<&str>, label: &str, kind: Btn, enabled: bool, small: bool) -> egui::Response {
    let size = if small { 12.9 } else { 14.0 };
    let (pad, h) = if small { (9.0, 24.0) } else { (12.0, 32.0) };
    let font = if kind == Btn::Ghost { FontId::proportional(size) } else { bold(size) };
    let g = ui.painter().layout_no_wrap(label.to_string(), font, Color32::PLACEHOLDER);
    let icon_w = if glyph.is_some() { size + 2.0 + if label.is_empty() { 0.0 } else { 6.0 } } else { 0.0 };
    let w = (g.size().x + icon_w + 2.0 * pad + 2.0).round();
    let (rect, r) = ui.allocate_exact_size(Vec2::new(w, h), if enabled { Sense::click() } else { Sense::hover() });
    let hot = enabled && (r.hovered() || r.has_focus());
    let (mut border, mut fg, mut fill) = match kind {
        Btn::Normal => (pal.muted, pal.text, Color32::TRANSPARENT),
        Btn::Primary => (pal.accent, pal.accent, Color32::TRANSPARENT),
        Btn::Danger => (pal.crit, pal.crit, Color32::TRANSPARENT),
        Btn::Ghost => (Color32::TRANSPARENT, pal.muted, Color32::TRANSPARENT),
    };
    if hot {
        match kind {
            Btn::Normal => {
                fill = pal.surface3;
                border = pal.text;
            }
            Btn::Primary => fill = pal.accent_soft(),
            Btn::Danger => fill = pal.crit_soft(),
            Btn::Ghost => {
                fill = pal.surface2;
                fg = pal.text;
            }
        }
    }
    if !enabled {
        border = border.gamma_multiply(0.45);
        fg = fg.gamma_multiply(0.45);
    }
    ui.painter().rect(rect, CornerRadius::same(7), fill, Stroke::new(1.0, border), StrokeKind::Inside);
    let mut x = rect.left() + 1.0 + pad;
    if let Some(gl) = glyph {
        self::glyph(ui.painter(), Pos2::new(x + (size + 2.0) / 2.0, rect.center().y), size + 2.0, gl, fg);
        x += icon_w;
    }
    ui.painter().galley(Pos2::new(x, rect.center().y - g.size().y / 2.0), g, fg);
    r
}

/// An icon button (`.icon-btn`): 30 px square, 7 px corners; the surface and a border under
/// the pointer, the accent when on, faded when not `enabled`.
pub fn icon_btn(ui: &mut egui::Ui, pal: &Palette, glyph: &str, tip: &str, enabled: bool, on: bool) -> egui::Response {
    icon_btn_sized(ui, pal, glyph, tip, enabled, on, 30.0)
}

/// `icon_btn` `side` px square.
pub fn icon_btn_sized(ui: &mut egui::Ui, pal: &Palette, glyph_name: &str, tip: &str, enabled: bool, on: bool, side: f32) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(side), if enabled { Sense::click() } else { Sense::hover() });
    let hot = enabled && r.hovered();
    let mut fg = if on {
        pal.accent
    } else if hot {
        pal.text
    } else {
        pal.muted
    };
    if hot {
        ui.painter().rect(rect, CornerRadius::same(7), pal.surface2, Stroke::new(1.0, pal.border), StrokeKind::Inside);
    } else if on {
        ui.painter().rect_filled(rect, CornerRadius::same(7), pal.accent_soft());
    }
    if !enabled {
        fg = fg.gamma_multiply(0.35);
    }
    glyph(ui.painter(), rect.center(), 16.0, glyph_name, fg);
    if tip.is_empty() { r } else { r.on_hover_text(tip) }
}

/// A row of icon buttons of which one or more are on (the view switch of the toolbar,
/// `.seg` with icons). Returns the index clicked.
pub fn icon_seg(ui: &mut egui::Ui, pal: &Palette, items: &[(&str, &str, bool)]) -> Option<usize> {
    let bw = 30.0;
    let h = 30.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(bw * items.len() as f32, h), Sense::hover());
    ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0, pal.border), StrokeKind::Inside);
    let mut clicked = None;
    for (i, (g, tip, on)) in items.iter().enumerate() {
        let r = Rect::from_min_size(Pos2::new(rect.left() + bw * i as f32, rect.top()), Vec2::new(bw, h));
        let resp = ui.interact(r, ui.scope_id().with(("icon-seg", i)), Sense::click()).on_hover_text(*tip);
        let radius = if i == 0 {
            CornerRadius { nw: 8, sw: 8, ne: 0, se: 0 }
        } else if i + 1 == items.len() {
            CornerRadius { nw: 0, sw: 0, ne: 8, se: 8 }
        } else {
            CornerRadius::ZERO
        };
        if *on {
            ui.painter().rect_filled(r.shrink(1.0), radius, pal.accent_soft());
        } else if resp.hovered() {
            ui.painter().rect_filled(r.shrink(1.0), radius, pal.surface2);
        }
        if i > 0 {
            ui.painter().vline(r.left(), r.y_range(), Stroke::new(1.0, pal.border));
        }
        let fg = if *on {
            pal.accent
        } else if resp.hovered() {
            pal.text
        } else {
            pal.muted
        };
        glyph(ui.painter(), r.center(), 16.0, g, fg);
        if resp.clicked() {
            clicked = Some(i);
        }
    }
    clicked
}

/// A link button (an accent text that underlines under the pointer).
pub fn link(ui: &mut egui::Ui, pal: &Palette, text: &str) -> egui::Response {
    let r = ui.add(egui::Label::new(RichText::new(text).size(13.0).color(pal.accent)).sense(Sense::click()));
    if r.hovered() {
        ui.painter().hline(r.rect.x_range(), r.rect.bottom() - 1.0, Stroke::new(1.0, pal.accent));
    }
    r
}

/// A check box with its label (`.check`: a 15 px box in the accent colour, 8 px gap, 6 px
/// above and below).
pub fn check(ui: &mut egui::Ui, pal: &Palette, value: &mut bool, label: &str) -> egui::Response {
    ui.add_space(6.0);
    let w = ui.available_width();
    let g = ui.painter().layout(label.to_string(), FontId::proportional(14.0), pal.text, (w - 23.0).max(40.0));
    let size = Vec2::new(23.0 + g.size().x, g.size().y.max(18.0));
    let (rect, mut r) = ui.allocate_exact_size(size, Sense::click());
    if r.clicked() {
        *value = !*value;
        r.mark_changed();
    }
    let first_line = g.rows.first().map(|row| row.height()).unwrap_or(18.0);
    let b = Rect::from_center_size(Pos2::new(rect.left() + 7.5, rect.top() + first_line.max(18.0) / 2.0), Vec2::splat(15.0));
    if *value {
        ui.painter().rect_filled(b, CornerRadius::same(3), pal.accent);
        let pts = [b.left_top() + Vec2::new(3.5, 7.8), b.left_top() + Vec2::new(6.3, 10.6), b.left_top() + Vec2::new(11.5, 4.6)];
        ui.painter().line(pts.to_vec(), Stroke::new(1.8, pal.on_accent));
    } else {
        let border = if r.hovered() { pal.accent } else { pal.border_strong };
        ui.painter().rect(b, CornerRadius::same(3), pal.bg, Stroke::new(1.0, border), StrokeKind::Inside);
    }
    ui.painter().galley(Pos2::new(rect.left() + 23.0, rect.top() + (size.y - g.size().y) / 2.0), g, pal.text);
    ui.add_space(6.0);
    r
}

/// A radio choice with its label: a 15 px ring, the accent dot when chosen.
pub fn radio(ui: &mut egui::Ui, pal: &Palette, on: bool, label: &str) -> egui::Response {
    ui.add_space(4.0);
    let g = ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(14.0), pal.text);
    let size = Vec2::new(23.0 + g.size().x, g.size().y.max(18.0));
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    let c = Pos2::new(rect.left() + 7.5, rect.center().y);
    let ring = if on || r.hovered() { pal.accent } else { pal.border_strong };
    ui.painter().circle(c, 7.0, pal.bg, Stroke::new(1.0, ring));
    if on {
        ui.painter().circle_filled(c, 4.0, pal.accent);
    }
    ui.painter().galley(Pos2::new(rect.left() + 23.0, rect.center().y - g.size().y / 2.0), g, pal.text);
    ui.add_space(4.0);
    r
}

// ---------------------------------------------------------------------------------------
// lists, bars, chips

/// A bordered box on the page's background (`.item-list`, `.ren-list`, `.dup-list`).
pub fn list_frame(pal: &Palette) -> egui::Frame {
    egui::Frame::NONE.fill(pal.bg).stroke(Stroke::new(1.0, pal.border)).corner_radius(CornerRadius::same(8)).inner_margin(egui::Margin::symmetric(10, 6))
}

/// The items a dialog acts on (`.item-list`): up to 50 lines of 12.5 px, at most 160 px high.
pub fn item_list(ui: &mut egui::Ui, pal: &Palette, items: &[String]) {
    ui.add_space(8.0);
    list_frame(pal).show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::ScrollArea::vertical().max_height(148.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for it in items.iter().take(50) {
                ui.add(egui::Label::new(RichText::new(it).size(12.5).color(pal.text)).truncate());
            }
            if items.len() > 50 {
                ui.label(RichText::new(crate::i18n::trf("… and {} more", &[&(items.len() - 50)])).size(12.5).color(pal.subtle));
            }
        });
    });
    ui.add_space(8.0);
}

/// The state of a progress bar: its fill colour.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Bar {
    Running,
    Paused,
    Done,
    Failed,
}

/// A progress bar (`.pbar`): a pill on the raised surface, filled with the accent's
/// gradient (amber when paused, green when done, red when failed).
pub fn pbar(ui: &egui::Ui, pal: &Palette, rect: Rect, frac: f32, state: Bar) {
    let h = rect.height();
    let radius = CornerRadius::same((h / 2.0).round() as u8);
    ui.painter().rect_filled(rect, radius, pal.surface3);
    let w = (rect.width() * frac.clamp(0.0, 1.0)).round();
    if w < 1.0 {
        return;
    }
    let fill = Rect::from_min_size(rect.min, Vec2::new(w.max(h), h));
    match state {
        Bar::Running => {
            // the accent to the second accent, across the filled part
            let r = h / 2.0;
            ui.painter().rect_filled(Rect::from_min_size(fill.min, Vec2::new(h, h)), radius, pal.accent);
            if fill.width() > h {
                let mid = Rect::from_min_max(Pos2::new(fill.left() + r, fill.top()), Pos2::new(fill.right() - r, fill.bottom()));
                let mut mesh = egui::Mesh::default();
                mesh.colored_vertex(mid.left_top(), pal.accent);
                mesh.colored_vertex(mid.right_top(), pal.accent2);
                mesh.colored_vertex(mid.right_bottom(), pal.accent2);
                mesh.colored_vertex(mid.left_bottom(), pal.accent);
                mesh.add_triangle(0, 1, 2);
                mesh.add_triangle(0, 2, 3);
                ui.painter().add(egui::Shape::mesh(mesh));
                ui.painter().rect_filled(Rect::from_min_size(Pos2::new(fill.right() - h, fill.top()), Vec2::new(h, h)), radius, pal.accent2);
            }
        }
        Bar::Paused => {
            ui.painter().rect_filled(fill, radius, pal.warn);
        }
        Bar::Done => {
            ui.painter().rect_filled(fill, radius, pal.ok);
        }
        Bar::Failed => {
            ui.painter().rect_filled(fill, radius, pal.crit);
        }
    }
}

/// The tone of a chip.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChipTone {
    Accent,
    Warn,
    Ok,
    Crit,
}

/// A state chip (`.chip`: 10.5 px, 700, capitals, a pill on the soft colour).
pub fn chip(ui: &mut egui::Ui, pal: &Palette, text: &str, tone: ChipTone) -> egui::Response {
    let (bg, fg) = match tone {
        ChipTone::Accent => (pal.accent_soft(), pal.accent),
        ChipTone::Warn => (pal.warn_soft(), pal.warn),
        ChipTone::Ok => (pal.ok_soft(), pal.ok),
        ChipTone::Crit => (pal.crit_soft(), pal.crit),
    };
    let g = caps(ui, text, 10.5, 0.04, fg, true);
    let (rect, r) = ui.allocate_exact_size(Vec2::new(g.size().x + 14.0, 17.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(9), bg);
    ui.painter().galley(rect.center() - g.size() / 2.0, g, fg);
    r
}

/// A section title in small capitals (`.side-title`: 10.5 px, 600, spaced .08 em, the faint
/// text), `right` on the right of it in the same style; 10 px above, 6 below.
pub fn side_title(ui: &mut egui::Ui, pal: &Palette, text: &str, right: Option<&str>) -> Rect {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 31.0), Sense::hover());
    side_title_at(ui, pal, rect, text, right);
    rect
}

/// [`side_title`] painted in a rect laid out already (31 px high).
pub fn side_title_at(ui: &egui::Ui, pal: &Palette, rect: Rect, text: &str, right: Option<&str>) {
    let y = rect.top() + 10.0 + 7.5;
    let g = caps(ui, text, 10.5, 0.08, pal.subtle, true);
    ui.painter().galley(Pos2::new(rect.left() + 10.0, y - g.size().y / 2.0), g, pal.subtle);
    if let Some(r) = right {
        let g = caps(ui, r, 10.5, 0.08, pal.subtle, true);
        ui.painter().galley(Pos2::new(rect.right() - 10.0 - g.size().x, y - g.size().y / 2.0), g, pal.subtle);
    }
}

/// A small number input (`.field.inline input[type=number]`): the input's look, dragged or
/// typed.
pub fn number<N: egui::emath::Numeric>(ui: &mut egui::Ui, pal: &Palette, value: &mut N, range: std::ops::RangeInclusive<N>, width: f32) -> egui::Response {
    ui.scope(|ui| {
        let v = ui.visuals_mut();
        for st in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] {
            st.bg_fill = pal.bg;
            st.weak_bg_fill = pal.bg;
            st.corner_radius = CornerRadius::same(7);
            st.expansion = 0.0;
            st.fg_stroke = Stroke::new(1.0, pal.text);
        }
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, pal.border_strong);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, pal.border_strong);
        v.widgets.active.bg_stroke = Stroke::new(1.0, pal.accent);
        v.selection.stroke = Stroke::new(1.0, pal.accent);
        ui.spacing_mut().button_padding = Vec2::new(6.0, 4.0);
        // a field to type in, not dragged: no ↔ cursor, the text one
        let r = ui.add_sized([width, 28.0], egui::DragValue::new(value).range(range).speed(0.0));
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        r
    })
    .inner
}

/// A label before a control on the same line (`.field.inline > span`: 12 px, muted).
pub fn inline_label(ui: &mut egui::Ui, pal: &Palette, text: &str) {
    ui.label(RichText::new(text).size(12.0).color(pal.muted));
}

/// The frame of a dialog laid out in one block (the tools' windows): `dlg_frame` with the
/// dialog's margins.
pub fn win_frame(pal: &Palette) -> egui::Frame {
    dlg_frame(pal).inner_margin(egui::Margin { left: 18, right: 18, top: 16, bottom: 16 })
}

/// The head of a window drawn in `win_frame`: the icon tile, the title, a close button when
/// `close` (true when clicked); 8 px under it.
pub fn window_head(ui: &mut egui::Ui, pal: &Palette, glyph: &str, title: &str, tone: Tone, close: bool) -> bool {
    let mut clicked = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        icon_tile(ui, pal, glyph, tone, 36.0);
        if close {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                clicked = icon_btn(ui, pal, crate::ui::G_CLOSE, crate::i18n::tr("Close"), true, false).clicked();
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(title).font(bold(16.0)).color(pal.text)).truncate());
                });
            });
        } else {
            ui.add(egui::Label::new(RichText::new(title).font(bold(16.0)).color(pal.text)).truncate());
        }
    });
    ui.add_space(8.0);
    clicked
}

/// A modal dialog in one block (`modal` with the dialog's margins): its content draws
/// `window_head` first.
pub fn modal_block<R>(ctx: &egui::Context, id: egui::Id, pal: &Palette, width: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> egui::ModalResponse<R> {
    let w = width.min(ctx.content_rect().width() * 0.94) - 36.0;
    egui::Modal::new(id).frame(win_frame(pal)).backdrop_color(Color32::from_rgba_unmultiplied(5, 7, 10, 140)).show(ctx, |ui| {
        ui.set_width(w);
        add(ui)
    })
}

/// The palette of the theme `ui` is drawn in (for helpers that are not handed one).
pub fn pal_of(ui: &egui::Ui) -> Palette {
    if ui.visuals().dark_mode { crate::theme::DARK } else { crate::theme::LIGHT }
}

/// A row of a menu (rynas's `.menu button`): 30 px, the icon at 19 px, the label at 14 px,
/// the key on the right in monospace; filled with the selection colour under the pointer,
/// red for what deletes.
pub fn menu_row(ui: &mut egui::Ui, pal: &Palette, glyph_name: &str, label: &str, key: &str, danger: bool) -> egui::Response {
    // rynas's menus: 220 to 320 px wide, wider for a long row; every row as wide as the
    // widest (remembered from the frame before, so the rows above a long one match it)
    let natural = 36.0
        + ui.painter().layout_no_wrap(label.to_string(), FontId::proportional(14.0), pal.text).size().x
        + if key.is_empty() { 16.0 } else { 28.0 + ui.painter().layout_no_wrap(key.to_string(), FontId::monospace(11.5), pal.text).size().x };
    let mem = ui.scope_id().with("menu-row-w");
    let before = ui.ctx().data(|d| d.get_temp::<f32>(mem)).unwrap_or(0.0);
    let w = ui.available_width().clamp(220.0, 320.0).max(ui.min_rect().width()).max(natural).max(before);
    if w > before {
        ui.ctx().data_mut(|d| d.insert_temp(mem, w));
    }
    let (rect, r) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click());
    let hot = r.hovered();
    if hot {
        ui.painter().rect_filled(rect, CornerRadius::same(6), if danger { pal.crit_soft() } else { pal.sel });
    }
    let fg = if danger { pal.crit } else { pal.text };
    if !glyph_name.is_empty() {
        let ic = if danger {
            pal.crit
        } else if hot {
            pal.text
        } else {
            pal.muted
        };
        glyph(ui.painter(), rect.left_center() + Vec2::new(19.0, 0.0), 16.0, glyph_name, ic);
    }
    ui.painter().text(rect.left_center() + Vec2::new(36.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(14.0), fg);
    if !key.is_empty() {
        ui.painter().text(
            rect.right_center() - Vec2::new(10.0, 0.0),
            Align2::RIGHT_CENTER,
            key,
            FontId::monospace(11.5),
            if hot { pal.muted } else { pal.subtle },
        );
    }
    r
}

/// The line between groups of a menu (`.menu hr`).
pub fn menu_sep(ui: &mut egui::Ui, pal: &Palette) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 9.0), Sense::hover());
    ui.painter().hline(r.x_range().shrink(6.0), r.center().y, Stroke::new(1.0, pal.border));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabular_digits_are_all_as_wide() {
        let ctx = egui::Context::default();
        crate::setup_fonts(&ctx);
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        let width = |text: &str, font: FontId| ctx.fonts_mut(|f| f.layout_no_wrap(text.into(), font, Color32::WHITE).size().x);
        for font in [tnum(12.5), tnum_bold(22.0)] {
            assert!((width("1111", font.clone()) - width("8888", font.clone())).abs() < 0.01);
            // the letters are Inter's own
            assert!((width("GiB", font.clone()) - width("GiB", FontId::proportional(font.size))).abs() < 1.0);
        }
        // the plain font keeps its narrow 1
        assert!(width("1111", FontId::proportional(12.5)) < width("8888", FontId::proportional(12.5)) - 1.0);
    }
}
