//! The desktop around the file manager: MIME types from shared-mime-info, the
//! applications of the .desktop files, opening with the default one or another,
//! a terminal in a folder, desktop notifications.

use crate::i18n::tr;
use std::collections::HashMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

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
    let g = globs();
    let lower = name.to_lowercase();
    // longest extension first: .tar.gz before .gz
    let mut idx = 0;
    while let Some(i) = lower[idx..].find('.') {
        let ext = &lower[idx + i + 1..];
        if let Some((_, m)) = g.exts.get(ext) {
            return m.clone();
        }
        idx += i + 1;
    }
    for (_, pat, mime) in &g.names {
        if crate::fsx::glob_match(pat, &name) {
            return mime.clone();
        }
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
    let mut kinds = vec![mime.to_string()];
    if mime.starts_with("text/") && mime != "text/plain" {
        kinds.push("text/plain".into());
    }
    for m in &kinds {
        defaults.get(m).into_iter().flatten().for_each(&mut push);
        added.get(m).into_iter().flatten().for_each(&mut push);
        db.by_mime.get(m).into_iter().flatten().for_each(&mut push);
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
    let uris: Vec<String> = files.iter().map(|p| crate::fsx::file_uri(p)).collect();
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
    fn exec_split() {
        assert_eq!(split_exec(r#"foo --bar "a b" %U"#), vec!["foo", "--bar", "a b", "%U"]);
        assert_eq!(split_exec(r#"sh -c "echo \"x\"""#), vec!["sh", "-c", "echo \"x\""]);
    }
}
