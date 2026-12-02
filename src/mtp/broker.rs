//! The broker of one MTP device: the only thread that talks to it, so everything of the
//! file manager that uses the device (browsing, previews, transfers, several at once)
//! shares one session and one cache of handles. In rynas it is a process of its own; here
//! a thread, started when the device is opened ([`super::desktop`]).

use std::io::{self, BufReader, BufWriter};
use std::os::unix::net::UnixStream;
use std::process::ExitCode;
use std::sync::mpsc;

use super::device::Device;
use super::proto::{self, Req, Resp};
use super::usb::Transport;

/// How long the broker, let go by rynasd, waits for the requests before it and the closing
/// of the session before it ends anyway.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// One request of a worker, and where its answer goes.
pub(crate) struct Job {
    req: Req,
    data: Vec<u8>,
    reply: mpsc::Sender<(Resp, Vec<u8>)>,
    /// rynasd let go of the device: the session is closed and the device's thread ends
    /// (never a worker's request: a worker cannot end the session of the others)
    stop: bool,
}

/// Whether an error means the device is gone (unplugged, or no longer answering at all).
fn gone(e: &io::Error) -> bool {
    e.raw_os_error() == Some(libc::ENODEV) || matches!(e.kind(), io::ErrorKind::ConnectionAborted | io::ErrorKind::NotConnected)
}

/// The device's thread: one request after another, until every worker and rynasd are gone.
pub(crate) fn serve<T: Transport>(dev: &mut Device<T>, rx: mpsc::Receiver<Job>) -> ExitCode {
    while let Ok(job) = rx.recv() {
        if job.stop {
            // files still in edit (an upload cut short) are ended, then the session
            dev.close_session();
            let _ = job.reply.send((Resp::ok(serde_json::Value::Null), Vec::new()));
            return ExitCode::SUCCESS;
        }
        let (resp, data) = answer(dev, job.req, &job.data);
        let lost = resp.errno == Some(libc::ENODEV);
        let _ = job.reply.send((resp, data));
        if lost {
            return ExitCode::FAILURE;
        }
    }
    dev.close_session();
    ExitCode::SUCCESS
}

/// One request against the device.
pub fn answer<T: Transport>(dev: &mut Device<T>, req: Req, data: &[u8]) -> (Resp, Vec<u8>) {
    let r: io::Result<(serde_json::Value, Vec<u8>)> = (|| {
        let v = |x: serde_json::Value| Ok((x, Vec::new()));
        match req {
            Req::Hello => v(serde_json::json!({ "name": dev.display_name(), "writable": dev.writable() })),
            Req::List { path } => v(serde_json::to_value(dev.list(&path)?).map_err(io::Error::other)?),
            Req::Stat { path } => v(serde_json::to_value(dev.stat(&path)?).map_err(io::Error::other)?),
            Req::Open { path } => {
                let (handle, entry) = dev.open(&path)?;
                v(serde_json::json!({ "handle": handle, "entry": entry }))
            }
            Req::Read { handle, offset, len } => {
                let bytes = dev.read(handle, offset, len.min(proto::MAX_DATA as u32))?;
                Ok((serde_json::Value::Null, bytes))
            }
            Req::Create { path } => v(serde_json::json!(dev.create(&path)?)),
            Req::Reopen { path, at } => v(serde_json::json!(dev.reopen(&path, at)?)),
            Req::Write { handle, offset } => {
                dev.write(handle, offset, data)?;
                v(serde_json::Value::Null)
            }
            Req::Close { handle } => {
                dev.close(handle)?;
                v(serde_json::Value::Null)
            }
            Req::Mkdir { path } => {
                dev.mkdir(&path)?;
                v(serde_json::Value::Null)
            }
            Req::Rename { from, to } => {
                dev.rename(&from, &to)?;
                v(serde_json::Value::Null)
            }
            Req::Remove { path, dir } => {
                dev.remove(&path, dir)?;
                v(serde_json::Value::Null)
            }
            Req::Space { path } => {
                let (free, total) = dev.space(&path)?;
                v(serde_json::json!({ "free": free, "total": total }))
            }
            Req::Writable { path } => v(serde_json::json!(dev.writable_at(&path)?)),
        }
    })();
    match r {
        Ok((v, bytes)) => (Resp::ok(v), bytes),
        Err(e) if gone(&e) => (Resp::err(&io::Error::from_raw_os_error(libc::ENODEV)), Vec::new()),
        Err(e) => (Resp::err(&e), Vec::new()),
    }
}

/// Asks the device's thread to close the session and waits for it, `wait` at most.
pub(crate) fn stop(tx: &mpsc::Sender<Job>, wait: std::time::Duration) {
    let (reply, done) = mpsc::channel();
    if tx.send(Job { req: Req::Hello, data: Vec::new(), reply, stop: true }).is_ok() {
        let _ = done.recv_timeout(wait);
    }
}

/// One worker's requests in turn; files it left open for writing are closed when it goes.
pub(crate) fn client(stream: UnixStream, tx: mpsc::Sender<Job>) {
    let Ok(w) = stream.try_clone() else { return };
    let (mut r, mut w) = (BufReader::new(stream), BufWriter::new(w));
    let mut open: Vec<u32> = Vec::new();
    let call = |req: Req, data: Vec<u8>| -> Option<(Resp, Vec<u8>)> {
        let (reply, rx) = mpsc::channel();
        tx.send(Job { req, data, reply, stop: false }).ok()?;
        rx.recv().ok()
    };
    while let Ok(Some((req, data))) = proto::read_frame::<Req>(&mut r) {
        let opens = matches!(req, Req::Create { .. } | Req::Reopen { .. });
        let closes = if let Req::Close { handle } = req { Some(handle) } else { None };
        let Some((resp, bytes)) = call(req, data) else { break };
        if opens && let Some(h) = resp.ok.as_ref().and_then(serde_json::Value::as_u64) {
            open.push(h as u32);
        }
        if let Some(h) = closes {
            open.retain(|x| *x != h);
        }
        if proto::write_frame(&mut w, &resp, &bytes).is_err() {
            break;
        }
    }
    for handle in open {
        let _ = call(Req::Close { handle }, Vec::new());
    }
}

