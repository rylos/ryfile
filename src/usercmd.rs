//! User commands (Directory Opus's buttons, Total Commander's user actions) and the keys of
//! the main actions, both in config.toml: `[[commands]]` and the `[keys]` table.

use crate::config::Config;
use crate::egui::{Key, KeyboardShortcut, Modifiers};
use crate::i18n::{mark, tr, trf};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// A command of the user's: a shell line run on the selection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserCommand {
    pub name: String,
    /// run by `sh -c` in the folder, after `expand`
    pub command: String,
    /// a line icon (lineicons_data.rs), empty for the default
    pub icon: String,
    /// "Ctrl+Alt+T", empty for none
    pub key: String,
    /// in the menu of files and folders
    pub on_files: bool,
    /// in the menu of the folder's empty space
    pub on_folder: bool,
    /// runs in a terminal, which stays open at the end
    pub terminal: bool,
    /// the folders are read again when it ends
    pub refresh: bool,
}

impl Default for UserCommand {
    fn default() -> Self {
        UserCommand {
            name: String::new(),
            command: String::new(),
            icon: String::new(),
            key: String::new(),
            on_files: true,
            on_folder: false,
            terminal: false,
            refresh: true,
        }
    }
}

impl UserCommand {
    /// The icon drawn for it: its own when it is a known one, else the lightning.
    pub fn glyph(&self) -> String {
        let name = self.icon.trim().trim_start_matches('@');
        if crate::lineicons_data::ICONS.iter().any(|(n, _)| *n == name) { format!("@{name}") } else { "@zap".into() }
    }
}

/// The main actions whose keys `[keys]` changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Copy,
    Cut,
    Paste,
    Rename,
    NewFolder,
    NewFile,
    Delete,
    Terminal,
    DualPane,
    QuickLook,
    Filter,
    Search,
    Sync,
}

/// Each action: its id in `[keys]`, its key by default (none for the search), its name.
pub const ACTIONS: &[(Action, &str, &str, &str)] = &[
    (Action::Copy, "copy", "Ctrl+C", mark("Copy")),
    (Action::Cut, "cut", "Ctrl+X", mark("Cut")),
    (Action::Paste, "paste", "Ctrl+V", mark("Paste")),
    (Action::Rename, "rename", "F2", mark("Rename")),
    (Action::NewFolder, "new_folder", "F7", mark("New folder")),
    (Action::NewFile, "new_file", "Shift+F7", mark("New file")),
    (Action::Delete, "delete", "Delete", mark("Move to trash")),
    (Action::Terminal, "terminal", "F4", mark("Terminal here")),
    (Action::DualPane, "dual_pane", "F3", mark("Dual pane")),
    (Action::QuickLook, "quick_look", "Space", mark("Quick preview")),
    (Action::Filter, "filter", "Ctrl+F", mark("Filter the folder")),
    (Action::Search, "search", "", mark("Search the subfolders")),
    (Action::Sync, "sync", "Ctrl+Shift+Y", mark("Synchronize folders")),
];

fn entry(a: Action) -> &'static (Action, &'static str, &'static str, &'static str) {
    ACTIONS.iter().find(|e| e.0 == a).expect("every action is in ACTIONS")
}

/// The key of an action: the one in `[keys]` (empty there: none), else its default. A key
/// that cannot be read leaves the default (`check` says so at start).
pub fn shortcut(keys: &BTreeMap<String, String>, a: Action) -> Option<KeyboardShortcut> {
    let (_, id, default, _) = entry(a);
    match keys.get(*id) {
        Some(s) if s.trim().is_empty() => None,
        Some(s) => parse_key(s).or_else(|| parse_key(default)),
        None => parse_key(default),
    }
}

/// Whether `[keys]` gives the action a key of its own (or none).
fn remapped(keys: &BTreeMap<String, String>, a: Action) -> bool {
    let (_, id, ..) = entry(a);
    keys.get(*id).is_some_and(|s| s.trim().is_empty() || parse_key(s).is_some())
}

