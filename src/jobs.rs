//! Transfers and other long operations, each on its own thread: copy and move with a
//! reflink first (instant on btrfs, xfs and bcachefs), then copy_file_range; pause,
//! speed limit, conflicts, optional xxh3 verification; trash, delete, compress, extract.
//! Two jobs run at a time, the others wait in the queue.

use crate::config::Conflict;
use crate::egui;
use crate::fsx;
use crate::i18n::{tr, trf};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// FICLONE, _IOW(0x94, 9, int)
const FICLONE: libc::c_ulong = 0x4004_9409;
#[path = "rjobs.rs"]
mod rjobs;

const CHUNK: usize = 8 * 1024 * 1024;
pub const SAMPLE_EVERY: Duration = Duration::from_millis(250);
const PARALLEL: usize = 2;

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Copy,
    Move,
    Trash,
    Delete,
    Compress { name: String, format: crate::archive::Format, level: crate::archive::Level },
    Extract { into_folder: bool },
    /// the synchronization of two folders: every source lies below `base` and lands at the
    /// same relative path below `dest`, over what is there (its old version to the trash)
    Sync { base: PathBuf },
}

#[derive(Clone, Debug)]
pub struct Spec {
    pub op: Op,
    pub sources: Vec<PathBuf>,
    pub dest: PathBuf,
    pub verify: bool,
    pub policy: Conflict,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Queued,
    Scanning,
    Running,
    Verifying,
    Waiting,
    Done,
    Failed(String),
    Cancelled,
}

impl Status {
    pub fn finished(&self) -> bool {
        matches!(self, Status::Done | Status::Failed(_) | Status::Cancelled)
    }
}

#[derive(Clone, Debug)]
pub struct ConflictInfo {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub src_size: u64,
    pub src_mtime: i64,
    pub dst_size: u64,
    pub dst_mtime: i64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Overwrite,
    Skip,
    Rename,
    Newer,
}

#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub t: f32,
    pub speed: f64,
    /// a stretch where nothing was really copied (skipped, cloned)
    pub free: bool,
}

#[derive(Clone, Debug)]
pub struct Progress {
    pub status: Status,
    pub total_bytes: u64,
    pub done_bytes: u64,
    /// bytes that went by without being copied (skipped, cloned, renamed): not speed
    pub free_bytes: u64,
    pub total_files: u64,
    pub done_files: u64,
    pub skipped: u64,
    pub current: String,
    pub cur_size: u64,
    pub cur_done: u64,
    pub samples: Vec<Sample>,
    pub peak: f64,
    pub verify_bytes: u64,
    pub errors: Vec<(PathBuf, String)>,
    pub conflict: Option<ConflictInfo>,
    pub paused: bool,
    /// for undo: what this job created, moved and trashed
    pub created: Vec<PathBuf>,
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub trashed: Vec<(PathBuf, PathBuf)>,
    pub result_path: Option<PathBuf>,
    pub started: Option<Instant>,
    pub finished: Option<Instant>,
    pub paused_for: Duration,
}

impl Default for Progress {
    fn default() -> Self {
        Progress {
            status: Status::Queued,
            total_bytes: 0,
            done_bytes: 0,
            free_bytes: 0,
            total_files: 0,
            done_files: 0,
            skipped: 0,
            current: String::new(),
            cur_size: 0,
            cur_done: 0,
            samples: Vec::new(),
            peak: 0.0,
            verify_bytes: 0,
            errors: Vec::new(),
            conflict: None,
            paused: false,
            created: Vec::new(),
            moved: Vec::new(),
            trashed: Vec::new(),
            result_path: None,
            started: None,
            finished: None,
            paused_for: Duration::ZERO,
        }
    }
}

impl Progress {
    pub fn elapsed(&self) -> f32 {
        match self.started {
            Some(s) => (self.finished.unwrap_or_else(Instant::now) - s).saturating_sub(self.paused_for).as_secs_f32(),
            None => 0.0,
        }
    }

    pub fn average(&self) -> f64 {
        let e = self.elapsed() as f64;
        if e <= 0.1 { 0.0 } else { (self.done_bytes.saturating_sub(self.free_bytes)) as f64 / e }
    }

    pub fn speed(&self) -> f64 {
        self.samples.last().map(|s| s.speed).unwrap_or(0.0)
    }

    pub fn fraction(&self) -> f32 {
        if self.total_bytes > 0 {
            (self.done_bytes as f64 / self.total_bytes as f64).min(1.0) as f32
        } else if self.total_files > 0 {
            (self.done_files as f64 / self.total_files as f64).min(1.0) as f32
        } else {
            0.0
        }
    }

    pub fn eta(&self) -> Option<f64> {
        let left = self.total_bytes.saturating_sub(self.done_bytes);
        let recent: Vec<f64> = self.samples.iter().rev().take(12).filter(|s| !s.free).map(|s| s.speed).collect();
        let speed = if recent.is_empty() { self.average() } else { recent.iter().sum::<f64>() / recent.len() as f64 };
        if speed > 1.0 && left > 0 { Some(left as f64 / speed) } else { None }
    }
}

pub struct Job {
    pub id: u64,
    pub spec: Spec,
    pub title: String,
    pub prog: Mutex<Progress>,
    pub pause: AtomicBool,
    pub cancel: AtomicBool,
    /// bytes per second, 0 = no limit
    pub limit: AtomicU64,
    answer: Mutex<Option<(Answer, bool)>>,
    cv: Condvar,
    ctx: egui::Context,
}

impl Job {
    pub fn snapshot(&self) -> Progress {
        self.prog.lock().unwrap().clone()
    }

    pub fn answer(&self, a: Answer, all: bool) {
        *self.answer.lock().unwrap() = Some((a, all));
        self.cv.notify_all();
    }

    pub fn set_paused(&self, p: bool) {
        self.pause.store(p, Ordering::SeqCst);
        self.prog.lock().unwrap().paused = p;
        self.cv.notify_all();
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        self.pause.store(false, Ordering::SeqCst);
        self.cv.notify_all();
    }

    fn repaint(&self) {
        self.ctx.request_repaint_after(Duration::from_millis(50));
    }
}

struct Slots {
    running: Mutex<usize>,
    cv: Condvar,
}

pub struct Manager {
    pub jobs: Vec<Arc<Job>>,
    next: u64,
    slots: Arc<Slots>,
    ctx: egui::Context,
}

impl Manager {
    pub fn new(ctx: egui::Context) -> Self {
        Manager { jobs: Vec::new(), next: 1, slots: Arc::new(Slots { running: Mutex::new(0), cv: Condvar::new() }), ctx }
    }

