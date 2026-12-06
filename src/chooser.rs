//! Other applications' Open and Save dialogs: org.freedesktop.impl.portal.FileChooser, the
//! backend that xdg-desktop-portal asks when Firefox, Chromium, a Flatpak or any portal user
//! wants a file. `ryfile --chooser` is started by D-Bus on the first dialog (the service file
//! names it), holds the bus name, and opens a ryfile window in chooser mode for each call:
//! the usual panes and sidebar, a bar along the bottom with the name to save under, the
//! application's filters, Cancel and the button that answers (`chooser_ui.rs`). The call is
//! answered when the window is: the chosen files as file:// URIs, response 0; cancelled, 1;
//! a window that could not open, 2. Dialogs that come while one is open wait for it to close.
//! The process ends a minute after its last dialog, and D-Bus starts it again for the next.
//!
//! It is opt-in, as every portal backend that is not the desktop's own: the user names it in
//! `~/.config/xdg-desktop-portal/<desktop>-portals.conf` (see the README).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::egui;

/// The bus name the portal file announces.
pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.ryfile";
/// Where xdg-desktop-portal looks for its backends' interfaces.
const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
/// The dialogs' own app id, so that a compositor can float them as dialogs.
pub const APP_ID: &str = "ryfile-chooser";
/// How long the process stays after its last dialog.
const LINGER: Duration = Duration::from_secs(60);

/// Which of the three calls opened the dialog.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Open,
    Save,
    SaveFiles,
}

/// A filter the application offers: its name ("Images") and its rules, each a glob for the
/// name (kind 0, "*.png") or a MIME type (kind 1, "image/png", "image/*"), as they came, so
/// that the answer can name the one in use exactly.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Filter {
    pub name: String,
    pub rules: Vec<(u32, String)>,
}

impl Filter {
    /// Whether a file of this name passes the filter. The MIME type is the one its name tells:
    /// looking inside every file of a large folder would make the list crawl.
    pub fn matches(&self, name: &str) -> bool {
        let mut mime: Option<Option<String>> = None;
        self.rules.iter().any(|(kind, pattern)| match kind {
            0 => glob(pattern, name),
            1 => mime.get_or_insert_with(|| crate::open::mime_by_name(name)).as_deref().is_some_and(|m| crate::open::mime_is_a(m, pattern)),
            _ => false,
        })
    }
}

/// A glob for a file name, as GTK's filters write them: `*`, `?` and classes such as
/// `[pP]`, without regard to case.
pub fn glob(pattern: &str, name: &str) -> bool {
    fn class(p: &[char]) -> Option<(Vec<char>, bool, usize)> {
        // p[0] is '[': the characters up to the closing bracket, a leading ! or ^ negating
        let mut i = 1;
        let neg = matches!(p.get(1), Some('!') | Some('^'));
        if neg {
            i += 1;
        }
        let start = i;
        while i < p.len() && (p[i] != ']' || i == start) {
            i += 1;
        }
        (i < p.len()).then(|| (p[start..i].to_vec(), neg, i + 1))
    }
    fn in_class(set: &[char], c: char) -> bool {
        let mut i = 0;
        while i < set.len() {
            if i + 2 < set.len() && set[i + 1] == '-' {
                if (set[i]..=set[i + 2]).contains(&c) {
                    return true;
                }
                i += 3;
            } else {
                if set[i] == c {
                    return true;
                }
                i += 1;
            }
        }
        false
    }
    fn go(p: &[char], n: &[char]) -> bool {
        match p.first() {
            None => n.is_empty(),
            Some('*') => (0..=n.len()).any(|k| go(&p[1..], &n[k..])),
            Some('?') => !n.is_empty() && go(&p[1..], &n[1..]),
            Some('[') => match class(p) {
                Some((set, neg, len)) => !n.is_empty() && in_class(&set, n[0]) != neg && go(&p[len..], &n[1..]),
                None => n.first() == Some(&'[') && go(&p[1..], &n[1..]),
            },
            Some(c) => n.first() == Some(c) && go(&p[1..], &n[1..]),
        }
    }
    let p: Vec<char> = pattern.chars().flat_map(char::to_lowercase).collect();
    let n: Vec<char> = name.chars().flat_map(char::to_lowercase).collect();
    go(&p, &n)
}

