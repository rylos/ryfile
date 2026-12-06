//! What the file chooser remembers of each application's dialogs, in
//! ~/.local/state/ryfile/chooser.json: the folder it was last answered in, the window's size
//! and the filter left in use, for each application and kind of dialog (open, save, folder),
//! and the last folder of any dialog for an application seen for the first time. The settings
//! file is the running ryfile's; this one belongs to the dialogs alone. Kept small: the 50
//! applications used last.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How many applications are remembered.
const KEEP: usize = 50;

/// One application's kind of dialog.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<PathBuf>,
    /// the window's inner size, in points
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<[f32; 2]>,
    /// the name of the filter left in use
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    /// the folder of the last dialog answered, whichever application it was
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<PathBuf>,
    /// the most recently used first
    #[serde(default)]
    pub apps: Vec<Entry>,
}

/// The key of an application's dialogs: its app id, or for an application without one (most
/// that are not sandboxed) the title it gives its dialog; and the kind of dialog. None when
/// there is neither id nor title: such a dialog only has the last folder of any.
pub fn key(app_id: &str, title: &str, kind: &str) -> Option<String> {
    let who = if app_id.trim().is_empty() { title.trim() } else { app_id.trim() };
    (!who.is_empty()).then(|| format!("{kind}:{who}"))
}

fn file() -> PathBuf {
    crate::config::state_dir().join("chooser.json")
}

impl Memory {
    pub fn load() -> Memory {
        Self::load_from(&file())
    }

    fn load_from(path: &Path) -> Memory {
        std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.apps.iter().find(|e| e.key == key)
    }

    /// The entry of `key`, made the most recent (and created if new); the oldest beyond the
    /// limit are forgotten.
    pub fn touch(&mut self, key: &str) -> &mut Entry {
        let e = match self.apps.iter().position(|e| e.key == key) {
            Some(i) => self.apps.remove(i),
            None => Entry { key: key.to_string(), ..Default::default() },
        };
        self.apps.insert(0, e);
        self.apps.truncate(KEEP);
        &mut self.apps[0]
    }

    /// Changes the file: read again and written back under a lock, so that dialogs closing
    /// together each add what they learnt instead of putting back the copy they started with.
    pub fn update(change: impl FnOnce(&mut Memory)) {
        Self::update_at(&file(), change);
    }

    fn update_at(path: &Path, change: impl FnOnce(&mut Memory)) {
        use std::os::fd::AsRawFd;
        let dir = path.parent().unwrap_or(Path::new("."));
        let _ = std::fs::create_dir_all(dir);
        let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(".chooser.lock"));
        // SAFETY: flock on a descriptor this function owns; the lock goes when the file closes
        if let Ok(f) = &lock {
            unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) };
        }
        let mut m = Self::load_from(path);
        change(&mut m);
        let _ = m.save_to(path);
    }

    /// Written whole to a file of this process's own, then renamed over the old one: two
    /// dialogs closing together each leave a whole file, never a mixture.
    fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let dir = path.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = dir.join(format!(".chooser.json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }
}

/// A folder worth remembering: on this computer, and with a name JSON can hold.
pub fn storable(p: &Path) -> Option<PathBuf> {
    (p.is_absolute() && p.to_str().is_some()).then(|| p.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        assert_eq!(key("org.mozilla.firefox", "Save As", "save").as_deref(), Some("save:org.mozilla.firefox"));
        assert_eq!(key("", "Open Image", "open").as_deref(), Some("open:Open Image"));
        assert_eq!(key(" ", "", "open"), None);
    }

    #[test]
    fn keeps_the_most_recent_and_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("sub/chooser.json");
        let mut m = Memory::default();
        for i in 0..KEEP + 5 {
            m.touch(&format!("open:app{i}")).folder = Some(PathBuf::from(format!("/f{i}")));
        }
        assert_eq!(m.apps.len(), KEEP);
        assert_eq!(m.apps[0].key, format!("open:app{}", KEEP + 4));
        assert!(m.get("open:app0").is_none());
        // touching an old one brings it to the front without a copy
        m.touch("open:app10").size = Some([800.0, 500.0]);
        assert_eq!(m.apps[0].key, "open:app10");
        assert_eq!(m.apps.iter().filter(|e| e.key == "open:app10").count(), 1);
        m.last = Some(PathBuf::from("/f10"));
        m.save_to(&path).unwrap();
        assert_eq!(Memory::load_from(&path), m);
        // no temporary file is left behind; a broken file reads as empty
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        std::fs::write(&path, "{ not json").unwrap();
        assert_eq!(Memory::load_from(&path), Memory::default());
        // two dialogs' updates both stay
        Memory::update_at(&path, |m| m.touch("open:one").filter = Some("Images".into()));
        Memory::update_at(&path, |m| m.touch("save:two").size = Some([600.0, 400.0]));
        let m = Memory::load_from(&path);
        assert_eq!((m.apps[0].key.as_str(), m.apps[1].key.as_str()), ("save:two", "open:one"));
    }
}
