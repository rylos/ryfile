//! Drives and mounts for the sidebar: what is mounted (from /proc/self/mountinfo,
//! without the system's pseudo file systems) and the removable partitions not mounted
//! yet (lsblk), mounted and unmounted with udisksctl.

use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Device {
    pub label: String,
    pub mount: Option<PathBuf>,
    pub dev: Option<String>,
    pub removable: bool,
    pub network: bool,
    pub fstype: String,
    /// a share of a server saved as a connection (cifs): shown under the connection, not
    /// among the devices; ryfile still uses the mount (F4, opening files)
    pub of_connection: bool,
}

const PSEUDO: &[&str] = &[
    "proc",
    "sysfs",
    "devtmpfs",
    "devpts",
    "tmpfs",
    "cgroup",
    "cgroup2",
    "pstore",
    "bpf",
    "securityfs",
    "debugfs",
    "tracefs",
    "configfs",
    "fusectl",
    "mqueue",
    "hugetlbfs",
    "autofs",
    "efivarfs",
    "binfmt_misc",
    "rpc_pipefs",
    "nsfs",
    "ramfs",
    "overlay",
    "squashfs",
    "fuse.portal",
    "fuse.gvfsd-fuse",
    "fuse.snapfuse",
    "selinuxfs",
    "fuse.lxcfs",
];

pub fn list() -> Vec<Device> {
    let mut out = Vec::new();
    let text = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let home = crate::fsx::home();
    let uid = crate::fsx::my_uid();
    let gvfs = PathBuf::from(format!("/run/user/{uid}/gvfs"));
    let mut seen_src = std::collections::HashSet::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let Some(sep) = fields.iter().position(|f| *f == "-") else { continue };
        let mount = crate::trash::unescape_mount(fields.get(4).unwrap_or(&""));
        let fstype = fields.get(sep + 1).copied().unwrap_or("").to_string();
        let source = fields.get(sep + 2).copied().unwrap_or("").to_string();
        if PSEUDO.contains(&fstype.as_str()) {
            continue;
        }
        let m = mount.to_string_lossy();
        if m.starts_with("/boot")
            || m.starts_with("/efi")
            || m.starts_with("/var/")
            || m.starts_with("/snap")
            || m.starts_with("/sys")
            || m.starts_with("/proc")
            || m.starts_with("/run/credentials")
            || m == "/home"
            || m.starts_with("/.snapshots")
            || m.starts_with("/root")
            || m.starts_with("/srv")
            || m.starts_with("/opt")
            || m.starts_with("/usr")
            || m.starts_with("/tmp")
            || (m.starts_with("/run/user") && !mount.starts_with(&gvfs))
            || mount.starts_with(&home) && mount != home && !m.contains("/mnt")
        {
            continue;
        }
        if mount == *"/" || mount == home {
            continue;
        }
        // btrfs subvolumes of one disk mounted several times: once
        if !seen_src.insert((source.clone(), fstype.clone())) && !fstype.starts_with("fuse") {
            continue;
        }
        let network = matches!(fstype.as_str(), "cifs" | "smb3" | "nfs" | "nfs4" | "fuse.sshfs" | "fuse.rclone" | "davfs" | "9p") || mount.starts_with(&gvfs);
        let removable = m.starts_with("/run/media") || m.starts_with("/media");
        let label = mount.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| m.to_string());
        let of_connection = matches!(fstype.as_str(), "cifs" | "smb3") && of_connection(&source, fields.get(sep + 3).copied().unwrap_or(""));
        out.push(Device { label, mount: Some(mount), dev: Some(source), removable, network, fstype, of_connection });
    }
    out.extend(unmounted());
    out.sort_by(|a, b| (a.network, &a.label).cmp(&(b.network, &b.label)));
    out
}

/// Removable partitions with a file system and no mount point.
fn unmounted() -> Vec<Device> {
    let Ok(o) = std::process::Command::new("lsblk").args(["-J", "-b", "-o", "PATH,LABEL,FSTYPE,MOUNTPOINT,RM,HOTPLUG,SIZE,TYPE"]).output() else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&o.stdout) else { return Vec::new() };
    let mut out = Vec::new();
    fn walk(n: &serde_json::Value, out: &mut Vec<Device>, parent_rm: bool) {
        let rm = n["rm"].as_bool().unwrap_or(false) || n["hotplug"].as_bool().unwrap_or(false) || parent_rm;
        let fstype = n["fstype"].as_str().unwrap_or("");
        let mounted = !n["mountpoint"].is_null();
        let ty = n["type"].as_str().unwrap_or("");
        if rm && !mounted && !fstype.is_empty() && fstype != "swap" && fstype != "crypto_LUKS" && (ty == "part" || ty == "disk") {
            let size = n["size"].as_u64().unwrap_or(0);
            let label = n["label"].as_str().map(String::from).unwrap_or_else(|| crate::i18n::trf("{} drive", &[&crate::fsx::human(size)]));
            out.push(Device {
                label,
                mount: None,
                dev: n["path"].as_str().map(String::from),
                removable: true,
                network: false,
                fstype: fstype.into(),
                of_connection: false,
            });
        }
        if let Some(kids) = n["children"].as_array() {
            for k in kids {
                walk(k, out, rm);
            }
        }
    }
    for d in v["blockdevices"].as_array().into_iter().flatten() {
        walk(d, &mut out, false);
    }
    out
}

/// Mounts a partition with udisks; returns where.
pub fn mount(dev: &str) -> Result<PathBuf, String> {
    let o = std::process::Command::new("udisksctl").args(["mount", "--no-user-interaction", "-b", dev]).output().map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_string());
    }
    // "Mounted /dev/sdb1 at /run/media/marco/LABEL"
    // "Mounted /dev/sdb1 at /run/media/marco/LABEL" (older udisks add a final period)
    let line = text.trim();
    line.split_once(" at ")
        .map(|(_, p)| PathBuf::from(p.strip_suffix('.').filter(|q| !std::path::Path::new(p).exists() && std::path::Path::new(q).exists()).unwrap_or(p)))
        .ok_or(text.clone())
}

pub fn unmount(dev: &str, power_off: bool) -> Result<(), String> {
    let o = std::process::Command::new("udisksctl").args(["unmount", "--no-user-interaction", "-b", dev]).output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
        return Err(if err.contains("busy") { crate::i18n::tr("The drive is busy: close the files open on it").into() } else { err });
    }
    if power_off {
        let _ = std::process::Command::new("udisksctl").args(["power-off", "--no-user-interaction", "-b", dev]).output();
    }
    Ok(())
}

/// Whether the cifs mount of `source` (//server/share; `opts` its super options, with the
/// address it used) is of a server saved as an SMB connection, by name or by address.
fn of_connection(source: &str, opts: &str) -> bool {
    let server = source.replace('\\', "/").trim_start_matches('/').split('/').next().unwrap_or("").to_lowercase();
    let addr = opts.split(',').find_map(|o| o.strip_prefix("addr=")).and_then(|a| a.parse::<std::net::IpAddr>().ok());
    let short = |x: &str| x.split('.').next().unwrap_or("").to_string();
    crate::vfs::connections().iter().filter(|c| c.kind == crate::conns::Kind::Smb).any(|c| {
        let h = c.host.trim().to_lowercase();
        h == server || short(&h) == short(&server) || addr.is_some_and(|a| crate::open::addresses(&h).contains(&a))
    })
}