/// What an application asks for, read from the options of its call.
#[derive(Clone, Debug)]
pub struct Request {
    pub mode: Mode,
    /// the calling application's id (empty for one that is not sandboxed)
    pub app_id: String,
    pub title: String,
    /// without GTK's mnemonic underscores; empty for the mode's own word
    pub accept_label: String,
    pub multiple: bool,
    /// a folder to choose, not a file (OpenFile only)
    pub directory: bool,
    /// where the window opens
    pub folder: PathBuf,
    /// the name Save suggests
    pub name: String,
    /// SaveFiles' names, each a bare file name
    pub files: Vec<String>,
    pub filters: Vec<Filter>,
    /// the filter in use, into `filters`
    pub filter: Option<usize>,
    /// the application's extra questions (an encoding, "open read-only")
    pub choices: Vec<Choice>,
    /// what the window answers besides the files, shared by every copy of the request: the
    /// D-Bus side reads it into the results
    pub picks: Arc<Mutex<Picks>>,
}

/// One of the `choices` of a call, `(ssa(ss)s)`: an id, a label, its options (id, label;
/// none for a check box, whose values are "true" and "false") and the one chosen at first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub options: Vec<(String, String)>,
    pub initial: String,
}

impl Choice {
    /// The value it starts with: the application's, if it is one of the options; else the
    /// first option (GTK and KDE do the same), or "false" for a check box.
    pub fn start(&self) -> String {
        if self.options.is_empty() {
            return if self.initial == "true" { "true" } else { "false" }.into();
        }
        if self.options.iter().any(|(id, _)| *id == self.initial) { self.initial.clone() } else { self.options[0].0.clone() }
    }
}

/// What the user set in the dialog besides the files: each choice's value (as `choices`
/// lists them) and Open's "read-only".
#[derive(Clone, Debug, Default)]
pub struct Picks {
    pub values: Vec<String>,
    pub read_only: bool,
}

/// A D-Bus value with any variant wrapping taken off.
fn plain<'a>(v: &'a Value<'a>) -> &'a Value<'a> {
    match v {
        Value::Value(inner) => plain(inner),
        v => v,
    }
}

fn as_bool(v: &Value) -> Option<bool> {
    if let Value::Bool(b) = plain(v) { Some(*b) } else { None }
}

fn as_string(v: &Value) -> Option<String> {
    if let Value::Str(s) = plain(v) { Some(s.to_string()) } else { None }
}

/// An `ay`, such as a path: bytes in the filesystem's encoding, usually ending in a nul.
fn as_bytes(v: &Value) -> Option<Vec<u8>> {
    let Value::Array(a) = plain(v) else { return None };
    let mut out: Vec<u8> = a.inner().iter().map(|x| if let Value::U8(b) = x { Some(*b) } else { None }).collect::<Option<_>>()?;
    while out.last() == Some(&0) {
        out.pop();
    }
    Some(out)
}

fn as_path(v: &Value) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    as_bytes(v).map(|b| PathBuf::from(std::ffi::OsString::from_vec(b)))
}

/// A `(ssa(ss)s)`.
fn as_choice(v: &Value) -> Option<Choice> {
    let Value::Structure(s) = plain(v) else { return None };
    let [id, label, options, initial] = s.fields() else { return None };
    let options = as_list(options, |o| {
        let Value::Structure(o) = plain(o) else { return None };
        match o.fields() {
            [a, b] => Some((as_string(a)?, as_string(b)?)),
            _ => None,
        }
    })?;
    Some(Choice { id: as_string(id)?, label: without_mnemonics(&as_string(label)?), options, initial: as_string(initial)? })
}

