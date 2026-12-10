//! Files dragged to and from other applications on Wayland, where winit 0.30 has no drag and
//! drop at all: objects of our own on its connection (as parent.rs), a thread listening to
//! them, and `App::raw_input_hook` taking what they say.
//!
//! - Out: a drag of files is handed to the compositor as soon as it starts
//!   (`wl_data_device.start_drag`), as Dolphin's and Folio's are: a window over ours (a floating
//!   Telegram) takes it, though the pointer never leaves our rectangle. The compositor takes the
//!   pointer from egui, the button stays down for it until the drag ends, and over our own
//!   window the drag comes back as below. Files no other application can open (a server's)
//!   stay egui's until the pointer leaves the window, and are refused there. Only a copy is
//!   offered: no application may take the files away.
//! - In: what the compositor says of a drag over the window becomes egui's pointer, with the
//!   files as its payload; every place that takes a drag of ours takes these too. A drag of
//!   ours that comes back simply goes on.

use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use eframe::egui;
use egui::{Color32, DragAndDrop, Event, PointerButton, Pos2};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_data_source::{self, WlDataSource};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_shm::{self, WlShm};
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_compositor::WlCompositor, wl_shm_pool::WlShmPool, wl_surface::WlSurface};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop};

use crate::pane::DragPayload;

const URIS: &str = "text/uri-list";
const BTN_LEFT: u32 = 0x110;

/// What the thread tells the window. Positions are the surface's.
#[derive(Clone, Debug, PartialEq)]
enum Msg {
    Move(f32, f32),
    /// the files of a drag from another application, read
    Files(Vec<PathBuf>),
    Leave,
    Drop,
    /// our own drag is over, dropped elsewhere or nowhere
    Ended,
    /// the files dragged out have no path other applications can open
    Failed,
}

/// The window's side.
#[derive(Default)]
pub struct Dnd {
    link: Option<Link>,
    /// our own drag is the compositor's
    out: bool,
    /// the payload comes from another application
    external: bool,
    /// its files are dropped in this frame
    dropped: bool,
    /// this drag cannot go out: said once
    refused: bool,
    failed: bool,
}

impl Dnd {
    /// For the window just made; does nothing on X11 (egui-winit takes the drops there).
    pub fn attach(cc: &eframe::CreationContext) -> Dnd {
        let link = match (cc.window_handle().map(|h| h.as_raw()), cc.display_handle().map(|h| h.as_raw())) {
            (Ok(RawWindowHandle::Wayland(w)), Ok(RawDisplayHandle::Wayland(d))) => match Link::new(d.display.as_ptr(), w.surface.as_ptr(), &cc.egui_ctx) {
                Ok(l) => Some(l),
                Err(e) => {
                    eprintln!("ryfile: no drag and drop with other applications: {e}");
                    None
                }
            },
            _ => None,
        };
        Dnd { link, ..Default::default() }
    }

    /// Files from another application are dropped in this frame.
    pub fn external_drop(&self) -> bool {
        self.dropped
    }

    /// The files held over the window, or dropped in this frame, are another application's.
    pub fn external(&self) -> bool {
        self.external || self.dropped
    }

    /// Whether the files dragged out could not be handed over (told once).
    pub fn take_failed(&mut self) -> bool {
        std::mem::take(&mut self.failed)
    }

    /// Before each frame: the compositor's drag as egui's pointer.
    pub fn feed(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        let Some(link) = &self.link else { return };
        let msgs = std::mem::take(&mut lock(&link.inner).msgs);
        if self.apply(ctx, raw, msgs)
            && let Some(l) = &self.link
        {
            l.cancel();
        }
    }

