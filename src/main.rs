//! ryfile: a fast file manager for the Linux desktop, in pure Rust. The desktop
//! sibling of the rynas file manager.

/// A message, written in English and shown in the interface language (see `i18n`).
/// `{}` placeholders take the values in order; a text that captures variables by name
/// (`{name}`) cannot be looked up and stays English.
macro_rules! t {
    ($fmt:literal) => {{
        let en: &'static str = $fmt;
        if en.contains('{') { std::fmt::format(format_args!($fmt)) } else { $crate::i18n::tr(en).to_string() }
    }};
    ($fmt:literal, $($arg:expr),+ $(,)?) => {
        $crate::i18n::trf($fmt, &[$(&$arg),+])
    };
}

mod about;
mod app;
mod arcfs;
mod archive;
mod assoc_ui;
mod bridge;
mod chooser;
mod chooser_memory;
mod chooser_ui;
mod clip;
mod config;
mod conns;
mod devices;
mod dialogs;
mod dnd;
mod editor;
mod fayt;
mod fsx;
mod git;
mod heif;
mod i18n;
mod i18n_it;
mod iconpick;
mod icons;
mod info;
mod instance;
mod joblist;
mod jobqueue;
mod jobs;
mod lineicons;
mod lineicons_data;
mod link;
mod marks;
mod media;
mod mediacols;
mod menus;
mod mimeassoc;
mod mpv;
#[allow(dead_code)]
mod mtp;
mod open;
mod pane;
mod parent;
mod pathcomplete;
mod pdf;
mod preview;
// the clients of rynas, kept whole: some of their API is not used here yet
mod fm1;
#[allow(dead_code)]
mod rcore;
mod recent;
#[allow(dead_code)]
mod remote;
mod rename;
mod search;
mod settings;
mod sidebar;
mod sideorder;
mod space;
mod spring;
mod stream;
mod theme;
mod thumbs;
mod tools;
mod transfers;
mod trash;
mod ui;
mod usercmd;
mod vfs;
mod views;
#[allow(dead_code)]
mod widgets;
mod xferchart;
mod xferlist;
mod xfertext;
mod zip;
mod zoom;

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

/// rynas's fonts, in the binary: Inter (variable, 400-700) and JetBrains Mono, Latin and
/// Cyrillic (OFL); the system's own fonts follow for every other script.
const INTER_LATIN: &[u8] = include_bytes!("../assets/fonts/Inter-latin.ttf");
/// Inter's digits all as wide (its `tnum` glyphs, made the plain ones): rynas's
/// `font-variant-numeric: tabular-nums`, for numbers that change in place
const INTER_TNUM: &[u8] = include_bytes!("../assets/fonts/Inter-tnum-digits.ttf");
const INTER_CYRILLIC: &[u8] = include_bytes!("../assets/fonts/Inter-cyrillic.ttf");
const MONO_LATIN: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-latin.ttf");
const MONO_CYRILLIC: &[u8] = include_bytes!("../assets/fonts/JetBrainsMono-cyrillic.ttf");

