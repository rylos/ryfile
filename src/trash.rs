//! The freedesktop.org trash: ~/.local/share/Trash for the home file system,
//! $topdir/.Trash-$uid on the others. Shared with every other desktop file manager.

use crate::fsx::{self, Entry, TrashInfo};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub fn home_trash() -> PathBuf {
    crate::config::data_home().join("Trash")
}

/// Mount points from /proc/self/mountinfo, longest first.
pub fn mount_points() -> Vec<PathBuf> {
    let text = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let mut v: Vec<PathBuf> = text.lines().filter_map(|l| l.split(' ').nth(4)).map(|m| PathBuf::from(unescape_mount(m))).collect();
    v.sort_by_key(|p| std::cmp::Reverse(p.as_os_str().len()));
    v.dedup();
    v
}

pub fn unescape_mount(s: &str) -> String {
    let mut out = String::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 4], 8)
        {
            out.push(v as char);
            i += 4;
            continue;
        }
        out.push(b[i] as char);
        i += 1;
    }
    out
}

fn topdir_of(path: &Path) -> PathBuf {
    let dev = fs::symlink_metadata(path).map(|m| m.dev()).ok();
    for m in mount_points() {
        if path.starts_with(&m) {
            if let (Some(d), Ok(md)) = (dev, fs::metadata(&m)) {
                if md.dev() == d {
                    return m;
                }
            } else {
                return m;
            }
        }
    }
    PathBuf::from("/")
}

/// The trash folder for `path` (created when missing).
fn trash_for(path: &Path) -> std::io::Result<PathBuf> {
    let home = home_trash();
    let _ = fs::create_dir_all(home.join("files"));
    let _ = fs::create_dir_all(home.join("info"));
    let parent = path.parent().unwrap_or(Path::new("/"));
    if fsx::same_fs(parent, &home) {
        return Ok(home);
    }
    let top = topdir_of(parent);
    let uid = fsx::my_uid();
    // $topdir/.Trash/$uid when the admin made a sticky .Trash, else $topdir/.Trash-$uid
    let shared = top.join(".Trash");
    if let Ok(m) = fs::symlink_metadata(&shared)
        && m.is_dir()
        && m.mode() & 0o1000 != 0
        && !m.file_type().is_symlink()
    {
        let mine = shared.join(uid.to_string());
        if fs::create_dir_all(mine.join("files")).is_ok() && fs::create_dir_all(mine.join("info")).is_ok() {
            return Ok(mine);
        }
    }
    let own = top.join(format!(".Trash-{uid}"));
    fs::create_dir_all(own.join("files"))?;
    fs::create_dir_all(own.join("info"))?;
    let _ = fs::set_permissions(&own, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    Ok(own)
}

fn encode_path(p: &Path) -> String {
    // the Path key is a URI-escaped path (without file://)
    let uri = fsx::file_uri(p);
    uri.trim_start_matches("file://").to_string()
}

fn now_iso() -> String {
    let lt = fsx::local_time(fsx::now());
    format!("{}-{:02}-{:02}T{:02}:{:02}:{:02}", lt.year, lt.month, lt.day, lt.hour, lt.min, lt.sec)
}

/// Moves one item to the trash. Returns where it went (files/<name>), for undo.
pub fn trash(path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().unwrap_or_default().join(path) };
    let trash = trash_for(&abs).map_err(|e| format!("No trash for this place: {}", fsx::describe(&e)))?;
    let name = abs.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or("Cannot trash the root")?;
    let in_home = trash == home_trash();
    let top = topdir_of(abs.parent().unwrap_or(Path::new("/")));
    let key_path = if in_home { abs.clone() } else { abs.strip_prefix(&top).map(Path::to_path_buf).unwrap_or(abs.clone()) };
    for n in 1.. {
        let cand = if n == 1 {
            name.clone()
        } else {
            let (stem, ext) = fsx::split_ext(&name);
            format!("{stem}.{n}{ext}")
        };
        let info = trash.join("info").join(format!("{cand}.trashinfo"));
        let f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&info);
        let mut f = match f {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(fsx::describe(&e)),
        };
        let body = format!("[Trash Info]\nPath={}\nDeletionDate={}\n", encode_path(&key_path), now_iso());
        if let Err(e) = f.write_all(body.as_bytes()) {
            let _ = fs::remove_file(&info);
            return Err(fsx::describe(&e));
        }
        let dest = trash.join("files").join(&cand);
        if fs::symlink_metadata(&dest).is_ok() {
            let _ = fs::remove_file(&info);
            continue;
        }
        return match fs::rename(&abs, &dest) {
            Ok(()) => {
                bump_size_cache(&trash);
                Ok(dest)
            }
            Err(e) => {
                let _ = fs::remove_file(&info);
                Err(fsx::describe(&e))
            }
        };
    }
    unreachable!()
}

fn bump_size_cache(trash: &Path) {
    // directorysizes is a cache: dropping it is always correct
    let _ = fs::remove_file(trash.join("directorysizes"));
}