    /// The messages as events; whether our own drag has to be called off.
    fn apply(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput, msgs: Vec<Msg>) -> bool {
        self.dropped = false;
        let mut cancel = false;
        if self.out {
            // a button released here: the compositor never took the drag (it ignores a request
            // that comes too late), egui ends it by itself
            let released = raw.events.iter().any(|e| matches!(e, Event::PointerButton { button: PointerButton::Primary, pressed: false, .. }));
            // Esc: egui has let go of the files
            let gone = !DragAndDrop::has_any_payload(ctx);
            if released || gone {
                self.out = false;
                cancel = true;
                if !released {
                    release(ctx, raw, OUTSIDE);
                    raw.events.push(Event::PointerGone);
                }
            }
        }
        let zoom = ctx.zoom_factor();
        for m in msgs {
            match m {
                Msg::Move(x, y) => raw.events.push(Event::PointerMoved(Pos2::new(x / zoom, y / zoom))),
                Msg::Files(paths) => {
                    self.external = true;
                    DragAndDrop::set_payload(ctx, DragPayload { paths });
                }
                Msg::Leave => {
                    if std::mem::take(&mut self.external) {
                        DragAndDrop::clear_payload(ctx);
                    }
                    raw.events.push(Event::PointerGone);
                }
                Msg::Drop => {
                    let at = raw.events.iter().rev().find_map(|e| if let Event::PointerMoved(p) = e { Some(*p) } else { None });
                    let at = at.or_else(|| ctx.input(|i| i.pointer.latest_pos())).unwrap_or(OUTSIDE);
                    release(ctx, raw, at);
                    self.dropped = std::mem::take(&mut self.external);
                    self.out = false;
                }
                Msg::Ended => {
                    if std::mem::take(&mut self.out) {
                        DragAndDrop::clear_payload(ctx);
                        release(ctx, raw, OUTSIDE);
                        raw.events.push(Event::PointerGone);
                    }
                }
                Msg::Failed => self.failed = true,
            }
        }
        cancel
    }

    /// After each frame: a drag of ours goes out at once. One that cannot is refused once its
    /// pointer leaves the window (or is at its very edge, all there is of "outside" for a window
    /// as large as the screen), with a message for the user, given once for each drag.
    pub fn leave(&mut self, ctx: &egui::Context, label: impl FnOnce(&[PathBuf]) -> Label) -> Result<(), &'static str> {
        let Some(link) = &self.link else { return Ok(()) };
        let Some(p) = DragAndDrop::payload::<DragPayload>(ctx) else {
            self.refused = false;
            return Ok(());
        };
        let (down, pos, rect) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.latest_pos(), i.viewport_rect()));
        if self.out || self.external || self.refused || !down {
            return Ok(());
        }
        if let Err(e) = can_go_out(&p.paths, crate::bridge::available()) {
            // inside the window it is a drag like any other
            if pos.is_some_and(|p| rect.shrink(1.0).contains(p)) {
                return Ok(());
            }
            self.refused = true;
            return Err(e);
        }
        self.out = link.start(p.paths.clone(), &label(&p.paths).picture(ctx));
        self.refused = !self.out;
        Ok(())
    }
}

/// The window is closing: nothing more to tell it, and no drag of its files goes on.
impl Drop for Dnd {
    fn drop(&mut self) {
        if let Some(l) = &self.link {
            l.cancel();
            let mut i = lock(&l.inner);
            i.window = None;
            i.msgs.clear();
        }
    }
}

fn target_id() -> egui::Id {
    egui::Id::unique("drop-target")
}

/// Notes the folder a drag is held over, for the hint. Called right before its release is
/// asked about: the first to say so in a frame is the one that would take the files.
pub fn over(resp: &egui::Response, folder: &Path) {
    if resp.dnd_hover_payload::<DragPayload>().is_some() && target(&resp.ctx).is_none() {
        let now = resp.ctx.cumulative_frame_nr();
        resp.ctx.data_mut(|d| d.insert_temp(target_id(), (now, folder.to_path_buf())));
    }
}

/// The folder noted in this frame.
pub fn target(ctx: &egui::Context) -> Option<PathBuf> {
    let (at, p) = ctx.data(|d| d.get_temp::<(u64, PathBuf)>(target_id()))?;
    (at == ctx.cumulative_frame_nr()).then_some(p)
}

const OUTSIDE: Pos2 = Pos2::new(-10000.0, -10000.0);

fn release(ctx: &egui::Context, raw: &mut egui::RawInput, pos: Pos2) {
    let modifiers = ctx.input(|i| i.modifiers);
    raw.events.push(Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers });
}