pub fn setup_fonts(ctx: &egui::Context) {
    use egui::{FontData, FontFamily, FontTweak, epaint::text::VariationCoords};
    let mut fonts = egui::FontDefinitions::empty();
    let weight = |w: f32| FontTweak { coords: VariationCoords::new([(b"wght", w)]), ..Default::default() };
    let put = |fonts: &mut egui::FontDefinitions, key: &str, data: &'static [u8], tweak: FontTweak| {
        fonts.font_data.insert(key.into(), Arc::new(FontData::from_static(data).tweak(tweak)));
    };
    put(&mut fonts, "inter", INTER_LATIN, weight(400.0));
    put(&mut fonts, "inter-cyr", INTER_CYRILLIC, weight(400.0));
    // eza's bold names: Inter at 600, crisper than 700 at 14 px (700 fills the counters)
    put(&mut fonts, "inter-bold", INTER_LATIN, weight(600.0));
    put(&mut fonts, "inter-bold-cyr", INTER_CYRILLIC, weight(600.0));
    put(&mut fonts, "inter-tnum", INTER_TNUM, weight(400.0));
    put(&mut fonts, "inter-tnum-bold", INTER_TNUM, weight(600.0));
    put(&mut fonts, "mono", MONO_LATIN, FontTweak::default());
    put(&mut fonts, "mono-cyr", MONO_CYRILLIC, FontTweak::default());
    fonts.font_data.insert("icons".into(), Arc::new(FontData::from_static(ICONS)));
    // every other script, arrows and symbols: what the system has
    let mut fallback = Vec::new();
    for p in [
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/noto/NotoSansSymbols2-Regular.ttf",
        "/usr/share/fonts/noto/NotoSansSymbols-Regular.ttf",
    ] {
        if let Ok(data) = std::fs::read(p) {
            let key = format!("system-{p}");
            fonts.font_data.insert(key.clone(), Arc::new(FontData::from_owned(data)));
            fallback.push(key);
        }
    }
    let fam = |first: &[&str]| -> Vec<String> {
        let mut v: Vec<String> = first.iter().map(|s| s.to_string()).collect();
        v.extend(fallback.iter().cloned());
        v.push("icons".into());
        v
    };
    fonts.families.insert(FontFamily::Proportional, fam(&["inter", "inter-cyr"]));
    fonts.families.insert(FontFamily::Monospace, fam(&["mono", "mono-cyr", "inter", "inter-cyr"]));
    fonts.families.insert(FontFamily::Name("bold".into()), fam(&["inter-bold", "inter-bold-cyr"]));
    fonts.families.insert(FontFamily::Name("tnum".into()), fam(&["inter-tnum", "inter", "inter-cyr"]));
    fonts.families.insert(FontFamily::Name("tnum-bold".into()), fam(&["inter-tnum-bold", "inter-bold", "inter-bold-cyr"]));
    let mut icons = vec!["icons".to_string()];
    icons.extend(fam(&["inter", "inter-cyr"]));
    fonts.families.insert(FontFamily::Name("icons".into()), icons);
    ctx.set_fonts(fonts);
}

fn usage() {
    println!(
        "ryfile {} — a fast file manager for the Linux desktop\n\n\
         Usage: ryfile [FOLDER|FILE]...\n\n\
         Each folder opens in a tab, an archive too (zip, 7z, rar, tar, iso…);\n\
         a file opens its folder with the file selected.\n\
         One ryfile stays in memory and opens the next windows at once.\n\n\
         Options:\n  --no-daemon      a window of this process only\n  --chooser        other applications' Open and Save dialogs (xdg-desktop-portal, started by D-Bus)\n  -h, --help       this help\n  -V, --version    the version",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() {
    let code = match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("ryfile: {e}");
            1
        }
    };
    let _ = std::io::Write::flush(&mut std::io::stdout());
    // Ends at once, without taking down winit's event loop: that closes the Wayland connection
    // while the threads listening on it (parent.rs, dnd.rs) still use it, and they crash.
    // SAFETY: nothing is left to run; what has to be put away was when `run` returned
    unsafe { libc::_exit(code) }
}

