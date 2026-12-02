//! One ryfile in memory, as Dolphin keeps one: the first `ryfile` starts `ryfile --daemon`
//! in the background and hands it what to open; every later one hands its folders over a
//! socket and ends at once. The daemon keeps the graphics driver loaded, so a window opens
//! again in a few milliseconds instead of the driver's 70-300; with a window already open,
//! the folders come as new tabs.
//!
//! The socket is `$XDG_RUNTIME_DIR/ryfile.sock` (the user's own runtime directory, 0700).
//! A request is the folders, one absolute path per line, then an empty line; the daemon
//! answers "ok".

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::egui;

/// The version and the time the program file was written: a new build (or an update) is
/// another ryfile even with the same version number.
fn build_id() -> String {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        use std::os::unix::fs::MetadataExt;
        let t = std::env::current_exe().and_then(std::fs::metadata).map(|m| m.mtime()).unwrap_or(0);
        format!("{}+{t}", env!("CARGO_PKG_VERSION"))
    })
    .clone()
}

pub fn socket_path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute())?;
    Some(dir.join("ryfile.sock"))
}

/// A window to open (or tabs for the open one), with the launcher's activation token.
pub struct Request {
    pub paths: Vec<PathBuf>,
    pub token: Option<String>,
}

fn send(stream: &mut UnixStream, paths: &[PathBuf]) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut msg = format!("version:{}\n", build_id());
    if let Ok(t) = std::env::var("XDG_ACTIVATION_TOKEN") {
        msg.push_str(&format!("token:{t}\n"));
    }
    for p in paths {
        // a path with a line break cannot go this way: it is left out
        let s = p.to_string_lossy();
        if !s.contains('\n') {
            msg.push_str(&s);
            msg.push('\n');
        }
    }
    msg.push('\n');
    stream.write_all(msg.as_bytes())?;
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer)?;
    match answer.trim() {
        "ok" => Ok(()),
        // a daemon of another version (ryfile was updated): it steps aside
        "old" => Err(std::io::Error::other("old")),
        _ => Err(std::io::Error::other("no answer")),
    }
}

/// The daemon is of an older ryfile than the one asking: it ends when its window closes.
static STALE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn stale() -> bool {
    STALE.load(std::sync::atomic::Ordering::SeqCst)
}

/// Hands `paths` to the ryfile in memory, starting it when there is none. `false`: no
/// daemon could be reached, this process should open the window itself.
pub fn hand_over(paths: &[PathBuf]) -> bool {
    let Some(sock) = socket_path() else { return false };
    if let Ok(mut s) = UnixStream::connect(&sock) {
        match send(&mut s, paths) {
            Ok(()) => return true,
            Err(e) if e.to_string() == "old" => {}
            Err(_) => return false,
        }
    }
    // none yet (or an old one that stepped aside): start it, detached from this terminal and this process
    let Ok(exe) = std::env::current_exe() else { return false };
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--daemon").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    use std::os::unix::process::CommandExt;
    // SAFETY: setsid between fork and exec touches no memory of this process
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    if cmd.spawn().is_err() {
        return false;
    }
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        if let Ok(mut s) = UnixStream::connect(&sock) {
            return send(&mut s, paths).is_ok();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

fn queue() -> &'static Mutex<Vec<Request>> {
    static Q: OnceLock<Mutex<Vec<Request>>> = OnceLock::new();
    Q.get_or_init(Default::default)
}

fn waker() -> &'static (Mutex<Option<egui::Context>>, std::sync::Condvar) {
    static W: OnceLock<(Mutex<Option<egui::Context>>, std::sync::Condvar)> = OnceLock::new();
    W.get_or_init(|| (Mutex::new(None), std::sync::Condvar::new()))
}

/// The open window's context, so that a request wakes it up (None: no window).
pub fn set_window(ctx: Option<egui::Context>) {
    *waker().0.lock().unwrap() = ctx;
}

/// The requests that came for the open window.
pub fn take() -> Vec<Request> {
    std::mem::take(&mut *queue().lock().unwrap())
}

/// Waits for the next request while no window is open; None when this daemon must end.
pub fn wait() -> Option<Request> {
    let (m, cv) = waker();
    let mut g = m.lock().unwrap();
    loop {
        if stale() {
            return None;
        }
        if let Some(r) = {
            let mut q = queue().lock().unwrap();
            (!q.is_empty()).then(|| q.remove(0))
        } {
            return Some(r);
        }
        g = cv.wait(g).unwrap();
    }
}

/// Takes the socket and listens on it: Err when another daemon already has it.
pub fn listen() -> std::io::Result<()> {
    // read now: once the program file is replaced, it can no longer be read
    let _ = build_id();
    let sock = socket_path().ok_or_else(|| std::io::Error::other("no XDG_RUNTIME_DIR"))?;
    if UnixStream::connect(&sock).is_ok() {
        return Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, "ryfile is already running"));
    }
    // left by a daemon that ended without cleaning up
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock)?;
    std::thread::Builder::new().name("ryfile-instance".into()).spawn(move || {
        for s in listener.incoming().flatten() {
            let _ = serve(s);
        }
    })?;
    Ok(())
}

fn serve(mut s: UnixStream) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut r = BufReader::new(s.try_clone()?);
    let (mut paths, mut token) = (Vec::new(), None);
    let mut line = String::new();
    loop {
        line.clear();
        if r.read_line(&mut line)? == 0 {
            break;
        }
        let l = line.trim_end_matches('\n');
        if l.is_empty() {
            break;
        }
        if let Some(v) = l.strip_prefix("version:") {
            if v != build_id() {
                // the new ryfile starts its own daemon; this one goes when its window closes
                STALE.store(true, std::sync::atomic::Ordering::SeqCst);
                remove_socket();
                waker().1.notify_all();
                return s.write_all(b"old\n");
            }
            continue;
        }
        match l.strip_prefix("token:") {
            Some(t) => token = Some(t.to_string()),
            None => paths.push(PathBuf::from(l)),
        }
    }
    queue().lock().unwrap().push(Request { paths, token });
    let (m, cv) = waker();
    if let Some(ctx) = m.lock().unwrap().as_ref() {
        ctx.request_repaint();
    }
    cv.notify_all();
    s.write_all(b"ok\n")
}

pub fn remove_socket() {
    if let Some(s) = socket_path() {
        let _ = std::fs::remove_file(s);
    }
}