/// Whether other applications can open these files: those inside an archive have no path, those
/// on a server have one through the bridge.
fn can_go_out(paths: &[PathBuf], bridge: bool) -> Result<(), &'static str> {
    if paths.iter().any(|p| crate::arcfs::inside(p)) {
        return Err(crate::i18n::tr("Extract the files first: other applications cannot read inside an archive"));
    }
    if !bridge && paths.iter().any(|p| crate::vfs::is_remote(p)) {
        return Err(crate::i18n::tr("Copy the files to this computer first: without fuse3 other applications cannot read them on the server"));
    }
    Ok(())
}

/// The path other applications open. Blocking for a file on a server (its connection may have
/// to be mounted).
fn local_path(p: &Path) -> Option<PathBuf> {
    if !crate::vfs::is_remote(p) {
        return Some(p.to_path_buf());
    }
    crate::app::mounted(p).or_else(|| crate::bridge::local(p))
}

/// The files as a `text/uri-list`: the only type offered, as a chat would take their paths for
/// text to write.
fn uri_list(paths: &[PathBuf]) -> String {
    paths.iter().map(|p| crate::fsx::file_uri(p) + "\r\n").collect()
}

/// The local files of a `text/uri-list`.
fn files_of(list: &str) -> Vec<PathBuf> {
    let uris = list.lines().map(str::trim).filter(|l| !l.starts_with('#'));
    uris.filter_map(|u| u.strip_prefix("file://localhost/").map(|r| format!("/{r}")).or_else(|| u.strip_prefix("file://").map(String::from)))
        .map(|p| crate::fsx::percent_decode_path(&p))
        .filter(|p| p.is_absolute())
        .collect()
}

// ---- the Wayland side ----

/// What the window and the thread share.
#[derive(Default)]
struct Inner {
    /// the window shown now: its context and its surface's id
    window: Option<(egui::Context, u32)>,
    msgs: Vec<Msg>,
    /// the serial of the left button's last press, which a drag needs
    press: Option<u32>,
    /// our own drag, while it lasts
    source: Option<WlDataSource>,
    icon: Option<Icon>,
    /// the drag over the window
    incoming: Option<Incoming>,
    /// the drags seen, to tell a late reader that its own is gone
    count: u64,
}

struct Incoming {
    n: u64,
    offer: WlDataOffer,
    serial: u32,
    own: bool,
    paths: Option<Vec<PathBuf>>,
    dropped: bool,
}

struct Icon {
    surface: WlSurface,
    pool: WlShmPool,
    buffer: WlBuffer,
    /// kept for the compositor, which maps it
    _file: File,
}

impl Drop for Icon {
    fn drop(&mut self) {
        self.surface.destroy();
        self.buffer.destroy();
        self.pool.destroy();
    }
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    fn say(&mut self, m: Msg) {
        let Some((ctx, _)) = &self.window else { return };
        if let (Msg::Move(..), Some(last @ Msg::Move(..))) = (&m, self.msgs.last_mut()) {
            *last = m;
        } else {
            self.msgs.push(m);
        }
        ctx.request_repaint();
    }

    /// A drop is told once its files are known, and the offer ends with it.
    fn settle(&mut self) {
        let Some(i) = self.incoming.take_if(|i| i.dropped && (i.own || i.paths.is_some())) else { return };
        // no files in it: refused already, and finishing it would be a protocol error
        let some = i.own || i.paths.is_some_and(|p| !p.is_empty());
        if some {
            i.offer.finish();
        }
        i.offer.destroy();
        self.say(if some { Msg::Drop } else { Msg::Leave });
    }

    fn end_source(&mut self, s: &WlDataSource) {
        if self.source.as_ref() == Some(s) {
            self.source = None;
            self.icon = None;
        }
        s.destroy();
    }
}

/// The files of our own drag: their paths are worked out on a thread while it starts.
type Handed = Arc<OnceLock<Vec<PathBuf>>>;

/// The types an offer has.
#[derive(Default)]
struct Types(Mutex<Vec<String>>);

struct State {
    inner: Arc<Mutex<Inner>>,
    pointer: Option<WlPointer>,
}

/// The objects, made once for a connection: the process may show one window after another.
#[derive(Clone)]
struct Objects {
    conn: Connection,
    qh: QueueHandle<State>,
    manager: WlDataDeviceManager,
    device: WlDataDevice,
    compositor: WlCompositor,
    shm: WlShm,
    inner: Arc<Mutex<Inner>>,
}

