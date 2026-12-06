//! Other applications' Open and Save dialogs: org.freedesktop.impl.portal.FileChooser, the
//! backend that xdg-desktop-portal asks when Firefox, Chromium, a Flatpak or any portal user
//! wants a file. `ryfile --chooser` is started by D-Bus on the first dialog (the service file
//! names it), holds the bus name, and for each call starts `ryfile --chooser-dialog`, a
//! process that opens a ryfile window in chooser mode: the usual panes and sidebar, a bar
//! along the bottom with the name to save under, the application's filters, Cancel and the
//! button that answers (`chooser_ui.rs`), attached to the application's window (`parent.rs`).
//! The call is answered when the window is: the chosen files as file:// URIs, response 0;
//! cancelled, 1; a window that could not open, 2. Dialogs of several applications are open
//! at once. Where a dialog opens, how large, and with which filter, it remembers for each
//! application (`chooser_memory.rs`). The service ends a minute after its last dialog, and
//! D-Bus starts it again for the next.
//!
//! It is opt-in, as every portal backend that is not the desktop's own: the user names it in
//! `~/.config/xdg-desktop-portal/<desktop>-portals.conf` (see the README).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::chooser_memory::Memory;
use crate::egui;

/// The bus name the portal file announces.
pub const BUS_NAME: &str = "org.freedesktop.impl.portal.desktop.ryfile";
/// Where xdg-desktop-portal looks for its backends' interfaces.
const OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
/// The dialogs' own app id, so that a compositor can float them as dialogs.
pub const APP_ID: &str = "ryfile-chooser";
/// How long the service stays after its last dialog.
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
    /// the dialog keeps the application from being used until it closes (the default)
    pub modal: bool,
    /// the application named the folder (current_folder, or current_file's): the dialog's
    /// memory does not take its place
    pub asked_folder: bool,
    /// the application named the filter in use (current_filter)
    pub asked_filter: bool,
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
            modal: true,
            asked_folder: false,
            asked_filter: false,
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
        r.modal = get(options, "modal", "b", as_bool)?.unwrap_or(true);
        if mode == Mode::Open {
            r.multiple = get(options, "multiple", "b", as_bool)?.unwrap_or(false);
            r.directory = get(options, "directory", "b", as_bool)?.unwrap_or(false);
        }
        if let Some(dir) = get(options, "current_folder", "ay", as_path)?
            && dir.is_absolute()
            && dir.is_dir()
        {
            r.folder = dir;
            r.asked_folder = true;
        }
        // choosing a folder lists only folders: the application's filters do not apply
        if mode != Mode::SaveFiles && !r.directory {
            r.filters = get(options, "filters", "a(sa(us))", |v| as_list(v, as_filter))?.unwrap_or_default();
            if let Some(cur) = get(options, "current_filter", "(sa(us))", as_filter)? {
                r.asked_filter = true;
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
                r.asked_folder = true;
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
    /// the window's size and the folder it shows, as of its last frame: what the dialog's
    /// memory keeps when it closes
    pub seen: Mutex<(Option<[f32; 2]>, Option<PathBuf>)>,
}

impl Shared {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(c) = &*self.ctx.lock().unwrap() {
            c.request_repaint();
        }
    }

    /// Called by the window on each frame with the folder its pane shows.
    pub fn note_window(&self, ctx: &egui::Context, folder: Option<&Path>) {
        let size = ctx.input(|i| i.viewport().inner_rect).map(|r| [r.width(), r.height()]);
        let mut seen = self.seen.lock().unwrap();
        if size.is_some() {
            seen.0 = size;
        }
        if seen.1.as_deref() != folder {
            seen.1 = folder.map(Path::to_path_buf);
        }
    }
}

/// One dialog, as the window sees it: what was asked, and where the answer goes.
pub struct Session {
    pub req: Request,
    pub shared: Arc<Shared>,
    /// the application's window, as the portal names it (`wayland:…`, `x11:…` or empty)
    pub parent_window: String,
    /// the window's size the last time this application's dialog of this kind closed
    pub size: Option<[f32; 2]>,
    /// the application's own icon (a PNG), for the window
    pub icon: Option<PathBuf>,
}

/// What a dialog answers: the response (0 chosen, 1 cancelled, 2 failed) and its results.
type Reply = (u32, HashMap<String, OwnedValue>);