/// A `(sa(us))`.
fn as_filter(v: &Value) -> Option<Filter> {
    let Value::Structure(s) = plain(v) else { return None };
    let [name, rules] = s.fields() else { return None };
    let Value::Array(rules) = plain(rules) else { return None };
    let rules = rules
        .inner()
        .iter()
        .map(|r| {
            let Value::Structure(r) = plain(r) else { return None };
            match r.fields() {
                [Value::U32(kind), Value::Str(pattern)] => Some((*kind, pattern.to_string())),
                _ => None,
            }
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Filter { name: as_string(name)?, rules })
}

fn as_list<T>(v: &Value, each: impl Fn(&Value) -> Option<T>) -> Option<Vec<T>> {
    let Value::Array(a) = plain(v) else { return None };
    a.inner().iter().map(each).collect()
}

/// GTK marks a mnemonic with `_` and writes a real underscore as `__`.
pub fn without_mnemonics(label: &str) -> String {
    let mut out = String::new();
    let mut it = label.chars().peekable();
    while let Some(c) = it.next() {
        if c == '_'
            && let Some(&next) = it.peek()
        {
            out.push(next);
            it.next();
            continue;
        }
        out.push(c);
    }
    out
}

fn is_bare_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && name != "." && name != ".."
}

impl Request {
    /// Reads a call's options. A known option of the wrong type, or SaveFiles' names that are
    /// not bare file names, is an error for the caller.
    pub fn read(mode: Mode, title: &str, options: &HashMap<String, OwnedValue>) -> Result<Request, String> {
        let mut r = Request {
            mode,
            app_id: String::new(),
            title: title.to_string(),
            accept_label: String::new(),
            multiple: false,
            directory: false,
            folder: crate::fsx::home(),
            name: String::new(),
            files: Vec::new(),
            filters: Vec::new(),
            filter: None,
            choices: Vec::new(),
            picks: Arc::default(),
        };
        fn get<T>(options: &HashMap<String, OwnedValue>, key: &str, sig: &str, read: impl Fn(&Value) -> Option<T>) -> Result<Option<T>, String> {
            match options.get(key) {
                None => Ok(None),
                Some(v) => read(v).map(Some).ok_or_else(|| format!("{key} must be of type {sig}")),
            }
        }
        if let Some(l) = get(options, "accept_label", "s", as_string)? {
            r.accept_label = without_mnemonics(&l);
        }
        if mode == Mode::Open {
            r.multiple = get(options, "multiple", "b", as_bool)?.unwrap_or(false);
            r.directory = get(options, "directory", "b", as_bool)?.unwrap_or(false);
        }
        if let Some(dir) = get(options, "current_folder", "ay", as_path)?
            && dir.is_absolute()
            && dir.is_dir()
        {
            r.folder = dir;
        }
        // choosing a folder lists only folders: the application's filters do not apply
        if mode != Mode::SaveFiles && !r.directory {
            r.filters = get(options, "filters", "a(sa(us))", |v| as_list(v, as_filter))?.unwrap_or_default();
            if let Some(cur) = get(options, "current_filter", "(sa(us))", as_filter)? {
                r.filter = r.filters.iter().position(|f| *f == cur);
                // without a list to pick from it is the one filter there is
                if r.filters.is_empty() {
                    r.filters.push(cur);
                    r.filter = Some(0);
                }
            }
            if r.filter.is_none() && !r.filters.is_empty() {
                r.filter = Some(0);
            }
        }
        if mode == Mode::Save {
            // the application only suggests a name: the last part of what it sends, never a
            // path out of the folder the user picks
            if let Some(n) = get(options, "current_name", "s", as_string)? {
                let n = n.rsplit('/').next().unwrap_or_default().to_string();
                if is_bare_name(&n) {
                    r.name = n;
                }
            }
            if let Some(f) = get(options, "current_file", "ay", as_path)?
                && f.is_absolute()
                && let (Some(dir), Some(name)) = (f.parent(), f.file_name().map(|n| n.to_string_lossy().into_owned()))
                && dir.is_dir()
                && is_bare_name(&name)
            {
                r.folder = dir.to_path_buf();
                r.name = name;
            }
        }
        r.choices = get(options, "choices", "a(ssa(ss)s)", |v| as_list(v, as_choice))?.unwrap_or_default();
        r.picks.lock().unwrap().values = r.choices.iter().map(Choice::start).collect();
        if mode == Mode::SaveFiles {
            for b in get(options, "files", "aay", |v| as_list(v, as_bytes))?.unwrap_or_default() {
                let name = String::from_utf8_lossy(&b).into_owned();
                if !is_bare_name(&name) {
                    return Err(format!("files must be bare file names: {name}"));
                }
                r.files.push(name);
            }
            if r.files.is_empty() {
                return Err("files names no files to save".into());
            }
        }
        Ok(r)
    }

