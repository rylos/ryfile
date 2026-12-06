//! The files used lately, in the list every desktop shares: `recently-used.xbel` in the
//! user's data folder (the freedesktop Desktop Bookmark spec, which GTK's GtkRecentManager
//! and KDE's KRecentDocument both read and write). The file chooser shows them as its Recent
//! place and adds the files it answers with, the way a GTK dialog does.
//!
//! The file is XBEL: a `<bookmark href= added= modified= visited=>` for each file, with its
//! MIME type and the applications that used it (name, command, when, how many times) in an
//! `<info><metadata owner="http://freedesktop.org">` block. It is edited as text, bookmark by
//! bookmark: what another program wrote that ryfile does not know (titles, groups, KDE's own
//! metadata) is kept as it is, and only the bookmarks of the files added change.

use std::path::{Path, PathBuf};

/// The most bookmarks the file keeps; the oldest go first (GTK keeps about as many).
const MAX_ITEMS: usize = 1000;
/// Bookmarks not used for this long go when the file is written (GTK's
/// gtk-recent-files-max-age, 30 days by default).
const MAX_AGE: i64 = 30 * 86400;
/// The command saved with ryfile's use of a file: how to open it again.
const EXEC: &str = "'gio open %u'";

/// Where the list is: `$XDG_DATA_HOME/recently-used.xbel`.
pub fn file() -> PathBuf {
    crate::config::data_home().join("recently-used.xbel")
}

/// A file of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    /// when it was last used, seconds since 1970
    pub used: i64,
    pub mime: String,
}

/// One `<bookmark>` of the file, as written there, with what is read from it.
#[derive(Clone, Debug)]
struct Bookmark {
    href: String,
    /// the latest of its modified and visited dates (added when there is neither)
    used: Option<i64>,
    mime: String,
    raw: String,
}

/// The file cut into its parts: what comes before the first bookmark (the `<xbel>` opening
/// tag), the bookmarks, what follows the last one.
#[derive(Debug)]
struct Doc {
    head: String,
    marks: Vec<Bookmark>,
    tail: String,
}

/// Where the next `<bookmark` start tag is at or after `from` (not `<bookmark:…>`).
fn next_open(text: &str, from: usize) -> Option<usize> {
    let mut at = from;
    while let Some(i) = text[at..].find("<bookmark") {
        let start = at + i;
        let after = text[start + 9..].chars().next();
        if after.is_some_and(|c| c.is_whitespace() || c == '>' || c == '/') {
            return Some(start);
        }
        at = start + 9;
    }
    None
}

/// The text of a start tag, `<bookmark …>`, from its `<` to its `>`.
fn start_tag(raw: &str) -> &str {
    &raw[..raw.find('>').map(|i| i + 1).unwrap_or(raw.len())]
}

/// An attribute of a tag, unescaped.
fn attr(tag: &str, name: &str) -> Option<String> {
    let mut at = 0;
    while let Some(i) = tag[at..].find(name) {
        let start = at + i;
        let before = tag[..start].chars().next_back();
        let rest = tag[start + name.len()..].trim_start();
        if before.is_some_and(char::is_whitespace)
            && let Some(rest) = rest.strip_prefix('=')
        {
            let rest = rest.trim_start();
            let q = rest.chars().next()?;
            if q == '"' || q == '\'' {
                let end = rest[1..].find(q)?;
                return Some(unescape(&rest[1..1 + end]));
            }
        }
        at = start + name.len();
    }
    None
}

/// XML's escapes and character references, undone.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';') else { break };
        let ent = &rest[1..end];
        let c = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match c {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Text made safe for an attribute in double or single quotes.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Days since 1970-01-01 of a date of the proleptic Gregorian calendar.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The date of a day counted from 1970-01-01: year, month, day.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { yoe + era * 400 + 1 } else { yoe + era * 400 }, m, d)
}