    pub fn start(&mut self, spec: Spec, limit: u64) -> Arc<Job> {
        let title = title_of(&spec);
        let job = Arc::new(Job {
            id: self.next,
            spec,
            title,
            prog: Mutex::new(Progress::default()),
            pause: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            limit: AtomicU64::new(limit),
            answer: Mutex::new(None),
            cv: Condvar::new(),
            ctx: self.ctx.clone(),
        });
        self.next += 1;
        self.jobs.push(job.clone());
        let slots = self.slots.clone();
        let j = job.clone();
        std::thread::Builder::new()
            .name(format!("ryfile-job-{}", j.id))
            .spawn(move || {
                {
                    let mut r = slots.running.lock().unwrap();
                    while *r >= PARALLEL && !j.cancel.load(Ordering::SeqCst) {
                        r = slots.cv.wait_timeout(r, Duration::from_millis(200)).unwrap().0;
                    }
                    *r += 1;
                }
                run(&j);
                *slots.running.lock().unwrap() -= 1;
                slots.cv.notify_all();
                j.repaint();
            })
            .expect("job thread");
        job
    }

    pub fn clear_finished(&mut self) {
        self.jobs.retain(|j| !j.prog.lock().unwrap().status.finished());
    }
}

fn names(sources: &[PathBuf]) -> String {
    match sources {
        [one] => one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        many => trf("{} items", &[&many.len()]),
    }
}

fn title_of(spec: &Spec) -> String {
    let dest = spec.dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| spec.dest.display().to_string());
    match &spec.op {
        Op::Copy => trf("Copy {} to {}", &[&names(&spec.sources), &dest]),
        Op::Move => trf("Move {} to {}", &[&names(&spec.sources), &dest]),
        Op::Trash => trf("Move {} to the trash", &[&names(&spec.sources)]),
        Op::Delete => trf("Delete {}", &[&names(&spec.sources)]),
        Op::Compress { name, .. } => trf("Compress {} into {}", &[&names(&spec.sources), name]),
        Op::Extract { .. } => trf("Extract {}", &[&names(&spec.sources)]),
        Op::Sync { .. } => trf("Synchronize {} to {}", &[&names(&spec.sources), &dest]),
    }
}

// ---- the worker ----

struct Ctx<'a> {
    job: &'a Job,
    policy: Option<Answer>,
    last_sample: Instant,
    last_bytes: u64,
    last_free: u64,
    window_start: Instant,
    window_bytes: u64,
    pause_started: Option<Instant>,
}

#[derive(Debug)]
enum Stop {
    Cancelled,
}

type R<T> = Result<T, Stop>;

impl Ctx<'_> {
    fn p(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.job.prog.lock().unwrap()
    }

    /// Between two chunks: honours cancel, pause and the speed limit; samples the speed.
    fn checkpoint(&mut self, just: u64) -> R<()> {
        if self.job.cancel.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        if self.job.pause.load(Ordering::SeqCst) {
            let started = Instant::now();
            self.p().paused = true;
            self.job.repaint();
            let mut g = self.job.answer.lock().unwrap();
            while self.job.pause.load(Ordering::SeqCst) && !self.job.cancel.load(Ordering::SeqCst) {
                g = self.job.cv.wait_timeout(g, Duration::from_millis(200)).unwrap().0;
            }
            drop(g);
            let mut p = self.p();
            p.paused = false;
            p.paused_for += started.elapsed();
            drop(p);
            self.last_sample = Instant::now();
            self.window_start = Instant::now();
            self.window_bytes = 0;
            if self.job.cancel.load(Ordering::SeqCst) {
                return Err(Stop::Cancelled);
            }
        }
        let limit = self.job.limit.load(Ordering::Relaxed);
        if limit > 0 && just > 0 {
            self.window_bytes += just;
            let should = Duration::from_secs_f64(self.window_bytes as f64 / limit as f64);
            let el = self.window_start.elapsed();
            if should > el {
                std::thread::sleep((should - el).min(Duration::from_secs(2)));
            }
            if self.window_start.elapsed() > Duration::from_secs(3) {
                self.window_start = Instant::now();
                self.window_bytes = 0;
            }
        }
        self.sample(false);
        Ok(())
    }

    fn sample(&mut self, force: bool) {
        let el = self.last_sample.elapsed();
        if el < SAMPLE_EVERY && !force {
            return;
        }
        let mut p = self.job.prog.lock().unwrap();
        let real = (p.done_bytes - self.last_bytes).saturating_sub(p.free_bytes - self.last_free);
        let free = p.free_bytes > self.last_free && real == 0;
        let speed = real as f64 / el.as_secs_f64().max(0.001);
        let t = p.elapsed();
        p.samples.push(Sample { t, speed, free });
        if p.samples.len() > 4000 {
            // keep the chart light: every other old sample
            let keep: Vec<Sample> = p.samples.iter().enumerate().filter(|(i, _)| i % 2 == 0).map(|(_, s)| s.clone()).collect();
            p.samples = keep;
        }
        if speed > p.peak {
            p.peak = speed;
        }
        self.last_bytes = p.done_bytes;
        self.last_free = p.free_bytes;
        drop(p);
        self.last_sample = Instant::now();
        self.job.repaint();
    }

    fn error(&mut self, path: &Path, msg: String) {
        self.p().errors.push((path.to_path_buf(), msg));
        self.job.repaint();
    }

    /// Asks the user (or the policy) what to do with an existing target.
    fn resolve(&mut self, src: &Path, dst: &Path, sm: &fs::Metadata) -> R<Option<PathBuf>> {
        let dm = match fs::symlink_metadata(dst) {
            Ok(m) => m,
            Err(_) => return Ok(Some(dst.to_path_buf())),
        };
        let info = ConflictInfo { src: src.to_path_buf(), dst: dst.to_path_buf(), src_size: sm.len(), src_mtime: sm.mtime(), dst_size: dm.len(), dst_mtime: dm.mtime() };
        let answer = self.ask(info)?;
        Ok(match answer {
            Answer::Overwrite => Some(dst.to_path_buf()),
            Answer::Skip => None,
            Answer::Rename => {
                let parent = dst.parent().unwrap_or(Path::new("/"));
                Some(fsx::unique_name(parent, &dst.file_name().unwrap_or_default().to_string_lossy()))
            }
            Answer::Newer => {
                if sm.mtime() > dm.mtime() {
                    Some(dst.to_path_buf())
                } else {
                    None
                }
            }
        })
    }

    /// The answer to a conflict: the policy's, or the user's (the job waits for it).
    fn ask(&mut self, info: ConflictInfo) -> R<Answer> {
        if let Some(a) = self.policy {
            return Ok(a);
        }
        *self.job.answer.lock().unwrap() = None;
        {
            let mut p = self.p();
            p.status = Status::Waiting;
            p.conflict = Some(info);
        }
        self.job.ctx.request_repaint();
        let started = Instant::now();
        let mut g = self.job.answer.lock().unwrap();
        while g.is_none() && !self.job.cancel.load(Ordering::SeqCst) {
            g = self.job.cv.wait_timeout(g, Duration::from_millis(200)).unwrap().0;
        }
        let got = g.take();
        drop(g);
        {
            let mut p = self.p();
            p.conflict = None;
            p.status = Status::Running;
            p.paused_for += started.elapsed();
        }
        self.last_sample = Instant::now();
        let Some((a, all)) = got else { return Err(Stop::Cancelled) };
        if all {
            self.policy = Some(a);
        }
        Ok(a)
    }

    fn skip_bytes(&mut self, n: u64, files: u64) {
        let mut p = self.p();
        p.done_bytes += n;
        p.free_bytes += n;
        p.done_files += files;
        p.skipped += files;
    }
}