    /// Whether an item of the folder shown is listed: every folder (to go through it), and in
    /// directory mode only folders; files that the filter in use lets through.
    pub fn shows(&self, name: &str, is_dir: bool) -> bool {
        if is_dir {
            return true;
        }
        if self.directory {
            return false;
        }
        match self.filter.and_then(|i| self.filters.get(i)) {
            Some(f) => f.matches(name),
            None => true,
        }
    }

    /// The paths the answer names, given the folder shown (None: not one on this computer),
    /// what is picked there (already local paths) and the name typed. Err with what is
    /// missing, for a toast; Ok(empty) when there is simply nothing to answer with yet.
    pub fn answer(&self, folder: Option<&Path>, picked: &[PathBuf], typed: &str) -> Result<Vec<PathBuf>, String> {
        if self.mode == Mode::Open {
            let mut paths: Vec<PathBuf> = picked.iter().filter(|p| if self.directory { p.is_dir() } else { p.is_file() }).cloned().collect();
            // in directory mode a folder selected is the choice; with none, the folder shown
            if self.directory && paths.is_empty() {
                match folder {
                    Some(f) if f.is_dir() => paths.push(f.to_path_buf()),
                    _ => return Err(crate::i18n::tr("Choose a folder on this computer").into()),
                }
            }
            if !self.multiple {
                paths.truncate(1);
            }
            return Ok(paths);
        }
        let Some(folder) = folder.filter(|f| f.is_dir()) else {
            return Err(crate::i18n::tr("Save in a folder on this computer").into());
        };
        if self.mode == Mode::SaveFiles {
            return Ok(self.files.iter().map(|n| folder.join(n)).collect());
        }
        Ok(save_target(folder, typed).filter(|p| !p.is_dir() && p.parent().is_some_and(Path::is_dir)).into_iter().collect())
    }

    /// The results of an accepted dialog.
    pub fn results(&self, paths: &[PathBuf]) -> HashMap<String, OwnedValue> {
        let mut out = HashMap::new();
        let uris: Vec<String> = paths.iter().map(|p| crate::fsx::file_uri(p)).collect();
        let mut put = |k: &str, v: Value| {
            if let Ok(v) = OwnedValue::try_from(v) {
                out.insert(k.to_string(), v);
            }
        };
        put("uris", Value::from(uris));
        let picks = self.picks.lock().unwrap().clone();
        if self.mode == Mode::Open {
            put("writable", Value::from(!picks.read_only));
        }
        if !self.choices.is_empty() {
            let chosen: Vec<(String, String)> =
                self.choices.iter().zip(picks.values.iter().chain(std::iter::repeat(&String::new()))).map(|(c, v)| (c.id.clone(), v.clone())).collect();
            put("choices", Value::from(chosen));
        }
        if self.mode != Mode::SaveFiles
            && let Some(f) = self.filter.and_then(|i| self.filters.get(i))
        {
            put("current_filter", Value::from((f.name.clone(), f.rules.clone())));
        }
        out
    }
}

/// Where a name typed to save under points: a bare name, spaces and all, into `folder`; a
/// path (with a slash, or from `~`) read the way the path bar reads one. None for nothing
/// typed, or a name ending in a slash (somewhere to go, not a file).
pub fn save_target(folder: &Path, typed: &str) -> Option<PathBuf> {
    if typed.trim().is_empty() || typed.trim_end().ends_with('/') {
        return None;
    }
    if typed.contains('/') || typed.starts_with('~') {
        let p = crate::fsx::expand_tilde(typed.trim());
        let p = if p.is_absolute() { p } else { folder.join(p) };
        // "a/../b" as the path bar takes it: the parts walked one by one
        let mut out = PathBuf::new();
        for c in p.components() {
            match c {
                std::path::Component::ParentDir => {
                    out.pop();
                }
                std::path::Component::CurDir => {}
                c => out.push(c),
            }
        }
        return Some(out);
    }
    Some(folder.join(typed))
}