/// A time as the file writes it, in UTC with microseconds: `2026-12-06T09:30:00.000000Z`.
fn iso(t: i64) -> String {
    let (y, mo, d) = civil_from_days(t.div_euclid(86400));
    let s = t.rem_euclid(86400);
    format!("{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}.000000Z", s / 3600, s / 60 % 60, s % 60)
}

/// A time of the file: ISO 8601, `Z` or an offset, with or without the fraction of a second
/// (older files and other programs write it either way).
fn parse_iso(s: &str) -> Option<i64> {
    let s = s.trim();
    let num = |a: usize, b: usize| s.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d) = (num(0, 4)?, num(5, 7)?, num(8, 10)?);
    if s.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let (h, mi, sec) = (num(11, 13)?, num(14, 16)?, num(17, 19)?);
    let mut rest = &s[19..];
    if let Some(frac) = rest.strip_prefix('.') {
        rest = frac.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest {
        "" | "Z" => 0,
        o => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            let o = o.get(1..)?.replace(':', "");
            let (oh, om) = (o.get(0..2)?.parse::<i64>().ok()?, o.get(2..4).and_then(|m| m.parse::<i64>().ok()).unwrap_or(0));
            sign * (oh * 3600 + om * 60)
        }
    };
    Some(days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + sec - offset)
}

impl Bookmark {
    fn read(raw: String) -> Bookmark {
        let tag = start_tag(&raw);
        let href = attr(tag, "href").unwrap_or_default();
        let date = |n: &str| attr(tag, n).and_then(|v| parse_iso(&v));
        let used = date("modified").max(date("visited")).or_else(|| date("added"));
        let mime = raw.find("<mime:mime-type").and_then(|i| attr(start_tag(&raw[i..]), "type")).unwrap_or_default();
        Bookmark { href, used, mime, raw }
    }

    /// A new bookmark, as GTK writes one.
    fn new(href: &str, mime: &str, app: &str, now: i64) -> Bookmark {
        let t = iso(now);
        let raw = format!(
            "<bookmark href=\"{}\" added=\"{t}\" modified=\"{t}\" visited=\"{t}\">\n    <info>\n      <metadata owner=\"http://freedesktop.org\">\n        <mime:mime-type type=\"{}\"/>\n        <bookmark:applications>\n          {}\n        </bookmark:applications>\n      </metadata>\n    </info>\n  </bookmark>",
            escape(href),
            escape(mime),
            app_tag(app, now, 1)
        );
        Bookmark { href: href.to_string(), used: Some(now), mime: mime.to_string(), raw }
    }

    /// Used again now by `app`: its dates and the application's entry brought up to date,
    /// the rest of it as it was.
    fn touch(&mut self, mime: &str, app: &str, now: i64) {
        let Some(apps_end) = self.raw.find("</bookmark:applications>") else {
            // no list of applications to add to: written anew
            let added = attr(start_tag(&self.raw), "added").unwrap_or_else(|| iso(now));
            *self = Bookmark::new(&self.href, if self.mime.is_empty() { mime } else { &self.mime }, app, now);
            self.raw = self.raw.replacen(&format!("added=\"{}\"", iso(now)), &format!("added=\"{}\"", escape(&added)), 1);
            return;
        };
        // the application's own entry, if it has one
        let mut count = 0u64;
        let mut at = 0;
        let mut found: Option<(usize, usize)> = None;
        while let Some(i) = self.raw[at..apps_end].find("<bookmark:application ") {
            let start = at + i;
            let end = self.raw[start..].find('>').map(|e| start + e + 1).unwrap_or(apps_end);
            let tag = &self.raw[start..end];
            if attr(tag, "name").as_deref() == Some(app) {
                count = attr(tag, "count").and_then(|c| c.parse().ok()).unwrap_or(0);
                found = Some((start, end));
                break;
            }
            at = end;
        }
        let entry = app_tag(app, now, count + 1);
        match found {
            Some((s, e)) => self.raw.replace_range(s..e, &entry),
            None => {
                // before the closing tag, indented as the entries GTK writes
                let line_start = self.raw[..apps_end].rfind('\n').map(|i| i + 1).unwrap_or(apps_end);
                let indent = &self.raw[line_start..apps_end];
                let insert = if indent.trim().is_empty() { format!("  {entry}\n{indent}") } else { format!("{entry}\n") };
                self.raw.insert_str(apps_end, &insert);
            }
        }
        let t = iso(now);
        set_attr(&mut self.raw, "modified", &t);
        set_attr(&mut self.raw, "visited", &t);
        self.used = Some(now);
    }
}

