//! Batch rename (F2 with several items): a name mask with counters, dates and the files'
//! details (EXIF, tags), find and replace (plain or a regular expression), case, presets;
//! previewed, then applied in two phases so that swaps and chains (a→b, b→c) work.

use crate::fsx::{self, Entry};
use crate::i18n::{tr, trf};
use crate::media::Fields;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Case {
    Keep,
    Lower,
    Upper,
    Title,
}

/// The settings of a batch rename, the part a preset keeps.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    pub mask: String,
    pub find: String,
    pub replace: String,
    /// `find` is a regular expression, `replace` may use $1 and ${name}
    pub regex: bool,
    pub ignore_case: bool,
    pub case: Case,
    pub start: u64,
    pub step: u64,
    pub digits: usize,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            mask: "[N].[E]".into(),
            find: String::new(),
            replace: String::new(),
            regex: false,
            ignore_case: false,
            case: Case::Keep,
            start: 1,
            step: 1,
            digits: 2,
        }
    }
}

/// Settings saved under a name (config.toml, `rename_presets`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    pub opts: Opts,
}

/// The presets that come with ryfile (Directory Opus has its own): listed after the user's,
/// their names translated; they cannot be deleted.
pub fn builtin() -> Vec<Preset> {
    let p = |name: &str, f: &dyn Fn(&mut Opts)| {
        let mut opts = Opts::default();
        f(&mut opts);
        Preset { name: tr(name).to_string(), opts }
    };
    vec![
        p("Photos: date and time taken", &|o| o.mask = "[exif_date] [exif_time].[E]".into()),
        p("Photos: folder name and number", &|o| o.mask = "[P] [C].[E]".into()),
        p("Music: track - artist - title", &|o| o.mask = "[track] - [artist] - [title].[E]".into()),
        p("Date before the name", &|o| o.mask = "[D] [N].[E]".into()),
        p("Number before the name", &|o| o.mask = "[C] - [N].[E]".into()),
        p("Spaces to underscores", &|o| {
            o.find = " ".into();
            o.replace = "_".into();
        }),
        p("Underscores to spaces", &|o| {
            o.find = "_".into();
            o.replace = " ".into();
        }),
        p("Remove what is in brackets", &|o| {
            o.find = r"\s*[\(\[][^\)\]]*[\)\]]".into();
            o.regex = true;
        }),
        p("All lowercase", &|o| o.case = Case::Lower),
        p("Capitalised Words", &|o| o.case = Case::Title),
    ]
}

/// The tokens of the files' details, read on a thread when the mask has one.
pub const DETAILS: &[&str] = &["exif_date", "exif_time", "camera", "width", "height", "artist", "album", "title", "track"];

/// The new names and what is wrong with them.
pub struct Plan {
    pub names: Vec<String>,
    /// the items whose new name is invalid or taken
    pub bad: Vec<bool>,
    /// the first problem, which blocks the rename
    pub problem: Option<String>,
    /// the regular expression does not compile
    pub regex_error: Option<String>,
    /// the details of some files are still being read
    pub loading: bool,
}

/// A find compiled: its text, the regex and case flags, the expression or its error.
type Compiled = (String, bool, bool, Result<regex::Regex, String>);

pub struct BatchRename {
    pub dir: PathBuf,
    pub items: Vec<Entry>,
    pub opts: Opts,
    /// the preset chosen in the drop-down ("" none) and the name typed to save one
    pub preset: String,
    pub preset_name: String,
    /// each item's details, None while not read yet
    details: Arc<Mutex<Vec<Option<Fields>>>>,
    reading: bool,
    stop: Arc<AtomicBool>,
    /// the last compiled find: its pattern, regex and case flags, the result
    compiled: RefCell<Option<Compiled>>,
}

