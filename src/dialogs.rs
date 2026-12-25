//! The modal dialogs: new folder or file, delete, empty trash, compress, select by
//! pattern, batch rename, open with, drop menu, copy to.

use crate::app::{App, Dialog, plural};
use crate::egui::{self, RichText, Vec2};
use crate::i18n::{tr, trc, trf};
use crate::jobs::{Op, Spec};
use crate::rename::Case;
use crate::widgets::{self, Btn, Tone};
use std::path::PathBuf;

/// The form of "Connect to server" and "Edit connection".
pub struct ConnForm {
    pub conn: crate::conns::Conn,
    pub editing: bool,
    pub port: String,
    pub key_path: String,
    pub passphrase: String,
    pub forget_key: bool,
    pub confirm_delete: bool,
    pub error: Option<String>,
    pub test: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    pub tested: Option<Result<String, String>>,
    /// the name typed by hand: an address no longer replaces it
    pub name_touched: bool,
    /// the first field takes the keyboard on the next frame
    pub focus: bool,
}

/// The form of the advanced search (Ctrl+Alt+F), in the folder `root`.
pub struct AdvForm {
    pub c: crate::search::Criteria,
    pub root: PathBuf,
    /// a server or an archive: no text search there
    pub remote: bool,
    /// the saved search picked in the list, and the name to save under
    pub picked: String,
    pub save_name: String,
    pub error: Option<String>,
    /// the name field takes the keyboard on the next frame
    pub focus: bool,
}

impl ConnForm {
    pub fn new(c: Option<crate::conns::Conn>) -> Self {
        let editing = c.is_some();
        let conn = c.unwrap_or_else(|| crate::conns::Conn { auth: "auto".into(), ..Default::default() });
        ConnForm {
            port: if conn.port == 0 { String::new() } else { conn.port.to_string() },
            conn,
            editing,
            key_path: String::new(),
            passphrase: String::new(),
            forget_key: false,
            confirm_delete: false,
            error: None,
            test: None,
            tested: None,
            name_touched: editing,
            focus: true,
        }
    }

    /// An address typed or pasted whole in the server field fills the other fields
    /// (rynas's `spread`): smb://server/share, \\server\share, sftp://user@host:port/path.
    fn spread(&mut self) {
        let text = self.conn.host.trim().to_string();
        if !text.contains(['/', '\\', '@', ':']) {
            return;
        }
        let Some(a) = crate::conns::parse_address(&text) else { return };
        let explicit = text.contains("://") || text.starts_with("\\\\") || text.starts_with("//");
        if explicit {
            self.conn.kind = a.kind;
            if a.kind == crate::conns::Kind::Sftp && self.conn.auth.is_empty() {
                self.conn.auth = "auto".into();
            }
        }
        self.conn.host = a.host;
        if a.port != 0 {
            self.port = a.port.to_string();
        }
        if !a.user.is_empty() {
            self.conn.user = a.user;
        }
        if !a.domain.is_empty() {
            self.conn.domain = a.domain;
        }
        if !a.path.is_empty() {
            self.conn.path = a.path;
        }
        if !self.name_touched || self.conn.name.trim().is_empty() {
            self.conn.name = a.name;
        }
    }

    /// The connection as typed, checked.
    fn built(&mut self) -> Result<crate::conns::Conn, String> {
        let mut c = self.conn.clone();
        c.name = c.name.trim().to_string();
        c.host = c.host.trim().to_string();
        c.user = c.user.trim().to_string();
        c.path = c.path.trim().trim_matches('/').to_string();
        if c.host.is_empty() {
            return Err(tr("Type the server's name or address").into());
        }
        c.port = if self.port.trim().is_empty() { 0 } else { self.port.trim().parse().map_err(|_| tr("The port is a number").to_string())? };
        if c.name.is_empty() {
            c.name = if c.kind == crate::conns::Kind::Smb && !c.path.is_empty() {
                trf("{} on {}", &[&c.path.rsplit('/').next().unwrap_or(&c.path), &c.host])
            } else {
                c.host.clone()
            };
        }
        if c.kind == crate::conns::Kind::Sftp && c.auth == "own" && !self.key_path.trim().is_empty() {
            let text =
                std::fs::read_to_string(crate::fsx::expand_tilde(self.key_path.trim())).map_err(|e| trf("The key file: {}", &[&crate::fsx::describe(&e)]))?;
            let pass = (!self.passphrase.is_empty()).then_some(self.passphrase.as_str());
            let (private, info) = crate::remote::sftp::import_key(&text, pass)?;
            c.ssh_key = private;
            c.key_info = info;
        }
        if c.kind == crate::conns::Kind::Sftp && c.auth == "own" && c.ssh_key.is_empty() {
            return Err(tr("Choose the private key file").into());
        }
        // another server has another key
        let moved = crate::vfs::connection(&c.id).is_some_and(|o| (&o.host, o.port) != (&c.host, c.port));
        if self.forget_key || moved {
            c.host_key.clear();
        }
        if c.kind == crate::conns::Kind::Smb {
            c.auth.clear();
        } else if c.auth.is_empty() {
            c.auth = "auto".into();
        }
        if c.id.is_empty() {
            c.id = crate::conns::new_id();
        }
        Ok(c)
    }
}

/// The remote GTK bookmarks (smb://, sftp://) not saved as connections yet.
fn importable() -> Vec<(crate::conns::Conn, String)> {
    let have = crate::vfs::connections();
    let text = std::fs::read_to_string(crate::fsx::home().join(".config/gtk-3.0/bookmarks")).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let (uri, label) = l.split_once(' ').map(|(u, n)| (u, n.trim().to_string())).unwrap_or((l, String::new()));
            let mut c = crate::conns::parse_address(uri)?;
            if !label.is_empty() {
                c.name = label;
            }
            let dup = have.iter().any(|h| h.kind == c.kind && h.host.eq_ignore_ascii_case(&c.host) && h.path == c.path && h.user == c.user);
            (!dup).then(|| (c, uri.to_string()))
        })
        .collect()
}

enum Done {
    Keep,
    Close,
}

// the icons of the dialogs' heads (Material Design glyphs of the icon font)
pub const G_FOLDER_PLUS: &str = "@folderPlus";
pub const G_FILE_PLUS: &str = "@file";
pub const G_TRASH: &str = "@trash";
pub const G_ARCHIVE: &str = "@archive";
pub const G_FILTER: &str = "@filter";
pub const G_SERVER: &str = "@server";
pub const G_COPY: &str = "@copy";
pub const G_PASTE: &str = "@paste";
pub const G_MOVE: &str = "@move";
pub const G_OPEN_WITH: &str = "@external";
pub const G_RENAME: &str = "@rename";
pub const G_SHIELD: &str = "@shield";
pub const G_ALERT: &str = "@alert";
pub const G_SEARCH: &str = "@search";

/// The name field of a dialog, focused on opening with the name (or its stem) selected.
fn name_field(ui: &mut egui::Ui, pal: &crate::theme::Palette, text: &mut String, fresh: &mut bool, select_stem: bool, hint: &str) -> egui::Response {
    let id = ui.scope_id().with("dlg-name");
    let r = widgets::input(ui, pal, egui::TextEdit::singleline(text).id(id).hint_text(widgets::placeholder(pal, hint)), 0.0);
    if *fresh {
        *fresh = false;
        r.request_focus();
        let end = if select_stem { crate::fsx::split_ext(text).0.chars().count() } else { text.chars().count() };
        let mut st = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end))));
        st.store(ui.ctx(), id);
    }
    r
}

fn enter(ui: &egui::Ui) -> bool {
    ui.input(|i| i.key_pressed(egui::Key::Enter))
}

/// A line of the result of a test or of an error under the fields (`.conn-result`).
fn result_line(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    ui.add_space(8.0);
    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).wrap());
}