/// An application's use of a file: `<bookmark:application name= exec= modified= count=/>`.
fn app_tag(app: &str, now: i64, count: u64) -> String {
    format!("<bookmark:application name=\"{}\" exec=\"{}\" modified=\"{}\" count=\"{count}\"/>", escape(app), escape(EXEC), iso(now))
}

/// An attribute of the bookmark's start tag set to `value`: replaced where it is, added at
/// the end of the tag otherwise.
fn set_attr(raw: &mut String, name: &str, value: &str) {
    let tag_end = start_tag(raw).len();
    let tag = &raw[..tag_end];
    let pat = format!(" {name}=\"");
    if let Some(i) = tag.find(&pat) {
        let vstart = i + pat.len();
        if let Some(len) = tag[vstart..].find('"') {
            raw.replace_range(vstart..vstart + len, &escape(value));
            return;
        }
    }
    let close = if tag.ends_with("/>") { tag_end - 2 } else { tag_end - 1 };
    raw.insert_str(close, &format!(" {name}=\"{}\"", escape(value)));
}

/// A new file: the XBEL root with the two namespaces the bookmarks use.
const EMPTY: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xbel version=\"1.0\"\n      xmlns:bookmark=\"http://www.freedesktop.org/standards/desktop-bookmarks\"\n      xmlns:mime=\"http://www.freedesktop.org/standards/shared-mime-info\"\n>\n</xbel>\n";

impl Doc {
    /// The file's text cut up; None when it is not an XBEL file (left alone then).
    fn parse(text: &str) -> Option<Doc> {
        let root = text.find("<xbel")?;
        let mut marks = Vec::new();
        let mut at = root;
        let mut head_end = None;
        let mut tail_start = text[root..].find('>').map(|i| root + i + 1)?;
        while let Some(start) = next_open(text, at) {
            let tag_end = text[start..].find('>').map(|i| start + i + 1)?;
            let end =
                if text[start..tag_end].ends_with("/>") { tag_end } else { text[tag_end..].find("</bookmark>").map(|i| tag_end + i + "</bookmark>".len())? };
            head_end.get_or_insert(start);
            marks.push(Bookmark::read(text[start..end].to_string()));
            tail_start = end;
            at = end;
        }
        let head_end = head_end.unwrap_or(tail_start);
        let mut head = text[..head_end].trim_end().to_string();
        head.push('\n');
        let tail = text[tail_start..].trim_start().to_string();
        let tail = if tail.contains("</xbel>") { tail } else { "</xbel>\n".to_string() };
        Some(Doc { head: with_namespaces(&head), marks, tail })
    }

    fn render(&self) -> String {
        let mut out = self.head.clone();
        for m in &self.marks {
            out.push_str("  ");
            out.push_str(&m.raw);
            out.push('\n');
        }
        out.push_str(&self.tail);
        out
    }

