//! The desktop around the file manager: MIME types from shared-mime-info, the
//! applications of the .desktop files, opening with the default one or another,
//! a terminal in a folder, desktop notifications.

use crate::i18n::tr;
use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

struct Globs {
    /// extension (lowercase, without dot) → (weight, mime)
    exts: HashMap<String, (u32, String)>,
    /// whole names and other patterns
    names: Vec<(u32, String, String)>,
}

fn data_dirs() -> Vec<PathBuf> {
    let mut v = vec![crate::config::data_home()];
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    v.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    v
}

fn globs() -> &'static Globs {
    static G: OnceLock<Globs> = OnceLock::new();
    G.get_or_init(|| {
        let mut g = Globs { exts: HashMap::new(), names: Vec::new() };
        for dir in data_dirs().iter().rev() {
            let Ok(text) = std::fs::read_to_string(dir.join("mime/globs2")) else { continue };
            for line in text.lines() {
                if line.starts_with('#') {
                    continue;
                }
                let mut parts = line.splitn(4, ':');
                let (Some(w), Some(mime), Some(pat)) = (parts.next(), parts.next(), parts.next()) else { continue };
                let w: u32 = w.parse().unwrap_or(50);
                if let Some(e) = pat.strip_prefix("*.")
                    && !e.contains(['*', '?', '['])
                {
                    let key = e.to_lowercase();
                    let keep = g.exts.get(&key).map(|(ow, _)| *ow < w).unwrap_or(true);
                    if keep {
                        g.exts.insert(key, (w, mime.to_string()));
                    }
                    continue;
                }
                g.names.push((w, pat.to_string(), mime.to_string()));
            }
        }
        g
    })
}

/// The MIME type of a file from its name (the globs of shared-mime-info).
pub fn mime_of(path: &Path, is_dir: bool) -> String {
    if is_dir {
        return "inode/directory".into();
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if let Some(m) = mime_by_name(&name) {
        return m;
    }
    // a peek at the content: text or binary
    if let Ok(mut f) = std::fs::File::open(path) {
        use std::io::Read;
        let mut buf = [0u8; 512];
        if let Ok(n) = f.read(&mut buf) {
            if n == 0 {
                return "application/x-zerosize".into();
            }
            if std::str::from_utf8(&buf[..n]).is_ok() || !buf[..n].contains(&0) {
                return "text/plain".into();
            }
        }
    }
    "application/octet-stream".into()
}

/// The MIME type a file name tells, without looking inside the file: None when the name
/// matches no glob of shared-mime-info.
pub fn mime_by_name(name: &str) -> Option<String> {
    let g = globs();
    let lower = name.to_lowercase();
    // longest extension first: .tar.gz before .gz
    let mut idx = 0;
    while let Some(i) = lower[idx..].find('.') {
        let ext = &lower[idx + i + 1..];
        if let Some((_, m)) = g.exts.get(ext) {
            return Some(m.clone());
        }
        idx += i + 1;
    }
    g.names.iter().find(|(_, pat, _)| crate::fsx::glob_match(pat, name)).map(|(_, _, mime)| mime.clone())
}

/// What shared-mime-info says about how types relate: each type's parents (a C source is
/// a kind of plain text) and the old names that stand for a canonical one.
struct Kinship {
    parents: HashMap<String, Vec<String>>,
    aliases: HashMap<String, String>,
}

fn kinship() -> &'static Kinship {
    static K: OnceLock<Kinship> = OnceLock::new();
    K.get_or_init(|| {
        let mut k = Kinship { parents: HashMap::new(), aliases: HashMap::new() };
        for dir in data_dirs().iter().rev() {
            let pairs = |file: &str| -> Vec<(String, String)> {
                let text = std::fs::read_to_string(dir.join("mime").join(file)).unwrap_or_default();
                text.lines().filter_map(|l| l.split_once(' ')).map(|(a, b)| (a.to_string(), b.trim().to_string())).collect()
            };
            for (child, parent) in pairs("subclasses") {
                k.parents.entry(child).or_default().push(parent);
            }
            k.aliases.extend(pairs("aliases"));
        }
        k
    })
}

