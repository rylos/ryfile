//! What the info panel says about photos, videos and songs: EXIF and track data read
//! in Rust (nom-exif), codecs and bitrate from ffprobe when it is installed.

use nom_exif::{EntryValue, ExifTag, GPSInfo, MediaKind, MediaParser, MediaSource, TrackInfoTag};
use std::path::Path;
use std::time::Duration;

pub type Facts = Vec<(String, String)>;

pub fn describe(path: &Path) -> Facts {
    if crate::vfs::is_remote(path) {
        return describe_remote(path);
    }
    let mut out = Facts::new();
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_string();
    if let Ok(ms) = std::fs::File::open(path).map_err(nom_exif::Error::from).and_then(MediaSource::seekable) {
        let mut parser = MediaParser::new();
        match ms.kind() {
            MediaKind::Image => {
                if let Ok(iter) = parser.parse_exif(ms) {
                    exif(&nom_exif::Exif::from(iter), &mut out);
                }
            }
            MediaKind::Track => {
                if let Ok(track) = parser.parse_track(ms) {
                    track_info(&track, &mut out);
                }
            }
        }
    }
    if !out.iter().any(|(k, _)| k == "Resolution")
        && crate::icons::is_image(&name)
        && let Some((w, h)) = if crate::heif::is_heif(&name) { crate::heif::dimensions(path) } else { image::image_dimensions(path).ok() }
    {
        out.insert(0, ("Resolution".into(), format!("{w} × {h}")));
    }
    if is_av(&ext) {
        ffprobe(path.as_os_str(), &mut out);
    }
    out
}

/// Width × height and length in seconds of a local picture, video or song, for the list's
/// columns: the image's header (turned by its EXIF orientation), the track's own data, and
/// ffprobe only for what those leave out (songs).
pub fn numbers(path: &Path) -> (Option<(u32, u32)>, Option<f64>) {
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_string();
    if crate::icons::is_image(&name) {
        let dims = if crate::heif::is_heif(&name) { crate::heif::dimensions(path) } else { image::image_dimensions(path).ok() };
        let turned = matches!(ext.as_str(), "jpg" | "jpeg" | "jfif" | "tif" | "tiff")
            && std::fs::File::open(path)
                .map_err(nom_exif::Error::from)
                .and_then(MediaSource::seekable)
                .and_then(|ms| MediaParser::new().parse_exif(ms))
                .is_ok_and(|iter| number(nom_exif::Exif::from(iter).get(ExifTag::Orientation)).is_some_and(|o| (5.0..=8.0).contains(&o)));
        return (dims.map(|(w, h)| if turned { (h, w) } else { (w, h) }), None);
    }
    if !is_av(&ext) {
        return (None, None);
    }
    let (mut dims, mut secs) = (None, None);
    if let Ok(ms) = std::fs::File::open(path).map_err(nom_exif::Error::from).and_then(MediaSource::seekable)
        && ms.kind() == MediaKind::Track
        && let Ok(t) = MediaParser::new().parse_track(ms)
    {
        if let (Some(w), Some(h)) = (number(t.get(TrackInfoTag::Width)), number(t.get(TrackInfoTag::Height)))
            && w > 0.0
            && h > 0.0
        {
            dims = Some((w as u32, h as u32));
        }
        secs = number(t.get(TrackInfoTag::DurationMs)).filter(|d| *d > 0.0).map(|d| d / 1000.0);
    }
    if secs.is_none() {
        let mut out = Facts::new();
        ffprobe(path.as_os_str(), &mut out);
        let get = |k: &str| out.iter().find(|(kk, _)| kk == k).map(|(_, v)| v.clone());
        secs = get("Duration").and_then(|d| unclock(&d));
        if dims.is_none() {
            dims = get("Resolution").and_then(|r| {
                let (w, h) = r.split_once(" × ")?;
                Some((w.parse().ok()?, h.parse().ok()?))
            });
        }
    }
    (dims, secs)
}

/// "1:02:03" or "2:03" back to seconds.
fn unclock(s: &str) -> Option<f64> {
    s.split(':').try_fold(0.0, |acc, p| Some(acc * 60.0 + p.parse::<f64>().ok()?))
}

