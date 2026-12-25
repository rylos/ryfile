//! Transfers and other long operations, each on its own thread: copy and move with a
//! reflink first (instant on btrfs, xfs and bcachefs), then copy_file_range; pause,
//! speed limit, conflicts, optional xxh3 verification; trash, delete, compress, extract.
//! Jobs that use the same disk or server wait for each other (jobqueue.rs).

use crate::config::Conflict;
use crate::egui;
use crate::fsx;
use crate::i18n::{tr, trf};
use crate::joblist::{Copied, FileState, Files, Retry};
use crate::jobqueue::Queue;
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

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Copy,
    Move,
    Trash,
    Delete,
    Compress {
        name: String,
        format: crate::archive::Format,
        level: crate::archive::Level,
    },
    Extract {
        into_folder: bool,
    },
    /// items inside one archive (`sources`, paths below the archive file) taken out into
    /// `dest`, as rynas's copy out of an archive: an extraction of those members
    ExtractMembers,
    /// the synchronization of two folders: every source lies below `base` and lands at the
    /// same relative path below `dest`, over what is there (its old version to the trash).
    /// `expect`: both sides of each item as the comparison saw them, by relative path; an
    /// item that is no longer so is skipped
    Sync {
        base: PathBuf,
        expect: std::collections::BTreeMap<PathBuf, Expect>,
    },
}

/// A side of a synchronized item as the comparison saw it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    pub size: u64,
    pub mtime: i64,
    pub dir: bool,
}

/// Both sides of a synchronized item as the comparison saw them; `None`: not there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Expect {
    pub src: Option<Seen>,
    pub dst: Option<Seen>,
}

impl Expect {
    /// Whether both sides are still as seen: the same kind, a file the same size and date
    /// (a folder is merged into, its date does not count), and nothing where nothing was.
    pub fn holds(&self, src: Option<Seen>, dst: Option<Seen>) -> bool {
        fn same(was: Option<Seen>, now: Option<Seen>) -> bool {
            match (was, now) {
                (None, None) => true,
                (Some(w), Some(n)) => w.dir == n.dir && (w.dir || (w.size == n.size && w.mtime == n.mtime)),
                _ => false,
            }
        }
        same(self.src, src) && same(self.dst, dst)
    }
}