/// A path of the panes as other applications can open it: itself on this computer; on a
/// server, its place in a share this computer has mounted (cifs, gvfs, autofs); None inside
/// an archive, in the trash, or on a server reached only by ryfile itself (the FUSE bridge
/// would go away with this process).
pub fn local(path: &Path) -> Option<PathBuf> {
    if crate::arcfs::inside(path) || crate::arcfs::in_archive(path) {
        return None;
    }
    let Some((id, parts)) = crate::vfs::split(path) else { return Some(path.to_path_buf()) };
    let c = crate::vfs::connection(&id)?;
    if c.kind != crate::conns::Kind::Smb || parts.is_empty() {
        return None;
    }
    let mut out = crate::open::smb_local(&c.host, &parts[0])?;
    for p in &parts[1..] {
        out.push(p);
    }
    out.exists().then_some(out)
}

/// What a dialog's window and the D-Bus side share.
#[derive(Default)]
pub struct Shared {
    /// the caller closed the request (Request.Close)
    pub cancelled: AtomicBool,
    /// the window's context, to wake it when the request is closed
    pub ctx: Mutex<Option<egui::Context>>,
    /// the paths chosen and the filter in use then; None until (and unless) the dialog is
    /// accepted
    pub answer: Mutex<Option<(Vec<PathBuf>, Option<usize>)>>,
}

impl Shared {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(c) = &*self.ctx.lock().unwrap() {
            c.request_repaint();
        }
    }
}

/// One dialog, as the window sees it: what was asked, and where the answer goes.
pub struct Session {
    pub req: Request,
    pub shared: Arc<Shared>,
}

/// A call waiting for its window.
struct Job {
    session: Session,
    reply: tokio::sync::oneshot::Sender<(u32, HashMap<String, OwnedValue>)>,
}

/// The org.freedesktop.impl.portal.Request object at a call's handle, through which the
/// caller can close the dialog.
struct RequestObject {
    shared: Arc<Shared>,
    caller: Option<String>,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl RequestObject {
    fn close(&self, #[zbus(header)] hdr: zbus::message::Header<'_>) -> zbus::fdo::Result<()> {
        if self.caller.is_some() && hdr.sender().map(|s| s.to_string()) != self.caller {
            return Err(zbus::fdo::Error::AccessDenied("Only the caller can close its request".into()));
        }
        self.shared.cancel();
        Ok(())
    }
}

struct FileChooser {
    jobs: Mutex<mpsc::Sender<Job>>,
}

impl FileChooser {
    // the call's own values, its header and the object server
    #[allow(clippy::too_many_arguments)]
    async fn ask(
        &self,
        mode: Mode,
        handle: OwnedObjectPath,
        app_id: String,
        title: String,
        options: HashMap<String, OwnedValue>,
        hdr: zbus::message::Header<'_>,
        server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        let mut req = Request::read(mode, &title, &options).map_err(zbus::fdo::Error::InvalidArgs)?;
        req.app_id = app_id;
        // anywhere else the request could take another object's path
        if !handle.as_str().starts_with("/org/freedesktop/portal/desktop/request/") {
            return Err(zbus::fdo::Error::InvalidArgs("handle must be a request's path".into()));
        }
        let shared = Arc::new(Shared::default());
        let caller = hdr.sender().map(|s| s.to_string());
        let exported = server.at(handle.as_ref(), RequestObject { shared: shared.clone(), caller }).await.unwrap_or(false);
        let (tx, rx) = tokio::sync::oneshot::channel();
        let sent = self.jobs.lock().unwrap().send(Job { session: Session { req, shared }, reply: tx }).is_ok();
        let answer = if sent { rx.await.unwrap_or((2, HashMap::new())) } else { (2, HashMap::new()) };
        if exported {
            let _ = server.remove::<RequestObject, _>(handle.as_ref()).await;
        }
        Ok(answer)
    }
}

// the interface's own arguments, the message header and the object server: more than
// clippy's seven, as the spec has them
#[allow(clippy::too_many_arguments)]
#[zbus::interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooser {
    #[zbus(out_args("response", "results"))]
    async fn open_file(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        _parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        self.ask(Mode::Open, handle, app_id, title, options, hdr, server).await
    }

    #[zbus(out_args("response", "results"))]
    async fn save_file(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        _parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        self.ask(Mode::Save, handle, app_id, title, options, hdr, server).await
    }

    #[zbus(out_args("response", "results"))]
    async fn save_files(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        _parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        self.ask(Mode::SaveFiles, handle, app_id, title, options, hdr, server).await
    }
}