/// The same for a file on a server: EXIF and tracks read through the connection (seeking
/// only to what they need), codecs and bitrate from ffprobe reading it over a loopback
/// HTTP server that serves byte ranges from the connection, so a video whose index sits at
/// its end is not fetched whole.
fn describe_remote(path: &Path) -> Facts {
    let mut out = Facts::new();
    let Some((id, parts)) = crate::vfs::split(path) else { return out };
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_string();
    let Ok(fs) = crate::vfs::connect(&id) else { return out };
    if let Ok(r) = fs.reader(&parts)
        && let Ok(ms) = MediaSource::seekable(r)
    {
        let mut parser = MediaParser::new();
        match ms.kind() {
            MediaKind::Image => {
                if let Ok(iter) = parser.parse_exif(ms) {
                    exif(&nom_exif::Exif::from(iter), &mut out);
                }
            }
            MediaKind::Track => {
                if let Ok(track) = parser.parse_track(ms) {
                    track_info(&track, &mut out);
                }
            }
        }
    }
    if is_av(&ext)
        && crate::open::has("ffprobe")
        && let Some((url, stop)) = serve_ranges(fs, parts)
    {
        ffprobe(std::ffi::OsStr::new(&url), &mut out);
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        // wake the listener so its thread ends
        let _ = std::net::TcpStream::connect(url.trim_start_matches("http://").split('/').next().unwrap_or(""));
    }
    out
}

/// The details a batch rename puts in names, by the mask's token: exif_date, exif_time,
/// camera, width, height, artist, album, title, track. Only those found.
pub type Fields = std::collections::HashMap<&'static str, String>;

/// [`Fields`] of one file: EXIF and tracks read in Rust, tags and sizes from ffprobe for
/// videos and songs (on a server through the same loopback server as the info panel).
pub fn fields(path: &Path) -> Fields {
    let mut out = Fields::new();
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_string();
    let remote = crate::vfs::is_remote(path);
    let mut conn = None;
    if remote {
        if let Some((id, parts)) = crate::vfs::split(path)
            && let Ok(fs) = crate::vfs::connect(&id)
        {
            if let Ok(r) = fs.reader(&parts)
                && let Ok(ms) = MediaSource::seekable(r)
            {
                media_fields(ms, &mut out);
            }
            conn = Some((fs, parts));
        }
    } else if let Ok(ms) = std::fs::File::open(path).map_err(nom_exif::Error::from).and_then(MediaSource::seekable) {
        media_fields(ms, &mut out);
    }
    if !out.contains_key("width")
        && !remote
        && crate::icons::is_image(&name)
        && let Some((w, h)) = if crate::heif::is_heif(&name) { crate::heif::dimensions(path) } else { image::image_dimensions(path).ok() }
    {
        out.insert("width", w.to_string());
        out.insert("height", h.to_string());
    }
    if is_av(&ext) && crate::open::has("ffprobe") {
        let v = match conn {
            Some((fs, parts)) => serve_ranges(fs, parts).and_then(|(url, stop)| {
                let v = probe_json(std::ffi::OsStr::new(&url));
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = std::net::TcpStream::connect(url.trim_start_matches("http://").split('/').next().unwrap_or(""));
                v
            }),
            None if !remote => probe_json(path.as_os_str()),
            None => None,
        };
        if let Some(v) = v {
            probe_fields(&v, &mut out);
        }
    }
    out
}

/// The EXIF or track part of [`fields`].
fn media_fields<R: std::io::Read + std::io::Seek>(ms: MediaSource<R>, out: &mut Fields) {
    let mut parser = MediaParser::new();
    match ms.kind() {
        MediaKind::Image => {
            if let Ok(iter) = parser.parse_exif(ms) {
                let e = nom_exif::Exif::from(iter);
                let w = number(e.get(ExifTag::ExifImageWidth)).or_else(|| number(e.get(ExifTag::ImageWidth)));
                let h = number(e.get(ExifTag::ExifImageHeight)).or_else(|| number(e.get(ExifTag::ImageHeight)));
                if let (Some(w), Some(h)) = (w, h)
                    && w > 0.0
                    && h > 0.0
                {
                    let turned = number(e.get(ExifTag::Orientation)).is_some_and(|o| (5.0..=8.0).contains(&o));
                    let (w, h) = if turned { (h, w) } else { (w, h) };
                    out.insert("width", (w as u64).to_string());
                    out.insert("height", (h as u64).to_string());
                }
                put_when(out, when(e.get(ExifTag::DateTimeOriginal)));
                if let Some(c) = camera(text(e.get(ExifTag::Make)), text(e.get(ExifTag::Model))) {
                    out.insert("camera", c);
                }
            }
        }
        MediaKind::Track => {
            if let Ok(t) = parser.parse_track(ms) {
                if let (Some(w), Some(h)) = (number(t.get(TrackInfoTag::Width)), number(t.get(TrackInfoTag::Height)))
                    && w > 0.0
                    && h > 0.0
                {
                    out.insert("width", (w as u64).to_string());
                    out.insert("height", (h as u64).to_string());
                }
                put_when(out, when(t.get(TrackInfoTag::CreateDate)));
                if let Some(c) = camera(text(t.get(TrackInfoTag::Make)), text(t.get(TrackInfoTag::Model))) {
                    out.insert("camera", c);
                }
            }
        }
    }
}

