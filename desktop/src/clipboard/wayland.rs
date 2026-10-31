//! The clipboard through Wayland's data-control protocol: the standard
//! `ext_data_control_manager_v1` when the compositor has it, else the older
//! `zwlr_data_control_manager_v1` (same requests and events). GNOME has
//! neither.
//!
//! A Wayland thread dispatches events. Each new selection is read through a
//! pipe on a short-lived thread, so a hung owner app can't block the loop.

use std::io::{Read, Write};
use std::os::fd::{AsFd, BorrowedFd};
use std::sync::{Arc, Mutex};

use tawam_core::clipboard::Clip;
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};

use super::{MARKER, OnChange, Recent, deliver, offered, wanted};

/// The bound protocol: its manager and our seat's device.
enum Control {
    Ext(ExtDataControlManagerV1, ExtDataControlDeviceV1),
    Wlr(ZwlrDataControlManagerV1, ZwlrDataControlDeviceV1),
}

pub struct Clipboard {
    conn: Connection,
    qh: QueueHandle<State>,
    control: Control,
    recent: Arc<Recent>,
}

impl Clipboard {
    pub(super) fn watch(on_change: OnChange) -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland session: {e}"))?;
        let (globals, mut queue) =
            registry_queue_init::<State>(&conn).map_err(|e| format!("no Wayland session: {e}"))?;
        let qh = queue.handle();
        let seat: WlSeat = globals
            .bind(&qh, 1..=8, ())
            .map_err(|_| "compositor has no seat".to_string())?;
        let control = bind(&globals, &qh, &seat)
            .ok_or_else(|| "compositor has no data-control (GNOME doesn't)".to_string())?;
        let recent = Arc::new(Recent::default());
        let mut state = State {
            conn: conn.clone(),
            on_change,
            recent: recent.clone(),
            initial: true,
        };
        std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                while queue.blocking_dispatch(&mut state).is_ok() {}
                eprintln!("clipboard: Wayland connection closed");
            })
            .expect("spawn clipboard thread");
        Ok(Self {
            conn,
            qh,
            control,
            recent,
        })
    }

    pub(super) fn current(&self) -> Option<Clip> {
        self.recent.current()
    }

    pub(super) fn set(&self, clip: Clip) {
        self.recent.keep(Some(clip.clone()));
        let (bytes, mimes) = offered(clip);
        self.recent.note(&bytes);
        let mimes = mimes.into_iter().chain([MARKER.into()]);
        match &self.control {
            Control::Ext(manager, device) => {
                let source = manager.create_data_source(&self.qh, bytes);
                mimes.for_each(|m| source.offer(m));
                device.set_selection(Some(&source));
            }
            Control::Wlr(manager, device) => {
                let source = manager.create_data_source(&self.qh, bytes);
                mimes.for_each(|m| source.offer(m));
                device.set_selection(Some(&source));
            }
        }
        let _ = self.conn.flush();
    }

    pub(super) fn kind(&self) -> &'static str {
        match self.control {
            Control::Ext(..) => "Wayland ext data-control",
            Control::Wlr(..) => "Wayland wlr data-control",
        }
    }
}

/// The standard protocol if offered, else the wlroots one.
fn bind(globals: &GlobalList, qh: &QueueHandle<State>, seat: &WlSeat) -> Option<Control> {
    if let Ok(manager) = globals.bind::<ExtDataControlManagerV1, _, _>(qh, 1..=1, ()) {
        let device = manager.get_data_device(seat, qh, ());
        return Some(Control::Ext(manager, device));
    }
    let manager = globals
        .bind::<ZwlrDataControlManagerV1, _, _>(qh, 1..=2, ())
        .ok()?;
    let device = manager.get_data_device(seat, qh, ());
    Some(Control::Wlr(manager, device))
}

