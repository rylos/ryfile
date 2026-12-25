//! Remote connections: SMB and SFTP servers, browsed and copied to and from like local
//! folders, with the clients of rynas ([`crate::remote`]).
//!
//! A connection lives in the interface as the path `/:<id>/…` (no local folder starts
//! with a colon under the root). For SMB the first part below it is the server's share
//! (`/:<id>` alone lists the shares), for SFTP the path on the server.
//!
//! The connections are kept in `~/.config/ryfile/connections.json`, mode 0600, with the
//! passwords and imported keys sealed by AES-256-GCM under a key kept apart, in
//! `~/.local/share/ryfile/conns.key` (0600): a copy of the configuration alone (a backup,
//! a dotfiles repository) reveals nothing.

use crate::i18n::{tr, trf};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Smb,
    Sftp,
    /// a phone or another MTP device on USB: never saved, listed while it is plugged in
    Mtp,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Conn {
    pub id: String,
    /// the name in the sidebar, the user's to choose
    pub name: String,
    pub kind: Kind,
    pub host: String,
    /// 0 for the protocol's own
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub user: String,
    /// SFTP: "auto" (ssh-agent, then the keys in ~/.ssh, then the password), "password",
    /// or "own" (a private key imported into this connection)
    #[serde(default)]
    pub auth: String,
    /// where it opens: "share/folder" for SMB ("" lists the shares), a path on the server
    /// for SFTP ("" for the home)
    #[serde(default)]
    pub path: String,
    /// SFTP: the server's key, remembered on the first connection
    #[serde(default)]
    pub host_key: String,
    /// SFTP, "own": the imported key's type, fingerprint and comment
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key_info: String,
    /// in memory only; sealed on disk
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    /// in memory only: the private key; sealed on disk
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ssh_key: String,
}

impl Conn {
    pub fn default_port(&self) -> u16 {
        match self.kind {
            Kind::Smb => 445,
            Kind::Sftp => 22,
            Kind::Mtp => 0,
        }
    }

    /// The address as people write it: smb://user@host/share, sftp://user@host:2222/path.
    pub fn uri(&self) -> String {
        let scheme = match self.kind {
            Kind::Smb => "smb",
            Kind::Sftp => "sftp",
            Kind::Mtp => return format!("mtp://{}/{}", self.name, self.path.trim_matches('/')),
        };
        let user = if self.user.is_empty() { String::new() } else { format!("{}@", self.user) };
        let port = if self.port == 0 || self.port == self.default_port() { String::new() } else { format!(":{}", self.port) };
        format!("{scheme}://{user}{}{port}/{}", self.host, self.path.trim_matches('/'))
    }

    /// The path the connection opens at.
    pub fn start(&self) -> PathBuf {
        let parts: Vec<String> = self.path.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
        join(&self.id, &parts)
    }
}

/// A server address as people write it: \\nas\share\folder, //nas/share,
/// smb://user@nas/share, sftp://user@host:2222/path, or a bare host (SMB).
pub fn parse_address(text: &str) -> Option<Conn> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let (kind, rest) = if let Some(r) = t.strip_prefix("smb://") {
        (Kind::Smb, r.to_string())
    } else if let Some(r) = t.strip_prefix("sftp://").or_else(|| t.strip_prefix("ssh://")) {
        (Kind::Sftp, r.to_string())
    } else if t.starts_with("\\\\") || t.starts_with("//") {
        (Kind::Smb, t.trim_start_matches(['\\', '/']).replace('\\', "/"))
    } else if t.contains("://") {
        return None;
    } else {
        (Kind::Smb, t.replace('\\', "/"))
    };
    let (auth, path) = match rest.find('/') {
        Some(i) => (rest[..i].to_string(), rest[i + 1..].to_string()),
        None => (rest.clone(), String::new()),
    };
    let decode = |s: &str| String::from_utf8_lossy(&crate::fsx::percent_decode_bytes(s)).into_owned();
    let (user, hostport) = match auth.rsplit_once('@') {
        Some((u, h)) => (decode(u), h.to_string()),
        None => (String::new(), auth),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => (h.to_string(), p.parse().unwrap_or(0)),
        _ => (hostport, 0),
    };
    if host.is_empty() {
        return None;
    }
    // DOMAIN\user or DOMAIN;user
    let (domain, user) = match user.split_once(['\\', ';']) {
        Some((d, u)) if kind == Kind::Smb => (d.to_string(), u.to_string()),
        _ => (String::new(), user),
    };
    let path = decode(path.trim_matches('/'));
    let name = match kind {
        Kind::Smb if !path.is_empty() => trf("{} on {}", &[&path.rsplit('/').next().unwrap_or(&path), &host]),
        _ => host.clone(),
    };
    Some(Conn { name, kind, host, port, domain, user, auth: if kind == Kind::Sftp { "auto".into() } else { String::new() }, path, ..Default::default() })
}

