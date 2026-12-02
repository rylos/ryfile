//! The archives "Compress…" writes, as rynas's File does: zip (opens anywhere, the writer
//! of [`crate::zip`]) or tar.zst (faster and smaller, keeps permissions, owners and links:
//! a tar stream through the system libzstd, multithreaded, both in this process).

use crate::zip::ZipWriter;
use std::fs::File;
use std::io::{self, BufWriter, Read};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Format {
    #[default]
    Zip,
    TarZst,
}

/// The compression asked for. zip offers None, Fast and Normal; tar.zst Fast, Normal and
/// Best (zstd levels 1, 3, 9).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Level {
    None,
    Fast,
    #[default]
    Normal,
    Best,
}

/// The extensions of a zstd-compressed tar; the first is the one written.
pub const TAR_ZSTD: [&str; 4] = [".tar.zst", ".tar.zstd", ".tzst", ".tzstd"];

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Zip => ".zip",
            Format::TarZst => TAR_ZSTD[0],
        }
    }

    /// The levels the dialog offers for this format.
    pub fn levels(self) -> &'static [Level] {
        match self {
            Format::Zip => &[Level::Normal, Level::Fast, Level::None],
            Format::TarZst => &[Level::Normal, Level::Fast, Level::Best],
        }
    }
}

/// "Photos.tar.zst" → "Photos", "data.zip" → "data": the name without an archive extension.
pub fn stem(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for ext in [".zip", ".tar.zst", ".tar.zstd", ".tzst", ".tzstd"] {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

/// The file name of a new archive: the user's, with the format's extension added when it
/// does not end with one of its own already.
pub fn file_name(name: &str, format: Format) -> String {
    let name = name.trim();
    let lower = name.to_ascii_lowercase();
    let has = match format {
        Format::Zip => lower.ends_with(".zip"),
        Format::TarZst => TAR_ZSTD.iter().any(|e| lower.ends_with(e)),
    };
    if has { name.to_string() } else { format!("{name}{}", format.ext()) }
}

/// The zstd level of a choice. Measured on rynas with three workers: level 3 (zstd's own
/// default) goes faster than a hard disk writes; 9 makes archives some 9% smaller at a
/// fifth of the speed; above it the gain is a few percent for many times the time.
fn zstd_level(level: Level) -> i32 {
    match level {
        Level::Fast => 1,
        Level::Best => 9,
        Level::None | Level::Normal => 3,
    }
}

/// zstd's worker threads: every core but one, at most four (some 36 MB each).
fn zstd_workers() -> u32 {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    cores.saturating_sub(1).clamp(1, 4) as u32
}

type Out = BufWriter<File>;

/// An archive being written, entry by entry.
pub enum Writer {
    Zip(ZipWriter<Out>, crate::zip::Level),
    Tar(Box<tar::Builder<zstd::stream::write::Encoder<'static, Out>>>),
}

impl Writer {
    pub fn new(file: File, format: Format, level: Level) -> io::Result<Writer> {
        let out = BufWriter::with_capacity(1 << 20, file);
        Ok(match format {
            Format::Zip => {
                let l = match level {
                    Level::None => crate::zip::Level::Store,
                    Level::Fast => crate::zip::Level::Fast,
                    Level::Normal | Level::Best => crate::zip::Level::Normal,
                };
                Writer::Zip(ZipWriter::new(out), l)
            }
            Format::TarZst => {
                let mut enc = zstd::stream::write::Encoder::new(out, zstd_level(level))?;
                // a libzstd built without threads refuses the workers: it compresses here
                if enc.multithread(zstd_workers()).is_ok() {
                    // jobs of 8 MiB: half the memory of the default at level 9
                    let _ = enc.set_parameter(zstd::zstd_safe::CParameter::JobSize(8 << 20));
                }
                enc.include_checksum(true)?;
                let mut b = tar::Builder::new(enc);
                b.mode(tar::HeaderMode::Complete);
                b.follow_symlinks(false);
                Writer::Tar(Box::new(b))
            }
        })
    }

    fn header(meta: &std::fs::Metadata, kind: tar::EntryType) -> tar::Header {
        use std::os::unix::fs::MetadataExt;
        let mut h = tar::Header::new_gnu();
        h.set_mode(meta.mode() & 0o7777);
        h.set_mtime(meta.mtime().max(0) as u64);
        h.set_uid(u64::from(meta.uid()));
        h.set_gid(u64::from(meta.gid()));
        h.set_size(0);
        h.set_entry_type(kind);
        h
    }

    pub fn add_dir(&mut self, rel: &str, meta: &std::fs::Metadata) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        match self {
            Writer::Zip(z, _) => z.add_dir(rel, meta.mtime(), meta.mode()),
            Writer::Tar(t) => {
                let mut h = Self::header(meta, tar::EntryType::Directory);
                t.append_data(&mut h, rel, io::empty())
            }
        }
    }

    pub fn add_symlink(&mut self, rel: &str, meta: &std::fs::Metadata, target: &Path) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        match self {
            Writer::Zip(z, _) => z.add_symlink(rel, meta.mtime(), &target.to_string_lossy()),
            Writer::Tar(t) => {
                let mut h = Self::header(meta, tar::EntryType::Symlink);
                t.append_link(&mut h, rel, target)
            }
        }
    }

    /// A file's data; `progress` hears of every chunk and may stop all with an error.
    /// Answers whether the file got shorter while it was read (a tar entry is then filled
    /// with zeros to the size its header says).
    pub fn add_file(&mut self, rel: &str, meta: &std::fs::Metadata, file: &mut File, progress: &mut dyn FnMut(u64) -> io::Result<()>) -> io::Result<bool> {
        use std::os::unix::fs::MetadataExt;
        match self {
            Writer::Zip(z, level) => {
                let level = *level;
                z.add_file(rel, meta.mtime(), meta.mode(), file, level, progress)?;
                Ok(false)
            }
            Writer::Tar(t) => {
                let mut h = Self::header(meta, tar::EntryType::Regular);
                h.set_size(meta.len());
                let mut data = Exact { inner: file, left: meta.len(), short: false, progress };
                t.append_data(&mut h, rel, &mut data)?;
                Ok(data.short)
            }
        }
    }

    /// Writes the end of the archive and puts it on disk.
    pub fn finish(self) -> io::Result<()> {
        let out = match self {
            Writer::Zip(z, _) => z.finish()?,
            Writer::Tar(t) => t.into_inner()?.finish()?,
        };
        out.into_inner().map_err(|e| e.into_error())?.sync_all()
    }
}

/// A file's data exactly as long as its tar header says: zeros after the end when the file
/// got shorter meanwhile (`short`), nothing past it when it grew, so the archive stays
/// readable.
struct Exact<'a, R> {
    inner: R,
    left: u64,
    short: bool,
    progress: &'a mut dyn FnMut(u64) -> io::Result<()>,
}