fn run(job: &Job) {
    {
        let mut p = job.prog.lock().unwrap();
        p.status = Status::Scanning;
        p.started = Some(Instant::now());
    }
    job.repaint();
    let mut cx = Ctx {
        job,
        policy: match job.spec.policy {
            Conflict::Ask => None,
            Conflict::Overwrite => Some(Answer::Overwrite),
            Conflict::Skip => Some(Answer::Skip),
            Conflict::Rename => Some(Answer::Rename),
            Conflict::Newer => Some(Answer::Newer),
        },
        last_sample: Instant::now(),
        last_bytes: 0,
        last_free: 0,
        window_start: Instant::now(),
        window_bytes: 0,
        pause_started: None,
    };
    let _ = cx.pause_started;
    let remote = job.spec.sources.iter().any(|p| crate::vfs::is_remote(p)) || crate::vfs::is_remote(&job.spec.dest);
    let result = match &job.spec.op {
        Op::Copy | Op::Move if remote => rjobs::transfer(&mut cx),
        Op::Sync { base } if remote => rjobs::sync(&mut cx, base),
        Op::Trash | Op::Delete if remote => rjobs::delete(&mut cx),
        Op::Compress { .. } | Op::Extract { .. } if remote => {
            cx.error(&job.spec.dest, tr("Archives on a server: copy them here first").into());
            Ok(())
        }
        Op::Copy | Op::Move => transfer(&mut cx),
        Op::Trash => trash_all(&mut cx),
        Op::Delete => delete_all(&mut cx),
        Op::Compress { name, format, level } => compress(&mut cx, name.clone(), *format, *level),
        Op::Extract { into_folder } => extract(&mut cx, *into_folder),
        Op::Sync { base } => sync(&mut cx, base),
    };
    cx.sample(true);
    let mut p = job.prog.lock().unwrap();
    p.finished = Some(Instant::now());
    p.current.clear();
    p.conflict = None;
    p.status = match result {
        Err(Stop::Cancelled) => Status::Cancelled,
        Ok(()) if p.errors.is_empty() => Status::Done,
        Ok(()) => Status::Failed(trf("{} errors", &[&p.errors.len()])),
    };
}

/// Totals for the progress: bytes and files under the sources (links not followed).
fn scan(cx: &mut Ctx, roots: &[PathBuf]) -> R<()> {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut stack: Vec<PathBuf> = roots.to_vec();
    let mut n = 0u32;
    while let Some(p) = stack.pop() {
        let Ok(m) = fs::symlink_metadata(&p) else { continue };
        files += 1;
        if m.is_dir() {
            if let Ok(rd) = fs::read_dir(&p) {
                stack.extend(rd.flatten().map(|e| e.path()));
            }
        } else if m.is_file() {
            bytes += m.len();
        }
        n += 1;
        if n.is_multiple_of(512) {
            if cx.job.cancel.load(Ordering::SeqCst) {
                return Err(Stop::Cancelled);
            }
            let mut pr = cx.p();
            pr.total_bytes = bytes;
            pr.total_files = files;
            drop(pr);
            cx.job.repaint();
        }
    }
    let mut pr = cx.p();
    pr.total_bytes = bytes;
    pr.total_files = files;
    Ok(())
}

fn transfer(cx: &mut Ctx) -> R<()> {
    let spec = cx.job.spec.clone();
    let moving = spec.op == Op::Move;
    // a folder into itself is refused before anything starts
    let dest_real = fs::canonicalize(&spec.dest).unwrap_or_else(|_| spec.dest.clone());
    for s in &spec.sources {
        let real = fs::canonicalize(s).unwrap_or_else(|_| s.clone());
        if (spec.dest.starts_with(s) || dest_real.starts_with(&real)) && fs::symlink_metadata(s).map(|m| m.is_dir()).unwrap_or(false) {
            cx.error(s, tr("Cannot copy or move a folder into itself").into());
            return Ok(());
        }
    }
    if let Err(e) = fs::create_dir_all(&spec.dest) {
        cx.error(&spec.dest, fsx::describe(&e));
        return Ok(());
    }
    if !fsx::writable(&spec.dest) {
        cx.error(&spec.dest, tr("The destination is not writable").into());
        return Ok(());
    }
    scan(cx, &spec.sources)?;
    cx.p().status = Status::Running;
    let dest_dev = fs::metadata(&spec.dest).map(|m| m.dev()).ok();
    for src in &spec.sources {
        let Ok(sm) = fs::symlink_metadata(src) else {
            cx.error(src, tr("No longer exists").into());
            continue;
        };
        let name = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let same_dir = src.parent() == Some(spec.dest.as_path());
        if same_dir {
            if moving {
                continue;
            }
            // a copy next to the original: "name (2)"
            let target = fsx::unique_name(&spec.dest, &name);
            copy_tree(cx, src, &target, &sm, true)?;
            continue;
        }
        let target = spec.dest.join(&name);
        if moving && Some(sm.dev()) == dest_dev {
            move_rename(cx, src, &target, &sm)?;
            continue;
        }
        let ok = copy_tree(cx, src, &target, &sm, true)?;
        if moving && ok {
            match crate::trash::remove_tree(src) {
                Ok(()) => {}
                Err(e) => cx.error(src, trf("Copied, but the original could not be removed: {}", &[&fsx::describe(&e)])),
            }
        }
    }
    Ok(())
}

/// Moves within one file system: a rename; an existing folder is merged into.
fn move_rename(cx: &mut Ctx, src: &Path, dst: &Path, sm: &fs::Metadata) -> R<()> {
    cx.checkpoint(0)?;
    cx.p().current = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let size = tree_size(src, sm);
    match fsx::rename_noreplace(src, dst) {
        Ok(()) => {
            let mut p = cx.p();
            p.moved.push((src.to_path_buf(), dst.to_path_buf()));
            p.done_bytes += size.0;
            p.free_bytes += size.0;
            p.done_files += size.1;
            return Ok(());
        }
        Err(e) if e.raw_os_error() == Some(libc::EEXIST) || e.raw_os_error() == Some(libc::ENOTEMPTY) => {}
        Err(e) => {
            cx.error(src, fsx::describe(&e));
            return Ok(());
        }
    }
    let dm = fs::symlink_metadata(dst).ok();
    if sm.is_dir() && dm.as_ref().map(|m| m.is_dir()).unwrap_or(false) {
        // merge: move each child, then drop the emptied folder
        let Ok(rd) = fs::read_dir(src) else { return Ok(()) };
        let children: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        for c in children {
            let Ok(cm) = fs::symlink_metadata(&c) else { continue };
            let t = dst.join(c.file_name().unwrap_or_default());
            move_rename(cx, &c, &t, &cm)?;
        }
        let _ = fs::remove_dir(src);
        cx.p().done_files += 1;
        return Ok(());
    }
    match cx.resolve(src, dst, sm)? {
        None => cx.skip_bytes(size.0, size.1),
        Some(target) => {
            if target == dst {
                // a folder replaced, or a folder over a file: the old one to the trash first
                if (dm.as_ref().is_some_and(|m| m.is_dir()) || sm.is_dir()) && !clear_target(cx, src, dst) {
                    cx.skip_bytes(size.0, size.1);
                    return Ok(());
                }
                match fs::rename(src, &target) {
                    Ok(()) => {
                        let mut p = cx.p();
                        p.moved.push((src.to_path_buf(), target.clone()));
                        p.done_bytes += size.0;
                        p.free_bytes += size.0;
                        p.done_files += size.1;
                    }
                    Err(e) => cx.error(src, fsx::describe(&e)),
                }
            } else {
                match fsx::rename_noreplace(src, &target) {
                    Ok(()) => {
                        let mut p = cx.p();
                        p.moved.push((src.to_path_buf(), target.clone()));
                        p.done_bytes += size.0;
                        p.free_bytes += size.0;
                        p.done_files += size.1;
                    }
                    Err(e) => cx.error(src, fsx::describe(&e)),
                }
            }
        }
    }
    Ok(())
}

