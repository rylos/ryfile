//! The system clipboard for files on Wayland: what ryfile copies or cuts pastes in
//! Dolphin, Nautilus, Thunar and the rest, and the other way round
//! (text/uri-list, x-special/gnome-copied-files, application/x-kde-cutselection).

use eframe::egui;
use std::io::Read;
use std::path::PathBuf;

pub fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Offers the files on the clipboard (a thread serves them until someone copies else).
pub fn offer(paths: &[PathBuf], cut: bool) {
    if !wayland() || paths.is_empty() {
        return;
    }
    use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};
    let uris: Vec<String> = paths.iter().map(|p| crate::fsx::file_uri(p)).collect();
    let uri_list = uris.join("\r\n") + "\r\n";
    let gnome = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
    let text = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
    let mut sources = vec![
        MimeSource { source: Source::Bytes(uri_list.into_bytes().into()), mime_type: MimeType::Specific("text/uri-list".into()) },
        MimeSource { source: Source::Bytes(gnome.into_bytes().into()), mime_type: MimeType::Specific("x-special/gnome-copied-files".into()) },
        MimeSource { source: Source::Bytes(text.into_bytes().into()), mime_type: MimeType::Text },
    ];
    if cut {
        sources.push(MimeSource { source: Source::Bytes(b"1".to_vec().into()), mime_type: MimeType::Specific("application/x-kde-cutselection".into()) });
    }
    std::thread::spawn(move || {
        let _ = Options::new().copy_multi(sources);
    });
}

/// Text on the clipboard. On Wayland only the data-control offer, as the files' copy: egui's
/// own selection set in the same frame raced it, and the paste got whichever the compositor
/// kept last (at times none of the two). X11 has egui's alone.
pub fn copy_text(ctx: &egui::Context, text: String) {
    if wayland() {
        offer_text(text);
    } else {
        ctx.copy_text(text);
    }
}

/// The copies of the text fields (Ctrl+C and Ctrl+X in the path bar, the dialogs…) on Wayland:
/// egui hands them to its window layer, built here without a Wayland clipboard; they take the
/// way of [`copy_text`] instead. The field says what is offered, `send` offers it.
struct FieldCopies<F>(F);

impl<F: FnMut(String) + Send + Sync + 'static> egui::Plugin for FieldCopies<F> {
    fn debug_name(&self) -> &'static str {
        "ryfile-field-copies"
    }

    fn output_hook(&mut self, _ctx: &egui::Context, output: &mut egui::FullOutput) {
        output.platform_output.commands.retain_mut(|c| match c {
            egui::OutputCommand::CopyText(text) => {
                (self.0)(std::mem::take(text));
                false
            }
            // the middle click's text would go to XWayland's alone
            egui::OutputCommand::TextSelectionSettled(_) => false,
            _ => true,
        });
    }
}

/// Makes the text fields copy to the system clipboard (on X11 egui's window layer does).
pub fn attach(ctx: &egui::Context) {
    if wayland() {
        ctx.add_plugin(FieldCopies(offer_text));
    }
}

fn offer_text(text: String) {
    use wl_clipboard_rs::copy::{MimeType, Options, Source};
    std::thread::spawn(move || {
        let _ = Options::new().copy(Source::Bytes(text.into_bytes().into()), MimeType::Text);
    });
}

fn read(mime: &str) -> Option<String> {
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};
    let (mut pipe, got) = get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Specific(mime)).ok()?;
    if got != mime {
        return None;
    }
    let mut s = String::new();
    pipe.read_to_string(&mut s).ok()?;
    Some(s)
}

/// The text on the clipboard (Wayland), for a text field's paste.
pub fn text() -> Option<String> {
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents};
    let (mut pipe, _) = get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Text).ok()?;
    let mut s = String::new();
    pipe.read_to_string(&mut s).ok()?;
    Some(s.replace("\r\n", "\n"))
}

/// The image types an application may put on the clipboard, best first, with their extension.
const IMAGE_TYPES: &[(&str, &str)] = &[
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/webp", "webp"),
    ("image/avif", "avif"),
    ("image/gif", "gif"),
    ("image/bmp", "bmp"),
    ("image/tiff", "tiff"),
    ("image/svg+xml", "svg"),
];

/// An image another application put on the clipboard (a screenshot, an image copied in a
/// browser): its bytes and the extension of its type. The caller asks for files first.
pub fn image() -> Option<(Vec<u8>, &'static str)> {
    if !wayland() {
        return None;
    }
    use wl_clipboard_rs::paste::{ClipboardType, MimeType, Seat, get_contents, get_mime_types};
    let types = get_mime_types(ClipboardType::Regular, Seat::Unspecified).ok()?;
    let &(mime, ext) = IMAGE_TYPES.iter().find(|(m, _)| types.contains(*m))?;
    let (mut pipe, got) = get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Specific(mime)).ok()?;
    if got != mime {
        return None;
    }
    let mut bytes = Vec::new();
    pipe.read_to_end(&mut bytes).ok()?;
    (!bytes.is_empty()).then_some((bytes, ext))
}

/// Files another application put on the clipboard: the paths and whether they were cut.
pub fn files() -> Option<(Vec<PathBuf>, bool)> {
    if !wayland() {
        return None;
    }
    use wl_clipboard_rs::paste::{ClipboardType, Seat, get_mime_types};
    let types = get_mime_types(ClipboardType::Regular, Seat::Unspecified).ok()?;
    let (list, mut cut) = if types.contains("x-special/gnome-copied-files") {
        let s = read("x-special/gnome-copied-files")?;
        let mut lines = s.lines();
        let cut = lines.next() == Some("cut");
        (lines.map(String::from).collect::<Vec<_>>(), cut)
    } else if types.contains("text/uri-list") {
        let s = read("text/uri-list")?;
        (s.lines().filter(|l| !l.starts_with('#')).map(String::from).collect(), false)
    } else {
        return None;
    };
    if types.contains("application/x-kde-cutselection") {
        cut = read("application/x-kde-cutselection").map(|v| v.trim() == "1").unwrap_or(cut);
    }
    let paths: Vec<PathBuf> = list.iter().filter_map(|u| u.trim().strip_prefix("file://").map(crate::fsx::percent_decode_path)).collect();
    (!paths.is_empty()).then_some((paths, cut))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn a_fields_copy_is_offered_once() {
        let ctx = egui::Context::default();
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        ctx.add_plugin(FieldCopies(move |t| g.lock().unwrap().push(t)));
        let mut text = "/home/marco/Musica".to_string();
        let id = egui::Id::unique("path");
        let mut frame = |events| {
            let input = egui::RawInput { events, ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut text).id(id));
                if !r.has_focus() {
                    // as the path bar: the whole text selected
                    r.request_focus();
                    let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(18))));
                    st.store(ui.ctx(), id);
                }
            });
            // nothing paints here, and egui wants to hear it
            out.textures_delta.clear();
            out
        };
        let _ = frame(vec![]);
        let _ = frame(vec![]);
        let out = frame(vec![egui::Event::Copy]);
        assert!(out.platform_output.commands.is_empty());
        let _ = frame(vec![]);
        assert_eq!(*got.lock().unwrap(), ["/home/marco/Musica"]);
    }
}
