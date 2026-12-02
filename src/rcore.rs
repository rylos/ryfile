//! The few pieces of the rynas file manager core that its SMB and SFTP clients
//! (`crate::remote`) lean on: coded I/O errors, plain-English messages, hidden part names.

pub mod error_codes {
    pub const REMOTE_UNREACHABLE: &str = "remote_unreachable";
    pub const REMOTE_AUTH_FAILED: &str = "remote_auth_failed";
    pub const HOST_KEY_CHANGED: &str = "host_key_changed";
    pub const DEVICE_LOCKED: &str = "device_locked";
    pub const PAYLOAD_TOO_LARGE: &str = "payload_too_large";
}

pub mod fsops {
    use crate::i18n::tr;
    use std::io;

    /// An I/O error that knows its error code (a server refusing the login, a changed host key).
    #[derive(Debug)]
    pub struct Coded {
        pub code: &'static str,
        pub message: String,
    }

    impl std::fmt::Display for Coded {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.message)
        }
    }

    impl std::error::Error for Coded {}

    pub fn coded(kind: io::ErrorKind, code: &'static str, message: String) -> io::Error {
        io::Error::new(kind, Coded { code, message })
    }

    pub fn io_code(e: &io::Error) -> &'static str {
        e.get_ref().and_then(|r| r.downcast_ref::<Coded>()).map(|c| c.code).unwrap_or("")
    }

    /// An I/O error in words.
    pub fn describe(e: &io::Error) -> String {
        match e.raw_os_error() {
            Some(libc::EACCES) | Some(libc::EPERM) => tr("permission denied").into(),
            Some(libc::ENOENT) => tr("no longer exists").into(),
            Some(libc::EEXIST) => tr("already exists").into(),
            Some(libc::ENOSPC) => tr("the volume is full").into(),
            Some(libc::EDQUOT) => tr("disk quota exceeded").into(),
            Some(libc::EROFS) => tr("the volume is read-only").into(),
            Some(libc::ENOTEMPTY) => tr("the folder is not empty").into(),
            Some(libc::ENAMETOOLONG) => tr("name too long").into(),
            Some(libc::EISDIR) => tr("is a folder").into(),
            Some(libc::ENOTDIR) => tr("not a folder").into(),
            Some(libc::EIO) => tr("read or write error").into(),
            Some(libc::EBUSY) => tr("in use").into(),
            Some(libc::ETIMEDOUT) => tr("timed out").into(),
            Some(libc::ECONNREFUSED) => tr("connection refused").into(),
            Some(libc::EHOSTUNREACH) => tr("host unreachable").into(),
            _ => e.to_string(),
        }
    }
}

pub mod names {
    use std::ffi::{OsStr, OsString};
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    const NAME_MAX: usize = 255;

    /// The hidden name ".name.tag", cut so it stays a valid name.
    pub fn part_os(name: &OsStr, tag: &str) -> OsString {
        let (name, tag) = (name.as_bytes(), tag.as_bytes());
        let room = NAME_MAX.saturating_sub(tag.len() + 2);
        let mut cut = name.len().min(room);
        while cut > 0 && cut < name.len() && (name[cut] & 0xc0) == 0x80 {
            cut -= 1;
        }
        let mut v = Vec::with_capacity(cut + tag.len() + 2);
        v.push(b'.');
        v.extend_from_slice(&name[..cut]);
        v.push(b'.');
        v.extend_from_slice(tag);
        OsString::from_vec(v)
    }
}