/// Makes room for an overwrite that replaces a folder (or puts a folder over a file):
/// the old item goes to the trash, never deleted for good, and never when it holds the
/// source itself.
fn clear_target(cx: &mut Ctx, src: &Path, dst: &Path) -> bool {
    let (s, d) = (fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf()), fs::canonicalize(dst).unwrap_or_else(|_| dst.to_path_buf()));
    if s.starts_with(&d) {
        cx.error(src, tr("Cannot overwrite a folder that contains the item itself").into());
        return false;
    }
    match crate::trash::trash(dst) {
        Ok(_) => true,
        Err(e) => {
            cx.error(dst, trf("The existing item could not be moved to the trash: {}", &[&e]));
            false
        }
    }
}

fn tree_size(p: &Path, m: &fs::Metadata) -> (u64, u64) {
    if !m.is_dir() {
        return (if m.is_file() { m.len() } else { 0 }, 1);
    }
    let mut bytes = 0;
    let mut files = 0;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        files += 1;
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) => {
                    files += 1;
                    if m.is_file() {
                        bytes += m.len();
                    }
                }
                Err(_) => {}
            }
        }
    }
    (bytes, files)
}

/// Copies a file, folder or link. `top`: a source the user chose (recorded for undo).
/// Returns whether everything under it was copied.
fn copy_tree(cx: &mut Ctx, src: &Path, dst: &Path, sm: &fs::Metadata, top: bool) -> R<bool> {
    cx.checkpoint(0)?;
    let ft = sm.file_type();
    if ft.is_dir() {
        let existed = match fs::symlink_metadata(dst) {
            Ok(m) if m.is_dir() => true,
            Ok(_) => match cx.resolve(src, dst, sm)? {
                None => {
                    let s = tree_size(src, sm);
                    cx.skip_bytes(s.0, s.1);
                    return Ok(false);
                }
                Some(t) if t == dst => {
                    if !clear_target(cx, src, dst) {
                        return Ok(false);
                    }
                    false
                }
                Some(t) => return copy_tree(cx, src, &t, sm, top),
            },
            Err(_) => false,
        };
        if !existed {
            if let Err(e) = fs::create_dir(dst) {
                cx.error(dst, fsx::describe(&e));
                return Ok(false);
            }
            if top {
                cx.p().created.push(dst.to_path_buf());
            }
        }
        let mut all = true;
        let entries: Vec<PathBuf> = match fs::read_dir(src) {
            Ok(rd) => rd.flatten().map(|e| e.path()).collect(),
            Err(e) => {
                cx.error(src, fsx::describe(&e));
                return Ok(false);
            }
        };
        for c in entries {
            let Ok(cm) = fs::symlink_metadata(&c) else { continue };
            let t = dst.join(c.file_name().unwrap_or_default());
            all &= copy_tree(cx, &c, &t, &cm, false)?;
        }
        let _ = fs::set_permissions(dst, fs::Permissions::from_mode(sm.mode() & 0o7777));
        set_times(dst, sm);
        cx.p().done_files += 1;
        return Ok(all);
    }
    let existed_before = fs::symlink_metadata(dst).is_ok();
    let target = match fs::symlink_metadata(dst) {
        Ok(dm) if dm.is_dir() && !ft.is_dir() => match cx.resolve(src, dst, sm)? {
            None => {
                cx.skip_bytes(sm.len(), 1);
                return Ok(false);
            }
            Some(t) if t == dst => {
                if !clear_target(cx, src, dst) {
                    cx.skip_bytes(sm.len(), 1);
                    return Ok(false);
                }
                t
            }
            Some(t) => t,
        },
        Ok(_) => match cx.resolve(src, dst, sm)? {
            None => {
                cx.skip_bytes(if ft.is_file() { sm.len() } else { 0 }, 1);
                return Ok(false);
            }
            Some(t) => t,
        },
        Err(_) => dst.to_path_buf(),
    };
    if ft.is_symlink() {
        let link = match fs::read_link(src) {
            Ok(l) => l,
            Err(e) => {
                cx.error(src, fsx::describe(&e));
                return Ok(false);
            }
        };
        let _ = fs::remove_file(&target);
        if let Err(e) = std::os::unix::fs::symlink(&link, &target) {
            cx.error(src, fsx::describe(&e));
            return Ok(false);
        }
        let mut p = cx.p();
        p.done_files += 1;
        if top && !(existed_before && target == dst) {
            p.created.push(target);
        }
        return Ok(true);
    }
    if !ft.is_file() {
        cx.error(src, tr("Special files (devices, sockets, pipes) are not copied").into());
        cx.p().done_files += 1;
        return Ok(false);
    }
    let ok = copy_file(cx, src, &target, sm)?;
    if ok && top && !(existed_before && target == dst) {
        cx.p().created.push(target);
    }
    Ok(ok)
}

fn part_name(dst: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let name = dst.file_name().unwrap_or_default().to_string_lossy();
    let mut p = format!(".{name}.ryfile-part-{n}");
    if p.len() > 250 {
        p = format!(".ryfile-part-{}-{n}", std::process::id());
    }
    dst.with_file_name(p)
}