struct Link {
    objects: Objects,
    surface: WlSurface,
    inner: Arc<Mutex<Inner>>,
}

impl Link {
    fn new(display: *mut std::ffi::c_void, surface: *mut std::ffi::c_void, ctx: &egui::Context) -> Result<Link, String> {
        static MADE: Mutex<Option<(usize, Objects)>> = Mutex::new(None);
        let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
        let objects = match &*made {
            Some((d, o)) if *d == display as usize => o.clone(),
            _ => {
                let o = Objects::new(display)?;
                *made = Some((display as usize, o.clone()));
                o
            }
        };
        // SAFETY: the pointer is the window's live wl_surface proxy, on this same display; it is
        // used only while the window is there (Dnd goes with the App)
        let id = unsafe { wayland_backend::client::ObjectId::from_ptr(WlSurface::interface(), surface.cast()) }.map_err(|e| e.to_string())?;
        let surface = WlSurface::from_id(&objects.conn, id).map_err(|e| e.to_string())?;
        let inner = objects.inner.clone();
        {
            let mut i = lock(&inner);
            i.window = Some((ctx.clone(), surface.id().protocol_id()));
            i.msgs.clear();
            i.press = None;
        }
        Ok(Link { objects, surface, inner })
    }

    /// Hands the drag of these files to the compositor.
    fn start(&self, paths: Vec<PathBuf>, pic: &Picture) -> bool {
        let o = &self.objects;
        let mut inner = lock(&self.inner);
        let Some(serial) = inner.press.take() else { return false };
        let handed = Handed::default();
        let source = o.manager.create_data_source(&o.qh, handed.clone());
        source.offer(URIS.into());
        source.set_actions(DndAction::Copy);
        let icon = o.icon(pic).ok();
        o.device.start_drag(Some(&source), &self.surface, icon.as_ref().map(|i| &i.surface), serial);
        if let Some(i) = &icon {
            i.surface.attach(Some(&i.buffer), 0, 0);
            i.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
            i.surface.commit();
        }
        inner.source = Some(source);
        inner.icon = icon;
        drop(inner);
        let _ = o.conn.flush();
        let shared = self.inner.clone();
        std::thread::spawn(move || {
            let local: Vec<PathBuf> = paths.iter().filter_map(|p| local_path(p)).collect();
            if local.len() < paths.len() {
                lock(&shared).say(Msg::Failed);
            }
            let _ = handed.set(local);
        });
        true
    }

    /// Calls our own drag off, if there is one.
    fn cancel(&self) {
        let mut i = lock(&self.inner);
        if let Some(s) = i.source.take() {
            s.destroy();
            i.icon = None;
            drop(i);
            let _ = self.objects.conn.flush();
        }
    }
}

impl Objects {
    fn new(display: *mut std::ffi::c_void) -> Result<Objects, String> {
        // SAFETY: the display is winit's, alive for as long as this process shows windows; the
        // backend only borrows it and never disconnects it
        let backend = unsafe { wayland_backend::client::Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let manager: WlDataDeviceManager = globals.bind(&qh, 3..=3, ()).map_err(|e| format!("wl_data_device_manager: {e}"))?;
        let seat: WlSeat = globals.bind(&qh, 1..=5, ()).map_err(|e| format!("wl_seat: {e}"))?;
        let compositor: WlCompositor = globals.bind(&qh, 4..=4, ()).map_err(|e| format!("wl_compositor: {e}"))?;
        let shm: WlShm = globals.bind(&qh, 1..=1, ()).map_err(|e| format!("wl_shm: {e}"))?;
        let device = manager.get_data_device(&seat, &qh, ());
        conn.flush().map_err(|e| e.to_string())?;
        let inner = Arc::new(Mutex::new(Inner::default()));
        let mut state = State { inner: inner.clone(), pointer: None };
        std::thread::Builder::new()
            .name("ryfile-dnd".into())
            .spawn(move || {
                let _keep = globals;
                while queue.blocking_dispatch(&mut state).is_ok() {}
            })
            .map_err(|e| e.to_string())?;
        Ok(Objects { conn, qh, manager, device, compositor, shm, inner })
    }

    /// The picture under the pointer.
    fn icon(&self, pic: &Picture) -> std::io::Result<Icon> {
        // SAFETY: a plain system call; the descriptor is ours alone
        let fd = unsafe { libc::memfd_create(c"ryfile-drag".as_ptr(), libc::MFD_CLOEXEC) };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: just made, owned by nobody else
        let mut file = unsafe { File::from_raw_fd(fd) };
        let [w, h] = pic.size.map(|v| v as i32);
        file.write_all(&pic.pixels)?;
        let pool = self.shm.create_pool(file.as_fd(), pic.pixels.len() as i32, &self.qh, ());
        let buffer = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, &self.qh, ());
        let surface = self.compositor.create_surface(&self.qh, ());
        surface.set_buffer_scale(pic.scale as i32);
        Ok(Icon { surface, pool, buffer, _file: file })
    }
}

