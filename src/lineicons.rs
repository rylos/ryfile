//! rynas's line icons drawn as strokes: the SVG of each one (`lineicons_data.rs`: paths,
//! rects and circles on a 24×24 grid, stroke 1.8, round ends) turned into polylines once and
//! painted at any size. A glyph written `@name` anywhere the chrome takes a glyph (see
//! `widgets::glyph`) is one of these; any other string is a glyph of the icon font.

use crate::egui::{Color32, Painter, Pos2, Shape, Stroke, pos2, vec2};
use std::collections::HashMap;
use std::sync::OnceLock;

/// A line of an icon: its points on the 24×24 grid, closed or not.
type Line = (Vec<Pos2>, bool);

fn table() -> &'static HashMap<&'static str, Vec<Line>> {
    static T: OnceLock<HashMap<&'static str, Vec<Line>>> = OnceLock::new();
    T.get_or_init(|| crate::lineicons_data::ICONS.iter().map(|(k, svg)| (*k, parse_svg(svg))).collect())
}

/// Paints icon `name` `size` px square around `center` (rynas's `svg.i`: 16 px, a 1.8 stroke
/// on the 24 grid). False when there is no such icon.
pub fn paint(painter: &Painter, center: Pos2, size: f32, name: &str, color: Color32) -> bool {
    paint_turned(painter, center, size, name, color, 0.0)
}

/// `paint` turned by `angle` radians around its centre (an arrow that opens).
pub fn paint_turned(painter: &Painter, center: Pos2, size: f32, name: &str, color: Color32, angle: f32) -> bool {
    let Some(lines) = table().get(name) else { return false };
    let k = size / 24.0;
    let w = (1.8 * k).max(1.0);
    let stroke = Stroke::new(w, color);
    let (sn, cs) = angle.sin_cos();
    let map = |p: &Pos2| {
        let (x, y) = ((p.x - 12.0) * k, (p.y - 12.0) * k);
        center + vec2(x * cs - y * sn, x * sn + y * cs)
    };
    for (pts, closed) in lines {
        if pts.len() < 2 {
            continue;
        }
        let first = pts[0];
        // a dot (`h.01`): a round end of the stroke's width
        if pts.iter().all(|p| (p.x - first.x).abs() < 0.05 && (p.y - first.y).abs() < 0.05) {
            painter.circle_filled(map(&first), w * 0.6, color);
            continue;
        }
        let v: Vec<Pos2> = pts.iter().map(map).collect();
        if *closed {
            painter.add(Shape::closed_line(v, stroke));
        } else {
            let (a, b) = (v[0], v[v.len() - 1]);
            painter.add(Shape::line(v, stroke));
            // round ends
            painter.circle_filled(a, w / 2.0, color);
            painter.circle_filled(b, w / 2.0, color);
        }
    }
    true
}

fn attr(el: &str, name: &str) -> Option<f32> {
    let key = format!(" {name}=\"");
    let i = el.find(&key)? + key.len();
    el[i..].split('"').next()?.parse().ok()
}

fn parse_svg(svg: &str) -> Vec<Line> {
    let mut out = Vec::new();
    for el in svg.split('<').filter(|e| !e.trim().is_empty()) {
        if el.starts_with("path") {
            let key = " d=\"";
            if let Some(i) = el.find(key) {
                let d = el[i + key.len()..].split('"').next().unwrap_or("");
                out.extend(parse_path(d));
            }
        } else if el.starts_with("rect") {
            let (x, y) = (attr(el, "x").unwrap_or(0.0), attr(el, "y").unwrap_or(0.0));
            let (w, h) = (attr(el, "width").unwrap_or(0.0), attr(el, "height").unwrap_or(0.0));
            let r = attr(el, "rx").unwrap_or(0.0).min(w / 2.0).min(h / 2.0);
            out.push((rounded_rect(x, y, w, h, r), true));
        } else if el.starts_with("circle") {
            let (cx, cy, r) = (attr(el, "cx").unwrap_or(0.0), attr(el, "cy").unwrap_or(0.0), attr(el, "r").unwrap_or(0.0));
            let n = ((r * 6.0) as usize).clamp(12, 48);
            let pts = (0..n).map(|i| {
                let a = std::f32::consts::TAU * i as f32 / n as f32;
                pos2(cx + r * a.cos(), cy + r * a.sin())
            });
            out.push((pts.collect(), true));
        }
    }
    out
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Vec<Pos2> {
    if r <= 0.0 {
        return vec![pos2(x, y), pos2(x + w, y), pos2(x + w, y + h), pos2(x, y + h)];
    }
    let mut v = Vec::new();
    let corner = |v: &mut Vec<Pos2>, cx: f32, cy: f32, a0: f32| {
        for i in 0..=6 {
            let a = (a0 + 90.0 * i as f32 / 6.0).to_radians();
            v.push(pos2(cx + r * a.cos(), cy + r * a.sin()));
        }
    };
    corner(&mut v, x + w - r, y + r, -90.0);
    corner(&mut v, x + w - r, y + h - r, 0.0);
    corner(&mut v, x + r, y + h - r, 90.0);
    corner(&mut v, x + r, y + r, 180.0);
    v
}

/// The numbers and commands of a path's `d`.
struct Tokens<'a> {
    s: &'a [u8],
    i: usize,
}