    /// Files used now by `app`: (URI, MIME type) each. The oldest bookmarks then go, past
    /// [`MAX_AGE`] or beyond [`MAX_ITEMS`].
    fn add(&mut self, files: &[(String, String)], app: &str, now: i64) {
        for (href, mime) in files {
            match self.marks.iter_mut().find(|m| m.href == *href) {
                Some(m) => m.touch(mime, app, now),
                None => self.marks.push(Bookmark::new(href, mime, app, now)),
            }
        }
        // a bookmark without a date it can be read by stays: it is not known to be old
        self.marks.retain(|m| m.used.is_none_or(|t| now - t <= MAX_AGE));
        if self.marks.len() > MAX_ITEMS {
            let mut by_age: Vec<(i64, usize)> = self.marks.iter().enumerate().map(|(i, m)| (m.used.unwrap_or(i64::MAX), i)).collect();
            by_age.sort();
            let drop: std::collections::HashSet<usize> = by_age.iter().take(self.marks.len() - MAX_ITEMS).map(|(_, i)| *i).collect();
            let mut i = 0;
            self.marks.retain(|_| {
                i += 1;
                !drop.contains(&(i - 1))
            });
        }
    }
}

/// The `<xbel>` start tag with the bookmark and mime namespaces declared, which a file
/// written by another program may lack: the bookmarks added use both prefixes.
fn with_namespaces(head: &str) -> String {
    let Some(root) = head.find("<xbel") else { return head.to_string() };
    let Some(close) = head[root..].find('>').map(|i| root + i) else { return head.to_string() };
    let mut out = head.to_string();
    let mut insert = String::new();
    if !head[root..close].contains("xmlns:bookmark=") {
        insert.push_str(" xmlns:bookmark=\"http://www.freedesktop.org/standards/desktop-bookmarks\"");
    }
    if !head[root..close].contains("xmlns:mime=") {
        insert.push_str(" xmlns:mime=\"http://www.freedesktop.org/standards/shared-mime-info\"");
    }
    // an empty `<xbel/>` opens instead: the bookmarks go inside it
    let at = if head[..close].ends_with('/') { close - 1 } else { close };
    out.replace_range(at..close, &insert);
    out
}

/// A file:// URI's path on this computer; None for another scheme or host.
fn local_path(href: &str) -> Option<PathBuf> {
    let rest = href.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let host = &rest[..rest.len() - path.len()];
    if !host.is_empty() && host != "localhost" {
        return None;
    }
    Some(crate::fsx::percent_decode_path(path))
}

/// The files of a list's text that are here, newest first, each once.
fn items_of(text: &str) -> Vec<Item> {
    let Some(doc) = Doc::parse(text) else { return Vec::new() };
    let mut out: Vec<Item> = Vec::new();
    for m in doc.marks {
        let Some(path) = local_path(&m.href) else { continue };
        if !path.is_file() || out.iter().any(|i| i.path == path) {
            continue;
        }
        out.push(Item { path, used: m.used.unwrap_or(0), mime: m.mime });
    }
    out.sort_by_key(|i| std::cmp::Reverse(i.used));
    out
}

/// The files used lately that are still on this computer, newest first.
pub fn list() -> Vec<Item> {
    std::fs::read_to_string(file()).map(|t| items_of(&t)).unwrap_or_default()
}

/// The text of the list with `files` used now by `app`.
fn added(text: Option<&str>, files: &[(String, String)], app: &str, now: i64) -> Option<String> {
    let mut doc = Doc::parse(text.unwrap_or(EMPTY))?;
    doc.add(files, app, now);
    Some(doc.render())
}

/// Files the chooser answered with, added to the list as used by `app` (the application's
/// id, "ryfile" when it has none). Written to a file beside it and renamed over it, so that
/// a reader never sees half of it; a file that is not XBEL is left alone.
pub fn add(paths: &[PathBuf], app: &str) -> std::io::Result<()> {
    // a file to save is not there yet: its type is the one its name tells
    let mime = |p: &Path| {
        if p.is_file() {
            crate::open::mime_of(p, false)
        } else {
            crate::open::mime_by_name(&p.file_name().unwrap_or_default().to_string_lossy()).unwrap_or_else(|| "application/octet-stream".into())
        }
    };
    let files: Vec<(String, String)> = paths.iter().filter(|p| !p.is_dir()).map(|p| (crate::fsx::file_uri(p), mime(p))).collect();
    if files.is_empty() {
        return Ok(());
    }
    let app = if app.trim().is_empty() { "ryfile" } else { app };
    let path = file();
    let old = match std::fs::read_to_string(&path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let Some(text) = added(old.as_deref(), &files, app, crate::fsx::now()) else {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "not an XBEL file"));
    };
    write_atomic(&path, text.as_bytes())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".recently-used.xbel.{}.tmp", std::process::id()));
    let res = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xbel version="1.0"
      xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks"
      xmlns:mime="http://www.freedesktop.org/standards/shared-mime-info"
