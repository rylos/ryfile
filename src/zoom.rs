//! The image viewer of the quick look (rynas's zoom.js): fits the picture to the window
//! by default, zooms with the wheel (around the pointer), the buttons or + - 0 1, pans by
//! dragging, and a double click switches between fit and 100%.

use crate::egui::{self, Color32, CursorIcon, Pos2, Rect, Sense, TextureHandle, Vec2};

const MIN: f32 = 0.05;
const MAX: f32 = 16.0;

pub struct ImageView {
    /// screen points per image pixel
    pub scale: f32,
    /// following the window's size: the picture fitted
    pub fitted: bool,
    /// the picture's top left corner, from the stage's
    off: Vec2,
    stage: Rect,
    /// the picture's own size in pixels (the texture may be smaller)
    natural: Vec2,
}

impl Default for ImageView {
    fn default() -> Self {
        ImageView { scale: 1.0, fitted: true, off: Vec2::ZERO, stage: Rect::NOTHING, natural: Vec2::splat(1.0) }
    }
}

impl ImageView {
    fn fit_scale(&self) -> f32 {
        (self.stage.width() / self.natural.x).min(self.stage.height() / self.natural.y).min(1.0)
    }

    /// Centred when smaller than the stage, never leaving a gap at an edge when bigger.
    fn clamp(&mut self) {
        let size = self.natural * self.scale;
        let s = self.stage.size();
        self.off.x = if size.x <= s.x { (s.x - size.x) / 2.0 } else { self.off.x.clamp(s.x - size.x, 0.0) };
        self.off.y = if size.y <= s.y { (s.y - size.y) / 2.0 } else { self.off.y.clamp(s.y - size.y, 0.0) };
    }

    /// Zoom to `next`, keeping the image point under `at` (the stage's centre by default) in place.
    fn zoom_at(&mut self, next: f32, at: Option<Pos2>) {
        let next = next.clamp(MIN, MAX);
        let p = at.map(|a| a - self.stage.min).unwrap_or(self.stage.size() / 2.0);
        self.off = p - (p - self.off) * (next / self.scale);
        self.scale = next;
        self.fitted = false;
        self.clamp();
    }

    pub fn fit(&mut self) {
        self.scale = self.fit_scale();
        self.fitted = true;
        self.clamp();
    }

    pub fn actual(&mut self) {
        self.zoom_at(1.0, None);
    }

    pub fn zoom_in(&mut self) {
        self.zoom_at(self.scale * 1.25, None);
    }

    pub fn zoom_out(&mut self) {
        self.zoom_at(self.scale / 1.25, None);
    }

    /// Bigger than the stage: dragging moves it.
    fn pannable(&self) -> bool {
        let size = self.natural * self.scale;
        size.x > self.stage.width() + 1.0 || size.y > self.stage.height() + 1.0
    }

    /// The picture on all of `ui`'s space; returns true for a click beside it (rynas closes
    /// the quick look then).
    pub fn show(&mut self, ui: &mut egui::Ui, tex: &TextureHandle, natural: Vec2) -> bool {
        let stage = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(stage, Sense::click_and_drag());
        let first = self.stage == Rect::NOTHING || self.natural != natural;
        let resized = self.stage.size() != stage.size();
        self.natural = natural.max(Vec2::splat(1.0));
        self.stage = stage;
        if first || (resized && self.fitted) {
            self.fit();
        } else if resized {
            self.clamp();
        }
        if resp.hovered() {
            let (scroll, pos) = ui.input(|i| (i.smooth_scroll_delta.y, i.pointer.hover_pos()));
            if scroll != 0.0 {
                self.zoom_at(self.scale * (scroll * 0.003).exp(), pos);
            }
        }
        if resp.double_clicked() {
            if self.fitted && self.fit_scale() < 1.0 {
                self.zoom_at(1.0, resp.interact_pointer_pos());
            } else {
                self.fit();
            }
        } else if resp.dragged() && self.pannable() {
            self.off += resp.drag_delta();
            self.clamp();
        }
        if self.pannable() {
            ui.ctx().set_cursor_icon(if resp.dragged() { CursorIcon::Grabbing } else { CursorIcon::Grab });
        }
        let r = Rect::from_min_size(stage.min + self.off, self.natural * self.scale);
        ui.painter_at(stage).image(tex.id(), r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        resp.clicked() && !self.pannable() && !resp.interact_pointer_pos().is_some_and(|p| r.contains(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(stage: Vec2, natural: Vec2) -> ImageView {
        let mut v = ImageView { stage: Rect::from_min_size(Pos2::new(10.0, 20.0), stage), natural, ..Default::default() };
        v.fit();
        v
    }

    #[test]
    fn fits_and_centres() {
        let v = view(Vec2::new(800.0, 600.0), Vec2::new(4000.0, 2000.0));
        assert_eq!(v.scale, 0.2);
        assert_eq!(v.off, Vec2::new(0.0, 100.0));
        // a small picture is never enlarged to fit
        let v = view(Vec2::new(800.0, 600.0), Vec2::new(100.0, 50.0));
        assert_eq!(v.scale, 1.0);
        assert_eq!(v.off, Vec2::new(350.0, 275.0));
    }

    #[test]
    fn zooms_around_the_pointer() {
        let mut v = view(Vec2::new(800.0, 600.0), Vec2::new(4000.0, 2000.0));
        // the image point under the pointer stays under it
        let at = Pos2::new(10.0 + 200.0, 20.0 + 300.0);
        let before = (at - v.stage.min - v.off) / v.scale;
        v.zoom_at(1.0, Some(at));
        let after = (at - v.stage.min - v.off) / v.scale;
        assert!((before - after).length() < 0.01);
        assert!(!v.fitted);
        v.zoom_at(1000.0, None);
        assert_eq!(v.scale, MAX);
        v.fit();
        assert!(v.fitted);
    }

    #[test]
    fn panning_stops_at_the_edges() {
        let mut v = view(Vec2::new(800.0, 600.0), Vec2::new(4000.0, 2000.0));
        v.actual();
        v.off = Vec2::new(500.0, -5000.0);
        v.clamp();
        assert_eq!(v.off, Vec2::new(0.0, 600.0 - 2000.0));
    }
}
