//! File icons and colours as eza draws them: the tables rynas generates from eza's
//! sources (icons.rs and filetype.rs, MIT / EUPL-1.2), and the glyph font cut to them.

use crate::fsx::{Entry, Kind};
use crate::i18n::tr;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tables {
    icons: HashMap<String, String>,
    dirs: HashMap<String, String>,
    names: HashMap<String, String>,
    exts: HashMap<String, String>,
    name_types: HashMap<String, String>,
    ext_types: HashMap<String, String>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| serde_json::from_str(include_str!("../assets/eza.json")).expect("eza tables"))
}

/// The colour class of a name, as eza paints it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tint {
    Plain,
    Dir,
    System,
    Link,
    Broken,
    Exec,
    Special,
    Image,
    Video,
    Music,
    Lossless,
    Crypto,
    Document,
    Compressed,
    Temp,
    Compiled,
    Build,
    Source,
}

impl Tint {
    /// eza's bold classes
    pub fn bold(self) -> bool {
        matches!(self, Tint::Dir | Tint::Exec | Tint::Video | Tint::Lossless | Tint::Crypto | Tint::Build | Tint::Source)
    }
}

const SYSTEM_DIRS: &[&str] = &["$RECYCLE.BIN", "System Volume Information", ".Spotlight-V100", ".fseventsd", ".TemporaryItems", "lost+found"];

pub fn is_system_folder(name: &str) -> bool {
    SYSTEM_DIRS.contains(&name) || name.starts_with(".Trash-")
}

fn eza_ext(name: &str) -> String {
    let e = crate::fsx::ext(name);
    match e.as_str() {
        "tzst" | "tzstd" | "zstd" => "zst".into(),
        _ => e,
    }
}

pub fn glyph(e: &Entry) -> &'static str {
    let t = tables();
    if e.is_dir_like() {
        if let Some((Some(g), _)) = crate::iconpick::lookup(&e.path, &e.name) {
            return g;
        }
        return folder_glyph(&e.name);
    }
    if let Some(g) = t.names.get(&e.name) {
        return g;
    }
    let x = eza_ext(&e.name);
    if !x.is_empty() {
        return t.exts.get(&x).or_else(|| t.icons.get("file")).map(|s| s.as_str()).unwrap_or("?");
    }
    t.icons.get("file_unknow").or_else(|| t.icons.get("file")).map(|s| s.as_str()).unwrap_or("?")
}

/// A folder's icon in the sidebar, the tabs and the path bar: the one chosen by hand
/// (iconpick.rs), or `fallback`.
pub fn dir_glyph<'a>(path: &std::path::Path, fallback: &'a str) -> &'a str {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match crate::iconpick::lookup(path, &name) {
        Some((Some(g), _)) => g,
        _ => fallback,
    }
}

/// The colour chosen by hand for a folder's icon, if any (the name keeps eza's colour).
pub fn dir_color(path: &std::path::Path, name: &str, pal: &crate::theme::Palette) -> Option<crate::egui::Color32> {
    crate::iconpick::lookup(path, name).and_then(|(_, c)| c).map(|c| c.color(pal))
}

/// The colour of an entry's icon: a folder's chosen by hand, otherwise `base`.
pub fn icon_color(e: &Entry, base: crate::egui::Color32, pal: &crate::theme::Palette) -> crate::egui::Color32 {
    if e.is_dir_like()
        && let Some(c) = dir_color(&e.path, &e.name, pal)
    {
        return c;
    }
    base
}

/// A folder's icon from its name alone, as eza gives it, plus the XDG folders.
pub fn folder_glyph(name: &str) -> &'static str {
    let t = tables();
    if let Some(g) = t.dirs.get(name) {
        return g;
    }
    let mapped = match name {
        "Desktop" | "Scrivania" => Some("\u{f108}"),
        "Documents" | "Documenti" => Some("\u{f0c82}"),
        "Downloads" | "Scaricati" | "Download" => Some("\u{f024d}"),
        "Music" | "Musica" => Some("\u{f1359}"),
        "Pictures" | "Immagini" | "Foto" | "Photos" => Some("\u{f024f}"),
        "Videos" | "Video" | "Film" => Some("\u{f0fce}"),
        "Public" | "Pubblici" => Some("\u{f0254}"),
        "Templates" | "Modelli" => Some("\u{f0c82}"),
        "dev" | "src" | "code" => Some("\u{f0169}"),
        "Games" => Some("\u{f0eb5}"),
        _ => None,
    };
    if let Some(m) = mapped {
        return m;
    }
    t.icons.get("folder").map(|s| s.as_str()).unwrap_or("\u{e5ff}")
}