fn copy_file(cx: &mut Ctx, src: &Path, dst: &Path, sm: &fs::Metadata) -> R<bool> {
    let name = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
    {
        let mut p = cx.p();
        p.current = name;
        p.cur_size = sm.len();
        p.cur_done = 0;
    }
    let input = match File::open(src) {
        Ok(f) => f,
        Err(e) => {
            cx.error(src, fsx::describe(&e));
            cx.skip_bytes(sm.len(), 1);
            return Ok(false);
        }
    };
    let part = part_name(dst);
    let _ = fs::remove_file(&part);
    let output = match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part) {
        Ok(f) => f,
        Err(e) => {
            cx.error(dst, fsx::describe(&e));
            cx.skip_bytes(sm.len(), 1);
            return Ok(false);
        }
    };
    let res = copy_data(cx, &input, &output, sm.len());
    let res = match res {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(e),
        Err(stop) => {
            drop(output);
            let _ = fs::remove_file(&part);
            return Err(stop);
        }
    };
    if let Err(e) = res {
        drop(output);
        let _ = fs::remove_file(&part);
        cx.error(src, fsx::describe(&e));
        return Ok(false);
    }
    let _ = output.set_permissions(fs::Permissions::from_mode(sm.mode() & 0o7777));
    set_file_times(&output, sm);
    // a move deletes the original next: the copy must be on disk first
    if cx.job.spec.op == Op::Move
        && let Err(e) = output.sync_all()
    {
        drop(output);
        let _ = fs::remove_file(&part);
        cx.error(dst, fsx::describe(&e));
        return Ok(false);
    }
    drop(output);
    if cx.job.spec.verify {
        cx.p().status = Status::Verifying;
        let same = match (hash_file(cx, src), hash_file(cx, &part)) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        cx.p().status = Status::Running;
        if cx.job.cancel.load(Ordering::SeqCst) {
            let _ = fs::remove_file(&part);
            return Err(Stop::Cancelled);
        }
        if !same {
            let _ = fs::remove_file(&part);
            cx.error(src, tr("Verification failed: the copy differs from the original").into());
            return Ok(false);
        }
    }
    if let Err(e) = fs::rename(&part, dst) {
        let _ = fs::remove_file(&part);
        cx.error(dst, fsx::describe(&e));
        return Ok(false);
    }
    cx.p().done_files += 1;
    Ok(true)
}

fn hash_file(cx: &mut Ctx, p: &Path) -> io::Result<u128> {
    let mut f = File::open(p)?;
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        if cx.job.cancel.load(Ordering::SeqCst) {
            return Err(io::Error::other("cancelled"));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        cx.p().verify_bytes += n as u64;
    }
    Ok(h.digest128())
}

/// The data of one file: reflink, then copy_file_range, then read/write.
fn copy_data(cx: &mut Ctx, input: &File, output: &File, size: u64) -> R<io::Result<()>> {
    // SAFETY: two open descriptors
    let rc = unsafe { libc::ioctl(output.as_raw_fd(), FICLONE as _, input.as_raw_fd()) };
    if rc == 0 {
        let mut p = cx.p();
        p.done_bytes += size;
        p.free_bytes += size;
        p.cur_done = size;
        return Ok(Ok(()));
    }
    let mut done = 0u64;
    let mut use_cfr = true;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let want = CHUNK;
        let n: isize = if use_cfr {
            // SAFETY: valid descriptors, null offsets use the file positions
            let n = unsafe { libc::copy_file_range(input.as_raw_fd(), std::ptr::null_mut(), output.as_raw_fd(), std::ptr::null_mut(), want, 0) };
            if n < 0 {
                let e = io::Error::last_os_error();
                match e.raw_os_error() {
                    Some(libc::EXDEV) | Some(libc::EINVAL) | Some(libc::ENOSYS) | Some(libc::EOPNOTSUPP) | Some(libc::EBADF) if done == 0 => {
                        use_cfr = false;
                        buf = vec![0u8; 1 << 20];
                        continue;
                    }
                    Some(libc::EINTR) => continue,
                    _ => return Ok(Err(e)),
                }
            }
            n
        } else {
            let mut r = input;
            match r.read(&mut buf) {
                Ok(0) => 0,
                Ok(n) => {
                    let mut w = output;
                    if let Err(e) = w.write_all(&buf[..n]) {
                        return Ok(Err(e));
                    }
                    n as isize
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Ok(Err(e)),
            }
        };
        if n == 0 {
            break;
        }
        done += n as u64;
        {
            let mut p = cx.p();
            p.done_bytes += n as u64;
            p.cur_done = done;
        }
        cx.checkpoint(n as u64)?;
    }
    // a file that shrank or grew during the copy: the progress follows what was read
    if done != size {
        let mut p = cx.p();
        if done < size {
            p.done_bytes += size - done;
            p.free_bytes += size - done;
        }
    }
    Ok(Ok(()))
}

fn timespec(sec: i64, nsec: i64) -> libc::timespec {
    libc::timespec { tv_sec: sec as _, tv_nsec: nsec as _ }
}

fn set_file_times(f: &File, m: &fs::Metadata) {
    let ts = [timespec(m.atime(), m.atime_nsec()), timespec(m.mtime(), m.mtime_nsec())];
    // SAFETY: open descriptor, two timespecs
    unsafe { libc::futimens(f.as_raw_fd(), ts.as_ptr()) };
}

fn set_times(p: &Path, m: &fs::Metadata) {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else { return };
    let ts = [timespec(m.atime(), m.atime_nsec()), timespec(m.mtime(), m.mtime_nsec())];
    // SAFETY: valid C string, two timespecs
    unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), ts.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) };
}

fn trash_all(cx: &mut Ctx) -> R<()> {
    let sources = cx.job.spec.sources.clone();
    {
        let mut p = cx.p();
        p.total_files = sources.len() as u64;
        p.status = Status::Running;
    }
    for s in &sources {
        cx.checkpoint(0)?;
        cx.p().current = s.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match crate::trash::trash(s) {
            Ok(to) => cx.p().trashed.push((to, s.clone())),
            Err(e) => cx.error(s, e),
        }
        cx.p().done_files += 1;
    }
    Ok(())
}

fn delete_all(cx: &mut Ctx) -> R<()> {
    let sources = cx.job.spec.sources.clone();
    scan(cx, &sources)?;
    cx.p().status = Status::Running;
    for s in &sources {
        delete_one(cx, s)?;
    }
    Ok(())
}

fn delete_one(cx: &mut Ctx, p: &Path) -> R<()> {
    cx.checkpoint(0)?;
    let Ok(m) = fs::symlink_metadata(p) else { return Ok(()) };
    if m.is_dir() {
        if m.mode() & 0o700 != 0o700 {
            let _ = fs::set_permissions(p, fs::Permissions::from_mode(m.mode() | 0o700));
        }
        if let Ok(rd) = fs::read_dir(p) {
            let kids: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            for k in kids {
                delete_one(cx, &k)?;
            }
        }
        if let Err(e) = fs::remove_dir(p) {
            cx.error(p, fsx::describe(&e));
        }
    } else {
        cx.p().current = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Err(e) = fs::remove_file(p) {
            cx.error(p, fsx::describe(&e));
        }
        let mut pr = cx.p();
        pr.done_bytes += m.len();
        pr.free_bytes += m.len();
    }
    cx.p().done_files += 1;
    Ok(())
}

