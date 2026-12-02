//! org.freedesktop.FileManager1 on the session bus: what browsers and other programs call to
//! "show in folder" (ShowItems), open folders (ShowFolders) or an item's properties
//! (ShowItemProperties). `ryfile --dbus` is started by D-Bus on the first call (the service
//! file names it), hands each request to the ryfile in memory as the command line does, and
//! ends after a minute without calls.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static LAST: AtomicU64 = AtomicU64::new(0);

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A file:// URI's path; other schemes are left out.
pub fn path_of(uri: &str) -> Option<PathBuf> {
    if uri.starts_with('/') {
        return Some(PathBuf::from(uri));
    }
    let rest = uri.strip_prefix("file://")?;
    // file://host/path: only this computer's
    let rest = &rest[rest.find('/')?..];
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or(""), 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

/// Opens `paths` (a file: its folder with it selected), with the caller's activation token.
fn open(uris: &[String], startup_id: &str) {
    LAST.store(now(), Ordering::SeqCst);
    let paths: Vec<PathBuf> = uris.iter().filter_map(|u| path_of(u)).filter(|p| p.exists()).collect();
    if paths.is_empty() {
        return;
    }
    if !startup_id.is_empty() {
        // SAFETY: read by hand_over on this thread right after; nothing else reads it
        unsafe { std::env::set_var("XDG_ACTIVATION_TOKEN", startup_id) };
    }
    if !crate::instance::hand_over(&paths) {
        let _ = std::process::Command::new(std::env::current_exe().unwrap_or_else(|_| "ryfile".into())).arg("--no-daemon").args(&paths).spawn();
    }
}

struct FileManager;

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl FileManager {
    fn show_folders(&self, uris: Vec<String>, startup_id: String) {
        open(&uris, &startup_id);
    }

    fn show_items(&self, uris: Vec<String>, startup_id: String) {
        open(&uris, &startup_id);
    }

    fn show_item_properties(&self, uris: Vec<String>, startup_id: String) {
        open(&uris, &startup_id);
    }
}

/// Serves the bus name until a minute passes without calls. Fails when another file
/// manager holds it.
pub fn serve() -> zbus::Result<()> {
    LAST.store(now(), Ordering::SeqCst);
    let _conn = zbus::blocking::connection::Builder::session()?
        .name("org.freedesktop.FileManager1")?
        .serve_at("/org/freedesktop/FileManager1", FileManager)?
        .build()?;
    while now().saturating_sub(LAST.load(Ordering::SeqCst)) < 60 {
        std::thread::sleep(Duration::from_secs(2));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris() {
        assert_eq!(path_of("file:///home/a%20b/c%C3%A8.txt"), Some(PathBuf::from("/home/a b/cè.txt")));
        assert_eq!(path_of("file://localhost/tmp"), Some(PathBuf::from("/tmp")));
        assert_eq!(path_of("/tmp/x"), Some(PathBuf::from("/tmp/x")));
        assert_eq!(path_of("smb://nas/x"), None);
    }
}