/// Every trash folder this user has: home and the mounted volumes'.
pub fn all_trashes() -> Vec<(PathBuf, PathBuf)> {
    let mut v = vec![(home_trash(), PathBuf::from("/"))];
    let uid = fsx::my_uid();
    for m in mount_points() {
        for t in [m.join(format!(".Trash-{uid}")), m.join(".Trash").join(uid.to_string())] {
            if t.join("files").is_dir() && t != home_trash() {
                v.push((t, m.clone()));
            }
        }
    }
    v
}

fn parse_info(path: &Path) -> Option<(String, String)> {
    let text = fs::read_to_string(path).ok()?;
    let mut p = None;
    let mut d = String::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("Path=") {
            p = Some(fsx::percent_decode(v));
        } else if let Some(v) = line.strip_prefix("DeletionDate=") {
            d = v.replace('T', " ");
        }
    }
    Some((p?, d))
}

/// What is in the trash, as entries of a listing.
pub fn list() -> Vec<Entry> {
    let mut out = Vec::new();
    for (trash, top) in all_trashes() {
        let Ok(rd) = fs::read_dir(trash.join("files")) else { continue };
        for item in rd.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let info_file = trash.join("info").join(format!("{name}.trashinfo"));
            let Some((orig, deleted)) = parse_info(&info_file) else { continue };
            let original = if Path::new(&orig).is_absolute() { PathBuf::from(&orig) } else { top.join(&orig) };
            let Ok(meta) = fs::symlink_metadata(item.path()) else { continue };
            let shown = original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name.clone());
            let mut e = Entry::from_meta(item.path(), shown, &meta);
            e.rel = original.parent().map(fsx::tilde);
            e.trash = Some(TrashInfo { original, deleted, info_file });
            out.push(e);
        }
    }
    out
}

pub fn is_empty() -> bool {
    all_trashes().iter().all(|(t, _)| fs::read_dir(t.join("files")).map(|mut r| r.next().is_none()).unwrap_or(true))
}

/// Puts a trashed item back where it was (a new name if that place is taken now).
pub fn restore(e: &Entry) -> Result<PathBuf, String> {
    let info = e.trash.as_ref().ok_or("not in the trash")?;
    let parent = info.original.parent().unwrap_or(Path::new("/"));
    fs::create_dir_all(parent).map_err(|e| fsx::describe(&e))?;
    let name = info.original.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let dest = fsx::unique_name(parent, &name);
    fsx::rename_noreplace(&e.path, &dest).map_err(|e| fsx::describe(&e))?;
    let _ = fs::remove_file(&info.info_file);
    Ok(dest)
}

/// Restores an item trashed by this session (undo): `files/<name>` → original path.
pub fn restore_path(trashed: &Path, original: &Path) -> Result<(), String> {
    let trash = trashed.parent().and_then(Path::parent).ok_or("bad trash path")?;
    let name = trashed.file_name().ok_or("bad trash path")?.to_string_lossy().into_owned();
    if let Some(p) = original.parent() {
        let _ = fs::create_dir_all(p);
    }
    fsx::rename_noreplace(trashed, original).map_err(|e| fsx::describe(&e))?;
    let _ = fs::remove_file(trash.join("info").join(format!("{name}.trashinfo")));
    Ok(())
}

pub fn delete_forever(e: &Entry) -> Result<(), String> {
    remove_tree(&e.path).map_err(|e| fsx::describe(&e))?;
    if let Some(info) = &e.trash {
        let _ = fs::remove_file(&info.info_file);
    }
    Ok(())
}

pub fn empty() -> Result<(), String> {
    let mut err = None;
    for (t, _) in all_trashes() {
        for sub in ["files", "info"] {
            if let Ok(rd) = fs::read_dir(t.join(sub)) {
                for item in rd.flatten() {
                    if let Err(e) = remove_tree(&item.path()) {
                        err = Some(fsx::describe(&e));
                    }
                }
            }
        }
        bump_size_cache(&t);
    }
    match err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// rm -rf that never follows links; makes read-only folders writable on the way.
pub fn remove_tree(p: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(p)?;
    if meta.is_dir() {
        if meta.mode() & 0o700 != 0o700 {
            let _ = fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(meta.mode() | 0o700));
        }
        for item in fs::read_dir(p)? {
            remove_tree(&item?.path())?;
        }
        fs::remove_dir(p)
    } else {
        fs::remove_file(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trash_and_restore() {
        let base = std::env::temp_dir().join(format!("ryfile-trash-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        // a private data home so the test never touches the user's trash
        // SAFETY: tests in this module run before any thread reads the variable
        unsafe { std::env::set_var("XDG_DATA_HOME", base.join("data")) };
        let f = base.join("a file.txt");
        fs::write(&f, b"x").unwrap();
        let to = trash(&f).unwrap();
        assert!(!f.exists() && to.exists());
        let items = list();
        let e = items.iter().find(|e| e.name == "a file.txt").expect("listed");
        restore(e).unwrap();
        assert!(f.exists());
        fs::remove_dir_all(&base).unwrap();
    }
}