/// A date and time of EXIF ("2024-05-01 13:45:10") as exif_date and exif_time.
fn put_when(out: &mut Fields, w: Option<String>) {
    if let Some((d, t)) = w.as_deref().and_then(|w| w.split_once(' ')) {
        out.insert("exif_date", d.to_string());
        out.insert("exif_time", t.replace(':', "-"));
    }
}

/// The sizes and tags of ffprobe's JSON: the picture's size, title, artist, album and the
/// track's number (two digits, "3/12" gives 03).
fn probe_fields(v: &serde_json::Value, out: &mut Fields) {
    let streams = v["streams"].as_array().map(Vec::as_slice).unwrap_or_default();
    if let Some(s) = streams.iter().find(|s| s["codec_type"].as_str() == Some("video") && s["disposition"]["attached_pic"].as_i64() != Some(1)) {
        let (w, h) = (s["width"].as_u64().unwrap_or(0), s["height"].as_u64().unwrap_or(0));
        if w > 0 && h > 0 {
            out.insert("width", w.to_string());
            out.insert("height", h.to_string());
        }
    }
    // tags sit on the format (MP3, MP4, FLAC) or on the audio stream (Ogg, Opus)
    let audio = streams.iter().find(|s| s["codec_type"].as_str() == Some("audio"));
    let tag = |keys: &[&str]| {
        let mut places = vec![&v["format"]["tags"]];
        if let Some(a) = audio {
            places.push(&a["tags"]);
        }
        places.into_iter().find_map(|t| {
            keys.iter().find_map(|k| t[*k].as_str().or_else(|| t[k.to_uppercase()].as_str())).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
        })
    };
    for key in ["title", "artist", "album"] {
        if let Some(t) = tag(&[key]) {
            out.insert(key, t);
        }
    }
    if let Some(n) = tag(&["track", "tracknumber"]).and_then(|t| t.split('/').next().and_then(|n| n.trim().parse::<u32>().ok())) {
        out.insert("track", format!("{n:02}"));
    }
}

/// A loopback HTTP server for one remote file, with byte ranges, for ffprobe: its URL (with
/// a random path no other program can guess) and the flag that ends it.
fn serve_ranges(fs: Box<dyn crate::remote::Fs>, parts: Vec<String>) -> Option<(String, std::sync::Arc<std::sync::atomic::AtomicBool>)> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    let token = format!("{:016x}", xxhash_rust::xxh3::xxh3_64(&crate::conns::random_bytes::<16>().ok()?));
    let url = format!("http://127.0.0.1:{port}/{token}");
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let want = format!("/{token}");
    // each request on a thread of its own: ffprobe opens the next range (a seek to a video's
    // index at its end) before it hangs up on the one it was reading, so one at a time the
    // two waited on each other until ffprobe's time ran out
    let fs = std::sync::Arc::new(std::sync::Mutex::new(fs));
    let len = fs.lock().unwrap().reader(&parts).ok()?.len();
    std::thread::Builder::new()
        .name("ryfile-probe".into())
        .spawn(move || {
            for conn in listener.incoming() {
                if flag.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(conn) = conn else { continue };
                let (fs, parts, flag, want) = (fs.clone(), parts.clone(), flag.clone(), want.clone());
                let _ = std::thread::Builder::new().name("ryfile-probe-range".into()).spawn(move || serve_range(conn, &fs, &parts, len, &want, &flag));
            }
        })
        .ok()?;
    Some((url, stop))
}