fn failed() -> Reply {
    (2, HashMap::new())
}

/// A call as the service hands it to a dialog's process: the mode, the app id, the parent
/// window, the title and the options as they came (Request::read reads them again there).
type Call = (u32, String, String, String, HashMap<String, OwnedValue>);

impl Mode {
    fn code(self) -> u32 {
        match self {
            Mode::Open => 0,
            Mode::Save => 1,
            Mode::SaveFiles => 2,
        }
    }

    fn from_code(code: u32) -> Option<Mode> {
        [Mode::Open, Mode::Save, Mode::SaveFiles].into_iter().find(|m| m.code() == code)
    }
}

impl Request {
    /// The kind of dialog, for its memory: a folder to open, files to open, somewhere to save.
    pub fn kind(&self) -> &'static str {
        match (self.mode, self.directory) {
            (Mode::Open, true) => "folder",
            (Mode::Open, false) => "open",
            _ => "save",
        }
    }
}

/// A message between the service and a dialog's process: its length, then its D-Bus
/// serialization, so that the options travel with every type they came with.
fn write_frame<T: serde::Serialize + zbus::zvariant::Type>(out: &mut impl Write, value: &T) -> std::io::Result<()> {
    use zbus::zvariant::{LE, serialized::Context};
    let data = zbus::zvariant::to_bytes(Context::new_dbus(LE, 0), value).map_err(std::io::Error::other)?;
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(&data)?;
    out.flush()
}

fn read_frame<T: serde::de::DeserializeOwned + zbus::zvariant::Type>(input: &mut impl Read) -> Option<T> {
    use zbus::zvariant::{LE, serialized::Context, serialized::Data};
    let mut len = [0u8; 4];
    input.read_exact(&mut len).ok()?;
    let len = u32::from_le_bytes(len) as usize;
    // a call's options are small: anything this big is not one
    if len > 64 << 20 {
        return None;
    }
    let mut buf = vec![0u8; len];
    input.read_exact(&mut buf).ok()?;
    Data::new(buf, Context::new_dbus(LE, 0)).deserialize::<T>().ok().map(|(v, _)| v)
}

/// What the service's main loop hears.
enum Event {
    /// a dialog's process started
    Started,
    /// a dialog's process ended
    Ended,
    /// the session bus went away
    BusGone,
}

/// A call whose dialog is open, as its Request object sees it.
struct Pending {
    /// the method call's answer: taken by whichever comes first, the dialog's answer or the
    /// caller closing the request, so that there is only ever one
    reply: Mutex<Option<tokio::sync::oneshot::Sender<Reply>>>,
    /// the dialog's process's stdin: a byte, or its end, closes the window
    stdin: Mutex<Option<ChildStdin>>,
}

impl Pending {
    fn answer(&self, reply: Reply) {
        if let Some(tx) = self.reply.lock().unwrap().take() {
            let _ = tx.send(reply);
        }
    }

    /// The caller closed the request: it is answered as cancelled now, and the window goes.
    fn close(&self) {
        self.answer((1, HashMap::new()));
        if let Some(mut s) = self.stdin.lock().unwrap().take() {
            let _ = s.write_all(b"c");
        }
    }
}

