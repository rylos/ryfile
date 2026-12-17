//! The list's Dimensions and Duration columns: read on two worker threads, newest request
//! first (the rows on screen), and kept by path and modification time, so the list never
//! waits for them.

use crate::egui;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, LazyLock, Mutex};

const WORKERS: usize = 2;
/// requests waiting past this many: the oldest are forgotten (asked again when shown)
const MAX_QUEUED: usize = 4000;
/// answers kept past this many: all forgotten
const MAX_KEPT: usize = 50_000;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Info {
    pub dims: Option<(u32, u32)>,
    pub secs: Option<f64>,
}

#[derive(Default)]
struct State {
    done: HashMap<PathBuf, (i64, Info)>,
    queue: VecDeque<(PathBuf, i64)>,
    asked: HashSet<PathBuf>,
    started: bool,
    ctx: Option<egui::Context>,
}

static STATE: LazyLock<(Mutex<State>, Condvar)> = LazyLock::new(Default::default);
/// counts the answers: a list sorted by these columns sorts again when it moves
static ANSWERS: AtomicU64 = AtomicU64::new(0);

/// Whether the columns can say something about this name.
pub fn wants(name: &str) -> bool {
    crate::icons::is_image(name) || crate::media::is_av(&crate::fsx::ext(name))
}

/// What is known of a file; None while it is read (asked for here).
pub fn get(path: &Path, mtime: i64, ctx: &egui::Context) -> Option<Info> {
    {
        let mut st = STATE.0.lock().unwrap();
        if st.ctx.is_none() {
            st.ctx = Some(ctx.clone());
        }
    }
    request(path, mtime)
}

/// What is known of a file, without asking for it.
pub fn cached(path: &Path, mtime: i64) -> Option<Info> {
    STATE.0.lock().unwrap().done.get(path).filter(|(m, _)| *m == mtime).map(|(_, i)| *i)
}

/// Asks for a file (a list sorted by these columns asks for all of its own); what is known.
pub fn request(path: &Path, mtime: i64) -> Option<Info> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // nothing to read on a server or in an archive: those would be fetched whole
    if !wants(&name) || crate::vfs::is_remote(path) || crate::arcfs::in_archive(path) {
        return Some(Info::default());
    }
    let (lock, cv) = &*STATE;
    let mut st = lock.lock().unwrap();
    if let Some((m, i)) = st.done.get(path)
        && *m == mtime
    {
        return Some(*i);
    }
    if st.asked.insert(path.to_path_buf()) {
        st.queue.push_back((path.to_path_buf(), mtime));
        if st.queue.len() > MAX_QUEUED
            && let Some((old, _)) = st.queue.pop_front()
        {
            st.asked.remove(&old);
        }
        if !st.started {
            st.started = true;
            for i in 0..WORKERS {
                let _ = std::thread::Builder::new().name(format!("ryfile-media-{i}")).spawn(work);
            }
        }
        cv.notify_one();
    }
    None
}

/// How many answers came so far.
pub fn answers() -> u64 {
    ANSWERS.load(Ordering::Relaxed)
}

fn work() {
    let (lock, cv) = &*STATE;
    loop {
        let (path, mtime) = {
            let mut st = lock.lock().unwrap();
            loop {
                if let Some(item) = st.queue.pop_back() {
                    break item;
                }
                st = cv.wait(st).unwrap();
            }
        };
        let (dims, secs) = crate::media::numbers(&path);
        let mut st = lock.lock().unwrap();
        if st.done.len() > MAX_KEPT {
            st.done.clear();
        }
        st.asked.remove(&path);
        st.done.insert(path, (mtime, Info { dims, secs }));
        ANSWERS.fetch_add(1, Ordering::Relaxed);
        if let Some(c) = &st.ctx {
            c.request_repaint();
        }
    }
}
