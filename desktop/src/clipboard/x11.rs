//! The clipboard through X11's `CLIPBOARD` selection: X11 sessions, and GNOME
//! on Wayland through Xwayland, where Mutter keeps the X11 selection in step
//! with the Wayland one (Mutter starts Xwayland when we connect).
//!
//! A hidden window of ours asks XFixes to hear of every new owner, then reads
//! the copy the ICCCM way: ask for `TARGETS`, pick a type, ask for that,
//! following `INCR` when it comes in parts. To copy, the window owns the
//! selection and answers other apps' requests, in parts for large images.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tawam_core::clipboard::Clip;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property,
    SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Timestamp, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{CURRENT_TIME, NONE};

use super::{OnChange, Recent, deliver, offered, wanted};

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        INCR,
        // Where copies we read land, on our window.
        TAWAM_SELECTION,
        MARKER: b"application/x-tawam-origin",
    }
}

/// Parts a large copy is served in.
const MAX_CHUNK: usize = 256 * 1024;

/// What we're serving while we own the selection.
struct Serving {
    bytes: Arc<[u8]>,
    /// The types it's offered as.
    targets: Vec<Atom>,
}

pub struct Clipboard {
    conn: Arc<RustConnection>,
    window: Window,
    atoms: Atoms,
    serving: Arc<Mutex<Option<Serving>>>,
    recent: Arc<Recent>,
}