/// One folder inside the other, or the same: a synchronization between them would write
/// into what it reads.
pub fn nested(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// A path a synchronization may take below its folders: plain names only, nothing that
/// leads out of them.
fn plain_rel(rel: &Path) -> bool {
    !rel.as_os_str().is_empty() && rel.components().all(|c| matches!(c, std::path::Component::Normal(_)))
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

/// What a running job is at, for the window's words ([`crate::xfertext::phase`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Step {
    /// the operation itself (the data of a copy)
    #[default]
    Work,
    /// a move within one file system or server
    Rename,
    /// a copy the server makes by itself
    OnServer,
    /// all handed over: waiting for the disk or the server to have written it
    Flush,
    /// the original of a move, after its copy
    Remove,
    /// the connection broke, a new one is being made
    Reconnect,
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

#[derive(Clone, Debug)]
pub struct Progress {
    pub status: Status,
    pub step: Step,
    /// what is copied may not fit: (bytes needed, bytes free), when the copy started
    pub short_of_room: Option<(u64, u64)>,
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
    /// the cumulative counters every [`SAMPLE_EVERY`] while running, `[ms since the start,
    /// done_bytes, done_files, verify_bytes, free_bytes]` (rynas's samples): none while paused
    /// or waiting for an answer, so a pause is a hole with nothing moved across it
    pub samples: Vec<crate::xferchart::Sample>,
    /// bytes read by the verification (of the copy: each file counts once)
    pub verify_bytes: u64,
    /// bytes no verification will read (skipped, renamed, failed): counted as verified
    pub verify_skip: u64,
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
    /// paused or waiting for an answer since then
    pub halted_since: Option<Instant>,
    /// the archives that could not be extracted for want of their password (rynas's
    /// `need_password`): the window asks for it and runs the job again on them
    pub locked: Vec<PathBuf>,
    /// the password given was not the archive's
    pub wrong_password: bool,
}

impl Default for Progress {
    fn default() -> Self {
        Progress {
            status: Status::Queued,
            step: Step::Work,
            short_of_room: None,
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
            verify_bytes: 0,
            verify_skip: 0,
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
            halted_since: None,
            locked: Vec::new(),
            wrong_password: false,
        }
    }
}

impl Progress {
    pub fn elapsed(&self) -> f32 {
        (self.active_ms() / 1000.0) as f32
    }

    /// The time it has run, in ms: pauses and questions left out (the current one too).
    pub fn active_ms(&self) -> f64 {
        let Some(s) = self.started else { return 0.0 };
        let end = self.finished.or(self.halted_since).unwrap_or_else(Instant::now);
        end.saturating_duration_since(s).saturating_sub(self.paused_for).as_secs_f64() * 1000.0
    }

    /// The end of a pause or a question: its time is left out of the active time.
    fn resume(&mut self) {
        if let Some(h) = self.halted_since.take() {
            self.paused_for += h.elapsed();
        }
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
    /// an extraction's archive password: in memory only, never shown or logged
    password: Option<String>,
    /// the files, one by one (a copy, a move, a synchronization)
    pub files: Mutex<Files>,
    /// no questions: a name that is there already is skipped and noted
    pub unattended: AtomicBool,
    /// a second try of what failed
    retry: Option<Retry>,
    queue: Arc<Queue>,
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

    /// Whether the files are listed one by one.
    pub fn lists_files(&self) -> bool {
        matches!(self.spec.op, Op::Copy | Op::Move | Op::Sync { .. })
    }

    /// Whether something failed that can be tried again.
    pub fn can_retry(&self) -> bool {
        self.lists_files() && self.prog.lock().unwrap().status.finished() && !self.files.lock().unwrap().failed.is_empty()
    }

    pub fn set_unattended(&self, on: bool) {
        self.unattended.store(on, Ordering::SeqCst);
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

pub struct Manager {
    pub jobs: Vec<Arc<Job>>,
    next: u64,
    pub queue: Arc<Queue>,
    ctx: egui::Context,
}

impl Manager {
    pub fn new(ctx: egui::Context) -> Self {
        Manager { jobs: Vec::new(), next: 1, queue: Arc::new(Queue::default()), ctx }
    }

    pub fn start(&mut self, spec: Spec, limit: u64) -> Arc<Job> {
        self.start_with(spec, limit, None)
    }

    /// The failed extraction `id` again with the archive's password (rynas's retry with
    /// `password`): on the archives that wanted one only; the failed job leaves the list.
    pub fn retry_with_password(&mut self, id: u64, password: String) -> Option<Arc<Job>> {
        let i = self.jobs.iter().position(|j| j.id == id)?;
        let old = self.jobs.remove(i);
        let locked = old.prog.lock().unwrap().locked.clone();
        let mut spec = old.spec.clone();
        if matches!(spec.op, Op::Extract { .. }) && !locked.is_empty() {
            spec.sources = locked;
        }
        Some(self.start_with(spec, old.limit.load(Ordering::Relaxed), Some(password)))
    }

    /// Tries again what failed in job `id`, each item to where it was going; the failed job
    /// leaves the list.
    pub fn retry_failed(&mut self, id: u64) -> Option<Arc<Job>> {
        let i = self.jobs.iter().position(|j| j.id == id && j.can_retry())?;
        let old = self.jobs.remove(i);
        let files = old.files.lock().unwrap();
        let mut spec = old.spec.clone();
        spec.sources = files.failed.iter().map(|(s, _)| s.clone()).collect();
        // what a synchronization replaces is in the trash by now: the rest is a copy
        if matches!(spec.op, Op::Sync { .. }) {
            spec.op = Op::Copy;
        }
        let mut retry = old.retry.clone().unwrap_or_default();
        retry.pairs = files.failed.iter().cloned().collect();
        if spec.op == Op::Move {
            if retry.roots.is_empty() {
                retry.roots = old.spec.sources.clone();
            }
            retry.copied.extend(files.copied.iter().cloned());
        }
        let unattended = old.unattended.load(Ordering::Relaxed);
        Some(self.launch(spec, old.limit.load(Ordering::Relaxed), None, Some(retry), unattended))
    }

    /// A job; `password`: an extraction's archive password.
    pub fn start_with(&mut self, spec: Spec, limit: u64, password: Option<String>) -> Arc<Job> {
        self.launch(spec, limit, password, None, false)
    }

    fn launch(&mut self, mut spec: Spec, limit: u64, password: Option<String>, retry: Option<Retry>, unattended: bool) -> Arc<Job> {
        // every job passes here, whoever chose its items (selection, search results, a drop,
        // another app's clipboard): what lies inside a folder also chosen goes along with it,
        // and is not done a second time. Archives to extract are each their own, an archive
        // inside another one included.
        if !matches!(spec.op, Op::Extract { .. }) {
            spec.sources = crate::fsx::outermost(&spec.sources);
        }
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
            password,
            files: Mutex::new(Files::default()),
            unattended: AtomicBool::new(unattended),
            retry,
            queue: self.queue.clone(),
        });
        self.next += 1;
        self.jobs.push(job.clone());
        self.queue.add(job.id, &job.spec, job.retry.as_ref().map(|r| &r.pairs));
        let queue = self.queue.clone();
        let j = job.clone();
        std::thread::Builder::new()
            .name(format!("ryfile-job-{}", j.id))
            .spawn(move || {
                queue.set_keys(j.id, crate::jobqueue::keys(&j.spec), crate::jobqueue::Uses::real(&j.spec, j.retry.as_ref().map(|r| &r.pairs)));
                let held = || {
                    // how much it is, for the list of what waits
                    let j = j.clone();
                    let _ = std::thread::Builder::new().name(format!("ryfile-size-{}", j.id)).spawn(move || measure(&j));
                };
                match queue.turn(j.id, &j.cancel, held) {
                    Some(_turn) => run(&j),
                    None => {
                        let mut p = j.prog.lock().unwrap();
                        p.status = Status::Cancelled;
                        p.finished = Some(Instant::now());
                    }
                }
                j.repaint();
            })
            .expect("job thread");
        job
    }

    /// Cancels job `id` and all that wait. Those first: with the running one gone, one of
    /// them could start before its own turn to be cancelled.
    pub fn cancel_all(&self, id: u64) {
        let (waiting, running): (Vec<_>, Vec<_>) = self.jobs.iter().partition(|j| j.prog.lock().unwrap().status == Status::Queued);
        waiting.iter().for_each(|j| j.cancel());
        running.iter().filter(|j| j.id == id).for_each(|j| j.cancel());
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
        Op::ExtractMembers => trf("Extract {} to {}", &[&names(&spec.sources), &dest]),
        Op::Sync { .. } => trf("Synchronize {} to {}", &[&names(&spec.sources), &dest]),
    }
}

// ---- the worker ----

struct Ctx<'a> {
    job: &'a Job,
    policy: Option<Answer>,
    last_sample: Option<Instant>,
    window_start: Instant,
    window_bytes: u64,
    /// the last item was skipped because its name was there, without asking
    exists: bool,
    /// where the last file went: another name than asked when both were kept
    landed: PathBuf,
    /// a move that copies: the originals to take away once the copies are on the disk
    pending: Vec<Pending>,
    settled: Instant,
    /// a server no longer answers: what is left is not tried, only noted for another try
    lost: bool,
    /// the server does not rename between these two places
    no_renames: bool,
}

/// An item that a move has copied, its originals still there.
struct Pending {
    root: PathBuf,
    copied: Vec<Copied>,
    /// a folder that may keep something on purpose: nothing is said of it
    quiet: bool,
}

/// The originals of a move are taken away this often, the copies written out first.
const SETTLE_EVERY: Duration = Duration::from_secs(5);

/// How things stood before an item, to tell afterwards what it has come to.
struct Before {
    errors: usize,
    failed: usize,
    skipped: u64,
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
        // the speed limit first: the bytes just moved take their time before a pause's sample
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
        if self.job.pause.load(Ordering::SeqCst) {
            // a sample where the pause starts and one where it ends: the chart finds the
            // pause as a gap with nothing moved across it
            self.sample(true);
            {
                let mut p = self.p();
                p.paused = true;
                p.halted_since = Some(Instant::now());
            }
            self.job.queue.set_idle(self.job.id, true);
            self.job.repaint();
            let mut g = self.job.answer.lock().unwrap();
            while self.job.pause.load(Ordering::SeqCst) && !self.job.cancel.load(Ordering::SeqCst) {
                g = self.job.cv.wait_timeout(g, Duration::from_millis(200)).unwrap().0;
            }
            drop(g);
            self.job.queue.set_idle(self.job.id, false);
            let mut p = self.p();
            p.paused = false;
            p.resume();
            drop(p);
            self.sample(true);
            self.window_start = Instant::now();
            self.window_bytes = 0;
            if self.job.cancel.load(Ordering::SeqCst) {
                return Err(Stop::Cancelled);
            }
        }
        self.sample(false);
        Ok(())
    }

    /// Records the counters (rynas's `Job::sample`): at most every [`SAMPLE_EVERY`], at once
    /// with `force` (where a pause or a question starts and ends, at the end).
    fn sample(&mut self, force: bool) {
        let mut p = self.job.prog.lock().unwrap();
        let Some(start) = p.started else { return };
        // what moved after a pause or a question was asked belongs to the sample where it
        // started: no progress across the pause
        if !force && (p.paused || p.status == Status::Waiting) {
            let row = [p.done_bytes, p.done_files, p.verify_bytes, p.free_bytes];
            if let Some(last) = p.samples.last_mut() {
                last[1..].copy_from_slice(&row);
            }
            return;
        }
        if !force && self.last_sample.is_some_and(|t| t.elapsed() < SAMPLE_EVERY) {
            return;
        }
        self.last_sample = Some(Instant::now());
        let row = [start.elapsed().as_millis() as u64, p.done_bytes, p.done_files, p.verify_bytes, p.free_bytes];
        p.samples.push(row);
        if p.samples.len() > MAX_SAMPLES {
            thin_samples(&mut p.samples);
        }
        drop(p);
        self.job.repaint();
    }

    /// The items to transfer, each with where it goes when that is not its name below the
    /// destination (a second try).
    fn target(&self, src: &Path) -> Option<PathBuf> {
        self.job.retry.as_ref().and_then(|r| r.pairs.get(src).cloned())
    }

    fn list(&mut self, path: &Path, size: u64) {
        if self.job.lists_files() {
            self.job.files.lock().unwrap().add(path, size);
        }
    }

    /// An item's turn: none when the user took it out.
    fn enter(&mut self, src: &Path, dir: bool, size: u64) -> Option<Before> {
        if !dir {
            let mut f = self.job.files.lock().unwrap();
            if f.skips(src) {
                f.set(src, FileState::Skipped);
                drop(f);
                self.skip_bytes(size, 1);
                return None;
            }
            f.set(src, FileState::Running);
        }
        self.exists = false;
        let failed = self.job.files.lock().unwrap().failed.len();
        let p = self.p();
        Some(Before { errors: p.errors.len(), failed, skipped: p.skipped })
    }

    /// Notes what an item has come to. The deepest one that failed is the one to try again.
    fn leave(&mut self, src: &Path, dst: &Path, dir: bool, ok: bool, before: Before) {
        let error = {
            let p = self.p();
            (p.errors.len() > before.errors).then(|| p.errors.last().map(|e| e.1.clone())).flatten()
        };
        let mut f = self.job.files.lock().unwrap();
        let state = match (ok, &error) {
            (true, _) => FileState::Done,
            (false, Some(_)) => FileState::Failed,
            (false, None) if self.exists => FileState::Exists,
            (false, None) => FileState::Skipped,
        };
        let deepest = f.failed.len() == before.failed;
        if state == FileState::Failed && deepest {
            f.failed.push((src.to_path_buf(), dst.to_path_buf()));
        }
        if !dir {
            if let Some(r) = f.set(src, state) {
                r.error = error;
            }
        } else if !ok && (state != FileState::Failed || deepest) {
            f.set_below(src, state);
        }
    }

    /// Notes a file that has been copied by a move, its original still there.
    fn note_copied(&self, src: &Path, was: Seen) {
        if self.job.spec.op == Op::Move && !was.dir {
            self.job.files.lock().unwrap().copied.push(Copied { src: src.to_path_buf(), dst: self.landed.clone(), was });
        }
    }

    /// How many files of a move still have their original, to give to [`Ctx::arrived`].
    fn copied(&self) -> usize {
        self.job.files.lock().unwrap().copied.len()
    }

    /// `root` has been copied whole, with what was noted from `mark` on: its originals go at
    /// the next [`rjobs::settle`].
    fn arrived(&mut self, root: &Path, mark: usize) {
        let copied = {
            let mut f = self.job.files.lock().unwrap();
            let mark = mark.min(f.copied.len());
            f.copied.split_off(mark)
        };
        self.pending.push(Pending { root: root.to_path_buf(), copied, quiet: false });
    }

    /// Nothing could be done: every item is noted, to be tried again.
    fn none_done(&mut self) {
        let spec = &self.job.spec;
        if !matches!(spec.op, Op::Copy | Op::Move) {
            return;
        }
        let all = spec.sources.iter().filter(|s| s.parent() != Some(spec.dest.as_path()));
        let pairs: Vec<_> = all.filter_map(|s| Some((s.clone(), self.target(s).unwrap_or(spec.dest.join(s.file_name()?))))).collect();
        self.job.files.lock().unwrap().failed = pairs;
    }

    /// The items of a folder; one that cannot be read is an error (then the folder is not
    /// whole: `false`).
    fn kids(&mut self, dir: &Path) -> (Vec<PathBuf>, bool) {
        let (mut kids, mut whole) = (Vec::new(), true);
        match fs::read_dir(dir) {
            Ok(rd) => {
                for e in rd {
                    match e {
                        Ok(e) => kids.push(e.path()),
                        Err(e) => {
                            self.error(dir, fsx::describe(&e));
                            whole = false;
                        }
                    }
                }
            }
            Err(e) => {
                self.error(dir, fsx::describe(&e));
                whole = false;
            }
        }
        by_name(&mut kids);
        (kids, whole)
    }

    fn step(&mut self, s: Step) {
        self.p().step = s;
        self.job.repaint();
    }

    fn error(&mut self, path: &Path, msg: String) {
        self.p().errors.push((path.to_path_buf(), msg));
        self.job.repaint();
    }

    /// Asks the user (or the policy) what to do with an existing target.
    fn resolve(&mut self, src: &Path, dst: &Path, sm: &fs::Metadata) -> R<Option<PathBuf>> {
        self.resolve_as(src, dst, sm)
    }

    /// [`Ctx::resolve`] with `shown` as the source the question names (an item extracted
    /// out of an archive: its path in the archive, not the hidden folder it came out in).
    fn resolve_as(&mut self, shown: &Path, dst: &Path, sm: &fs::Metadata) -> R<Option<PathBuf>> {
        let dm = match fs::symlink_metadata(dst) {
            Ok(m) => m,
            Err(_) => return Ok(Some(dst.to_path_buf())),
        };
        let info = ConflictInfo {
            src: shown.to_path_buf(),
            dst: dst.to_path_buf(),
            src_size: sm.len(),
            src_mtime: sm.mtime(),
            dst_size: dm.len(),
            dst_mtime: dm.mtime(),
        };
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
        if self.job.unattended.load(Ordering::SeqCst) {
            self.exists = true;
            return Ok(Answer::Skip);
        }
        *self.job.answer.lock().unwrap() = None;
        self.sample(true);
        {
            let mut p = self.p();
            p.status = Status::Waiting;
            p.conflict = Some(info);
            p.halted_since = Some(Instant::now());
        }
        self.job.queue.set_idle(self.job.id, true);
        self.job.ctx.request_repaint();
        let mut g = self.job.answer.lock().unwrap();
        while g.is_none() && !self.job.cancel.load(Ordering::SeqCst) && !self.job.unattended.load(Ordering::SeqCst) {
            g = self.job.cv.wait_timeout(g, Duration::from_millis(200)).unwrap().0;
        }
        let got = g.take();
        drop(g);
        self.job.queue.set_idle(self.job.id, false);
        {
            let mut p = self.p();
            p.conflict = None;
            p.status = Status::Running;
            p.resume();
        }
        self.sample(true);
        let Some((a, all)) = got else {
            // "no questions" turned on while this one was asked
            if self.job.cancel.load(Ordering::SeqCst) {
                return Err(Stop::Cancelled);
            }
            self.exists = true;
            return Ok(Answer::Skip);
        };
        if all {
            self.policy = Some(a);
        }
        Ok(a)
    }

    fn skip_bytes(&mut self, n: u64, files: u64) {
        self.free(n, false);
        let mut p = self.p();
        p.done_files += files;
        p.skipped += files;
    }

    /// A verification pass read from `prev` to `now` of a file; it started at `from` of the
    /// file's two passes, which together count the file's size once.
    fn verified(&mut self, from: u64, prev: u64, now: u64) {
        self.p().verify_bytes += (from + now) / 2 - (from + prev) / 2;
    }

    /// `n` bytes done without moving data (skipped, cloned, renamed, failed): free for the
    /// speed; verified too, unless a verification will read them (`checked`).
    fn free(&mut self, n: u64, checked: bool) {
        let verify = self.job.spec.verify;
        let mut p = self.p();
        p.done_bytes += n;
        p.free_bytes += n;
        if verify && !checked {
            p.verify_skip += n;
        }
    }
}

/// Speed series cap per job: past it the older samples are thinned ([`thin_samples`]).
const MAX_SAMPLES: usize = 2400;

/// Brings a speed series back under [`MAX_SAMPLES`] (rynas's `thin_samples`): the most recent
/// quarter stays sharp, the older samples keep an even spacing (the first one always stays),
/// the smallest power-of-two multiple of [`SAMPLE_EVERY`] that fits them in half the cap. The
/// spacing only grows with the job, so a long job keeps its whole history at one resolution.
fn thin_samples(samples: &mut Vec<crate::xferchart::Sample>) {
    let recent = MAX_SAMPLES / 4;
    if samples.len() <= recent + 1 {
        return;
    }
    let cut = samples.len() - recent;
    let span = samples[cut - 1][0].saturating_sub(samples[0][0]);
    let mut grain = SAMPLE_EVERY.as_millis() as u64;
    while span / grain > (MAX_SAMPLES / 2) as u64 - 1 {
        grain *= 2;
    }
    // both ends of a pause (a gap wider than the spacing with nothing moved) always stay,
    // so the chart still finds it
    let still = |a: &[u64; 5], b: &[u64; 5]| a[1..] == b[1..] && b[0] > a[0] + grain;
    let old = &samples[..cut];
    let mut kept: Vec<[u64; 5]> = Vec::with_capacity(MAX_SAMPLES / 2 + recent + 1);
    for (i, s) in old.iter().enumerate() {
        let edge = old.get(i + 1).is_some_and(|n| still(s, n)) || (i > 0 && still(&old[i - 1], s));
        if edge || kept.last().is_none_or(|k| s[0] >= k[0] + grain) {
            kept.push(*s);
        }
    }
    kept.extend_from_slice(&samples[cut..]);
    *samples = kept;
}

/// The size of a job that waits for its turn, shown in the queue; given up as soon as the
/// job starts, which counts by itself.
fn measure(job: &Job) {
    if job.spec.sources.iter().any(|p| crate::vfs::is_remote(p)) {
        return rjobs::measure(job);
    }
    let (mut bytes, mut files) = (0u64, 0u64);
    let mut stack = job.spec.sources.clone();
    while let Some(p) = stack.pop() {
        if files.is_multiple_of(256) && !waits(job) {
            return;
        }
        let Ok(m) = fs::symlink_metadata(&p) else { continue };
        files += 1;
        if m.is_dir() {
            stack.extend(fs::read_dir(&p).into_iter().flatten().flatten().map(|e| e.path()));
        } else if m.is_file() {
            bytes += m.len();
        }
    }
    measured(job, bytes, files);
}

fn waits(job: &Job) -> bool {
    job.prog.lock().unwrap().status == Status::Queued && !job.cancel.load(Ordering::SeqCst)
}

fn measured(job: &Job, bytes: u64, files: u64) {
    let mut p = job.prog.lock().unwrap();
    if p.status == Status::Queued {
        p.total_bytes = bytes;
        p.total_files = files;
    }
    drop(p);
    job.repaint();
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
        last_sample: None,
        window_start: Instant::now(),
        window_bytes: 0,
        exists: false,
        landed: PathBuf::new(),
        pending: Vec::new(),
        settled: Instant::now(),
        lost: false,
        no_renames: false,
    };
    // the first sample, where the job starts
    cx.sample(true);
    let remote = job.spec.sources.iter().any(|p| crate::vfs::is_remote(p)) || crate::vfs::is_remote(&job.spec.dest);
    let result = match &job.spec.op {
        Op::ExtractMembers => extract_members(&mut cx),
        Op::Copy | Op::Move if remote => rjobs::transfer(&mut cx),
        Op::Sync { base, expect } if remote => rjobs::sync(&mut cx, base, expect),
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
        Op::Sync { base, expect } => sync(&mut cx, base, expect),
    };
    cx.sample(true);
    let mut p = job.prog.lock().unwrap();
    p.finished = Some(Instant::now());
    p.current.clear();
    p.conflict = None;
    p.status = match result {
        Err(Stop::Cancelled) => Status::Cancelled,
        Ok(()) if p.errors.is_empty() && p.locked.is_empty() => Status::Done,
        Ok(()) if p.errors.is_empty() => {
            Status::Failed(crate::arcfs::lock_text(if p.wrong_password { crate::arcfs::Lock::Wrong } else { crate::arcfs::Lock::Needed }).into())
        }
        Ok(()) => Status::Failed(trf("{} errors", &[&p.errors.len()])),
    };
}

