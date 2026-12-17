//! The rynas palette, dark and light, applied to egui; the eza colours of names.

use crate::egui::{Color32, CornerRadius, Stroke, Visuals};
use crate::icons::Tint;

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    #[allow(dead_code)]
    pub bg: Color32,
    pub bg_sunken: Color32,
    pub surface: Color32,
    #[allow(dead_code)]
    pub surface_nav: Color32,
    pub surface_hover: Color32,
    pub surface2: Color32,
    /// raised controls, hovered crumbs and buttons (rynas's --surface-3)
    pub surface3: Color32,
    pub striped: Color32,
    pub border: Color32,
    /// the border of inputs, dialogs and menus (--border-strong)
    pub border_strong: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub subtle: Color32,
    pub accent: Color32,
    /// the second colour of progress bars (--accent-2)
    pub accent2: Color32,
    /// text on an accent fill (--on-accent)
    pub on_accent: Color32,
    pub sel: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub crit: Color32,
    pub t_text: Color32,
    pub t_red: Color32,
    pub t_green: Color32,
    pub t_yellow: Color32,
    pub t_blue: Color32,
    pub t_purple: Color32,
    pub t_cyan: Color32,
    #[allow(dead_code)]
    pub t_white: Color32,
    pub t_gray: Color32,
    pub t_sys: Color32,
}