impl Drop for BatchRename {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl BatchRename {
    pub fn new(dir: PathBuf, items: Vec<Entry>) -> Self {
        let n = items.len();
        BatchRename {
            dir,
            items,
            opts: Opts::default(),
            preset: String::new(),
            preset_name: String::new(),
            details: Arc::new(Mutex::new(vec![None; n])),
            reading: false,
            stop: Arc::new(AtomicBool::new(false)),
            compiled: RefCell::new(None),
        }
    }

    /// Takes the settings of a preset.
    pub fn load(&mut self, p: &Preset) {
        self.opts = p.opts.clone();
        self.preset = p.name.clone();
        self.preset_name = p.name.clone();
    }

    fn wants_details(&self) -> bool {
        DETAILS.iter().any(|d| self.opts.mask.contains(&format!("[{d}]")))
    }

    /// Starts reading the files' details once the mask asks for them (one thread, stopped
    /// when the dialog closes). True while some are still missing.
    pub fn poll(&mut self) -> bool {
        if !self.wants_details() {
            return false;
        }
        if !self.reading {
            self.reading = true;
            let paths: Vec<(PathBuf, bool)> = self.items.iter().map(|e| (e.path.clone(), e.is_dir_like())).collect();
            let (details, stop) = (self.details.clone(), self.stop.clone());
            let _ = std::thread::Builder::new().name("ryfile-rename-details".into()).spawn(move || {
                for (i, (path, dir)) in paths.into_iter().enumerate() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let f = if dir { Fields::new() } else { crate::media::fields(&path) };
                    details.lock().unwrap()[i] = Some(f);
                }
            });
        }
        self.details.lock().unwrap().iter().any(Option::is_none)
    }

    /// The find of the settings, compiled (kept until it changes): None when empty, the
    /// error of an invalid regular expression.
    fn matcher(&self) -> Result<Option<regex::Regex>, String> {
        let o = &self.opts;
        if o.find.is_empty() {
            return Ok(None);
        }
        let mut c = self.compiled.borrow_mut();
        let fresh = matches!(&*c, Some((f, r, i, _)) if *f == o.find && *r == o.regex && *i == o.ignore_case);
        if !fresh {
            // plain text goes through the same engine, escaped
            let pat = if o.regex { o.find.clone() } else { regex::escape(&o.find) };
            let re = regex::RegexBuilder::new(&pat).case_insensitive(o.ignore_case).build().map_err(|e| {
                // the syntax error's last line says what is wrong; the lines above draw a caret
                let s = e.to_string();
                let why = s.lines().rev().find_map(|l| l.trim().strip_prefix("error:")).unwrap_or(&s).trim().to_string();
                trf("Invalid regular expression: {}", &[&why])
            });
            *c = Some((o.find.clone(), o.regex, o.ignore_case, re));
        }
        match &c.as_ref().unwrap().3 {
            Ok(re) => Ok(Some(re.clone())),
            Err(e) => Err(e.clone()),
        }
    }

    /// The new name of item `i`, the find compiled each time (the tests).
    #[cfg(test)]
    pub fn new_name(&self, i: usize) -> String {
        let re = self.matcher().ok().flatten();
        self.name_with(i, re.as_ref())
    }