fn run() -> eframe::Result {
    trace("main");
    // the FUSE bridge's mounts go with the process
    let _bridge = bridge::ExitGuard;
    let mut start = Vec::new();
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "-h" | "--help" => {
                usage();
                return Ok(());
            }
            // diagnostics: list a server folder from the command line (RYFILE_PASSWORD for the password)
            "--ls" => {
                let addr = std::env::args().skip_while(|a| a != "--ls").nth(1).unwrap_or_default();
                let Some(mut c) = conns::parse_address(&addr) else {
                    eprintln!("not an address: {addr}");
                    std::process::exit(2);
                };
                c.password = std::env::var("RYFILE_PASSWORD").unwrap_or_default();
                if c.kind == conns::Kind::Sftp && c.password.is_empty() {
                    c.auth = "auto".into();
                }
                // --ls ADDRESS --save NAME: also kept as a connection
                if let Some(name) = std::env::args().skip_while(|a| a != "--save").nth(1) {
                    c.name = name;
                    c.id = conns::new_id();
                    let mut all = conns::load();
                    all.push(c.clone());
                    if let Err(e) = conns::store(&all) {
                        eprintln!("cannot save: {e}");
                    }
                }
                let t = std::time::Instant::now();
                use remote::Connect;
                let r = c.connect().and_then(|fs| {
                    let parts: Vec<String> = c.path.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
                    eprintln!("connected in {:?}", t.elapsed());
                    fs.list(&parts)
                });
                match r {
                    Ok(v) => {
                        for e in &v {
                            println!("{} {:>12} {} {}", e.kind, e.size, e.mtime, e.name);
                        }
                        eprintln!("{} items in {:?}", v.len(), t.elapsed());
                        return Ok(());
                    }
                    Err(e) => {
                        eprintln!("error: {}", vfs::describe(&e));
                        std::process::exit(1);
                    }
                }
            }
            // started by D-Bus: org.freedesktop.FileManager1 ("show in folder")
            "--dbus" => {
                if let Err(e) = fm1::serve() {
                    eprintln!("ryfile: org.freedesktop.FileManager1: {e}");
                    std::process::exit(1);
                }
                return Ok(());
            }
            // started by D-Bus: other applications' Open and Save dialogs, through
            // xdg-desktop-portal (org.freedesktop.impl.portal.FileChooser)
            "--chooser" => {
                if let Err(e) = chooser::serve() {
                    eprintln!("ryfile: {}: {e}", chooser::BUS_NAME);
                    std::process::exit(1);
                }
                return Ok(());
            }
            // started by `--chooser`: one dialog, the call read on stdin, the answer on stdout
            "--chooser-dialog" => {
                chooser::dialog(run_chooser);
                return Ok(());
            }
            // diagnostics: a remote file served as the player gets it, until Ctrl+C
            "--stream" => {
                let p = std::env::args().skip_while(|a| a != "--stream").nth(1).unwrap_or_default();
                let Some(Ok(path)) = vfs::resolve_address(&p) else {
                    eprintln!("no saved connection for {p}");
                    std::process::exit(2);
                };
                match stream::serve(&path) {
                    Ok(url) => println!("{url}"),
                    Err(e) => {
                        eprintln!("error: {}", vfs::describe(&e));
                        std::process::exit(1);
                    }
                }
                loop {
                    std::thread::park();
                }
            }
            // diagnostics: a saved connection's folder bridged to a local path (FUSE), until Ctrl+C
            "--mount" => {
                let p = std::env::args().skip_while(|a| a != "--mount").nth(1).unwrap_or_default();
                let path = match vfs::resolve_address(&p) {
                    Some(Ok(x)) => x,
                    _ if conns::is_remote(std::path::Path::new(&p)) => PathBuf::from(&p),
                    _ => {
                        eprintln!("no saved connection for {p}");
                        std::process::exit(2);
                    }
                };
                if !bridge::available() {
                    eprintln!("FUSE is not available here (/dev/fuse and fusermount3 are needed)");
                    std::process::exit(1);
                }
                match bridge::local(&path) {
                    Some(local) => println!("{}", local.display()),
                    None => std::process::exit(1),
                }
                loop {
                    std::thread::park();
                }
            }
            // diagnostics: the facts the info panel shows about a file (a remote one as /:<id>/…)
            "--info" => {
                let p = std::env::args().skip_while(|a| a != "--info").nth(1).unwrap_or_default();
                let path = if p.contains("://") {
                    match vfs::resolve_address(&p) {
                        Some(Ok(x)) => x,
                        _ => {
                            eprintln!("no saved connection for {p}");
                            std::process::exit(2);
                        }
                    }
                } else {
                    PathBuf::from(p)
                };
                let t = std::time::Instant::now();
                for (k, v) in media::describe(&path) {
                    println!("{k}: {v}");
                }
                eprintln!("in {:?}", t.elapsed());
                return Ok(());
            }
            "-V" | "--version" => {
                println!("ryfile {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            // org.freedesktop.FileManager1 style and desktop file arguments
            s if s.starts_with('-') => {}
            // a file:// URI (the desktop file's %U)
            s if s.starts_with("file://") => {
                if let Some(p) = fm1::path_of(s).filter(|p| p.exists()) {
                    start.push(p);
                }
            }
            // a server's address (smb://, sftp://, \\server\share) of a saved connection
            s if s.contains("://") || s.starts_with("\\\\") => {
                if let Some(Ok(p)) = vfs::resolve_address(s) {
                    start.push(p);
                }
            }
            s => {
                let p = fsx::expand_tilde(s);
                let p = if p.is_absolute() { p } else { std::env::current_dir().unwrap_or_default().join(p) };
                if p.exists() {
                    start.push(p);
                }
            }
        }
    }
    let daemon = std::env::args().any(|a| a == "--daemon");
    let direct = std::env::args().any(|a| a == "--no-daemon") || !config::Config::load().stay_in_memory;
    if !daemon && !direct && instance::hand_over(&start) {
        return Ok(());
    }
    if !daemon {
        return run_window(start);
    }
    // the ryfile in memory: a window for each request, until "stay in memory" is turned off
    if instance::listen().is_err() {
        return Ok(());
    }
    loop {
        let Some(req) = instance::wait() else { return Ok(()) };
        if let Some(t) = req.token {
            // SAFETY: read by the window system when the window is made, on this thread;
            // the other threads of this process do not touch the environment
            unsafe { std::env::set_var("XDG_ACTIVATION_TOKEN", t) };
        }
        let r = run_window(req.paths);
        if instance::stale() {
            return r;
        }
        if r.is_err() || !config::Config::load().stay_in_memory {
            instance::remove_socket();
            return r;
        }
    }
}