// ---- paths ----

/// A remote path: `/:<id>/a/b` → ("id", ["a", "b"]).
pub fn split_path(path: &Path) -> Option<(String, Vec<String>)> {
    let s = path.to_str()?;
    let rest = s.strip_prefix("/:")?;
    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    let id = parts.next().unwrap_or_default().to_string();
    if id.is_empty() {
        return None;
    }
    let mut out = Vec::new();
    for p in parts {
        if p == "." || p == ".." || p.contains('\0') {
            return None;
        }
        out.push(p.to_string());
    }
    Some((id, out))
}

pub fn join(id: &str, parts: &[String]) -> PathBuf {
    let mut s = format!("/:{id}");
    for p in parts {
        s.push('/');
        s.push_str(p);
    }
    PathBuf::from(s)
}

pub fn is_remote(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().starts_with(b"/:")
}

/// A name valid on Windows servers too.
pub fn valid_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err(tr("invalid name").into());
    }
    if name.contains(['\\', ':', '*', '?', '"', '<', '>', '|']) {
        return Err(tr("the name cannot contain \\ : * ? \" < > |").into());
    }
    Ok(())
}

// ---- the store ----

fn store_file() -> PathBuf {
    crate::config::config_dir().join("connections.json")
}

fn key_file() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::fsx::home().join(".local/share"));
    base.join("ryfile/conns.key")
}

#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    conn: Conn,
    /// the password, sealed: hex of nonce and ciphertext
    #[serde(default, skip_serializing_if = "String::is_empty")]
    secret: String,
    /// an imported private key, sealed the same way
    #[serde(default, skip_serializing_if = "String::is_empty")]
    key_secret: String,
}

/// The saved connections; none when their file cannot be read (it is left as it is).
pub fn load() -> Vec<Conn> {
    read_at(&store_file(), &key_file()).unwrap_or_else(|e| {
        eprintln!("ryfile: {e}");
        Vec::new()
    })
}

/// An unreadable file is an error, never an empty list: saved again it would lose them all.
fn read_at(file: &Path, key: &Path) -> io::Result<Vec<Conn>> {
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let stored: Vec<Stored> =
        serde_json::from_slice(&bytes).map_err(|e| io::Error::other(trf("The file of the connections is damaged, it was left as it is: {}", &[&e])))?;
    let key = key_at(key, false)?;
    Ok(stored
        .into_iter()
        .map(|s| {
            let mut c = s.conn;
            c.password = key.as_ref().and_then(|k| open(k, &s.secret)).unwrap_or_default();
            if c.auth == "own" {
                c.ssh_key = key.as_ref().and_then(|k| open(k, &s.key_secret)).unwrap_or_default();
            }
            c
        })
        .collect())
}

/// One change at a time, across all the ryfile running, made on the list as it is on the
/// disk now. Returns the new list.
pub fn change(f: impl FnOnce(&mut Vec<Conn>)) -> io::Result<Vec<Conn>> {
    use std::os::fd::AsRawFd;
    let file = store_file();
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let lock = std::fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(file.with_extension("lock"))?;
    // SAFETY: an open descriptor; the lock goes with it
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut all = read_at(&file, &key_file())?;
    f(&mut all);
    store(&all)?;
    Ok(all)
}

fn store(conns: &[Conn]) -> io::Result<()> {
    let needs_key = conns.iter().any(|c| !c.password.is_empty() || (c.auth == "own" && !c.ssh_key.is_empty()));
    let key = if needs_key { key_at(&key_file(), true)? } else { key_at(&key_file(), false)? };
    let stored: Vec<Stored> = conns
        .iter()
        .map(|c| {
            let seal_with = |text: &str| match &key {
                Some(k) if !text.is_empty() => seal(k, text),
                _ => String::new(),
            };
            let secret = seal_with(&c.password);
            let key_secret = if c.auth == "own" { seal_with(&c.ssh_key) } else { String::new() };
            Stored { conn: Conn { password: String::new(), ssh_key: String::new(), ..c.clone() }, secret, key_secret }
        })
        .collect();
    write_private(&store_file(), &serde_json::to_vec_pretty(&stored).map_err(io::Error::other)?)
}

/// Saves the server key an SFTP connection learnt on its first visit.
pub fn pin_host_key(id: &str, key: &str) {
    let _ = change(|all| {
        if let Some(c) = all.iter_mut().find(|c| c.id == id)
            && c.host_key.is_empty()
        {
            c.host_key = key.to_string();
        }
    });
}