>
  <bookmark href="file:///tmp/A%20B.txt" added="2026-12-01T10:00:00.123456Z" modified="2026-12-01T10:00:00.123456Z" visited="2026-12-01T10:00:00Z">
    <title>Keep me</title>
    <info>
      <metadata owner="http://freedesktop.org">
        <mime:mime-type type="text/plain"/>
        <bookmark:groups>
          <bookmark:group>Office</bookmark:group>
        </bookmark:groups>
        <bookmark:applications>
          <bookmark:application name="gedit" exec="&apos;gedit %u&apos;" modified="2026-12-01T10:00:00Z" count="2"/>
        </bookmark:applications>
      </metadata>
    </info>
  </bookmark>
  <bookmark href="sftp://host/x.png" added="2026-12-02T10:00:00Z" modified="2026-12-02T10:00:00Z" visited="2026-12-02T10:00:00Z">
    <info>
      <metadata owner="http://freedesktop.org">
        <mime:mime-type type="image/png"/>
        <bookmark:applications>
          <bookmark:application name="eog" exec="&apos;eog %u&apos;" modified="2026-12-02T10:00:00Z" count="1"/>
        </bookmark:applications>
      </metadata>
    </info>
  </bookmark>
</xbel>
"#;

    fn now() -> i64 {
        parse_iso("2026-12-06T09:00:00Z").unwrap()
    }

    #[test]
    fn dates() {
        let t = parse_iso("2026-12-06T09:30:05.000123Z").unwrap();
        assert_eq!(iso(t), "2026-12-06T09:30:05.000000Z");
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso("2026-12-06T10:30:05+01:00"), Some(t));
        assert_eq!(parse_iso("2000-02-29T00:00:00Z").map(iso), Some("2000-02-29T00:00:00.000000Z".into()));
        assert!(parse_iso("yesterday").is_none());
    }

    #[test]
    fn reads_the_list() {
        let doc = Doc::parse(SAMPLE).unwrap();
        assert_eq!(doc.marks.len(), 2);
        assert_eq!(doc.marks[0].href, "file:///tmp/A%20B.txt");
        assert_eq!(doc.marks[0].mime, "text/plain");
        assert_eq!(doc.marks[1].used, parse_iso("2026-12-02T10:00:00Z"));
        assert_eq!(local_path(&doc.marks[0].href), Some(PathBuf::from("/tmp/A B.txt")));
        assert_eq!(local_path("file://localhost/etc/hosts"), Some(PathBuf::from("/etc/hosts")));
        assert_eq!(local_path("file://other/etc/hosts"), None);
        // the text comes back as it was
        assert_eq!(doc.render(), SAMPLE);
        assert_eq!(unescape("&apos;a &amp; b&apos; &#x41;&#66;"), "'a & b' AB");
    }

    #[test]
    fn existing_files_newest_first() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("old.txt"), tmp.path().join("new file.txt"));
        std::fs::write(&a, "x").unwrap();
        std::fs::write(&b, "x").unwrap();
        let text = added(None, &[(crate::fsx::file_uri(&a), "text/plain".into())], "app", now() - 100).unwrap();
        let text = added(Some(&text), &[(crate::fsx::file_uri(&b), "text/plain".into())], "app", now()).unwrap();
        let text = added(Some(&text), &[("file:///nowhere/gone.txt".into(), "text/plain".into())], "app", now()).unwrap();
        let items = items_of(&text);
        assert_eq!(items.iter().map(|i| i.path.clone()).collect::<Vec<_>>(), vec![b, a]);
    }

    #[test]
    fn adds_and_round_trips() {
        let files = vec![("file:///tmp/A%20B.txt".to_string(), "text/plain".to_string()), ("file:///tmp/new&.png".to_string(), "image/png".to_string())];
        let text = added(Some(SAMPLE), &files, "org.example.App", now()).unwrap();
        let doc = Doc::parse(&text).unwrap();
        assert_eq!(doc.marks.len(), 3);
        // the old bookmark keeps its title, group and gedit; ryfile's use is added beside it
        let a = &doc.marks[0].raw;
        assert!(a.contains("<title>Keep me</title>") && a.contains("<bookmark:group>Office</bookmark:group>"));
        assert!(a.contains("name=\"gedit\"") && a.contains("count=\"2\""));
        assert!(a.contains(
            "<bookmark:application name=\"org.example.App\" exec=\"&apos;gio open %u&apos;\" modified=\"2026-12-06T09:00:00.000000Z\" count=\"1\"/>"
        ));
        assert!(a.contains("added=\"2026-12-01T10:00:00.123456Z\""));
        assert!(start_tag(a).contains("modified=\"2026-12-06T09:00:00.000000Z\"") && start_tag(a).contains("visited=\"2026-12-06T09:00:00.000000Z\""));
        assert_eq!(doc.marks[0].used, Some(now()));
        // the new one, escaped
        assert_eq!(doc.marks[2].href, "file:///tmp/new&.png");
        assert!(doc.marks[2].raw.contains("href=\"file:///tmp/new&amp;.png\""));
        assert_eq!(doc.marks[2].mime, "image/png");
        // used again: the count goes up, nothing is added twice
        let again = added(Some(&text), &files[..1], "org.example.App", now() + 5).unwrap();
        let doc2 = Doc::parse(&again).unwrap();
        assert_eq!(doc2.marks.len(), 3);
        assert_eq!(doc2.marks[0].raw.matches("org.example.App").count(), 1);
        assert!(doc2.marks[0].raw.contains("count=\"2\"/>"));
        // a parse of what was written gives it back unchanged
        assert_eq!(Doc::parse(&again).unwrap().render(), again);
        // the elements balance: each bookmark opened is closed
        assert_eq!(again.matches("<bookmark ").count(), again.matches("</bookmark>").count());
        assert_eq!(again.matches("<bookmark:applications>").count(), again.matches("</bookmark:applications>").count());
    }

    #[test]
    fn caps_and_namespaces() {
        // a month later the old bookmarks go
        let late = now() + 40 * 86400;
        let text = added(Some(SAMPLE), &[("file:///tmp/x.txt".into(), "text/plain".into())], "ryfile", late).unwrap();
        let doc = Doc::parse(&text).unwrap();
        assert_eq!(doc.marks.len(), 1);
        assert_eq!(doc.marks[0].href, "file:///tmp/x.txt");
        // never more than MAX_ITEMS
        let many: Vec<(String, String)> = (0..MAX_ITEMS + 20).map(|i| (format!("file:///tmp/{i}"), "text/plain".into())).collect();
        let text = added(None, &many, "ryfile", now()).unwrap();
        assert_eq!(Doc::parse(&text).unwrap().marks.len(), MAX_ITEMS);
        // a file without the namespaces gets them; one that is not XBEL is left alone
        let bare = "<?xml version=\"1.0\"?>\n<xbel version=\"1.0\">\n</xbel>\n";
        let text = added(Some(bare), &[("file:///tmp/x.txt".into(), "text/plain".into())], "ryfile", now()).unwrap();
        assert!(text.contains("xmlns:bookmark=") && text.contains("xmlns:mime="));
        assert!(text.trim_end().ends_with("</xbel>"));
        assert!(added(Some("garbage"), &[("file:///x".into(), "text/plain".into())], "ryfile", now()).is_none());
    }
}