impl App {
    pub fn draw_dialogs(&mut self, ctx: &egui::Context) {
        if matches!(self.dialog, Dialog::None) {
            return;
        }
        let pal = self.pal;
        let mut dialog = std::mem::replace(&mut self.dialog, Dialog::None);
        let mut done = Done::Keep;
        let width = match &dialog {
            Dialog::BatchRename(_) => widgets::DLG_WIDE,
            Dialog::OpenWith { .. } | Dialog::NewFolder { .. } | Dialog::PasteImage { .. } | Dialog::SelectPattern { .. } | Dialog::Tags(_) => 480.0,
            _ => widgets::DLG_W,
        };
        let modal = widgets::modal(ctx, egui::Id::unique("dialog"), &pal, width, |ui| {
            match &mut dialog {
                Dialog::None => {}
                Dialog::NewFolder { dir, name, file, fresh } => {
                    widgets::head(
                        ui,
                        &pal,
                        if *file { G_FILE_PLUS } else { G_FOLDER_PLUS },
                        if *file { tr("New file") } else { tr("New folder") },
                        Tone::Accent,
                    );
                    let ok = widgets::body(ui, |ui| {
                        widgets::field(ui, &pal, tr("Name"), |ui| {
                            let r = name_field(ui, &pal, name, fresh, *file, "");
                            r.lost_focus() && enter(ui)
                        })
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Create"), Btn::Primary).clicked() || ok {
                                let (d, n, f) = (dir.clone(), name.clone(), *file);
                                self.create(d, n, f);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::PasteImage { dir, name, fresh, bytes } => {
                    widgets::head(ui, &pal, G_PASTE, tr("Paste image"), Tone::Accent);
                    let ok = widgets::body(ui, |ui| {
                        let kind = crate::fsx::split_ext(name).1.trim_start_matches('.').to_uppercase();
                        widgets::para(ui, &pal, &trf("{} image, {}: it is saved as a file here.", &[&kind, &crate::fsx::human(bytes.len() as u64)]));
                        ui.add_space(8.0);
                        widgets::field(ui, &pal, tr("Name"), |ui| {
                            let r = name_field(ui, &pal, name, fresh, true, "");
                            r.lost_focus() && enter(ui)
                        })
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Save"), Btn::Primary).clicked() || ok {
                                let (d, n) = (dir.clone(), name.clone());
                                self.save_image(d, n, bytes);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::ConfirmDelete { paths } => {
                    widgets::head(ui, &pal, G_TRASH, tr("Delete permanently?"), Tone::Danger);
                    widgets::body(ui, |ui| {
                        let what = if paths.len() == 1 {
                            trf("“{}”", &[&paths[0].file_name().unwrap_or_default().to_string_lossy()])
                        } else {
                            plural(paths.len(), "item", "items")
                        };
                        widgets::para(ui, &pal, &trf("{} will be deleted for good: they do not go to the trash.", &[&what]));
                        if paths.len() > 1 {
                            let names: Vec<String> = paths.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
                            widgets::item_list(ui, &pal, &names);
                        }
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Delete"), Btn::Danger).clicked() || enter(ui) {
                                let p = paths.clone();
                                self.delete_confirmed(p);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::ConfirmReplace { paths, existing } => {
                    let names: Vec<String> = existing.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
                    let title =
                        if names.len() == 1 { trf("Replace “{}”?", &[&names[0]]) } else { trf("Replace {}?", &[&plural(names.len(), "file", "files")]) };
                    widgets::head(ui, &pal, G_ALERT, &title, Tone::Danger);
                    widgets::body(ui, |ui| {
                        if names.len() == 1 {
                            widgets::para(ui, &pal, tr("A file of this name is already here: saving replaces what it holds."));
                        } else {
                            widgets::para(ui, &pal, tr("These files are already here: saving replaces what they hold."));
                            widgets::item_list(ui, &pal, &names);
                        }
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Replace"), Btn::Danger).clicked() || enter(ui) {
                                let p = paths.clone();
                                self.chooser_finish(p);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::ConfirmEmptyTrash => {
                    widgets::head(ui, &pal, G_TRASH, tr("Empty the trash?"), Tone::Danger);
                    widgets::body(ui, |ui| widgets::para(ui, &pal, tr("Everything in the trash is deleted for good, on every drive.")));
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Empty"), Btn::Danger).clicked() {
                                self.toast(tr("Emptying the trash…"), false);
                                self.in_background(|| match crate::trash::empty() {
                                    Ok(()) => vec![crate::app::BgDone::Toast(tr("The trash is empty").into(), false), crate::app::BgDone::Reload],
                                    Err(e) => vec![crate::app::BgDone::Toast(e, true), crate::app::BgDone::Reload],
                                });
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::Compress { paths, dir, name, fresh, format, level } => {
                    use crate::archive::{self, Format, Level};
                    widgets::head(ui, &pal, G_ARCHIVE, tr("Create an archive"), Tone::Accent);
                    let n = name.trim().to_string();
                    let valid = !n.is_empty() && !n.contains('/') && n != "." && n != "..";
                    let ok = widgets::body(ui, |ui| {
                        widgets::para(ui, &pal, &trf("{} into an archive, in the same folder.", &[&plural(paths.len(), "item", "items")]));
                        widgets::field(ui, &pal, tr("Format"), |ui| {
                            let opts =
                                [(Format::Zip, tr("zip (opens anywhere)")), (Format::TarZst, tr("tar.zst (faster and smaller, keeps permissions and links)"))];
                            if widgets::select(ui, &pal, "compress-format", format, &opts, 0.0) {
                                // the extension follows the format, the name stays
                                *name = format!("{}{}", archive::stem(name.trim()), format.ext());
                                if !format.levels().contains(level) {
                                    *level = Level::Normal;
                                }
                                *fresh = true;
                            }
                        });
                        let ok = widgets::field(ui, &pal, tr("Archive name"), |ui| {
                            let r = name_field(ui, &pal, name, fresh, true, "");
                            r.lost_focus() && enter(ui)
                        });
                        if !valid && !n.is_empty() {
                            result_line(ui, tr("Invalid name"), pal.crit);
                        }
                        widgets::field(ui, &pal, tr("Compression"), |ui| {
                            let label = |l: Level| match l {
                                Level::Normal => tr("Normal"),
                                Level::Fast => tr("Fast"),
                                Level::None => tr("None (store only, the fastest)"),
                                Level::Best => tr("Best (slow)"),
                            };
                            let options: Vec<(Level, &str)> = format.levels().iter().map(|&l| (l, label(l))).collect();
                            widgets::select(ui, &pal, "compress-level", level, &options, 0.0);
                        });
                        ui.add_space(6.0);
                        widgets::hint(
                            ui,
                            &pal,
                            match format {
                                Format::Zip => tr("Photos, videos, music and archives are stored as they are: compressing them again saves no space."),
                                Format::TarZst => tr("Photos, videos, music and archives do not get smaller, but zstd goes through them without slowing down."),
                            },
                        );
                        ok
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::btn(ui, &pal, None, tr("Compress"), Btn::Primary, valid, false).clicked() || (ok && valid) {
                                let op = Op::Compress { name: archive::file_name(&n, *format), format: *format, level: *level };
                                let spec = Spec { op, sources: paths.clone(), dest: dir.clone(), verify: false, policy: self.cfg.conflict };
                                self.start_job(spec);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::Tags(f) => {
                    widgets::head(ui, &pal, "@hash", tr("Tags"), Tone::Accent);
                    let mut save = false;
                    widgets::body(ui, |ui| {
                        if f.paths.len() > 1 {
                            widgets::para(ui, &pal, &trf("{} items: a tag added goes on all of them, one removed off all of them.", &[&f.paths.len()]));
                        }
                        let shown = f.shown();
                        ui.add_space(4.0);
                        if shown.is_empty() {
                            widgets::hint(ui, &pal, tr("No tags yet"));
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                for (t, all) in &shown {
                                    let (r, gone) = crate::marks::tag_chip(ui, &pal, t, !all, true);
                                    if !all {
                                        r.on_hover_text(tr("On some of the items"));
                                    }
                                    if gone {
                                        f.remove(t);
                                    }
                                }
                            });
                        }
                        save |= widgets::field(ui, &pal, tr("Add tags"), |ui| {
                            let id = ui.scope_id().with("tag-input");
                            let hint = widgets::placeholder(&pal, tr("A name, or several separated by commas"));
                            let r = widgets::input(ui, &pal, egui::TextEdit::singleline(&mut f.input).id(id).hint_text(hint), 0.0);
                            if f.fresh {
                                f.fresh = false;
                                r.request_focus();
                            }
                            let entered = r.lost_focus() && enter(ui);
                            if entered && !f.input.trim().is_empty() {
                                // Enter adds what is typed; Enter on an empty field saves
                                f.take_input();
                                r.request_focus();
                                false
                            } else {
                                entered
                            }
                        });
                        // the folder's other tags and the colour labels, a click away
                        let picks: Vec<String> = f
                            .suggested
                            .iter()
                            .cloned()
                            .chain(crate::marks::LABELS.iter().map(|l| l.to_string()))
                            .filter(|t| !shown.iter().any(|(s, _)| s.eq_ignore_ascii_case(t)))
                            .collect();
                        if !picks.is_empty() {
                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                for t in &picks {
                                    if crate::marks::tag_chip(ui, &pal, t, true, false).0.on_hover_text(tr("Add")).clicked() {
                                        f.add(t);
                                    }
                                }
                            });
                        }
                        if let Some(c) = &mut f.comment {
                            widgets::field(ui, &pal, tr("Comment"), |ui| widgets::input(ui, &pal, egui::TextEdit::singleline(c), 0.0));
                        }
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Save"), Btn::Primary).clicked() || save {
                                f.take_input();
                                self.save_tags(f);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::SelectPattern { add, pattern, fresh } => {
                    widgets::head(ui, &pal, G_FILTER, if *add { tr("Select by pattern") } else { tr("Deselect by pattern") }, Tone::Accent);
                    let ok = widgets::body(ui, |ui| {
                        let ok = widgets::field(ui, &pal, tr("Pattern"), |ui| {
                            let r = name_field(ui, &pal, pattern, fresh, false, "*.mkv; *.srt");
                            r.lost_focus() && enter(ui)
                        });
                        ui.add_space(6.0);
                        widgets::hint(ui, &pal, tr("Wildcards * and ?, several patterns separated by ;"));
                        ok
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, if *add { tr("Select") } else { tr("Deselect") }, Btn::Primary).clicked() || ok {
                                let (p, a) = (pattern.clone(), *add);
                                self.pane_mut().select_pattern(&p, a);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::ArchivePassword { archive, password, wrong, fresh, then } => {
                    widgets::head(ui, &pal, G_SHIELD, tr("Archive password"), Tone::Accent);
                    let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let ok = widgets::body(ui, |ui| {
                        widgets::para(ui, &pal, &trf("“{}” is protected by a password.", &[&name]));
                        let ok = widgets::field(ui, &pal, tr("Password"), |ui| {
                            let id = ui.scope_id().with("archive-pw");
                            let r = widgets::input(ui, &pal, egui::TextEdit::singleline(password).id(id).password(true), 0.0);
                            if *fresh {
                                *fresh = false;
                                r.request_focus();
                            }
                            r.lost_focus() && enter(ui)
                        });
                        if *wrong {
                            result_line(ui, tr("Wrong password"), pal.crit);
                        }
                        ui.add_space(6.0);
                        widgets::hint(ui, &pal, tr("Kept in memory until ryfile closes, never saved."));
                        ok
                    });
                    let job = matches!(then, crate::app::AfterPassword::Job(_));
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            let label = if job { tr("Extract") } else { tr("Open") };
                            let filled = !password.is_empty();
                            if widgets::btn(ui, &pal, None, label, Btn::Primary, filled, false).clicked() || (ok && filled) {
                                let then = std::mem::replace(then, crate::app::AfterPassword::Retry);
                                let (a, pw) = (archive.clone(), std::mem::take(password));
                                self.archive_password(&a, &pw, then);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                password.clear();
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::RenameFavorite { path, name, fresh } => {
                    widgets::head(ui, &pal, G_RENAME, tr("Rename favorite"), Tone::Accent);
                    let folder = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
                    let ok = widgets::body(ui, |ui| {
                        let ok = widgets::field(ui, &pal, tr("Name in the sidebar"), |ui| {
                            let r = name_field(ui, &pal, name, fresh, false, &folder);
                            r.lost_focus() && enter(ui)
                        });
                        ui.add_space(6.0);
                        widgets::hint(ui, &pal, tr("Only the name shown in the sidebar: the folder keeps its own. Empty: the folder's name."));
                        ok
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Rename"), Btn::Primary).clicked() || ok {
                                let (p, n) = (path.clone(), name.clone());
                                self.rename_favorite(&p, &n);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::Describe { key, name, text, fresh } => {
                    widgets::head(ui, &pal, G_RENAME, &trf("Description of “{}”", &[&name]), Tone::Accent);
                    let ok = widgets::body(ui, |ui| {
                        let ok = widgets::field(ui, &pal, tr("Description"), |ui| {
                            let r = name_field(ui, &pal, text, fresh, false, "");
                            r.lost_focus() && enter(ui)
                        });
                        ui.add_space(6.0);
                        widgets::hint(ui, &pal, tr("Shown under the name in the sidebar. Empty: none."));
                        ok
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Save"), Btn::Primary).clicked() || ok {
                                let (k, t) = (key.clone(), text.clone());
                                self.describe(&k, &t);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::RenameSection { key, name, default, fresh } => {
                    widgets::head(ui, &pal, G_RENAME, tr("Rename section"), Tone::Accent);
                    let ok = widgets::body(ui, |ui| {
                        let ok = widgets::field(ui, &pal, tr("Name in the sidebar"), |ui| {
                            let r = name_field(ui, &pal, name, fresh, false, default);
                            r.lost_focus() && enter(ui)
                        });
                        ui.add_space(6.0);
                        widgets::hint(ui, &pal, &trf("Empty: the usual name ({}).", &[&default]));
                        ok
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Rename"), Btn::Primary).clicked() || ok {
                                let (k, n, d) = (key.clone(), name.clone(), default.clone());
                                self.rename_section(&k, &n, &d);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::RenameConn { id, name, fresh } => {
                    widgets::head(ui, &pal, G_RENAME, tr("Rename connection"), Tone::Accent);
                    let valid = !name.trim().is_empty();
                    let ok = widgets::body(ui, |ui| {
                        let ok = widgets::field(ui, &pal, tr("Name in the sidebar"), |ui| {
                            let r = name_field(ui, &pal, name, fresh, false, "");
                            r.lost_focus() && enter(ui)
                        });
                        if !valid {
                            result_line(ui, tr("The name cannot be empty"), pal.crit);
                        }
                        ok
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::btn(ui, &pal, None, tr("Rename"), Btn::Primary, valid, false).clicked() || (ok && valid) {
                                let (i, n) = (id.clone(), name.clone());
                                self.rename_conn(&i, &n);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::DeleteConn { id, name } => {
                    widgets::head(ui, &pal, G_TRASH, tr("Delete the connection?"), Tone::Danger);
                    widgets::body(ui, |ui| {
                        widgets::para(ui, &pal, &trf("“{}” leaves the sidebar, with its saved password. The files on the server stay where they are.", &[name]))
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Delete"), Btn::Danger).clicked() || enter(ui) {
                                let i = id.clone();
                                self.delete_conn(&i);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::SaveLayout { name, fresh } => {
                    widgets::head(ui, &pal, "@save", tr("Save layout"), Tone::Accent);
                    let valid = !name.trim().is_empty();
                    let taken = self.cfg.layouts.iter().any(|l| l.name == name.trim());
                    let ok = widgets::body(ui, |ui| {
                        widgets::para(ui, &pal, &plural(self.tabs.len(), "tab", "tabs"));
                        let ok = widgets::field(ui, &pal, tr("Name"), |ui| {
                            let r = name_field(ui, &pal, name, fresh, false, "");
                            r.lost_focus() && enter(ui)
                        });
                        ui.add_space(6.0);
                        if taken {
                            result_line(ui, tr("A layout with this name is there: it is replaced"), pal.warn);
                        } else {
                            widgets::hint(ui, &pal, tr("The tabs, their panes, folders, views and sort. In the menu under Layouts."));
                        }
                        ok
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::btn(ui, &pal, None, tr("Save"), Btn::Primary, valid, false).clicked() || (ok && valid) {
                                let n = name.clone();
                                self.save_layout(&n);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::RenameLayout { old, name, fresh } => {
                    widgets::head(ui, &pal, G_RENAME, tr("Rename layout"), Tone::Accent);
                    let n = name.trim();
                    let taken = n != old.as_str() && self.cfg.layouts.iter().any(|l| l.name == n);
                    let valid = !n.is_empty() && !taken;
                    let ok = widgets::body(ui, |ui| {
                        let ok = widgets::field(ui, &pal, tr("Name"), |ui| {
                            let r = name_field(ui, &pal, name, fresh, false, "");
                            r.lost_focus() && enter(ui)
                        });
                        if name.trim().is_empty() {
                            result_line(ui, tr("The name cannot be empty"), pal.crit);
                        } else if taken {
                            result_line(ui, tr("Another layout has this name"), pal.crit);
                        }
                        ok
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::btn(ui, &pal, None, tr("Rename"), Btn::Primary, valid, false).clicked() || (ok && valid) {
                                let (o, n) = (old.clone(), name.clone());
                                self.rename_layout(&o, &n);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::DeleteLayout { name } => {
                    widgets::head(ui, &pal, G_TRASH, tr("Delete the layout?"), Tone::Danger);
                    widgets::body(ui, |ui| widgets::para(ui, &pal, &trf("“{}” leaves the Layouts menu. The open tabs stay as they are.", &[name])));
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, tr("Delete"), Btn::Danger).clicked() || enter(ui) {
                                let n = name.clone();
                                self.delete_layout(&n);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::Connect(f) => {
                    if self.conn_form(ui, f) {
                        done = Done::Close;
                    }
                }
                Dialog::AdvSearch(f) => {
                    if self.adv_form(ui, f) {
                        done = Done::Close;
                    }
                }
                Dialog::CopyTo { op, paths, dest, verify, fresh } => {
                    let copy = *op == Op::Copy;
                    widgets::head(ui, &pal, if copy { G_COPY } else { G_MOVE }, if copy { tr("Copy to") } else { tr("Move to") }, Tone::Accent);
                    let ok = widgets::body(ui, |ui| {
                        widgets::para(ui, &pal, &plural(paths.len(), "item", "items"));
                        let ok = widgets::field(ui, &pal, tr("Folder"), |ui| {
                            let r = name_field(ui, &pal, dest, fresh, false, "");
                            r.lost_focus() && enter(ui)
                        });
                        ui.add_space(4.0);
                        widgets::check(ui, &pal, verify, tr("Verify the copy (reads it back, xxh3)"));
                        ok
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::button(ui, &pal, if copy { tr("Copy") } else { tr("Move") }, Btn::Primary).clicked() || ok {
                                let d = crate::fsx::expand_tilde(dest);
                                let spec = Spec { op: op.clone(), sources: paths.clone(), dest: d, verify: *verify, policy: self.cfg.conflict };
                                self.start_job(spec);
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::DropMenu { target, paths } => {
                    let title = trf("{} to “{}”", &[&plural(paths.len(), "item", "items"), &target.file_name().unwrap_or_default().to_string_lossy()]);
                    widgets::head(ui, &pal, G_MOVE, &title, Tone::Accent);
                    let mut pick = None;
                    widgets::foot(
                        ui,
                        |ui| {
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                        |ui| {
                            if widgets::button(ui, &pal, tr("Move here"), Btn::Primary).clicked() {
                                pick = Some((Op::Move, false));
                            }
                            if widgets::button(ui, &pal, tr("Copy here"), Btn::Normal).clicked() {
                                pick = Some((Op::Copy, false));
                            }
                            if widgets::button(ui, &pal, tr("Copy here with verification"), Btn::Normal).clicked() {
                                pick = Some((Op::Copy, true));
                            }
                        },
                    );
                    if let Some((op, verify)) = pick {
                        let spec = Spec { op, sources: paths.clone(), dest: target.clone(), verify, policy: self.cfg.conflict };
                        self.start_job(spec);
                        done = Done::Close;
                    }
                }
                Dialog::OpenWith { files, apps, all, filter, apps_all } => {
                    widgets::head(ui, &pal, G_OPEN_WITH, tr("Open with"), Tone::Accent);
                    let mut chosen = None;
                    widgets::body(ui, |ui| {
                        let mime = files.first().map(|f| crate::open::mime_of(f, false)).unwrap_or_default();
                        ui.label(RichText::new(&mime).size(12.0).color(pal.subtle).family(egui::FontFamily::Monospace));
                        ui.add_space(8.0);
                        let r = widgets::input(
                            ui,
                            &pal,
                            egui::TextEdit::singleline(filter).hint_text(widgets::placeholder(&pal, tr("Filter the applications"))),
                            0.0,
                        );
                        if ui.memory(|m| m.focused().is_none()) {
                            r.request_focus();
                        }
                        if *all && apps_all.is_empty() {
                            *apps_all = crate::open::all_apps();
                        }
                        let list: &Vec<crate::open::App> = if *all { apps_all } else { apps };
                        let f = filter.to_lowercase();
                        ui.add_space(8.0);
                        egui::Frame::NONE.fill(pal.bg).stroke(egui::Stroke::new(1.0, pal.border)).corner_radius(9).inner_margin(4).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show(ui, |ui| {
                                for a in list.iter().filter(|a| f.is_empty() || a.name.to_lowercase().contains(&f)) {
                                    // a row of rynas's picker list: hover fills it, a click opens
                                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.0), egui::Sense::click());
                                    if resp.hovered() {
                                        ui.painter().rect_filled(rect, 6, pal.surface2);
                                    }
                                    widgets::glyph(ui.painter(), rect.left_center() + Vec2::new(18.0, 0.0), 15.0, G_OPEN_WITH, pal.t_blue);
                                    ui.painter().text(
                                        rect.left_center() + Vec2::new(36.0, 0.0),
                                        egui::Align2::LEFT_CENTER,
                                        &a.name,
                                        egui::FontId::proportional(14.0),
                                        pal.text,
                                    );
                                    if resp.on_hover_text(&a.exec).clicked() {
                                        chosen = Some(a.clone());
                                    }
                                }
                            });
                        });
                    });
                    if let Some(a) = chosen {
                        if files.iter().any(|f| crate::arcfs::fetched(f)) {
                            self.open_remote(files.clone(), Some(a));
                        } else if let Err(e) = crate::open::launch(&a, files) {
                            self.toast(e, true);
                        }
                        done = Done::Close;
                    }
                    widgets::foot(
                        ui,
                        |ui| {
                            if !*all && widgets::button(ui, &pal, tr("All applications…"), Btn::Normal).clicked() {
                                *all = true;
                            }
                        },
                        |ui| {
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
                Dialog::BatchRename(br) => {
                    widgets::head(ui, &pal, G_RENAME, &trf("Rename {}", &[&plural(br.items.len(), "item", "items")]), Tone::Accent);
                    // the files' details are read on a thread: drawn again until they are all in
                    if br.poll() {
                        ctx.request_repaint_after(std::time::Duration::from_millis(150));
                    }
                    let plan = br.plan();
                    let before = br.opts.clone();
                    let presets = &mut self.cfg;
                    widgets::body(ui, |ui| {
                        let half = (ui.available_width() - 12.0) / 2.0;
                        // presets: pick one, save the settings under a name, delete
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                            widgets::inline_label(ui, &pal, tr("Preset"));
                            let names: Vec<String> = presets.rename_presets.iter().map(|p| p.name.clone()).collect();
                            // the user's first, then ryfile's own (not the ones a saved preset shadows)
                            let builtin: Vec<crate::rename::Preset> = crate::rename::builtin().into_iter().filter(|b| !names.contains(&b.name)).collect();
                            let mut opts: Vec<(String, &str)> = vec![(String::new(), tr("No preset"))];
                            opts.extend(names.iter().map(|n| (n.clone(), n.as_str())));
                            opts.extend(builtin.iter().map(|b| (b.name.clone(), b.name.as_str())));
                            if widgets::select(ui, &pal, "rename-preset", &mut br.preset, &opts, 260.0)
                                && let Some(p) = presets.rename_presets.iter().chain(builtin.iter()).find(|p| p.name == br.preset).cloned()
                            {
                                br.load(&p);
                            }
                            widgets::input(
                                ui,
                                &pal,
                                egui::TextEdit::singleline(&mut br.preset_name).hint_text(widgets::placeholder(&pal, tr("Name of the preset"))),
                                180.0,
                            );
                            let name = br.preset_name.trim().to_string();
                            if widgets::btn(ui, &pal, None, tr("Save"), Btn::Normal, !name.is_empty(), false).clicked() {
                                let p = crate::rename::Preset { name: name.clone(), opts: br.opts.clone() };
                                match presets.rename_presets.iter_mut().find(|q| q.name == name) {
                                    Some(q) => *q = p,
                                    None => presets.rename_presets.push(p),
                                }
                                presets.save();
                                br.preset = name;
                            }
                            let known = !br.preset.is_empty() && names.contains(&br.preset);
                            if widgets::btn(ui, &pal, None, tr("Delete"), Btn::Normal, known, false).clicked() {
                                presets.rename_presets.retain(|p| p.name != br.preset);
                                presets.save();
                                br.preset.clear();
                            }
                        });
                        widgets::field(ui, &pal, tr("Name"), |ui| {
                            widgets::input(ui, &pal, egui::TextEdit::singleline(&mut br.opts.mask), 0.0);
                        });
                        // the tokens of the mask: a click adds one at the end; the second row,
                        // the files' details, read only when the mask has one
                        let chips = |ui: &mut egui::Ui, mask: &mut String, toks: &[(&str, &str)]| {
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                                for (tok, what) in toks {
                                    let g = ui.painter().layout_no_wrap(tok.to_string(), egui::FontId::monospace(11.5), egui::Color32::PLACEHOLDER);
                                    let (rect, r) = ui.allocate_exact_size(Vec2::new(g.size().x + 14.0, 20.0), egui::Sense::click());
                                    let hot = r.hovered();
                                    ui.painter().rect(
                                        rect,
                                        6,
                                        pal.surface2,
                                        egui::Stroke::new(1.0, if hot { pal.accent } else { pal.border }),
                                        egui::StrokeKind::Inside,
                                    );
                                    ui.painter().galley(rect.center() - g.size() / 2.0, g, if hot { pal.text } else { pal.muted });
                                    if r.on_hover_text(*what).clicked() {
                                        mask.push_str(tok);
                                    }
                                }
                            });
                        };
                        chips(
                            ui,
                            &mut br.opts.mask,
                            &[
                                ("[N]", tr("name")),
                                ("[N2-5]", tr("part")),
                                ("[E]", tr("extension")),
                                ("[C]", tr("counter")),
                                ("[D]", tr("date")),
                                ("[T]", tr("time")),
                                ("[P]", tr("folder")),
                            ],
                        );
                        chips(
                            ui,
                            &mut br.opts.mask,
                            &[
                                ("[exif_date]", tr("date taken (photos, videos)")),
                                ("[exif_time]", tr("time taken")),
                                ("[camera]", tr("camera")),
                                ("[width]", tr("width in pixels")),
                                ("[height]", tr("height in pixels")),
                                ("[artist]", tr("artist (songs)")),
                                ("[album]", tr("album")),
                                ("[title]", tr("song's title")),
                                ("[track]", tr("track number")),
                            ],
                        );
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            ui.vertical(|ui| {
                                ui.set_width(half);
                                widgets::field(ui, &pal, tr("Find"), |ui| {
                                    let r = widgets::input(ui, &pal, egui::TextEdit::singleline(&mut br.opts.find), half);
                                    blank_note(ui, &pal, &r, &br.opts.find);
                                    r
                                });
                                if let Some(e) = &plan.regex_error {
                                    result_line(ui, e, pal.crit);
                                }
                            });
                            ui.vertical(|ui| {
                                ui.set_width(half);
                                let hint = if br.opts.regex { "$1, ${name}" } else { "" };
                                widgets::field(ui, &pal, tr("Replace with"), |ui| {
                                    let r = widgets::input(
                                        ui,
                                        &pal,
                                        egui::TextEdit::singleline(&mut br.opts.replace).hint_text(widgets::placeholder(&pal, hint)),
                                        half,
                                    );
                                    blank_note(ui, &pal, &r, &br.opts.replace);
                                    r
                                });
                            });
                        });
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 18.0;
                            widgets::check(ui, &pal, &mut br.opts.regex, tr("Regular expression"));
                            widgets::check(ui, &pal, &mut br.opts.ignore_case, tr("Ignore case"));
                        });
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                            widgets::inline_label(ui, &pal, tr("Case"));
                            // "Title" is also a song's title (the info panel): another translation here
                            let cases = [(Case::Keep, tr("Keep")), (Case::Lower, tr("lower")), (Case::Upper, tr("UPPER")), (Case::Title, trc("case", "Title"))];
                            widgets::seg(ui, &pal, &mut br.opts.case, &cases);
                            ui.add_space(10.0);
                            widgets::inline_label(ui, &pal, tr("Counter from"));
                            widgets::number(ui, &pal, &mut br.opts.start, 0..=u64::MAX, 64.0);
                            ui.add_space(4.0);
                            widgets::inline_label(ui, &pal, tr("step"));
                            widgets::number(ui, &pal, &mut br.opts.step, 1..=1000, 52.0);
                            ui.add_space(4.0);
                            widgets::inline_label(ui, &pal, tr("digits"));
                            widgets::number(ui, &pal, &mut br.opts.digits, 1..=8, 44.0);
                        });
                        // before → after, as rynas's preview list
                        ui.add_space(10.0);
                        let w = ui.available_width();
                        let (hr, _) = ui.allocate_exact_size(Vec2::new(w, 16.0), egui::Sense::hover());
                        let col = (w - 20.0 - 18.0 - 12.0) / 2.0;
                        let g = widgets::caps(ui, tr("Before"), 11.0, 0.05, pal.subtle, false);
                        ui.painter().galley(egui::pos2(hr.left() + 10.0, hr.center().y - g.size().y / 2.0), g, pal.subtle);
                        let g = widgets::caps(ui, tr("After"), 11.0, 0.05, pal.subtle, false);
                        ui.painter().galley(egui::pos2(hr.left() + 10.0 + col + 30.0, hr.center().y - g.size().y / 2.0), g, pal.subtle);
                        ui.add_space(4.0);
                        widgets::list_frame(&pal).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            egui::ScrollArea::vertical().max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
                                let font = egui::FontId::monospace(12.0);
                                for i in 0..br.items.len() {
                                    let new = plan.names[i].as_str();
                                    let same = new == br.items[i].name;
                                    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), egui::Sense::hover());
                                    if i > 0 {
                                        ui.painter().hline(rect.x_range(), rect.top(), egui::Stroke::new(1.0, pal.border.gamma_multiply(0.6)));
                                    }
                                    let left = egui::Rect::from_min_size(rect.min, Vec2::new(col, rect.height()));
                                    ui.painter().with_clip_rect(left).text(
                                        left.left_center(),
                                        egui::Align2::LEFT_CENTER,
                                        &br.items[i].name,
                                        font.clone(),
                                        pal.text,
                                    );
                                    ui.painter().text(
                                        egui::pos2(rect.left() + col + 15.0, rect.center().y),
                                        egui::Align2::CENTER_CENTER,
                                        "→",
                                        font.clone(),
                                        pal.subtle,
                                    );
                                    let right = egui::Rect::from_min_size(egui::pos2(rect.left() + col + 30.0, rect.top()), Vec2::new(col, rect.height()));
                                    ui.painter().with_clip_rect(right).text(
                                        right.left_center(),
                                        egui::Align2::LEFT_CENTER,
                                        new,
                                        font.clone(),
                                        // taken or invalid names in red, as the line under the list
                                        if plan.bad[i] {
                                            pal.crit
                                        } else if same {
                                            pal.muted
                                        } else {
                                            pal.accent
                                        },
                                    );
                                }
                            });
                        });
                        // the names above are those of the settings before this frame's edits
                        if br.opts != before {
                            ui.ctx().request_repaint();
                        }
                        // the regular expression's error is under its field
                        if let Some(p) = plan.problem.as_ref().filter(|_| plan.regex_error.is_none()) {
                            result_line(ui, p, if plan.loading { pal.muted } else { pal.crit });
                        }
                    });
                    widgets::foot(
                        ui,
                        |_| {},
                        |ui| {
                            if widgets::btn(ui, &pal, None, tr("Rename"), Btn::Primary, plan.problem.is_none(), false).clicked() {
                                match br.apply() {
                                    Ok(pairs) => {
                                        let n = pairs.len();
                                        let sel: Vec<PathBuf> = pairs.iter().map(|(_, t)| t.clone()).collect();
                                        self.folders_moved(&pairs);
                                        self.undo.push(crate::app::Undo::Renamed(pairs));
                                        self.pane_mut().select_after = Some(sel);
                                        self.toast(trf("Renamed {}", &[&plural(n, "item", "items")]), false);
                                    }
                                    Err(e) => self.toast(e, true),
                                }
                                self.reload_remote();
                                done = Done::Close;
                            }
                            if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                                done = Done::Close;
                            }
                        },
                    );
                }
            }
        });
        // a click on the shade closes only the dialogs without anything typed in them
        let typed = matches!(
            dialog,
            Dialog::NewFolder { .. }
                | Dialog::PasteImage { .. }
                | Dialog::Compress { .. }
                | Dialog::CopyTo { .. }
                | Dialog::BatchRename(_)
                | Dialog::SelectPattern { .. }
                | Dialog::Tags(_)
                | Dialog::Connect(_)
                | Dialog::AdvSearch(_)
                | Dialog::RenameFavorite { .. }
                | Dialog::RenameSection { .. }
                | Dialog::Describe { .. }
                | Dialog::RenameConn { .. }
                | Dialog::SaveLayout { .. }
                | Dialog::RenameLayout { .. }
                | Dialog::ArchivePassword { .. }
        );
        if modal.should_close() && !typed {
            done = Done::Close;
        }
        if let Done::Keep = done {
            // an action inside may have opened another dialog; keep that one
            if matches!(self.dialog, Dialog::None) {
                self.dialog = dialog;
            }
        }
    }

    /// Opens the advanced search for the folder of the pane, with the last criteria (or
    /// what is in the filter box as the name).
    pub fn open_adv_search(&mut self) {
        let p = self.pane();
        if !p.can_search() {
            return;
        }
        let Some(root) = p.dir().map(|d| d.to_path_buf()) else { return };
        let remote = crate::vfs::is_remote(&root) || crate::arcfs::in_archive(&root);
        let mut c = self.adv_last.clone();
        if !p.filter.trim().is_empty() && p.adv.is_none() {
            c.name = p.filter.trim().to_string();
        }
        self.dialog = Dialog::AdvSearch(Box::new(AdvForm { c, root, remote, picked: String::new(), save_name: String::new(), error: None, focus: true }));
    }

    /// The advanced search's form: name, text inside, size, date, type, folders to skip;
    /// the saved searches above, saving on the left of the foot. True when it closes.
    fn adv_form(&mut self, ui: &mut egui::Ui, f: &mut AdvForm) -> bool {
        use crate::search::{DateRange, KindFilter, NameMode};
        let pal = self.pal;
        let mut close = false;
        let folder = f.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| crate::vfs::display(&f.root));
        widgets::head(ui, &pal, G_SEARCH, &trf("Search in {}", &[&folder]), Tone::Accent);
        let mut go = false;
        widgets::body(ui, |ui| {
            if !self.cfg.saved_searches.is_empty() {
                widgets::field(ui, &pal, tr("Saved searches"), |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let mut opts: Vec<(String, &str)> = vec![(String::new(), tr("Choose…"))];
                        opts.extend(self.cfg.saved_searches.iter().map(|s| (s.name.clone(), s.name.as_str())));
                        let w = ui.available_width() - 90.0;
                        if widgets::select(ui, &pal, "adv-saved", &mut f.picked, &opts, w)
                            && let Some(s) = self.cfg.saved_searches.iter().find(|s| s.name == f.picked)
                        {
                            f.c = s.criteria.clone();
                            f.save_name = s.name.clone();
                            f.error = None;
                        }
                        if widgets::btn(ui, &pal, None, tr("Delete"), Btn::Danger, !f.picked.is_empty(), false).clicked() {
                            self.cfg.saved_searches.retain(|s| s.name != f.picked);
                            self.cfg.save();
                            f.picked.clear();
                        }
                    });
                });
            }
            widgets::field(ui, &pal, tr("Name"), |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let id = ui.scope_id().with("adv-name");
                    let hint = match f.c.name_mode {
                        NameMode::Words => tr("any name"),
                        NameMode::Glob => "*.mkv; *.srt",
                        NameMode::Regex => "^IMG_\\d+\\.jpe?g$",
                    };
                    let r = widgets::input(
                        ui,
                        &pal,
                        egui::TextEdit::singleline(&mut f.c.name).id(id).hint_text(widgets::placeholder(&pal, hint)),
                        ui.available_width() - 200.0,
                    );
                    if f.focus {
                        f.focus = false;
                        r.request_focus();
                    }
                    go |= r.lost_focus() && enter(ui);
                    let modes = [(NameMode::Words, tr("Words")), (NameMode::Glob, tr("Wildcards")), (NameMode::Regex, tr("Regex"))];
                    widgets::seg_sized(ui, &pal, &mut f.c.name_mode, &modes, 13.0, 9.0, 34.0);
                });
            });
            ui.add_space(4.0);
            widgets::hint(
                ui,
                &pal,
                match f.c.name_mode {
                    NameMode::Words => tr("Every word somewhere in the name, in any case."),
                    NameMode::Glob => tr("Wildcards * and ?, several patterns separated by ;"),
                    NameMode::Regex => tr("A regular expression, in any case."),
                },
            );
            widgets::field(ui, &pal, tr("Text inside the files"), |ui| {
                ui.add_enabled_ui(!f.remote, |ui| {
                    let r = widgets::input(ui, &pal, egui::TextEdit::singleline(&mut f.c.content), 0.0);
                    go |= r.lost_focus() && enter(ui);
                    // one line: the box, its label and the field centred on it
                    ui.add_space(6.0);
                    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 30.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        // the check box's own 6 px goes before it here: lined up with the field above
                        ui.add_space(-6.0);
                        widgets::check(ui, &pal, &mut f.c.match_case, tr("Match case"));
                        ui.add_space(12.0);
                        widgets::inline_label(ui, &pal, tr("Skip files over (MB)"));
                        widgets::number(ui, &pal, &mut f.c.content_max_mb, 1..=100_000, 70.0);
                    });
                });
            });
            widgets::hint(
                ui,
                &pal,
                if f.remote { tr("The text inside is searched in local folders only: here, name, size and date.") } else { tr("Binary files are skipped.") },
            );
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let w = (ui.available_width() - 10.0) / 2.0;
                for (label, text, hint) in [(tr("Size at least"), &mut f.c.size_min, "100 kB"), (tr("Size at most"), &mut f.c.size_max, "1.5 GB")] {
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        widgets::field(ui, &pal, label, |ui| {
                            let r = widgets::input(ui, &pal, egui::TextEdit::singleline(text).hint_text(widgets::placeholder(&pal, hint)), w);
                            go |= r.lost_focus() && enter(ui);
                        });
                    });
                }
            });
            widgets::field(ui, &pal, tr("Modified"), |ui| {
                let opts = [
                    (DateRange::Any, tr("Any time")),
                    (DateRange::Today, tr("Today")),
                    (DateRange::Last7, tr("In the last 7 days")),
                    (DateRange::Last30, tr("In the last 30 days")),
                    (DateRange::ThisYear, tr("This year")),
                    (DateRange::Between, tr("Between two dates")),
                ];
                widgets::select(ui, &pal, "adv-date", &mut f.c.date, &opts, 0.0);
            });
            if f.c.date == DateRange::Between {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let w = (ui.available_width() - 10.0) / 2.0;
                    for (label, text) in [(tr("From day"), &mut f.c.after), (tr("To day"), &mut f.c.before)] {
                        ui.vertical(|ui| {
                            ui.set_width(w);
                            widgets::field(ui, &pal, label, |ui| {
                                widgets::input(ui, &pal, egui::TextEdit::singleline(text).hint_text(widgets::placeholder(&pal, "YYYY-MM-DD")), w);
                            });
                        });
                    }
                });
            }
            widgets::field(ui, &pal, tr("Type"), |ui| {
                let opts = [(KindFilter::Both, tr("Files and folders")), (KindFilter::Files, tr("Files")), (KindFilter::Folders, tr("Folders"))];
                widgets::seg_sized(ui, &pal, &mut f.c.kind, &opts, 13.0, 12.0, 30.0);
            });
            widgets::field(ui, &pal, tr("Folders to skip"), |ui| {
                widgets::input(ui, &pal, egui::TextEdit::singleline(&mut f.c.exclude).hint_text(widgets::placeholder(&pal, ".git, node_modules, target")), 0.0);
            });
            widgets::check(ui, &pal, &mut f.c.hidden, tr("Hidden files and folders too"));
            if let Some(e) = &f.error {
                result_line(ui, e, pal.crit);
            }
        });
        let mut save = false;
        widgets::foot(
            ui,
            |ui| {
                widgets::input(ui, &pal, egui::TextEdit::singleline(&mut f.save_name).hint_text(widgets::placeholder(&pal, tr("Name to save as"))), 160.0);
                save = widgets::btn(ui, &pal, None, tr("Save"), Btn::Normal, !f.save_name.trim().is_empty(), false).clicked();
            },
            |ui| {
                go |= widgets::button(ui, &pal, tr("Search"), Btn::Primary).clicked();
                if widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked() {
                    close = true;
                }
            },
        );
        if f.remote {
            f.c.content.clear();
        }
        if save {
            let name = f.save_name.trim().to_string();
            let saved = crate::search::SavedSearch { name: name.clone(), criteria: f.c.clone() };
            match self.cfg.saved_searches.iter_mut().find(|s| s.name == name) {
                Some(s) => *s = saved,
                None => self.cfg.saved_searches.push(saved),
            }
            self.cfg.save();
            f.picked = name;
            self.toast(tr("Search saved"), false);
        }
        if go {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
            match crate::search::Matcher::new(&f.c, now) {
                Ok(m) => {
                    self.adv_last = f.c.clone();
                    let ctx = ui.ctx().clone();
                    self.pane_mut().set_adv_search(f.c.label(), m, &ctx);
                    close = true;
                }
                Err(e) => f.error = Some(e),
            }
        }
        close
    }

    /// The form of a connection, as rynas's (conns.js): the kind, the server's address (an
    /// address pasted whole fills the other fields), the name in the sidebar and the port,
    /// the domain (SMB), the user, how to log in (SFTP), the password or the key, the folder
    /// it starts in; Test on the left, Cancel and Save on the right. True when it closes.
    fn conn_form(&mut self, ui: &mut egui::Ui, f: &mut ConnForm) -> bool {
        use crate::conns::Kind;
        let pal = self.pal;
        let mut close = false;
        widgets::head(ui, &pal, G_SERVER, if f.editing { tr("Edit connection") } else { tr("New connection") }, Tone::Accent);
        if let Some(rx) = &f.test
            && let Ok(r) = rx.try_recv()
        {
            f.tested = Some(r);
            f.test = None;
        }
        let mut save = false;
        widgets::body(ui, |ui| {
            ui.add_space(2.0);
            let before = f.conn.kind;
            widgets::seg_sized(ui, &pal, &mut f.conn.kind, &[(Kind::Smb, "SMB"), (Kind::Sftp, "SFTP")], 13.3, 14.0, 30.0);
            if f.conn.kind != before && f.conn.kind == Kind::Sftp && f.conn.auth.is_empty() {
                f.conn.auth = "auto".into();
            }
            ui.add_space(4.0);
            let sftp = f.conn.kind == Kind::Sftp;
            widgets::field(ui, &pal, tr("Server address"), |ui| {
                let id = ui.scope_id().with("conn-host");
                let len = f.conn.host.len();
                let r = widgets::input(
                    ui,
                    &pal,
                    egui::TextEdit::singleline(&mut f.conn.host)
                        .id(id)
                        .hint_text(widgets::placeholder(&pal, tr("e.g. nas, \\\\nas\\folder or sftp://user@server"))),
                    0.0,
                );
                if f.focus && !f.editing {
                    f.focus = false;
                    r.request_focus();
                }
                // pasted whole (more than one letter at once), or left: spread over the fields
                if (r.changed() && f.conn.host.len() > len + 1) || r.lost_focus() {
                    f.spread();
                }
            });
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let w = ui.available_width() - 96.0 - 10.0;
                ui.vertical(|ui| {
                    ui.set_width(w);
                    widgets::field(ui, &pal, tr("Name in the sidebar"), |ui| {
                        let r = widgets::input(ui, &pal, egui::TextEdit::singleline(&mut f.conn.name), w);
                        if f.focus && f.editing {
                            f.focus = false;
                            r.request_focus();
                        }
                        if r.changed() {
                            f.name_touched = true;
                        }
                    });
                });
                ui.vertical(|ui| {
                    ui.set_width(96.0);
                    widgets::field(ui, &pal, tr("Port"), |ui| {
                        widgets::input(
                            ui,
                            &pal,
                            egui::TextEdit::singleline(&mut f.port).hint_text(widgets::placeholder(&pal, if sftp { "22" } else { "445" })),
                            96.0,
                        );
                    });
                });
            });
            ui.add_space(10.0);
            if !sftp {
                widgets::field(ui, &pal, tr("Domain"), |ui| {
                    widgets::input(
                        ui,
                        &pal,
                        egui::TextEdit::singleline(&mut f.conn.domain).hint_text(widgets::placeholder(&pal, tr("optional, e.g. COMPANY"))),
                        0.0,
                    );
                });
            }
            widgets::field(ui, &pal, tr("User"), |ui| {
                let hint = if sftp { tr("empty: from ~/.ssh/config, or yours") } else { tr("empty: guest") };
                widgets::input(ui, &pal, egui::TextEdit::singleline(&mut f.conn.user).hint_text(widgets::placeholder(&pal, hint)), 0.0);
            });
            if sftp {
                widgets::field(ui, &pal, tr("Login"), |ui| {
                    let opts =
                        [("auto".to_string(), tr("Agent and ~/.ssh keys")), ("password".to_string(), tr("Password")), ("own".to_string(), tr("A key file"))];
                    widgets::seg_sized(ui, &pal, &mut f.conn.auth, &opts, 13.3, 12.0, 30.0);
                });
                if f.conn.auth == "own" {
                    widgets::field(ui, &pal, tr("Key file"), |ui| {
                        let hint = if f.conn.key_info.is_empty() { "~/.ssh/id_ed25519" } else { tr("keep the imported key") };
                        widgets::input(ui, &pal, egui::TextEdit::singleline(&mut f.key_path).hint_text(widgets::placeholder(&pal, hint)), 0.0);
                        if !f.conn.key_info.is_empty() {
                            ui.add_space(4.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(trf("Loaded: {}", &[&f.conn.key_info])).size(11.0).family(egui::FontFamily::Monospace).color(pal.subtle),
                                )
                                .wrap(),
                            );
                        }
                    });
                    widgets::field(ui, &pal, tr("Passphrase"), |ui| {
                        widgets::input(
                            ui,
                            &pal,
                            egui::TextEdit::singleline(&mut f.passphrase).password(true).hint_text(widgets::placeholder(&pal, tr("if the key has one"))),
                            0.0,
                        );
                    });
                }
            }
            if !sftp || f.conn.auth != "own" {
                widgets::field(ui, &pal, tr("Password"), |ui| {
                    let hint = if sftp && f.conn.auth == "auto" { tr("used when no key is accepted (and as passphrase)") } else { tr("kept encrypted") };
                    widgets::input(ui, &pal, egui::TextEdit::singleline(&mut f.conn.password).password(true).hint_text(widgets::placeholder(&pal, hint)), 0.0);
                });
            }
            widgets::field(ui, &pal, tr("Starting folder"), |ui| {
                let hint = if sftp { tr("empty: the user's home") } else { tr("empty: the list of shared folders") };
                widgets::input(ui, &pal, egui::TextEdit::singleline(&mut f.conn.path).hint_text(widgets::placeholder(&pal, hint)), 0.0);
            });
            if sftp && !f.conn.host_key.is_empty() {
                ui.add_space(10.0);
                widgets::hint(ui, &pal, &trf("Server key: {}", &[&f.conn.host_key]));
                widgets::check(ui, &pal, &mut f.forget_key, tr("Record the server host key again (only after confirming that the key changed)"));
            }
            if f.test.is_some() {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    ui.add(egui::Spinner::new().size(12.0).color(pal.subtle));
                    ui.label(RichText::new(tr("Connecting…")).size(12.0).color(pal.subtle));
                });
            } else if let Some(t) = &f.tested {
                match t {
                    Ok(m) => result_line(ui, m, pal.ok),
                    Err(m) => result_line(ui, m, pal.crit),
                }
            }
            if let Some(e) = &f.error {
                result_line(ui, e, pal.crit);
            }
            if !f.editing {
                let imp = importable();
                if !imp.is_empty() {
                    ui.add_space(10.0);
                    if widgets::link(ui, &pal, &trf("Import {} from the bookmarks of the other file managers", &[&plural(imp.len(), "server", "servers")]))
                        .clicked()
                    {
                        let new = imp.into_iter().map(|(c, _)| crate::conns::Conn { id: crate::conns::new_id(), ..c });
                        match crate::vfs::change_connections(|all| all.extend(new)) {
                            Ok(()) => close = true,
                            Err(e) => f.error = Some(crate::fsx::describe(&e)),
                        }
                    }
                }
            }
            save = enter(ui) && f.test.is_none();
        });
        let (mut test, mut remove, mut really, mut ok, mut cancel) = (false, false, false, save, false);
        let (testing, editing, confirm) = (f.test.is_some(), f.editing, f.confirm_delete);
        widgets::foot(
            ui,
            |ui| {
                test = widgets::btn(ui, &pal, None, tr("Test"), Btn::Normal, !testing, false).clicked();
                if editing {
                    if confirm {
                        really = widgets::button(ui, &pal, tr("Really remove"), Btn::Danger).clicked();
                    } else {
                        remove = widgets::button(ui, &pal, tr("Remove"), Btn::Ghost).clicked();
                    }
                }
            },
            |ui| {
                ok |= widgets::button(ui, &pal, tr("Save"), Btn::Primary).clicked();
                cancel = widgets::button(ui, &pal, tr("Cancel"), Btn::Normal).clicked();
            },
        );
        if test {
            f.spread();
            match f.built() {
                Ok(c) => {
                    f.error = None;
                    f.tested = None;
                    let (tx, rx) = std::sync::mpsc::channel();
                    f.test = Some(rx);
                    let ctx = ui.ctx().clone();
                    std::thread::spawn(move || {
                        use crate::remote::Connect;
                        let r = c.connect().and_then(|fs| {
                            let parts: Vec<String> = c.path.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
                            fs.list(&parts).map(|v| trf("Connected: {} items there", &[&v.len()]))
                        });
                        let _ = tx.send(r.map_err(|e| crate::vfs::describe(&e)));
                        ctx.request_repaint();
                    });
                }
                Err(e) => f.error = Some(e),
            }
        }
        if remove {
            f.confirm_delete = true;
        }
        if really {
            let id = f.conn.id.clone();
            crate::vfs::disconnect(&id);
            match crate::vfs::change_connections(|all| all.retain(|x| x.id != id)) {
                Ok(()) => close = true,
                Err(e) => f.error = Some(crate::fsx::describe(&e)),
            }
        }
        if ok {
            f.spread();
            match f.built() {
                Ok(c) => {
                    let new = c.clone();
                    let put = |all: &mut Vec<crate::conns::Conn>| match all.iter_mut().find(|x| x.id == new.id) {
                        Some(x) => *x = new,
                        None => all.push(new),
                    };
                    match crate::vfs::change_connections(put) {
                        Ok(()) => {
                            if !f.editing {
                                self.navigate(crate::pane::Loc::Dir(c.start()));
                            }
                            close = true;
                        }
                        Err(e) => f.error = Some(crate::fsx::describe(&e)),
                    }
                }
                Err(e) => f.error = Some(e),
            }
        }
        if cancel {
            close = true;
        }
        close
    }
}

/// Spaces alone in a field cannot be seen: a muted note at its right end says what is there.
fn blank_note(ui: &egui::Ui, pal: &crate::theme::Palette, field: &egui::Response, text: &str) {
    if text.is_empty() || !text.chars().all(char::is_whitespace) {
        return;
    }
    let n = text.chars().count();
    let note = if n == 1 { tr("a space").to_string() } else { trf("{} spaces", &[&n]) };
    ui.painter().text(field.rect.right_center() - Vec2::new(10.0, 0.0), egui::Align2::RIGHT_CENTER, note, egui::FontId::proportional(12.0), pal.subtle);
}