/// The key shown beside an action in the menus: `default` (the menu's own spelling, "Del")
/// unless `[keys]` changes it.
pub fn label(keys: &BTreeMap<String, String>, a: Action, default: &str) -> String {
    if !remapped(keys, a) {
        return default.to_string();
    }
    shortcut(keys, a).map(key_text).unwrap_or_default()
}

/// The actions `[keys]` changes, with their keys, for the shortcuts page.
pub fn changed(keys: &BTreeMap<String, String>) -> Vec<(String, &'static str)> {
    ACTIONS.iter().filter(|e| remapped(keys, e.0)).map(|e| (shortcut(keys, e.0).map(key_text).unwrap_or_else(|| "—".into()), e.3)).collect()
}

/// Says on stderr what of `[keys]` and of the commands' keys cannot be used.
pub fn check(cfg: &Config) {
    for (id, key) in &cfg.keys {
        if !ACTIONS.iter().any(|e| e.1 == id) {
            eprintln!("ryfile: [keys] {id}: no such action, ignored");
        } else if !key.trim().is_empty() && parse_key(key).is_none() {
            eprintln!("ryfile: [keys] {id} = {key:?}: not a key, the default stays");
        }
    }
    for c in &cfg.commands {
        if !c.key.trim().is_empty() && parse_key(&c.key).is_none() {
            eprintln!("ryfile: command {:?}: {:?} is not a key, ignored", c.name, c.key);
        }
    }
}

// ---- keys as text ----

/// "Ctrl+Shift+X", "Alt+F4", "Delete", "Ctrl+,": Ctrl (or Control), Alt and Shift in any
/// order and case, then one key by egui's names, a character or an arrow.
pub fn parse_key(s: &str) -> Option<KeyboardShortcut> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    // "Ctrl++": a plus that is the key
    let mut parts: Vec<&str> = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.char_indices().skip(1).find(|&(_, c)| c == '+').map(|(i, _)| i) {
        parts.push(&rest[..i]);
        rest = &rest[i + 1..];
    }
    parts.push(rest);
    let key = parts.pop()?.trim();
    let mut mods = Modifiers::NONE;
    for m in parts {
        match m.trim().to_lowercase().as_str() {
            "ctrl" | "control" | "cmd" => mods |= Modifiers::COMMAND,
            "alt" => mods |= Modifiers::ALT,
            "shift" => mods |= Modifiers::SHIFT,
            _ => return None,
        }
    }
    Some(KeyboardShortcut::new(mods, key_named(key)?))
}

fn key_named(name: &str) -> Option<Key> {
    let arrow = match name {
        "←" => Some(Key::ArrowLeft),
        "→" => Some(Key::ArrowRight),
        "↑" => Some(Key::ArrowUp),
        "↓" => Some(Key::ArrowDown),
        _ => None,
    };
    if arrow.is_some() {
        return arrow;
    }
    let lower = name.to_lowercase();
    match lower.as_str() {
        "del" => return Some(Key::Delete),
        "ins" => return Some(Key::Insert),
        "pgup" => return Some(Key::PageUp),
        "pgdn" | "pgdown" => return Some(Key::PageDown),
        _ => {}
    }
    // "delete", "f4", "pageup": egui's names start with a capital
    let mut cap: String = lower.chars().take(1).flat_map(char::to_uppercase).collect();
    cap.push_str(&lower[lower.chars().next().map_or(0, char::len_utf8)..]);
    Key::from_name(name)
        .or_else(|| Key::from_name(&cap))
        .or_else(|| ["PageUp", "PageDown", "ArrowUp", "ArrowDown"].into_iter().find(|n| n.eq_ignore_ascii_case(name)).and_then(Key::from_name))
}