/// All the names of a type: `mime` as given, the canonical one, the old ones. An .mkv is
/// video/matroska for shared-mime-info 2.5, while players and mimeapps.list may still say
/// video/x-matroska.
pub fn mime_names(mime: &str) -> Vec<String> {
    names_among(mime, &kinship().aliases)
}

fn names_among(mime: &str, aliases: &HashMap<String, String>) -> Vec<String> {
    let canon = aliases.get(mime).map(String::as_str).unwrap_or(mime);
    let mut old: Vec<&str> = aliases.iter().filter(|(a, c)| *c == canon && *a != mime).map(|(a, _)| a.as_str()).collect();
    old.sort_unstable();
    let mut v = vec![mime.to_string()];
    if canon != mime {
        v.push(canon.to_string());
    }
    v.extend(old.into_iter().map(String::from));
    v
}

/// Whether a file of type `mime` is one of `wanted`: the same type under any of its names,
/// a kind of it (its parents, theirs and so on), or any type of a `major/*` pattern.
/// Every file is an application/octet-stream.
pub fn mime_is_a(mime: &str, wanted: &str) -> bool {
    let k = kinship();
    let canon = |m: &str| k.aliases.get(m).cloned().unwrap_or_else(|| m.to_string());
    let wanted = canon(&wanted.to_lowercase());
    if wanted == "application/octet-stream" || wanted == "*/*" || wanted == "*" {
        return true;
    }
    let fits = |m: &str| match wanted.strip_suffix("/*") {
        Some(major) => m.split('/').next() == Some(major),
        None => m == wanted,
    };
    let mut queue = vec![canon(&mime.to_lowercase())];
    let mut seen = std::collections::HashSet::new();
    while let Some(m) = queue.pop() {
        if !seen.insert(m.clone()) {
            continue;
        }
        if fits(&m) {
            return true;
        }
        // shared-mime-info's implicit parent: every text/* is plain text
        if m.starts_with("text/") {
            queue.push("text/plain".into());
        }
        queue.extend(k.parents.get(&m).into_iter().flatten().map(|p| canon(p)));
    }
    false
}

#[derive(Clone, Debug)]
pub struct App {
    #[allow(dead_code)]
    pub id: String,
    pub name: String,
    pub exec: String,
    #[allow(dead_code)]
    pub icon: String,
    pub terminal: bool,
}

fn parse_desktop(path: &Path, id: &str) -> Option<(App, Vec<String>)> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let (mut name, mut exec, mut icon, mut mimes) = (None, None, String::new(), Vec::new());
    let mut hidden = false;
    let mut hidden_deleted = false;
    let mut terminal = false;
    let lang = std::env::var("LANG").unwrap_or_default();
    let short = lang.split(['_', '.']).next().unwrap_or("").to_string();
    let mut local_name = None;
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
        match k {
            "Name" => name = Some(v.to_string()),
            "Exec" => exec = Some(v.to_string()),
            "Icon" => icon = v.to_string(),
            "MimeType" => mimes = v.split(';').filter(|s| !s.is_empty()).map(String::from).collect(),
            "NoDisplay" => hidden |= v == "true",
            "Hidden" => hidden_deleted |= v == "true",
            "Terminal" => terminal = v == "true",
            "Type" if v != "Application" => return None,
            _ if !short.is_empty() && k == format!("Name[{short}]") => local_name = Some(v.to_string()),
            _ => {}
        }
    }
    // Hidden=true means deleted; NoDisplay apps still open files, so they stay
    if hidden_deleted {
        return None;
    }
    let _ = hidden;
    Some((App { id: id.to_string(), name: local_name.or(name)?, exec: exec?, icon, terminal }, mimes))
}

struct AppDb {
    apps: HashMap<String, App>,
    by_mime: HashMap<String, Vec<String>>,
}

fn app_db() -> &'static AppDb {
    static DB: OnceLock<AppDb> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = AppDb { apps: HashMap::new(), by_mime: HashMap::new() };
        // the first directory wins: the user's own files override the system's
        for dir in data_dirs() {
            let apps = dir.join("applications");
            let mut stack = vec![apps.clone()];
            while let Some(d) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&d) else { continue };
                for e in rd.flatten() {
                    let p = e.path();
                    // not through links: a loop in applications/ would never end
                    if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                        stack.push(p);
                        continue;
                    }
                    if p.extension().and_then(|x| x.to_str()) != Some("desktop") {
                        continue;
                    }
                    let id = p.strip_prefix(&apps).unwrap_or(&p).to_string_lossy().replace('/', "-");
                    if db.apps.contains_key(&id) {
                        continue;
                    }
                    if let Some((app, mimes)) = parse_desktop(&p, &id) {
                        for m in mimes {
                            db.by_mime.entry(m).or_default().push(id.clone());
                        }
                        db.apps.insert(id, app);
                    }
                }
            }
        }
        db
    })
}