/// This process keeps the connections, so it may remember a server's key on the first
/// connection (and from then on accept only that one).
pub fn may_pin() -> bool {
    true
}

pub fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b)
}

pub fn new_id() -> String {
    hex(&random_bytes::<6>().unwrap_or_default())
}

/// The key that seals the secrets, made on first use (`create`). A key file of the wrong
/// size is an error, never replaced: that would lose every password sealed with it.
fn key_at(path: &Path, create: bool) -> io::Result<Option<[u8; 32]>> {
    match std::fs::read(path) {
        Ok(b) => return b.try_into().map(Some).map_err(|_| io::Error::other(tr("the connections' key is damaged"))),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        Err(_) => {}
    }
    if !create {
        return Ok(None);
    }
    let k = random_bytes::<32>()?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path) {
        Ok(mut f) => {
            f.write_all(&k)?;
            f.sync_all()?;
            Ok(Some(k))
        }
        // made by another instance meanwhile: that one is the key
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => key_at(path, false),
        Err(e) => Err(e),
    }
}

fn seal(key: &[u8; 32], text: &str) -> String {
    use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
    let Ok(unbound) = UnboundKey::new(&AES_256_GCM, key) else { return String::new() };
    let k = LessSafeKey::new(unbound);
    let Ok(nonce) = random_bytes::<12>() else { return String::new() };
    let mut buf = text.as_bytes().to_vec();
    match k.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut buf) {
        Ok(()) => hex(&[&nonce[..], &buf].concat()),
        Err(_) => String::new(),
    }
}

fn open(key: &[u8; 32], secret: &str) -> Option<String> {
    use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
    let raw = unhex(secret)?;
    if raw.len() < 12 + 16 {
        return None;
    }
    let k = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).ok()?);
    let nonce = Nonce::try_assume_unique_for_key(&raw[..12]).ok()?;
    let mut buf = raw[12..].to_vec();
    let pt = k.open_in_place(nonce, Aad::empty(), &mut buf).ok()?;
    String::from_utf8(pt.to_vec()).ok()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

/// Writes a whole file readable only by the user: a temporary file renamed over it.
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// errno for the messages fsops::describe already has.
pub fn errno(code: i32) -> io::Error {
    io::Error::from_raw_os_error(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_paths() {
        let (id, parts) = split_path(Path::new("/:ab12/Share/a b")).unwrap();
        assert_eq!(id, "ab12");
        assert_eq!(parts, vec!["Share", "a b"]);
        assert!(split_path(Path::new("/Share/x")).is_none());
        assert!(split_path(Path::new("/:ab12/../x")).is_none());
        assert_eq!(join("ab12", &parts), PathBuf::from("/:ab12/Share/a b"));
        assert!(is_remote(Path::new("/:x/y")));
        assert!(!is_remote(Path::new("/srv/x")));
    }

    #[test]
    fn a_damaged_file_is_not_an_empty_list() {
        let d = std::env::temp_dir().join(format!("ryfile-conns-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (file, key) = (d.join("c.json"), d.join("key"));
        assert!(read_at(&file, &key).unwrap().is_empty());
        std::fs::write(&file, b"[{\"id\": ").unwrap();
        assert!(read_at(&file, &key).is_err());
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn seals_and_opens() {
        let key = [7u8; 32];
        let s = seal(&key, "pässword");
        assert_eq!(open(&key, &s).as_deref(), Some("pässword"));
        assert_eq!(open(&[8u8; 32], &s), None);
        assert_eq!(unhex(&hex(&[0, 255, 16])), Some(vec![0, 255, 16]));
    }

    #[test]
    fn parses_addresses() {
        let c = parse_address("smb://LIFTINGITALIA%5Cmziliani@srv01/inventario$/").unwrap();
        assert_eq!(
            (c.kind, c.domain.as_str(), c.user.as_str(), c.host.as_str(), c.path.as_str()),
            (Kind::Smb, "LIFTINGITALIA", "mziliani", "srv01", "inventario$")
        );
        let c = parse_address(r"\\nas\Film\2024").unwrap();
        assert_eq!((c.kind, c.host.as_str(), c.path.as_str()), (Kind::Smb, "nas", "Film/2024"));
        let c = parse_address("sftp://marco@home.example.net:2222/opt/").unwrap();
        assert_eq!((c.kind, c.user.as_str(), c.port, c.path.as_str(), c.auth.as_str()), (Kind::Sftp, "marco", 2222, "opt", "auto"));
        assert_eq!(c.uri(), "sftp://marco@home.example.net:2222/opt");
        assert!(parse_address("http://x").is_none());
        assert!(parse_address("  ").is_none());
    }
}