/// A key as the settings and the menus write it: "Ctrl+Alt+T", "Shift+F7", "Ctrl+,".
pub fn key_text(k: KeyboardShortcut) -> String {
    let mut s = String::new();
    if k.modifiers.command || k.modifiers.ctrl {
        s.push_str("Ctrl+");
    }
    if k.modifiers.alt {
        s.push_str("Alt+");
    }
    if k.modifiers.shift {
        s.push_str("Shift+");
    }
    s.push_str(match k.logical_key {
        Key::ArrowLeft => "←",
        Key::ArrowRight => "→",
        Key::ArrowUp => "↑",
        Key::ArrowDown => "↓",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Minus => "-",
        Key::Plus => "+",
        Key::Equals => "=",
        Key::Slash => "/",
        Key::Backslash => "\\",
        Key::Semicolon => ";",
        Key::Quote => "'",
        Key::Backtick => "`",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        other => other.name(),
    });
    s
}

/// Whether two shortcuts are the same keys (Ctrl and Command are one on Linux).
pub fn same(a: KeyboardShortcut, b: KeyboardShortcut) -> bool {
    let m = |m: Modifiers| (m.ctrl || m.command, m.alt, m.shift);
    a.logical_key == b.logical_key && m(a.modifiers) == m(b.modifiers)
}

/// The keys written in a row of the keyboard help (ui.rs KEYS): "Ctrl+C / X / V" (the
/// later ones with the first one's modifiers), "Ctrl+Tab, Alt+1…9", "F1, ?".
fn help_keys(s: &str) -> Vec<KeyboardShortcut> {
    let mut out = Vec::new();
    let mut first_mods: Option<Modifiers> = None;
    for alt in s.split(" / ") {
        let alt = alt.trim();
        let parts: Vec<&str> = if parse_key(alt).is_some() { vec![alt] } else { alt.split(", ").collect() };
        for part in parts {
            let part = part.trim();
            // "Alt+1…9"
            if let Some((head, range)) = part.rsplit_once('+').filter(|(_, r)| r.contains('…'))
                && let Some((a, b)) = range.split_once('…')
                && let (Ok(a), Ok(b)) = (a.parse::<u8>(), b.parse::<u8>())
            {
                for d in a..=b {
                    out.extend(parse_key(&format!("{head}+{d}")));
                }
                continue;
            }
            if let Some(k) = parse_key(part) {
                match first_mods {
                    None => first_mods = Some(k.modifiers),
                    // "/ X": the modifiers of the first
                    Some(m) if k.modifiers.is_none() && part.chars().count() == 1 => {
                        out.push(KeyboardShortcut::new(m, k.logical_key));
                        continue;
                    }
                    _ => {}
                }
                out.push(k);
            }
        }
    }
    out
}

/// What already uses `key`, said for the settings: an action, a row of the keyboard help,
/// another command (not `skip`), a key that types a letter.
pub fn conflict(cfg: &Config, key: KeyboardShortcut, skip: usize) -> Option<String> {
    for (a, _, _, label) in ACTIONS {
        if shortcut(&cfg.keys, *a).is_some_and(|k| same(k, key)) {
            return Some(trf("Already the key of “{}”", &[&tr(label)]));
        }
    }
    // the help's keys, but not the default of an action moved elsewhere
    let freed: Vec<KeyboardShortcut> = ACTIONS.iter().filter(|e| remapped(&cfg.keys, e.0)).filter_map(|e| parse_key(e.2)).collect();
    for (_, rows) in crate::ui::KEYS {
        for (keys, what) in *rows {
            if help_keys(keys).into_iter().any(|k| same(k, key) && !freed.iter().any(|f| same(*f, key))) {
                return Some(trf("Already the key of “{}”", &[&tr(what)]));
            }
        }
    }
    for (i, c) in cfg.commands.iter().enumerate() {
        if i != skip && parse_key(&c.key).is_some_and(|k| same(k, key)) {
            return Some(trf("Already the key of “{}”", &[&c.name]));
        }
    }
    let m = key.modifiers;
    if !(m.ctrl || m.command || m.alt) && types_text(key.logical_key) {
        return Some(tr("Typed letters jump to a name: add Ctrl or Alt").to_string());
    }
    None
}

fn types_text(k: Key) -> bool {
    let n = k.name();
    n.chars().count() == 1 || matches!(k, Key::Comma | Key::Period | Key::Minus | Key::Plus | Key::Equals | Key::Slash | Key::Semicolon)
}

// ---- the command line ----