impl<R: Read> Read for Exact<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = buf.len().min(usize::try_from(self.left).unwrap_or(usize::MAX));
        let mut n = if self.short { 0 } else { self.inner.read(&mut buf[..want])? };
        if n == 0 {
            self.short = true;
            buf[..want].fill(0);
            n = want;
        }
        self.left -= n as u64;
        (self.progress)(n as u64)?;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn names_follow_the_format() {
        assert_eq!(file_name("Photos", Format::TarZst), "Photos.tar.zst");
        assert_eq!(file_name("Photos.tzst", Format::TarZst), "Photos.tzst");
        assert_eq!(file_name("data.ZIP", Format::Zip), "data.ZIP");
        assert_eq!(file_name("data", Format::Zip), "data.zip");
        assert_eq!(stem("a.tar.zst"), "a");
        assert_eq!(stem("a.zip"), "a");
        assert_eq!(stem("a.txt"), "a.txt");
        assert_eq!((zstd_level(Level::Fast), zstd_level(Level::Normal), zstd_level(Level::Best)), (1, 3, 9));
        assert!((1..=4).contains(&zstd_workers()));
    }

    #[test]
    fn writes_a_tar_zst_that_bsdtar_reads() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        fs::create_dir(d.join("src")).unwrap();
        fs::write(d.join("src/a.txt"), "hello hello hello").unwrap();
        std::os::unix::fs::symlink("a.txt", d.join("src/link")).unwrap();
        let out = d.join("out.tar.zst");
        let mut w = Writer::new(File::create(&out).unwrap(), Format::TarZst, Level::Best).unwrap();
        w.add_dir("src", &fs::symlink_metadata(d.join("src")).unwrap()).unwrap();
        let m = fs::symlink_metadata(d.join("src/a.txt")).unwrap();
        let mut seen = 0;
        let short = w.add_file("src/a.txt", &m, &mut File::open(d.join("src/a.txt")).unwrap(), &mut |n| {
            seen += n;
            Ok(())
        });
        assert!(!short.unwrap());
        assert_eq!(seen, 17);
        w.add_symlink("src/link", &fs::symlink_metadata(d.join("src/link")).unwrap(), Path::new("a.txt")).unwrap();
        w.finish().unwrap();
        // read back with the zstd and tar crates
        let dec = zstd::stream::read::Decoder::new(File::open(&out).unwrap()).unwrap();
        let mut ar = tar::Archive::new(dec);
        let mut names = Vec::new();
        for e in ar.entries().unwrap() {
            let mut e = e.unwrap();
            let p = e.path().unwrap().to_string_lossy().into_owned();
            if p == "src/a.txt" {
                let mut s = String::new();
                e.read_to_string(&mut s).unwrap();
                assert_eq!(s, "hello hello hello");
            }
            if p == "src/link" {
                assert_eq!(e.link_name().unwrap().unwrap().to_string_lossy(), "a.txt");
            }
            names.push(p);
        }
        assert_eq!(names, ["src", "src/a.txt", "src/link"]);
    }
}
