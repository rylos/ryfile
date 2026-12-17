//! Interface translations. English is the source language: every text is written in
//! English in the code and shown through `tr` (or `trf` for a text with values, `trc` for
//! one that needs a context, the `t!` macro in the remote clients), which gives the text
//! of the current language when it has one. The language is the `language` setting
//! ("en", "it"), applied by `App::apply_style`. The Italian texts are the table in
//! `i18n_it.rs`; a test checks that every text of the code has one.

use std::collections::HashMap;
use std::fmt::Display;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    It,
}

impl Lang {
    /// The language of a config value ("en", "it"); English for anything else.
    pub fn from_code(code: &str) -> Lang {
        match code.trim().to_ascii_lowercase().as_str() {
            "it" => Lang::It,
            _ => Lang::En,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::It => "it",
        }
    }

    /// The name of the language in itself (never translated).
    pub fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::It => "Italiano",
        }
    }
}

pub const LANGS: [Lang; 2] = [Lang::En, Lang::It];

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

pub fn current() -> Lang {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Lang::It,
        _ => Lang::En,
    }
}

fn italian() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| crate::i18n_it::IT.iter().copied().collect())
}

/// The text `en` in the current language: the English text itself when the language is
/// English or the text has no translation.
pub fn tr(en: &str) -> &str {
    match current() {
        Lang::En => en,
        Lang::It => italian().get(en).copied().unwrap_or(en),
    }
}

/// `tr` for an English text that needs another translation in one place: the table's
/// key is `context`, the character U+0004 and `en` (gettext's msgctxt).
pub fn trc<'a>(context: &str, en: &'a str) -> &'a str {
    match current() {
        Lang::En => en,
        Lang::It => italian().get(format!("{context}\u{4}{en}").as_str()).copied().unwrap_or(en),
    }
}

