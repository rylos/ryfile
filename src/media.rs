//! What the info panel says about photos, videos and songs: EXIF and track data read
//! in Rust (nom-exif), codecs and bitrate from ffprobe when it is installed.

use nom_exif::{EntryValue, ExifTag, GPSInfo, MediaKind, MediaParser, MediaSource, TrackInfoTag};
use std::path::Path;
use std::time::Duration;

pub type Facts = Vec<(String, String)>;

pub fn describe(path: &Path) -> Facts {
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
        ffprobe(path, &mut out);
    }
    out
}

fn is_av(ext: &str) -> bool {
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

/// Codecs, bitrate and duration from ffprobe (JSON), when it is installed.
fn ffprobe(path: &Path, out: &mut Facts) {
    if !crate::open::has("ffprobe") {
        return;
    }
    let child = std::process::Command::new("ffprobe")
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let Ok(child) = child else { return };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    let Ok(Ok(output)) = rx.recv_timeout(Duration::from_secs(8)) else { return };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else { return };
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
                        (b > 0.0 && a > 0.0).then(|| a / b)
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
                    let lang = s["tags"]["language"].as_str().map(|l| l.to_string());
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
pub(crate) const FACTS: &[&str] =
    &["Resolution", "Taken", "Camera", "Lens", "Exposure", "Location", "Duration", "Recorded", "Video", "Audio", "Subtitles", "Bitrate", "Title", "Artist", "Album"];