/// The order a folder is copied in: by name, as it is listed.
fn by_name(v: &mut [PathBuf]) {
    v.sort_by_cached_key(|p| Natural(p.file_name().unwrap_or_default().to_string_lossy().into_owned()));
}

/// A name that sorts as the lists do ("2" before "10").
#[derive(PartialEq, Eq)]
struct Natural(String);

impl PartialOrd for Natural {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

impl Ord for Natural {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        fsx::natural_cmp(&self.0, &o.0).then_with(|| self.0.cmp(&o.0))
    }
}

/// Totals for the progress: bytes and files under the sources (links not followed).
fn scan(cx: &mut Ctx, roots: &[PathBuf]) -> R<()> {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let mut stack: Vec<PathBuf> = roots.iter().rev().cloned().collect();
    let mut n = 0u32;
    while let Some(p) = stack.pop() {
        let Ok(m) = fs::symlink_metadata(&p) else { continue };
        files += 1;
        if m.is_dir() {
            if let Ok(rd) = fs::read_dir(&p) {
                let from = stack.len();
                stack.extend(rd.flatten().map(|e| e.path()));
                // the list in the order the copy goes
                by_name(&mut stack[from..]);
                stack[from..].reverse();
            }
        } else {
            let size = if m.is_file() { m.len() } else { 0 };
            bytes += size;
            cx.list(&p, size);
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
    // within one file system a move takes no room, and a copy may be clones
    let elsewhere = spec.sources.iter().any(|s| fs::symlink_metadata(s).is_ok_and(|m| Some(m.dev()) != dest_dev));
    if elsewhere {
        note_room(cx, fsx::space(&spec.dest).map(|(free, _)| free));
    }
    let r = transfer_each(cx, &spec, dest_dev);
    // also after a cancel: what has arrived whole leaves its original
    if moving {
        rjobs::settle(cx, &mut rjobs::Sides::default());
    }
    r?;
    if moving {
        rjobs::finish_move(cx);
    }
    Ok(())
}

fn transfer_each(cx: &mut Ctx, spec: &Spec, dest_dev: Option<u64>) -> R<()> {
    let moving = spec.op == Op::Move;
    let mut places = rjobs::Places::default();
    for src in &spec.sources {
        let Ok(sm) = fs::symlink_metadata(src) else {
            cx.error(src, tr("No longer exists").into());
            continue;
        };
        let name = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let again = cx.target(src);
        let same_dir = match &again {
            None => src.parent() == Some(spec.dest.as_path()) || places.same(&rjobs::Sides::default(), src, &spec.dest.join(&name)),
            // on a second try only a move onto itself matters
            Some(t) => moving && places.same(&rjobs::Sides::default(), src, t),
        };
        if same_dir {
            if moving {
                continue;
            }
            // a copy next to the original: "name (2)"
            let target = fsx::unique_name(&spec.dest, &name);
            copy_tree(cx, src, &target, &sm, true)?;
            continue;
        }
        if let Some(up) = again.as_ref().and_then(|t| t.parent())
            && let Err(e) = fs::create_dir_all(up)
        {
            cx.error(up, fsx::describe(&e));
            continue;
        }
        let target = again.unwrap_or_else(|| spec.dest.join(&name));
        if moving && Some(sm.dev()) == dest_dev {
            move_rename(cx, src, &target, &sm)?;
            continue;
        }
        let mark = cx.copied();
        let ok = copy_tree(cx, src, &target, &sm, true)?;
        if moving && ok {
            cx.arrived(src, mark);
            if cx.settled.elapsed() > SETTLE_EVERY {
                rjobs::settle(cx, &mut rjobs::Sides::default());
            }
        }
    }
    Ok(())
}

/// Moves within one file system: a rename; an existing folder is merged into.
fn move_rename(cx: &mut Ctx, src: &Path, dst: &Path, sm: &fs::Metadata) -> R<()> {
    let dir = sm.is_dir();
    let Some(before) = cx.enter(src, dir, sm.len()) else { return Ok(()) };
    let (errors, skipped) = (before.errors, before.skipped);
    if dir && cx.job.files.lock().unwrap().skips_below(src) && fs::create_dir(dst).is_ok() {
        // something in it stays: item by item into a folder of its own
        let _ = fs::set_permissions(dst, fs::Permissions::from_mode(sm.mode() & 0o7777));
    }
    if !rename_item(cx, src, dst, sm)? {
        // one file system mounted twice: no rename from one mount to the other
        let mark = cx.copied();
        if copy_tree(cx, src, dst, sm, false)? {
            cx.arrived(src, mark);
        }
        return Ok(());
    }
    let ok = {
        let p = cx.p();
        p.errors.len() == errors && p.skipped == skipped
    };
    cx.leave(src, dst, dir, ok, before);
    if dir && ok {
        cx.job.files.lock().unwrap().set_below(src, FileState::Done);
    }
    Ok(())
}

/// False: nothing done, the two are not on one mount.
fn rename_item(cx: &mut Ctx, src: &Path, dst: &Path, sm: &fs::Metadata) -> R<bool> {
    cx.checkpoint(0)?;
    cx.step(Step::Rename);
    cx.p().current = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let size = tree_size(src, sm);
    match fsx::rename_noreplace(src, dst) {
        Ok(()) => {
            cx.free(size.0, false);
            let mut p = cx.p();
            p.moved.push((src.to_path_buf(), dst.to_path_buf()));
            p.done_files += size.1;
            return Ok(true);
        }
        Err(e) if e.raw_os_error() == Some(libc::EEXIST) || e.raw_os_error() == Some(libc::ENOTEMPTY) => {}
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => return Ok(false),
        Err(e) => {
            cx.error(src, fsx::describe(&e));
            return Ok(true);
        }
    }
    let dm = fs::symlink_metadata(dst).ok();
    if sm.is_dir() && dm.as_ref().map(|m| m.is_dir()).unwrap_or(false) {
        // merge: move each child, then drop the emptied folder
        for c in cx.kids(src).0 {
            let cm = match fs::symlink_metadata(&c) {
                Ok(m) => m,
                Err(e) => {
                    cx.error(&c, fsx::describe(&e));
                    continue;
                }
            };
            let t = dst.join(c.file_name().unwrap_or_default());
            move_rename(cx, &c, &t, &cm)?;
        }
        if fs::remove_dir(src).is_err() && !cx.pending.is_empty() {
            // empty once the originals below it are gone
            cx.pending.push(Pending { root: src.to_path_buf(), copied: Vec::new(), quiet: true });
        }
        cx.p().done_files += 1;
        return Ok(true);
    }
    if dm.as_ref().is_some_and(|d| d.dev() != sm.dev()) {
        return Ok(false);
    }
    if dm.as_ref().is_some_and(|d| d.ino() == sm.ino()) {
        // another name of the same file: renamed over it, nothing would move
        cx.skip_bytes(size.0, size.1);
        return Ok(true);
    }
    match cx.resolve(src, dst, sm)? {
        None => cx.skip_bytes(size.0, size.1),
        Some(target) => {
            if target == dst {
                // a folder replaced, or a folder over a file: the old one to the trash first
                if (dm.as_ref().is_some_and(|m| m.is_dir()) || sm.is_dir()) && !clear_target(cx, src, dst) {
                    cx.skip_bytes(size.0, size.1);
                    return Ok(true);
                }
                match fs::rename(src, &target) {
                    Ok(()) => {
                        cx.free(size.0, false);
                        let mut p = cx.p();
                        p.moved.push((src.to_path_buf(), target.clone()));
                        p.done_files += size.1;
                    }
                    Err(e) => cx.error(src, fsx::describe(&e)),
                }
            } else {
                match fsx::rename_noreplace(src, &target) {
                    Ok(()) => {
                        cx.free(size.0, false);
                        let mut p = cx.p();
                        p.moved.push((src.to_path_buf(), target.clone()));
                        p.done_files += size.1;
                    }
                    Err(e) => cx.error(src, fsx::describe(&e)),
                }
            }
        }
    }
    Ok(true)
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
    let dir = sm.is_dir();
    let Some(before) = cx.enter(src, dir, if sm.is_file() { sm.len() } else { 0 }) else { return Ok(false) };
    let ok = copy_item(cx, src, dst, sm, top)?;
    if ok {
        cx.note_copied(src, Seen { size: sm.len(), mtime: sm.mtime(), dir });
    }
    cx.leave(src, dst, dir, ok, before);
    Ok(ok)
}

fn copy_item(cx: &mut Ctx, src: &Path, dst: &Path, sm: &fs::Metadata, top: bool) -> R<bool> {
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
            crate::marks::copy_attrs(src, dst, false);
            if top {
                cx.p().created.push(dst.to_path_buf());
            }
        }
        let (entries, mut all) = cx.kids(src);
        for c in entries {
            let t = dst.join(c.file_name().unwrap_or_default());
            match fs::symlink_metadata(&c) {
                Ok(cm) => all &= copy_tree(cx, &c, &t, &cm, false)?,
                Err(e) => {
                    // left out of a move without a word, it would go with its folder
                    cx.error(&c, fsx::describe(&e));
                    all = false;
                }
            }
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
    // what is replaced with the user's word; a folder has gone to the trash
    let over = existed_before && target == dst && fs::symlink_metadata(dst).is_ok();
    if ft.is_symlink() {
        let link = match fs::read_link(src) {
            Ok(l) => l,
            Err(e) => {
                cx.error(src, fsx::describe(&e));
                return Ok(false);
            }
        };
        // beside it first: a file system without links keeps the file that was there
        let part = part_file(&target);
        let _ = fs::remove_file(&part);
        if let Err(e) = std::os::unix::fs::symlink(&link, &part) {
            cx.error(src, fsx::describe(&e));
            return Ok(false);
        }
        let Some(over) = put_in_place(cx, &part, src, &target, sm, over)? else { return Ok(false) };
        let landed = cx.landed.clone();
        let mut p = cx.p();
        p.done_files += 1;
        if top && !over {
            p.created.push(landed);
        }
        return Ok(true);
    }
    if !ft.is_file() {
        cx.error(src, tr("Special files (devices, sockets, pipes) are not copied").into());
        cx.p().done_files += 1;
        return Ok(false);
    }
    let done = copy_file(cx, src, &target, sm, over)?;
    if done == Some(false) && top {
        let landed = cx.landed.clone();
        cx.p().created.push(landed);
    }
    Ok(done.is_some())
}

/// Gives a finished `part` its name. Something that has come there meanwhile is asked about,
/// never replaced unasked (`over`: the user has said to replace it). Whether something was
/// replaced; none when the item was skipped or failed, `part` gone.
fn put_in_place(cx: &mut Ctx, part: &Path, src: &Path, dst: &Path, sm: &fs::Metadata, mut over: bool) -> R<Option<bool>> {
    let mut target = dst.to_path_buf();
    loop {
        let r = if over { fs::rename(part, &target) } else { fsx::rename_noreplace(part, &target) };
        match r {
            Ok(()) => {
                cx.landed = target;
                return Ok(Some(over));
            }
            Err(e) if !over && e.raw_os_error() == Some(libc::EEXIST) => match cx.resolve(src, &target, sm) {
                Ok(Some(t)) => {
                    over = t == target;
                    target = t;
                }
                Ok(None) => {
                    let _ = fs::remove_file(part);
                    let mut p = cx.p();
                    p.done_files += 1;
                    p.skipped += 1;
                    return Ok(None);
                }
                Err(stop) => {
                    let _ = fs::remove_file(part);
                    return Err(stop);
                }
            },
            Err(e) => {
                let _ = fs::remove_file(part);
                cx.error(&target, fsx::describe(&e));
                return Ok(None);
            }
        }
    }
}

/// Where a file is written until complete (Dolphin's `<name>.part`).
fn part_file(dst: &Path) -> PathBuf {
    dst.with_file_name(fsx::part_leaf(&dst.file_name().unwrap_or_default().to_string_lossy()))
}

/// A hidden staging folder of its own, for an extraction.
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

/// Whether it replaced something; none when it was not copied.
fn copy_file(cx: &mut Ctx, src: &Path, dst: &Path, sm: &fs::Metadata, over: bool) -> R<Option<bool>> {
    let name = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
    {
        let mut p = cx.p();
        p.step = Step::Work;
        p.current = name;
        p.cur_size = sm.len();
        p.cur_done = 0;
    }
    let input = match File::open(src) {
        Ok(f) => f,
        Err(e) => {
            cx.error(src, fsx::describe(&e));
            cx.skip_bytes(sm.len(), 1);
            return Ok(None);
        }
    };
    let part = part_file(dst);
    let _ = fs::remove_file(&part);
    let output = match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part) {
        Ok(f) => f,
        Err(e) => {
            cx.error(dst, fsx::describe(&e));
            cx.skip_bytes(sm.len(), 1);
            return Ok(None);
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
        // what was copied is read by no verification; the rest is done without data
        let copied = cx.p().cur_done.min(sm.len());
        if cx.job.spec.verify {
            cx.p().verify_skip += copied;
        }
        cx.free(sm.len() - copied, false);
        return Ok(None);
    }
    // before the mode: a read-only file takes no attributes
    crate::marks::copy_attrs(src, &part, false);
    let _ = output.set_permissions(fs::Permissions::from_mode(sm.mode() & 0o7777));
    set_file_times(&output, sm);
    // a move deletes the original next: the copy must be on disk first
    if cx.job.spec.op == Op::Move {
        cx.step(Step::Flush);
    }
    if cx.job.spec.op == Op::Move
        && let Err(e) = output.sync_all()
    {
        drop(output);
        let _ = fs::remove_file(&part);
        cx.error(dst, fsx::describe(&e));
        if cx.job.spec.verify {
            cx.p().verify_skip += sm.len();
        }
        return Ok(None);
    }
    drop(output);
    if cx.job.spec.verify {
        cx.p().status = Status::Verifying;
        let before = cx.p().verify_bytes;
        // the original and the copy each count half of the file's verification
        let same = match (hash_file(cx, src, 0), hash_file(cx, &part, sm.len())) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        };
        {
            let mut p = cx.p();
            p.status = Status::Running;
            p.verify_bytes = before + sm.len();
        }
        if cx.job.cancel.load(Ordering::SeqCst) {
            let _ = fs::remove_file(&part);
            return Err(Stop::Cancelled);
        }
        if !same {
            let _ = fs::remove_file(&part);
            cx.error(src, tr("Verification failed: the copy differs from the original").into());
            return Ok(None);
        }
    }
    let done = put_in_place(cx, &part, src, dst, sm, over)?;
    if done.is_some() {
        cx.p().done_files += 1;
    }
    Ok(done)
}

/// The xxh3 of a file, read for a verification: its pause and samples as the copy's. `from`:
/// where this pass starts in the file's two passes (0, then the size): each counts half.
fn hash_file(cx: &mut Ctx, p: &Path, from: u64) -> io::Result<u128> {
    let mut f = File::open(p)?;
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut got = 0u64;
    loop {
        if cx.checkpoint(0).is_err() {
            return Err(io::Error::other("cancelled"));
        }
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        cx.verified(from, got, got + n as u64);
        got += n as u64;
    }
    Ok(h.digest128())
}

/// The data of one file: reflink, then copy_file_range, then read/write.
fn copy_data(cx: &mut Ctx, input: &File, output: &File, size: u64) -> R<io::Result<()>> {
    // SAFETY: two open descriptors
    let rc = unsafe { libc::ioctl(output.as_raw_fd(), FICLONE as _, input.as_raw_fd()) };
    if rc == 0 {
        // the verification reads it after
        cx.free(size, true);
        cx.p().cur_done = size;
        return Ok(Ok(()));
    }
    if let Some(r) = copy_sparse(cx, input, output)? {
        return Ok(r);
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
    if done < size {
        cx.free(size - done, false);
    }
    Ok(Ok(()))
}

/// A file with holes (a virtual machine's disk): only its data is copied, the holes stay
/// holes. None: it has none, or the file system does not tell; nothing was written.
fn copy_sparse(cx: &mut Ctx, input: &File, output: &File) -> R<Option<io::Result<()>>> {
    use std::os::unix::fs::FileExt;
    let Ok(m) = input.metadata() else { return Ok(None) };
    let len = m.len();
    if m.blocks() * 512 >= len {
        return Ok(None);
    }
    // SAFETY: an open descriptor
    let seek = |from: u64, what: i32| match unsafe { libc::lseek(input.as_raw_fd(), from as libc::off_t, what) } {
        n if n >= 0 => Ok(n as u64),
        _ => Err(io::Error::last_os_error()),
    };
    let mut buf = vec![0u8; 1 << 20];
    let mut at = 0u64;
    while at < len {
        let data = match seek(at, libc::SEEK_DATA) {
            Ok(d) => d.min(len),
            // only a hole is left
            Err(e) if e.raw_os_error() == Some(libc::ENXIO) => len,
            Err(_) if at == 0 => {
                let _ = seek(0, libc::SEEK_SET);
                return Ok(None);
            }
            Err(e) => return Ok(Some(Err(e))),
        };
        if data > at {
            // the verification reads the holes too
            cx.free(data - at, true);
            cx.p().cur_done = data;
            at = data;
            continue;
        }
        let end = match seek(at, libc::SEEK_HOLE) {
            Ok(h) => h.min(len),
            Err(e) => return Ok(Some(Err(e))),
        };
        while at < end {
            let want = buf.len().min((end - at) as usize);
            let n = match input.read_at(&mut buf[..want], at) {
                Ok(0) => {
                    // it got shorter meanwhile
                    cx.free(len - at, false);
                    return Ok(Some(output.set_len(at)));
                }
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Ok(Some(Err(e))),
            };
            if let Err(e) = output.write_all_at(&buf[..n], at) {
                return Ok(Some(Err(e)));
            }
            at += n as u64;
            {
                let mut p = cx.p();
                p.done_bytes += n as u64;
                p.cur_done = at;
            }
            cx.checkpoint(n as u64)?;
        }
    }
    // the hole at the end
    Ok(Some(output.set_len(len)))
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
/// recycle bin), then the copy as any other. An item that changed since the comparison,
/// on either side, is skipped; a file that cannot go to the trash is not replaced.
fn sync(cx: &mut Ctx, base: &Path, expect: &std::collections::BTreeMap<PathBuf, Expect>) -> R<()> {
    let spec = cx.job.spec.clone();
    let real = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    if nested(base, &spec.dest) || nested(&real(base), &real(&spec.dest)) {
        cx.error(&spec.dest, tr("A folder is not synchronized with one inside it or holding it").into());
        return Ok(());
    }
    scan(cx, &spec.sources)?;
    if !local_room(cx, base, &spec.dest) {
        return Ok(());
    }
    cx.p().status = Status::Running;
    let seen = |p: &Path| fs::symlink_metadata(p).ok().map(|m| Seen { size: if m.is_dir() { 0 } else { m.len() }, mtime: m.mtime(), dir: m.is_dir() });
    for src in &spec.sources {
        cx.checkpoint(0)?;
        let rel = match src.strip_prefix(base) {
            Ok(rel) if plain_rel(rel) => rel,
            _ => {
                cx.error(src, tr("Invalid path").into());
                continue;
            }
        };
        let target = spec.dest.join(rel);
        let Ok(sm) = fs::symlink_metadata(src) else {
            cx.error(src, tr("No longer exists").into());
            continue;
        };
        if let Some(e) = expect.get(rel)
            && !e.holds(seen(src), seen(&target))
        {
            cx.error(src, tr("Changed after the comparison: skipped").into());
            let s = tree_size(src, &sm);
            cx.skip_bytes(s.0, s.1);
            continue;
        }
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
                    cx.error(&target, trf("Not replaced: it could not be moved to the trash: {}", &[&e]));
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

/// Whether what was scanned fits in the free space of `dest`'s file system (an error when
/// not). Within one file system it is let go: a copy there may be clones taking no room.
fn local_room(cx: &mut Ctx, from: &Path, dest: &Path) -> bool {
    let dev = |p: &Path| fs::metadata(p).map(|m| m.dev()).ok();
    if dev(from).is_some() && dev(from) == dev(dest) {
        return true;
    }
    let need = cx.p().total_bytes;
    match fsx::space(dest) {
        Some((free, _)) if free < need => {
            cx.error(dest, no_room_text(need, free));
            false
        }
        _ => true,
    }
}

/// Remembers for the window that what was scanned may not fit in the `free` bytes of the
/// destination. The copy goes on all the same: items may still be skipped.
fn note_room(cx: &mut Ctx, free: Option<u64>) {
    let mut p = cx.p();
    let need = p.total_bytes;
    p.short_of_room = free.filter(|f| *f < need).map(|f| (need, f));
}

fn no_room_text(need: u64, free: u64) -> String {
    trf("Not enough free space: {} needed, {} free", &[&fsx::human(need), &fsx::human(free)])
}

fn compress(cx: &mut Ctx, name: String, format: crate::archive::Format, level: crate::archive::Level) -> R<()> {
    let spec = cx.job.spec.clone();
    scan(cx, &spec.sources)?;
    cx.p().status = Status::Running;
    let target = fsx::unique_name(&spec.dest, &name);
    let part = part_file(&target);
    let _ = fs::remove_file(&part);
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
                let m = match fs::symlink_metadata(&p) {
                    Ok(m) => m,
                    Err(e) => {
                        cx.error(&p, fsx::describe(&e));
                        continue;
                    }
                };
                let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().into_owned();
                let r = if m.is_dir() {
                    let mut kids = cx.kids(&p).0;
                    kids.sort();
                    kids.reverse();
                    stack.extend(kids);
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
/// unrar or 7z for the formats they read better. With a password (`pw`), what 7z reads
/// goes to 7z, which takes the password on its standard input as unrar does
/// ([`crate::arcfs::spawn`]); bsdtar takes it only on the command line, its last resort.
fn extract_command(archive: &Path, into: &Path, pw: Option<&str>) -> std::process::Command {
    let lower = archive.to_string_lossy().to_lowercase();
    if lower.ends_with(".rar") && crate::open::has("unrar") {
        let mut c = std::process::Command::new("unrar");
        // -y answers "use current password?" for every file after the first
        c.arg("x").arg("-o-").arg("-y");
        if pw.is_none() {
            c.arg("-p-");
        }
        c.arg("-idq").arg("--").arg(archive).arg(format!("{}/", into.display()));
        return c;
    }
    let seven = lower.ends_with(".7z") || lower.ends_with(".rar") || (pw.is_some() && crate::arcfs::format(&lower) == Some(crate::arcfs::Format::SevenZip));
    if seven && crate::open::has("7z") {
        let mut c = std::process::Command::new("7z");
        c.arg("x").arg("-y");
        if pw.is_none() {
            c.arg("-p");
        }
        c.arg(format!("-o{}", into.display())).arg("--").arg(archive);
        return c;
    }
    let mut c = std::process::Command::new("bsdtar");
    c.arg("-x");
    if let Some(pw) = pw {
        c.arg("--passphrase").arg(pw);
    }
    c.arg("-f").arg(archive).arg("-C").arg(into);
    c
}

/// Whether `cmd` reads the password on its standard input (7z, unrar), not in its arguments.
fn password_on_stdin(cmd: &std::process::Command) -> bool {
    cmd.get_program() != "bsdtar"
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
        let job = cx.job;
        let pw = job.password.as_deref();
        let mut cmd = extract_command(a, &staging, pw);
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped());
        let stdin_pw = pw.filter(|_| password_on_stdin(&cmd));
        let mut child = match crate::arcfs::spawn(&mut cmd, stdin_pw) {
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
            if crate::arcfs::says_password(&err) {
                // asked in the window, the job run again on it with the password
                let mut p = cx.p();
                p.locked.push(a.clone());
                p.wrong_password |= pw.is_some();
                if pw.is_some() {
                    crate::arcfs::forget_password(a);
                }
            } else {
                let msg = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or(tr("the extractor failed")).trim().to_string();
                cx.error(a, msg);
            }
            let mut p = cx.p();
            p.done_bytes += size;
            p.free_bytes += size;
            p.done_files += 1;
            continue;
        }
        if let Some(pw) = pw {
            // right: the archive opens like a folder with it too, for the session
            crate::arcfs::set_password(a, pw);
        }
        if into_folder {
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

/// Items inside one archive taken out into the destination (`Op::ExtractMembers`, rynas's
/// extraction of `members`): the tool extracts them into a hidden folder (in the
/// destination, or in the cache when the destination is on a server), then each one moves
/// into place under the conflict rule (or is copied to the server).
fn extract_members(cx: &mut Ctx) -> R<()> {
    use crate::arcfs;
    let spec = cx.job.spec.clone();
    let Some(first) = spec.sources.first() else { return Ok(()) };
    let Some((archive, _)) = arcfs::archive_of(first).or_else(|| arcfs::locate(first)) else {
        cx.error(first, tr("Item not found in the archive").into());
        return Ok(());
    };
    let mut picked = Vec::new();
    for s in &spec.sources {
        match arcfs::archive_of(s) {
            Some((a, inner)) if a == archive && !inner.is_empty() => picked.push(inner),
            _ => {
                cx.error(s, tr("The items come out of one archive at a time").into());
                return Ok(());
            }
        }
    }
    let name = archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let Some(fmt) = arcfs::format(&name) else {
        cx.error(&archive, tr("Not an archive").into());
        return Ok(());
    };
    if let Some(program) = arcfs::missing(fmt) {
        cx.error(&archive, arcfs::tool_missing(program));
        return Ok(());
    }
    cx.p().current = name.clone();
    let local = match arcfs::local_archive(&archive) {
        Ok(l) => l,
        Err(e) => {
            cx.error(&archive, crate::vfs::describe(&e));
            return Ok(());
        }
    };
    cx.checkpoint(0)?;
    // a password given for this job is tried as the archive's (forgotten if wrong)
    if let Some(pw) = &cx.job.password {
        arcfs::set_password(&archive, pw);
    }
    let locked = |cx: &mut Ctx, wrong: bool| {
        let mut p = cx.p();
        p.locked.push(archive.clone());
        p.wrong_password = wrong;
    };
    let all = match arcfs::members(&archive, &local) {
        Ok(m) => m,
        Err(e) => {
            match arcfs::lock_of(&archive) {
                Some(lock) => locked(cx, lock == arcfs::Lock::Wrong),
                None => cx.error(&archive, e),
            }
            return Ok(());
        }
    };
    let pw = arcfs::password_for(&archive, &local);
    let wanted = arcfs::wanted(&all, &picked);
    if pw.is_none() && wanted.iter().any(|m| m.encrypted) {
        locked(cx, false);
        return Ok(());
    }
    let sizes: std::collections::HashMap<String, u64> = wanted.iter().filter(|m| !m.dir).map(|m| (m.path.clone(), m.size)).collect();
    {
        let mut p = cx.p();
        p.total_bytes = sizes.values().sum();
        p.total_files = sizes.len() as u64;
        p.status = Status::Running;
    }
    let remote_dest = crate::vfs::is_remote(&spec.dest);
    if !remote_dest {
        if let Err(e) = fs::create_dir_all(&spec.dest) {
            cx.error(&spec.dest, fsx::describe(&e));
            return Ok(());
        }
        if !fsx::writable(&spec.dest) {
            cx.error(&spec.dest, tr("The destination is not writable").into());
            return Ok(());
        }
    }
    let work = if remote_dest { crate::config::cache_dir().join("ryfile/extract") } else { spec.dest.clone() };
    let staging = part_name(&work.join(&name));
    let list = staging.with_extension("list");
    let made = fs::create_dir_all(&work)
        .and_then(|_| fs::create_dir(&staging))
        .and_then(|_| fs::write(&list, wanted.iter().map(|m| format!("{}\n", m.raw)).collect::<String>()));
    let tidy = || {
        let _ = crate::trash::remove_tree(&staging);
        let _ = fs::remove_file(&list);
    };
    if let Err(e) = made {
        tidy();
        cx.error(&spec.dest, fsx::describe(&e));
        return Ok(());
    }
    let mut cmd = arcfs::extract_command(&local, fmt, &staging, &list, pw.is_some());
    cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let mut child = match arcfs::spawn(&mut cmd, pw.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            tidy();
            cx.error(&archive, trf("Cannot start the extractor: {}", &[&fsx::describe(&e)]));
            return Ok(());
        }
    };
    // what the tool says, line by line (it redraws its progress with \r and backspaces)
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let readers: Vec<_> = [child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>)]
        .into_iter()
        .flatten()
        .map(|mut stream| {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut line = Vec::new();
                let mut buf = [0u8; 4096];
                while let Ok(n) = stream.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    for &b in &buf[..n] {
                        if b == b'\n' || b == b'\r' || b == 8 {
                            if !line.is_empty() {
                                let _ = tx.send(String::from_utf8_lossy(&line).into_owned());
                            }
                            line.clear();
                        } else {
                            line.push(b);
                        }
                    }
                }
                if !line.is_empty() {
                    let _ = tx.send(String::from_utf8_lossy(&line).into_owned());
                }
            })
        })
        .collect();
    drop(tx);
    let pid = child.id() as libc::pid_t;
    let mut seen = std::collections::HashSet::new();
    let mut tail: Vec<String> = Vec::new();
    let mut take = |cx: &mut Ctx, text: String, tail: &mut Vec<String>| {
        if let Some(n) = arcfs::extracted_name(&text, fmt, &staging)
            && let Some(&size) = sizes.get(&n)
            && seen.insert(n.clone())
        {
            let mut p = cx.p();
            p.done_bytes += size;
            p.done_files += 1;
            p.current = n.rsplit('/').next().unwrap_or(&n).to_string();
        }
        tail.push(text);
        if tail.len() > 12 {
            tail.remove(0);
        }
    };
    let status = loop {
        while let Ok(text) = rx.try_recv() {
            take(cx, text, &mut tail);
        }
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {}
            Err(_) => break None,
        }
        // a pause stops the tool where it is
        let paused = cx.job.pause.load(Ordering::SeqCst);
        if paused {
            // SAFETY: a signal to our own child
            unsafe { libc::kill(pid, libc::SIGSTOP) };
        }
        let step = cx.checkpoint(0);
        if paused {
            // SAFETY: as above
            unsafe { libc::kill(pid, libc::SIGCONT) };
        }
        if step.is_err() {
            let _ = child.kill();
            let _ = child.wait();
            for r in readers {
                let _ = r.join();
            }
            tidy();
            return Err(Stop::Cancelled);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    for r in readers {
        let _ = r.join();
    }
    while let Ok(text) = rx.try_recv() {
        take(cx, text, &mut tail);
    }
    let code = status.and_then(|s| s.code()).unwrap_or(-1);
    // 7z: 1 = warnings (some files), 2+ = fatal; unrar and tar: 0 ok
    if !(code == 0 || (fmt == arcfs::Format::SevenZip && code == 1)) {
        tidy();
        if arcfs::says_password(&tail.join("\n")) || wanted.iter().any(|m| m.encrypted) {
            if pw.is_some() {
                arcfs::forget_password(&archive);
            }
            locked(cx, pw.is_some());
            return Ok(());
        }
        let why = tail.iter().rev().find(|l| l.to_ascii_lowercase().contains("error")).or(tail.last()).cloned().unwrap_or_default();
        cx.error(&archive, trf("Extraction failed: {}", &[&why.trim()]));
        return Ok(());
    }
    {
        let mut p = cx.p();
        p.done_bytes = p.done_bytes.max(p.total_bytes);
        p.done_files = p.done_files.max(p.total_files);
    }
    let tops: Vec<(PathBuf, String)> = picked
        .iter()
        .map(|m| (staging.join(m), m.rsplit('/').next().unwrap_or(m).to_string()))
        .filter(|(from, _)| {
            let there = fs::symlink_metadata(from).is_ok();
            if !there {
                // the tool said fine, yet the item is not there
                cx.error(from, tr("Not extracted from the archive").into());
            }
            there
        })
        .collect();
    if remote_dest {
        // to the server from the hidden folder: the same copy as from this computer
        let froms: Vec<PathBuf> = tops
            .iter()
            .map(|(from, name)| {
                let to = staging.join(".up").join(name);
                let _ = fs::create_dir_all(staging.join(".up"));
                if fsx::rename_noreplace(from, &to).is_ok() { to } else { from.clone() }
            })
            .collect();
        let r = rjobs::transfer_items(cx, &froms, &spec.dest, false);
        tidy();
        return r;
    }
    for (from, name) in tops {
        let to = spec.dest.join(&name);
        let shown = archive.join(from.strip_prefix(&staging).unwrap_or(&from));
        if let Err(Stop::Cancelled) = place(cx, &from, &shown, &to, true) {
            tidy();
            return Err(Stop::Cancelled);
        }
    }
    tidy();
    Ok(())
}

/// Moves an extracted item into place: a name already taken goes by the conflict rule, a
/// folder over a folder merges.
/// `shown`: the item's path in the archive, for the question.
fn place(cx: &mut Ctx, from: &Path, shown: &Path, to: &Path, top: bool) -> R<()> {
    let Ok(fm) = fs::symlink_metadata(from) else { return Ok(()) };
    let target = match fs::symlink_metadata(to) {
        Err(_) => Some(to.to_path_buf()),
        Ok(tm) if fm.is_dir() && tm.is_dir() => {
            let items: Vec<PathBuf> = fs::read_dir(from).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
            for it in items {
                let n = it.file_name().unwrap_or_default().to_os_string();
                place(cx, &it, &shown.join(&n), &to.join(&n), false)?;
            }
            return Ok(());
        }
        Ok(_) => cx.resolve_as(shown, to, &fm)?,
    };
    let Some(target) = target else {
        cx.p().skipped += 1;
        return Ok(());
    };
    if target == to && fs::symlink_metadata(to).is_ok() && !clear_target(cx, from, to) {
        return Ok(());
    }
    match fsx::rename_noreplace(from, &target) {
        Ok(()) => {
            if top || target != to {
                let mut p = cx.p();
                p.created.push(target.clone());
                if p.result_path.is_none() {
                    p.result_path = Some(target);
                }
            }
        }
        Err(e) => cx.error(&target, fsx::describe(&e)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hours of samples every 250 ms, thinned as the job goes: the series stays under the
    /// cap, the oldest stretch keeps even samples, and the recent quarter stays sharp.
    #[test]
    fn a_long_job_keeps_its_whole_history() {
        let mut s: Vec<[u64; 5]> = Vec::new();
        for i in 0..(3 * 3600 * 4u64) {
            s.push([i * 250, i * 16_000_000, i / 400, 0, 0]);
            if s.len() > MAX_SAMPLES {
                thin_samples(&mut s);
            }
            assert!(s.len() <= MAX_SAMPLES);
        }
        assert_eq!(s[0][0], 0);
        let widest = s.windows(2).map(|w| w[1][0] - w[0][0]).max().unwrap();
        assert!(widest <= 16_000, "widest gap {widest} ms");
        assert!(s.len() > MAX_SAMPLES / 2, "{} samples", s.len());
        let tail = &s[s.len() - MAX_SAMPLES / 4..];
        assert!(tail.windows(2).all(|w| w[1][0] - w[0][0] == 250));
    }

    /// A ten-minute pause early in a long job: after hours of thinning both of its ends are
    /// still there, with nothing moved between them.
    #[test]
    fn thinning_keeps_both_ends_of_a_pause() {
        let mut s: Vec<[u64; 5]> = Vec::new();
        let (mut t, mut bytes) = (0u64, 0u64);
        for i in 0..(3 * 3600 * 4u64) {
            if i == 2000 {
                s.push([t, bytes, 0, 0, 0]);
                t += 600_000;
                s.push([t, bytes, 0, 0, 0]);
            }
            t += 250;
            bytes += 16_000_000;
            s.push([t, bytes, 0, 0, 0]);
            if s.len() > MAX_SAMPLES {
                thin_samples(&mut s);
            }
        }
        let pause = s.windows(2).find(|w| w[1][0] - w[0][0] >= 600_000).expect("the pause is still a gap");
        assert_eq!(pause[0][1], pause[1][1], "nothing moved across it");
        assert_eq!(crate::xferchart::pauses(&s).len(), 1, "the chart finds it");
    }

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

    /// A pipe is never copied: an error on any system. Replaced by a file, the second try
    /// puts it where it was going and nothing else.
    #[test]
    fn what_failed_is_tried_again_in_its_place() {
        let base = std::env::temp_dir().join(format!("ryfile-retry-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("src/d/sub")).unwrap();
        fs::create_dir_all(base.join("dst")).unwrap();
        fs::write(base.join("src/d/a"), b"a").unwrap();
        let bad = base.join("src/d/sub/p");
        assert!(std::process::Command::new("mkfifo").arg(&bad).status().unwrap().success());
        let mut m = Manager::new(egui::Context::default());
        let j = m.start(Spec { op: Op::Copy, sources: vec![base.join("src/d")], dest: base.join("dst"), verify: false, policy: Conflict::Ask }, 0);
        assert!(matches!(wait(&j).status, Status::Failed(_)));
        assert_eq!(j.files.lock().unwrap().failed, [(bad.clone(), base.join("dst/d/sub/p"))]);
        fs::remove_file(&bad).unwrap();
        fs::write(&bad, b"now").unwrap();
        let again = m.retry_failed(j.id).unwrap();
        let p = wait(&again);
        assert_eq!((p.status, p.total_files), (Status::Done, 1));
        assert_eq!(fs::read(base.join("dst/d/sub/p")).unwrap(), b"now");
        assert_eq!(fs::read_dir(base.join("dst")).unwrap().count(), 1);
        assert!(m.retry_failed(again.id).is_none());
        fs::remove_dir_all(&base).unwrap();
    }

    /// A move to another disk that failed in part: the second try ends it, originals gone, but
    /// never what has changed since.
    #[test]
    fn a_second_try_ends_the_move() {
        let id = std::process::id();
        let (a, b) = (std::env::temp_dir().join(format!("ryfile-mv-{id}")), PathBuf::from(format!("/dev/shm/ryfile-mv-{id}")));
        let dev = |p: &str| fs::metadata(p).map(|m| m.dev()).ok();
        if dev("/dev/shm").is_none() || dev("/dev/shm") == dev(&std::env::temp_dir().to_string_lossy()) || !fsx::writable(Path::new("/dev/shm")) {
            return;
        }
        for changed in [false, true] {
            let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
            fs::create_dir_all(a.join("d")).unwrap();
            fs::create_dir_all(&b).unwrap();
            fs::write(a.join("d/ok"), b"fine").unwrap();
            let bad = a.join("d/p");
            assert!(std::process::Command::new("mkfifo").arg(&bad).status().unwrap().success());
            let mut m = Manager::new(egui::Context::default());
            let j = m.start(Spec { op: Op::Move, sources: vec![a.join("d")], dest: b.clone(), verify: false, policy: Conflict::Ask }, 0);
            wait(&j);
            assert!(a.join("d/ok").exists(), "nothing goes while something failed");
            fs::remove_file(&bad).unwrap();
            fs::write(&bad, b"now").unwrap();
            if changed {
                fs::write(a.join("d/ok"), b"newer text").unwrap();
            }
            let p = wait(&m.retry_failed(j.id).unwrap());
            // what stays is said
            assert_eq!(p.errors.iter().map(|e| e.0.clone()).collect::<Vec<_>>(), if changed { vec![a.join("d/ok")] } else { vec![] });
            assert_eq!(fs::read(b.join("d/p")).unwrap(), b"now");
            assert_eq!(a.join("d").exists(), changed);
            assert_eq!(a.join("d/ok").exists(), changed);
        }
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
    }

    /// A copy, and a copy of that copy to another file system started before the first has
    /// ended: the second waits and takes all of it. Then the trash of it waits too.
    #[test]
    fn a_copy_of_a_copy_is_whole() {
        let id = std::process::id();
        let (a, b) = (std::env::temp_dir().join(format!("ryfile-chain-{id}")), PathBuf::from(format!("/dev/shm/ryfile-chain-{id}")));
        if !fsx::writable(Path::new("/dev/shm")) {
            return;
        }
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
        for d in [a.join("src/d"), a.join("mid"), b.clone()] {
            fs::create_dir_all(d).unwrap();
        }
        for i in 0..8 {
            fs::write(b.join(format!("s{i}")), vec![i as u8; 200_000]).unwrap();
        }
        let sources: Vec<PathBuf> = (0..8).map(|i| b.join(format!("s{i}"))).collect();
        fs::create_dir_all(b.join("end")).unwrap();
        let mut m = Manager::new(egui::Context::default());
        let spec = |op, sources, dest: PathBuf| Spec { op, sources, dest, verify: false, policy: Conflict::Ask };
        // slow enough to be caught halfway
        let one = m.start(spec(Op::Copy, sources, a.join("mid")), 4_000_000);
        let two = m.start(spec(Op::Copy, vec![a.join("mid")], b.join("end")), 0);
        let three = m.start(spec(Op::Delete, vec![a.join("mid")], PathBuf::new()), 0);
        assert!(m.queue.bound(two.id) && m.queue.bound(three.id));
        for j in [&one, &two, &three] {
            assert_eq!(wait(j).status, Status::Done);
        }
        for i in 0..8 {
            assert_eq!(fs::read(b.join(format!("end/mid/s{i}"))).unwrap(), vec![i as u8; 200_000]);
        }
        assert!(!a.join("mid").exists());
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
    }

    fn two_disks(name: &str) -> Option<(PathBuf, PathBuf)> {
        let id = std::process::id();
        let (a, b) = (std::env::temp_dir().join(format!("ryfile-{name}-{id}")), PathBuf::from(format!("/dev/shm/ryfile-{name}-{id}")));
        if !fsx::writable(Path::new("/dev/shm")) {
            return None;
        }
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        (fs::metadata(&a).unwrap().dev() != fs::metadata(&b).unwrap().dev()).then_some((a, b))
    }

    /// What is changed or added in the folder while it is moved to another disk stays.
    #[test]
    fn a_move_leaves_what_changed_meanwhile() {
        let Some((a, b)) = two_disks("meanwhile") else { return };
        let src = b.join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("1"), "one").unwrap();
        fs::write(src.join("2"), vec![7u8; 3_000_000]).unwrap();
        std::os::unix::fs::symlink("nowhere", src.join("3")).unwrap();
        let mut m = Manager::new(egui::Context::default());
        let j = m.start(Spec { op: Op::Move, sources: vec![src.clone()], dest: a.clone(), verify: false, policy: Conflict::Ask }, 2_000_000);
        for _ in 0..3000 {
            if a.join("src/1").exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        fs::write(src.join("1"), "changed").unwrap();
        fs::write(src.join("4"), "added").unwrap();
        // listed before it was added
        let p = wait(&j);
        assert_eq!(fs::read(a.join("src/1")).unwrap(), b"one");
        assert_eq!(fs::read(a.join("src/2")).unwrap().len(), 3_000_000);
        assert_eq!(fs::read_link(a.join("src/3")).unwrap(), Path::new("nowhere"));
        assert_eq!(fs::read(src.join("1")).unwrap(), b"changed");
        assert_eq!(fs::read(src.join("4")).unwrap(), b"added");
        assert!(!src.join("2").exists() && fs::symlink_metadata(src.join("3")).is_err());
        assert_eq!(p.errors.len(), 1, "{:?}", p.errors);
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
    }

    /// A folder that cannot be read whole is not removed after the copy.
    #[test]
    fn a_move_keeps_what_it_could_not_read() {
        let Some((a, b)) = two_disks("unread") else { return };
        let shut = b.join("src/shut");
        fs::create_dir_all(&shut).unwrap();
        fs::write(shut.join("x"), "x").unwrap();
        fs::write(b.join("src/y"), "y").unwrap();
        fs::set_permissions(&shut, fs::Permissions::from_mode(0o000)).unwrap();
        // root reads everything
        if fs::read_dir(&shut).is_err() {
            let mut m = Manager::new(egui::Context::default());
            let p = wait(&m.start(Spec { op: Op::Move, sources: vec![b.join("src")], dest: a.clone(), verify: false, policy: Conflict::Ask }, 0));
            assert!(!p.errors.is_empty());
            fs::set_permissions(&shut, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(fs::read(shut.join("x")).unwrap(), b"x");
        }
        let _ = fs::set_permissions(&shut, fs::Permissions::from_mode(0o755));
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
    }

    /// The folder it is in, reached by another path: a move there does nothing.
    #[test]
    fn a_move_onto_itself_does_nothing() {
        let d = std::env::temp_dir().join(format!("ryfile-self-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("real")).unwrap();
        std::os::unix::fs::symlink("real", d.join("other")).unwrap();
        fs::write(d.join("real/f"), "f").unwrap();
        let mut m = Manager::new(egui::Context::default());
        for policy in [Conflict::Overwrite, Conflict::Rename] {
            let p = wait(&m.start(Spec { op: Op::Move, sources: vec![d.join("real/f")], dest: d.join("other"), verify: false, policy }, 0));
            assert!(p.errors.is_empty(), "{:?}", p.errors);
            assert_eq!(fs::read(d.join("real/f")).unwrap(), b"f");
            assert_eq!(fs::read_dir(d.join("real")).unwrap().count(), 1);
        }
        fs::remove_dir_all(&d).unwrap();
    }

    /// The holes of a file stay holes, its data and the user's attributes arrive.
    #[test]
    fn a_copy_keeps_holes_and_marks() {
        use std::os::unix::fs::FileExt;
        let Some((a, b)) = two_disks("holes") else { return };
        let from = b.join("disk");
        let f = File::create(&from).unwrap();
        f.write_all_at(b"start", 0).unwrap();
        f.write_all_at(b"middle", 20 << 20).unwrap();
        f.set_len(40 << 20).unwrap();
        drop(f);
        let marks = crate::marks::Marks { rating: 6, ..Default::default() };
        let marked = crate::marks::write(&from, &Default::default(), &marks).is_ok();
        let mut m = Manager::new(egui::Context::default());
        let p = wait(&m.start(Spec { op: Op::Copy, sources: vec![from.clone()], dest: a.clone(), verify: true, policy: Conflict::Ask }, 0));
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        assert_eq!(p.done_bytes, 40 << 20);
        let to = a.join("disk");
        assert!(fs::read(&to).unwrap() == fs::read(&from).unwrap());
        assert!(fs::metadata(&to).unwrap().blocks() * 512 < 4 << 20);
        if marked && crate::marks::write(&to, &marks, &marks).is_ok() {
            assert_eq!(crate::marks::read(&to).unwrap(), Some(marks));
        }
        let _ = (fs::remove_dir_all(&a), fs::remove_dir_all(&b));
    }

    /// The times with 20,000 files (and as many errors), of the copy and of the window:
    /// `cargo test --release bench_many_files -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_many_files() {
        const N: usize = 25_000;
        let base = std::env::temp_dir().join(format!("ryfile-many-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("dst")).unwrap();
        for d in 0..50 {
            fs::create_dir_all(base.join(format!("src/{d}"))).unwrap();
            for i in 0..N / 50 {
                fs::write(base.join(format!("src/{d}/{i}")), b"x").unwrap();
            }
        }
        let ctx = egui::Context::default();
        crate::setup_fonts(&ctx);
        let mut m = Manager::new(ctx.clone());
        let t = Instant::now();
        let j = m.start(Spec { op: Op::Copy, sources: vec![base.join("src")], dest: base.join("dst"), verify: false, policy: Conflict::Ask }, 0);
        let mut worst = Duration::ZERO;
        let mut frames = 0;
        let frame = |j: &Job| {
            let t = Instant::now();
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                crate::xferlist::files(ui, &crate::theme::DARK, j, &mut true, &mut None, 200.0);
            });
            out.textures_delta.clear();
            let _ = (j.snapshot(), j.files.lock().unwrap().counts());
            t.elapsed()
        };
        while !j.snapshot().status.finished() {
            worst = worst.max(frame(&j));
            frames += 1;
            std::thread::sleep(Duration::from_millis(16));
        }
        println!("copy of {N} files: {:?}, {frames} frames, the slowest {worst:?}", t.elapsed());
        let (rows, more) = {
            let f = j.files.lock().unwrap();
            (f.rows.len(), f.more)
        };
        println!("rows {rows}, over the list {more}");
        j.prog.lock().unwrap().errors = (0..N).map(|i| (base.join(i.to_string()), "no".to_string())).collect();
        println!("a frame with {N} errors: {:?}", frame(&j));
        let t = Instant::now();
        let sources: Vec<PathBuf> = (0..N).map(|i| base.join(format!("src/0/{i}"))).collect();
        let q = Queue::default();
        for k in 0..4 {
            q.add(k, &Spec { op: Op::Move, sources: sources.clone(), dest: base.join(k.to_string()), verify: false, policy: Conflict::Ask }, None);
        }
        println!("4 jobs of {N} items in the queue: {:?}", t.elapsed());
        fs::remove_dir_all(&base).unwrap();
    }

    /// A move to a server and one from it, each with a file that cannot be read at first; the
    /// second try ends them. RYFILE_TEST_CONN and RYFILE_TEST_DIR as for the round trip;
    /// RYFILE_TEST_LOCAL is the same folder seen from this computer. RYFILE_TEST_HOST (kind
    /// host port user password) makes the connection first.
    #[test]
    #[ignore]
    fn remote_second_try() {
        let var = |n: &str| std::env::var(n).unwrap_or_default();
        let (name, dir, local) = (var("RYFILE_TEST_CONN"), var("RYFILE_TEST_DIR"), PathBuf::from(var("RYFILE_TEST_LOCAL")));
        if let [kind, host, port, user, password] = var("RYFILE_TEST_HOST").split(' ').collect::<Vec<_>>()[..] {
            let kind = if kind == "smb" { crate::conns::Kind::Smb } else { crate::conns::Kind::Sftp };
            let c = crate::conns::Conn {
                id: crate::conns::new_id(),
                name: name.clone(),
                kind,
                host: host.into(),
                port: port.parse().unwrap(),
                user: user.into(),
                auth: "auto".into(),
                password: password.into(),
                ..Default::default()
            };
            crate::vfs::change_connections(|all| *all = vec![c]).unwrap();
        }
        let c = crate::vfs::connections().into_iter().find(|c| c.name == name).expect("no such connection");
        let parts: Vec<String> = dir.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
        let there = crate::conns::join(&c.id, &parts);
        let here = std::env::temp_dir().join(format!("ryfile-2nd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&here);
        let lock = |p: &Path, on: bool| fs::set_permissions(p, fs::Permissions::from_mode(if on { 0 } else { 0o644 })).unwrap();
        let fill = |d: &Path| {
            fs::create_dir_all(d.join("t/sub/deep")).unwrap();
            for (n, len) in [("t/a", 10), ("t/sub/b", 300_000), ("t/sub/deep/bad", 70_000), ("t/z", 0)] {
                fs::write(d.join(n), vec![7; len]).unwrap();
            }
        };
        let full = |d: &Path| {
            [("t/a", 10), ("t/sub/b", 300_000), ("t/sub/deep/bad", 70_000), ("t/z", 0)]
                .iter()
                .all(|(n, len)| fs::read(d.join(n)).is_ok_and(|b| b == vec![7; *len]))
        };
        let mut m = Manager::new(egui::Context::default());
        for (from, to, from_seen, to_seen) in [
            (here.join("up"), there.join("in"), here.join("up"), local.join("in")),
            (there.join("out"), here.join("down"), local.join("out"), here.join("down")),
        ] {
            fill(&from_seen);
            fs::create_dir_all(&to_seen).unwrap();
            lock(&from_seen.join("t/sub/deep/bad"), true);
            let j = m.start(Spec { op: Op::Move, sources: vec![from.join("t")], dest: to.clone(), verify: false, policy: Conflict::Ask }, 0);
            let p = wait(&j);
            assert_eq!(p.errors.len(), 1, "{:?}", p.errors);
            assert_eq!(j.files.lock().unwrap().failed, [(from.join("t/sub/deep/bad"), to.join("t/sub/deep/bad"))]);
            assert!(from_seen.join("t/a").exists(), "nothing goes yet");
            lock(&from_seen.join("t/sub/deep/bad"), false);
            let j = m.retry_failed(j.id).unwrap();
            let p = wait(&j);
            assert_eq!((p.status, p.total_files), (Status::Done, 1), "{:?}", p.errors);
            assert!(full(&to_seen), "all there");
            assert!(!from_seen.join("t").exists(), "the originals are gone");
            println!("{} -> {}: ok", crate::vfs::display(&from), crate::vfs::display(&to));
        }
        // a pipe to a server is an error, not a wait without end
        let pipe = here.join("pipe");
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let p = wait(&m.start(Spec { op: Op::Copy, sources: vec![pipe], dest: there.join("in"), verify: false, policy: Conflict::Ask }, 0));
        assert_eq!(p.errors.len(), 1, "{:?}", p.errors);
        fs::remove_dir_all(&here).unwrap();
    }

    /// One server through two connections, a folder merged on it, and the server gone halfway.
    /// The connection and the folders as for [`remote_second_try`], run first;
    /// RYFILE_TEST_STOP and RYFILE_TEST_START are commands that stop and start the server.
    #[test]
    #[ignore]
    fn remote_odd_cases() {
        let var = |n: &str| std::env::var(n).unwrap_or_default();
        let (name, dir, local) = (var("RYFILE_TEST_CONN"), var("RYFILE_TEST_DIR"), PathBuf::from(var("RYFILE_TEST_LOCAL")));
        let c = crate::vfs::connections().into_iter().find(|c| c.name == name).expect("no such connection");
        let twin = crate::conns::Conn { id: crate::conns::new_id(), name: format!("{name}-twin"), ..c.clone() };
        crate::vfs::change_connections(|all| all.push(twin.clone())).unwrap();
        let parts: Vec<String> = dir.split('/').filter(|p| !p.is_empty()).map(String::from).collect();
        let (one, two) = (crate::conns::join(&c.id, &parts), crate::conns::join(&twin.id, &parts));
        let mut m = Manager::new(egui::Context::default());
        let mut go =
            |op, from: PathBuf, to: PathBuf, limit| m.start(Spec { op, sources: vec![from], dest: to, verify: false, policy: Conflict::Overwrite }, limit);
        // the same folder through the other connection
        fs::create_dir_all(local.join("odd/a/d")).unwrap();
        fs::write(local.join("odd/f"), "f").unwrap();
        let p = wait(&go(Op::Move, one.join("odd/f"), two.join("odd"), 0));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(fs::read(local.join("odd/f")).unwrap(), b"f", "the original stays");
        assert_eq!(fs::read_dir(local.join("odd")).unwrap().count(), 2, "no probe left");
        // into a folder that is there: renamed, one by one
        fs::create_dir_all(local.join("odd/b/d")).unwrap();
        fs::write(local.join("odd/a/d/x"), "new").unwrap();
        fs::write(local.join("odd/a/d/y"), "new").unwrap();
        fs::write(local.join("odd/b/d/y"), "old").unwrap();
        let ino = fs::metadata(local.join("odd/a/d/x")).unwrap().ino();
        let p = wait(&go(Op::Move, one.join("odd/a/d"), one.join("odd/b"), 0));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(fs::metadata(local.join("odd/b/d/x")).unwrap().ino(), ino, "renamed, not copied");
        assert_eq!(fs::read(local.join("odd/b/d/y")).unwrap(), b"new");
        assert!(!local.join("odd/a/d").exists());
        // the server goes halfway
        let here = std::env::temp_dir().join(format!("ryfile-odd-{}", std::process::id()));
        let _ = fs::remove_dir_all(&here);
        for i in 0..6 {
            let d = here.join(format!("t/{i}"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("f"), vec![i as u8; 400_000]).unwrap();
        }
        let sh = |v: &str| assert!(std::process::Command::new("sh").arg("-c").arg(var(v)).status().unwrap().success());
        let j = go(Op::Move, here.join("t"), one.join("odd"), 800_000);
        while !local.join("odd/t/1/f").exists() && !j.snapshot().status.finished() {
            std::thread::sleep(Duration::from_millis(5));
        }
        sh("RYFILE_TEST_STOP");
        let t = Instant::now();
        let p = wait(&j);
        println!("gone: {:?} after {:?}, {:?}", p.errors, t.elapsed(), j.files.lock().unwrap().failed);
        assert!(!p.errors.is_empty());
        for i in 0..6 {
            assert!(here.join(format!("t/{i}/f")).exists(), "the originals stay");
        }
        sh("RYFILE_TEST_START");
        let p = wait(&m.retry_failed(j.id).unwrap());
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        for i in 0..6 {
            assert_eq!(fs::read(local.join(format!("odd/t/{i}/f"))).unwrap(), vec![i as u8; 400_000]);
        }
        assert!(!here.join("t").exists(), "the originals are gone");
        fs::remove_dir_all(&here).unwrap();
        fs::remove_dir_all(local.join("odd")).unwrap();
        crate::vfs::change_connections(|all| all.retain(|x| x.id != twin.id)).unwrap();
    }

    /// The first file asks; meanwhile the third is taken out; with "no questions" turned on
    /// the first is skipped and noted.
    #[test]
    fn no_questions_and_a_file_taken_out() {
        let base = std::env::temp_dir().join(format!("ryfile-skip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("dst")).unwrap();
        for n in ["a", "b", "c"] {
            fs::write(base.join(n), n).unwrap();
        }
        fs::write(base.join("dst/a"), b"old").unwrap();
        let mut m = Manager::new(egui::Context::default());
        let sources = ["a", "b", "c"].map(|n| base.join(n)).to_vec();
        let j = m.start(Spec { op: Op::Copy, sources, dest: base.join("dst"), verify: false, policy: Conflict::Ask }, 0);
        while j.snapshot().status != Status::Waiting {
            std::thread::sleep(Duration::from_millis(5));
        }
        j.files.lock().unwrap().toggle(2);
        j.set_unattended(true);
        let p = wait(&j);
        assert_eq!((p.status, p.skipped, p.done_files), (Status::Done, 2, 3));
        let states: Vec<_> = j.files.lock().unwrap().rows.iter().map(|r| r.state).collect();
        assert_eq!(states, [FileState::Exists, FileState::Done, FileState::Skipped]);
        assert_eq!(fs::read(base.join("dst/a")).unwrap(), b"old");
        assert!(base.join("dst/b").exists() && !base.join("dst/c").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    /// A question and a pause free the disks, and the job takes them again when it goes on.
    #[test]
    fn a_question_and_a_pause_free_the_disks() {
        let base = std::env::temp_dir().join(format!("ryfile-idle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("src")).unwrap();
        fs::create_dir_all(base.join("dst")).unwrap();
        for n in 0..200 {
            fs::write(base.join(format!("src/{n:03}")), vec![1u8; 10_000]).unwrap();
        }
        fs::write(base.join("dst/000"), b"old").unwrap();
        let sources = (0..200).map(|n| base.join(format!("src/{n:03}"))).collect();
        let mut m = Manager::new(egui::Context::default());
        // slow enough to be paused halfway
        let j = m.start(Spec { op: Op::Copy, sources, dest: base.join("dst"), verify: false, policy: Conflict::Ask }, 1_000_000);
        let until = |what: &str, f: &dyn Fn() -> bool| {
            let t = Instant::now();
            while !f() {
                assert!(t.elapsed() < Duration::from_secs(20), "{what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until("asked", &|| m.queue.idle(j.id));
        assert_eq!(j.snapshot().status, Status::Waiting);
        j.set_paused(true);
        j.answer(Answer::Overwrite, false);
        until("paused", &|| j.snapshot().status == Status::Running && m.queue.idle(j.id));
        j.set_paused(false);
        until("goes on", &|| !m.queue.idle(j.id));
        j.limit.store(0, Ordering::Relaxed);
        let p = wait(&j);
        assert_eq!((p.status, p.done_files), (Status::Done, 200));
        fs::remove_dir_all(&base).unwrap();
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
            Spec {
                op: Op::Compress { name: "x.zip".into(), format: Default::default(), level: Default::default() },
                sources: vec![base.join("src/a.txt")],
                dest: base.clone(),
                verify: false,
                policy: Conflict::Ask,
            },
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

    /// Items copied out of an archive: a folder and a file extracted alone, a name taken
    /// kept by the conflict rule, a folder merged into the one already there.
    #[test]
    fn members_come_out_of_an_archive() {
        if crate::arcfs::missing(crate::arcfs::Format::SevenZip).is_some() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let base = t.path();
        fs::create_dir_all(base.join("src/d/sub")).unwrap();
        fs::write(base.join("src/d/sub/x.txt"), b"x").unwrap();
        fs::write(base.join("src/d/y.txt"), b"y").unwrap();
        fs::write(base.join("src/top.txt"), b"new").unwrap();
        fs::write(base.join("src/other.txt"), b"o").unwrap();
        let st = std::process::Command::new("7z")
            .args(["a", "-bd", "../a.7z", "."])
            .current_dir(base.join("src"))
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
        let a = base.join("a.7z");
        crate::arcfs::remember(&a);
        let out = base.join("out");
        fs::create_dir_all(out.join("d")).unwrap();
        fs::write(out.join("d/mine.txt"), b"m").unwrap();
        fs::write(out.join("top.txt"), b"old").unwrap();
        let mut m = Manager::new(egui::Context::default());
        let p = wait(&m.start(
            Spec { op: Op::ExtractMembers, sources: vec![a.join("d"), a.join("top.txt")], dest: out.clone(), verify: false, policy: Conflict::Rename },
            0,
        ));
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        assert_eq!((p.total_files, p.total_bytes), (3, 5));
        assert_eq!(fs::read(out.join("d/sub/x.txt")).unwrap(), b"x");
        assert_eq!(fs::read(out.join("d/y.txt")).unwrap(), b"y");
        assert_eq!(fs::read(out.join("d/mine.txt")).unwrap(), b"m");
        assert_eq!(fs::read(out.join("top.txt")).unwrap(), b"old");
        assert_eq!(fs::read(out.join("top (2).txt")).unwrap(), b"new");
        // only what was asked for, and no hidden folder left behind
        let mut names: Vec<String> = fs::read_dir(&out).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["d", "top (2).txt", "top.txt"]);
        assert!(!fs::read_dir(base).unwrap().flatten().any(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.contains("ryfile-part") || n.ends_with(".part")
        }));
        // one file deep inside, by itself
        let p = wait(
            &m.start(Spec { op: Op::ExtractMembers, sources: vec![a.join("d/sub/x.txt")], dest: base.join("one"), verify: false, policy: Conflict::Ask }, 0),
        );
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        assert_eq!(fs::read(base.join("one/x.txt")).unwrap(), b"x");
    }

    /// rynas's `need_password`: an extraction without the archive's password fails asking
    /// for it, a wrong one asks again saying so, the right one extracts (the job run again on
    /// the archives that wanted it only); then the archive opens like a folder with it.
    #[test]
    fn extract_asks_for_the_password() {
        if !crate::open::has("7z") {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let base = t.path();
        fs::create_dir_all(base.join("src/d")).unwrap();
        fs::write(base.join("src/d/a.txt"), b"secret").unwrap();
        let mut made = Vec::new();
        for (name, args) in
            [("p.7z", vec!["a", "-bd", "-pSECRET"]), ("ph.7z", vec!["a", "-bd", "-pSECRET", "-mhe=on"]), ("p.zip", vec!["a", "-bd", "-tzip", "-pSECRET"])]
        {
            let st = std::process::Command::new("7z")
                .args(&args)
                .arg(format!("../{name}"))
                .arg(".")
                .current_dir(base.join("src"))
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(st.success());
            made.push(base.join(name));
        }
        if crate::open::has("rar") {
            let st = std::process::Command::new("rar").args(["a", "-r", "-idq", "-pSECRET", "../p.rar", "."]).current_dir(base.join("src")).status().unwrap();
            assert!(st.success());
            made.push(base.join("p.rar"));
        }
        // and one without a password, which comes out the first time
        let st = std::process::Command::new("7z")
            .args(["a", "-bd", "../open.7z", "."])
            .current_dir(base.join("src"))
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(st.success());
        let out = base.join("out");
        fs::create_dir(&out).unwrap();
        let mut sources = made.clone();
        sources.push(base.join("open.7z"));
        let mut m = Manager::new(egui::Context::default());
        let job = m.start(Spec { op: Op::Extract { into_folder: true }, sources, dest: out.clone(), verify: false, policy: Conflict::Ask }, 0);
        let p = wait(&job);
        assert_eq!(p.status, Status::Failed(crate::arcfs::lock_text(crate::arcfs::Lock::Needed).into()), "{:?}", p.errors);
        assert_eq!(p.locked, made);
        assert!(!p.wrong_password);
        assert_eq!(fs::read(out.join("open/d/a.txt")).unwrap(), b"secret");
        // a wrong password: asked again, saying so; nothing left behind
        let job = m.retry_with_password(job.id, "WRONG".into()).unwrap();
        assert_eq!(m.jobs.len(), 1);
        assert_eq!(job.spec.sources, made);
        let p = wait(&job);
        assert_eq!(p.status, Status::Failed(crate::arcfs::lock_text(crate::arcfs::Lock::Wrong).into()), "{:?}", p.errors);
        assert_eq!(p.locked, made);
        assert!(p.wrong_password);
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
        let job = m.retry_with_password(job.id, "SECRET".into()).unwrap();
        let p = wait(&job);
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        for a in &made {
            let stem = crate::fsx::split_ext(&a.file_name().unwrap().to_string_lossy()).0.to_string();
            assert_eq!(fs::read(out.join(stem).join("d/a.txt")).unwrap(), b"secret", "{a:?}");
            // kept for the session: browsing it needs nothing more
            assert!(crate::arcfs::has_password(a));
        }
    }

    /// Items copied out of an encrypted archive: without the password the job asks for it,
    /// with it (given to the job, or kept for the archive) they come out.
    #[test]
    fn members_come_out_with_the_password() {
        if crate::arcfs::missing(crate::arcfs::Format::SevenZip).is_some() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let base = t.path();
        fs::create_dir_all(base.join("src/d")).unwrap();
        fs::write(base.join("src/d/x.txt"), b"x").unwrap();
        fs::write(base.join("src/top.txt"), b"t").unwrap();
        for (name, extra) in [("a.7z", None), ("h.7z", Some("-mhe=on"))] {
            let st = std::process::Command::new("7z")
                .args(["a", "-bd", "-pSECRET"])
                .args(extra)
                .arg(format!("../{name}"))
                .arg(".")
                .current_dir(base.join("src"))
                .stdout(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(st.success());
            let a = base.join(name);
            crate::arcfs::remember(&a);
            let out = base.join(format!("out-{name}"));
            let mut m = Manager::new(egui::Context::default());
            let job = m.start(Spec { op: Op::ExtractMembers, sources: vec![a.join("d")], dest: out.clone(), verify: false, policy: Conflict::Ask }, 0);
            let p = wait(&job);
            assert_eq!(p.locked, vec![a.clone()], "{name}: {:?}", p.errors);
            assert!(p.errors.is_empty(), "{name}: {:?}", p.errors);
            assert!(!p.wrong_password, "{name}");
            let job = m.retry_with_password(job.id, "WRONG".into()).unwrap();
            let p = wait(&job);
            assert_eq!((p.locked.len(), p.wrong_password), (1, true), "{name}: {:?}", p.errors);
            assert!(!crate::arcfs::has_password(&a), "{name}");
            let job = m.retry_with_password(job.id, "SECRET".into()).unwrap();
            let p = wait(&job);
            assert_eq!(p.status, Status::Done, "{name}: {:?}", p.errors);
            assert_eq!(fs::read(out.join("d/x.txt")).unwrap(), b"x", "{name}");
            // the password kept for the archive serves the next copy
            let p =
                wait(&m.start(Spec { op: Op::ExtractMembers, sources: vec![a.join("top.txt")], dest: out.clone(), verify: false, policy: Conflict::Ask }, 0));
            assert_eq!(p.status, Status::Done, "{name}: {:?}", p.errors);
            assert_eq!(fs::read(out.join("top.txt")).unwrap(), b"t", "{name}");
        }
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
            Spec {
                op: Op::Compress { name: "out.zip".into(), format: Default::default(), level: Default::default() },
                sources: vec![c.join("a")],
                dest: base.clone(),
                verify: false,
                policy: Conflict::Ask,
            },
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
        let p = wait(&m.start(
            Spec { op: Op::Copy, sources: vec![remote_dir.join("tree"), moved.join("sub")], dest: base.join("back"), verify: false, policy: Conflict::Ask },
            0,
        ));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(fs::read(base.join("back/tree/big.bin")).unwrap(), big);
        assert_eq!(fs::read(base.join("back/sub/small.txt")).unwrap(), b"hello");
        // overwrite through a replace
        fs::write(base.join("tree/big.bin"), b"short now").unwrap();
        let p = wait(&m.start(
            Spec { op: Op::Copy, sources: vec![base.join("tree/big.bin")], dest: remote_dir.join("tree"), verify: false, policy: Conflict::Overwrite },
            0,
        ));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        assert_eq!(crate::vfs::read_head(&remote_dir.join("tree/big.bin"), 100).unwrap(), b"short now");
        let names: Vec<String> = crate::vfs::list(&remote_dir.join("tree")).entries.into_iter().map(|e| e.name).collect();
        assert!(names.iter().all(|n| !n.contains("ryfile-part") && !n.ends_with(".part") && !n.contains("ryfile-aside")), "{names:?}");
        // a synchronization: a new file deep in new folders, and one replaced
        fs::create_dir_all(base.join("tree/new/deep")).unwrap();
        fs::write(base.join("tree/new/deep/n.txt"), b"new").unwrap();
        fs::write(base.join("tree/sub/small.txt"), b"hello again").unwrap();
        let sources = vec![base.join("tree/new/deep/n.txt"), base.join("tree/sub/small.txt")];
        let p = wait(&m.start(
            Spec {
                op: Op::Sync { base: base.clone(), expect: Default::default() },
                sources,
                dest: remote_dir.clone(),
                verify: false,
                policy: Conflict::Overwrite,
            },
            0,
        ));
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
        let spec = Spec {
            op: Op::Sync { base: a.clone(), expect: Default::default() },
            sources: vec![a.join("x/y/f.txt"), a.join("whole")],
            dest: b.clone(),
            verify: false,
            policy: Conflict::Overwrite,
        };
        let p = wait(&m.start(spec, 0));
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        assert_eq!(fs::read(b.join("x/y/f.txt")).unwrap(), b"f");
        assert_eq!(fs::read(b.join("whole/in/g.txt")).unwrap(), b"g");
        assert!(!b.join("x/y/g.txt").exists());
    }

    /// An item changed on either side after the comparison is skipped, never written over;
    /// the others go on.
    #[test]
    fn sync_skips_what_changed_since_the_comparison() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        for n in ["ok", "src_changed", "dst_changed", "dst_appeared"] {
            fs::write(a.join(n), b"new").unwrap();
        }
        // nothing replaced goes through: the trash is left alone
        fs::write(b.join("src_changed"), b"old").unwrap();
        fs::write(b.join("dst_changed"), b"old").unwrap();
        let seen = |p: &Path| {
            let m = fs::symlink_metadata(p).unwrap();
            Seen { size: m.len(), mtime: m.mtime(), dir: false }
        };
        let mut expect = std::collections::BTreeMap::new();
        for n in ["src_changed", "dst_changed"] {
            expect.insert(PathBuf::from(n), Expect { src: Some(seen(&a.join(n))), dst: Some(seen(&b.join(n))) });
        }
        for n in ["ok", "dst_appeared"] {
            expect.insert(PathBuf::from(n), Expect { src: Some(seen(&a.join(n))), dst: None });
        }
        // then, before the job: each changes on one side
        fs::write(a.join("src_changed"), b"newer still").unwrap();
        fs::write(b.join("dst_changed"), b"edited on the right").unwrap();
        fs::write(b.join("dst_appeared"), b"made meanwhile").unwrap();
        let sources = ["ok", "src_changed", "dst_changed", "dst_appeared"].iter().map(|n| a.join(n)).collect();
        let mut m = Manager::new(egui::Context::default());
        let spec = Spec { op: Op::Sync { base: a.clone(), expect }, sources, dest: b.clone(), verify: false, policy: Conflict::Overwrite };
        let p = wait(&m.start(spec, 0));
        assert_eq!(fs::read(b.join("ok")).unwrap(), b"new");
        assert_eq!(fs::read(b.join("src_changed")).unwrap(), b"old");
        assert_eq!(fs::read(b.join("dst_changed")).unwrap(), b"edited on the right");
        assert_eq!(fs::read(b.join("dst_appeared")).unwrap(), b"made meanwhile");
        let mut skipped: Vec<String> = p.errors.iter().map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        skipped.sort();
        assert_eq!(skipped, ["dst_appeared", "dst_changed", "src_changed"]);
        assert!(p.trashed.is_empty());
    }

    /// A synchronization between a folder and one inside it is refused, and nothing is
    /// written; so is a path that leads out of the folders.
    #[test]
    fn sync_refuses_nested_folders_and_odd_paths() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        fs::create_dir_all(a.join("in")).unwrap();
        fs::write(a.join("f"), b"f").unwrap();
        let mut m = Manager::new(egui::Context::default());
        for (base, dest) in [(a.clone(), a.join("in")), (a.join("in"), a.clone())] {
            let spec = Spec {
                op: Op::Sync { base: base.clone(), expect: Default::default() },
                sources: vec![a.join("f")],
                dest,
                verify: false,
                policy: Conflict::Overwrite,
            };
            let p = wait(&m.start(spec, 0));
            assert!(matches!(p.status, Status::Failed(_)));
            assert!(!a.join("in/f").exists());
        }
        assert!(nested(Path::new("/x/y"), Path::new("/x")) && nested(Path::new("/x"), Path::new("/x")));
        assert!(!nested(Path::new("/x/y"), Path::new("/x/yz")));
        assert!(plain_rel(Path::new("a/b")) && !plain_rel(Path::new("a/../b")) && !plain_rel(Path::new("")) && !plain_rel(Path::new("/a")));
    }

    /// A folder chosen with a file inside it (search results list both): the file goes along
    /// with the folder only, not a second time beside it, and a move does not trip over it.
    #[test]
    fn nested_choice_is_done_once() {
        let zip = Op::Compress { name: "o.zip".into(), format: Default::default(), level: Default::default() };
        for op in [Op::Copy, Op::Move, zip] {
            let dir = tempfile::tempdir().unwrap();
            let (a, out) = (dir.path().join("a"), dir.path().join("out"));
            fs::create_dir_all(&a).unwrap();
            fs::create_dir_all(&out).unwrap();
            fs::write(a.join("f"), b"f").unwrap();
            let mut m = Manager::new(egui::Context::default());
            let job = m.start(Spec { op: op.clone(), sources: vec![a.join("f"), a.clone()], dest: out.clone(), verify: false, policy: Conflict::Ask }, 0);
            assert_eq!(job.spec.sources, vec![a.clone()], "{op:?}");
            let p = wait(&job);
            assert_eq!(p.status, Status::Done, "{op:?}: {:?}", p.errors);
            assert!(!out.join("f").exists(), "{op:?}");
            if matches!(op, Op::Compress { .. }) {
                assert!(out.join("o.zip").exists());
            } else {
                assert_eq!(fs::read(out.join("a/f")).unwrap(), b"f", "{op:?}");
            }
        }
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
        let p = wait(&m.start(
            Spec { op: Op::Extract { into_folder: true }, sources: vec![base.join("pack.tar.zst")], dest: out.clone(), verify: false, policy: Conflict::Ask },
            0,
        ));
        assert_eq!(p.status, Status::Done, "{:?}", p.errors);
        let run = out.join("pack/pack/sub/run.sh");
        assert_eq!(fs::read(&run).unwrap(), b"#!/bin/sh\necho hi\n");
        assert_eq!(fs::metadata(&run).unwrap().permissions().mode() & 0o777, 0o750);
        assert_eq!(fs::read_link(out.join("pack/pack/link")).unwrap(), PathBuf::from("sub/run.sh"));
    }
}
