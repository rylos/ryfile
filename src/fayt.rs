//! Commands in the filter box, after Directory Opus's find-as-you-type field: what the box
//! does follows the first character typed. `>` runs a shell command in the folder, `]`
//! jumps to a folder (favorites, folders seen lately, subfolders), `/pattern/` filters with
//! a regular expression, `=` is a small calculator, `tag:name` keeps the items with that
//! tag (marks.rs); a text with `*` or `?` is a glob, any other text the usual fuzzy match.

use std::path::{Path, PathBuf};

use crate::fsx;

/// What the text of the filter box asks for. Every prefix is told apart here, and only here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FilterMode<'a> {
    /// nothing typed (or only spaces)
    Empty,
    /// the usual fuzzy match of the names
    Plain(&'a str),
    /// `*.mkv`: a glob on the whole name
    Glob(&'a str),
    /// `/pattern/`: a regular expression, case-insensitive
    Regex(&'a str),
    /// `>command`: a shell command run in the folder
    Command(&'a str),
    /// `]name`: a folder to go to
    Jump(&'a str),
    /// `=1+2`: a sum worked out
    Calc(&'a str),
    /// `tag:red holiday`: the items with a tag starting so (more `tag:` words, all of
    /// them), the other words filtering the names as above
    Tag(&'a str),
}

impl<'a> FilterMode<'a> {
    pub fn parse(text: &'a str) -> Self {
        let t = text.trim_start();
        if let Some(r) = t.strip_prefix('>') {
            return Self::Command(r.trim());
        }
        if let Some(r) = t.strip_prefix(']') {
            return Self::Jump(r.trim());
        }
        if let Some(r) = t.strip_prefix('=') {
            return Self::Calc(r.trim());
        }
        if let Some(r) = t.strip_prefix('/') {
            // the closing slash may be left out
            let r = r.trim_end();
            return Self::Regex(r.strip_suffix('/').unwrap_or(r));
        }
        let t = t.trim();
        if t.starts_with("tag:") {
            return Self::Tag(t);
        }
        if t.is_empty() {
            Self::Empty
        } else if t.contains('*') || t.contains('?') {
            Self::Glob(t)
        } else {
            Self::Plain(t)
        }
    }

    /// Whether the text narrows the list (a command leaves it whole).
    pub fn filters(&self) -> bool {
        matches!(self, Self::Plain(_) | Self::Glob(_) | Self::Regex(_) | Self::Tag(_))
    }

    /// Whether the search of the subfolders looks for the text (names and globs).
    pub fn searches(&self) -> bool {
        matches!(self, Self::Plain(_) | Self::Glob(_))
    }
}

/// The names a filter lets through, made once for a whole listing.
pub enum Matcher {
    All,
    Fuzzy(String),
    Glob(String),
    Regex(regex::Regex),
    /// a regular expression that does not compile: nothing hidden
    Bad,
    /// the tags asked for (lowercase), and what the rest of the text asks of the names
    Tag(Vec<String>, Box<Matcher>),
}

impl Matcher {
    pub fn new(text: &str) -> Self {
        match FilterMode::parse(text) {
            FilterMode::Plain(t) => Self::Fuzzy(t.to_string()),
            FilterMode::Glob(t) => Self::Glob(t.to_string()),
            FilterMode::Regex("") => Self::All,
            FilterMode::Regex(r) => regex::RegexBuilder::new(r).case_insensitive(true).build().map_or(Self::Bad, Self::Regex),
            FilterMode::Tag(t) => {
                let (tags, rest): (Vec<&str>, Vec<&str>) = t.split_whitespace().partition(|w| w.starts_with("tag:"));
                let tags = tags.iter().map(|w| w["tag:".len()..].to_lowercase()).collect();
                Self::Tag(tags, Box::new(Self::new(&rest.join(" "))))
            }
            _ => Self::All,
        }
    }

    /// Whether it hides nothing.
    pub fn is_all(&self) -> bool {
        matches!(self, Self::All | Self::Bad)
    }

    pub fn matches(&self, name: &str) -> bool {
        match self {
            Self::All | Self::Bad => true,
            Self::Fuzzy(q) => fsx::fuzzy_score(q, name).is_some(),
            Self::Glob(g) => fsx::glob_match(g, name),
            Self::Regex(r) => r.is_match(name),
            Self::Tag(_, rest) => rest.matches(name),
        }
    }

    /// `matches` for an item of the list: its tags too.
    pub fn matches_entry(&self, e: &fsx::Entry) -> bool {
        match self {
            Self::Tag(tags, rest) => {
                // `tag:` alone: any tag
                let has = |t: &String| e.marks.as_ref().is_some_and(|m| !m.tags.is_empty() && m.tags.iter().any(|x| x.to_lowercase().starts_with(t.as_str())));
                tags.iter().all(has) && rest.matches(&e.name)
            }
            m => m.matches(&e.name),
        }
    }
}

/// Whether the text is a regular expression that does not compile (the box turns red).
pub fn bad_regex(text: &str) -> bool {
    matches!(Matcher::new(text), Matcher::Bad)
}

// ---- the calculator ----

/// Works out `+ - * /`, parentheses and decimals (a comma is a decimal point too).
pub fn calc(expr: &str) -> Option<f64> {
    let toks: Vec<char> = expr.chars().filter(|c| !c.is_whitespace()).collect();
    let mut p = Calc { toks, at: 0 };
    let v = p.sum()?;
    (p.at == p.toks.len() && v.is_finite()).then_some(v)
}

/// A result as it is copied: whole numbers without decimals, the others without the
/// trailing zeros.
pub fn show_number(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    let s = format!("{v:.10}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// A recursive-descent parser: sum = product (± product)*, product = factor (×÷ factor)*,
/// factor = ±factor | number | (sum).
struct Calc {
    toks: Vec<char>,
    at: usize,
}

impl Calc {
    fn peek(&self) -> Option<char> {
        self.toks.get(self.at).copied()
    }

    fn sum(&mut self) -> Option<f64> {
        let mut v = self.product()?;
        while let Some(c @ ('+' | '-')) = self.peek() {
            self.at += 1;
            let r = self.product()?;
            v = if c == '+' { v + r } else { v - r };
        }
        Some(v)
    }

    fn product(&mut self) -> Option<f64> {
        let mut v = self.factor()?;
        while let Some(c @ ('*' | '/' | 'x' | '×' | '÷')) = self.peek() {
            self.at += 1;
            let r = self.factor()?;
            if c == '/' || c == '÷' {
                if r == 0.0 {
                    return None;
                }
                v /= r;
            } else {
                v *= r;
            }
        }
        Some(v)
    }

    fn factor(&mut self) -> Option<f64> {
        match self.peek()? {
            '-' => {
                self.at += 1;
                Some(-self.factor()?)
            }
            '+' => {
                self.at += 1;
                self.factor()
            }
            '(' => {
                self.at += 1;
                let v = self.sum()?;
                if self.peek() != Some(')') {
                    return None;
                }
                self.at += 1;
                Some(v)
            }
            c if c.is_ascii_digit() || c == '.' || c == ',' => {
                let start = self.at;
                while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.' || c == ',') {
                    self.at += 1;
                }
                let s: String = self.toks[start..self.at].iter().map(|&c| if c == ',' { '.' } else { c }).collect();
                s.parse().ok()
            }
            _ => None,
        }
    }
}

// ---- the folders to jump to ----

/// Where a folder offered by `]` comes from: favorites first, then the folders seen
/// lately, then the subfolders of the one shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Favorite,
    Recent,
    Subfolder,
}

/// The most folders the list under the box shows.
pub const JUMP_MAX: usize = 10;

/// The folders that match `query`, best first: a match in the folder's name before one in
/// its path, favorites before recent folders before subfolders; each folder once.
pub fn jump_matches(query: &str, cands: &[(PathBuf, Source)]) -> Vec<(PathBuf, Source)> {
    let mut scored: Vec<(i32, usize, &PathBuf, Source)> = Vec::new();
    for (i, (p, src)) in cands.iter().enumerate() {
        if scored.iter().any(|(_, _, q, _)| *q == p) {
            continue;
        }
        let bonus = match src {
            Source::Favorite => 300,
            Source::Recent => 200,
            Source::Subfolder => 100,
        };
        let score = if query.is_empty() {
            Some(0)
        } else {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
            fsx::fuzzy_score(query, &name).map(|s| s + 100_000).or_else(|| fsx::fuzzy_score(query, &p.to_string_lossy()))
        };
        if let Some(s) = score {
            scored.push((s + bonus, i, p, *src));
        }
    }
    // the same score keeps the order given
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().take(JUMP_MAX).map(|(_, _, p, s)| (p.clone(), s)).collect()
}

// ---- running a command ----

/// The argv that runs `cmd` in a terminal and leaves a shell there once it ends.
pub fn terminal_argv(cmd: &str) -> Vec<String> {
    vec!["sh".into(), "-c".into(), format!("{cmd}; exec \"${{SHELL:-sh}}\"")]
}

/// Runs `cmd` through the shell in `dir`, without a window; its exit status, or why it
/// could not start.
pub fn run_silently(cmd: &str, dir: &Path) -> Result<std::process::ExitStatus, String> {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes() {
        use FilterMode::*;
        assert_eq!(FilterMode::parse(""), Empty);
        assert_eq!(FilterMode::parse("  "), Empty);
        assert_eq!(FilterMode::parse("photo"), Plain("photo"));
        assert_eq!(FilterMode::parse("*.mkv"), Glob("*.mkv"));
        assert_eq!(FilterMode::parse("img_??"), Glob("img_??"));
        assert_eq!(FilterMode::parse("> ls -l "), Command("ls -l"));
        assert_eq!(FilterMode::parse("]docs"), Jump("docs"));
        assert_eq!(FilterMode::parse("=1+2"), Calc("1+2"));
        assert_eq!(FilterMode::parse("/^a.*b$/"), Regex("^a.*b$"));
        assert_eq!(FilterMode::parse("/^a"), Regex("^a"));
        assert_eq!(FilterMode::parse("/"), Regex(""));
        assert!(Plain("x").filters() && Regex("x").filters() && !Command("x").filters() && !Calc("1").filters());
        assert!(Glob("*").searches() && !Regex("x").searches() && !Jump("x").searches());
        assert_eq!(FilterMode::parse(" tag:red hol"), Tag("tag:red hol"));
        assert!(Tag("tag:").filters() && !Tag("tag:x").searches());
    }

    #[test]
    fn tags() {
        let mut e = fsx::Entry::read(Path::new("/")).unwrap();
        e.name = "Holiday photos".into();
        assert!(!Matcher::new("tag:").matches_entry(&e));
        assert!(Matcher::new("hol").matches_entry(&e));
        e.marks = Some(Box::new(crate::marks::Marks { tags: vec!["Red".into(), "Family".into()], ..Default::default() }));
        let m = |t: &str| Matcher::new(t).matches_entry(&e);
        assert!(m("tag:") && m("tag:red") && m("tag:fam hol") && m("tag:red tag:family") && m("tag:red *photos"));
        assert!(!m("tag:blue") && !m("tag:red xyz") && !m("tag:red tag:blue"));
    }

    #[test]
    fn matching() {
        let m = Matcher::new("*.mkv");
        assert!(m.matches("Film.MKV") && !m.matches("film.mkv.part"));
        let m = Matcher::new("/^img_\\d+\\.jpg$/");
        assert!(m.matches("IMG_0012.jpg") && !m.matches("img_a.jpg"));
        let m = Matcher::new("/(unclosed");
        assert!(m.is_all() && m.matches("anything"));
        assert!(bad_regex("/(unclosed") && !bad_regex("/ok/") && !bad_regex("(plain"));
        assert!(Matcher::new("fbr").matches("foobar") && !Matcher::new("zz").matches("foobar"));
        assert!(Matcher::new("> rm -rf").is_all() && Matcher::new("]x").is_all() && Matcher::new("/").is_all());
    }

    #[test]
    fn calculator() {
        assert_eq!(calc("1+2*3"), Some(7.0));
        assert_eq!(calc("(1+2)*3"), Some(9.0));
        assert_eq!(calc(" 10 / 4 "), Some(2.5));
        assert_eq!(calc("-3 - -2"), Some(-1.0));
        assert_eq!(calc("2,5*2"), Some(5.0));
        assert_eq!(calc("8-3-2"), Some(3.0));
        assert_eq!(calc("16/4/2"), Some(2.0));
        assert_eq!(calc("1/0"), None);
        assert_eq!(calc("1+"), None);
        assert_eq!(calc("(1+2"), None);
        assert_eq!(calc("1..2"), None);
        assert_eq!(calc("abc"), None);
        assert_eq!(calc(""), None);
        assert_eq!(show_number(7.0), "7");
        assert_eq!(show_number(2.5), "2.5");
        assert_eq!(show_number(1.0 / 3.0), "0.3333333333");
        assert_eq!(show_number(-4.0), "-4");
    }

    #[test]
    fn jumping() {
        let c = vec![
            (PathBuf::from("/home/u/Projects"), Source::Subfolder),
            (PathBuf::from("/home/u/Documents"), Source::Recent),
            (PathBuf::from("/home/u/Docs"), Source::Favorite),
            (PathBuf::from("/home/u/Documents"), Source::Subfolder),
            (PathBuf::from("/srv/docs-old/x"), Source::Favorite),
        ];
        let got: Vec<PathBuf> = jump_matches("doc", &c).into_iter().map(|(p, _)| p).collect();
        // the names first, favorites before recent; a match only in the path last; once each
        assert_eq!(got, [PathBuf::from("/home/u/Docs"), PathBuf::from("/home/u/Documents"), PathBuf::from("/srv/docs-old/x")]);
        let all = jump_matches("", &c);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].1, Source::Favorite);
        assert!(jump_matches("zzz", &c).is_empty());
    }
}