/// mimeapps.list: the defaults and added associations, user first.
fn mimeapps() -> (HashMap<String, Vec<String>>, HashMap<String, Vec<String>>) {
    let mut defaults: HashMap<String, Vec<String>> = HashMap::new();
    let mut added: HashMap<String, Vec<String>> = HashMap::new();
    let mut files = vec![crate::config::config_dir().parent().unwrap_or(Path::new("/")).join("mimeapps.list")];
    for d in data_dirs() {
        files.push(d.join("applications/mimeapps.list"));
    }
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        let mut section = String::new();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                section = line.to_string();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let list: Vec<String> = v.split(';').filter(|s| !s.is_empty()).map(String::from).collect();
            let target = match section.as_str() {
                "[Default Applications]" => &mut defaults,
                "[Added Associations]" => &mut added,
                _ => continue,
            };
            target.entry(k.trim().to_string()).or_default().extend(list);
        }
    }
    (defaults, added)
}

/// An application by its desktop file id (`org.mozilla.firefox`, with or without `.desktop`),
/// read from its own file alone: what the portal's app id names.
pub fn app_by_id(id: &str) -> Option<App> {
    let id = id.strip_suffix(".desktop").unwrap_or(id);
    if id.is_empty() || id.contains('/') {
        return None;
    }
    let file = format!("{id}.desktop");
    data_dirs().iter().map(|d| d.join("applications").join(&file)).find(|p| p.is_file()).and_then(|p| parse_desktop(&p, &file)).map(|(app, _)| app)
}

/// An application's icon as a PNG file: its Icon= when that is a path, otherwise the name
/// looked up among the hicolor theme's larger sizes and in pixmaps. None for an icon there is
/// only as SVG, which a window icon cannot take.
pub fn app_icon_png(icon: &str) -> Option<PathBuf> {
    let p = Path::new(icon);
    if icon.is_empty() || p.is_absolute() {
        return (p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) && p.is_file()).then(|| p.to_path_buf());
    }
    let file = format!("{icon}.png");
    let dirs = data_dirs();
    for size in ["256x256", "128x128", "96x96", "64x64", "48x48"] {
        if let Some(p) = dirs.iter().map(|d| d.join("icons/hicolor").join(size).join("apps").join(&file)).find(|p| p.is_file()) {
            return Some(p);
        }
    }
    dirs.iter().map(|d| d.join("pixmaps").join(&file)).find(|p| p.is_file())
}

/// The applications that open a MIME type, the default first.
pub fn apps_for(mime: &str) -> Vec<App> {
    let db = app_db();
    let (defaults, added) = mimeapps();
    let mut ids: Vec<String> = Vec::new();
    let mut push = |id: &String| {
        if !ids.contains(id) && db.apps.contains_key(id) {
            ids.push(id.clone());
        }
    };
    let mut kinds = vec![mime_names(mime)];
    if mime.starts_with("text/") && mime != "text/plain" {
        kinds.push(mime_names("text/plain"));
    }
    // a default under any of the type's names comes before what merely can open it
    for names in &kinds {
        for from in [&defaults, &added, &db.by_mime] {
            names.iter().filter_map(|m| from.get(m)).flatten().for_each(&mut push);
        }
    }
    ids.into_iter().filter_map(|id| db.apps.get(&id).cloned()).collect()
}

pub fn all_apps() -> Vec<App> {
    let mut v: Vec<App> = app_db().apps.values().cloned().collect();
    v.sort_by_key(|a| a.name.to_lowercase());
    v
}

