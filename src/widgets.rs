//! The controls of rynas's dialogs, drawn the same way here: the settings row (a label, a
//! small hint under it, the control on the right, a line between rows), the switch, the
//! segmented buttons and the side navigation.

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
    let bg = if *on { pal.accent } else { pal.surface_hover };
    let border = if *on { pal.accent } else { pal.border };
    ui.painter().rect(rect, CornerRadius::same(10), bg, Stroke::new(1.0, border), StrokeKind::Inside);
    let x = egui::lerp(rect.left() + 9.0..=rect.right() - 9.0, t);
    let knob = if *on { if pal.dark { pal.bg } else { Color32::WHITE } } else { pal.muted };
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
    let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(ctl_rect).id_salt(("set-row-ctl", label)).layout(egui::Layout::right_to_left(egui::Align::Center)));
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
    let mut changed = false;
    let font = FontId::proportional(13.0);
    let widths: Vec<f32> = options.iter().map(|(_, l)| ui.fonts_mut(|f| f.layout_no_wrap(l.to_string(), font.clone(), Color32::WHITE).size().x) + 18.0).collect();
    let total: f32 = widths.iter().sum();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, 26.0), Sense::hover());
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
            ui.painter().rect_filled(r.shrink(1.0), radius, pal.accent.gamma_multiply(0.18));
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
pub fn nav(ui: &mut egui::Ui, pal: &Palette, glyph: &str, label: &str, on: bool) -> bool {
    let (rect, r) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    if on {
        ui.painter().rect_filled(rect, CornerRadius::same(7), pal.accent.gamma_multiply(0.18));
    } else if r.hovered() {
        ui.painter().rect_filled(rect, CornerRadius::same(7), pal.surface2);
    }
    let fg = if on || r.hovered() { pal.text } else { pal.muted };
    ui.painter().text(rect.left_center() + Vec2::new(18.0, 0.0), Align2::CENTER_CENTER, glyph, FontId::new(15.0, FontFamily::Name("icons".into())), fg);
    ui.painter().text(rect.left_center() + Vec2::new(36.0, 0.0), Align2::LEFT_CENTER, label, FontId::proportional(14.0), fg);
    r.clicked()
}

/// A section title inside a dialog page.
pub fn title(ui: &mut egui::Ui, pal: &Palette, text: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(text).size(15.0).strong().color(pal.text));
    ui.add_space(2.0);
}