/// The org.freedesktop.impl.portal.Request object at a call's handle, through which the
/// caller (and only the caller) can close the dialog.
struct RequestObject {
    pending: Arc<Pending>,
    caller: Option<String>,
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl RequestObject {
    fn close(&self, #[zbus(header)] hdr: zbus::message::Header<'_>) -> zbus::fdo::Result<()> {
        if self.caller.is_none() || hdr.sender().map(|s| s.to_string()) != self.caller {
            return Err(zbus::fdo::Error::AccessDenied("Only the caller can close its request".into()));
        }
        self.pending.close();
        Ok(())
    }
}

struct FileChooser {
    events: Mutex<mpsc::Sender<Event>>,
}

impl FileChooser {
    #[allow(clippy::too_many_arguments)]
    async fn ask(
        &self,
        mode: Mode,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
        hdr: zbus::message::Header<'_>,
        server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<Reply> {
        // read here too, so that a call with bad options is the caller's error at once
        Request::read(mode, &title, &options).map_err(zbus::fdo::Error::InvalidArgs)?;
        // anywhere else the request could take another object's path
        if !handle.as_str().starts_with("/org/freedesktop/portal/desktop/request/") {
            return Err(zbus::fdo::Error::InvalidArgs("handle must be a request's path".into()));
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let pending = Arc::new(Pending { reply: Mutex::new(Some(tx)), stdin: Mutex::new(None) });
        let caller = hdr.sender().map(|s| s.to_string());
        // the object first: the caller may close the request as soon as the call is made
        let exported = server.at(handle.as_ref(), RequestObject { pending: pending.clone(), caller }).await.unwrap_or(false);
        if let Err(e) = self.spawn(&(mode.code(), app_id, parent_window, title, options), &pending) {
            eprintln!("ryfile: the chooser's dialog: {e}");
            pending.answer(failed());
        }
        let answer = rx.await.unwrap_or_else(|_| failed());
        if exported {
            let _ = server.remove::<RequestObject, _>(handle.as_ref()).await;
        }
        Ok(answer)
    }

    /// Starts the dialog's process and hands it the call; a thread waits for its answer (none
    /// at all, from a process that could not open its window or died: response 2).
    fn spawn(&self, call: &Call, pending: &Arc<Pending>) -> std::io::Result<()> {
        let mut slot = pending.stdin.lock().unwrap();
        // closed before its window was even started
        if pending.reply.lock().unwrap().is_none() {
            return Ok(());
        }
        // this very binary, even when an update has replaced the file since the service
        // started: the two sides of the pipe always speak the same version
        use std::os::unix::process::CommandExt;
        let name = std::env::current_exe().map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_string()).unwrap_or_else(|_| "ryfile".into());
        let mut child = std::process::Command::new("/proc/self/exe")
            .arg0(name)
            .arg("--chooser-dialog")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()?;
        let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other("no pipes to the dialog's process"));
        };
        // a process that is not told what to show answers nothing, which the thread handles
        let _ = write_frame(&mut stdin, call);
        *slot = Some(stdin);
        drop(slot);
        let events = self.events.lock().unwrap().clone();
        let _ = events.send(Event::Started);
        let pending = pending.clone();
        std::thread::Builder::new().name("chooser-dialog".into()).spawn(move || {
            let reply = read_frame::<Reply>(&mut stdout);
            let _ = child.wait();
            pending.answer(reply.unwrap_or_else(failed));
            // its stdin goes with it
            pending.stdin.lock().unwrap().take();
            let _ = events.send(Event::Ended);
        })?;
        Ok(())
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
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<Reply> {
        self.ask(Mode::Open, handle, app_id, parent_window, title, options, hdr, server).await
    }

