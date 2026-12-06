//! A file chooser's dialog attached to the application window that asked for it, the
//! portal's `parent_window`: `wayland:<handle>` is a toplevel the application exported with
//! xdg-foreign, which the dialog imports and names as its parent (zxdg_importer_v2,
//! `set_parent_of`); `x11:<hex>` is an X11 window, which the dialog's window names in its
//! WM_TRANSIENT_FOR. Either way the compositor keeps the dialog above its application, centres
//! it there and moves it along; on X11 a modal dialog also says so (_NET_WM_STATE_MODAL).
//!
//! Wayland's own modal hint, xdg-dialog-v1, would need the window's xdg_toplevel, which winit
//! keeps to itself (raw-window-handle gives only the wl_surface): it is left out, and the
//! parent alone already makes compositors such as Hyprland float the dialog over its window.

use std::ffi::c_void;
use std::ptr::NonNull;

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};

/// A `parent_window` as the portal passes it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Handle {
    Wayland(String),
    X11(u32),
}

/// Reads a `parent_window`; None for an empty one ("no parent") or one of a kind not known.
pub fn parse(parent: &str) -> Option<Handle> {
    if let Some(h) = parent.strip_prefix("wayland:") {
        let h = h.trim();
        return (!h.is_empty()).then(|| Handle::Wayland(h.to_string()));
    }
    let hex = parent.strip_prefix("x11:")?.trim();
    let hex = hex.strip_prefix("0x").or_else(|| hex.strip_prefix("0X")).unwrap_or(hex);
    u32::from_str_radix(hex, 16).ok().filter(|&id| id != 0).map(Handle::X11)
}

/// Attaches the window just made (eframe's creation context) to the application's. Nothing
/// happens when the handle is of another window system than the dialog's own (an X11
/// application under Wayland, say) or the compositor lacks what it takes: the dialog then
/// simply opens on its own.
pub fn attach(window: &(impl HasWindowHandle + HasDisplayHandle), parent: &str, modal: bool) {
    let Some(handle) = parse(parent) else { return };
    let (Ok(w), Ok(d)) = (window.window_handle(), window.display_handle()) else { return };
    let r = match (handle, w.as_raw(), d.as_raw()) {
        (Handle::Wayland(h), RawWindowHandle::Wayland(w), RawDisplayHandle::Wayland(d)) => wayland(d.display, w.surface, &h),
        (Handle::X11(p), RawWindowHandle::Xlib(w), _) => x11(w.window as u32, p, modal),
        (Handle::X11(p), RawWindowHandle::Xcb(w), _) => x11(w.window.get(), p, modal),
        _ => Ok(()),
    };
    if let Err(e) = r {
        eprintln!("ryfile: the dialog stays on its own, not attached to {parent}: {e}");
    }
}

mod wl {
    use wayland_client::globals::GlobalListContents;
    use wayland_client::protocol::wl_registry::WlRegistry;
    use wayland_client::{Connection, Dispatch, QueueHandle};
    use wayland_protocols::xdg::foreign::zv2::client::zxdg_imported_v2::{self, ZxdgImportedV2};
    use wayland_protocols::xdg::foreign::zv2::client::zxdg_importer_v2::ZxdgImporterV2;

    /// The events of the objects made here: only the imported toplevel has one.
    pub struct State {
        /// the application's window is gone: nothing more to listen for
        pub done: bool,
    }

    impl Dispatch<WlRegistry, GlobalListContents> for State {
        fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as wayland_client::Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {
        }
    }

