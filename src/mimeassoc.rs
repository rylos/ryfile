//! Default applications and file associations, as KDE's two settings pages do them
//! (kcm_componentchooser and kcm_filetypes), on the freedesktop files every desktop reads:
//!
//! - `~/.config/mimeapps.list` ([Default Applications], [Added Associations],
//!   [Removed Associations], mime-apps-spec 1.0): which applications open a type, in order;
//! - `~/.local/share/mime/packages/<media>-<sub>.xml` (shared-mime-info): the user's own
//!   name patterns, description and icon of a type, then `update-mime-database`;
//! - the terminal: `~/.config/xdg-terminals.list` (xdg-terminal-exec) and, for KDE,
//!   `TerminalApplication`/`TerminalService` in `~/.config/kdeglobals`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

// ---- applications ----

#[derive(Clone, Debug, PartialEq)]
pub struct DesktopApp {
    /// the desktop file id: org.kde.kate.desktop
    pub id: String,
    pub name: String,
    pub icon: String,
    pub exec: String,
    pub categories: Vec<String>,
    pub mimes: Vec<String>,
    pub no_display: bool,
}

fn data_home() -> PathBuf {
    crate::config::data_home()
}

fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::fsx::home().join(".config"))
}

fn data_dirs() -> Vec<PathBuf> {
    let mut v = vec![data_home()];
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    v.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    v
}

fn parse_app(path: &Path, id: &str, lang: &str) -> Option<DesktopApp> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut a = DesktopApp {
        id: id.to_string(),
        name: String::new(),
        icon: String::new(),
        exec: String::new(),
        categories: Vec::new(),
        mimes: Vec::new(),
        no_display: false,
    };
    let mut local = None;
    let mut hidden = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        let list = || v.split(';').filter(|s| !s.is_empty()).map(String::from).collect::<Vec<_>>();
        match k {
            "Type" if v != "Application" => return None,
            "Name" => a.name = v.to_string(),
            "Icon" => a.icon = v.to_string(),
            "Exec" => a.exec = v.to_string(),
            "Categories" => a.categories = list(),
            "MimeType" => a.mimes = list(),
            "NoDisplay" => a.no_display = v == "true",
            "Hidden" => hidden = v == "true",
            _ if !lang.is_empty() && k == format!("Name[{lang}]") => local = Some(v.to_string()),
            _ => {}
        }
    }
    if hidden || a.name.is_empty() || a.exec.is_empty() {
        return None;
    }
    if let Some(l) = local {
        a.name = l;
    }
    Some(a)
}

/// Every application installed, the user's desktop files first (they override the system's).
pub fn apps() -> Vec<DesktopApp> {
    let lang = std::env::var("LANG").unwrap_or_default().split(['_', '.']).next().unwrap_or("").to_string();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in data_dirs() {
        let base = dir.join("applications");
        let mut stack = vec![base.clone()];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    stack.push(p);
                    continue;
                }
                if p.extension().and_then(|x| x.to_str()) != Some("desktop") {
                    continue;
                }
                let id = p.strip_prefix(&base).unwrap_or(&p).to_string_lossy().replace('/', "-");
                if !seen.insert(id.clone()) {
                    continue;
                }
                if let Some(a) = parse_app(&p, &id, &lang) {
                    out.push(a);
                }
            }
        }
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

// ---- mimeapps.list ----

/// A mimeapps.list kept line by line, so saving changes only what was changed.
pub struct MimeApps {
    path: PathBuf,
    lines: Vec<String>,
}

pub const DEFAULTS: &str = "Default Applications";
pub const ADDED: &str = "Added Associations";
pub const REMOVED: &str = "Removed Associations";

impl MimeApps {
    pub fn user() -> Self {
        Self::at(config_home().join("mimeapps.list"))
    }

    pub fn at(path: PathBuf) -> Self {
        let lines = std::fs::read_to_string(&path).unwrap_or_default().lines().map(String::from).collect();
        MimeApps { path, lines }
    }