const fn hex(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const DARK: Palette = Palette {
    dark: true,
    bg: hex(0x14171c),
    bg_sunken: hex(0x0f1216),
    surface: hex(0x1c2027),
    surface_nav: hex(0x111418),
    surface_hover: hex(0x2a303c),
    surface2: hex(0x222731),
    surface3: hex(0x2a303c),
    striped: hex(0x191d23),
    border: hex(0x2e3440),
    border_strong: hex(0x727b90),
    text: hex(0xe4e7ec),
    muted: hex(0xb0b8c4),
    subtle: hex(0x98a2b3),
    accent: hex(0x5b9cf5),
    accent2: hex(0x978af7),
    on_accent: hex(0x14171c),
    sel: hex(0x203253),
    ok: hex(0x3cc47c),
    warn: hex(0xe7a93a),
    crit: hex(0xf37575),
    t_text: hex(0xe4e7ec),
    t_red: hex(0xda8199),
    t_green: hex(0xa6e3a1),
    t_yellow: hex(0xf9e2af),
    t_blue: hex(0x89b4fa),
    t_purple: hex(0xf5c2e7),
    t_cyan: hex(0x89dceb),
    t_white: hex(0xbac2de),
    t_gray: hex(0x949bae),
    t_sys: hex(0x959cb2),
};

pub const LIGHT: Palette = Palette {
    dark: false,
    bg: hex(0xe6e7ed),
    bg_sunken: hex(0xd5d6db),
    surface: hex(0xffffff),
    surface_nav: hex(0xfafafa),
    surface_hover: hex(0xe9ebf2),
    surface2: hex(0xf4f5f8),
    surface3: hex(0xd5d6db),
    striped: hex(0xf4f5f8),
    border: hex(0xd5d6db),
    border_strong: hex(0x7c7f8c),
    text: hex(0x343b58),
    muted: hex(0x40434f),
    subtle: hex(0x5f6273),
    accent: hex(0x2959aa),
    accent2: hex(0x5a3e8e),
    on_accent: hex(0xffffff),
    sel: hex(0xc9d6ee),
    ok: hex(0x1f6f61),
    warn: hex(0x8a5a00),
    crit: hex(0x8c4351),
    t_text: hex(0x343b58),
    t_red: hex(0x8c4351),
    t_green: hex(0x1f6f61),
    t_yellow: hex(0x8a5a00),
    t_blue: hex(0x2959aa),
    t_purple: hex(0x7847bd),
    t_cyan: hex(0x0f6f8a),
    t_white: hex(0x40434f),
    t_gray: hex(0x8c8fa1),
    t_sys: hex(0x5f6273),
};

impl Palette {
    /// rynas's --accent-soft: the accent at 16 % over the surface
    pub fn accent_soft(&self) -> Color32 {
        crate::ui::mix(self.surface, self.accent, 0.16)
    }
    /// --crit-soft
    pub fn crit_soft(&self) -> Color32 {
        crate::ui::mix(self.surface, self.crit, 0.16)
    }
    /// --ok-soft
    pub fn ok_soft(&self) -> Color32 {
        crate::ui::mix(self.surface, self.ok, 0.18)
    }
    /// --warn-soft
    pub fn warn_soft(&self) -> Color32 {
        crate::ui::mix(self.surface, self.warn, 0.18)
    }

    /// The colour of a file's colour label (marks.rs `LABELS`): the terminal colours where
    /// they differ enough, an orange and a grey of their own.
    pub fn label(&self, i: usize) -> Color32 {
        let dark = [self.crit, hex(0xf0a35e), hex(0xf2d36b), hex(0x7fcf8b), self.accent, hex(0xb592f0), hex(0x8b93a3)];
        let light = [hex(0xc93c3c), hex(0xd9771e), hex(0xb89100), hex(0x2f9e44), self.accent, hex(0x8250df), hex(0x7a8494)];
        let v = if self.dark { dark } else { light };
        v.get(i).copied().unwrap_or(self.subtle)
    }

    pub fn tint(&self, t: Tint) -> Color32 {
        match t {
            Tint::Plain => self.t_text,
            Tint::Dir => self.t_blue,
            Tint::System => self.t_sys,
            Tint::Link => self.t_cyan,
            Tint::Broken => self.t_red,
            Tint::Exec => self.t_green,
            Tint::Special => self.t_yellow,
            Tint::Image => self.t_purple,
            Tint::Video => self.t_purple,
            Tint::Music => self.t_cyan,
            Tint::Lossless => self.t_cyan,
            Tint::Crypto => self.t_green,
            Tint::Document => self.t_green,
            Tint::Compressed => self.t_red,
            Tint::Temp => self.t_gray,
            Tint::Compiled => self.t_yellow,
            Tint::Build => self.t_yellow,
            Tint::Source => self.t_yellow,
        }
    }

    /// eza's size colours: bytes and kB green, MB yellow, GB red, TB purple
    pub fn size_color(&self, unit: char) -> Color32 {
        match unit {
            'b' | 'k' => self.t_green,
            'M' => self.t_yellow,
            'G' => self.t_red,
            _ => self.t_purple,
        }
    }

    pub fn perm_color(&self, i: usize, c: char) -> Color32 {
        match c {
            'd' => self.t_blue,
            'l' => self.t_cyan,
            'r' => self.t_yellow,
            'w' => self.t_red,
            'x' | 's' | 't' => self.t_green,
            'S' | 'T' => self.t_purple,
            '-' | '.' => self.t_gray,
            _ if i == 0 => self.t_yellow,
            _ => self.t_text,
        }
    }

    pub fn visuals(&self) -> Visuals {
        let mut v = if self.dark { Visuals::dark() } else { Visuals::light() };
        v.override_text_color = Some(self.text);
        v.panel_fill = self.surface;
        v.window_fill = self.surface;
        v.extreme_bg_color = self.bg_sunken;
        v.text_edit_bg_color = Some(self.bg);
        v.faint_bg_color = self.striped;
        v.hyperlink_color = self.accent;
        v.selection.bg_fill = self.sel;
        v.selection.stroke = Stroke::new(1.0, self.accent);
        v.window_stroke = Stroke::new(1.0, self.border);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.warn_fg_color = self.warn;
        v.error_fg_color = self.crit;
        let r = CornerRadius::same(6);
        v.widgets.noninteractive.bg_fill = self.surface;
        v.widgets.noninteractive.weak_bg_fill = self.surface;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.border);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        v.widgets.noninteractive.corner_radius = r;
        v.widgets.inactive.bg_fill = self.surface2;
        v.widgets.inactive.weak_bg_fill = self.surface2;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, self.border);
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, self.text);
        v.widgets.inactive.corner_radius = r;
        v.widgets.hovered.bg_fill = self.surface_hover;
        v.widgets.hovered.weak_bg_fill = self.surface_hover;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, self.accent);
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, self.text);
        v.widgets.hovered.corner_radius = r;
        v.widgets.active.bg_fill = self.sel;
        v.widgets.active.weak_bg_fill = self.sel;
        v.widgets.active.bg_stroke = Stroke::new(1.0, self.accent);
        v.widgets.active.fg_stroke = Stroke::new(1.0, self.text);
        v.widgets.active.corner_radius = r;
        v.widgets.open = v.widgets.active;
        // the buttons egui draws itself look like rynas's `.btn`: an outline in the muted
        // colour on nothing, the raised surface and the text colour under the pointer
        let r7 = CornerRadius::same(7);
        v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, self.muted);
        v.widgets.inactive.corner_radius = r7;
        v.widgets.hovered.weak_bg_fill = self.surface3;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, self.text);
        v.widgets.hovered.corner_radius = r7;
        v.widgets.active.weak_bg_fill = self.surface3;
        v.widgets.active.bg_stroke = Stroke::new(1.0, self.text);
        v.widgets.active.corner_radius = r7;
        v.widgets.open.weak_bg_fill = self.surface3;
        v.widgets.open.corner_radius = r7;
        // crisp text: glyphs on whole pixels, and no alpha boost that makes light text look bold
        v.text_options.subpixel_binning = false;
        v.text_options.font_hinting = true;
        v.text_options.color_transfer_function = text_transfer(self.dark);
        v
    }
}

fn text_transfer(dark: bool) -> crate::egui::epaint::FontColorTransferFunction {
    use crate::egui::epaint::FontColorTransferFunction as F;
    if let Ok(v) = std::env::var("RYFILE_TEXT_GAMMA") {
        return match v.as_str() {
            "off" => F::Off,
            "boost" => F::TwoCoverageMinusCoverageSq,
            g => F::Gamma(g.parse().unwrap_or(1.0)),
        };
    }
    // no alpha boost: light text on dark stays as thin as the font draws it, the sharpest
    let _ = dark;
    F::Off
}