/// Splits an Exec line the way the desktop entry spec quotes it.
fn split_exec(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut any = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            ' ' | '\t' if !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            _ => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Starts `app` on `files`, detached from ryfile (its own session).
pub fn launch(app: &App, files: &[PathBuf]) -> Result<(), String> {
    let words = split_exec(&app.exec);
    let mut argv: Vec<String> = Vec::new();
    let mut used = false;
    // a file played from a server is a URL already (stream.rs)
    let uris: Vec<String> = files.iter().map(|p| if is_url(p) { p.to_string_lossy().into_owned() } else { crate::fsx::file_uri(p) }).collect();
    let paths: Vec<String> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let mut multi_one_by_one = false;
    for w in &words {
        match w.as_str() {
            "%f" | "%u" => {
                used = true;
                multi_one_by_one = files.len() > 1;
                let v = if w == "%f" { paths.first() } else { uris.first() };
                if let Some(v) = v {
                    argv.push(v.clone());
                }
            }
            "%F" => {
                used = true;
                argv.extend(paths.iter().cloned());
            }
            "%U" => {
                used = true;
                argv.extend(uris.iter().cloned());
            }
            "%c" => argv.push(app.name.clone()),
            "%i" if !app.icon.is_empty() => {
                argv.push("--icon".into());
                argv.push(app.icon.clone());
            }
            "%i" | "%k" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => {}
            // a code inside a word: --file=%f
            _ if w.contains("%f") || w.contains("%u") => {
                used = true;
                multi_one_by_one = files.len() > 1;
                argv.push(
                    w.replace("%f", paths.first().map(String::as_str).unwrap_or(""))
                        .replace("%u", uris.first().map(String::as_str).unwrap_or(""))
                        .replace("%%", "%"),
                );
            }
            _ => argv.push(w.replace("%%", "%")),
        }
    }
    if !used {
        argv.extend(paths.iter().cloned());
    }
    if argv.is_empty() {
        return Err(tr("empty command").into());
    }
    if multi_one_by_one {
        for f in files {
            launch(app, std::slice::from_ref(f))?;
        }
        return Ok(());
    }
    if app.terminal {
        let mut t = terminal_command(None);
        t.push("-e".into());
        t.extend(argv);
        argv = t;
    }
    spawn(&argv, None)
}

pub fn spawn(argv: &[String], dir: Option<&Path>) -> Result<(), String> {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    // SAFETY: setsid in the child before exec
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    match cmd.spawn() {
        Ok(mut child) => {
            // reaped in the background so it never stays a zombie
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) => Err(format!("{}: {}", argv[0], crate::fsx::describe(&e))),
    }
}

fn is_url(p: &Path) -> bool {
    let s = p.as_os_str().as_encoded_bytes();
    s.starts_with(b"http://") || s.starts_with(b"https://")
}

/// Opens files with their default application.
pub fn open_default(files: &[PathBuf]) -> Result<(), String> {
    for f in files {
        let mime = mime_of(f, f.is_dir());
        match apps_for(&mime).first() {
            Some(app) => launch(app, std::slice::from_ref(f))?,
            None => spawn(&["xdg-open".into(), f.to_string_lossy().into_owned()], None)?,
        }
    }
    Ok(())
}

fn which(cmd: &str) -> bool {
    std::env::var_os("PATH").map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file())).unwrap_or(false)
}

pub fn has(cmd: &str) -> bool {
    which(cmd)
}

/// The terminal to start: the setting, $TERMINAL, xdg-terminal-exec or a known one.
fn terminal_command(configured: Option<&str>) -> Vec<String> {
    if let Some(c) = configured.filter(|c| !c.trim().is_empty()) {
        return split_exec(c);
    }
    if let Ok(t) = std::env::var("TERMINAL")
        && !t.is_empty()
    {
        return split_exec(&t);
    }
    for t in ["xdg-terminal-exec", "kitty", "foot", "alacritty", "wezterm", "ghostty", "konsole", "gnome-terminal", "xfce4-terminal", "xterm"] {
        if which(t) {
            return vec![t.to_string()];
        }
    }
    vec!["xterm".into()]
}

pub fn open_terminal(dir: &Path, configured: &str) -> Result<(), String> {
    let argv = terminal_command(Some(configured));
    spawn(&argv, Some(dir))
}