    /// The section's line range: header index and end (exclusive).
    fn section(&self, name: &str) -> Option<(usize, usize)> {
        let head = format!("[{name}]");
        let start = self.lines.iter().position(|l| l.trim() == head)?;
        let end = self.lines[start + 1..].iter().position(|l| l.trim_start().starts_with('[')).map(|i| start + 1 + i).unwrap_or(self.lines.len());
        Some((start, end))
    }

    pub fn get(&self, section: &str, mime: &str) -> Vec<String> {
        let Some((s, e)) = self.section(section) else { return Vec::new() };
        for l in &self.lines[s + 1..e] {
            if let Some((k, v)) = l.split_once('=')
                && k.trim() == mime
            {
                return v.split(';').map(str::trim).filter(|x| !x.is_empty()).map(String::from).collect();
            }
        }
        Vec::new()
    }

    /// Sets an entry (an empty list removes it).
    pub fn set(&mut self, section: &str, mime: &str, ids: &[String]) {
        let value = if ids.is_empty() { None } else { Some(format!("{mime}={};", ids.join(";"))) };
        let (s, e) = match self.section(section) {
            Some(r) => r,
            None => {
                let Some(v) = value else { return };
                if self.lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    self.lines.push(String::new());
                }
                self.lines.push(format!("[{section}]"));
                self.lines.push(v);
                return;
            }
        };
        let found = (s + 1..e).find(|&i| self.lines[i].split_once('=').is_some_and(|(k, _)| k.trim() == mime));
        match (found, value) {
            (Some(i), Some(v)) => self.lines[i] = v,
            (Some(i), None) => {
                self.lines.remove(i);
            }
            (None, Some(v)) => {
                // after the section's last entry, before blank lines
                let mut at = e;
                while at > s + 1 && self.lines[at - 1].trim().is_empty() {
                    at -= 1;
                }
                self.lines.insert(at, v);
            }
            (None, None) => {}
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let mut text = self.lines.join("\n");
        text.push('\n');
        if let Some(d) = self.path.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = self.path.with_extension("ryfile-tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &self.path)
    }
}

/// The other mimeapps.list files, in the spec's order after the user's: the desktop's own
/// (kde-mimeapps.list…), then the system's.
fn other_lists() -> Vec<PathBuf> {
    let mut v = Vec::new();
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    for d in desktops.split(':').filter(|d| !d.is_empty()) {
        v.push(config_home().join(format!("{}-mimeapps.list", d.to_lowercase())));
    }
    v.push(PathBuf::from("/etc/xdg/mimeapps.list"));
    for d in data_dirs() {
        v.push(d.join("applications/mimeapps.list"));
    }
    v
}

/// The applications that open `mime`, in the order the desktop uses them: the default,
/// the added ones, then those whose desktop file says so; removed ones left out.
pub fn order(mime: &str, apps: &[DesktopApp]) -> Vec<String> {
    let user = MimeApps::user();
    let lists: Vec<MimeApps> = std::iter::once(user).chain(other_lists().into_iter().map(MimeApps::at)).collect();
    let installed: HashSet<&str> = apps.iter().map(|a| a.id.as_str()).collect();
    let names = crate::open::mime_names(mime);
    let all = |section: &str| -> Vec<String> { names.iter().flat_map(|n| lists.iter().flat_map(|l| l.get(section, n))).collect() };
    let removed: HashSet<String> = all(REMOVED).into_iter().collect();
    let mut out: Vec<String> = Vec::new();
    let push = |id: String, out: &mut Vec<String>| {
        if installed.contains(id.as_str()) && !removed.contains(&id) && !out.contains(&id) {
            out.push(id);
        }
    };
    for id in all(DEFAULTS).into_iter().chain(all(ADDED)) {
        push(id, &mut out);
    }
    for a in apps.iter().filter(|a| a.mimes.iter().any(|m| names.contains(m))) {
        push(a.id.clone(), &mut out);
    }
    out
}

/// Saves a new order for `mime` the way KDE's file types page does: the first is the
/// default, all of them are added associations, and those taken out are removed ones.
pub fn set_order(mime: &str, new: &[String], apps: &[DesktopApp]) -> std::io::Result<()> {
    let old = order(mime, apps);
    let mut m = MimeApps::user();
    // the type's other names the list already has say the same, or they would contradict it
    let names: Vec<String> =
        crate::open::mime_names(mime).into_iter().filter(|n| n == mime || [DEFAULTS, ADDED, REMOVED].iter().any(|s| !m.get(s, n).is_empty())).collect();
    let mut removed: Vec<String> = Vec::new();
    for o in names.iter().flat_map(|n| m.get(REMOVED, n)).chain(old) {
        if !new.contains(&o) && !removed.contains(&o) {
            removed.push(o);
        }
    }
    for n in &names {
        m.set(DEFAULTS, n, &new[..new.len().min(1)]);
        m.set(ADDED, n, new);
        m.set(REMOVED, n, &removed);
    }
    m.save()?;
    // a desktop's own list would win over the user's: its entries for this type go
    for p in other_lists().into_iter().filter(|p| p.starts_with(config_home())) {
        if p.exists() {
            let mut d = MimeApps::at(p);
            for n in &names {
                for s in [DEFAULTS, ADDED, REMOVED] {
                    d.set(s, n, &[]);
                }
            }
            d.save()?;
        }
    }
    Ok(())
}

/// Makes `app` the default for `mime`, keeping the others after it.
pub fn set_default(mime: &str, app: &str, apps: &[DesktopApp]) -> std::io::Result<()> {
    let mut o = order(mime, apps);
    o.retain(|x| x != app);
    o.insert(0, app.to_string());
    set_order(mime, &o, apps)
}

// ---- the MIME types ----

#[derive(Clone, Debug, Default)]
pub struct MimeType {
    pub name: String,
    pub comment: String,
    pub patterns: Vec<String>,
    pub icon: String,
    /// defined by the user (~/.local/share/mime/packages)
    pub own: bool,
}

fn xml_text(xml: &str, tag: &str, lang: Option<&str>) -> Option<String> {
    let open = match lang {
        Some(l) => format!("<{tag} xml:lang=\"{l}\">"),
        None => format!("<{tag}>"),
    };
    let s = xml.find(&open)? + open.len();
    let e = xml[s..].find(&format!("</{tag}>"))? + s;
    Some(xml[s..e].replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&apos;", "'").replace("&quot;", "\""))
}

/// Every MIME type of the shared database, with its patterns, comment and icon.
pub fn mime_types(lang: &str) -> Vec<MimeType> {
    let mut all: BTreeMap<String, MimeType> = BTreeMap::new();
    let dirs = data_dirs();
    for d in dirs.iter().rev() {
        if let Ok(t) = std::fs::read_to_string(d.join("mime/types")) {
            for l in t.lines().filter(|l| !l.is_empty()) {
                all.entry(l.to_string()).or_insert_with(|| MimeType { name: l.to_string(), ..Default::default() });
            }
        }
    }
    let mut patterns: HashMap<String, Vec<String>> = HashMap::new();
    for d in &dirs {
        if let Ok(t) = std::fs::read_to_string(d.join("mime/globs2")) {
            // the first directory that names a type wins (the user's overrides the system's)
            let mut here: HashMap<String, Vec<String>> = HashMap::new();
            for l in t.lines().filter(|l| !l.starts_with('#')) {
                let mut p = l.splitn(4, ':');
                if let (Some(_), Some(m), Some(g)) = (p.next(), p.next(), p.next())
                    && g != "__NOGLOBS__"
                {
                    here.entry(m.to_string()).or_default().push(g.to_string());
                }
            }
            for (m, g) in here {
                patterns.entry(m).or_insert(g);
            }
        }
    }
    let own_dir = data_home().join("mime/packages");
    for (name, mt) in all.iter_mut() {
        mt.patterns = patterns.remove(name).unwrap_or_default();
        mt.own = own_dir.join(format!("{}.xml", name.replace('/', "-"))).exists();
        // a directory may hold only part of a type (the user's database: its patterns):
        // description and icon come from the first that has them
        for d in &dirs {
            if !mt.comment.is_empty() && !mt.icon.is_empty() {
                break;
            }
            if let Ok(xml) = std::fs::read_to_string(d.join(format!("mime/{name}.xml"))) {
                if mt.comment.is_empty() {
                    mt.comment = (!lang.is_empty())
                        .then(|| xml_text(&xml, "comment", Some(lang)))
                        .flatten()
                        .or_else(|| xml_text(&xml, "comment", None))
                        .unwrap_or_default();
                }
                if mt.icon.is_empty()
                    && let Some(i) = xml.find("<icon name=\"")
                {
                    let s = i + 12;
                    mt.icon = xml[s..].split('"').next().unwrap_or("").to_string();
                }
            }
        }
    }
    all.into_values().collect()
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Writes the user's own definition of a type (its patterns replace the system's), then
/// brings the database up to date.
pub fn write_type(name: &str, comment: &str, patterns: &[String], icon: &str) -> Result<(), String> {
    if !name.contains('/') || name.contains([' ', '"', '<', '>']) {
        return Err(t!("“{name}” is not a valid type: media/subtype, e.g. text/x-mylog"));
    }
    let dir = data_home().join("mime/packages");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- ryfile: the user's own definition -->\n<mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n",
    );
    xml.push_str(&format!("  <mime-type type=\"{}\">\n", escape(name)));
    if !comment.is_empty() {
        xml.push_str(&format!("    <comment>{}</comment>\n", escape(comment)));
    }
    if !icon.is_empty() {
        xml.push_str(&format!("    <icon name=\"{}\"/>\n", escape(icon)));
    }
    xml.push_str("    <glob-deleteall/>\n");
    for p in patterns.iter().filter(|p| !p.trim().is_empty()) {
        xml.push_str(&format!("    <glob pattern=\"{}\"/>\n", escape(p.trim())));
    }
    xml.push_str("  </mime-type>\n</mime-info>\n");
    std::fs::write(dir.join(format!("{}.xml", name.replace('/', "-"))), xml).map_err(|e| e.to_string())?;
    update_database()
}

/// Takes the user's own definition away: the system's comes back (or the type is gone).
pub fn remove_type(name: &str) -> Result<(), String> {
    let base = name.replace('/', "-");
    let _ = std::fs::remove_file(data_home().join(format!("mime/packages/{base}.xml")));
    // update-mime-database leaves the generated file of a type nobody defines any more
    let _ = std::fs::remove_file(data_home().join(format!("mime/{name}.xml")));
    update_database()
}

fn update_database() -> Result<(), String> {
    let dir = data_home().join("mime");
    let out = std::process::Command::new("update-mime-database").arg(&dir).output().map_err(|e| t!("update-mime-database: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

// ---- default applications ----

/// One row of the default applications: a main type, the types that go with it, and the
/// desktop category its applications carry.
pub struct Component {
    pub key: &'static str,
    pub label: &'static str,
    pub main: &'static str,
    pub category: &'static str,
    pub mimes: &'static [&'static str],
}

/// KDE's list (kcm_componentchooser), the same types for each.
pub const COMPONENTS: &[Component] = &[
    Component {
        key: "browser",
        label: "Web browser",
        main: "x-scheme-handler/http",
        category: "WebBrowser",
        mimes: &["x-scheme-handler/http", "x-scheme-handler/https"],
    },
    Component { key: "filemanager", label: "File manager", main: "inode/directory", category: "FileManager", mimes: &["inode/directory"] },
    Component { key: "email", label: "Email client", main: "x-scheme-handler/mailto", category: "Email", mimes: &["x-scheme-handler/mailto"] },
    Component { key: "terminal", label: "Terminal emulator", main: "", category: "TerminalEmulator", mimes: &[] },
    Component {
        key: "texteditor",
        label: "Text editor",
        main: "text/plain",
        category: "TextEditor",
        mimes: &["text/plain", "text/x-cmake", "text/markdown", "application/x-docbook+xml", "application/json", "application/x-yaml"],
    },
    Component {
        key: "image",
        label: "Image viewer",
        main: "image/png",
        category: "Viewer",
        mimes: &["image/png", "image/jpeg", "image/webp", "image/avif", "image/heif", "image/bmp", "image/x-icns"],
    },
    Component {
        key: "music",
        label: "Music player",
        main: "audio/mpeg",
        category: "Player",
        mimes: &[
            "audio/aac",
            "audio/mp4",
            "audio/mpeg",
            "audio/mpegurl",
            "audio/ogg",
            "audio/vnd.rn-realaudio",
            "audio/vorbis",
            "audio/x-flac",
            "audio/x-mp3",
            "audio/x-mpegurl",
            "audio/x-ms-wma",
            "audio/x-musepack",
            "audio/x-oggflac",
            "audio/x-pn-realaudio",
            "audio/x-scpls",
            "audio/x-speex",
            "audio/x-vorbis",
            "audio/x-vorbis+ogg",
            "audio/x-wav",
        ],
    },
    Component {
        key: "video",
        label: "Video player",
        main: "video/mp4",
        category: "Video",
        mimes: &[
            "video/3gp",
            "video/3gpp",
            "video/3gpp2",
            "video/avi",
            "video/divx",
            "video/dv",
            "video/fli",
            "video/flv",
            "video/mp2t",
            "video/mp4",
            "video/mp4v-es",
            "video/mpeg",
            "video/msvideo",
            "video/ogg",
            "video/quicktime",
            "video/vnd.divx",
            "video/vnd.mpegurl",
            "video/vnd.rn-realvideo",
            "video/webm",
            "video/x-avi",
            "video/x-flv",
            "video/x-m4v",
            "video/x-matroska",
            "video/x-mpeg2",
            "video/x-ms-asf",
            "video/x-msvideo",
            "video/x-ms-wmv",
            "video/x-ms-wmx",
            "video/x-ogm",
            "video/x-ogm+ogg",
            "video/x-theora",
            "video/x-theora+ogg",
        ],
    },
    Component { key: "pdf", label: "PDF viewer", main: "application/pdf", category: "", mimes: &["application/pdf"] },
    Component {
        key: "archive",
        label: "Archive manager",
        main: "application/zip",
        category: "Archiving",
        mimes: &[
            "application/zip",
            "application/x-tar",
            "application/x-compressed-tar",
            "application/x-bzip-compressed-tar",
            "application/x-xz-compressed-tar",
            "application/x-zstd-compressed-tar",
            "application/x-7z-compressed",
            "application/vnd.rar",
            "application/x-rar",
            "application/x-cd-image",
            "application/x-cpio",
            "application/x-source-rpm",
            "application/vnd.ms-cab-compressed",
        ],
    },
    Component { key: "calendar", label: "Calendar", main: "text/calendar", category: "Calendar", mimes: &["text/calendar"] },
    Component { key: "geo", label: "Map", main: "x-scheme-handler/geo", category: "", mimes: &["x-scheme-handler/geo"] },
    Component { key: "tel", label: "Dialer", main: "x-scheme-handler/tel", category: "", mimes: &["x-scheme-handler/tel"] },
];

/// The applications offered for a component: those that open its main type or carry its
/// category (a terminal: its category only).
pub fn candidates<'a>(c: &Component, apps: &'a [DesktopApp]) -> Vec<&'a DesktopApp> {
    apps.iter()
        .filter(|a| {
            (!c.main.is_empty() && a.mimes.iter().any(|m| m == c.main))
                || (!c.category.is_empty() && a.categories.iter().any(|x| x == c.category) && (c.main.is_empty() || !a.no_display))
        })
        .collect()
}

/// The application set for a component now.
pub fn current(c: &Component, apps: &[DesktopApp]) -> Option<String> {
    if c.key == "terminal" {
        return terminal_current();
    }
    order(c.main, apps).into_iter().next()
}

/// Makes `app` the component's application, for every type of it the app can open
/// (`force`: for all of them).
pub fn set_component(c: &Component, app: &str, apps: &[DesktopApp], force: bool) -> Result<(), String> {
    if c.key == "terminal" {
        return set_terminal(app, apps);
    }
    if c.key == "filemanager" {
        set_file_manager_service(app, apps)?;
    }
    let a = apps.iter().find(|a| a.id == app);
    for m in c.mimes {
        let supports = a.is_some_and(|a| a.mimes.iter().any(|x| x == m));
        if supports || force || *m == c.main {
            set_default(m, app, apps).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The component's types another application opens although `app` could: KDE asks to
/// move them too.
pub fn elsewhere(c: &Component, app: &str, apps: &[DesktopApp]) -> Vec<(String, String)> {
    let Some(a) = apps.iter().find(|a| a.id == app) else { return Vec::new() };
    c.mimes
        .iter()
        .filter(|m| a.mimes.iter().any(|x| x == *m))
        .filter_map(|m| {
            let first = order(m, apps).into_iter().next()?;
            (first != app).then(|| (m.to_string(), apps.iter().find(|x| x.id == first).map(|x| x.name.clone()).unwrap_or(first)))
        })
        .collect()
}

// ---- the file manager on the session bus ----

/// org.freedesktop.FileManager1 ("show in folder" of browsers and other programs) given to
/// the chosen file manager too, as KDE's componentchooser does: a user service file, which
/// wins over the ones installed. ryfile answers with `ryfile --dbus`; another file manager
/// with the service file it installs, if any.
fn set_file_manager_service(app: &str, apps: &[DesktopApp]) -> Result<(), String> {
    let Some(dir) = dirs_data_home().map(|d| d.join("dbus-1/services")) else { return Ok(()) };
    let file = dir.join("org.freedesktop.FileManager1.service");
    let text = if app == "ryfile.desktop" {
        let exe = std::env::current_exe().map(|e| e.to_string_lossy().into_owned()).unwrap_or_else(|_| "ryfile".into());
        Some(format!("[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec={exe} --dbus\n"))
    } else {
        // the installed service whose program is the app's
        let bin = apps.iter().find(|a| a.id == app).and_then(|a| a.exec.split_whitespace().next().map(|b| b.rsplit('/').next().unwrap_or(b).to_string()));
        let mut found = None;
        for d in ["/usr/local/share/dbus-1/services", "/usr/share/dbus-1/services"] {
            let Ok(rd) = std::fs::read_dir(d) else { continue };
            for e in rd.flatten() {
                let Ok(t) = std::fs::read_to_string(e.path()) else { continue };
                let claims = t.lines().any(|l| l.trim() == "Name=org.freedesktop.FileManager1");
                let runs = bin
                    .as_deref()
                    .is_some_and(|b| t.lines().any(|l| l.starts_with("Exec=") && l.split_whitespace().next().is_some_and(|x| x.rsplit('/').next() == Some(b))));
                if claims && runs {
                    found = Some(t);
                }
            }
        }
        found
    };
    match text {
        Some(t) => {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            std::fs::write(&file, t).map_err(|e| e.to_string())?;
        }
        // none of its own: the installed ones decide again
        None => {
            let _ = std::fs::remove_file(&file);
        }
    }
    // the bus reads its service files again
    if let Ok(c) = zbus::blocking::Connection::session() {
        let _ = c.call_method(Some("org.freedesktop.DBus"), "/org/freedesktop/DBus", Some("org.freedesktop.DBus"), "ReloadConfig", &());
    }
    Ok(())
}

fn dirs_data_home() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share")))
}

// ---- the terminal ----

fn terminal_current() -> Option<String> {
    let list = std::fs::read_to_string(config_home().join("xdg-terminals.list")).unwrap_or_default();
    if let Some(first) = list.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')) {
        return Some(first.trim_start_matches('+').to_string());
    }
    let kde = std::fs::read_to_string(config_home().join("kdeglobals")).unwrap_or_default();
    let mut in_general = false;
    for l in kde.lines() {
        if l.starts_with('[') {
            in_general = l.trim() == "[General]";
        } else if in_general && let Some(v) = l.strip_prefix("TerminalService=") {
            return Some(v.trim().to_string());
        }
    }
    None
}

fn set_terminal(app: &str, apps: &[DesktopApp]) -> Result<(), String> {
    // xdg-terminal-exec: the first line wins
    let path = config_home().join("xdg-terminals.list");
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = vec![app.to_string()];
    lines.extend(old.lines().filter(|l| l.trim().trim_start_matches('+') != app).map(String::from));
    std::fs::write(&path, lines.join("\n") + "\n").map_err(|e| e.to_string())?;
    // KDE: kdeglobals [General]
    let kg = config_home().join("kdeglobals");
    if kg.exists() {
        let exec = apps.iter().find(|a| a.id == app).map(|a| a.exec.split_whitespace().next().unwrap_or("").to_string()).unwrap_or_default();
        let text = std::fs::read_to_string(&kg).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let (mut in_general, mut done) = (false, false);
        let put = |out: &mut Vec<String>| {
            out.push(format!("TerminalApplication={exec}"));
            out.push(format!("TerminalService={app}"));
        };
        for l in text.lines() {
            if l.starts_with('[') {
                if in_general && !done {
                    put(&mut out);
                    done = true;
                }
                in_general = l.trim() == "[General]";
            } else if in_general && (l.starts_with("TerminalApplication=") || l.starts_with("TerminalService=")) {
                continue;
            }
            out.push(l.to_string());
        }
        if in_general && !done {
            put(&mut out);
            done = true;
        }
        if !done {
            out.push(String::new());
            out.push("[General]".into());
            put(&mut out);
        }
        std::fs::write(&kg, out.join("\n") + "\n").map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mimeapps_edits_keep_the_rest() {
        let p = std::env::temp_dir().join(format!("ryfile-mimeapps-{}", std::process::id()));
        std::fs::write(&p, "# mine\n[Default Applications]\ntext/plain=kate.desktop;\n\n[Added Associations]\nimage/png=gwenview.desktop;gimp.desktop;\n")
            .unwrap();
        let mut m = MimeApps::at(p.clone());
        assert_eq!(m.get(ADDED, "image/png"), vec!["gwenview.desktop", "gimp.desktop"]);
        m.set(DEFAULTS, "text/plain", &["code.desktop".into()]);
        m.set(DEFAULTS, "application/pdf", &["okular.desktop".into()]);
        m.set(ADDED, "image/png", &[]);
        m.set(REMOVED, "text/plain", &["vim.desktop".into()]);
        m.save().unwrap();
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(t.starts_with("# mine\n[Default Applications]\ntext/plain=code.desktop;\napplication/pdf=okular.desktop;\n"), "{t}");
        assert!(!t.contains("gwenview"));
        assert!(t.contains("[Removed Associations]\ntext/plain=vim.desktop;"));
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn xml_comments() {
        let x = r#"<mime-type><comment>PDF document</comment><comment xml:lang="it">Documento PDF</comment><icon name="x-pdf"/></mime-type>"#;
        assert_eq!(xml_text(x, "comment", None).as_deref(), Some("PDF document"));
        assert_eq!(xml_text(x, "comment", Some("it")).as_deref(), Some("Documento PDF"));
    }
}
