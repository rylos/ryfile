//! What the transfer window says in words: what the job does, from where to where, what it is
//! doing right now and what comes after, and what slows it down or may stop it.

use crate::app::plural;
use crate::fsx;
use crate::i18n::{tr, trc, trf};
use crate::jobs::{Op, Progress, Spec, Status, Step};
use std::path::Path;

/// With no data moved for this long (ms), the window says so.
const STALL: f64 = 8000.0;

/// "Moving 1 item", "Copying 12 items": the operation, without names (they are under it).
pub fn title(spec: &Spec) -> String {
    let n = plural(spec.sources.len(), "item", "items");
    match &spec.op {
        Op::Copy => trf("Copying {}", &[&n]),
        Op::Move => trf("Moving {}", &[&n]),
        Op::Trash => trf("Moving {} to the trash", &[&n]),
        Op::Delete => trf("Deleting {}", &[&n]),
        Op::Compress { .. } => trf("Compressing {}", &[&n]),
        Op::Extract { .. } | Op::ExtractMembers => trf("Extracting {}", &[&n]),
        Op::Sync { .. } => trf("Synchronizing {}", &[&n]),
    }
}

/// The names of what is transferred, as many as may ever fit on a line.
pub fn names(spec: &Spec) -> String {
    let v: Vec<_> = spec.sources.iter().take(8).map(|s| s.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
    v.join(", ")
}

/// A job in a few words, for a row of the queue: the name, or how many items.
pub fn what(spec: &Spec) -> String {
    let what = if spec.sources.len() == 1 { names(spec) } else { plural(spec.sources.len(), "item", "items") };
    match &spec.op {
        // most of them are copies: only the others say what they are
        Op::Copy | Op::Move | Op::Sync { .. } => what,
        _ => title(spec).replacen(&plural(spec.sources.len(), "item", "items"), &what, 1),
    }
}

/// An end in a few words: the server and the last folder.
pub fn short_place(p: &Place) -> String {
    let last = p.path.rsplit('/').find(|x| !x.is_empty()).unwrap_or(&p.path);
    match &p.server {
        Some(s) => format!("{} › {last}", s.rsplit_once(" (").map_or(s.as_str(), |x| x.0)),
        None => last.to_owned(),
    }
}

/// A time that is only an estimate, without seconds past the first minute.
pub fn rough(ms: f64) -> String {
    let min = (ms / 60_000.0).round() as u64;
    match min {
        0 => crate::xferchart::duration(ms),
        1..=59 => trf("{} min", &[&min]),
        _ => trf("{} h {} min", &[&(min / 60), &format!("{:02}", min % 60)]),
    }
}

/// The errors as a list to keep: a text to read, or a table (CSV).
pub fn errors_text(p: &Progress, csv: bool) -> String {
    let mut out = String::new();
    if csv {
        out.push_str(&format!("{},{}\r\n", tr("Path"), tr("Error")));
    }
    for (path, e) in &p.errors {
        let path = crate::vfs::display(path);
        if csv {
            let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
            out.push_str(&format!("{},{}\r\n", q(&path), q(e)));
        } else {
            out.push_str(&format!("{path}\n    {e}\n"));
        }
    }
    out
}

/// Writes the errors in the downloads folder, under a name of its own.
pub fn export_errors(p: &Progress, csv: bool) -> std::io::Result<std::path::PathBuf> {
    let dir = crate::config::user_dirs().into_iter().map(|d| d.1).find(|d| d.ends_with("Downloads") || d.ends_with("Scaricati")).unwrap_or_else(fsx::home);
    let t = fsx::local_time(fsx::now());
    let name = format!("ryfile-{}-{:04}-{:02}-{:02}.{}", tr("errors"), t.year, t.month, t.day, if csv { "csv" } else { "txt" });
    let path = fsx::unique_name(&dir, &name);
    std::fs::write(&path, errors_text(p, csv))?;
    Ok(path)
}

/// An end of the transfer.
pub struct Place {
    /// the server with its protocol ("docker (SFTP)"), none on this computer
    pub server: Option<String>,
    pub path: String,
    /// the whole address, for the tooltip
    pub full: String,
}

fn place(path: &Path) -> Place {
    let full = crate::vfs::display(path);
    let Some((id, parts)) = crate::vfs::split(path) else {
        return Place { server: None, path: fsx::tilde(path), full };
    };
    use crate::conns::Kind;
    let server = match crate::vfs::connection(&id) {
        Some(c) => match c.kind {
            Kind::Smb => format!("{} (SMB)", c.name),
            Kind::Sftp => format!("{} (SFTP)", c.name),
            Kind::Mtp => c.name,
        },
        None => id,
    };
    Place { server: Some(server), path: format!("/{}", parts.join("/")), full }
}

/// Where the items come from: their folder, or that they come from several.
pub fn from(spec: &Spec) -> Option<Place> {
    if let Op::Sync { base, .. } = &spec.op {
        return Some(place(base));
    }
    let first = spec.sources.first()?.parent()?;
    if spec.sources.iter().any(|s| s.parent() != Some(first)) {
        let text = tr("several folders").to_owned();
        return Some(Place { server: None, path: text.clone(), full: text });
    }
    Some(place(first))
}

/// Where they go; none for what is thrown away.
pub fn to(spec: &Spec) -> Option<Place> {
    match &spec.op {
        Op::Trash | Op::Delete => None,
        _ if spec.dest.as_os_str().is_empty() => None,
        Op::Compress { name, .. } => Some(place(&spec.dest.join(name))),
        _ => Some(place(&spec.dest)),
    }
}

/// What the job is doing right now and, when it matters, what comes after.
pub fn phase(p: &Progress, spec: &Spec, cancelling: bool) -> (String, &'static str) {
    if cancelling {
        return (tr("Canceling…").into(), "");
    }
    let now = match p.status {
        Status::Queued => tr("Waiting for another transfer to finish"),
        Status::Waiting => tr("Waiting for your choice"),
        _ if p.paused => tr("Paused"),
        Status::Scanning => tr("Counting files and folders…"),
        Status::Verifying => tr("Checking that the copy matches the original"),
        _ => match p.step {
            Step::Rename => tr("Moving in place, with no data to copy"),
            Step::OnServer => tr("The server makes the copy itself, nothing crosses the network"),
            Step::Flush => tr("Waiting for the last data to be written"),
            Step::Remove => tr("Copy complete: deleting the original"),
            Step::Reconnect => tr("Connection lost: trying again"),
            Step::Work => match &spec.op {
                Op::Copy | Op::Move | Op::Sync { .. } => tr("Copying to the destination"),
                Op::Trash => tr("Moving to the trash"),
                Op::Delete => tr("Deleting for good"),
                Op::Compress { .. } => tr("Compressing into the archive"),
                Op::Extract { .. } | Op::ExtractMembers => tr("Extracting from the archive"),
            },
        },
    };
    let moving = spec.op == Op::Move;
    let next = match (&p.status, p.step) {
        (Status::Running, Step::Work | Step::OnServer | Step::Flush | Step::Reconnect) => match (spec.verify, moving) {
            (true, true) => tr("Then the copy is checked and the original deleted"),
            (true, false) if matches!(spec.op, Op::Copy | Op::Sync { .. }) => tr("Then the copy is checked"),
            (false, true) => tr("Then the original is deleted"),
            _ => "",
        },
        (Status::Verifying, _) if moving => tr("Then the original is deleted"),
        _ => "",
    };
    (now.to_owned(), next)
}

/// What slows the transfer down or may stop it, the worst first; true: a warning. `now`: its
/// speed; the limit is named only when that is what holds it back.
pub fn notices(p: &Progress, limit: u64, now: f64) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    if p.status.finished() {
        return out;
    }
    if let Some((need, free)) = p.short_of_room {
        out.push((trf("The free space may not be enough: {} needed, {} free", &[&fsx::human(need), &fsx::human(free)]), true));
    }
    let working = !p.paused && matches!(p.status, Status::Running | Status::Verifying);
    // the steps that move no data say so themselves
    let still = crate::xferchart::still_ms(p);
    if working && p.step == Step::Work && still >= STALL {
        out.push((trf("No data for {}: the source or the destination is not answering", &[&crate::xferchart::duration(still)]), true));
    }
    if limit > 0 && working && p.step == Step::Work && now >= limit as f64 * 0.85 {
        out.push((trf("Slowed down by the limit you set: {}", &[&crate::xferchart::speed(limit as f64)]), false));
    }
    out
}

