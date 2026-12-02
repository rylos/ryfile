//! The modal dialogs: new folder or file, delete, empty trash, compress, select by
//! pattern, batch rename, open with, drop menu, copy to.

use crate::app::{App, Dialog, plural};
use crate::egui::{self, RichText, Vec2};
use crate::i18n::{tr, trc, trf};
use crate::jobs::{Op, Spec};
use crate::rename::Case;
use std::path::PathBuf;

/// The form of "Connect to server" and "Edit connection".
pub struct ConnForm {
    pub conn: crate::conns::Conn,
    pub editing: bool,
    pub address: String,
    pub port: String,
    pub key_path: String,
    pub passphrase: String,
    pub forget_key: bool,
    pub confirm_delete: bool,
    pub error: Option<String>,
    pub test: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    pub tested: Option<Result<String, String>>,
}

impl ConnForm {
    pub fn new(c: Option<crate::conns::Conn>) -> Self {
        let editing = c.is_some();
        let conn = c.unwrap_or_else(|| crate::conns::Conn { auth: "auto".into(), ..Default::default() });
        ConnForm {
            address: if editing { conn.uri() } else { String::new() },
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
            c.name = if c.kind == crate::conns::Kind::Smb && !c.path.is_empty() { trf("{} on {}", &[&c.path.rsplit('/').next().unwrap_or(&c.path), &c.host]) } else { c.host.clone() };
        }
        if c.kind == crate::conns::Kind::Sftp && c.auth == "own" && !self.key_path.trim().is_empty() {
            let text = std::fs::read_to_string(crate::fsx::expand_tilde(self.key_path.trim())).map_err(|e| trf("The key file: {}", &[&crate::fsx::describe(&e)]))?;
            let pass = (!self.passphrase.is_empty()).then_some(self.passphrase.as_str());
            let (private, info) = crate::remote::sftp::import_key(&text, pass)?;
            c.ssh_key = private;
            c.key_info = info;
        }
        if c.kind == crate::conns::Kind::Sftp && c.auth == "own" && c.ssh_key.is_empty() {
            return Err(tr("Choose the private key file").into());
        }
        if self.forget_key {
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

fn name_field(ui: &mut egui::Ui, text: &mut String, fresh: &mut bool, select_stem: bool) -> egui::Response {
    let id = ui.scope_id().with("dlg-name");
    let r = ui.add_sized([360.0, 26.0], egui::TextEdit::singleline(text).id(id));
    if *fresh {
        *fresh = false;
        r.request_focus();
        let end = if select_stem { crate::fsx::split_ext(text).0.chars().count() } else { text.chars().count() };
        if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), id) {
            st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end))));
            st.store(ui.ctx(), id);
        }
    }
    r
}

fn enter(ui: &egui::Ui) -> bool {
    ui.input(|i| i.key_pressed(egui::Key::Enter))
}