/// Copies each source to its place below the destination (an `Op::Sync`): folders that are
/// missing are made, a file that is there goes to the trash first (rynas puts it in the
/// recycle bin), then the copy as any other.
fn sync(cx: &mut Ctx, base: &Path) -> R<()> {
    let spec = cx.job.spec.clone();
    scan(cx, &spec.sources)?;
    cx.p().status = Status::Running;
    for src in &spec.sources {
        let Ok(rel) = src.strip_prefix(base) else {
            cx.error(src, tr("Invalid path").into());
            continue;
        };
        let target = spec.dest.join(rel);
        let Ok(sm) = fs::symlink_metadata(src) else {
            cx.error(src, tr("No longer exists").into());
            continue;
        };
        if let Some(parent) = target.parent()
            && let Err(e) = fs::create_dir_all(parent)
        {
            cx.error(&target, fsx::describe(&e));
            continue;
        }
        if let Ok(dm) = fs::symlink_metadata(&target)
            && !(dm.is_dir() && sm.is_dir())
        {
            match crate::trash::trash(&target) {
                Ok(to) => cx.p().trashed.push((to, target.clone())),
                Err(e) => {
                    cx.error(&target, trf("The existing item could not be moved to the trash: {}", &[&e]));
                    let s = tree_size(src, &sm);
                    cx.skip_bytes(s.0, s.1);
                    continue;
                }
            }
        }
        copy_tree(cx, src, &target, &sm, true)?;
    }
    Ok(())
}

fn compress(cx: &mut Ctx, name: String, format: crate::archive::Format, level: crate::archive::Level) -> R<()> {
    let spec = cx.job.spec.clone();
    scan(cx, &spec.sources)?;
    cx.p().status = Status::Running;
    let target = fsx::unique_name(&spec.dest, &name);
    let part = part_name(&target);
    let file = match fs::OpenOptions::new().write(true).create_new(true).mode(0o644).open(&part) {
        Ok(f) => f,
        Err(e) => {
            cx.error(&target, fsx::describe(&e));
            return Ok(());
        }
    };
    let mut zip = match crate::archive::Writer::new(file, format, level) {
        Ok(w) => w,
        Err(e) => {
            let _ = fs::remove_file(&part);
            cx.error(&target, fsx::describe(&e));
            return Ok(());
        }
    };
    let result = (|| -> R<io::Result<()>> {
        for src in &spec.sources {
            let base = src.parent().unwrap_or(Path::new("/"));
            let mut stack = vec![src.clone()];
            while let Some(p) = stack.pop() {
                cx.checkpoint(0)?;
                let Ok(m) = fs::symlink_metadata(&p) else { continue };
                let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().into_owned();
                let r = if m.is_dir() {
                    if let Ok(rd) = fs::read_dir(&p) {
                        let mut kids: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                        kids.sort();
                        kids.reverse();
                        stack.extend(kids);
                    }
                    zip.add_dir(&rel, &m)
                } else if m.file_type().is_symlink() {
                    let t = fs::read_link(&p).unwrap_or_default();
                    zip.add_symlink(&rel, &m, &t)
                } else if m.is_file() {
                    cx.p().current = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    match File::open(&p) {
                        Ok(mut f) => {
                            let job = cx.job;
                            let mut prog = |n: u64| -> io::Result<()> {
                                if job.cancel.load(Ordering::SeqCst) {
                                    return Err(io::Error::other("cancelled"));
                                }
                                job.prog.lock().unwrap().done_bytes += n;
                                Ok(())
                            };
                            let r = zip.add_file(&rel, &m, &mut f, &mut prog);
                            cx.checkpoint(0)?;
                            match r {
                                Ok(true) => {
                                    cx.error(&p, tr("The file got shorter while it was archived: the rest is zeros").into());
                                    Ok(())
                                }
                                Ok(false) => Ok(()),
                                Err(e) => Err(e),
                            }
                        }
                        Err(e) => {
                            cx.error(&p, fsx::describe(&e));
                            Ok(())
                        }
                    }
                } else {
                    Ok(())
                };
                if let Err(e) = r {
                    return Ok(Err(e));
                }
                cx.p().done_files += 1;
            }
        }
        Ok(Ok(()))
    })();
    match result {
        Err(stop) => {
            drop(zip);
            let _ = fs::remove_file(&part);
            Err(stop)
        }
        Ok(Err(e)) => {
            drop(zip);
            let _ = fs::remove_file(&part);
            cx.error(&target, fsx::describe(&e));
            Ok(())
        }
        Ok(Ok(())) => {
            if let Err(e) = zip.finish() {
                let _ = fs::remove_file(&part);
                cx.error(&target, fsx::describe(&e));
                return Ok(());
            }
            match fsx::rename_noreplace(&part, &target) {
                Ok(()) => {
                    let mut p = cx.p();
                    p.created.push(target.clone());
                    p.result_path = Some(target);
                }
                Err(e) => {
                    let _ = fs::remove_file(&part);
                    cx.error(&target, fsx::describe(&e));
                }
            }
            Ok(())
        }
    }
}

/// The tool that extracts an archive: bsdtar (libarchive, on every Arch system), with
/// unrar or 7z for the formats they read better.
fn extract_command(archive: &Path, into: &Path) -> std::process::Command {
    let lower = archive.to_string_lossy().to_lowercase();
    if lower.ends_with(".rar") && crate::open::has("unrar") {
        let mut c = std::process::Command::new("unrar");
        c.arg("x").arg("-o-").arg("-p-").arg("-idq").arg(archive).arg(format!("{}/", into.display()));
        return c;
    }
    if (lower.ends_with(".7z") || lower.ends_with(".rar")) && crate::open::has("7z") {
        let mut c = std::process::Command::new("7z");
        c.arg("x").arg("-y").arg("-p").arg(format!("-o{}", into.display())).arg(archive);
        return c;
    }
    let mut c = std::process::Command::new("bsdtar");
    c.arg("-x").arg("-f").arg(archive).arg("-C").arg(into);
    c
}