/// Marks an English text kept in a table and translated with `tr` where it is shown,
/// so that the translation test finds it.
pub const fn mark(en: &'static str) -> &'static str {
    en
}

/// A text with values: `en` is translated, then its placeholders are filled with `args`.
/// `{}` takes the next value, `{N}` the value number N (from 0), so that a translation can
/// put them in another order; `{{` and `}}` are braces.
pub fn trf(en: &str, args: &[&dyn Display]) -> String {
    fill(tr(en), args)
}

fn fill(template: &str, args: &[&dyn Display]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(template.len() + 16 * args.len());
    let mut next = 0;
    let mut chars = template.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            '{' if chars.peek().map(|&(_, n)| n) == Some('{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek().map(|&(_, n)| n) == Some('}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let rest = &template[i + 1..];
                match rest.find('}') {
                    Some(end) if rest[..end].chars().all(|d| d.is_ascii_digit()) => {
                        let idx = if end == 0 {
                            next += 1;
                            next - 1
                        } else {
                            rest[..end].parse().unwrap_or(usize::MAX)
                        };
                        if let Some(a) = args.get(idx) {
                            let _ = write!(out, "{a}");
                        }
                        for _ in 0..=end {
                            chars.next();
                        }
                    }
                    _ => out.push('{'),
                }
            }
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::path::Path;

    #[test]
    fn fills_placeholders() {
        assert_eq!(fill("{} of {}", &[&1, &"two"]), "1 of two");
        assert_eq!(fill("{1} before {0}", &[&"a", &"b"]), "b before a");
        assert_eq!(fill("{{literal}} {}", &[&5]), "{literal} 5");
        assert_eq!(fill("no values", &[]), "no values");
        assert_eq!(fill("{} missing {}", &[&"x"]), "x missing ");
        assert_eq!(fill("odd { brace", &[]), "odd { brace");
    }

    #[test]
    fn english_is_the_source() {
        set(Lang::En);
        assert_eq!(tr("Move to trash"), "Move to trash");
        assert_eq!(tr("not in the table, surely"), "not in the table, surely");
    }

    #[test]
    fn italian_lookups() {
        // the language is not switched here: the tests run side by side and some read English
        assert_eq!(italian().get("Move to trash"), Some(&"Sposta nel cestino"));
        assert_eq!(italian().get("case\u{4}Title"), Some(&"Iniziali"));
        assert_eq!(fill(italian()["{} of {}"], &[&1, &2]), "1 di 2");
        assert_eq!(Lang::from_code("IT"), Lang::It);
        assert_eq!(Lang::from_code("de"), Lang::En);
    }

    /// A Rust string literal starting right after its opening quote: its text and the rest.
    fn literal(src: &str) -> (String, &str) {
        let mut s = String::new();
        let mut chars = src.char_indices();
        while let Some((i, c)) = chars.next() {
            match c {
                '"' => return (s, &src[i + 1..]),
                '\\' => match chars.next().map(|(_, c)| c) {
                    Some('n') => s.push('\n'),
                    Some('t') => s.push('\t'),
                    Some('u') => {
                        let hex: String = chars.by_ref().map(|(_, c)| c).skip(1).take_while(|&c| c != '}').collect();
                        s.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap());
                    }
                    Some(o) => s.push(o),
                    None => break,
                },
                c => s.push(c),
            }
        }
        (s, "")
    }

    /// The texts of `src/` shown through a translation: the string literals passed to
    /// `tr(`, `trf(`, `trc(` (context and text), `mark(` and `t!(` (not a `t!` text that
    /// captures a variable by name: it stays English), and the nouns passed to `plural(`.
    fn literals() -> Vec<(String, String)> {
        fn walk(dir: &Path, files: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, files);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("i18n.rs") && !p.ends_with("i18n_it.rs") {
                    files.push(p);
                }
            }
        }
        let mut files = Vec::new();
        walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
        let mut out = Vec::new();
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            let b = text.as_bytes();
            let place = f.display().to_string();
            for pat in ["tr(\"", "trf(\"", "trc(\"", "mark(\"", "t!(\"", "plural("] {
                let mut from = 0;
                while let Some(at) = text[from..].find(pat) {
                    let start = from + at;
                    from = start + pat.len();
                    if start > 0 && (b[start - 1].is_ascii_alphanumeric() || b[start - 1] == b'_') {
                        continue;
                    }
                    if pat == "plural(" {
                        // the literals up to the closing parenthesis of the call
                        let mut depth = 1;
                        let mut rest = &text[from..];
                        while depth > 0 && !rest.is_empty() {
                            let c = rest.chars().next().unwrap();
                            rest = &rest[c.len_utf8()..];
                            match c {
                                '(' => depth += 1,
                                ')' => depth -= 1,
                                '"' => {
                                    let (s, r) = literal(rest);
                                    out.push((s, place.clone()));
                                    rest = r;
                                }
                                _ => {}
                            }
                        }
                        continue;
                    }
                    let (mut s, rest) = literal(&text[from..]);
                    if pat == "trc(\"" {
                        // the context, then the text
                        let rest = rest.trim_start_matches([',', ' ']).trim_start_matches('"');
                        s = format!("{s}\u{4}{}", literal(rest).0);
                    }
                    let named = s.split('{').skip(1).any(|p| p.starts_with(|c: char| c.is_alphabetic() || c == '_'));
                    if pat == "t!(\"" && named {
                        continue;
                    }
                    out.push((s, place.clone()));
                }
            }
        }
        out
    }

    /// How many values a template takes: `{}` counted, `{N}` by the highest N.
    fn arity(t: &str) -> usize {
        let t = t.replace("{{", "").replace("}}", "");
        let mut seq = 0;
        let mut max = 0;
        let mut rest = t.as_str();
        while let Some(i) = rest.find('{') {
            rest = &rest[i + 1..];
            let Some(end) = rest.find('}') else { break };
            let inner = &rest[..end];
            if inner.is_empty() {
                seq += 1;
            } else if let Ok(n) = inner.parse::<usize>() {
                max = max.max(n + 1);
            }
        }
        seq.max(max)
    }

    fn check(en: &str, place: &str, missing: &mut Vec<String>) {
        match italian().get(en) {
            None => missing.push(format!("{place}: no Italian text for {en:?}")),
            Some(it) if arity(en) != arity(it) => missing.push(format!("{place}: placeholders differ: {en:?} / {it:?}")),
            Some(_) => {}
        }
    }

    #[test]
    fn every_text_has_an_italian_translation() {
        let mut missing = Vec::new();
        let lits = literals();
        assert!(lits.len() > 300, "the scan found only {} texts", lits.len());
        for (en, file) in &lits {
            check(en, file, &mut missing);
        }
        // texts kept in tables and translated where they are drawn
        for (group, keys) in crate::ui::KEYS {
            check(group, "ui.rs KEYS", &mut missing);
            for (_, what) in *keys {
                check(what, "ui.rs KEYS", &mut missing);
            }
        }
        for (label, _) in crate::ui::MENU_ICONS {
            check(label, "ui.rs MENU_ICONS", &mut missing);
        }
        for m in crate::fsx::MONTHS {
            check(m, "fsx.rs MONTHS", &mut missing);
        }
        for k in crate::pane::group_titles() {
            check(k, "pane/groups.rs", &mut missing);
        }
        for k in crate::media::FACTS {
            check(k, "media.rs FACTS", &mut missing);
        }
        assert!(missing.is_empty(), "{} problems:\n{}", missing.len(), missing.join("\n"));
    }

    #[test]
    fn the_table_is_clean() {
        let mut seen = HashSet::new();
        for (en, it) in crate::i18n_it::IT {
            assert!(seen.insert(*en), "{en:?} twice in the table");
            assert!(!it.is_empty(), "{en:?} has an empty translation");
            assert!(!it.contains('’'), "{it:?}: the apostrophe is the straight one");
            assert_eq!(arity(en), arity(it), "placeholders differ: {en:?} / {it:?}");
        }
    }
}
