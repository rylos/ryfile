//! The order of the sidebar, as rynas's (sidebar.js: bindReorder, moveFavorite, moveConn,
//! moveVolume, volumeOrder): where a dragged item lands, the order saved over the natural
//! one; and the GTK bookmarks file (~/.config/gtk-3.0/bookmarks), shared with the other file
//! managers, rewritten in a new order, with a label changed or a line taken out.

use std::io;
use std::path::{Path, PathBuf};

/// Where an item dragged from `from` lands when dropped before (`after` false) or after
/// the item at `at` (rynas's bindReorder).
pub fn drop_index(from: usize, at: usize, after: bool) -> usize {
    let to = at + usize::from(after);
    if from < to { to - 1 } else { to }
}

/// Moves the item at `from` to `to` (clamped, as rynas's moveFavorite); false when nothing
/// moves.
pub fn move_in<T>(list: &mut Vec<T>, from: usize, to: usize) -> bool {
    if from >= list.len() {
        return false;
    }
    let to = to.min(list.len() - 1);
    if from == to {
        return false;
    }
    let x = list.remove(from);
    list.insert(to, x);
    true
}

/// The saved order of what is there, then the rest in the natural order (rynas's
/// volumeOrder): a favorite added later goes at the end.
pub fn saved_first<K: PartialEq + Clone>(saved: &[K], natural: &[K]) -> Vec<K> {
    let mut out: Vec<K> = Vec::new();
    for k in saved {
        if natural.contains(k) && !out.contains(k) {
            out.push(k.clone());
        }
    }
    for k in natural {
        if !out.contains(k) {
            out.push(k.clone());
        }
    }
    out
}

/// The saved order of what is there, each item missing from it right after the one before
/// it in the natural order: a drive plugged in after a reorder shows next to the others.
pub fn saved_order<K: PartialEq + Clone>(saved: &[K], natural: &[K]) -> Vec<K> {
    let mut out: Vec<K> = Vec::new();
    for k in saved {
        if natural.contains(k) && !out.contains(k) {
            out.push(k.clone());
        }
    }
    for (i, k) in natural.iter().enumerate() {
        if out.contains(k) {
            continue;
        }
        let at = if i == 0 { 0 } else { out.iter().position(|x| x == &natural[i - 1]).map_or(0, |p| p + 1) };
        out.insert(at, k.clone());
    }
    out
}

/// The folder of a bookmark line (`file:///path Label`); None for smb://, sftp://… lines.
pub fn bookmark_path(line: &str) -> Option<PathBuf> {
    let uri = line.split_once(' ').map_or(line, |(u, _)| u);
    uri.strip_prefix("file://").map(crate::fsx::percent_decode_path)
}

/// The bookmarks: (folder, label) for each file:// line; without a label, the folder's name.
pub fn parse_bookmarks(text: &str) -> Vec<(PathBuf, String)> {
    text.lines()
        .filter_map(|l| {
            let p = bookmark_path(l)?;
            let label = l.split_once(' ').map(|(_, lbl)| lbl.to_string()).filter(|s| !s.trim().is_empty());
            let label = label.unwrap_or_else(|| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string()));
            Some((p, label))
        })
        .collect()
}

fn rejoin(lines: &[String], text: &str) -> String {
    let mut t = lines.join("\n");
    if text.ends_with('\n') && !lines.is_empty() {
        t.push('\n');
    }
    t
}

/// The file:// lines put in the order of `order`, each keeping its label; every other line
/// (smb://, sftp://…) stays where it is, the file:// lines filling the places of file://
/// lines. A line whose folder is not in `order` keeps its rank among the rest, after them.
pub fn reorder_bookmarks(text: &str, order: &[PathBuf]) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let slots: Vec<usize> = (0..lines.len()).filter(|&i| bookmark_path(&lines[i]).is_some()).collect();
    let mut files: Vec<String> = slots.iter().map(|&i| lines[i].clone()).collect();
    files.sort_by_key(|l| bookmark_path(l).and_then(|p| order.iter().position(|o| o == &p)).unwrap_or(usize::MAX));
    for (&s, l) in slots.iter().zip(files) {
        lines[s] = l;
    }
    rejoin(&lines, text)
}

/// The label of the bookmarks of `path` changed (an empty one leaves the URI alone: the
/// folder's name shows).
pub fn relabel_bookmark(text: &str, path: &Path, label: &str) -> String {
    let label = label.trim();
    let lines: Vec<String> = text
        .lines()
        .map(|l| {
            if bookmark_path(l).as_deref() != Some(path) {
                return l.to_string();
            }
            let uri = l.split_once(' ').map_or(l, |(u, _)| u);
            if label.is_empty() { uri.to_string() } else { format!("{uri} {label}") }
        })
        .collect();
    rejoin(&lines, text)
}

/// The bookmarks of `path` taken out.
pub fn remove_bookmark(text: &str, path: &Path) -> String {
    let lines: Vec<String> = text.lines().filter(|l| bookmark_path(l).as_deref() != Some(path)).map(str::to_string).collect();
    rejoin(&lines, text)
}

pub fn bookmarks_file() -> PathBuf {
    crate::fsx::home().join(".config/gtk-3.0/bookmarks")
}

