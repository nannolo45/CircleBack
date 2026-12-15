//! Wayland: drag files out of the window to other apps (Firefox, Files,
//! the desktop, mail, ...).
//!
//! winit has no drag source on Wayland, so this speaks the core
//! `wl_data_device` protocol itself, on winit's own connection (a separate
//! event queue, dispatched on a small thread). A drag must name the serial
//! of the mouse press that started it, which winit does not pass on, so we
//! keep our own `wl_pointer`: the compositor sends every pointer object of
//! the window's client the same button events, serials included.

use std::ffi::c_void;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use wayland_backend::client::{Backend, ObjectId};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::WlDataOffer;
use wayland_client::protocol::wl_data_source::{self, WlDataSource};
use wayland_client::protocol::wl_pointer::{self, WlPointer};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum, event_created_child};

pub struct Dragger {
    conn: Connection,
    qh: QueueHandle<State>,
    manager: WlDataDeviceManager,
    device: WlDataDevice,
    surface: WlSurface,
    /// Serial of the last mouse button press on the window.
    serial: Arc<AtomicU32>,
}

struct State {
    serial: Arc<AtomicU32>,
    pointer: Option<WlPointer>,
}

impl Dragger {
    /// Set up dragging for the window: `display` is winit's `wl_display`,
    /// `surface` the window's `wl_surface`. None when the compositor lacks
    /// what it takes (then dragging stays inside the window).
    ///
    /// # Safety
    /// Both pointers must stay valid for as long as the window lives.
    pub unsafe fn new(display: *mut c_void, surface: *mut c_void) -> Result<Self, String> {
        let backend = unsafe { Backend::from_foreign_display(display.cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| e.to_string())?;
        let qh = queue.handle();
        let seat: WlSeat = globals.bind(&qh, 1..=7, ()).map_err(|e| format!("wl_seat: {e}"))?;
        let manager: WlDataDeviceManager = globals.bind(&qh, 1..=3, ()).map_err(|e| format!("wl_data_device_manager: {e}"))?;
        let device = manager.get_data_device(&seat, &qh, ());
        let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface.cast()) }.map_err(|e| e.to_string())?;
        let surface = WlSurface::from_id(&conn, id).map_err(|e| e.to_string())?;
        let serial = Arc::new(AtomicU32::new(0));
        let mut state = State {
            serial: serial.clone(),
            pointer: None,
        };
        // The seat says whether it has a pointer; get ours once it does.
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        std::thread::Builder::new()
            .name("wayland-drag".into())
            .spawn(move || {
                while queue.blocking_dispatch(&mut state).is_ok() {}
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            conn,
            qh,
            manager,
            device,
            surface,
            serial,
        })
    }

    /// Start a drag of `paths`, while the mouse button is still down. The
    /// compositor takes over the pointer until the drop.
    pub fn start(&self, paths: &[PathBuf]) -> Result<(), String> {
        let serial = self.serial.load(Ordering::Acquire);
        if serial == 0 {
            return Err("no mouse press to drag from".into());
        }
        let mut list = String::new();
        for p in paths {
            list.push_str(&crate::linux::file_uri(p));
            list.push_str("\r\n");
        }
        let source = self.manager.create_data_source(&self.qh, Arc::new(list.into_bytes()));
        source.offer("text/uri-list".into());
        if source.version() >= 3 {
            source.set_actions(DndAction::Copy | DndAction::Move);
        }
        self.device.start_drag(Some(&source), &self.surface, None, serial);
        self.conn.flush().map_err(|e| e.to_string())
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlSeat, ()> for State {
    fn event(state: &mut Self, seat: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(caps) } = event {
            let has = caps.contains(wl_seat::Capability::Pointer);
            match (&state.pointer, has) {
                (None, true) => state.pointer = Some(seat.get_pointer(qh, ())),
                (Some(p), false) => {
                    if p.version() >= 3 {
                        p.release();
                    }
                    state.pointer = None;
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for State {
    fn event(state: &mut Self, _: &WlPointer, event: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_pointer::Event::Button {
            serial,
            state: WEnum::Value(wl_pointer::ButtonState::Pressed),
            ..
        } = event
        {
            state.serial.store(serial, Ordering::Release);
        }
    }
}

impl Dispatch<WlDataDeviceManager, ()> for State {
    fn event(_: &mut Self, _: &WlDataDeviceManager, _: <WlDataDeviceManager as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(_: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        // Offers (the clipboard, drags coming in) are for winit and the
        // clipboard code, which have their own; let ours go.
        if let wl_data_device::Event::DataOffer { id } = event {
            id.destroy();
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(_: &mut Self, _: &WlDataOffer, _: <WlDataOffer as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Dispatch<WlDataSource, Arc<Vec<u8>>> for State {
    fn event(_: &mut Self, source: &WlDataSource, event: wl_data_source::Event, data: &Arc<Vec<u8>>, _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_source::Event::Send { fd, .. } => {
                let mut f = std::fs::File::from(fd);
                let _ = f.write_all(data);
            }
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished => source.destroy(),
            _ => {}
        }
    }
}
