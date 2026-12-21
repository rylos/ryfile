//! "About ryfile", laid out like rynas's About (rynas-ui/src/about.rs): the logo with the name
//! and the version, what it is, the copyright, the authors, then the links with their icons.
//! Names and the copyright line stay literal in every language.

use crate::egui::{self, Align, Align2, FontId, Layout, Pos2, RichText, Sense, Stroke, TextureHandle, TextureOptions, Vec2};
use crate::i18n::{tr, trf};
use crate::theme::Palette;
use crate::widgets::{self, Btn, Tone};

const REPO: &str = env!("CARGO_PKG_REPOSITORY");
const RYNAS: &str = "https://github.com/rylos/rynas";
const LOGO: f32 = 48.0;

impl crate::app::App {
    pub fn draw_about(&mut self, ctx: &egui::Context) {
        if !self.about_open {
            return;
        }
        let pal = self.pal;
        let logo_id = egui::Id::unique("about-logo");
        let logo = ctx.data(|d| d.get_temp::<TextureHandle>(logo_id)).or_else(|| {
            let t = load_logo(ctx)?;
            ctx.data_mut(|d| d.insert_temp(logo_id, t.clone()));
            Some(t)
        });
        let mut close = false;
        let modal = widgets::modal(ctx, egui::Id::unique("about"), &pal, 460.0, |ui| {
            widgets::head(ui, &pal, "@info", tr("About ryfile"), Tone::Accent);
            // a short window scrolls the body: the head and the foot stay in sight
            let max_h = (ctx.content_rect().height() - 160.0).max(120.0);
            egui::ScrollArea::vertical().max_height(max_h).show(ui, |ui| widgets::body(ui, |ui| content(ui, &pal, logo.as_ref())));
            widgets::foot(ui, |_| {}, |ui| close = widgets::button(ui, &pal, tr("Close"), Btn::Primary).clicked());
        });
        if close || modal.should_close() {
            self.about_open = false;
        }
        if !self.about_open {
            ctx.data_mut(|d| d.remove::<TextureHandle>(logo_id));
        }
    }
}

/// The logo at the very pixels it takes on this screen, so it is not scaled when drawn.
fn load_logo(ctx: &egui::Context) -> Option<TextureHandle> {
    let px = (LOGO * ctx.pixels_per_point()).round().max(1.0) as u32;
    let img = image::load_from_memory(include_bytes!("../assets/ryfile.png")).ok()?;
    let img = img.resize_exact(px, px, image::imageops::FilterType::Lanczos3).to_rgba8();
    let img = egui::ColorImage::from_rgba_unmultiplied([px as usize, px as usize], img.as_raw());
    Some(ctx.load_texture("about-logo", img, TextureOptions::LINEAR))
}

fn content(ui: &mut egui::Ui, pal: &Palette, logo: Option<&TextureHandle>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        if let Some(t) = logo {
            ui.add(egui::Image::new((t.id(), Vec2::splat(LOGO))));
        }
        ui.vertical(|ui| {
            ui.add_space(3.0);
            ui.label(RichText::new("ryfile").font(widgets::bold(20.0)).color(pal.text));
            widgets::hint(ui, pal, &trf("Version {}", &[&env!("CARGO_PKG_VERSION")]));
        });
    });
    ui.add_space(10.0);
    widgets::para(ui, pal, tr("A fast file manager for the Linux desktop, in pure Rust."));
    ui.label(RichText::new("© 2026 Marco Ziliani").size(14.0).color(pal.text));

    ui.add_space(16.0);
    ui.label(RichText::new(tr("Authors")).font(widgets::bold(14.0)).color(pal.text));
    ui.add_space(6.0);
    person(ui, pal, "Marco Ziliani", tr("Author and maintainer"), "https://github.com/rylos");
    line(ui, pal);
    ui.add_space(8.0);
    widgets::hint(ui, pal, tr("And everyone who sends fixes, translations and ideas on GitHub."));

    ui.add_space(16.0);
    line(ui, pal);
    ui.add_space(4.0);
    link_row(ui, pal, "@github", tr("The project on GitHub"), REPO);
    link_row(ui, pal, "@users", tr("Contributors"), &format!("{REPO}/graphs/contributors"));
    link_row(ui, pal, "@info", tr("Report a problem or suggest an idea"), &format!("{REPO}/issues"));
    link_row(ui, pal, "@info", tr("License (GNU AGPL-3.0)"), &format!("{REPO}/blob/main/LICENSE"));
    link_row(ui, pal, "@github", tr("rynas, its sibling for the NAS"), RYNAS);
    ui.add_space(8.0);
    widgets::hint(ui, pal, tr("Icons and colours of the files from eza (MIT)"));
}

/// A thin line as wide as the body, taking no room but its pixel.
fn line(ui: &mut egui::Ui, pal: &Palette) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0, pal.border));
}

/// An author: the name over the role, the button of the GitHub profile on the right.
fn person(ui: &mut egui::Ui, pal: &Palette, name: &str, role: &str, profile: &str) {
    line(ui, pal);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(name).font(widgets::bold(14.0)).color(pal.text));
            widgets::hint(ui, pal, role);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::icon_btn(ui, pal, "@github", profile, true, false).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(profile));
            }
        });
    });
    ui.add_space(8.0);
}

/// A link as wide as the body: its icon, the label (underlined under the pointer) and the
/// mark of what opens outside.
fn link_row(ui: &mut egui::Ui, pal: &Palette, icon: &str, label: &str, url: &str) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    let y = r.center().y;
    let p = ui.painter();
    widgets::glyph(p, Pos2::new(r.left() + 8.0, y), 16.0, icon, pal.accent);
    let t = p.text(Pos2::new(r.left() + 24.0, y), Align2::LEFT_CENTER, label, FontId::proportional(14.0), pal.accent);
    widgets::glyph(p, Pos2::new(r.right() - 7.0, y), 14.0, "@external", pal.accent);
    if resp.hovered() {
        p.hline(t.x_range(), t.bottom() - 1.0, Stroke::new(1.0, pal.accent));
    }
    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(url).clicked() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}