    #[zbus(out_args("response", "results"))]
    async fn save_file(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<Reply> {
        self.ask(Mode::Save, handle, app_id, parent_window, title, options, hdr, server).await
    }

    #[zbus(out_args("response", "results"))]
    async fn save_files(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
        #[zbus(object_server)] server: &zbus::ObjectServer,
    ) -> zbus::fdo::Result<Reply> {
        self.ask(Mode::SaveFiles, handle, app_id, parent_window, title, options, hdr, server).await
    }
}

/// Serves the bus name, a process of its own for each dialog (`dialog`), until a minute passes
/// without one open or the bus goes away. Fails when another program holds the name.
///
/// One process per dialog, rather than windows in this one: every application's dialog opens
/// at once, side by side with any other (a queue would leave app B's hidden until app A's
/// closed), each with its own event loop, which winit allows only one of per process; a
/// dialog that crashes takes only itself down, answering 2. The service holds no window and
/// never touches the display.
pub fn serve() -> zbus::Result<()> {
    let (tx, rx) = mpsc::channel::<Event>();
    // the object first: the portal asks for it as soon as the name is there
    let conn =
        zbus::blocking::connection::Builder::session()?.serve_at(OBJECT_PATH, FileChooser { events: Mutex::new(tx.clone()) })?.name(BUS_NAME)?.build()?;
    // the stream of the connection's messages ends when the bus goes (the session ending):
    // the dialogs' processes see their stdin close and go too
    let messages = zbus::blocking::MessageIterator::from(&conn);
    std::thread::Builder::new()
        .name("chooser-bus".into())
        .spawn(move || {
            for m in messages {
                if m.is_err() {
                    break;
                }
            }
            let _ = tx.send(Event::BusGone);
        })
        .map_err(|e| zbus::Error::Failure(e.to_string()))?;
    let mut open = 0usize;
    loop {
        let event = if open == 0 { rx.recv_timeout(LINGER).ok() } else { rx.recv().ok() };
        match event {
            Some(Event::Started) => open += 1,
            Some(Event::Ended) => open = open.saturating_sub(1),
            Some(Event::BusGone) | None => break,
        }
    }
    Ok(())
}

/// This process's stdout kept for the answer alone, and fd 1 sent to stderr: nothing printed
/// along the way can get mixed into it.
fn private_stdout() -> Option<std::fs::File> {
    use std::os::fd::FromRawFd;
    // SAFETY: descriptor calls on this process's own standard descriptors, before any thread
    // of it could be writing to them; the new descriptor is owned by the File alone
    unsafe {
        let fd = libc::fcntl(1, libc::F_DUPFD_CLOEXEC, 3);
        if fd < 0 || libc::dup2(2, 1) < 0 {
            return None;
        }
        Some(std::fs::File::from_raw_fd(fd))
    }
}

/// A dialog's process (`ryfile --chooser-dialog`, started by the service): reads the call on
/// stdin, shows the window (`window` runs it until it closes), writes the answer on stdout,
/// and keeps what the dialog's memory learnt.
pub fn dialog(window: impl FnOnce(Session) -> eframe::Result) {
    let Some(mut out) = private_stdout() else { return };
    // the chooser never writes the settings: the ryfile in memory owns them
    crate::config::set_read_only();
    let Some((mode, app_id, parent_window, title, options)) = read_frame::<Call>(&mut std::io::stdin()) else {
        let _ = write_frame(&mut out, &failed());
        return;
    };
    let Some(mut req) = Mode::from_code(mode).and_then(|m| Request::read(m, &title, &options).ok()) else {
        let _ = write_frame(&mut out, &failed());
        return;
    };
    // Recent names the application that used the files
    req.app_id = app_id.clone();
    let key = crate::chooser_memory::key(&app_id, &title, req.kind());
    let size = recall(&mut req, key.as_deref(), &Memory::load());
    // no title: the mode's words and the application's name ("Open file — Firefox")
    let app = crate::open::app_by_id(&app_id);
    if req.title.trim().is_empty()
        && let Some(a) = &app
    {
        req.title = format!("{} — {}", crate::chooser_ui::title_of(&req), a.name);
    }
    let icon = app.and_then(|a| crate::open::app_icon_png(&a.icon));
    let shared = Arc::new(Shared::default());
    // the service closes the request with a byte on stdin, or by going away (its end)
    let watch = shared.clone();
    let _ = std::thread::Builder::new().name("chooser-close".into()).spawn(move || {
        let _ = std::io::stdin().read(&mut [0u8; 1]);
        watch.cancel();
    });
    let session = Session { req: req.clone(), shared: shared.clone(), parent_window, size, icon };
    let reply = match window(session) {
        Err(e) => {
            eprintln!("ryfile: the chooser's window: {e}");
            failed()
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
    let _ = write_frame(&mut out, &reply);
    drop(out);
    let seen = shared.seen.lock().unwrap().clone();
    Memory::update(|m| remember(m, key.as_deref(), &req, &seen, reply.0 == 0));
}

/// The dialog's memory, where the application said nothing: the folder its last dialog of
/// this kind was answered in (else the last of any), and the filter of the name left in use
/// if it offers one. The window's size it had, when that is a sensible one.
fn recall(req: &mut Request, key: Option<&str>, memory: &Memory) -> Option<[f32; 2]> {
    let entry = key.and_then(|k| memory.get(k));
    if !req.asked_folder
        && let Some(f) = entry.and_then(|e| e.folder.clone()).filter(|f| f.is_dir()).or_else(|| memory.last.clone().filter(|f| f.is_dir()))
    {
        req.folder = f;
    }
    if !req.asked_filter
        && let Some(name) = entry.and_then(|e| e.filter.as_ref())
        && let Some(i) = req.filters.iter().position(|f| &f.name == name)
    {
        req.filter = Some(i);
    }
    entry.and_then(|e| e.size).filter(|s| s[0] >= 200.0 && s[1] >= 150.0)
}

/// What the dialog's memory keeps of a dialog that closed: its window's size always; when it
/// was answered, the folder it showed and the filter in use.
fn remember(memory: &mut Memory, key: Option<&str>, req: &Request, seen: &(Option<[f32; 2]>, Option<PathBuf>), accepted: bool) {
    let folder = seen.1.as_deref().and_then(local).and_then(|p| crate::chooser_memory::storable(&p));
    if accepted && folder.is_some() {
        memory.last = folder.clone();
    }
    let Some(key) = key else { return };
    let e = memory.touch(key);
    if let Some([w, h]) = seen.0 {
        e.size = Some([w.round(), h.round()]);
    }
    if accepted {
        if folder.is_some() {
            e.folder = folder;
        }
        if let Some(f) = req.filter.and_then(|i| req.filters.get(i)) {
            e.filter = Some(f.name.clone());
        }
    }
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
    fn calls_and_answers_cross_the_pipe_whole() {
        let filters = Value::from(vec![("Images".to_string(), vec![(0u32, "*.png".to_string())])]);
        let call: Call = (Mode::Save.code(), "org.app".into(), "x11:1f".into(), "Save".into(), opts(vec![("filters", filters), ("modal", Value::from(false))]));
        let mut buf = Vec::new();
        write_frame(&mut buf, &call).unwrap();
        let (mode, app, parent, title, options) = read_frame::<Call>(&mut buf.as_slice()).unwrap();
        assert_eq!((Mode::from_code(mode), app.as_str(), parent.as_str(), title.as_str()), (Some(Mode::Save), "org.app", "x11:1f", "Save"));
        let r = Request::read(Mode::Save, &title, &options).unwrap();
        assert_eq!(r.filters[0].name, "Images");
        assert!(!r.modal);
        let mut buf = Vec::new();
        write_frame(&mut buf, &(0u32, r.results(&[PathBuf::from("/tmp/x y")]))).unwrap();
        let (code, results) = read_frame::<Reply>(&mut buf.as_slice()).unwrap();
        assert_eq!(code, 0);
        let uris: Vec<String> = results["uris"].try_clone().unwrap().try_into().unwrap();
        assert_eq!(uris, ["file:///tmp/x%20y"]);
        // a cut-off message is no message
        assert!(read_frame::<Reply>(&mut &buf[..buf.len() - 1]).is_none());
    }

    #[test]
    fn remembers_each_application() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let filters = Value::from(vec![("Images".to_string(), vec![(0u32, "*.png".to_string())]), ("All".to_string(), vec![(0u32, "*".to_string())])]);
        let mut req = Request::read(Mode::Open, "", &opts(vec![("filters", filters.clone())])).unwrap();
        let mut memory = Memory::default();
        // answered in a, with the second filter, in a window of 800×500
        req.filter = Some(1);
        remember(&mut memory, Some("open:app"), &req, &(Some([800.2, 499.7]), Some(a.clone())), true);
        // another application's dialog cancelled in b: only its size is kept
        remember(&mut memory, Some("open:other"), &req, &(Some([700.0, 400.0]), Some(b.clone())), false);
        assert_eq!(memory.last.as_deref(), Some(a.as_path()));
        let mut again = Request::read(Mode::Open, "", &opts(vec![("filters", filters.clone())])).unwrap();
        assert_eq!(recall(&mut again, Some("open:app"), &memory), Some([800.0, 500.0]));
        assert_eq!((again.folder.as_path(), again.filter), (a.as_path(), Some(1)));
        // an application seen for the first time: the last folder of any
        let mut new = Request::read(Mode::Open, "", &HashMap::new()).unwrap();
        assert_eq!(recall(&mut new, Some("open:new"), &memory), None);
        assert_eq!(new.folder, a);
        // what the application names comes first: its folder, its filter
        let all = Value::from(("Images".to_string(), vec![(0u32, "*.png".to_string())]));
        let o = opts(vec![("filters", filters), ("current_filter", all), ("current_folder", bytes(&b.to_string_lossy()))]);
        let mut named = Request::read(Mode::Open, "", &o).unwrap();
        recall(&mut named, Some("open:app"), &memory);
        assert_eq!((named.folder.as_path(), named.filter), (b.as_path(), Some(0)));
        // a remembered folder that is gone is passed over
        std::fs::remove_dir(&a).unwrap();
        let mut gone = Request::read(Mode::Open, "", &HashMap::new()).unwrap();
        recall(&mut gone, Some("open:app"), &memory);
        assert_eq!(gone.folder, crate::fsx::home());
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