impl App {
    pub fn draw_dialogs(&mut self, ctx: &egui::Context) {
        if matches!(self.dialog, Dialog::None) {
            return;
        }
        let pal = self.pal;
        let mut dialog = std::mem::replace(&mut self.dialog, Dialog::None);
        let mut done = Done::Keep;
        let modal = egui::Modal::new(egui::Id::unique("dialog")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.spacing_mut().item_spacing.y = 8.0;
            match &mut dialog {
                Dialog::None => {}
                Dialog::NewFolder { dir, name, file, fresh } => {
                    ui.heading(if *file { tr("New file") } else { tr("New folder") });
                    let r = name_field(ui, name, fresh, *file);
                    let ok = r.lost_focus() && enter(ui);
                    ui.horizontal(|ui| {
                        if ui.button(tr("Create")).clicked() || ok {
                            let (d, n, f) = (dir.clone(), name.clone(), *file);
                            self.create(d, n, f);
                            done = Done::Close;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::ConfirmDelete { paths } => {
                    ui.heading(tr("Delete permanently?"));
                    let what = if paths.len() == 1 {
                        trf("“{}”", &[&paths[0].file_name().unwrap_or_default().to_string_lossy()])
                    } else {
                        plural(paths.len(), "item", "items")
                    };
                    ui.label(trf("{} will be deleted for good: they do not go to the trash.", &[&what]));
                    ui.horizontal(|ui| {
                        let del = ui.add(egui::Button::new(RichText::new(tr("Delete")).color(pal.crit)).stroke(egui::Stroke::new(1.0, pal.crit)));
                        if del.clicked() || enter(ui) {
                            let p = paths.clone();
                            self.delete_confirmed(p);
                            done = Done::Close;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::ConfirmEmptyTrash => {
                    ui.heading(tr("Empty the trash?"));
                    ui.label(tr("Everything in the trash is deleted for good, on every drive."));
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new(RichText::new(tr("Empty")).color(pal.crit)).stroke(egui::Stroke::new(1.0, pal.crit))).clicked() {
                            self.toast(tr("Emptying the trash…"), false);
                            self.in_background(|| match crate::trash::empty() {
                                Ok(()) => vec![crate::app::BgDone::Toast(tr("The trash is empty").into(), false), crate::app::BgDone::Reload],
                                Err(e) => vec![crate::app::BgDone::Toast(e, true), crate::app::BgDone::Reload],
                            });
                            done = Done::Close;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::Compress { paths, dir, name, fresh, format, level } => {
                    use crate::archive::{self, Format, Level};
                    ui.heading(tr("Create an archive"));
                    ui.label(trf("{} into an archive, in the same folder.", &[&plural(paths.len(), "item", "items")]));
                    ui.label(RichText::new(tr("Format")).color(pal.subtle).size(12.5));
                    let before = *format;
                    ui.radio_value(format, Format::Zip, tr("zip (opens anywhere)"));
                    ui.radio_value(format, Format::TarZst, tr("tar.zst (faster and smaller, keeps permissions and links)"));
                    if *format != before {
                        // the extension follows the format, the name stays
                        *name = format!("{}{}", archive::stem(name.trim()), format.ext());
                        if !format.levels().contains(level) {
                            *level = Level::Normal;
                        }
                        *fresh = true;
                    }
                    ui.label(RichText::new(tr("Archive name")).color(pal.subtle).size(12.5));
                    let r = name_field(ui, name, fresh, true);
                    let ok = r.lost_focus() && enter(ui);
                    ui.label(RichText::new(tr("Compression")).color(pal.subtle).size(12.5));
                    let label = |l: Level| match l {
                        Level::Normal => tr("Normal"),
                        Level::Fast => tr("Fast"),
                        Level::None => tr("None (store only, the fastest)"),
                        Level::Best => tr("Best (slow)"),
                    };
                    let options: Vec<(Level, &str)> = format.levels().iter().map(|&l| (l, label(l))).collect();
                    crate::widgets::seg(ui, &pal, level, &options);
                    ui.label(
                        RichText::new(match format {
                            Format::Zip => tr("Photos, videos, music and archives are stored as they are: compressing them again saves no space."),
                            Format::TarZst => tr("Photos, videos, music and archives do not get smaller, but zstd goes through them without slowing down."),
                        })
                        .color(pal.subtle)
                        .size(12.5),
                    );
                    let n = name.trim().to_string();
                    let valid = !n.is_empty() && !n.contains('/') && n != "." && n != "..";
                    if !valid && !n.is_empty() {
                        ui.label(RichText::new(tr("Invalid name")).color(pal.crit));
                    }
                    ui.horizontal(|ui| {
                        if ui.add_enabled(valid, egui::Button::new(tr("Compress"))).clicked() || (ok && valid) {
                            let op = Op::Compress { name: archive::file_name(&n, *format), format: *format, level: *level };
                            let spec = Spec { op, sources: paths.clone(), dest: dir.clone(), verify: false, policy: self.cfg.conflict };
                            self.start_job(spec);
                            done = Done::Close;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::SelectPattern { add, pattern, fresh } => {
                    ui.heading(if *add { tr("Select by pattern") } else { tr("Deselect by pattern") });
                    ui.label(RichText::new(tr("Wildcards * and ?, several patterns separated by ;")).color(pal.subtle));
                    let r = name_field(ui, pattern, fresh, false);
                    let ok = r.lost_focus() && enter(ui);
                    ui.horizontal(|ui| {
                        if ui.button(if *add { tr("Select") } else { tr("Deselect") }).clicked() || ok {
                            let (p, a) = (pattern.clone(), *add);
                            self.pane_mut().select_pattern(&p, a);
                            done = Done::Close;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::Connect(f) => {
                    ui.heading(if f.editing { tr("Edit connection") } else { tr("Connect to server") });
                    if !f.editing {
                        ui.label(RichText::new(tr("An address fills in the fields: smb://server/share, \\\\server\\share, sftp://user@host:port/path")).color(pal.subtle));
                        let r = ui.add_sized([480.0, 26.0], egui::TextEdit::singleline(&mut f.address).hint_text(tr("smb://server/share  or  sftp://user@host/path")));
                        if r.changed()
                            && let Some(c) = crate::conns::parse_address(&f.address)
                        {
                            let id = f.conn.id.clone();
                            f.conn = crate::conns::Conn { id, ..c };
                            f.port = if f.conn.port == 0 { String::new() } else { f.conn.port.to_string() };
                        }
                    }
                    egui::Grid::new("conn-grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                        ui.label(tr("Type"));
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut f.conn.kind, crate::conns::Kind::Smb, tr("SMB (Windows, Samba, NAS)"));
                            ui.selectable_value(&mut f.conn.kind, crate::conns::Kind::Sftp, "SFTP (SSH)");
                        });
                        ui.end_row();
                        ui.label(tr("Name"));
                        ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut f.conn.name).hint_text(tr("as shown in the sidebar")));
                        ui.end_row();
                        ui.label(tr("Server"));
                        ui.horizontal(|ui| {
                            ui.add_sized([240.0, 24.0], egui::TextEdit::singleline(&mut f.conn.host).hint_text(tr("name or address")));
                            ui.label(tr("Port"));
                            let hint = if f.conn.kind == crate::conns::Kind::Smb { "445" } else { "22" };
                            ui.add_sized([56.0, 24.0], egui::TextEdit::singleline(&mut f.port).hint_text(hint));
                        });
                        ui.end_row();
                        ui.label(if f.conn.kind == crate::conns::Kind::Smb { tr("Share/folder") } else { tr("Folder") });
                        let hint = if f.conn.kind == crate::conns::Kind::Smb { tr("empty: the list of shares") } else { tr("empty: the home folder") };
                        ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut f.conn.path).hint_text(hint));
                        ui.end_row();
                        if f.conn.kind == crate::conns::Kind::Smb {
                            ui.label(tr("Domain"));
                            ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut f.conn.domain).hint_text(tr("optional")));
                            ui.end_row();
                        }
                        ui.label(tr("User"));
                        let hint = if f.conn.kind == crate::conns::Kind::Sftp { tr("empty: from ~/.ssh/config, or yours") } else { tr("empty: guest") };
                        ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut f.conn.user).hint_text(hint));
                        ui.end_row();
                        if f.conn.kind == crate::conns::Kind::Sftp {
                            ui.label(tr("Log in with"));
                            ui.horizontal(|ui| {
                                ui.selectable_value(&mut f.conn.auth, "auto".to_string(), tr("Agent and ~/.ssh keys"));
                                ui.selectable_value(&mut f.conn.auth, "password".to_string(), tr("Password"));
                                ui.selectable_value(&mut f.conn.auth, "own".to_string(), tr("A key file"));
                            });
                            ui.end_row();
                            if f.conn.auth == "own" {
                                ui.label(tr("Key file"));
                                ui.vertical(|ui| {
                                    ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut f.key_path).hint_text(if f.conn.key_info.is_empty() { "~/.ssh/id_ed25519" } else { tr("keep the imported key") }));
                                    if !f.conn.key_info.is_empty() {
                                        ui.label(RichText::new(&f.conn.key_info).small().color(pal.subtle));
                                    }
                                });
                                ui.end_row();
                                ui.label(tr("Passphrase"));
                                ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut f.passphrase).password(true).hint_text(tr("if the key has one")));
                                ui.end_row();
                            }
                        }
                        if f.conn.kind == crate::conns::Kind::Smb || f.conn.auth != "own" {
                            ui.label(tr("Password"));
                            let hint = if f.conn.kind == crate::conns::Kind::Sftp && f.conn.auth == "auto" { tr("used when no key is accepted (and as passphrase)") } else { tr("kept encrypted") };
                            ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut f.conn.password).password(true).hint_text(hint));
                            ui.end_row();
                        }
                        if f.conn.kind == crate::conns::Kind::Sftp && !f.conn.host_key.is_empty() {
                            ui.label(tr("Server key"));
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&f.conn.host_key).small().color(pal.subtle));
                                ui.checkbox(&mut f.forget_key, tr("Forget it (the server's key changed on purpose)"));
                            });
                            ui.end_row();
                        }
                    });
                    if let Some(rx) = &f.test
                        && let Ok(r) = rx.try_recv()
                    {
                        f.tested = Some(r);
                        f.test = None;
                    }
                    if f.test.is_some() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr("Connecting…"));
                        });
                    } else if let Some(t) = &f.tested {
                        match t {
                            Ok(m) => ui.label(RichText::new(m).color(pal.ok)),
                            Err(m) => ui.label(RichText::new(m).color(pal.crit)),
                        };
                    }
                    if let Some(e) = &f.error {
                        ui.label(RichText::new(e).color(pal.crit));
                    }
                    if !f.editing {
                        let imp = importable();
                        if !imp.is_empty() && ui.link(trf("Import {} from the bookmarks of the other file managers", &[&plural(imp.len(), "server", "servers")])).clicked() {
                            let mut all = crate::vfs::connections();
                            for (mut c, _) in imp {
                                c.id = crate::conns::new_id();
                                all.push(c);
                            }
                            match crate::vfs::set_connections(all) {
                                Ok(()) => done = Done::Close,
                                Err(e) => f.error = Some(crate::fsx::describe(&e)),
                            }
                        }
                    }
                    ui.horizontal(|ui| {
                        let ok = enter(ui) && f.test.is_none();
                        if ui.button(if f.editing { tr("Save") } else { tr("Connect") }).clicked() || ok {
                            match f.built() {
                                Ok(c) => {
                                    let mut all = crate::vfs::connections();
                                    match all.iter_mut().find(|x| x.id == c.id) {
                                        Some(x) => *x = c.clone(),
                                        None => all.push(c.clone()),
                                    }
                                    match crate::vfs::set_connections(all) {
                                        Ok(()) => {
                                            if !f.editing {
                                                self.navigate(crate::pane::Loc::Dir(c.start()));
                                            }
                                            done = Done::Close;
                                        }
                                        Err(e) => f.error = Some(crate::fsx::describe(&e)),
                                    }
                                }
                                Err(e) => f.error = Some(e),
                            }
                        }
                        if ui.add_enabled(f.test.is_none(), egui::Button::new(tr("Test"))).clicked() {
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
                        if ui.button(tr("Cancel")).clicked() {
                            done = Done::Close;
                        }
                        if f.editing {
                            ui.add_space(30.0);
                            if f.confirm_delete {
                                if ui.add(egui::Button::new(RichText::new(tr("Really remove")).color(pal.crit)).stroke(egui::Stroke::new(1.0, pal.crit))).clicked() {
                                    let id = f.conn.id.clone();
                                    crate::vfs::disconnect(&id);
                                    let all: Vec<_> = crate::vfs::connections().into_iter().filter(|x| x.id != id).collect();
                                    match crate::vfs::set_connections(all) {
                                        Ok(()) => done = Done::Close,
                                        Err(e) => f.error = Some(crate::fsx::describe(&e)),
                                    }
                                }
                            } else if ui.button(tr("Remove")).clicked() {
                                f.confirm_delete = true;
                            }
                        }
                    });
                }
                Dialog::CopyTo { op, paths, dest, verify, fresh } => {
                    ui.heading(if *op == Op::Copy { tr("Copy to") } else { tr("Move to") });
                    ui.label(plural(paths.len(), "item", "items"));
                    let r = name_field(ui, dest, fresh, false);
                    ui.checkbox(verify, tr("Verify the copy (reads it back, xxh3)"));
                    let ok = r.lost_focus() && enter(ui);
                    ui.horizontal(|ui| {
                        if ui.button(if *op == Op::Copy { tr("Copy") } else { tr("Move") }).clicked() || ok {
                            let d = crate::fsx::expand_tilde(dest);
                            let spec = Spec { op: op.clone(), sources: paths.clone(), dest: d, verify: *verify, policy: self.cfg.conflict };
                            self.start_job(spec);
                            done = Done::Close;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::DropMenu { target, paths } => {
                    ui.heading(trf("{} to “{}”", &[&plural(paths.len(), "item", "items"), &target.file_name().unwrap_or_default().to_string_lossy()]));
                    ui.horizontal(|ui| {
                        let mut pick = None;
                        if ui.button(tr("Move here")).clicked() {
                            pick = Some((Op::Move, false));
                        }
                        if ui.button(tr("Copy here")).clicked() {
                            pick = Some((Op::Copy, false));
                        }
                        if ui.button(tr("Copy here with verification")).clicked() {
                            pick = Some((Op::Copy, true));
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            done = Done::Close;
                        }
                        if let Some((op, verify)) = pick {
                            let spec = Spec { op, sources: paths.clone(), dest: target.clone(), verify, policy: self.cfg.conflict };
                            self.start_job(spec);
                            done = Done::Close;
                        }
                    });
                }
                Dialog::OpenWith { files, apps, all, filter, apps_all } => {
                    ui.heading(tr("Open with"));
                    let mime = files.first().map(|f| crate::open::mime_of(f, false)).unwrap_or_default();
                    ui.label(RichText::new(&mime).color(pal.subtle));
                    ui.add(egui::TextEdit::singleline(filter).hint_text(tr("Filter the applications")));
                    if *all && apps_all.is_empty() {
                        *apps_all = crate::open::all_apps();
                    }
                    let list: &Vec<crate::open::App> = if *all { apps_all } else { apps };
                    let f = filter.to_lowercase();
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        for a in list.iter().filter(|a| f.is_empty() || a.name.to_lowercase().contains(&f)) {
                            if ui.add(egui::Button::new(&a.name).frame(false).min_size(Vec2::new(360.0, 24.0))).on_hover_text(&a.exec).clicked() {
                                if files.iter().any(|f| crate::vfs::is_remote(f)) {
                                    self.open_remote(files.clone(), Some(a.clone()));
                                } else if let Err(e) = crate::open::launch(a, files) {
                                    self.toast(e, true);
                                }
                                done = Done::Close;
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        if !*all && ui.button(tr("All applications…")).clicked() {
                            *all = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            done = Done::Close;
                        }
                    });
                }
                Dialog::BatchRename(br) => {
                    ui.heading(trf("Rename {}", &[&plural(br.items.len(), "item", "items")]));
                    egui::Grid::new("br").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                        ui.label(tr("Name"));
                        ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut br.mask));
                        ui.end_row();
                        ui.label("");
                        ui.label(
                            RichText::new(tr("[N] name  [N2-5] part  [E] extension  [C] counter  [D] date  [T] time  [P] folder")).size(11.5).color(pal.subtle),
                        );
                        ui.end_row();
                        ui.label(tr("Find"));
                        ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut br.find));
                        ui.end_row();
                        ui.label(tr("Replace with"));
                        ui.add_sized([320.0, 24.0], egui::TextEdit::singleline(&mut br.replace));
                        ui.end_row();
                        ui.label(tr("Case"));
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut br.case, Case::Keep, tr("Keep"));
                            ui.radio_value(&mut br.case, Case::Lower, tr("lower"));
                            ui.radio_value(&mut br.case, Case::Upper, tr("UPPER"));
                            // "Title" is also a song's title (the info panel): another translation here
                            ui.radio_value(&mut br.case, Case::Title, trc("case", "Title"));
                        });
                        ui.end_row();
                        ui.label(tr("Counter"));
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut br.start).prefix(tr("from ")));
                            ui.add(egui::DragValue::new(&mut br.step).prefix(tr("step ")).range(1..=1000));
                            ui.add(egui::DragValue::new(&mut br.digits).prefix(tr("digits ")).range(1..=8));
                        });
                        ui.end_row();
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        egui::Grid::new("br-prev").num_columns(3).striped(true).show(ui, |ui| {
                            for i in 0..br.items.len() {
                                let new = br.new_name(i);
                                let same = new == br.items[i].name;
                                ui.label(RichText::new(&br.items[i].name).color(pal.subtle));
                                ui.label("→");
                                ui.label(RichText::new(new).color(if same { pal.subtle } else { pal.t_green }));
                                ui.end_row();
                            }
                        });
                    });
                    let problem = br.problem();
                    if let Some(p) = &problem {
                        ui.label(RichText::new(p).color(pal.crit));
                    }
                    ui.horizontal(|ui| {
                        if ui.add_enabled(problem.is_none(), egui::Button::new(tr("Rename"))).clicked() {
                            match br.apply() {
                                Ok(pairs) => {
                                    let n = pairs.len();
                                    let sel: Vec<PathBuf> = pairs.iter().map(|(_, t)| t.clone()).collect();
                                    self.undo.push(crate::app::Undo::Renamed(pairs));
                                    self.pane_mut().select_after = Some(sel);
                                    self.toast(trf("Renamed {}", &[&plural(n, "item", "items")]), false);
                                }
                                Err(e) => self.toast(e, true),
                            }
                            self.reload_remote();
                            done = Done::Close;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            done = Done::Close;
                        }
                    });
                }
            }
        });
        // a click on the shade closes only the dialogs without anything typed in them
        let typed = matches!(
            dialog,
            Dialog::NewFolder { .. } | Dialog::Compress { .. } | Dialog::CopyTo { .. } | Dialog::BatchRename(_) | Dialog::SelectPattern { .. } | Dialog::Connect(_)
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
}