/// "about 1 min 10 s left · ends at 10:52", next to the percentage.
pub fn left(eta: Option<f64>, scanning: bool, clock: impl Fn(f64) -> String) -> String {
    match eta {
        // past a day the time alone would not say which one
        Some(e) if e < 20.0 * 3_600_000.0 => trf("about {} left · ends at {}", &[&crate::xferchart::duration(e), &clock(e)]),
        Some(e) => trf("about {} left", &[&crate::xferchart::duration(e)]),
        None if scanning => tr("estimating…").into(),
        None => String::new(),
    }
}

/// "from" and "to", before the two ends.
pub fn from_label() -> &'static str {
    trc("transfer", "from")
}
pub fn to_label() -> &'static str {
    trc("transfer", "to")
}

/// `text` with its middle cut out so that `fits`, keeping `tail` (0–1) of what is left at the
/// end: a long name keeps its extension, a long path its last folders.
pub fn cut_middle(text: &str, tail: f32, fits: impl Fn(&str) -> bool) -> String {
    if fits(text) {
        return text.to_owned();
    }
    let c: Vec<char> = text.chars().collect();
    let cut = |keep: usize| -> String {
        let end = (keep as f32 * tail).round() as usize;
        let head: String = c[..keep - end].iter().collect();
        let foot: String = c[c.len() - end..].iter().collect();
        format!("{}…{}", head.trim_end(), foot.trim_start())
    };
    let (mut lo, mut hi) = (0, c.len().saturating_sub(1));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&cut(mid)) { lo = mid } else { hi = mid - 1 }
    }
    cut(lo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Conflict;
    use std::time::{Duration, Instant};

    fn spec(op: Op, sources: &[&str], dest: &str, verify: bool) -> Spec {
        Spec { op, sources: sources.iter().map(Into::into).collect(), dest: dest.into(), verify, policy: Conflict::Ask }
    }

    #[test]
    fn a_long_text_keeps_both_ends() {
        let fits = |s: &str| s.chars().count() <= 11;
        assert_eq!(cut_middle("short.mkv", 0.5, fits), "short.mkv");
        assert_eq!(cut_middle("abcdefghijklmnop.mkv", 0.5, fits), "abcde…p.mkv");
        assert_eq!(cut_middle("àèìòùàèìòùàèìòù", 0.0, fits), "àèìòùàèìòù…");
        assert_eq!(cut_middle("anything at all", 0.5, |_| false), "…");
    }

    #[test]
    fn the_errors_as_a_table_keep_their_commas_and_quotes() {
        let p = Progress { errors: vec![("/a/x, \"y\".mkv".into(), "no, really".into())], ..Default::default() };
        assert!(errors_text(&p, true).ends_with("\"/a/x, \"\"y\"\".mkv\",\"no, really\"\r\n"));
        assert_eq!(errors_text(&p, false), "/a/x, \"y\".mkv\n    no, really\n");
    }

    #[test]
    fn the_ends_of_a_transfer() {
        let s = spec(Op::Move, &["/a/x", "/a/y"], "/b", false);
        assert_eq!(from(&s).unwrap().path, "/a");
        assert_eq!(to(&s).unwrap().path, "/b");
        assert_eq!(names(&s), "x, y");
        let s = spec(Op::Copy, &["/a/x", "/c/y"], "/b", false);
        assert_eq!(from(&s).unwrap().path, tr("several folders"));
        assert!(to(&spec(Op::Trash, &["/a/x"], "", false)).is_none());
    }

    #[test]
    fn a_move_says_the_original_goes_after() {
        let s = spec(Op::Move, &["/a/x"], "/b", false);
        let mut p = Progress { status: Status::Running, ..Default::default() };
        assert_eq!(phase(&p, &s, false), (tr("Copying to the destination").to_owned(), tr("Then the original is deleted")));
        p.step = Step::Remove;
        assert_eq!(phase(&p, &s, false).1, "");
        p.step = Step::Rename;
        assert_eq!(phase(&p, &s, false).1, "", "a rename leaves no original to delete");
        // a copy never speaks of deleting
        p.step = Step::Work;
        assert_eq!(phase(&p, &spec(Op::Copy, &["/a/x"], "/b", false), false).1, "");
    }

    #[test]
    fn a_still_transfer_is_noticed_only_while_it_should_move() {
        let Some(start) = Instant::now().checked_sub(Duration::from_secs(60)) else { return };
        let mut p = Progress { status: Status::Running, started: Some(start), samples: vec![[59_000, 5, 0, 0, 0]], ..Default::default() };
        assert!(notices(&p, 0, 0.0).is_empty());
        p.samples = vec![[20_000, 5, 0, 0, 0]];
        assert_eq!(notices(&p, 0, 0.0).len(), 1);
        let st = crate::xferchart::stats(&p, &Op::Copy, false);
        assert!(st.now == 0.0 && st.eta.is_none(), "no speed and no time left while nothing comes");
        assert_eq!(notices(&p, 1 << 20, 0.0).len(), 1, "not the limit's doing");
        assert_eq!(notices(&p, 1 << 20, 1e6).len(), 2, "at the limit: it is what slows it");
        p.step = Step::Flush;
        assert!(notices(&p, 0, 0.0).is_empty(), "the last writes take their time");
        p.step = Step::Work;
        p.paused = true;
        assert!(notices(&p, 1 << 20, 0.0).is_empty());
    }
}