pub fn tint(e: &Entry) -> Tint {
    match e.kind {
        Kind::Dir => {
            return if is_system_folder(&e.name) { Tint::System } else { Tint::Dir };
        }
        Kind::Link => return if e.broken { Tint::Broken } else { Tint::Link },
        Kind::Other => return Tint::Special,
        Kind::File => {}
    }
    if e.mode & 0o111 != 0 {
        return Tint::Exec;
    }
    name_tint(&e.name)
}

pub fn name_tint(name: &str) -> Tint {
    if name.to_ascii_lowercase().starts_with("readme") {
        return Tint::Build;
    }
    let t = tables();
    let ty = t.name_types.get(name).or_else(|| t.ext_types.get(&eza_ext(name)));
    if let Some(ty) = ty {
        return match ty.as_str() {
            "image" => Tint::Image,
            "video" => Tint::Video,
            "music" => Tint::Music,
            "lossless" => Tint::Lossless,
            "crypto" => Tint::Crypto,
            "document" => Tint::Document,
            "compressed" => Tint::Compressed,
            "temp" => Tint::Temp,
            "compiled" => Tint::Compiled,
            "build" => Tint::Build,
            "source" => Tint::Source,
            _ => Tint::Plain,
        };
    }
    if name.ends_with('~') || (name.starts_with('#') && name.ends_with('#')) {
        return Tint::Temp;
    }
    Tint::Plain
}

/// The kind column: Folder, Image JPG, Source code RS…
pub fn kind_label(e: &Entry) -> String {
    let base = kind_base(e);
    let x = e.ext();
    if x.is_empty() || !matches!(e.kind, Kind::File | Kind::Link) || e.broken || e.link_dir { base.into() } else { format!("{base} {}", x.to_uppercase()) }
}

/// The kind without the extension: what the list's "Group by kind" groups by.
pub fn kind_base(e: &Entry) -> &'static str {
    match e.kind {
        Kind::Dir => return tr("Folder"),
        Kind::Link if e.broken => return tr("Broken link"),
        Kind::Link if e.link_dir => return tr("Link to folder"),
        Kind::Other => return tr("Special file"),
        _ => {}
    }
    match name_tint(&e.name) {
        Tint::Image => tr("Image"),
        Tint::Video => tr("Video"),
        Tint::Music => tr("Audio"),
        Tint::Lossless => tr("Lossless audio"),
        Tint::Crypto => tr("Key or signature"),
        Tint::Document => tr("Document"),
        Tint::Compressed => tr("Archive"),
        Tint::Temp => tr("Temporary file"),
        Tint::Compiled => tr("Compiled file"),
        Tint::Build => tr("Build file"),
        Tint::Source => tr("Source code"),
        _ if e.mode & 0o111 != 0 && e.kind == Kind::File => tr("Executable"),
        _ if e.kind == Kind::Link => tr("Link"),
        _ => tr("File"),
    }
}

/// A picture ryfile decodes: the image crate's formats, and HEIC/HEIF through libheif.
pub fn is_image(name: &str) -> bool {
    matches!(crate::fsx::ext(name).as_str(), "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "ico" | "qoi" | "jfif")
        || (crate::heif::is_heif(name) && crate::heif::available())
}

pub fn is_video(name: &str) -> bool {
    matches!(name_tint(name), Tint::Video)
}

pub fn is_archive(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    [
        ".zip",
        ".7z",
        ".rar",
        ".tar",
        ".tar.gz",
        ".tgz",
        ".tar.bz2",
        ".tbz2",
        ".tar.xz",
        ".txz",
        ".tar.zst",
        ".tzst",
        ".iso",
        ".cpio",
        ".gz",
        ".bz2",
        ".xz",
        ".zst",
        ".lz4",
        ".deb",
        ".rpm",
        ".cab",
        ".jar",
        ".apk",
        ".lzma",
        ".ar",
        ".pkg.tar.zst",
    ]
    .iter()
    .any(|x| l.ends_with(x))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn file(name: &str) -> Entry {
        Entry {
            name: name.into(),
            path: PathBuf::from(name),
            kind: Kind::File,
            link_dir: false,
            link_target: None,
            broken: false,
            size: 0,
            mtime: 0,
            atime: 0,
            btime: 0,
            mode: 0o644,
            uid: 0,
            gid: 0,
            ino: 0,
            dev: 0,
            nlink: 1,
            rel: None,
            trash: None,
            marks: None,
        }
    }

    #[test]
    fn eza_tables() {
        assert_eq!(tint(&file("a.jpg")), Tint::Image);
        assert_eq!(tint(&file("main.rs")), Tint::Source);
        assert_eq!(tint(&file("x.zip")), Tint::Compressed);
        assert_ne!(glyph(&file("a.rs")), glyph(&file("a.jpg")));
    }
}