/// The option a terminal takes before the command it runs (none: the command follows).
fn exec_flag(term: &str) -> &'static [&'static str] {
    let name = Path::new(term).file_name().and_then(|n| n.to_str()).unwrap_or(term);
    match name.trim_end_matches(".desktop") {
        "xdg-terminal-exec" | "kitty" | "foot" | "footclient" => &[],
        "wezterm" => &["start", "--"],
        "gnome-terminal" | "kgx" | "ptyxis" => &["--"],
        "xfce4-terminal" => &["-x"],
        _ => &["-e"],
    }
}

/// Opens a terminal running `cmd` (ssh for a folder on an SFTP server).
pub fn open_terminal_running(cmd: &[String], configured: &str) -> Result<(), String> {
    open_terminal_in(cmd, configured, &crate::fsx::home())
}

/// Opens a terminal in `dir` running `cmd`.
pub fn open_terminal_in(cmd: &[String], configured: &str, dir: &Path) -> Result<(), String> {
    spawn(&terminal_running(cmd, configured), Some(dir))
}

/// The command line of a terminal that runs `cmd`.
pub fn terminal_running(cmd: &[String], configured: &str) -> Vec<String> {
    let mut argv = terminal_command(Some(configured));
    let flag = exec_flag(&argv[0]);
    // a configured command that already ends with its option keeps it
    if !flag.is_empty() && argv.last().map(String::as_str) != flag.last().copied() {
        argv.extend(flag.iter().map(|s| s.to_string()));
    }
    argv.extend(cmd.iter().cloned());
    argv
}

/// The ssh command that opens a shell in `path` on an SFTP connection's server: the
/// server's alias, user and port as the connection has them, ~/.ssh/config and the agent
/// doing the rest (as Dolphin's terminal on sftp://).
pub fn ssh_command(c: &crate::conns::Conn, path: &str) -> Vec<String> {
    let mut argv = vec!["ssh".to_string(), "-t".to_string()];
    if c.port != 0 && c.port != 22 {
        argv.extend(["-p".to_string(), c.port.to_string()]);
    }
    argv.push(if c.user.is_empty() { c.host.clone() } else { format!("{}@{}", c.user, c.host) });
    let q = format!("'{}'", path.replace('\'', "'\\''"));
    argv.push(format!("cd {q} 2>/dev/null || cd; exec \"${{SHELL:-/bin/sh}}\" -l"));
    argv
}

/// Where an SMB share is mounted on this computer: a cifs mount of //host/share, a gvfs
/// one, or the autofs map /smb/host/share. None when it is not.
pub fn smb_local(host: &str, share: &str) -> Option<PathBuf> {
    let (h, s) = (host.to_lowercase(), share.to_lowercase());
    let unesc = |x: &str| x.replace("\\040", " ").replace("\\011", "\t");
    let short = |x: &str| x.split('.').next().unwrap_or("").to_string();
    // the server's addresses: a share mounted by another name of it (//nas/x for a
    // connection to 192.168.1.1) is the same share; cifs records the address it used
    let ips = addresses(host);
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    // the names the server's shares are mounted under (for autofs's /smb/<name>)
    let mut names = vec![host.to_string()];
    for line in mounts.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        if f.len() < 4 || !matches!(f[2], "cifs" | "smb3") {
            continue;
        }
        let src = unesc(f[0]).replace('\\', "/");
        let mut it = src.trim_start_matches('/').splitn(2, '/');
        let (sh, ss) = (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").trim_end_matches('/').to_lowercase());
        let addr = f[3].split(',').find_map(|o| o.strip_prefix("addr=")).and_then(|a| a.parse::<std::net::IpAddr>().ok());
        let same = sh.to_lowercase() == h || short(&sh.to_lowercase()) == short(&h) || addr.is_some_and(|a| ips.contains(&a));
        if !same {
            continue;
        }
        if ss == s {
            return Some(PathBuf::from(unesc(f[1])));
        }
        if !names.iter().any(|n| n.eq_ignore_ascii_case(&sh)) {
            names.push(sh);
        }
    }
    let uid = unsafe { libc::getuid() };
    if let Ok(rd) = std::fs::read_dir(format!("/run/user/{uid}/gvfs")) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_lowercase();
            if n.starts_with("smb-share:")
                && names.iter().any(|x| n.contains(&format!("server={}", x.to_lowercase())))
                && (n.contains(&format!("share={s},")) || n.ends_with(&format!("share={s}")))
            {
                return Some(e.path());
            }
        }
    }
    // autofs's auto.smb: /smb/<name>/<share>, mounted on the first access (on a thread,
    // so a server that does not answer never blocks); the names of its mounts first
    let autofs = mounts.lines().any(|l| l.split(' ').nth(1) == Some("/smb") && l.split(' ').nth(2) == Some("autofs"));
    if autofs {
        for name in names.iter().rev() {
            let p = PathBuf::from("/smb").join(name).join(share);
            let (tx, rx) = std::sync::mpsc::channel();
            let q = p.clone();
            std::thread::spawn(move || {
                let _ = tx.send(q.is_dir());
            });
            if rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap_or(false) {
                return Some(p);
            }
        }
    }
    None
}