fn window_icon() -> Option<egui::IconData> {
    icon_data(image::load_from_memory(include_bytes!("../assets/ryfile.png")).ok()?)
}

fn icon_data(img: image::DynamicImage) -> Option<egui::IconData> {
    let rgba = img.to_rgba8();
    Some(egui::IconData { width: rgba.width(), height: rgba.height(), rgba: rgba.into_raw() })
}

/// A file chooser's dialog, until its window closes: the main window's size, room for the path
/// (or the size this application's dialog had last), its own app id, the application's icon,
/// attached to the application's window.
fn run_chooser(session: chooser::Session) -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id(chooser::APP_ID)
        .with_title(chooser_ui::title_of(&session.req))
        .with_inner_size(session.size.unwrap_or([1200.0, 760.0]))
        .with_min_inner_size([520.0, 320.0])
        .with_drag_and_drop(true);
    let icon = session.icon.as_ref().and_then(|p| image::open(p).ok()).and_then(icon_data).or_else(window_icon);
    if let Some(i) = icon {
        viewport = viewport.with_icon(Arc::new(i));
    }
    let clipboard_shortcuts = !clip::wayland();
    let options = eframe::NativeOptions { viewport, run_and_return: true, clipboard_shortcuts, ..Default::default() };
    eframe::run_native(
        chooser::APP_ID,
        options,
        Box::new(move |cc| {
            parent::attach(cc, &session.parent_window, session.req.modal);
            Ok(Box::new(app::App::new_chooser(cc, session)))
        }),
    )
}

fn run_window(start: Vec<PathBuf>) -> eframe::Result {
    let icon = window_icon();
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
    // on Wayland egui-winit turns Ctrl+V into a paste only when the clipboard holds text: with
    // files or a picture on it the key would vanish; ryfile takes the keys itself there
    // (App::raw_input_hook) and reads the clipboard with wl-clipboard
    let clipboard_shortcuts = !clip::wayland();
    let options = eframe::NativeOptions { viewport, run_and_return: true, clipboard_shortcuts, ..Default::default() };
    eframe::run_native("ryfile", options, Box::new(move |cc| Ok(Box::new(app::App::new(cc, start)))))
}