/// Serves the bus name, opening a window for each dialog in turn (`window` runs one until it
/// closes), until a minute passes without one. Fails when another program holds the name.
pub fn serve(window: impl Fn(Session) -> eframe::Result) -> zbus::Result<()> {
    let (tx, rx) = mpsc::channel::<Job>();
    // the object first: the portal asks for it as soon as the name is there
    let _conn = zbus::blocking::connection::Builder::session()?.serve_at(OBJECT_PATH, FileChooser { jobs: Mutex::new(tx) })?.name(BUS_NAME)?.build()?;
    // the chooser never writes the settings: the ryfile in memory owns them
    crate::config::set_read_only();
    while let Ok(job) = rx.recv_timeout(LINGER) {
        let shared = job.session.shared.clone();
        // closed while it waited for an earlier dialog: no window at all
        if shared.cancelled.load(Ordering::SeqCst) {
            let _ = job.reply.send((1, HashMap::new()));
            continue;
        }
        let mut req = job.session.req.clone();
        let reply = match window(job.session) {
            Err(e) => {
                eprintln!("ryfile: the chooser's window: {e}");
                (2, HashMap::new())
            }
            Ok(()) => match shared.answer.lock().unwrap().take() {
                Some((paths, filter)) if !shared.cancelled.load(Ordering::SeqCst) => {
                    // the filter the user left in use, which the answer names
                    req.filter = filter;
                    (0, req.results(&paths))
                }
                _ => (1, HashMap::new()),
            },
        };
        let _ = job.reply.send(reply);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(pairs: Vec<(&str, Value<'static>)>) -> HashMap<String, OwnedValue> {
        pairs.into_iter().map(|(k, v)| (k.to_string(), OwnedValue::try_from(v).unwrap())).collect()
    }

    fn bytes(s: &str) -> Value<'static> {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        Value::from(b)
    }

    #[test]
    fn globs() {
        assert!(glob("*.png", "a.PNG"));
        assert!(glob("*.[pP][nN][gG]", "photo.png"));
        assert!(glob("*.jp?g", "x.jpeg"));
        assert!(glob("[!a]*", "b.txt"));
        assert!(!glob("[!a]*", "a.txt"));
        assert!(glob("[a-c]?", "b1"));
        assert!(!glob("*.png", "a.png.txt"));
    }

    #[test]
    fn mnemonics() {
        assert_eq!(without_mnemonics("_Open"), "Open");
        assert_eq!(without_mnemonics("Save__as"), "Save_as");
    }

    #[test]
    fn reads_options() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_string_lossy().into_owned();
        let all = Value::from(("All".to_string(), vec![(0u32, "*".to_string())]));
        let filters = Value::from(vec![
            ("Images".to_string(), vec![(0u32, "*.png".to_string()), (1u32, "image/jpeg".to_string())]),
            ("All".to_string(), vec![(0u32, "*".to_string())]),
        ]);
        let o = opts(vec![
            ("accept_label", Value::from("_Pick")),
            ("multiple", Value::from(true)),
            ("filters", filters),
            ("current_filter", all),
            ("current_folder", bytes(&dir)),
        ]);
        let r = Request::read(Mode::Open, "Pick a file", &o).unwrap();
        assert_eq!(r.accept_label, "Pick");
        assert!(r.multiple);
        assert_eq!(r.folder, tmp.path());
        assert_eq!(r.filters.len(), 2);
        assert_eq!(r.filter, Some(1));
        // a wrong type is the caller's error
        assert!(Request::read(Mode::Open, "", &opts(vec![("multiple", Value::from("yes"))])).is_err());
        // Save: the name the application suggests, never a path
        let o = opts(vec![("current_name", Value::from("../x/report.pdf"))]);
        assert_eq!(Request::read(Mode::Save, "", &o).unwrap().name, "report.pdf");
        let f = format!("{dir}/old.txt");
        let o = opts(vec![("current_file", bytes(&f))]);
        let r = Request::read(Mode::Save, "", &o).unwrap();
        assert_eq!((r.folder.as_path(), r.name.as_str()), (tmp.path(), "old.txt"));
        // SaveFiles needs bare names
        let o = opts(vec![("files", Value::from(vec![b"a.txt\0".to_vec(), b"b.txt\0".to_vec()]))]);
        assert_eq!(Request::read(Mode::SaveFiles, "", &o).unwrap().files, vec!["a.txt", "b.txt"]);
        let o = opts(vec![("files", Value::from(vec![b"../a\0".to_vec()]))]);
        assert!(Request::read(Mode::SaveFiles, "", &o).is_err());
    }

    #[test]
    fn filters_and_answers() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        std::fs::write(d.join("a.png"), b"x").unwrap();
        std::fs::write(d.join("b.txt"), b"x").unwrap();
        std::fs::create_dir(d.join("sub")).unwrap();
        let mut r = Request::read(Mode::Open, "", &HashMap::new()).unwrap();
        r.filters = vec![Filter { name: "Images".into(), rules: vec![(1, "image/*".into())] }];
        r.filter = Some(0);
        assert!(r.shows("a.png", false));
        assert!(!r.shows("b.txt", false));
        assert!(r.shows("sub", true));
        // one file unless several are asked for; folders are not files
        let picked = vec![d.join("a.png"), d.join("b.txt"), d.join("sub")];
        assert_eq!(r.answer(Some(d), &picked, "").unwrap(), vec![d.join("a.png")]);
        r.multiple = true;
        assert_eq!(r.answer(Some(d), &picked, "").unwrap().len(), 2);
        // directory mode: the folder shown when none is picked
        r.directory = true;
        assert_eq!(r.answer(Some(d), &[], "").unwrap(), vec![d.to_path_buf()]);
        assert!(r.answer(None, &[], "").is_err());
        // Save: the name typed, a path read as the path bar reads it, a folder is no answer
        r.mode = Mode::Save;
        assert_eq!(r.answer(Some(d), &[], "new file.txt").unwrap(), vec![d.join("new file.txt")]);
        assert_eq!(r.answer(Some(d), &[], "sub/../c.txt").unwrap(), vec![d.join("c.txt")]);
        assert!(r.answer(Some(d), &[], "sub").unwrap().is_empty());
        assert!(r.answer(Some(d), &[], "").unwrap().is_empty());
        assert!(r.answer(None, &[], "x").is_err());
        let res = r.results(&[d.join("new file.txt")]);
        let uris: Vec<String> = res["uris"].try_clone().unwrap().try_into().unwrap();
        assert!(uris[0].starts_with("file:///") && uris[0].ends_with("new%20file.txt"));
        assert!(res.contains_key("current_filter"));
    }

    #[test]
    fn choices() {
        let list = Value::from(vec![
            (
                "enc".to_string(),
                "_Encoding".to_string(),
                vec![("utf8".to_string(), "UTF-8".to_string()), ("latin1".to_string(), "Latin-1".to_string())],
                "latin1".to_string(),
            ),
            ("crlf".to_string(), "Windows line ends".to_string(), vec![], "true".to_string()),
            ("eol".to_string(), "Line ends".to_string(), vec![("lf".to_string(), "LF".to_string())], String::new()),
        ]);
        let r = Request::read(Mode::Save, "", &opts(vec![("choices", list)])).unwrap();
        assert_eq!(r.choices.len(), 3);
        assert_eq!(r.choices[0].label, "Encoding");
        // the application's value, a check box's, the first option for an empty one
        assert_eq!(r.picks.lock().unwrap().values, vec!["latin1", "true", "lf"]);
        // the window's copy shares what the user sets with the D-Bus side's
        let window = r.clone();
        window.picks.lock().unwrap().values[1] = "false".into();
        let res = r.results(&[PathBuf::from("/tmp/x")]);
        let chosen: Vec<(String, String)> = res["choices"].try_clone().unwrap().try_into().unwrap();
        assert_eq!(chosen, vec![("enc".into(), "latin1".into()), ("crlf".into(), "false".into()), ("eol".into(), "lf".into())]);
        assert!(!res.contains_key("writable"));
        // Open: writable unless read-only is checked
        let o = Request::read(Mode::Open, "", &HashMap::new()).unwrap();
        o.picks.lock().unwrap().read_only = true;
        let res = o.results(&[PathBuf::from("/tmp/x")]);
        assert!(!bool::try_from(&res["writable"]).unwrap());
        assert!(!res.contains_key("choices"));
        assert!(Request::read(Mode::Open, "", &opts(vec![("choices", Value::from("x"))])).is_err());
    }
}