/// The bookmarks file rewritten by `f`, atomically (a temporary file beside it, renamed
/// over it; a link is followed, so the file it points to is the one written). Ok(false)
/// when there is no file or nothing changes.
pub fn edit_bookmarks(f: impl FnOnce(&str) -> String) -> io::Result<bool> {
    let path = bookmarks_file();
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let new = f(&text);
    if new == text {
        return Ok(false);
    }
    let target = std::fs::canonicalize(&path).unwrap_or(path);
    let tmp = target.with_file_name(".bookmarks.ryfile.tmp");
    std::fs::write(&tmp, new.as_bytes())?;
    if let Ok(m) = std::fs::metadata(&target) {
        let _ = std::fs::set_permissions(&tmp, m.permissions());
    }
    std::fs::rename(&tmp, &target).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "file:///home/u/Work Lavoro\nsmb://nas/share NAS\nfile:///home/u/Music\nsftp://u@srv/ Server\nfile:///home/u/My%20Docs Documenti miei\n";

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn drop_positions() {
        // rynas's bindReorder: before or after the item, the dragged one taken out first
        assert_eq!(drop_index(0, 2, false), 1);
        assert_eq!(drop_index(0, 2, true), 2);
        assert_eq!(drop_index(3, 1, false), 1);
        assert_eq!(drop_index(3, 1, true), 2);
        assert_eq!(drop_index(1, 1, true), 1);
        let mut v = vec!['a', 'b', 'c', 'd'];
        assert!(move_in(&mut v, 0, drop_index(0, 3, true)));
        assert_eq!(v, ['b', 'c', 'd', 'a']);
        assert!(!move_in(&mut v, 2, 2));
        assert!(move_in(&mut v, 0, 99));
        assert_eq!(v, ['c', 'd', 'a', 'b']);
        assert!(!move_in(&mut v, 9, 0));
    }

    #[test]
    fn orders() {
        let natural = ["fav", "places", "d1", "d2", "conn"];
        // a saved key no longer there is skipped, the new ones go at the end
        assert_eq!(saved_first(&["conn", "gone", "places"], &natural), ["conn", "places", "fav", "d1", "d2"]);
        // …or next to the one before them in the natural order
        assert_eq!(saved_order(&["conn", "fav", "places", "d1"], &natural), ["conn", "fav", "places", "d1", "d2"]);
        assert_eq!(saved_order(&["conn", "places", "fav"], &natural), ["conn", "places", "d1", "d2", "fav"]);
        assert_eq!(saved_order(&["places"], &natural), ["fav", "places", "d1", "d2", "conn"]);
        assert_eq!(saved_order::<&str>(&[], &natural), natural);
    }

    #[test]
    fn parses_bookmarks() {
        let b = parse_bookmarks(FILE);
        assert_eq!(b, vec![(p("/home/u/Work"), "Lavoro".into()), (p("/home/u/Music"), "Music".into()), (p("/home/u/My Docs"), "Documenti miei".into())]);
    }

    #[test]
    fn reorders_keeping_labels_and_remote_lines() {
        let order = [p("/home/u/My Docs"), p("/home/u/Work"), p("/home/u/Music")];
        assert_eq!(
            reorder_bookmarks(FILE, &order),
            "file:///home/u/My%20Docs Documenti miei\nsmb://nas/share NAS\nfile:///home/u/Work Lavoro\nsftp://u@srv/ Server\nfile:///home/u/Music\n"
        );
        // folders missing from the order keep their rank, after the others
        assert_eq!(
            reorder_bookmarks(FILE, &[p("/home/u/Music")]),
            "file:///home/u/Music\nsmb://nas/share NAS\nfile:///home/u/Work Lavoro\nsftp://u@srv/ Server\nfile:///home/u/My%20Docs Documenti miei\n"
        );
        // the same order: the same text, without a final newline too
        let order = [p("/home/u/Work"), p("/home/u/Music"), p("/home/u/My Docs")];
        assert_eq!(reorder_bookmarks(FILE, &order), FILE);
        assert_eq!(reorder_bookmarks(FILE.trim_end(), &order), FILE.trim_end());
        assert_eq!(reorder_bookmarks("", &order), "");
    }

    #[test]
    fn relabels_and_removes() {
        let t = relabel_bookmark(FILE, Path::new("/home/u/Music"), "  Musica ");
        assert_eq!(
            t,
            "file:///home/u/Work Lavoro\nsmb://nas/share NAS\nfile:///home/u/Music Musica\nsftp://u@srv/ Server\nfile:///home/u/My%20Docs Documenti miei\n"
        );
        // an empty label: back to the folder's name
        let t = relabel_bookmark(&t, Path::new("/home/u/Work"), "");
        assert!(t.starts_with("file:///home/u/Work\nsmb://nas/share NAS\n"));
        assert_eq!(parse_bookmarks(&t)[0], (p("/home/u/Work"), "Work".into()));
        let t = relabel_bookmark(&t, Path::new("/home/u/My Docs"), "Carte");
        assert!(t.ends_with("file:///home/u/My%20Docs Carte\n"));
        // a remote line is never touched
        assert_eq!(relabel_bookmark(FILE, Path::new("smb://nas/share"), "x"), FILE);
        let t = remove_bookmark(FILE, Path::new("/home/u/Work"));
        assert_eq!(t, "smb://nas/share NAS\nfile:///home/u/Music\nsftp://u@srv/ Server\nfile:///home/u/My%20Docs Documenti miei\n");
        let t = remove_bookmark(&t, Path::new("/home/u/My Docs"));
        assert_eq!(t, "smb://nas/share NAS\nfile:///home/u/Music\nsftp://u@srv/ Server\n");
        assert_eq!(remove_bookmark(FILE, Path::new("/nowhere")), FILE);
    }
}