fn extract(cx: &mut Ctx, into_folder: bool) -> R<()> {
    let spec = cx.job.spec.clone();
    {
        let mut p = cx.p();
        p.total_files = spec.sources.len() as u64;
        p.total_bytes = spec.sources.iter().filter_map(|s| fs::metadata(s).ok()).map(|m| m.len()).sum();
        p.status = Status::Running;
    }
    for a in &spec.sources {
        cx.checkpoint(0)?;
        let name = a.file_name().unwrap_or_default().to_string_lossy().into_owned();
        cx.p().current = name.clone();
        let size = fs::metadata(a).map(|m| m.len()).unwrap_or(0);
        // always into a hidden folder first: the extractor never overwrites anything
        let staging = part_name(&spec.dest.join(&name));
        if let Err(e) = fs::create_dir(&staging) {
            cx.error(a, fsx::describe(&e));
            continue;
        }
        let mut cmd = extract_command(a, &staging);
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = fs::remove_dir(&staging);
                cx.error(a, trf("Cannot start the extractor: {}", &[&fsx::describe(&e)]));
                continue;
            }
        };
        // stderr read as it comes: a full pipe would stop the extractor
        let err_reader = child.stderr.take().map(|mut s| {
            std::thread::spawn(move || {
                let mut err = String::new();
                let _ = s.read_to_string(&mut err);
                err
            })
        });
        let ok = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.success(),
                Ok(None) => {
                    if cx.job.cancel.load(Ordering::SeqCst) {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = crate::trash::remove_tree(&staging);
                        return Err(Stop::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                    cx.sample(false);
                }
                Err(e) => {
                    let _ = child.kill();
                    cx.error(a, fsx::describe(&e));
                    break false;
                }
            }
        };
        let err = err_reader.and_then(|h| h.join().ok()).unwrap_or_default();
        if !ok {
            let _ = crate::trash::remove_tree(&staging);
            let msg = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(tr("the extractor failed")).trim().to_string();
            let msg = if msg.to_lowercase().contains("passw") || msg.to_lowercase().contains("encrypt") {
                tr("The archive is protected by a password").into()
            } else {
                msg
            };
            cx.error(a, msg);
        } else if into_folder {
            let stem = fsx::split_ext(&name).0.to_string();
            let target = fsx::unique_name(&spec.dest, &stem);
            match fsx::rename_noreplace(&staging, &target) {
                Ok(()) => {
                    let mut p = cx.p();
                    p.created.push(target.clone());
                    p.result_path = Some(target);
                }
                Err(e) => {
                    let _ = crate::trash::remove_tree(&staging);
                    cx.error(a, fsx::describe(&e));
                }
            }
        } else {
            // here: each item moved out; a name already taken keeps both
            let items: Vec<PathBuf> = fs::read_dir(&staging).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            for it in items {
                let n = it.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let target = fsx::unique_name(&spec.dest, &n);
                match fsx::rename_noreplace(&it, &target) {
                    Ok(()) => cx.p().created.push(target),
                    Err(e) => cx.error(&it, fsx::describe(&e)),
                }
            }
            let _ = fs::remove_dir(&staging);
        }
        let mut p = cx.p();
        p.done_bytes += size;
        p.free_bytes += size;
        p.done_files += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(job: &Arc<Job>) -> Progress {
        for _ in 0..30_000 {
            let p = job.snapshot();
            if p.status.finished() {
                return p;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("job did not finish");
    }

    /// Overwriting a folder that holds the source itself must never delete the source.
    #[test]
    fn overwrite_never_eats_the_source() {
        let base = std::env::temp_dir().join(format!("ryfile-ow-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("foo")).unwrap();
        fs::write(base.join("foo/foo"), b"precious").unwrap();
        let mut m = Manager::new(egui::Context::default());
        for op in [Op::Copy, Op::Move] {
            let p = wait(&m.start(Spec { op, sources: vec![base.join("foo/foo")], dest: base.clone(), verify: false, policy: Conflict::Overwrite }, 0));
            assert!(!p.errors.is_empty());
            assert_eq!(fs::read(base.join("foo/foo")).unwrap(), b"precious");
        }
        fs::remove_dir_all(&base).unwrap();
    }

    /// Extracting next to existing files keeps both, never overwrites.
    #[test]
    fn extract_here_keeps_both() {
        if !crate::open::has("bsdtar") {
            return;
        }
        let base = std::env::temp_dir().join(format!("ryfile-ex-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("src")).unwrap();
        fs::write(base.join("src/a.txt"), b"new").unwrap();
        let mut m = Manager::new(egui::Context::default());
        let p = wait(&m.start(
            Spec { op: Op::Compress { name: "x.zip".into(), format: Default::default(), level: Default::default() }, sources: vec![base.join("src/a.txt")], dest: base.clone(), verify: false, policy: Conflict::Ask },
            0,
        ));
        assert_eq!(p.status, Status::Done);
        fs::write(base.join("a.txt"), b"old").unwrap();
        let p = wait(&m.start(
            Spec { op: Op::Extract { into_folder: false }, sources: vec![base.join("x.zip")], dest: base.clone(), verify: false, policy: Conflict::Ask },
            0,
        ));
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        assert_eq!(fs::read(base.join("a.txt")).unwrap(), b"old");
        assert_eq!(fs::read(base.join("a (2).txt")).unwrap(), b"new");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn copy_move_conflict() {
        let base = std::env::temp_dir().join(format!("ryfile-jobs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let a = base.join("a");
        let b = base.join("b");
        fs::create_dir_all(a.join("sub")).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("sub/x.txt"), vec![7u8; 3 * CHUNK + 5]).unwrap();
        fs::write(a.join("y.txt"), b"hello").unwrap();
        std::os::unix::fs::symlink("y.txt", a.join("link")).unwrap();
        let mut m = Manager::new(egui::Context::default());
        let spec = Spec { op: Op::Copy, sources: vec![a.clone()], dest: b.clone(), verify: true, policy: Conflict::Ask };
        let p = wait(&m.start(spec.clone(), 0));
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        assert_eq!(fs::read(b.join("a/sub/x.txt")).unwrap().len(), 3 * CHUNK + 5);
        assert_eq!(fs::read_link(b.join("a/link")).unwrap(), PathBuf::from("y.txt"));
        // again: the file conflicts; skip all
        let job = m.start(spec, 0);
        let mut answered = false;
        for _ in 0..500 {
            if job.snapshot().conflict.is_some() {
                job.answer(Answer::Skip, true);
                answered = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(answered);
        let p = wait(&job);
        assert_eq!(p.status, Status::Done);
        assert!(p.skipped >= 2);
        // move back into a new folder
        let c = base.join("c");
        let p = wait(&m.start(Spec { op: Op::Move, sources: vec![b.join("a")], dest: c.clone(), verify: false, policy: Conflict::Ask }, 0));
        assert_eq!(p.status, Status::Done);
        assert!(c.join("a/y.txt").exists() && !b.join("a").exists());
        // copy next to itself
        let p = wait(&m.start(Spec { op: Op::Copy, sources: vec![c.join("a/y.txt")], dest: c.join("a"), verify: false, policy: Conflict::Ask }, 0));
        assert_eq!(p.status, Status::Done);
        assert!(c.join("a/y (2).txt").exists());
        // compress
        let p = wait(&m.start(
            Spec { op: Op::Compress { name: "out.zip".into(), format: Default::default(), level: Default::default() }, sources: vec![c.join("a")], dest: base.clone(), verify: false, policy: Conflict::Ask },
            0,
        ));
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        assert!(base.join("out.zip").exists());
        // extract it
        if crate::open::has("bsdtar") {
            let p = wait(&m.start(
                Spec { op: Op::Extract { into_folder: true }, sources: vec![base.join("out.zip")], dest: base.clone(), verify: false, policy: Conflict::Ask },
                0,
            ));
            assert_eq!(p.status, Status::Done, "{:?}", p.errors);
            assert!(base.join("out/a/sub/x.txt").exists());
        }
        // delete
        let p = wait(&m.start(Spec { op: Op::Delete, sources: vec![c.clone()], dest: base.clone(), verify: false, policy: Conflict::Ask }, 0));
        assert_eq!(p.status, Status::Done);
        assert!(!c.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    /// Round trip through a real server: the connection named in RYFILE_TEST_CONN (a saved
    /// SFTP or SMB connection with a writable /tmp or share folder in RYFILE_TEST_DIR).
    #[test]
    #[ignore]
    fn remote_round_trip() {
        let Ok(name) = std::env::var("RYFILE_TEST_CONN") else { return };
        let dir = std::env::var("RYFILE_TEST_DIR").unwrap_or_else(|_| "tmp".into());
        let c = crate::vfs::connections().into_iter().find(|c| c.name == name).expect("no such connection");
        let mut parts: Vec<String> = dir.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
        parts.push(format!("ryfile-test-{}", std::process::id()));
        let remote_dir = crate::conns::join(&c.id, &parts);
        crate::vfs::mkdir(&remote_dir).unwrap();
        let base = std::env::temp_dir().join(format!("ryfile-rt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("tree/sub")).unwrap();
        let big: Vec<u8> = (0..5_000_000u32).map(|i| (i * 7 % 251) as u8).collect();
        fs::write(base.join("tree/big.bin"), &big).unwrap();
        fs::write(base.join("tree/sub/small.txt"), b"hello").unwrap();
        fs::create_dir_all(base.join("back")).unwrap();
        let mut m = Manager::new(egui::Context::default());
        // up, verified
        let p = wait(&m.start(Spec { op: Op::Copy, sources: vec![base.join("tree")], dest: remote_dir.clone(), verify: true, policy: Conflict::Ask }, 0));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(p.status, Status::Done);
        // again: the conflict policy skips
        let p = wait(&m.start(Spec { op: Op::Copy, sources: vec![base.join("tree")], dest: remote_dir.clone(), verify: false, policy: Conflict::Skip }, 0));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert!(p.skipped >= 2);
        // a move on the server: a rename
        let moved = remote_dir.join("moved");
        crate::vfs::mkdir(&moved).unwrap();
        let p = wait(&m.start(Spec { op: Op::Move, sources: vec![remote_dir.join("tree/sub")], dest: moved.clone(), verify: false, policy: Conflict::Ask }, 0));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(p.moved.len(), 1);
        // down
        let p = wait(&m.start(Spec { op: Op::Copy, sources: vec![remote_dir.join("tree"), moved.join("sub")], dest: base.join("back"), verify: false, policy: Conflict::Ask }, 0));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(fs::read(base.join("back/tree/big.bin")).unwrap(), big);
        assert_eq!(fs::read(base.join("back/sub/small.txt")).unwrap(), b"hello");
        // overwrite through a replace
        fs::write(base.join("tree/big.bin"), b"short now").unwrap();
        let p = wait(&m.start(Spec { op: Op::Copy, sources: vec![base.join("tree/big.bin")], dest: remote_dir.join("tree"), verify: false, policy: Conflict::Overwrite }, 0));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(crate::vfs::read_head(&remote_dir.join("tree/big.bin"), 100).unwrap(), b"short now");
        let names: Vec<String> = crate::vfs::list(&remote_dir.join("tree")).entries.into_iter().map(|e| e.name).collect();
        assert!(names.iter().all(|n| !n.contains("ryfile-part") && !n.contains("ryfile-aside")), "{names:?}");
        // a synchronization: a new file deep in new folders, and one replaced
        fs::create_dir_all(base.join("tree/new/deep")).unwrap();
        fs::write(base.join("tree/new/deep/n.txt"), b"new").unwrap();
        fs::write(base.join("tree/sub/small.txt"), b"hello again").unwrap();
        let sources = vec![base.join("tree/new/deep/n.txt"), base.join("tree/sub/small.txt")];
        let p = wait(&m.start(Spec { op: Op::Sync { base: base.clone() }, sources, dest: remote_dir.clone(), verify: false, policy: Conflict::Overwrite }, 0));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(crate::vfs::read_head(&remote_dir.join("tree/new/deep/n.txt"), 100).unwrap(), b"new");
        assert_eq!(crate::vfs::read_head(&remote_dir.join("tree/sub/small.txt"), 100).unwrap(), b"hello again");
        // and away
        let p = wait(&m.start(Spec { op: Op::Delete, sources: vec![remote_dir.clone()], dest: PathBuf::new(), verify: false, policy: Conflict::Ask }, 0));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert!(!crate::vfs::exists(&remote_dir));
        fs::remove_dir_all(&base).unwrap();
    }

    /// A synchronization copies each item to its place, making the folders above it.
    #[test]
    fn sync_lands_at_the_same_paths() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::create_dir_all(a.join("x/y")).unwrap();
        fs::create_dir_all(a.join("whole/in")).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("x/y/f.txt"), b"f").unwrap();
        fs::write(a.join("whole/in/g.txt"), b"g").unwrap();
        let mut m = Manager::new(egui::Context::default());
        let spec = Spec { op: Op::Sync { base: a.clone() }, sources: vec![a.join("x/y/f.txt"), a.join("whole")], dest: b.clone(), verify: false, policy: Conflict::Overwrite };
        let p = wait(&m.start(spec, 0));
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        assert_eq!(fs::read(b.join("x/y/f.txt")).unwrap(), b"f");
        assert_eq!(fs::read(b.join("whole/in/g.txt")).unwrap(), b"g");
        assert!(!b.join("x/y/g.txt").exists());
    }

    /// A tar.zst archive keeps permissions and links, and extracts again.
    #[test]
    fn tar_zst_round_trip() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().to_path_buf();
        fs::create_dir_all(base.join("pack/sub")).unwrap();
        fs::write(base.join("pack/sub/run.sh"), b"#!/bin/sh\necho hi\n").unwrap();
        fs::set_permissions(base.join("pack/sub/run.sh"), fs::Permissions::from_mode(0o750)).unwrap();
        std::os::unix::fs::symlink("sub/run.sh", base.join("pack/link")).unwrap();
        let mut m = Manager::new(egui::Context::default());
        let op = Op::Compress { name: "pack.tar.zst".into(), format: crate::archive::Format::TarZst, level: crate::archive::Level::Fast };
        let p = wait(&m.start(Spec { op, sources: vec![base.join("pack")], dest: base.clone(), verify: false, policy: Conflict::Ask }, 0));
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        assert!(base.join("pack.tar.zst").exists());
        if !crate::open::has("bsdtar") {
            return;
        }
        let out = base.join("out");
        fs::create_dir(&out).unwrap();
        let p = wait(&m.start(Spec { op: Op::Extract { into_folder: true }, sources: vec![base.join("pack.tar.zst")], dest: out.clone(), verify: false, policy: Conflict::Ask }, 0));
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        let run = out.join("pack/pack/sub/run.sh");
        assert_eq!(fs::read(&run).unwrap(), b"#!/bin/sh\necho hi\n");
        assert_eq!(fs::metadata(&run).unwrap().permissions().mode() & 0o777, 0o750);
        assert_eq!(fs::read_link(out.join("pack/pack/link")).unwrap(), PathBuf::from("sub/run.sh"));
    }
}