/// Whether commands run in `dir`: a folder of this computer, not a server's or an archive's.
pub fn runs_in(dir: &Path) -> bool {
    !crate::conns::is_remote(dir) && !crate::arcfs::in_archive(dir)
}

/// A word for the shell: in single quotes, a quote inside as '\''.
pub fn quote(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() + 2);
    out.push(b'\'');
    for &b in s {
        if b == b'\'' {
            out.extend_from_slice(b"'\\''");
        } else {
            out.push(b);
        }
    }
    out.push(b'\'');
    out
}

/// The command line with its placeholders filled: %f the files (each quoted), %F the first,
/// %n their names, %d the folder, %D the other pane's folder (nothing without one), %% a %.
pub fn expand(cmd: &str, files: &[PathBuf], dir: &Path, other: Option<&Path>) -> OsString {
    let words = |items: &mut dyn Iterator<Item = &[u8]>| -> Vec<u8> {
        let mut v = Vec::new();
        for (i, w) in items.enumerate() {
            if i > 0 {
                v.push(b' ');
            }
            v.extend(quote(w));
        }
        v
    };
    let mut out: Vec<u8> = Vec::with_capacity(cmd.len());
    let mut it = cmd.chars().peekable();
    while let Some(c) = it.next() {
        if c != '%' {
            let mut b = [0; 4];
            out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
            continue;
        }
        let add = match it.peek() {
            Some('f') => words(&mut files.iter().map(|f| f.as_os_str().as_bytes())),
            Some('F') => words(&mut files.iter().take(1).map(|f| f.as_os_str().as_bytes())),
            Some('n') => words(&mut files.iter().map(|f| f.file_name().unwrap_or(f.as_os_str()).as_bytes())),
            Some('d') => quote(dir.as_os_str().as_bytes()),
            Some('D') => other.map(|d| quote(d.as_os_str().as_bytes())).unwrap_or_default(),
            Some('%') => b"%".to_vec(),
            // any other % stays as written
            _ => {
                out.push(b'%');
                continue;
            }
        };
        it.next();
        out.extend(add);
    }
    OsString::from_vec(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_and_quotes() {
        let files = [PathBuf::from("/home/u/a b.txt"), PathBuf::from("/home/u/it's")];
        let dir = Path::new("/home/u");
        let x = |c: &str, other: Option<&Path>| expand(c, &files, dir, other).into_string().unwrap();
        assert_eq!(x("ls %f", None), "ls '/home/u/a b.txt' '/home/u/it'\\''s'");
        assert_eq!(x("echo %F", None), "echo '/home/u/a b.txt'");
        assert_eq!(x("echo %n", None), "echo 'a b.txt' 'it'\\''s'");
        assert_eq!(x("cd %d && cp %f %D", Some(Path::new("/mnt/x"))), "cd '/home/u' && cp '/home/u/a b.txt' '/home/u/it'\\''s' '/mnt/x'");
        assert_eq!(x("cp %F %D", None), "cp '/home/u/a b.txt' ");
        assert_eq!(x("date +%%s %q 100%", None), "date +%s %q 100%");
        assert_eq!(expand("rm %f %F", &[], dir, None), OsString::from("rm  "));
        // bytes that are not UTF-8 pass through
        let odd = PathBuf::from(OsString::from_vec(b"/tmp/\xff".to_vec()));
        assert_eq!(expand("x %f", &[odd], dir, None).as_bytes(), b"x '/tmp/\xff'");
    }

    #[test]
    fn keys_read_and_written() {
        let k = |s| parse_key(s).map(key_text);
        assert_eq!(k("Ctrl+Alt+T").as_deref(), Some("Ctrl+Alt+T"));
        assert_eq!(k(" shift + ctrl + n ").as_deref(), Some("Ctrl+Shift+N"));
        assert_eq!(k("control+f4").as_deref(), Some("Ctrl+F4"));
        assert_eq!(k("Del").as_deref(), Some("Delete"));
        assert_eq!(k("space").as_deref(), Some("Space"));
        assert_eq!(k("Ctrl++").as_deref(), Some("Ctrl++"));
        assert_eq!(k("Ctrl+,").as_deref(), Some("Ctrl+,"));
        assert_eq!(k("Alt+←").as_deref(), Some("Alt+←"));
        assert_eq!(k("pageup").as_deref(), Some("PageUp"));
        assert_eq!(k("Hyper+T"), None);
        assert_eq!(k("Ctrl+"), None);
        assert_eq!(k("Ctrl+Nope"), None);
        assert_eq!(k(""), None);
        let sc = parse_key("Ctrl+Shift+X").unwrap();
        assert_eq!(sc.logical_key, Key::X);
        assert!(sc.modifiers.command && sc.modifiers.shift && !sc.modifiers.alt);
    }

    #[test]
    fn the_help_rows_are_read() {
        let t = |s| help_keys(s).into_iter().map(key_text).collect::<Vec<_>>();
        assert_eq!(t("Ctrl+C / X / V"), ["Ctrl+C", "Ctrl+X", "Ctrl+V"]);
        assert_eq!(t("Ctrl+Tab, Alt+1…3"), ["Ctrl+Tab", "Alt+1", "Alt+2", "Alt+3"]);
        assert_eq!(t("Delete / Shift+Delete"), ["Delete", "Shift+Delete"]);
        assert_eq!(t("+ / -"), ["+", "-"]);
        assert_eq!(t("Ctrl+, "), ["Ctrl+,"]);
        assert_eq!(t("j k h l, gg, G"), ["G"]);
    }

    #[test]
    fn keys_table_and_conflicts() {
        let mut cfg = Config::default();
        let f2 = parse_key("F2").unwrap();
        assert!(shortcut(&cfg.keys, Action::Rename).is_some_and(|k| same(k, f2)));
        assert!(shortcut(&cfg.keys, Action::Search).is_none());
        assert!(conflict(&cfg, f2, usize::MAX).is_some());
        assert!(conflict(&cfg, parse_key("Ctrl+Alt+T").unwrap(), usize::MAX).is_none());
        assert!(conflict(&cfg, parse_key("T").unwrap(), usize::MAX).is_some());
        // rename moved: F2 is free, the new key is taken, a bad key keeps the default
        cfg.keys.insert("rename".into(), "Ctrl+R".into());
        cfg.keys.insert("terminal".into(), "Ctrl+Nope".into());
        cfg.keys.insert("filter".into(), String::new());
        assert!(conflict(&cfg, f2, usize::MAX).is_none());
        assert_eq!(shortcut(&cfg.keys, Action::Rename).map(key_text).as_deref(), Some("Ctrl+R"));
        assert_eq!(shortcut(&cfg.keys, Action::Terminal).map(key_text).as_deref(), Some("F4"));
        assert!(shortcut(&cfg.keys, Action::Filter).is_none());
        assert_eq!(label(&cfg.keys, Action::Rename, "F2"), "Ctrl+R");
        assert_eq!(label(&cfg.keys, Action::Delete, "Del"), "Del");
        // another command's key
        cfg.commands.push(UserCommand { name: "Diff".into(), key: "Ctrl+Alt+D".into(), ..Default::default() });
        assert!(conflict(&cfg, parse_key("Ctrl+Alt+D").unwrap(), usize::MAX).is_some());
        assert!(conflict(&cfg, parse_key("Ctrl+Alt+D").unwrap(), 0).is_none());
    }

    #[test]
    fn commands_in_the_config() {
        let text = "[keys]\nrename = \"Ctrl+R\"\n\n[[commands]]\nname = \"Diff\"\ncommand = \"meld %f\"\nkey = \"Ctrl+Alt+D\"\n";
        let cfg: Config = toml::from_str(text).unwrap();
        assert_eq!(cfg.keys.get("rename").map(String::as_str), Some("Ctrl+R"));
        let c = &cfg.commands[0];
        assert_eq!((c.name.as_str(), c.command.as_str(), c.on_files, c.on_folder, c.refresh), ("Diff", "meld %f", true, false, true));
        assert_eq!(c.glyph(), "@zap");
        let back: Config = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(back.commands, cfg.commands);
    }
}
