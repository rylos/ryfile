//! The network addresses of a path on an SMB server, as rynas's "Copy network path" and
//! "Copy smb:// address" give them: `\\server\share\folder\file` and
//! `smb://server/share/folder/file`. A path of a saved SMB connection (`/:<id>/share/…`)
//! has them, and so has a local path inside a CIFS mount (autofs or fstab): its server and
//! share are read from the mount table.

use std::path::{Path, PathBuf};

/// Server, port (0: the protocol's own), and the components below the server (share first).
fn smb_parts(path: &Path) -> Option<(String, u16, Vec<String>)> {
    if let Some((id, parts)) = crate::vfs::split(path) {
        let c = crate::vfs::connection(&id)?;
        if c.kind != crate::conns::Kind::Smb {
            return None;
        }
        let port = if c.port == c.default_port() { 0 } else { c.port };
        return Some((c.host, port, parts));
    }
    let mountinfo = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    cifs_parts(&mountinfo, path)
}

/// A local path below a CIFS mount of `mountinfo`: the deepest mount that holds it.
fn cifs_parts(mountinfo: &str, path: &Path) -> Option<(String, u16, Vec<String>)> {
    let mut best: Option<(PathBuf, &str)> = None;
    for l in mountinfo.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        let Some(dash) = f.iter().position(|x| *x == "-") else { continue };
        let (Some(fstype), Some(source), Some(point)) = (f.get(dash + 1), f.get(dash + 2), f.get(4)) else { continue };
        if !matches!(*fstype, "cifs" | "smb3") {
            continue;
        }
        let point = crate::trash::unescape_mount(point);
        if path.starts_with(&point) && best.as_ref().is_none_or(|(p, _)| point.as_os_str().len() > p.as_os_str().len()) {
            best = Some((point, source));
        }
    }
    let (point, source) = best?;
    // "//server/share[/sub]", spaces escaped as in the rest of the table
    let source = crate::trash::unescape_mount(source).to_string_lossy().replace('\\', "/");
    let mut it = source.trim_start_matches('/').split('/').filter(|s| !s.is_empty());
    let host = it.next()?.to_string();
    let mut parts: Vec<String> = it.map(String::from).collect();
    if parts.is_empty() {
        return None;
    }
    parts.extend(path.strip_prefix(&point).ok()?.iter().map(|c| c.to_string_lossy().into_owned()));
    Some((host, 0, parts))
}

/// Whether the path has an SMB address.
pub fn has(path: &Path) -> bool {
    smb_parts(path).is_some()
}

/// `\\server\share\folder\file`
pub fn unc(path: &Path) -> Option<String> {
    let (host, _, parts) = smb_parts(path)?;
    let mut s = format!("\\\\{host}");
    for p in parts {
        s.push('\\');
        s.push_str(&p);
    }
    Some(s)
}

/// `smb://server/share/folder/file`, each component percent-encoded
pub fn smb_url(path: &Path) -> Option<String> {
    let (host, port, parts) = smb_parts(path)?;
    let mut s = format!("smb://{host}");
    if port != 0 {
        s.push_str(&format!(":{port}"));
    }
    for p in &parts {
        s.push('/');
        s.push_str(&encode(p));
    }
    if parts.is_empty() {
        s.push('/');
    }
    Some(s)
}

/// encodeURIComponent: everything but letters, digits and -_.!~*'() as %XX of its UTF-8.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "36 25 0:32 / /mnt/nas rw,relatime shared:1 - cifs //nas.lan/Data rw,vers=3.1.1\n\
                        37 25 0:33 / /mnt/nas/Data\\040Two rw,relatime shared:1 - cifs //nas.lan/Other\\040Share/sub rw\n\
                        38 25 0:34 / /home rw - ext4 /dev/nvme0n1p2 rw\n";

    #[test]
    fn local_paths_in_a_cifs_mount() {
        let (h, port, parts) = cifs_parts(INFO, Path::new("/mnt/nas/Foto/2024/a b.jpg")).unwrap();
        assert_eq!((h.as_str(), port), ("nas.lan", 0));
        assert_eq!(parts, ["Data", "Foto", "2024", "a b.jpg"]);
        // the deepest mount wins, with its escapes undone
        let (_, _, parts) = cifs_parts(INFO, Path::new("/mnt/nas/Data Two/x")).unwrap();
        assert_eq!(parts, ["Other Share", "sub", "x"]);
        assert!(cifs_parts(INFO, Path::new("/home/marco")).is_none());
        assert_eq!(encode("a b/è"), "a%20b%2F%C3%A8");
    }
}
