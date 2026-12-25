//! Videos and songs played inside the quick look by the system libmpv, loaded only when the
//! first one is shown (dlopen, as libheif): ryfile links to nothing of it, and without it a
//! video shows its facts as before. mpv draws each frame into a texture of ours through its
//! OpenGL render API (in an egui paint callback, where eframe's context is current), which is
//! then copied into the window; its own window, keys and on-screen controls are off.
//! Files on a server are played from stream.rs's local address, as the external players.

use crate::egui;
use eframe::egui_glow;
use eframe::glow::{self, HasContext};
use std::ffi::{CStr, CString, c_char, c_double, c_int, c_void};
use std::sync::{Arc, Mutex, OnceLock};

type Handle = c_void;
type RenderCtx = c_void;
type GetProc = unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void;
type Cb = unsafe extern "C" fn(*mut c_void);

#[repr(C)]
struct RenderParam {
    kind: c_int,
    data: *mut c_void,
}

#[repr(C)]
struct GlInit {
    get_proc_address: GetProc,
    ctx: *mut c_void,
}

#[repr(C)]
struct GlFbo {
    fbo: c_int,
    w: c_int,
    h: c_int,
    internal_format: c_int,
}

#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    reply: u64,
    data: *mut c_void,
}

const P_INVALID: c_int = 0;
const P_API_TYPE: c_int = 1;
const P_GL_INIT: c_int = 2;
const P_GL_FBO: c_int = 3;
const P_BLOCK_FOR_TARGET_TIME: c_int = 12;
const FORMAT_FLAG: c_int = 3;
const FORMAT_DOUBLE: c_int = 5;
const EVENT_NONE: c_int = 0;

