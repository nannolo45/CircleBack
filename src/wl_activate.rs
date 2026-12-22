//! Wayland: bring the window to the front when another program opened
//! something in it. An app can't raise itself there; it needs the token the
//! compositor gave for the click (`xdg_activation_v1`), which winit only uses
//! for windows it creates. Speaks on winit's connection, with its own queue.

use std::ffi::c_void;
use std::sync::OnceLock;

use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

struct Raiser {
    conn: Connection,
    activation: XdgActivationV1,
    surface: WlSurface,
}

static RAISER: OnceLock<Raiser> = OnceLock::new();

struct State;

/// # Safety
/// `display` (winit's `wl_display`) and `surface` (the window's
/// `wl_surface`) must stay valid for as long as the app runs.
pub unsafe fn init(display: *mut c_void, surface: *mut c_void) -> Result<(), String> {
    let conn = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
    let (globals, queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
    let activation: XdgActivationV1 = globals.bind(&queue.handle(), 1..=1, ()).map_err(|e| e.to_string())?;
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.cast()) }.map_err(|e| e.to_string())?;
    let surface = WlSurface::from_id(&conn, id).map_err(|e| e.to_string())?;
    let _ = RAISER.set(Raiser { conn, activation, surface });
    Ok(())
}

/// Bring the window to the front. Without a valid token the desktop shows
/// that the window wants attention instead.
pub fn activate(token: &str) {
    if let Some(r) = RAISER.get() {
        r.activation.activate(token.to_owned(), &r.surface);
        let _ = r.conn.flush();
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<XdgActivationV1, ()> for State {
    fn event(_: &mut Self, _: &XdgActivationV1, _: <XdgActivationV1 as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
