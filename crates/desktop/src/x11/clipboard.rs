//! The X11 clipboard: this process owns the `CLIPBOARD` selection and
//! answers the applications that ask for it.
//!
//! X11 keeps no clipboard content itself: the owner of the selection hands
//! its data over each time another client asks (ICCCM, section 2). So
//! [`X11Clipboard`] has its own connection, apart from [`X11Desktop`]'s
//! (whose requests never wait on events), with a hidden window that owns the
//! selection and a thread that serves the requests. The text is served for as
//! long as this process lives and nothing else takes the clipboard; once the
//! process ends, a clipboard manager may keep a copy, or the content is gone.
//!
//! [`X11Desktop`]: super::X11Desktop

use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use x11rb::{
    COPY_DEPTH_FROM_PARENT, CURRENT_TIME,
    connection::{Connection as _, RequestConnection as _},
    protocol::{
        Event,
        xproto::{
            Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
            SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, Window,
            WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use crate::{Clipboard, Error, Result};

x11rb::atom_manager! {
    /// The selection and the formats the text is offered in.
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        UTF8_STRING,
        TEXT,
        MIME_UTF8: b"text/plain;charset=utf-8",
        MIME_PLAIN: b"text/plain",
    }
}

/// Room left in a request for its fixed fields: the text must fit in one
/// `ChangeProperty`, since the incremental transfer (INCR) is not offered.
const REQUEST_OVERHEAD: usize = 64;

/// The clipboard of the X server in `$DISPLAY`, owned by this process.
pub struct X11Clipboard {
    shared: Arc<Shared>,
}

/// What the serving thread and the callers share.
struct Shared {
    conn: RustConnection,
    window: Window,
    atoms: Atoms,
    /// The text being served; `None` once another client took the clipboard.
    text: Mutex<Option<Arc<str>>>,
    /// Cleared when the serving thread stops (the connection broke): owning
    /// the selection then would hand applications nothing.
    serving: AtomicBool,
}

impl std::fmt::Debug for X11Clipboard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("X11Clipboard")
            .field("window", &self.shared.window)
            .finish_non_exhaustive()
    }
}

impl X11Clipboard {
    /// Connects to the X server in `$DISPLAY` and starts the thread that
    /// serves the clipboard.
    ///
    /// # Errors
    ///
    /// [`Error::Connect`] when there is no X server to talk to; [`Error::X11`]
    /// when the hidden window cannot be made or the thread cannot start.
    pub fn connect() -> Result<Self> {
        let (conn, screen_number) = RustConnection::connect(None)?;
        let root = conn
            .setup()
            .roots
            .get(screen_number)
            .ok_or_else(|| Error::Unsupported(format!("no X screen {screen_number}")))?
            .root;
        let window = conn.generate_id()?;
        conn.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new(),
        )?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let shared = Arc::new(Shared {
            conn,
            window,
            atoms,
            text: Mutex::new(None),
            serving: AtomicBool::new(true),
        });
        let serving = shared.clone();
        thread::Builder::new()
            .name("x11-clipboard".into())
            .spawn(move || serving.serve())
            .map_err(|error| Error::X11(format!("cannot start the clipboard thread: {error}")))?;
        Ok(Self { shared })
    }
}

impl Clipboard for X11Clipboard {
    fn set_text(&self, text: &str) -> Result<()> {
        let shared = &self.shared;
        if !shared.serving.load(Ordering::Acquire) {
            return Err(Error::X11("the clipboard's X connection broke".into()));
        }
        let limit = shared
            .conn
            .maximum_request_bytes()
            .saturating_sub(REQUEST_OVERHEAD);
        if text.len() > limit {
            return Err(Error::invalid(format!(
                "{} bytes is more than the clipboard hands over at once ({limit}): paste it in parts",
                text.len()
            )));
        }
        *shared.text() = Some(text.into());
        let clipboard = shared.atoms.CLIPBOARD;
        shared
            .conn
            .set_selection_owner(shared.window, clipboard, CURRENT_TIME)?;
        // The reply comes after the server made the change, so a paste sent
        // next (even on another connection) finds this window the owner.
        let owner = shared.conn.get_selection_owner(clipboard)?.reply()?.owner;
        if owner != shared.window {
            return Err(Error::X11("another client kept the clipboard".into()));
        }
        Ok(())
    }
}

impl Shared {
    fn text(&self) -> MutexGuard<'_, Option<Arc<str>>> {
        // Only ever replaced whole: a panic cannot leave it half-written.
        self.text.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers requests for the clipboard until the connection breaks.
    fn serve(&self) {
        loop {
            match self.conn.wait_for_event() {
                Ok(Event::SelectionRequest(request)) => {
                    // A failed answer concerns one requestor (one that went
                    // away while asking); the next one is still served.
                    let _ = self.answer(&request);
                }
                Ok(Event::SelectionClear(_)) => *self.text() = None,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        self.serving.store(false, Ordering::Release);
    }

    /// Puts the text in the property the requestor named, in the format it
    /// asked for, and tells it: with property `NONE` when there is nothing
    /// to give in that format.
    fn answer(&self, request: &SelectionRequestEvent) -> Result<()> {
        let atoms = &self.atoms;
        // Clients older than ICCCM 2 name no property: the target is used.
        let property = if request.property == u32::from(AtomEnum::NONE) {
            request.target
        } else {
            request.property
        };
        let text = self.text().clone();
        let given = match text {
            Some(text) if request.selection == atoms.CLIPBOARD => {
                self.give(request.requestor, property, request.target, &text)?
            }
            _ => false,
        };
        let event = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if given {
                property
            } else {
                AtomEnum::NONE.into()
            },
        };
        self.conn
            .send_event(false, request.requestor, EventMask::NO_EVENT, event)?;
        self.conn.flush()?;
        Ok(())
    }

    /// Writes `text` as `target` into `property` of `requestor`; `false`
    /// when `target` is a format the text is not offered in.
    fn give(&self, requestor: Window, property: Atom, target: Atom, text: &str) -> Result<bool> {
        let atoms = &self.atoms;
        if target == atoms.TARGETS {
            let offered = [
                atoms.TARGETS,
                atoms.UTF8_STRING,
                atoms.MIME_UTF8,
                atoms.MIME_PLAIN,
                atoms.TEXT,
                AtomEnum::STRING.into(),
            ];
            self.conn.change_property32(
                PropMode::REPLACE,
                requestor,
                property,
                AtomEnum::ATOM,
                &offered,
            )?;
            return Ok(true);
        }
        // Every format gets the UTF-8 bytes. `STRING` is Latin-1 by the
        // ICCCM: the clients that still ask for it read ASCII the same, and
        // nothing better is on offer for the rest.
        let format = if target == atoms.UTF8_STRING || target == atoms.TEXT {
            atoms.UTF8_STRING
        } else if target == atoms.MIME_UTF8
            || target == atoms.MIME_PLAIN
            || target == u32::from(AtomEnum::STRING)
        {
            target
        } else {
            return Ok(false);
        };
        self.conn.change_property8(
            PropMode::REPLACE,
            requestor,
            property,
            format,
            text.as_bytes(),
        )?;
        Ok(true)
    }
}