/// The few functions of libmpv's C API ryfile uses (client.h, render.h; API 2.x).
struct Lib {
    create: unsafe extern "C" fn() -> *mut Handle,
    initialize: unsafe extern "C" fn(*mut Handle) -> c_int,
    set_option_string: unsafe extern "C" fn(*mut Handle, *const c_char, *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(*mut Handle, *const c_char, *const c_char) -> c_int,
    get_property: unsafe extern "C" fn(*mut Handle, *const c_char, c_int, *mut c_void) -> c_int,
    get_property_string: unsafe extern "C" fn(*mut Handle, *const c_char) -> *mut c_char,
    free: unsafe extern "C" fn(*mut c_void),
    command: unsafe extern "C" fn(*mut Handle, *const *const c_char) -> c_int,
    wait_event: unsafe extern "C" fn(*mut Handle, c_double) -> *mut Event,
    set_wakeup_callback: unsafe extern "C" fn(*mut Handle, Option<Cb>, *mut c_void),
    terminate_destroy: unsafe extern "C" fn(*mut Handle),
    render_create: unsafe extern "C" fn(*mut *mut RenderCtx, *mut Handle, *mut RenderParam) -> c_int,
    render_update: unsafe extern "C" fn(*mut RenderCtx) -> u64,
    render_render: unsafe extern "C" fn(*mut RenderCtx, *mut RenderParam) -> c_int,
    render_set_update_callback: unsafe extern "C" fn(*mut RenderCtx, Option<Cb>, *mut c_void),
    render_free: unsafe extern "C" fn(*mut RenderCtx),
}

#[allow(clippy::missing_transmute_annotations)] // each field names its own signature
fn lib() -> Option<&'static Lib> {
    static L: OnceLock<Option<Lib>> = OnceLock::new();
    L.get_or_init(|| {
        // SAFETY: dlopen/dlsym with valid C strings; each symbol is cast to the signature
        // libmpv's headers give it
        unsafe {
            let h = libc::dlopen(c"libmpv.so.2".as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
            if h.is_null() {
                return None;
            }
            macro_rules! sym {
                ($name:literal) => {{
                    let p = libc::dlsym(h, concat!($name, "\0").as_ptr().cast());
                    if p.is_null() {
                        return None;
                    }
                    std::mem::transmute::<*mut c_void, _>(p)
                }};
            }
            Some(Lib {
                create: sym!("mpv_create"),
                initialize: sym!("mpv_initialize"),
                set_option_string: sym!("mpv_set_option_string"),
                set_property_string: sym!("mpv_set_property_string"),
                get_property: sym!("mpv_get_property"),
                get_property_string: sym!("mpv_get_property_string"),
                free: sym!("mpv_free"),
                command: sym!("mpv_command"),
                wait_event: sym!("mpv_wait_event"),
                set_wakeup_callback: sym!("mpv_set_wakeup_callback"),
                terminate_destroy: sym!("mpv_terminate_destroy"),
                render_create: sym!("mpv_render_context_create"),
                render_update: sym!("mpv_render_context_update"),
                render_render: sym!("mpv_render_context_render"),
                render_set_update_callback: sym!("mpv_render_context_set_update_callback"),
                render_free: sym!("mpv_render_context_free"),
            })
        }
    })
    .as_ref()
}

/// Whether the system has libmpv (checked, and loaded, on first use).
pub fn available() -> bool {
    lib().is_some()
}

/// The OpenGL functions for mpv, from the loader of the context eframe made current: EGL
/// (Wayland, and X11 when glutin chose it), else GLX.
unsafe extern "C" fn get_proc(_: *mut c_void, name: *const c_char) -> *mut c_void {
    type Lookup = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    static LOOKUP: OnceLock<Option<Lookup>> = OnceLock::new();
    let f = LOOKUP.get_or_init(|| {
        // SAFETY: dlopen/dlsym with valid C strings; both functions take a name, give a pointer
        unsafe {
            for (lib, current, lookup) in
                [(c"libEGL.so.1", c"eglGetCurrentContext", c"eglGetProcAddress"), (c"libGL.so.1", c"glXGetCurrentContext", c"glXGetProcAddressARB")]
            {
                let h = libc::dlopen(lib.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
                if h.is_null() {
                    continue;
                }
                let cur = libc::dlsym(h, current.as_ptr());
                let look = libc::dlsym(h, lookup.as_ptr());
                if cur.is_null() || look.is_null() {
                    continue;
                }
                let cur: unsafe extern "C" fn() -> *mut c_void = std::mem::transmute(cur);
                if !cur().is_null() {
                    return Some(std::mem::transmute::<*mut c_void, Lookup>(look));
                }
            }
            None
        }
    });
    match f {
        // SAFETY: the loader's own function with a C string mpv gave
        Some(f) => unsafe { f(name) },
        None => std::ptr::null_mut(),
    }
}

/// mpv asks for a new frame or has news (its threads): the window is drawn again.
unsafe extern "C" fn wake(data: *mut c_void) {
    // SAFETY: `data` is the boxed egui::Context the player keeps alive until mpv is gone
    let ctx = unsafe { &*(data as *const egui::Context) };
    ctx.request_repaint();
}

/// What the render side keeps: mpv's render context and the texture it draws into, made in
/// the paint callback (the GL context is current only there).
struct Gl {
    render: *mut RenderCtx,
    fbo: Option<glow::Framebuffer>,
    tex: Option<glow::Texture>,
    size: (i32, i32),
    gl: Option<Arc<glow::Context>>,
    failed: bool,
    /// the file, opened once the render context is there: mpv started without one plays
    /// the sound alone (its video output fails and the picture is turned off)
    pending: Option<String>,
}

// SAFETY: the render context and the GL objects are used on the UI thread only (the paint
// callback and Drop both run there); the Mutex is for the callback's Send + Sync bound
unsafe impl Send for Gl {}

struct Mpv(*mut Handle);
// SAFETY: libmpv's client API is thread safe
unsafe impl Send for Mpv {}
unsafe impl Sync for Mpv {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrackKind {
    Audio,
    Sub,
}

/// An audio or subtitle track: mpv's id, what it says of it, whether it plays.
#[derive(Clone, Debug)]
pub struct Track {
    pub kind: TrackKind,
    pub id: i64,
    pub label: String,
    pub selected: bool,
}

/// One file played: mpv's handle, its render side, and the context it wakes.
pub struct Player {
    mpv: Arc<Mpv>,
    gl: Arc<Mutex<Gl>>,
    ctx: Box<egui::Context>,
}

impl Player {
    /// Starts playing `url` (a path or a stream's http:// address); None without libmpv or
    /// when mpv will not start.
    pub fn open(url: &str, ctx: &egui::Context, volume: f64) -> Option<Self> {
        let lib = lib()?;
        // SAFETY: plain libmpv calls on the handle made here; options are C strings
        unsafe {
            // mpv refuses to start unless numbers are read the C way
            libc::setlocale(libc::LC_NUMERIC, c"C".as_ptr());
            let h = (lib.create)();
            if h.is_null() {
                return None;
            }
            let vol = volume.clamp(0.0, 130.0).to_string();
            let langs = match crate::i18n::current() {
                crate::i18n::Lang::It => "ita,it,eng,en",
                crate::i18n::Lang::En => "eng,en",
            };
            for (k, v) in [
                ("vo", "libmpv"),
                ("config", "no"),
                ("terminal", "no"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("osc", "no"),
                ("ytdl", "no"),
                ("hwdec", "auto-safe"),
                ("keep-open", "yes"),
                ("idle", "yes"),
                ("audio-display", "embedded-first"),
                ("volume", vol.as_str()),
                // the interface's language first, then English; subtitles only when forced or marked default
                ("alang", langs),
                ("slang", langs),
                ("subs-fallback", "default"),
            ] {
                let (k, v) = (CString::new(k).ok()?, CString::new(v).ok()?);
                (lib.set_option_string)(h, k.as_ptr(), v.as_ptr());
            }
            if (lib.initialize)(h) < 0 {
                (lib.terminate_destroy)(h);
                return None;
            }
            let ctx = Box::new(ctx.clone());
            (lib.set_wakeup_callback)(h, Some(wake), &*ctx as *const egui::Context as *mut c_void);
            let p = Player {
                mpv: Arc::new(Mpv(h)),
                gl: Arc::new(Mutex::new(Gl {
                    render: std::ptr::null_mut(),
                    fbo: None,
                    tex: None,
                    size: (0, 0),
                    gl: None,
                    failed: false,
                    pending: Some(url.to_string()),
                })),
                ctx,
            };
            Some(p)
        }
    }

    fn command(&self, args: &[&str]) {
        let Some(lib) = lib() else { return };
        let owned: Vec<CString> = args.iter().filter_map(|a| CString::new(*a).ok()).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        // SAFETY: a NULL-terminated array of C strings alive for the call
        unsafe { (lib.command)(self.mpv.0, ptrs.as_ptr()) };
    }

    fn set(&self, name: &str, value: &str) {
        let Some(lib) = lib() else { return };
        let (Ok(n), Ok(v)) = (CString::new(name), CString::new(value)) else { return };
        // SAFETY: C strings alive for the call
        unsafe { (lib.set_property_string)(self.mpv.0, n.as_ptr(), v.as_ptr()) };
    }

    fn double(&self, name: &CStr) -> Option<f64> {
        let lib = lib()?;
        let mut v: c_double = 0.0;
        // SAFETY: MPV_FORMAT_DOUBLE writes a double
        let r = unsafe { (lib.get_property)(self.mpv.0, name.as_ptr(), FORMAT_DOUBLE, (&mut v as *mut c_double).cast()) };
        (r >= 0).then_some(v)
    }

    fn flag(&self, name: &CStr) -> Option<bool> {
        let lib = lib()?;
        let mut v: c_int = 0;
        // SAFETY: MPV_FORMAT_FLAG writes an int
        let r = unsafe { (lib.get_property)(self.mpv.0, name.as_ptr(), FORMAT_FLAG, (&mut v as *mut c_int).cast()) };
        (r >= 0).then_some(v != 0)
    }

    /// Empties mpv's queue of events (nothing in it is needed: the state is read as properties).
    pub fn drain(&self) {
        let Some(lib) = lib() else { return };
        // SAFETY: a zero timeout only polls; the event belongs to mpv
        unsafe {
            loop {
                let e = (lib.wait_event)(self.mpv.0, 0.0);
                if e.is_null() || (*e).id == EVENT_NONE {
                    break;
                }
            }
        }
    }

    pub fn position(&self) -> f64 {
        self.double(c"time-pos").unwrap_or(0.0)
    }

    pub fn duration(&self) -> Option<f64> {
        self.double(c"duration").filter(|d| *d > 0.0)
    }

    pub fn paused(&self) -> bool {
        self.flag(c"pause").unwrap_or(false)
    }

    pub fn at_end(&self) -> bool {
        self.flag(c"eof-reached").unwrap_or(false)
    }

    pub fn muted(&self) -> bool {
        self.flag(c"mute").unwrap_or(false)
    }

    pub fn volume(&self) -> f64 {
        self.double(c"volume").unwrap_or(100.0)
    }

    /// The picture's size once mpv knows it (none for a song without a cover).
    pub fn video_size(&self) -> Option<(f64, f64)> {
        let w = self.double(c"dwidth")?;
        let h = self.double(c"dheight")?;
        (w > 0.0 && h > 0.0).then_some((w, h))
    }

    /// Whether mpv is still opening the file (or waiting for the network).
    pub fn loading(&self) -> bool {
        self.double(c"time-pos").is_none()
    }

    fn string(&self, name: &str) -> Option<String> {
        let lib = lib()?;
        let n = CString::new(name).ok()?;
        // SAFETY: mpv gives a C string of its own or NULL, freed with mpv_free
        unsafe {
            let p = (lib.get_property_string)(self.mpv.0, n.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (lib.free)(p.cast());
            Some(s)
        }
    }

    /// What is playing, technically (mpv's stats): the decoder, hardware or not, the video
    /// and audio formats, the frames dropped, the cache. English names, translated by the caller.
    pub fn stats(&self) -> Vec<(&'static str, String)> {
        let get = |k: &str| self.string(k).filter(|s| !s.is_empty());
        let num = |k: &str| get(k).and_then(|s| s.parse::<f64>().ok());
        let rate = |bps: f64| if bps >= 1e6 { format!("{:.1} Mb/s", bps / 1e6) } else { format!("{:.0} kb/s", bps / 1e3) };
        let mut out = Vec::new();
        let video = get("video-codec");
        if video.is_some() {
            out.push((
                "Decoding",
                match get("hwdec-current").as_deref() {
                    None | Some("no") | Some("") => crate::i18n::tr("software (CPU)").to_string(),
                    Some(h) => crate::i18n::trf("hardware ({})", &[&h]),
                },
            ));
        }
        if let Some(v) = video {
            // ffmpeg's long name lists its aliases: "H.264 / AVC / MPEG-4 AVC / MPEG-4 part 10"
            out.push(("Video", v.split(" / ").next().unwrap_or(&v).to_string()));
        }
        if let (Some(w), Some(h)) = (get("video-params/w"), get("video-params/h")) {
            let mut t = format!("{w} × {h}");
            // decoded on the card the format is the card's memory ("cuda"): the real one is hw-pixelformat
            if let Some(pf) = get("video-params/hw-pixelformat").or_else(|| get("video-params/pixelformat")) {
                t.push_str(&format!(" · {pf}"));
            }
            match get("video-params/gamma").as_deref() {
                Some("pq") => t.push_str(" · HDR10 (PQ)"),
                Some("hlg") => t.push_str(" · HDR (HLG)"),
                _ => {}
            }
            out.push(("Picture", t));
        }
        if let Some(fps) = num("container-fps").or_else(|| num("estimated-vf-fps")) {
            out.push(("Frame rate", format!("{fps:.3} fps").replace(".000 ", " ")));
        }
        if let Some(b) = num("video-bitrate") {
            out.push(("Video bitrate", rate(b)));
        }
        if let Some(a) = get("audio-codec-name") {
            let mut t = a.to_uppercase();
            if let Some(ch) = get("audio-params/hr-channels").or_else(|| get("audio-params/channel-count")) {
                t.push_str(&format!(" · {ch}"));
            }
            if let Some(sr) = num("audio-params/samplerate") {
                t.push_str(&format!(" · {:.1} kHz", sr / 1000.0).replace(".0 kHz", " kHz"));
            }
            out.push(("Audio", t));
        }
        if let Some(b) = num("audio-bitrate") {
            out.push(("Audio bitrate", rate(b)));
        }
        if let Some(f) = get("file-format") {
            out.push(("Container", container(&f, get("filename").as_deref().unwrap_or(""))));
        }
        let dropped = num("frame-drop-count").unwrap_or(0.0) + num("decoder-frame-drop-count").unwrap_or(0.0);
        if out.iter().any(|(k, _)| *k == "Video") {
            out.push(("Frames dropped", format!("{dropped:.0}")));
        }
        if let Some(c) = num("demuxer-cache-duration") {
            out.push(("Cache", format!("{c:.1} s")));
        }
        out
    }

    /// The file's audio and subtitle tracks, as mpv lists them.
    pub fn tracks(&self) -> Vec<Track> {
        let n: usize = self.string("track-list/count").and_then(|s| s.parse().ok()).unwrap_or(0);
        (0..n.min(64))
            .filter_map(|i| {
                let get = |k: &str| self.string(&format!("track-list/{i}/{k}")).filter(|s| !s.is_empty());
                let kind = match get("type")?.as_str() {
                    "audio" => TrackKind::Audio,
                    "sub" => TrackKind::Sub,
                    _ => return None,
                };
                let id: i64 = get("id")?.parse().ok()?;
                let mut parts = Vec::new();
                if let Some(l) = get("lang") {
                    parts.push(l.to_uppercase());
                }
                if let Some(t) = get("title") {
                    parts.push(t);
                }
                let mut tech = Vec::new();
                if let Some(c) = get("codec") {
                    tech.push(c.to_uppercase());
                }
                if let Some(ch) = get("demux-channel-count").and_then(|c| c.parse::<u32>().ok()) {
                    tech.push(match ch {
                        1 => "mono".into(),
                        2 => "stereo".into(),
                        6 => "5.1".into(),
                        8 => "7.1".into(),
                        n => format!("{n} ch"),
                    });
                }
                if get("forced").as_deref() == Some("yes") {
                    tech.push("forced".into());
                }
                if get("external").as_deref() == Some("yes") {
                    tech.push("external".into());
                }
                if parts.is_empty() {
                    parts.push(format!("#{id}"));
                }
                let label = if tech.is_empty() { parts.join(" · ") } else { format!("{} ({})", parts.join(" · "), tech.join(", ")) };
                Some(Track { kind, id, label, selected: get("selected").as_deref() == Some("yes") })
            })
            .collect()
    }

    /// Plays the audio track `id`, or shows the subtitles `id` (None: no subtitles).
    pub fn pick(&self, kind: TrackKind, id: Option<i64>) {
        let v = id.map_or_else(|| "no".to_string(), |i| i.to_string());
        self.set(if kind == TrackKind::Audio { "aid" } else { "sid" }, &v);
    }

    /// The next audio track, or the next subtitles (then none), as mpv's # and j keys.
    pub fn cycle(&self, kind: TrackKind) {
        self.command(&["cycle", if kind == TrackKind::Audio { "audio" } else { "sub" }]);
    }

    pub fn toggle_pause(&self) {
        if self.at_end() {
            self.command(&["seek", "0", "absolute"]);
            self.set("pause", "no");
        } else {
            self.command(&["cycle", "pause"]);
        }
    }

    pub fn seek_to(&self, secs: f64) {
        self.command(&["seek", &format!("{:.3}", secs.max(0.0)), "absolute+keyframes"]);
    }

    pub fn seek_exact(&self, secs: f64) {
        self.command(&["seek", &format!("{:.3}", secs.max(0.0)), "absolute+exact"]);
    }

    pub fn seek_by(&self, secs: f64) {
        self.command(&["seek", &format!("{secs:.3}"), "relative"]);
    }

    pub fn set_volume(&self, v: f64) {
        self.set("volume", &format!("{:.0}", v.clamp(0.0, 130.0)));
        if v > 0.0 && self.muted() {
            self.set("mute", "no");
        }
    }

    pub fn toggle_mute(&self) {
        self.command(&["cycle", "mute"]);
    }

    /// The video in `rect`: mpv draws the current frame into the texture (made or resized to
    /// the rect's pixels), which is copied into the window at the rect.
    pub fn paint(&self, painter: &egui::Painter, rect: egui::Rect) {
        let gl = self.gl.clone();
        let mpv = self.mpv.clone();
        let ctx = (&*self.ctx as *const egui::Context) as usize;
        let cb = egui_glow::CallbackFn::new(move |info, p| {
            let mut g = gl.lock().unwrap();
            // SAFETY: GL calls on eframe's current context; mpv's render API on the same thread
            unsafe { render(&mut g, &mpv, p.gl(), &info, ctx) };
        });
        painter.add(egui::PaintCallback { rect, callback: Arc::new(cb) });
    }
}

/// One frame: the render context and the texture made on first use, mpv's frame drawn into
/// the texture and copied into the window's framebuffer at the callback's rect.
unsafe fn render(g: &mut Gl, mpv: &Mpv, gl: &Arc<glow::Context>, info: &egui::PaintCallbackInfo, ctx: usize) {
    let Some(lib) = lib() else { return };
    if g.failed {
        return;
    }
    let vp = info.viewport_in_pixels();
    let (w, h) = (vp.width_px.max(1), vp.height_px.max(1));
    unsafe {
        if g.render.is_null() {
            let mut init = GlInit { get_proc_address: get_proc, ctx: std::ptr::null_mut() };
            let mut params = [
                RenderParam { kind: P_API_TYPE, data: c"opengl".as_ptr() as *mut c_void },
                RenderParam { kind: P_GL_INIT, data: (&mut init as *mut GlInit).cast() },
                RenderParam { kind: P_INVALID, data: std::ptr::null_mut() },
            ];
            let mut rc = std::ptr::null_mut();
            if (lib.render_create)(&mut rc, mpv.0, params.as_mut_ptr()) < 0 || rc.is_null() {
                // the sound at least
                g.failed = true;
                load(mpv, g.pending.take());
                return;
            }
            (lib.render_set_update_callback)(rc, Some(wake), ctx as *mut c_void);
            g.render = rc;
            g.gl = Some(gl.clone());
            load(mpv, g.pending.take());
        }
        if g.fbo.is_none() || g.size != (w, h) {
            if let Some(t) = g.tex.take() {
                gl.delete_texture(t);
            }
            if let Some(f) = g.fbo.take() {
                gl.delete_framebuffer(f);
            }
            let (Ok(tex), Ok(fbo)) = (gl.create_texture(), gl.create_framebuffer()) else {
                g.failed = true;
                return;
            };
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.bind_texture(glow::TEXTURE_2D, None);
            let before = gl.get_parameter_i32(glow::FRAMEBUFFER_BINDING);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
            gl.bind_framebuffer(glow::FRAMEBUFFER, framebuffer(before));
            g.tex = Some(tex);
            g.fbo = Some(fbo);
            g.size = (w, h);
        }
        let Some(fbo) = g.fbo else { return };
        // the target egui draws into, given back afterwards
        let draw = gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
        let read = gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING);
        gl.disable(glow::SCISSOR_TEST);
        (lib.render_update)(g.render);
        let mut target = GlFbo { fbo: fbo.0.get() as c_int, w, h, internal_format: 0 };
        let mut block: c_int = 0;
        let mut params = [
            RenderParam { kind: P_GL_FBO, data: (&mut target as *mut GlFbo).cast() },
            // never wait here for the frame's time: the window has other things to draw
            RenderParam { kind: P_BLOCK_FOR_TARGET_TIME, data: (&mut block as *mut c_int).cast() },
            RenderParam { kind: P_INVALID, data: std::ptr::null_mut() },
        ];
        (lib.render_render)(g.render, params.as_mut_ptr());
        // the copy, clipped as egui clips the callback
        let clip = info.clip_rect_in_pixels();
        gl.enable(glow::SCISSOR_TEST);
        gl.scissor(clip.left_px, clip.from_bottom_px, clip.width_px, clip.height_px);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, framebuffer(draw));
        // mpv writes the rows from the top down, GL counts them from the bottom: turned over here
        gl.blit_framebuffer(0, 0, w, h, vp.left_px, vp.from_bottom_px + h, vp.left_px + w, vp.from_bottom_px, glow::COLOR_BUFFER_BIT, glow::LINEAR);
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, framebuffer(read));
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, framebuffer(draw));
    }
}

/// mpv opens the file.
fn load(mpv: &Mpv, url: Option<String>) {
    let (Some(lib), Some(url)) = (lib(), url) else { return };
    let (Ok(cmd), Ok(url)) = (CString::new("loadfile"), CString::new(url)) else { return };
    let args = [cmd.as_ptr(), url.as_ptr(), std::ptr::null()];
    // SAFETY: a NULL-terminated array of C strings alive for the call
    unsafe { (lib.command)(mpv.0, args.as_ptr()) };
}

fn framebuffer(id: i32) -> Option<glow::Framebuffer> {
    std::num::NonZeroU32::new(id as u32).map(glow::NativeFramebuffer)
}

impl Drop for Player {
    fn drop(&mut self) {
        let Some(lib) = lib() else { return };
        let mut g = self.gl.lock().unwrap();
        // a paint callback of this frame still to run finds nothing to draw with
        g.failed = true;
        // SAFETY: the render context goes first (it needs the GL context eframe keeps
        // current on the UI thread), then mpv; neither calls back once destroyed
        unsafe {
            (lib.set_wakeup_callback)(self.mpv.0, None, std::ptr::null_mut());
            if !g.render.is_null() {
                (lib.render_set_update_callback)(g.render, None, std::ptr::null_mut());
                (lib.render_free)(g.render);
                g.render = std::ptr::null_mut();
            }
            if let Some(gl) = g.gl.clone() {
                if let Some(t) = g.tex.take() {
                    gl.delete_texture(t);
                }
                if let Some(f) = g.fbo.take() {
                    gl.delete_framebuffer(f);
                }
            }
            (lib.terminate_destroy)(self.mpv.0);
        }
    }
}

/// The container for people: ffmpeg names a demuxer by every format it reads
/// ("mov,mp4,m4a,3gp,3g2,mj2"), so the file's own extension is picked when it is one of them.
fn container(format: &str, file: &str) -> String {
    let ext = file.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let mut parts = format.split(',');
    if !ext.is_empty() && format.split(',').any(|p| p == ext) {
        return ext.to_ascii_uppercase();
    }
    match parts.next().unwrap_or(format) {
        "matroska" => "Matroska".into(),
        p => p.to_ascii_uppercase(),
    }
}

#[cfg(test)]
mod container_tests {
    #[test]
    fn the_extension_names_the_container() {
        assert_eq!(super::container("mov,mp4,m4a,3gp,3g2,mj2", "Fjord flight.mp4"), "MP4");
        assert_eq!(super::container("matroska,webm", "film.mkv"), "Matroska");
        assert_eq!(super::container("matroska,webm", "clip.webm"), "WEBM");
        assert_eq!(super::container("mpegts", "a.ts"), "MPEGTS");
    }
}
