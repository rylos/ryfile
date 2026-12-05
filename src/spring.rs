//! Spring-loaded folders, as Finder has them and Folio copies them (SpringOpen.qml):
//! files held over a folder that would take them open it after a moment, so they can be
//! dropped somewhere deeper. After 700 ms the folder's highlight blinks twice, off and on
//! for 75 ms each, and then the folder opens in the pane; the drag goes on, its payload
//! kept by egui until the button is released. The timer starts again when the pointer
//! leaves the folder or reaches another one.

use eframe::egui;
use std::path::{Path, PathBuf};

/// How long files are held over a folder before its highlight starts to blink.
const PAUSE: f64 = 0.7;
/// Each of the four steps of the blinking: off, on, off, on.
const BLINK: f64 = 0.075;

/// The folder held over: its key, when the drag reached it, the last frame it was seen,
/// whether it has opened already.
#[derive(Clone, Copy)]
struct Held {
    key: egui::Id,
    since: f64,
    frame: u64,
    opened: bool,
}

/// What holding files over a folder for `t` seconds shows: whether its highlight is on
/// (off in the blinks), and whether the folder opens now.
fn phase(t: f64) -> (bool, bool) {
    if t < PAUSE {
        return (true, false);
    }
    let step = ((t - PAUSE) / BLINK) as u32;
    match step {
        0 | 2 => (false, false),
        1 | 3 => (true, false),
        _ => (true, true),
    }
}

/// When the highlight next changes after `t` seconds, or the folder opens.
fn next_change(t: f64) -> f64 {
    (0..=4).map(|k| PAUSE + k as f64 * BLINK).find(|&at| at > t).unwrap_or(t)
}

/// Whether holding the files of a drag (`dragged`) over `target` may open it: not one of
/// them or a folder inside one (they cannot go there), not the folder they all are in
/// already (nothing would happen, Folio's canDrop), not the folder the pane shows
/// (`here`), not an archive or a folder in one, which take no drops.
pub fn can_open(dragged: &[PathBuf], target: &Path, here: Option<&Path>) -> bool {
    !dragged.is_empty()
        && !dragged.iter().any(|p| target.starts_with(p))
        && !dragged.iter().all(|p| p.parent() == Some(target))
        && here != Some(target)
        && !crate::arcfs::in_archive(target)
}

/// Called on every frame by the folder a drag is held over, when [`can_open`] says it may
/// open; `key` tells it from the others (the widget and the folder's path). Returns
/// whether its drop highlight shows now and whether to open the folder now: true once,
/// at the end of the blinks. A frame without a call (the pointer elsewhere, the drag
/// over) starts the timer again.
pub fn hold(ctx: &egui::Context, key: egui::Id) -> (bool, bool) {
    let id = egui::Id::unique("spring-held");
    let now = ctx.input(|i| i.time);
    let frame = ctx.cumulative_frame_nr();
    let mut held =
        ctx.data(|d| d.get_temp::<Held>(id)).filter(|h| h.key == key && h.frame + 1 >= frame).unwrap_or(Held { key, since: now, frame, opened: false });
    held.frame = frame;
    let t = now - held.since;
    let (lit, open) = if held.opened { (true, false) } else { phase(t) };
    if open {
        held.opened = true;
    } else if !held.opened {
        // the next step of the blinking, or the opening, needs a frame of its own
        ctx.request_repaint_after(std::time::Duration::from_secs_f64((next_change(t) - t).max(0.0)));
    }
    ctx.data_mut(|d| d.insert_temp(id, held));
    (lit, open)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blinks_twice_then_opens() {
        assert_eq!(phase(0.0), (true, false));
        assert_eq!(phase(0.69), (true, false));
        assert_eq!(phase(0.71), (false, false));
        assert_eq!(phase(0.78), (true, false));
        assert_eq!(phase(0.86), (false, false));
        assert_eq!(phase(0.93), (true, false));
        assert_eq!(phase(1.001), (true, true));
        assert_eq!(phase(5.0), (true, true));
    }

    #[test]
    fn next_change_is_the_next_step() {
        assert!((next_change(0.1) - 0.7).abs() < 1e-9);
        assert!((next_change(0.71) - 0.775).abs() < 1e-9);
        assert!((next_change(0.99) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn opens_only_where_a_drop_would_do_something() {
        let dragged = vec![PathBuf::from("/a/b/file"), PathBuf::from("/a/b/dir")];
        assert!(can_open(&dragged, Path::new("/a/c"), Some(Path::new("/a"))));
        // the folder they are in, one of them, a folder inside one, the folder shown
        assert!(!can_open(&dragged, Path::new("/a/b"), None));
        assert!(!can_open(&dragged, Path::new("/a/b/dir"), None));
        assert!(!can_open(&dragged, Path::new("/a/b/dir/x"), None));
        assert!(!can_open(&dragged, Path::new("/a/c"), Some(Path::new("/a/c"))));
        assert!(!can_open(&[], Path::new("/a/c"), None));
    }
}