/// An offer of either protocol.
trait Offer {
    fn mimes(&self) -> Vec<String>;
    fn receive(&self, mime: String, fd: BorrowedFd<'_>);
    fn destroy(&self);
}

struct State {
    conn: Connection,
    on_change: OnChange,
    recent: Arc<Recent>,
    /// The first selection event is what was on the clipboard before us.
    initial: bool,
}

impl State {
    fn selection(&mut self, offer: &impl Offer) {
        let initial = std::mem::take(&mut self.initial);
        let Some((mime, image, limit)) = wanted(&offer.mimes(), &self.recent) else {
            return offer.destroy();
        };
        let Ok((mut reader, writer)) = std::io::pipe() else {
            return offer.destroy();
        };
        offer.receive(mime.clone(), writer.as_fd());
        drop(writer);
        let _ = self.conn.flush();
        offer.destroy();
        let (on_change, recent) = (self.on_change.clone(), self.recent.clone());
        // The owner writes when it gets to it; a hung owner only parks this thread.
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if reader
                .by_ref()
                .take(limit as u64 + 1)
                .read_to_end(&mut bytes)
                .is_err()
                || bytes.len() > limit
            {
                return;
            }
            deliver(&on_change, &recent, mime, image, bytes, initial);
        });
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: <WlSeat as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// The two protocols are the same apart from their names.
macro_rules! data_control {
    ($manager:ty, $device:ty, $device_mod:ident, $offer:ty, $offer_mod:ident, $source:ty, $source_mod:ident) => {
        impl Offer for $offer {
            fn mimes(&self) -> Vec<String> {
                self.data::<Mutex<Vec<String>>>()
                    .map(|m| m.lock().unwrap().clone())
                    .unwrap_or_default()
            }

            fn receive(&self, mime: String, fd: BorrowedFd<'_>) {
                <$offer>::receive(self, mime, fd);
            }

            fn destroy(&self) {
                <$offer>::destroy(self);
            }
        }

        impl Dispatch<$manager, ()> for State {
            fn event(
                _: &mut Self,
                _: &$manager,
                _: <$manager as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }

        impl Dispatch<$device, ()> for State {
            fn event(
                state: &mut Self,
                _: &$device,
                event: $device_mod::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                use $device_mod::Event;
                match event {
                    Event::Selection { id: Some(offer) } => state.selection(&offer),
                    Event::Selection { id: None } => state.initial = false,
                    Event::PrimarySelection { id: Some(offer) } => offer.destroy(),
                    Event::Finished => eprintln!("clipboard: data-control device finished"),
                    _ => {}
                }
            }

            event_created_child!(State, $device, [
                $device_mod::EVT_DATA_OFFER_OPCODE => ($offer, Mutex::new(Vec::new())),
            ]);
        }

        impl Dispatch<$offer, Mutex<Vec<String>>> for State {
            fn event(
                _: &mut Self,
                _: &$offer,
                event: $offer_mod::Event,
                mimes: &Mutex<Vec<String>>,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let $offer_mod::Event::Offer { mime_type } = event {
                    mimes.lock().unwrap().push(mime_type);
                }
            }
        }

        impl Dispatch<$source, Arc<[u8]>> for State {
            fn event(
                _: &mut Self,
                source: &$source,
                event: $source_mod::Event,
                bytes: &Arc<[u8]>,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    $source_mod::Event::Send { fd, .. } => {
                        let bytes = bytes.clone();
                        std::thread::spawn(move || {
                            let _ = std::fs::File::from(fd).write_all(&bytes);
                        });
                    }
                    $source_mod::Event::Cancelled => source.destroy(),
                    _ => {}
                }
            }
        }
    };
}

data_control!(
    ExtDataControlManagerV1,
    ExtDataControlDeviceV1,
    ext_data_control_device_v1,
    ExtDataControlOfferV1,
    ext_data_control_offer_v1,
    ExtDataControlSourceV1,
    ext_data_control_source_v1
);

data_control!(
    ZwlrDataControlManagerV1,
    ZwlrDataControlDeviceV1,
    zwlr_data_control_device_v1,
    ZwlrDataControlOfferV1,
    zwlr_data_control_offer_v1,
    ZwlrDataControlSourceV1,
    zwlr_data_control_source_v1
);
