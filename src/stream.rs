//! A file on a server played where it is: a loopback HTTP server with byte ranges hands it
//! to the player (mpv, VLC, Haruna, Celluloid… all read http://), so a film starts at once
//! and seeks without being fetched first. The URL carries a random token no other program
//! can guess; each connection of the player reads through its own handle on one connection
//! of the stream's own, and the server ends once the player has let go of it for a while.

use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the server waits with no player connected before it ends (a player paused keeps
/// its connection open, so this counts only once it has closed it or never came).
const IDLE: Duration = Duration::from_secs(120);

/// Whether a file is worth playing over the network instead of fetching it: sound and video.
pub fn streams(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    crate::media::is_av(&ext)
}

/// Serves the remote file `path` (`/:<id>/…`) and returns its URL. Blocking only for the
/// connection to the server and the file's size.
pub fn serve(path: &Path) -> io::Result<String> {
    let (id, parts) = crate::vfs::split(path).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a remote path"))?;
    let fs = crate::vfs::connect(&id)?;
    let len = fs.stat(&parts)?.size;
    let fs = Arc::new(Mutex::new(fs));
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let token = format!("{:016x}", xxhash_rust::xxh3::xxh3_64(&crate::conns::random_bytes::<16>()?));
    let name = parts.last().cloned().unwrap_or_default();
    let url = format!("http://127.0.0.1:{port}/{token}/{}", encode(&name));
    let want = format!("/{token}/");
    std::thread::Builder::new().name("ryfile-stream".into()).spawn(move || {
        let active = Arc::new(AtomicUsize::new(0));
        let mut idle_since = Instant::now();
        loop {
            match listener.accept() {
                Ok((conn, _)) => {
                    let _ = conn.set_nonblocking(false);
                    let (fs, active, want) = (fs.clone(), active.clone(), want.clone());
                    active.fetch_add(1, Ordering::SeqCst);
                    let parts = parts.clone();
                    let _ = std::thread::Builder::new().name("ryfile-stream-conn".into()).spawn(move || {
                        let _ = answer(conn, &fs, &parts, len, &want);
                        active.fetch_sub(1, Ordering::SeqCst);
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if active.load(Ordering::SeqCst) > 0 {
                        idle_since = Instant::now();
                    } else if idle_since.elapsed() > IDLE {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    })?;
    Ok(url)
}

/// The file's name as a URL path segment.
fn encode(name: &str) -> String {
    let mut out = String::new();
    for &c in name.as_bytes() {
        if c.is_ascii_alphanumeric() || b"-_.~".contains(&c) {
            out.push(c as char);
        } else {
            out.push_str(&format!("%{c:02X}"));
        }
    }
    out
}

/// One request: a GET or HEAD of the file, whole or a byte range.
fn answer(mut conn: TcpStream, fs: &Mutex<Box<dyn crate::remote::Fs>>, parts: &[String], len: u64, want: &str) -> io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut rd = BufReader::new(conn.try_clone()?);
    let mut line = String::new();
    rd.read_line(&mut line)?;
    let target = line.split_whitespace().nth(1).unwrap_or("").to_string();
    let head = line.starts_with("HEAD ");
    let mut range: Option<(u64, Option<u64>)> = None;
    loop {
        let mut h = String::new();
        if rd.read_line(&mut h)? == 0 || h.trim().is_empty() {
            break;
        }
        if let Some(v) = h.to_ascii_lowercase().strip_prefix("range:").map(|v| v.trim().to_string())
            && let Some(r) = v.strip_prefix("bytes=")
        {
            let (a, b) = r.split_once('-').unwrap_or((r, ""));
            range = a.parse().ok().map(|a| (a, b.parse().ok()));
        }
    }
    if !target.starts_with(want) {
        return conn.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    }
    if let Some((a, _)) = range
        && a >= len
        && len > 0
    {
        let hdr = format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return conn.write_all(hdr.as_bytes());
    }
    let (start, end) = match range {
        Some((a, b)) => (a, b.map(|b| b.min(len.saturating_sub(1))).unwrap_or(len.saturating_sub(1))),
        None => (0, len.saturating_sub(1)),
    };
    let n = if len == 0 { 0 } else { end.saturating_sub(start) + 1 };
    let hdr = if range.is_some() {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Length: {n}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{len}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
        )
    } else {
        format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n")
    };
    conn.write_all(hdr.as_bytes())?;
    if head || n == 0 {
        return Ok(());
    }
    // a handle of its own: the player's connections read side by side
    let mut reader = fs.lock().unwrap().reader(parts)?;
    reader.seek(SeekFrom::Start(start))?;
    let mut left = n;
    let mut buf = vec![0u8; 1 << 20];
    while left > 0 {
        let k = reader.read(&mut buf[..(left as usize).min(1 << 20)])?;
        if k == 0 {
            break;
        }
        // the player hangs up when it seeks or stops: that ends this request
        conn.write_all(&buf[..k])?;
        left -= k as u64;
    }
    Ok(())
}