/// One request of [`serve_ranges`]: the range asked for, read through a reader of its own.
fn serve_range(
    mut conn: std::net::TcpStream,
    fs: &std::sync::Mutex<Box<dyn crate::remote::Fs>>,
    parts: &[String],
    len: u64,
    want: &str,
    flag: &std::sync::atomic::AtomicBool,
) {
    use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
    use std::sync::atomic::Ordering;
    let _ = conn.set_read_timeout(Some(Duration::from_secs(10)));
    // a reader that stopped reading (ffprobe went elsewhere) does not hold the thread
    let _ = conn.set_write_timeout(Some(Duration::from_secs(10)));
    let Ok(c) = conn.try_clone() else { return };
    let mut rd = BufReader::new(c);
    let mut line = String::new();
    if rd.read_line(&mut line).is_err() {
        return;
    }
    let target = line.split_whitespace().nth(1).unwrap_or("").to_string();
    let head = line.starts_with("HEAD ");
    let mut range: Option<(u64, Option<u64>)> = None;
    loop {
        let mut h = String::new();
        if rd.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
            break;
        }
        if let Some(v) = h.to_ascii_lowercase().strip_prefix("range:").map(|v| v.trim().to_string())
            && let Some(r) = v.strip_prefix("bytes=")
        {
            let (a, b) = r.split_once('-').unwrap_or((r, ""));
            range = a.parse().ok().map(|a| (a, b.parse().ok()));
        }
    }
    if target != want {
        let _ = conn.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let (start, end) = match range {
        Some((a, b)) => (a.min(len), b.map(|b| b.min(len.saturating_sub(1))).unwrap_or(len.saturating_sub(1))),
        None => (0, len.saturating_sub(1)),
    };
    let n = if len == 0 { 0 } else { end.saturating_sub(start) + 1 };
    let status = if range.is_some() { "206 Partial Content" } else { "200 OK" };
    let hdr = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {n}\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{len}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
    );
    if conn.write_all(hdr.as_bytes()).is_err() || head || n == 0 {
        return;
    }
    let reader = fs.lock().unwrap().reader(parts);
    let Ok(mut reader) = reader else { return };
    if reader.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut left = n;
    let mut buf = vec![0u8; 256 * 1024];
    while left > 0 && !flag.load(Ordering::SeqCst) {
        let want = (left as usize).min(buf.len());
        match reader.read(&mut buf[..want]) {
            Ok(0) | Err(_) => break,
            Ok(k) => {
                // ffprobe hangs up once it has read what it needs
                if conn.write_all(&buf[..k]).is_err() {
                    break;
                }
                left -= k as u64;
            }
        }
    }
}

pub fn is_av(ext: &str) -> bool {
    matches!(
        ext,
        "mp4"
            | "m4v"
            | "mov"
            | "mkv"
            | "webm"
            | "avi"
            | "wmv"
            | "flv"
            | "mpg"
            | "mpeg"
            | "ts"
            | "m2ts"
            | "mts"
            | "3gp"
            | "ogv"
            | "mp3"
            | "m4a"
            | "aac"
            | "flac"
            | "wav"
            | "ogg"
            | "opus"
            | "wma"
            | "aiff"
            | "aif"
            | "alac"
            | "ape"
            | "dsf"
    )
}