/// The addresses of a host (itself when it is one), looked up on a thread for at most a
/// second and kept for five minutes.
pub fn addresses(host: &str) -> Vec<std::net::IpAddr> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return vec![ip];
    }
    type Cache = Mutex<HashMap<String, (std::time::Instant, Vec<std::net::IpAddr>)>>;
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((at, ips)) = cache.lock().unwrap().get(host)
        && at.elapsed() < std::time::Duration::from_secs(300)
    {
        return ips.clone();
    }
    let ips = lookup(host);
    cache.lock().unwrap().insert(host.to_string(), (std::time::Instant::now(), ips.clone()));
    ips
}

fn lookup(host: &str) -> Vec<std::net::IpAddr> {
    let (tx, rx) = std::sync::mpsc::channel();
    let h = format!("{host}:445");
    std::thread::spawn(move || {
        use std::net::ToSocketAddrs;
        let _ = tx.send(h.to_socket_addrs().map(|a| a.map(|x| x.ip()).collect::<Vec<_>>()).unwrap_or_default());
    });
    rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap_or_default()
}

/// A desktop notification through notify-send, when it is there.
pub fn notify(summary: &str, body: &str) {
    if which("notify-send") {
        let _ = spawn(&["notify-send".into(), "-a".into(), "ryfile".into(), "-i".into(), "system-file-manager".into(), summary.into(), body.into()], None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_kinds() {
        assert!(mime_is_a("image/png", "image/png"));
        assert!(mime_is_a("image/png", "image/*"));
        assert!(!mime_is_a("image/png", "text/*"));
        // every text type is plain text; every file an octet stream
        assert!(mime_is_a("text/x-csrc", "text/plain"));
        assert!(mime_is_a("application/pdf", "application/octet-stream"));
        assert!(!mime_is_a("application/pdf", "text/plain"));
    }

    #[test]
    fn names_of_a_type() {
        let a: HashMap<String, String> =
            [("video/x-matroska", "video/matroska"), ("video/mkv", "video/matroska"), ("image/jpg", "image/jpeg")].map(|(a, c)| (a.into(), c.into())).into();
        assert_eq!(names_among("video/matroska", &a), ["video/matroska", "video/mkv", "video/x-matroska"]);
        assert_eq!(names_among("video/x-matroska", &a), ["video/x-matroska", "video/matroska", "video/mkv"]);
        assert_eq!(names_among("image/png", &a), ["image/png"]);
    }

    #[test]
    fn ssh_into_folder() {
        let c: crate::conns::Conn = serde_json::from_str(r#"{"id":"x","name":"d","kind":"sftp","host":"docker","port":2222,"user":"root"}"#).unwrap();
        let a = ssh_command(&c, "/srv/it's here");
        assert_eq!(&a[..5], ["ssh", "-t", "-p", "2222", "root@docker"]);
        assert_eq!(a[5], r#"cd '/srv/it'\''s here' 2>/dev/null || cd; exec "${SHELL:-/bin/sh}" -l"#);
        assert_eq!(exec_flag("/usr/bin/foot"), &[] as &[&str]);
        assert_eq!(exec_flag("konsole"), &["-e"]);
    }

    #[test]
    fn exec_split() {
        assert_eq!(split_exec(r#"foo --bar "a b" %U"#), vec!["foo", "--bar", "a b", "%U"]);
        assert_eq!(split_exec(r#"sh -c "echo \"x\"""#), vec!["sh", "-c", "echo \"x\""]);
    }
}