    /// The new name of item `i`, `re` the find compiled. Mask tokens: [N] name, [N1-3] part of it, [E] extension,
    /// [C] or [n] counter, [D] or [date] date (YYYY-MM-DD), [T] or [time] time (HH-MM),
    /// [P] parent folder; the details of [`DETAILS`] (empty when the file has none).
    fn name_with(&self, i: usize, re: Option<&regex::Regex>) -> String {
        let o = &self.opts;
        let e = &self.items[i];
        let (stem, ext) = if e.is_dir_like() { (e.name.as_str(), "") } else { fsx::split_ext(&e.name) };
        let ext = ext.trim_start_matches('.');
        let lt = fsx::local_time(e.mtime);
        let counter = format!("{:0width$}", o.start + i as u64 * o.step, width = o.digits);
        let parent = self.dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let details = self.details.lock().unwrap();
        let mut out = String::new();
        let mut rest = o.mask.as_str();
        while let Some(open) = rest.find('[') {
            out.push_str(&rest[..open]);
            let Some(close) = rest[open..].find(']') else {
                out.push_str(&rest[open..]);
                rest = "";
                break;
            };
            let tok = &rest[open + 1..open + close];
            match tok {
                "N" => out.push_str(stem),
                "E" => out.push_str(ext),
                "C" | "n" => out.push_str(&counter),
                "D" | "date" => out.push_str(&format!("{}-{:02}-{:02}", lt.year, lt.month, lt.day)),
                "T" | "time" => out.push_str(&format!("{:02}-{:02}", lt.hour, lt.min)),
                "P" => out.push_str(&parent),
                t if DETAILS.contains(&t) => {
                    if let Some(v) = details[i].as_ref().and_then(|f| f.get(t)) {
                        // a tag may carry a slash or a NUL; neither goes in a name
                        out.extend(v.chars().map(|c| if c == '/' || c == '\0' { '-' } else { c }));
                    }
                }
                t if t.starts_with('N') && t[1..].contains('-') => {
                    let (a, b) = t[1..].split_once('-').unwrap_or(("1", ""));
                    let chars: Vec<char> = stem.chars().collect();
                    let a: usize = a.parse().unwrap_or(1).max(1);
                    let b: usize = if b.is_empty() { chars.len() } else { b.parse().unwrap_or(chars.len()) };
                    let b = b.min(chars.len());
                    if a <= b {
                        out.extend(&chars[a - 1..b]);
                    }
                }
                other => {
                    out.push('[');
                    out.push_str(other);
                    out.push(']');
                }
            }
            rest = &rest[open + close + 1..];
        }
        drop(details);
        out.push_str(rest);
        // no dangling dot when there is no extension
        if ext.is_empty() && out.ends_with('.') && o.mask.ends_with(".[E]") {
            out.pop();
        }
        if let Some(re) = re {
            out = if o.regex { re.replace_all(&out, o.replace.as_str()).into_owned() } else { re.replace_all(&out, regex::NoExpand(&o.replace)).into_owned() };
        }
        match o.case {
            Case::Keep => out,
            Case::Lower => out.to_lowercase(),
            Case::Upper => out.to_uppercase(),
            Case::Title => {
                let (s, x) = fsx::split_ext(&out);
                let mut t = String::new();
                let mut up = true;
                for c in s.chars() {
                    if up {
                        t.extend(c.to_uppercase());
                    } else {
                        t.extend(c.to_lowercase());
                    }
                    up = !c.is_alphanumeric();
                }
                t + x
            }
        }
    }

    /// The new names, the items whose name is invalid or taken (by another item or by a
    /// file outside the selection) and the first problem.
    pub fn plan(&self) -> Plan {
        let (re, regex_error) = match self.matcher() {
            Ok(re) => (re, None),
            Err(e) => (None, Some(e)),
        };
        let names: Vec<String> = (0..self.items.len()).map(|i| self.name_with(i, re.as_ref())).collect();
        let loading = self.wants_details() && self.details.lock().unwrap().iter().any(Option::is_none);
        let mut count = std::collections::HashMap::new();
        for n in &names {
            *count.entry(n.as_str()).or_insert(0) += 1;
        }
        let ours: std::collections::HashSet<&Path> = self.items.iter().map(|e| e.path.as_path()).collect();
        let mut bad = vec![false; names.len()];
        let mut problem = regex_error.clone();
        if problem.is_none() && loading {
            problem = Some(tr("Reading the files' details…").to_string());
        }
        for (i, n) in names.iter().enumerate() {
            let why = if n.is_empty() || n == "." || n == ".." || n.contains('/') || n.contains('\0') {
                Some(trf("“{}” is not a valid name", &[n]))
            } else if count[n.as_str()] > 1 {
                Some(trf("Two items would be called “{}”", &[n]))
            } else {
                let target = self.dir.join(n);
                (n != &self.items[i].name && fsx::rename_target_taken(&target) && !ours.contains(target.as_path())).then(|| trf("“{}” exists already", &[n]))
            };
            if let Some(why) = why {
                bad[i] = true;
                problem.get_or_insert(why);
            }
        }
        Plan { names, bad, problem, regex_error, loading }
    }