/// What follows the pointer outside the window: the icon and the name of the file, or how many
/// they are.
pub struct Label {
    pub icon: Option<(&'static str, Color32)>,
    pub text: String,
    pub color: Color32,
    pub fill: Color32,
    pub border: Color32,
}

/// A name of at most `max` characters, cut in the middle: its end tells the files apart.
pub fn short(name: &str, max: usize) -> String {
    let c: Vec<char> = name.chars().collect();
    if c.len() <= max {
        return name.to_string();
    }
    let tail = max / 2;
    let head = max - 1 - tail;
    c[..head].iter().chain(&['…']).chain(&c[c.len() - tail..]).collect()
}

/// The label's pixels (premultiplied ARGB, little endian), drawn for an integer scale.
struct Picture {
    size: [usize; 2],
    scale: usize,
    pixels: Vec<u8>,
}

impl Label {
    fn picture(&self, ctx: &egui::Context) -> Picture {
        let ppp = ctx.pixels_per_point();
        let native = ppp / ctx.zoom_factor();
        let scale = native.ceil().max(1.0);
        // points that give, at the scale drawn for, the size the window's text has
        let pt = |size: f32| size * scale / native;
        let px = |size: f32| size * ppp * scale / native;
        let (atlas, icon, text) = ctx.fonts_mut(|f| {
            let icon = self.icon.map(|(g, c)| (f.layout_no_wrap(g.to_string(), crate::widgets::icons(pt(15.0)), c), c));
            let text = f.layout_no_wrap(self.text.clone(), egui::FontId::proportional(pt(14.0)), self.color);
            (f.image(), icon, text)
        });
        // off the pointer by a margin, so it does not hide where the files land
        let (left, top, pad, high) = (px(14.0), px(10.0), px(10.0), px(30.0));
        let icon_w = if icon.is_some() { px(24.0) } else { 0.0 };
        let wide = pad * 2.0 + icon_w + text.size().x * ppp;
        let s = scale as usize;
        // a buffer's sides have to be multiples of its scale
        let size = [(left + wide).ceil() as usize, (top + high).ceil() as usize].map(|v| v.div_ceil(s) * s);
        let mut img = vec![[0.0f32; 4]; size[0] * size[1]];
        let mut over = |x: i32, y: i32, c: [f32; 4]| {
            if x >= 0 && y >= 0 && (x as usize) < size[0] && (y as usize) < size[1] {
                let d = &mut img[y as usize * size[0] + x as usize];
                for i in 0..4 {
                    d[i] = c[i] + d[i] * (1.0 - c[3]);
                }
            }
        };
        let rgba = |c: Color32, k: f32| c.to_array().map(|v| v as f32 / 255.0 * k);
        let round = px(6.0);
        for (inset, color) in [(0.0, self.border), (px(1.0), self.fill)] {
            let (hw, hh, r) = (wide / 2.0 - inset, high / 2.0 - inset, round - inset);
            for y in 0..size[1] as i32 {
                for x in 0..size[0] as i32 {
                    let dx = ((x as f32 + 0.5 - left - wide / 2.0).abs() - hw + r).max(0.0);
                    let dy = ((y as f32 + 0.5 - top - high / 2.0).abs() - hh + r).max(0.0);
                    let k = (r - dx.hypot(dy) + 0.5).clamp(0.0, 1.0);
                    if k > 0.0 {
                        over(x, y, rgba(color, k));
                    }
                }
            }
        }
        let mut write = |g: &egui::Galley, x: f32, color: Color32| {
            let y = top + (high - g.size().y * ppp) / 2.0;
            for row in &g.rows {
                for gl in &row.glyphs {
                    let uv = gl.uv_rect;
                    let at = (row.pos.to_vec2() + gl.pos.to_vec2() + uv.offset) * ppp + egui::vec2(x, y);
                    for v in uv.min[1]..uv.max[1] {
                        for u in uv.min[0]..uv.max[0] {
                            let t = atlas[(u as usize, v as usize)];
                            let k = t.a() as f32 / 255.0;
                            let c = if gl.is_color { rgba(t, 1.0) } else { rgba(color, k) };
                            over(at.x.round() as i32 + (u - uv.min[0]) as i32, at.y.round() as i32 + (v - uv.min[1]) as i32, c);
                        }
                    }
                }
            }
        };
        if let Some((g, c)) = &icon {
            write(g, left + pad + (px(16.0) - g.size().x * ppp) / 2.0, *c);
        }
        write(&text, left + pad + icon_w, self.color);
        let pixels = img.iter().flat_map(|p| [p[2], p[1], p[0], p[3]]).map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8).collect();
        Picture { size, scale: s, pixels }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

delegate_noop!(State: ignore WlDataDeviceManager);
delegate_noop!(State: ignore WlCompositor);
delegate_noop!(State: ignore WlSurface);
delegate_noop!(State: ignore WlShm);
delegate_noop!(State: ignore WlShmPool);
delegate_noop!(State: ignore WlBuffer);

impl Dispatch<WlSeat, ()> for State {
    fn event(state: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = event {
            if c.contains(wl_seat::Capability::Pointer) {
                state.pointer.get_or_insert_with(|| seat.get_pointer(qh, ()));
            } else if let Some(p) = state.pointer.take()
                && p.version() >= 3
            {
                p.release();
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(state: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_pointer::Event::Button { serial, button: BTN_LEFT, state: WEnum::Value(s), .. } = event {
            lock(&state.inner).press = (s == wl_pointer::ButtonState::Pressed).then_some(serial);
        }
    }
}

impl Dispatch<WlDataSource, Handed> for State {
    fn event(state: &mut Self, source: &WlDataSource, event: wl_data_source::Event, handed: &Handed, conn: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                let handed = handed.clone();
                std::thread::spawn(move || {
                    let _ = File::from(fd).write_all(uri_list(handed.wait()).as_bytes());
                });
            }
            // dropped: over this window the offer's drop tells it
            wl_data_source::Event::DndDropPerformed => {
                let mut i = lock(&state.inner);
                i.icon = None;
                if i.incoming.is_none() {
                    i.say(Msg::Ended);
                }
            }
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished => {
                let mut i = lock(&state.inner);
                i.end_source(source);
                i.say(Msg::Ended);
                drop(i);
                let _ = conn.flush();
            }
            _ => {}
        }
    }
}

impl Dispatch<WlDataOffer, Types> for State {
    fn event(_: &mut Self, _: &WlDataOffer, event: wl_data_offer::Event, types: &Types, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_data_offer::Event::Offer { mime_type } = event {
            types.0.lock().unwrap_or_else(|e| e.into_inner()).push(mime_type);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(state: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), conn: &Connection, _: &QueueHandle<Self>) {
        let mut inner = lock(&state.inner);
        match event {
            wl_data_device::Event::Enter { serial, surface, x, y, id: Some(offer) } => {
                let here = inner.window.as_ref().is_some_and(|(_, id)| *id == surface.id().protocol_id());
                let files = offer.data::<Types>().is_some_and(|t| t.0.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|m| m == URIS));
                if let Some(old) = inner.incoming.take() {
                    old.offer.destroy();
                }
                if !here || !files {
                    offer.accept(serial, None);
                    offer.destroy();
                } else {
                    offer.accept(serial, Some(URIS.into()));
                    offer.set_actions(DndAction::Copy, DndAction::Copy);
                    let own = inner.source.is_some();
                    inner.count += 1;
                    let n = inner.count;
                    if !own {
                        read_files(&offer, n, state.inner.clone(), conn.clone());
                    }
                    inner.incoming = Some(Incoming { n, offer, serial, own, paths: None, dropped: false });
                    inner.say(Msg::Move(x as f32, y as f32));
                }
            }
            wl_data_device::Event::Motion { x, y, .. } if inner.incoming.is_some() => inner.say(Msg::Move(x as f32, y as f32)),
            // some compositors say it after a drop too
            wl_data_device::Event::Leave => {
                if let Some(i) = inner.incoming.take_if(|i| !i.dropped) {
                    i.offer.destroy();
                    inner.say(Msg::Leave);
                }
            }
            wl_data_device::Event::Drop => {
                if let Some(i) = &mut inner.incoming {
                    i.dropped = true;
                }
                inner.settle();
            }
            // the clipboard is clip.rs's
            wl_data_device::Event::Selection { id: Some(offer) } => offer.destroy(),
            _ => {}
        }
        drop(inner);
        let _ = conn.flush();
    }

