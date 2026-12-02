//! ryfile: a fast file manager for the Linux desktop, in pure Rust. The desktop
//! sibling of the rynas file manager.

mod app;
mod clip;
mod config;
mod devices;
mod dialogs;
mod fsx;
mod icons;
mod info;
mod jobs;
mod media;
mod open;
mod pane;
mod preview;
mod rename;
mod sidebar;
mod space;
mod theme;
mod thumbs;
mod transfers;
mod trash;
mod ui;
mod zip;

use eframe::egui;
use std::path::PathBuf;
use std::sync::Arc;

const ICONS: &[u8] = include_bytes!("../assets/ryfile-icons.ttf");

/// The icon font, and the system's own UI and monospace fonts when they are there.
/// Start-up timings on stderr with RYFILE_TRACE=1.
pub fn trace(what: &str) {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let t0 = *T0.get_or_init(std::time::Instant::now);
    if *ON.get_or_init(|| std::env::var_os("RYFILE_TRACE").is_some()) {
        eprintln!("[{:7.1} ms] {what}", t0.elapsed().as_secs_f64() * 1000.0);
    }
}

pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("icons".into(), Arc::new(egui::FontData::from_static(ICONS)));
    let ui_fonts = [
        "/usr/share/fonts/inter/Inter.ttc",
        "/usr/share/fonts/inter/InterVariable.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/NotoSans-Regular.ttf",
        "/usr/share/fonts/cantarell/Cantarell-VF.otf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ];
    let mono_fonts = [
        "/usr/share/fonts/TTF/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/TTF/JetBrainsMonoNerdFont-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
    ];
    let mut bold = None;
    if let Some((path, data)) = ui_fonts.iter().find_map(|p| std::fs::read(p).ok().map(|d| (*p, d))) {
        fonts.font_data.insert("system-ui".into(), Arc::new(egui::FontData::from_owned(data)));
        fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "system-ui".into());
        // the bold face of the same family, for eza's bold names
        let candidates = [path.replace("-Regular", "-Medium"), path.replace("-Regular", "-SemiBold"), path.replace("-Regular", "-Bold"), path.replace(".ttf", "-Bold.ttf")];
        bold = candidates.iter().filter(|c| c.as_str() != path).find_map(|c| std::fs::read(c).ok());
    }
    if let Some(data) = mono_fonts.iter().find_map(|p| std::fs::read(p).ok()) {
        fonts.font_data.insert("system-mono".into(), Arc::new(egui::FontData::from_owned(data)));
        fonts.families.entry(egui::FontFamily::Monospace).or_default().insert(0, "system-mono".into());
    }
    // a wide fallback for arrows and symbols the UI font may lack
    for p in ["/usr/share/fonts/TTF/DejaVuSans.ttf", "/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf", "/usr/share/fonts/noto/NotoSansSymbols-Regular.ttf"]
    {
        if let Ok(data) = std::fs::read(p) {
            let key = format!("fallback-{p}");
            fonts.font_data.insert(key.clone(), Arc::new(egui::FontData::from_owned(data)));
            fonts.families.entry(egui::FontFamily::Proportional).or_default().push(key.clone());
            fonts.families.entry(egui::FontFamily::Monospace).or_default().push(key);
        }
    }
    let prop = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    let mut bold_fam = Vec::new();
    if let Some(data) = bold {
        fonts.font_data.insert("system-ui-bold".into(), Arc::new(egui::FontData::from_owned(data)));
        bold_fam.push("system-ui-bold".to_string());
    }
    bold_fam.extend(prop.iter().cloned());
    bold_fam.push("icons".into());
    fonts.families.insert(egui::FontFamily::Name("bold".into()), bold_fam);
    let mut icons = vec!["icons".to_string()];
    icons.extend(prop);
    fonts.families.insert(egui::FontFamily::Name("icons".into()), icons);
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts.families.entry(fam).or_default().push("icons".into());
    }
    ctx.set_fonts(fonts);
}

fn usage() {
    println!(
        "ryfile {} — a fast file manager for the Linux desktop\n\n\
         Usage: ryfile [FOLDER|FILE]...\n\n\
         Each folder opens in a tab; a file opens its folder with the file selected.\n\n\
         Options:\n  -h, --help       this help\n  -V, --version    the version",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() -> eframe::Result {
    trace("main");
    let mut start = Vec::new();
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "-h" | "--help" => {
                usage();
                return Ok(());
            }
            "-V" | "--version" => {
                println!("ryfile {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            // org.freedesktop.FileManager1 style and desktop file arguments
            s if s.starts_with('-') => {}
            s => {
                let p = fsx::expand_tilde(s);
                let p = if p.is_absolute() { p } else { std::env::current_dir().unwrap_or_default().join(p) };
                if p.exists() {
                    start.push(p);
                }
            }
        }
    }
    let icon = image::load_from_memory(include_bytes!("../assets/ryfile.png")).ok().map(|img| {
        let rgba = img.to_rgba8();
        egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() }
    });
    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id("ryfile")
        .with_title("ryfile")
        .with_inner_size([1200.0, 760.0])
        .with_min_inner_size([520.0, 320.0])
        .with_drag_and_drop(true);
    if let Some(i) = icon {
        viewport = viewport.with_icon(Arc::new(i));
    }
    trace("icon decoded");
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let start: Vec<PathBuf> = start;
    eframe::run_native("ryfile", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, start)))))
}