fn text(v: Option<&EntryValue>) -> Option<String> {
    let s = v?.as_str()?.trim().trim_matches('\0').trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn number(v: Option<&EntryValue>) -> Option<f64> {
    let v = v?;
    v.as_urational()
        .and_then(|r| r.to_f64())
        .or_else(|| v.as_irational().and_then(|r| r.to_f64()))
        .or_else(|| v.as_f64())
        .or_else(|| v.as_u32().map(f64::from))
        .or_else(|| v.as_u16().map(f64::from))
        .or_else(|| v.as_u64().map(|n| n as f64))
        .or_else(|| v.as_i32().map(f64::from))
}

fn when(v: Option<&EntryValue>) -> Option<String> {
    use nom_exif::ExifDateTime;
    let s = match v?.as_datetime()? {
        ExifDateTime::Aware(d) => d.format("%Y-%m-%d %H:%M:%S").to_string(),
        ExifDateTime::Naive(d) => d.format("%Y-%m-%d %H:%M:%S").to_string(),
    };
    s.get(..4).and_then(|y| y.parse::<u32>().ok()).is_some_and(|y| y > 1970).then_some(s)
}

fn gps(g: &GPSInfo) -> Option<(f64, f64)> {
    let deg = |l: &nom_exif::LatLng| Some(l.degrees.to_f64()? + l.minutes.to_f64()? / 60.0 + l.seconds.to_f64()? / 3600.0);
    let lat = deg(&g.latitude)? * g.latitude_ref.sign();
    let lon = deg(&g.longitude)? * g.longitude_ref.sign();
    (lat.is_finite() && lon.is_finite() && (lat != 0.0 || lon != 0.0)).then_some((lat, lon))
}

fn put(out: &mut Facts, key: &str, v: Option<String>) {
    if let Some(v) = v {
        out.push((key.into(), v));
    }
}

fn camera(make: Option<String>, model: Option<String>) -> Option<String> {
    match (make, model) {
        (Some(make), Some(model)) if model.to_lowercase().starts_with(make.to_lowercase().split_whitespace().next().unwrap_or("")) => Some(model),
        (Some(make), Some(model)) => Some(format!("{make} {model}")),
        (make, model) => make.or(model),
    }
}

fn exif(e: &nom_exif::Exif, out: &mut Facts) {
    let w = number(e.get(ExifTag::ExifImageWidth)).or_else(|| number(e.get(ExifTag::ImageWidth)));
    let h = number(e.get(ExifTag::ExifImageHeight)).or_else(|| number(e.get(ExifTag::ImageHeight)));
    if let (Some(w), Some(h)) = (w, h)
        && w > 0.0
        && h > 0.0
    {
        let turned = number(e.get(ExifTag::Orientation)).is_some_and(|o| (5.0..=8.0).contains(&o));
        let (w, h) = if turned { (h, w) } else { (w, h) };
        out.push(("Resolution".into(), format!("{} × {}", w as u64, h as u64)));
    }
    put(out, "Taken", when(e.get(ExifTag::DateTimeOriginal)));
    put(out, "Camera", camera(text(e.get(ExifTag::Make)), text(e.get(ExifTag::Model))));
    put(out, "Lens", text(e.get(ExifTag::LensModel)));
    let mut shot = Vec::new();
    if let Some(f) = number(e.get(ExifTag::FNumber)).filter(|f| *f > 0.0) {
        shot.push(format!("ƒ/{f:.1}"));
    }
    if let Some(x) = number(e.get(ExifTag::ExposureTime)).filter(|f| *f > 0.0) {
        shot.push(if x < 1.0 { format!("1/{:.0} s", 1.0 / x) } else { format!("{x:.1} s") });
    }
    if let Some(iso) = number(e.get(ExifTag::ISOSpeedRatings)).filter(|f| *f > 0.0) {
        shot.push(format!("ISO {iso:.0}"));
    }
    if let Some(fl) = number(e.get(ExifTag::FocalLength)) {
        shot.push(format!("{fl:.1} mm"));
    }
    if !shot.is_empty() {
        out.push(("Exposure".into(), shot.join("  ")));
    }
    if let Some((lat, lon)) = e.gps_info().and_then(gps) {
        out.push(("Location".into(), format!("{lat:.5}, {lon:.5}")));
    }
}

fn track_info(t: &nom_exif::TrackInfo, out: &mut Facts) {
    if let (Some(w), Some(h)) = (number(t.get(TrackInfoTag::Width)), number(t.get(TrackInfoTag::Height)))
        && w > 0.0
        && h > 0.0
    {
        out.push(("Resolution".into(), format!("{} × {}", w as u64, h as u64)));
    }
    if let Some(d) = number(t.get(TrackInfoTag::DurationMs)).filter(|d| *d > 0.0) {
        out.push(("Duration".into(), clock(d / 1000.0)));
    }
    put(out, "Recorded", when(t.get(TrackInfoTag::CreateDate)));
    put(out, "Camera", camera(text(t.get(TrackInfoTag::Make)), text(t.get(TrackInfoTag::Model))));
    if let Some((lat, lon)) = t.gps_info().and_then(gps) {
        out.push(("Location".into(), format!("{lat:.5}, {lon:.5}")));
    }
}

pub fn clock(s: f64) -> String {
    let s = s.round() as u64;
    let (h, m, s) = (s / 3600, (s % 3600) / 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// ffprobe's JSON of the streams and the format, given 8 seconds.
fn probe_json(path: &std::ffi::OsStr) -> Option<serde_json::Value> {
    let child = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let child = child.ok()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let output = rx.recv_timeout(Duration::from_secs(8)).ok()?.ok()?;
    serde_json::from_slice(&output.stdout).ok()
}

/// Codecs, bitrate and duration from ffprobe (JSON), when it is installed.
fn ffprobe(path: &std::ffi::OsStr, out: &mut Facts) {
    if !crate::open::has("ffprobe") {
        return;
    }
    let Some(v) = probe_json(path) else { return };
    let set = |out: &mut Facts, k: &str, val: String| {
        if let Some(slot) = out.iter_mut().find(|(kk, _)| kk == k) {
            slot.1 = val;
        } else {
            out.push((k.into(), val));
        }
    };
    if let Some(streams) = v["streams"].as_array() {
        let mut subs = Vec::new();
        let mut audio = Vec::new();
        for s in streams {
            match s["codec_type"].as_str() {
                Some("video") if s["disposition"]["attached_pic"].as_i64() != Some(1) => {
                    let (w, h) = (s["width"].as_u64().unwrap_or(0), s["height"].as_u64().unwrap_or(0));
                    if w > 0 {
                        set(out, "Resolution", format!("{w} × {h}"));
                    }
                    let fps = s["avg_frame_rate"].as_str().and_then(|r| {
                        let (a, b) = r.split_once('/')?;
                        let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
                        (b > 0.0 && a > 0.0).then_some(a / b)
                    });
                    let codec = s["codec_name"].as_str().unwrap_or("?").to_uppercase();
                    set(
                        out,
                        "Video",
                        match fps {
                            Some(f) => format!("{codec}, {f:.2} fps"),
                            None => codec,
                        },
                    );
                }
                Some("audio") => {
                    let codec = s["codec_name"].as_str().unwrap_or("?").to_uppercase();
                    let ch = s["channels"].as_u64().map(|c| match c {
                        1 => "mono".to_string(),
                        2 => "stereo".to_string(),
                        6 => "5.1".to_string(),
                        8 => "7.1".to_string(),
                        n => format!("{n} ch"),
                    });
                    let rate = s["sample_rate"].as_str().and_then(|r| r.parse::<f64>().ok()).map(|r| format!("{:.1} kHz", r / 1000.0));
                    let lang = s["tags"]["language"].as_str().filter(|l| *l != "und").map(|l| l.to_string());
                    let parts: Vec<String> = [Some(codec), ch, rate, lang].into_iter().flatten().collect();
                    audio.push(parts.join(", "));
                }
                Some("subtitle") => subs.push(s["tags"]["language"].as_str().unwrap_or("?").to_string()),
                _ => {}
            }
        }
        if !audio.is_empty() {
            set(out, "Audio", audio.join(" · "));
        }
        if !subs.is_empty() {
            set(out, "Subtitles", subs.join(", "));
        }
    }
    let f = &v["format"];
    if let Some(d) = f["duration"].as_str().and_then(|d| d.parse::<f64>().ok()) {
        set(out, "Duration", clock(d));
    }
    if let Some(b) = f["bit_rate"].as_str().and_then(|b| b.parse::<f64>().ok()) {
        set(out, "Bitrate", if b > 1e6 { format!("{:.1} Mb/s", b / 1e6) } else { format!("{:.0} kb/s", b / 1e3) });
    }
    for (tag, label) in [("title", "Title"), ("artist", "Artist"), ("album", "Album")] {
        if let Some(t) = f["tags"][tag].as_str().or_else(|| f["tags"][tag.to_uppercase()].as_str()) {
            set(out, label, t.to_string());
        }
    }
}

/// The names of the facts, English keys translated where the info panel shows them
/// (the translation test checks them).
#[cfg(test)]
pub(crate) const FACTS: &[&str] = &[
    "Resolution",
    "Taken",
    "Camera",
    "Lens",
    "Exposure",
    "Location",
    "Duration",
    "Recorded",
    "Video",
    "Audio",
    "Subtitles",
    "Bitrate",
    "Title",
    "Artist",
    "Album",
];