    wayland_client::event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Types::default()),
    ]);
}

/// Asks for the files of an offer and reads them on a thread: the other application may take
/// its time.
fn read_files(offer: &WlDataOffer, n: u64, inner: Arc<Mutex<Inner>>, conn: Connection) {
    let mut fds = [0; 2];
    // SAFETY: pipe2 fills the two descriptors, owned by nobody else
    let pipe = unsafe { (libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) == 0).then(|| (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) };
    if let Some((_, w)) = &pipe {
        offer.receive(URIS.into(), w.as_fd());
    }
    let from = pipe.map(|(r, _)| File::from(r));
    std::thread::spawn(move || {
        let _ = conn.flush();
        let mut bytes = Vec::new();
        if let Some(f) = from {
            let _ = f.take(16 << 20).read_to_end(&mut bytes);
        }
        let paths = files_of(&String::from_utf8_lossy(&bytes));
        let mut inner = lock(&inner);
        let Some(i) = inner.incoming.as_mut().filter(|i| i.n == n) else { return };
        i.paths = Some(paths.clone());
        if !paths.is_empty() {
            inner.say(Msg::Files(paths));
        } else if !i.dropped {
            i.offer.accept(i.serial, None);
        }
        inner.settle();
        drop(inner);
        let _ = conn.flush();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_lists() {
        let paths = vec![PathBuf::from("/a/città 1.txt"), PathBuf::from("/a/b#c")];
        let list = uri_list(&paths);
        assert!(list.ends_with("\r\n") && !list.contains(' '), "{list}");
        assert_eq!(files_of(&list), paths);
        assert_eq!(files_of("# one\r\nfile://localhost/x\r\nhttps://a/b\r\nfile://host/y\r\n"), [PathBuf::from("/x")]);
    }

    #[test]
    fn short_names() {
        assert_eq!(short("città.txt", 9), "città.txt");
        assert_eq!(short("una città lontana.txt", 10), "una …a.txt");
    }

    #[test]
    fn what_can_go_out() {
        let (local, remote) = (PathBuf::from("/a/b.txt"), PathBuf::from("/:abc/share/b.txt"));
        assert!(can_go_out(std::slice::from_ref(&local), false).is_ok());
        assert!(crate::vfs::is_remote(&remote));
        assert!(can_go_out(&[local.clone(), remote.clone()], true).is_ok());
        assert!(can_go_out(&[local, remote], false).is_err());
    }

    /// One frame: the events, the messages; what is dropped on a target filling the window.
    fn frame(ctx: &egui::Context, d: &mut Dnd, events: Vec<Event>, msgs: Vec<Msg>) -> (Option<Vec<PathBuf>>, bool) {
        let rect = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0));
        let mut raw = egui::RawInput { screen_rect: Some(rect), events, ..Default::default() };
        let cancel = d.apply(ctx, &mut raw, msgs);
        let mut got = None;
        let mut out = ctx.run_ui(raw, |ui| {
            let r = ui.interact(rect, egui::Id::unique("target"), egui::Sense::click_and_drag());
            if r.drag_started() {
                r.dnd_set_drag_payload(DragPayload { paths: vec!["/mine".into()] });
            }
            got = got.take().or(r.dnd_release_payload::<DragPayload>().map(|p| p.paths.clone()));
        });
        out.textures_delta.clear();
        (got, cancel)
    }

    #[test]
    fn files_from_another_application() {
        let ctx = egui::Context::default();
        let mut d = Dnd::default();
        let files = vec![PathBuf::from("/theirs")];
        frame(&ctx, &mut d, vec![], vec![]);
        // over the window and away again
        frame(&ctx, &mut d, vec![], vec![Msg::Move(10.0, 10.0), Msg::Files(files.clone())]);
        assert!(DragAndDrop::has_any_payload(&ctx));
        frame(&ctx, &mut d, vec![], vec![Msg::Leave]);
        assert!(!DragAndDrop::has_any_payload(&ctx));
        // dropped
        frame(&ctx, &mut d, vec![], vec![Msg::Move(10.0, 10.0), Msg::Files(files.clone())]);
        assert_eq!(frame(&ctx, &mut d, vec![], vec![Msg::Drop]), (Some(files), false));
        assert!(d.external_drop());
        frame(&ctx, &mut d, vec![], vec![]);
        assert!(!d.external_drop() && !DragAndDrop::has_any_payload(&ctx));
    }

    /// A drag of ours handed to the compositor, as `leave` does.
    fn gone_out(ctx: &egui::Context) -> Dnd {
        let mut d = Dnd::default();
        let press = Event::PointerButton { pos: Pos2::new(50.0, 50.0), button: PointerButton::Primary, pressed: true, modifiers: Default::default() };
        frame(ctx, &mut d, vec![], vec![]);
        frame(ctx, &mut d, vec![Event::PointerMoved(Pos2::new(50.0, 50.0)), press], vec![]);
        frame(ctx, &mut d, vec![Event::PointerMoved(Pos2::new(90.0, 50.0))], vec![]);
        assert!(DragAndDrop::has_any_payload(ctx));
        d.out = true;
        frame(ctx, &mut d, vec![Event::PointerGone], vec![]);
        assert!(DragAndDrop::has_any_payload(ctx) && ctx.input(|i| i.pointer.primary_down()));
        d
    }

    #[test]
    fn our_own_drag_outside() {
        // dropped elsewhere: nothing here, and the button is up again
        let ctx = egui::Context::default();
        let mut d = gone_out(&ctx);
        assert_eq!(frame(&ctx, &mut d, vec![], vec![Msg::Ended]), (None, false));
        assert!(!d.out && !DragAndDrop::has_any_payload(&ctx) && !ctx.input(|i| i.pointer.any_down()));
        // back in the window: dropped as if it had never left
        let ctx = egui::Context::default();
        let mut d = gone_out(&ctx);
        frame(&ctx, &mut d, vec![], vec![Msg::Move(20.0, 20.0)]);
        assert_eq!(frame(&ctx, &mut d, vec![], vec![Msg::Drop, Msg::Ended]), (Some(vec!["/mine".into()]), false));
        assert!(!d.external_drop() && !d.out);
        // Esc: the compositor's drag is called off
        let ctx = egui::Context::default();
        let mut d = gone_out(&ctx);
        DragAndDrop::clear_payload(&ctx);
        assert_eq!(frame(&ctx, &mut d, vec![], vec![]), (None, true));
        assert!(!d.out && !ctx.input(|i| i.pointer.any_down()));
    }

    #[test]
    fn the_picture() {
        let ctx = egui::Context::default();
        crate::setup_fonts(&ctx);
        for zoom in [1.0, 1.25] {
            ctx.set_zoom_factor(zoom);
            frame(&ctx, &mut Dnd::default(), vec![], vec![]);
            let l = Label { icon: Some(("\u{f15c}", Color32::RED)), text: "a.txt".into(), color: Color32::WHITE, fill: Color32::BLACK, border: Color32::BLUE };
            let p = l.picture(&ctx);
            assert_eq!(p.pixels.len(), p.size[0] * p.size[1] * 4);
            assert!(p.size.iter().all(|v| v % p.scale == 0));
            let has = |f: fn(&[u8]) -> bool| p.pixels.chunks(4).any(f);
            // clear by the pointer, then the border, the icon and the name
            assert_eq!(p.pixels[..4], [0; 4]);
            assert!(has(|c| c == [255, 0, 0, 255]) && has(|c| c[2] > 150 && c[0] < 50) && has(|c| c[0] > 150 && c[1] > 150 && c[2] > 150));
        }
    }
}