impl Clipboard {
    pub(super) fn watch(on_change: OnChange) -> std::result::Result<Self, String> {
        let no_x11 = |e: &dyn std::fmt::Display| format!("no X11 display: {e}");
        let (conn, screen) = x11rb::connect(None).map_err(|e| no_x11(&e))?;
        let conn = Arc::new(conn);
        conn.xfixes_query_version(5, 0)
            .map_err(|e| no_x11(&e))?
            .reply()
            .map_err(|_| "X server has no XFixes".to_string())?;
        let atoms = Atoms::new(&*conn)
            .map_err(|e| no_x11(&e))?
            .reply()
            .map_err(|e| no_x11(&e))?;
        let root = conn.setup().roots[screen].root;
        let window = conn.generate_id().map_err(|e| no_x11(&e))?;
        conn.create_window(
            0,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(|e| no_x11(&e))?;
        conn.xfixes_select_selection_input(
            window,
            atoms.CLIPBOARD,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )
        .map_err(|e| no_x11(&e))?;
        conn.flush().map_err(|e| no_x11(&e))?;

        let recent = Arc::new(Recent::default());
        let serving = Arc::new(Mutex::new(None));
        let mut watcher = Watcher {
            conn: conn.clone(),
            window,
            atoms,
            on_change,
            recent: recent.clone(),
            serving: serving.clone(),
            reading: None,
            names: HashMap::new(),
            sends: Vec::new(),
        };
        std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                while let Ok(event) = watcher.conn.wait_for_event() {
                    if watcher.event(event).is_err() {
                        break;
                    }
                }
                eprintln!("clipboard: X11 connection closed");
            })
            .expect("spawn clipboard thread");
        Ok(Self {
            conn,
            window,
            atoms,
            serving,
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
        let targets = mimes
            .iter()
            .filter_map(|m| {
                self.conn
                    .intern_atom(false, m.as_bytes())
                    .ok()?
                    .reply()
                    .ok()
            })
            .map(|r| r.atom)
            .collect();
        *self.serving.lock().unwrap() = Some(Serving { bytes, targets });
        let _ = self
            .conn
            .set_selection_owner(self.window, self.atoms.CLIPBOARD, CURRENT_TIME);
        let _ = self.conn.flush();
    }
}

/// A copy being read from its owner.
struct Reading {
    time: Timestamp,
    /// The type asked for: an answer for another (to an earlier request) is
    /// left alone.
    target: Atom,
    step: Step,
}

enum Step {
    /// Asked which types it comes in.
    Targets,
    /// Asked for it as `mime`; `parts` once it comes in parts (INCR).
    Data {
        mime: String,
        image: bool,
        limit: usize,
        parts: Option<Vec<u8>>,
    },
}

/// A large copy we're serving in parts: the next one goes when the
/// requestor deletes the property.
struct Outgoing {
    requestor: Window,
    property: Atom,
    target: Atom,
    bytes: Arc<[u8]>,
    offset: usize,
}

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Watcher {
    conn: Arc<RustConnection>,
    window: Window,
    atoms: Atoms,
    on_change: OnChange,
    recent: Arc<Recent>,
    serving: Arc<Mutex<Option<Serving>>>,
    reading: Option<Reading>,
    /// Atom names, as looked up.
    names: HashMap<Atom, String>,
    sends: Vec<Outgoing>,
}

impl Watcher {
    /// Handles one event. An error means the connection is gone.
    fn event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::XfixesSelectionNotify(e) if e.selection == self.atoms.CLIPBOARD => {
                // Our own copy, or nobody's.
                if e.owner == self.window || e.owner == NONE {
                    return Ok(());
                }
                self.reading = Some(Reading {
                    time: e.selection_timestamp,
                    target: self.atoms.TARGETS,
                    step: Step::Targets,
                });
                self.convert(self.atoms.TARGETS, e.selection_timestamp)?;
            }
            Event::SelectionNotify(e)
                if e.requestor == self.window && e.selection == self.atoms.CLIPBOARD =>
            {
                self.answered(e)?;
            }
            Event::PropertyNotify(e)
                if e.window == self.window
                    && e.atom == self.atoms.TAWAM_SELECTION
                    && e.state == Property::NEW_VALUE =>
            {
                self.part()?;
            }
            Event::PropertyNotify(e) if e.state == Property::DELETE => {
                self.send_part(e.window, e.atom)?;
            }
            Event::SelectionRequest(e) => self.request(e)?,
            Event::SelectionClear(e) if e.selection == self.atoms.CLIPBOARD => {
                self.serving.lock().unwrap().take();
            }
            _ => {}
        }
        Ok(())
    }

    fn convert(&self, target: Atom, time: Timestamp) -> Result<()> {
        self.conn.convert_selection(
            self.window,
            self.atoms.CLIPBOARD,
            target,
            self.atoms.TAWAM_SELECTION,
            time,
        )?;
        self.conn.flush()?;
        Ok(())
    }

    /// The owner answered a conversion we asked for.
    fn answered(&mut self, e: SelectionNotifyEvent) -> Result<()> {
        let Some(reading) = self.reading.take() else {
            return Ok(());
        };
        if e.target != reading.target {
            self.reading = Some(reading);
            return Ok(());
        }
        if e.property == NONE {
            return Ok(()); // It couldn't.
        }
        match reading.step {
            Step::Targets => {
                let reply = self.property(1 << 16)?;
                let atoms: Vec<Atom> = reply.value32().into_iter().flatten().collect();
                let mut names = Vec::with_capacity(atoms.len());
                for atom in &atoms {
                    names.push(self.name(*atom)?);
                }
                let Some((mime, image, limit)) = wanted(&names, &self.recent) else {
                    return Ok(());
                };
                let Some(target) = names.iter().position(|n| *n == mime).map(|i| atoms[i]) else {
                    return Ok(());
                };
                self.convert(target, reading.time)?;
                self.reading = Some(Reading {
                    time: reading.time,
                    target,
                    step: Step::Data {
                        mime,
                        image,
                        limit,
                        parts: None,
                    },
                });
            }
            Step::Data {
                mime, image, limit, ..
            } => {
                let reply = self.property(limit)?;
                if reply.type_ == self.atoms.INCR {
                    // Deleting it (as we just did) starts the parts coming.
                    self.reading = Some(Reading {
                        time: reading.time,
                        target: reading.target,
                        step: Step::Data {
                            mime,
                            image,
                            limit,
                            parts: Some(Vec::new()),
                        },
                    });
                } else if reply.format == 8 && reply.bytes_after == 0 && reply.value.len() <= limit
                {
                    deliver(
                        &self.on_change,
                        &self.recent,
                        mime,
                        image,
                        reply.value,
                        false,
                    );
                }
            }
        }
        Ok(())
    }

    /// The next part of a copy coming in parts; an empty one ends it.
    fn part(&mut self) -> Result<()> {
        let Some(Reading {
            step:
                Step::Data {
                    limit,
                    parts: Some(_),
                    ..
                },
            ..
        }) = &self.reading
        else {
            return Ok(());
        };
        let reply = self.property(*limit)?;
        let Some(Reading {
            step:
                Step::Data {
                    mime,
                    image,
                    limit,
                    parts: Some(parts),
                },
            ..
        }) = &mut self.reading
        else {
            return Ok(());
        };
        if !reply.value.is_empty() {
            parts.extend_from_slice(&reply.value);
            if parts.len() > *limit {
                self.reading = None;
            }
            return Ok(());
        }
        let (mime, image, bytes) = (mime.clone(), *image, std::mem::take(parts));
        self.reading = None;
        deliver(&self.on_change, &self.recent, mime, image, bytes, false);
        Ok(())
    }

    /// Reads and deletes our property: up to `limit` bytes.
    fn property(&self, limit: usize) -> Result<x11rb::protocol::xproto::GetPropertyReply> {
        let words = u32::try_from(limit / 4 + 1).unwrap_or(u32::MAX);
        let reply = self
            .conn
            .get_property(
                true,
                self.window,
                self.atoms.TAWAM_SELECTION,
                AtomEnum::ANY,
                0,
                words,
            )?
            .reply()?;
        self.conn.flush()?;
        Ok(reply)
    }

    fn name(&mut self, atom: Atom) -> Result<String> {
        if let Some(name) = self.names.get(&atom) {
            return Ok(name.clone());
        }
        let name =
            String::from_utf8_lossy(&self.conn.get_atom_name(atom)?.reply()?.name).into_owned();
        self.names.insert(atom, name.clone());
        Ok(name)
    }

    /// Another app asks for what we copied.
    fn request(&mut self, e: SelectionRequestEvent) -> Result<()> {
        // Old clients leave the property out: use the target's name.
        let property = if e.property == NONE {
            e.target
        } else {
            e.property
        };
        let served = self.serve(&e, property)?;
        let notify = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: e.time,
            requestor: e.requestor,
            selection: e.selection,
            target: e.target,
            property: if served { property } else { NONE },
        };
        self.conn
            .send_event(false, e.requestor, EventMask::NO_EVENT, notify)?;
        self.conn.flush()?;
        Ok(())
    }

    /// Puts what was asked for on the requestor's property; false if we
    /// don't have it.
    fn serve(&mut self, e: &SelectionRequestEvent, property: Atom) -> Result<bool> {
        let serving = self.serving.lock().unwrap();
        let Some(serving) = serving
            .as_ref()
            .filter(|_| e.selection == self.atoms.CLIPBOARD)
        else {
            return Ok(false);
        };
        if e.target == self.atoms.TARGETS {
            let mut targets = serving.targets.clone();
            targets.extend([self.atoms.TARGETS, self.atoms.MARKER]);
            self.conn.change_property32(
                PropMode::REPLACE,
                e.requestor,
                property,
                AtomEnum::ATOM,
                &targets,
            )?;
            return Ok(true);
        }
        if e.target != self.atoms.MARKER && !serving.targets.contains(&e.target) {
            return Ok(false);
        }
        let bytes = serving.bytes.clone();
        if bytes.len() <= MAX_CHUNK {
            self.conn.change_property8(
                PropMode::REPLACE,
                e.requestor,
                property,
                e.target,
                &bytes,
            )?;
            return Ok(true);
        }
        // In parts: announce the size, then a part each time they delete it.
        self.conn.change_window_attributes(
            e.requestor,
            &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                .event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        self.conn.change_property32(
            PropMode::REPLACE,
            e.requestor,
            property,
            self.atoms.INCR,
            &[u32::try_from(bytes.len()).unwrap_or(u32::MAX)],
        )?;
        self.sends
            .retain(|s| !(s.requestor == e.requestor && s.property == property));
        self.sends.push(Outgoing {
            requestor: e.requestor,
            property,
            target: e.target,
            bytes,
            offset: 0,
        });
        Ok(true)
    }

    /// A requestor took the last part of a copy we serve in parts: send the
    /// next, or the empty one that ends it.
    fn send_part(&mut self, requestor: Window, property: Atom) -> Result<()> {
        let Some(i) = self
            .sends
            .iter()
            .position(|s| s.requestor == requestor && s.property == property)
        else {
            return Ok(());
        };
        let send = &mut self.sends[i];
        let end = (send.offset + MAX_CHUNK).min(send.bytes.len());
        let part = &send.bytes[send.offset..end];
        self.conn
            .change_property8(PropMode::REPLACE, requestor, property, send.target, part)?;
        if part.is_empty() {
            self.sends.remove(i);
        } else {
            send.offset = end;
        }
        self.conn.flush()?;
        Ok(())
    }
}