    impl Dispatch<ZxdgImporterV2, ()> for State {
        fn event(_: &mut Self, _: &ZxdgImporterV2, _: <ZxdgImporterV2 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<ZxdgImportedV2, ()> for State {
        fn event(state: &mut Self, imported: &ZxdgImportedV2, event: zxdg_imported_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
            // the handle was not valid, or the application's window has gone: the object is
            // inert from now on and is destroyed, as the protocol asks
            if let zxdg_imported_v2::Event::Destroyed = event {
                imported.destroy();
                state.done = true;
            }
        }
    }
}

/// On Wayland: the window's surface made the child of the exported toplevel, through objects
/// of our own on winit's display (its connection wrapped, with an event queue of ours). A
/// thread listens on that queue for the parent going away. winit keeps one surface for the
/// window's whole life, and the dialog's process ends with its window, so the parent is set
/// once and the objects go with the process.
fn wayland(display: NonNull<c_void>, surface: NonNull<c_void>, handle: &str) -> Result<(), String> {
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Proxy};
    use wayland_protocols::xdg::foreign::zv2::client::zxdg_importer_v2::ZxdgImporterV2;

    // SAFETY: the display is winit's, alive for as long as this process shows windows (eframe
    // keeps its event loop to the end); the backend only borrows it and never disconnects it
    let backend = unsafe { wayland_backend::client::Backend::from_foreign_display(display.as_ptr().cast()) };
    let conn = Connection::from_backend(backend);
    let (globals, mut queue) = wayland_client::globals::registry_queue_init::<wl::State>(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let importer: ZxdgImporterV2 = globals.bind(&qh, 1..=1, ()).map_err(|_| "the compositor has no xdg-foreign (zxdg_importer_v2)".to_string())?;
    // SAFETY: the pointer is the window's live wl_surface proxy, on this same display
    let id = unsafe { wayland_backend::client::ObjectId::from_ptr(WlSurface::interface(), surface.as_ptr().cast()) }.map_err(|e| e.to_string())?;
    let surface = WlSurface::from_id(&conn, id).map_err(|e| e.to_string())?;
    let imported = importer.import_toplevel(handle.to_string(), &qh, ());
    imported.set_parent_of(&surface);
    conn.flush().map_err(|e| e.to_string())?;
    std::thread::Builder::new()
        .name("chooser-parent".into())
        .spawn(move || {
            let _keep = (globals, importer, surface, imported);
            let mut state = wl::State { done: false };
            while !state.done {
                if queue.blocking_dispatch(&mut state).is_err() {
                    break;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// On X11: WM_TRANSIENT_FOR names the application's window, the window type says dialog, and a
/// modal dialog says so in its state. Written before the window is first shown (eframe maps it
/// after its first frame), when a window manager reads them; on a connection of our own,
/// window properties being the server's.
fn x11(window: u32, parent: u32, modal: bool) -> Result<(), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, PropMode};
    use x11rb::wrapper::ConnectionExt as _;

    let err = |e: &dyn std::fmt::Display| e.to_string();
    let (conn, _) = x11rb::rust_connection::RustConnection::connect(None).map_err(|e| err(&e))?;
    let atom = |name: &str| -> Result<u32, String> { Ok(conn.intern_atom(false, name.as_bytes()).map_err(|e| err(&e))?.reply().map_err(|e| err(&e))?.atom) };
    conn.change_property32(PropMode::REPLACE, window, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[parent]).map_err(|e| err(&e))?;
    conn.change_property32(PropMode::REPLACE, window, atom("_NET_WM_WINDOW_TYPE")?, AtomEnum::ATOM, &[atom("_NET_WM_WINDOW_TYPE_DIALOG")?])
        .map_err(|e| err(&e))?;
    if modal {
        conn.change_property32(PropMode::APPEND, window, atom("_NET_WM_STATE")?, AtomEnum::ATOM, &[atom("_NET_WM_STATE_MODAL")?]).map_err(|e| err(&e))?;
    }
    conn.flush().map_err(|e| err(&e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_handles() {
        assert_eq!(parse("wayland:abc-123"), Some(Handle::Wayland("abc-123".into())));
        assert_eq!(parse("x11:3a00004"), Some(Handle::X11(0x3a00004)));
        assert_eq!(parse("x11:0x3a00004"), Some(Handle::X11(0x3a00004)));
        assert_eq!(parse(""), None);
        assert_eq!(parse("wayland:"), None);
        assert_eq!(parse("x11:0"), None);
        assert_eq!(parse("x11:zz"), None);
        assert_eq!(parse("mir:1"), None);
    }
}
