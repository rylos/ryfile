//! The MTP devices plugged into this computer: found in sysfs (an interface of class 6/1/1,
//! or one named "MTP" as Android names its vendor-class one), shown in the sidebar, and
//! opened only when asked, so a phone another program uses (gvfs, KDE) is left alone until
//! then. Opening starts the device's broker thread ([`super::broker`]); the file manager
//! talks to it over a socket pair, as rynas's workers do.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use super::broker::{self, Job};
use super::device::{self, Device};
use super::session::Session;
use super::usb::Usb;

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub id: String,
    pub label: String,
    pub busnum: u32,
    pub devnum: u32,
    pub interface: u8,
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

fn read(dir: &Path, attr: &str) -> String {
    std::fs::read_to_string(dir.join(attr)).map(|s| s.trim().to_string()).unwrap_or_default()
}

/// The MTP devices plugged in. Reads only sysfs: cheap, never touches a device.
pub fn scan() -> Vec<Found> {
    let base = Path::new("/sys/bus/usb/devices");
    let Ok(rd) = std::fs::read_dir(base) else { return Vec::new() };
    let mut names: Vec<String> = rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    let mut out = Vec::new();
    for name in names.iter().filter(|n| !n.contains(':') && !n.starts_with("usb")) {
        let dir = base.join(name);
        let (Ok(busnum), Ok(devnum)) = (read(&dir, "busnum").parse::<u32>(), read(&dir, "devnum").parse::<u32>()) else { continue };
        let prefix = format!("{name}:");
        let interface = names.iter().filter(|n| n.starts_with(&prefix)).find_map(|n| {
            let i = base.join(n);
            let class = (read(&i, "bInterfaceClass"), read(&i, "bInterfaceSubClass"), read(&i, "bInterfaceProtocol"));
            let mtp = class == ("06".into(), "01".into(), "01".into()) || read(&i, "interface") == "MTP";
            mtp.then(|| u8::from_str_radix(&read(&i, "bInterfaceNumber"), 16).ok()).flatten()
        });
        let Some(interface) = interface else { continue };
        let (vendor, product, serial) = (read(&dir, "idVendor"), read(&dir, "idProduct"), read(&dir, "serial"));
        let key = format!("{vendor}:{product}:{}", if serial.is_empty() { name.as_str() } else { serial.as_str() });
        let (maker, model) = (read(&dir, "manufacturer"), read(&dir, "product"));
        let label = if model.is_empty() {
            if maker.is_empty() { "MTP".to_string() } else { maker }
        } else if maker.is_empty() || model.to_lowercase().contains(&maker.to_lowercase()) {
            model
        } else {
            format!("{maker} {model}")
        };
        out.push(Found { id: format!("mtp-{:012x}", fnv(&key) & 0xFFFF_FFFF_FFFF), label: label.replace('_', " "), busnum, devnum, interface });
    }
    out
}

/// The devices opened: their broker's queue, to close the session on Disconnect.
fn open_ones() -> &'static Mutex<HashMap<String, mpsc::Sender<Job>>> {
    static M: OnceLock<Mutex<HashMap<String, mpsc::Sender<Job>>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

pub fn is_open(id: &str) -> bool {
    open_ones().lock().unwrap().contains_key(id)
}

/// Opens a device: claims its MTP interface, opens the session and starts the broker.
/// Blocking (the phone may take a while to answer): call it on a thread.
pub fn open(f: &Found) -> std::io::Result<()> {
    if is_open(&f.id) {
        return Ok(());
    }
    let node = format!("/dev/bus/usb/{:03}/{:03}", f.busnum, f.devnum);
    let file = std::fs::OpenOptions::new().read(true).write(true).open(&node).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            std::io::Error::new(e.kind(), t!("no access to {}: the udev rules of libmtp give it to the user at the desk", node))
        } else {
            e
        }
    })?;
    let fd: OwnedFd = file.into();
    let usb = Usb::open(fd, f.interface).map_err(|e| {
        if e.to_string().contains("busy") || e.raw_os_error() == Some(libc::EBUSY) {
            std::io::Error::new(
                std::io::ErrorKind::ResourceBusy,
                t!("the device is in use by another program (a gvfs or KDE file manager): close it there first"),
            )
        } else {
            e
        }
    })?;
    let session = Session::open(usb)?;
    let mut dev = Device::new(session, device::mktime);
    let (tx, rx) = mpsc::channel::<Job>();
    let id = f.id.clone();
    std::thread::Builder::new().name("ryfile-mtp".into()).spawn(move || {
        let _ = broker::serve(&mut dev, rx);
        // the device went away or was let go
        open_ones().lock().unwrap().remove(&id);
        crate::remote::mtp::unregister(&id);
    })?;
    let (ours, theirs) = UnixStream::pair()?;
    let t2 = tx.clone();
    std::thread::Builder::new().name("ryfile-mtp-link".into()).spawn(move || broker::client(theirs, t2))?;
    let client = crate::remote::mtp::Client::new(ours)?;
    crate::remote::mtp::register(&f.id, Arc::new(client));
    open_ones().lock().unwrap().insert(f.id.clone(), tx);
    Ok(())
}

/// Lets a device go: the session is closed, so the phone shows it is free.
pub fn close(id: &str) {
    crate::remote::mtp::unregister(id);
    if let Some(tx) = open_ones().lock().unwrap().remove(id) {
        broker::stop(&tx, std::time::Duration::from_secs(5));
    }
}