    /// Applies the renames; returns (from, to) of those done.
    pub fn apply(&self) -> Result<Vec<(PathBuf, PathBuf)>, String> {
        let plan = self.plan();
        if let Some(p) = plan.problem {
            return Err(p);
        }
        let pid = std::process::id();
        let mut parked: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::new();
        // phase 1: every item to a parking name
        for (i, (e, to)) in self.items.iter().zip(plan.names).enumerate() {
            if to == e.name {
                continue;
            }
            let park = self.dir.join(format!(".{}.ryfile-ren-{pid}-{i}", e.name));
            if let Err(err) = crate::vfs::rename(&e.path, &park) {
                // put back what was parked
                for (orig, p, _) in parked.into_iter().rev() {
                    let _ = crate::vfs::rename(&p, &orig);
                }
                return Err(format!("{}: {}", e.name, fsx::describe(&err)));
            }
            parked.push((e.path.clone(), park, self.dir.join(to)));
        }
        // phase 2: parking names to the new ones
        let mut done = Vec::new();
        let mut errors = Vec::new();
        for (orig, park, to) in parked {
            if let Err(e) = crate::vfs::rename(&park, &to) {
                // back to the old name only when nobody took it meanwhile; else it stays parked
                let name = orig.file_name().unwrap_or_default().to_string_lossy().into_owned();
                match crate::vfs::rename(&park, &orig) {
                    Ok(()) => errors.push(format!("{name}: {}", fsx::describe(&e))),
                    Err(_) => errors.push(trf("{}: {} — left as {}", &[&name, &fsx::describe(&e), &park.file_name().unwrap_or_default().to_string_lossy()])),
                }
                continue;
            }
            done.push((orig, to));
        }
        if errors.is_empty() {
            Ok(done)
        } else if done.is_empty() {
            Err(errors.join("; "))
        } else {
            Err(trf("Renamed {}, but: {}", &[&done.len(), &errors.join("; ")]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str, names: &[&str]) -> (PathBuf, BatchRename) {
        let base = std::env::temp_dir().join(format!("ryfile-ren-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        for n in names {
            std::fs::write(base.join(n), n).unwrap();
        }
        let items = names.iter().map(|n| Entry::read(&base.join(n)).unwrap()).collect();
        (base.clone(), BatchRename::new(base, items))
    }

    #[test]
    fn underscores_become_spaces() {
        let (base, mut r) = scratch("under", &["Dettaglio movimento_CAI_2026.pdf"]);
        let p = builtin().into_iter().find(|p| p.opts.find == "_").unwrap();
        r.load(&p);
        assert_eq!(r.plan().names, ["Dettaglio movimento CAI 2026.pdf"]);
        r.apply().unwrap();
        assert!(base.join("Dettaglio movimento CAI 2026.pdf").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_builtin_presets_compile() {
        for p in builtin() {
            if p.opts.regex {
                assert!(regex::Regex::new(&p.opts.find).is_ok(), "{}", p.name);
            }
            for tok in p.opts.mask.split('[').skip(1).filter_map(|t| t.split(']').next()) {
                assert!(["N", "E", "C", "D", "P"].contains(&tok) || DETAILS.contains(&tok), "{}: [{tok}]", p.name);
            }
        }
    }

    #[test]
    fn masks_and_swap() {
        let (base, mut r) = scratch("mask", &["a.txt", "b.txt"]);
        r.opts.mask = "photo_[C].[E]".into();
        assert_eq!(r.new_name(0), "photo_01.txt");
        r.opts.mask = "[N1-1]x.[E]".into();
        assert_eq!(r.new_name(1), "bx.txt");
        // a backwards range is empty, never a panic
        r.opts.mask = "[N3-1]-[N9-12].[E]".into();
        assert_eq!(r.new_name(0), "-.txt");
        // [n] is the counter too
        r.opts.mask = "[n]".into();
        r.opts.digits = 3;
        r.opts.start = 7;
        assert_eq!(r.new_name(1), "008");
        // swap a and b through the parking names
        r.opts.mask = "[N].[E]".into();
        r.opts.find = "a".into();
        r.opts.replace = "TMP".into();
        let done = r.apply().unwrap();
        assert_eq!(done.len(), 1);
        assert!(base.join("TMP.txt").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn regex_groups_and_case() {
        let (base, mut r) = scratch("regex", &["IMG_1234.JPG", "img_0042.jpg"]);
        r.opts.regex = true;
        r.opts.find = r"^img_(\d+)\.(?<ext>\w+)$".into();
        r.opts.replace = "photo-$1.${ext}".into();
        // case-sensitive: only the lower-case one matches
        assert_eq!(r.new_name(0), "IMG_1234.JPG");
        assert_eq!(r.new_name(1), "photo-0042.jpg");
        r.opts.ignore_case = true;
        assert_eq!(r.new_name(0), "photo-1234.JPG");
        // plain text: $ is literal, the case ignored when asked
        r.opts.regex = false;
        r.opts.find = "img".into();
        r.opts.replace = "$x".into();
        assert_eq!(r.new_name(0), "$x_1234.JPG");
        r.opts.ignore_case = false;
        assert_eq!(r.new_name(0), "IMG_1234.JPG");
        // an invalid expression blocks, the names stay as the mask makes them
        r.opts.regex = true;
        r.opts.find = "(unclosed".into();
        let plan = r.plan();
        assert!(plan.regex_error.as_deref().is_some_and(|e| e.contains("unclosed")), "{:?}", plan.regex_error);
        assert_eq!(plan.problem, plan.regex_error);
        assert_eq!(plan.names[1], "img_0042.jpg");
        assert!(r.apply().is_err());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn details_and_conflicts() {
        let (base, mut r) = scratch("details", &["a.mp3", "b.mp3", "c.mp3"]);
        std::fs::write(base.join("takena.mp3"), "x").unwrap();
        r.opts.mask = "[track] - [artist] - [title].[E]".into();
        // nothing read yet: loading blocks
        assert!(r.plan().loading);
        r.reading = true;
        {
            let mut d = r.details.lock().unwrap();
            let f = |t: &str, a: &str, n: &str| Some(Fields::from([("track", t.to_string()), ("artist", a.to_string()), ("title", n.to_string())]));
            d[0] = f("01", "AC/DC", "Thunder");
            d[1] = f("02", "Band", "Song");
            d[2] = f("02", "Band", "Song");
        }
        let plan = r.plan();
        assert!(!plan.loading);
        assert_eq!(plan.names[0], "01 - AC-DC - Thunder.mp3");
        assert_eq!(plan.bad, vec![false, true, true]);
        assert!(plan.problem.is_some());
        // a name outside the selection is taken too
        r.opts.mask = "[exif_date][N].[E]".into();
        r.details.lock().unwrap()[0] = Some(Fields::from([("exif_date", "taken".to_string())]));
        let plan = r.plan();
        assert_eq!(plan.names, vec!["takena.mp3", "b.mp3", "c.mp3"]);
        assert_eq!(plan.bad, vec![true, false, false]);
        // the details missing are empty
        r.opts.mask = "[width]x[height] [N].[E]".into();
        assert_eq!(r.new_name(1), "x b.mp3");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn presets_round_trip() {
        let p = Preset { name: "Photos".into(), opts: Opts { regex: true, find: r"(\d+)".into(), case: Case::Lower, ..Opts::default() } };
        let text = toml::to_string(&p).unwrap();
        assert_eq!(toml::from_str::<Preset>(&text).unwrap(), p);
    }
}