impl Tokens<'_> {
    fn skip(&mut self) {
        while self.i < self.s.len() && (self.s[self.i] == b' ' || self.s[self.i] == b',' || self.s[self.i] == b'\n') {
            self.i += 1;
        }
    }
    fn command(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }
    fn at_number(&mut self) -> bool {
        self.skip();
        self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'-' || *c == b'.' || *c == b'+')
    }
    fn number(&mut self) -> f32 {
        self.skip();
        let start = self.i;
        let mut seen_dot = false;
        let mut seen_e = false;
        if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
            self.i += 1;
        }
        while let Some(&c) = self.s.get(self.i) {
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !seen_dot && !seen_e {
                seen_dot = true;
                self.i += 1;
            } else if (c == b'e' || c == b'E') && !seen_e {
                seen_e = true;
                self.i += 1;
                if matches!(self.s.get(self.i), Some(b'-' | b'+')) {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.s[start..self.i]).ok().and_then(|t| t.parse().ok()).unwrap_or(0.0)
    }
    /// An arc's flag: one character, 0 or 1, maybe with no space after it.
    fn flag(&mut self) -> bool {
        self.skip();
        let c = self.s.get(self.i).copied().unwrap_or(b'0');
        self.i += 1;
        c == b'1'
    }
}

fn parse_path(d: &str) -> Vec<Line> {
    let mut t = Tokens { s: d.as_bytes(), i: 0 };
    let mut out: Vec<Line> = Vec::new();
    let mut cur: Vec<Pos2> = Vec::new();
    let mut p = pos2(0.0, 0.0);
    let mut start = p;
    let mut last_ctrl: Option<Pos2> = None;
    let mut cmd = b'M';
    let flush = |cur: &mut Vec<Pos2>, out: &mut Vec<Line>, closed: bool| {
        if cur.len() > 1 {
            out.push((std::mem::take(cur), closed));
        } else {
            cur.clear();
        }
    };
    loop {
        if let Some(c) = t.command() {
            cmd = c;
        } else if !t.at_number() {
            break;
        }
        let rel = cmd.is_ascii_lowercase();
        let base = if rel { p } else { pos2(0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            b'M' => {
                flush(&mut cur, &mut out, false);
                let (x, y) = (t.number(), t.number());
                p = pos2(base.x + x, base.y + y);
                start = p;
                cur.push(p);
                // more pairs after a move are lines
                cmd = if rel { b'l' } else { b'L' };
                last_ctrl = None;
            }
            b'L' => {
                let (x, y) = (t.number(), t.number());
                p = pos2(base.x + x, base.y + y);
                cur.push(p);
                last_ctrl = None;
            }
            b'H' => {
                let x = t.number();
                p = pos2(if rel { p.x + x } else { x }, p.y);
                cur.push(p);
                last_ctrl = None;
            }
            b'V' => {
                let y = t.number();
                p = pos2(p.x, if rel { p.y + y } else { y });
                cur.push(p);
                last_ctrl = None;
            }
            b'C' | b'S' => {
                let c1 = if cmd.to_ascii_uppercase() == b'C' {
                    let (x, y) = (t.number(), t.number());
                    pos2(base.x + x, base.y + y)
                } else {
                    last_ctrl.map(|c| p + (p - c)).unwrap_or(p)
                };
                let (x2, y2) = (t.number(), t.number());
                let (x, y) = (t.number(), t.number());
                let c2 = pos2(base.x + x2, base.y + y2);
                let end = pos2(base.x + x, base.y + y);
                for i in 1..=10 {
                    let s = i as f32 / 10.0;
                    let u = 1.0 - s;
                    let q = p.to_vec2() * (u * u * u) + c1.to_vec2() * (3.0 * u * u * s) + c2.to_vec2() * (3.0 * u * s * s) + end.to_vec2() * (s * s * s);
                    cur.push(q.to_pos2());
                }
                last_ctrl = Some(c2);
                p = end;
            }
            b'A' => {
                let (rx, ry, rot) = (t.number(), t.number(), t.number());
                let (large, sweep) = (t.flag(), t.flag());
                let (x, y) = (t.number(), t.number());
                let end = pos2(base.x + x, base.y + y);
                arc(&mut cur, p, end, rx, ry, rot, large, sweep);
                p = end;
                last_ctrl = None;
            }
            b'Z' => {
                flush(&mut cur, &mut out, true);
                p = start;
                cur.push(p);
                last_ctrl = None;
            }
            _ => break,
        }
    }
    flush(&mut cur, &mut out, false);
    out
}

/// An SVG elliptical arc from `a` to `b`, as points (the endpoint parametrization of SVG 1.1 F.6.5).
#[allow(clippy::too_many_arguments)]
fn arc(out: &mut Vec<Pos2>, a: Pos2, b: Pos2, rx: f32, ry: f32, rot: f32, large: bool, sweep: bool) {
    let (mut rx, mut ry) = (rx.abs(), ry.abs());
    if rx < 1e-4 || ry < 1e-4 {
        out.push(b);
        return;
    }
    let phi = rot.to_radians();
    let (cs, sn) = (phi.cos(), phi.sin());
    let dx = (a.x - b.x) / 2.0;
    let dy = (a.y - b.y) / 2.0;
    let x1 = cs * dx + sn * dy;
    let y1 = -sn * dx + cs * dy;
    let lam = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lam > 1.0 {
        rx *= lam.sqrt();
        ry *= lam.sqrt();
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut co = (num / den).max(0.0).sqrt();
    if large == sweep {
        co = -co;
    }
    let cx1 = co * rx * y1 / ry;
    let cy1 = -co * ry * x1 / rx;
    let cx = cs * cx1 - sn * cy1 + (a.x + b.x) / 2.0;
    let cy = sn * cx1 + cs * cy1 + (a.y + b.y) / 2.0;
    let ang = |ux: f32, uy: f32, vx: f32, vy: f32| {
        let d = (ux * vx + uy * vy) / ((ux * ux + uy * uy).sqrt() * (vx * vx + vy * vy).sqrt());
        let s = if ux * vy - uy * vx < 0.0 { -1.0 } else { 1.0 };
        s * d.clamp(-1.0, 1.0).acos()
    };
    let t1 = ang(1.0, 0.0, (x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut dt = ang((x1 - cx1) / rx, (y1 - cy1) / ry, (-x1 - cx1) / rx, (-y1 - cy1) / ry);
    if !sweep && dt > 0.0 {
        dt -= std::f32::consts::TAU;
    } else if sweep && dt < 0.0 {
        dt += std::f32::consts::TAU;
    }
    let n = ((dt.abs() * rx.max(ry)) as usize).clamp(4, 40);
    for i in 1..=n {
        let th = t1 + dt * i as f32 / n as f32;
        let (x, y) = (rx * th.cos(), ry * th.sin());
        out.push(pos2(cs * x - sn * y + cx, sn * x + cs * y + cy));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_icon_parses() {
        for (name, svg) in crate::lineicons_data::ICONS {
            let lines = super::parse_svg(svg);
            assert!(!lines.is_empty(), "{name}: nothing drawn");
            for (pts, _) in &lines {
                for p in pts {
                    assert!(p.x > -2.0 && p.x < 26.0 && p.y > -2.0 && p.y < 26.0, "{name}: a point off the grid {p:?}");
                }
            }
        }
    }
}
