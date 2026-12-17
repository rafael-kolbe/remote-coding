//! The desktop of an X11 session, over a pure-Rust connection (`x11rb`):
//! screen capture with `GetImage`, input with the `XTest` extension, windows
//! through the EWMH hints the window manager publishes, monitors through
//! `RandR`.
//!
//! `GetImage` copies the screen through the socket on each call: plenty for
//! screenshots on demand. The live stream of phase 2 may need shared memory
//! (MIT-SHM) instead; that waits until a measurement says so.

mod input;
mod keymap;
mod windows;

use std::sync::{Mutex, MutexGuard, PoisonError};

use x11rb::{
    connection::{Connection as _, RequestConnection as _},
    image::{Image, PixelLayout},
    protocol::{
        randr::ConnectionExt as _,
        xproto::{ConnectionExt as _, Screen, Visualtype, Window},
    },
    rust_connection::RustConnection,
};

use crate::{Error, Frame, Monitor, Point, Rect, Result, ScreenSource, Size};

x11rb::atom_manager! {
    /// The atoms of the EWMH properties and messages this module uses.
    Atoms: AtomsCookie {
        _NET_CLIENT_LIST,
        _NET_CLIENT_LIST_STACKING,
        _NET_ACTIVE_WINDOW,
        _NET_CLOSE_WINDOW,
        _NET_CURRENT_DESKTOP,
        _NET_WM_DESKTOP,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_HIDDEN,
        _GTK_FRAME_EXTENTS,
        UTF8_STRING,
    }
}

/// The desktop of the X server in `$DISPLAY`. One connection, shared by all
/// calls; the X server serializes requests, so concurrent callers are safe.
pub struct X11Desktop {
    conn: RustConnection,
    root: Window,
    root_visual: Visualtype,
    atoms: Atoms,
    keyboard: Mutex<input::KeyboardState>,
}

impl std::fmt::Debug for X11Desktop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("X11Desktop")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl X11Desktop {
    /// Connects to the X server in `$DISPLAY`.
    ///
    /// # Errors
    ///
    /// [`Error::Connect`] when there is no X server to talk to (no
    /// `$DISPLAY`, a Wayland session without Xwayland access);
    /// [`Error::Unsupported`] when it lacks `XTest`, which input needs, or
    /// uses a colour model without RGB pixels.
    pub fn connect() -> Result<Self> {
        let (conn, screen_number) = RustConnection::connect(None)?;
        let screen: &Screen = conn
            .setup()
            .roots
            .get(screen_number)
            .ok_or_else(|| Error::Unsupported(format!("no X screen {screen_number}")))?;
        let root = screen.root;
        let root_visual = find_visual(screen, screen.root_visual).ok_or_else(|| {
            Error::Unsupported("the root window's visual is not described".into())
        })?;
        PixelLayout::from_visual_type(root_visual)
            .map_err(|_| Error::Unsupported("the screen does not use RGB pixels".into()))?;
        if conn
            .extension_information(x11rb::protocol::xtest::X11_EXTENSION_NAME)?
            .is_none()
        {
            return Err(Error::Unsupported(
                "the X server lacks the XTest extension, needed for mouse and keyboard".into(),
            ));
        }
        let atoms = Atoms::new(&conn)?.reply()?;
        Ok(Self {
            conn,
            root,
            root_visual,
            atoms,
            keyboard: Mutex::default(),
        })
    }

    fn keyboard(&self) -> MutexGuard<'_, input::KeyboardState> {
        // The state is a cache of the keymap plus borrowed keycodes; a panic
        // elsewhere cannot leave it inconsistent in a way that matters.
        self.keyboard.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn find_visual(screen: &Screen, id: u32) -> Option<Visualtype> {
    screen
        .allowed_depths
        .iter()
        .flat_map(|depth| &depth.visuals)
        .find(|visual| visual.visual_id == id)
        .copied()
}

/// `value` as an X11 16-bit coordinate.
fn coordinate(value: i32) -> Result<i16> {
    i16::try_from(value)
        .map_err(|_| Error::invalid(format!("{value} is beyond the X11 coordinate range")))
}

/// `value` as an X11 16-bit length.
fn length(value: u32) -> Result<u16> {
    u16::try_from(value)
        .map_err(|_| Error::invalid(format!("{value} is beyond the X11 size range")))
}

impl ScreenSource for X11Desktop {
    fn bounds(&self) -> Result<Rect> {
        // Asked every time: the root window grows and shrinks when monitors
        // are plugged in or their resolution changes.
        let geometry = self.conn.get_geometry(self.root)?.reply()?;
        Ok(Rect::new(
            Point::new(0, 0),
            Size::new(u32::from(geometry.width), u32::from(geometry.height))?,
        ))
    }

    fn monitors(&self) -> Result<Vec<Monitor>> {
        let bounds = self.bounds()?;
        let whole = || {
            vec![Monitor {
                name: "screen".into(),
                area: bounds,
                primary: true,
            }]
        };
        // A server without RandR 1.5 still has a screen: report it whole.
        let Ok(reply) = self
            .conn
            .randr_get_monitors(self.root, true)
            .map_err(Error::from)
            .and_then(|cookie| cookie.reply().map_err(Error::from))
        else {
            return Ok(whole());
        };
        let mut monitors = Vec::with_capacity(reply.monitors.len());
        for info in reply.monitors {
            let name = self.conn.get_atom_name(info.name)?.reply().map_or_else(
                |_| String::new(),
                |reply| String::from_utf8_lossy(&reply.name).into_owned(),
            );
            let Ok(size) = Size::new(u32::from(info.width), u32::from(info.height)) else {
                continue;
            };
            monitors.push(Monitor {
                name,
                area: Rect::new(Point::new(info.x.into(), info.y.into()), size),
                primary: info.primary,
            });
        }
        if monitors.is_empty() {
            return Ok(whole());
        }
        monitors.sort_by_key(|monitor| !monitor.primary);
        Ok(monitors)
    }

    fn capture(&self, area: Rect) -> Result<Frame> {
        if area.intersection(self.bounds()?) != Some(area) {
            return Err(Error::invalid(format!("{area} is not inside the screen")));
        }
        let (width, height) = (length(area.size.width())?, length(area.size.height())?);
        let (image, _) = Image::get(
            &self.conn,
            self.root,
            coordinate(area.origin.x)?,
            coordinate(area.origin.y)?,
            width,
            height,
        )?;
        let layout = PixelLayout::from_visual_type(self.root_visual)?;
        let mut rgb = Vec::with_capacity(usize::from(width) * usize::from(height) * 3);
        for y in 0..height {
            for x in 0..width {
                // Components come widened to 16 bits; the top byte is the
                // 8-bit value.
                let (red, green, blue) = layout.decode(image.get_pixel(x, y));
                rgb.extend([red, green, blue].map(|c| c.to_be_bytes()[0]));
            }
        }
        Frame::from_rgb(area.size, rgb)
    }
}

/// Tests against the real X server in `$DISPLAY`. Read-only: they look at
/// the screen, the windows and the keymap, and never send input, so running
/// them cannot disturb the session. `make test-x11`.
#[cfg(test)]
#[cfg(feature = "x11-tests")]
mod live_tests {
    use super::*;
    use crate::{Keysym, WindowManager};

    fn desktop() -> X11Desktop {
        X11Desktop::connect().expect("needs an X server in $DISPLAY")
    }

    #[test]
    fn reports_bounds_and_monitors_inside_them() {
        let desktop = desktop();
        let bounds = desktop.bounds().unwrap();
        let monitors = desktop.monitors().unwrap();
        assert_ne!(monitors.len(), 0);
        for monitor in monitors {
            assert_eq!(
                monitor.area.intersection(bounds),
                Some(monitor.area),
                "{monitor:?}"
            );
        }
    }

    #[test]
    fn captures_the_whole_screen_and_a_corner() {
        let desktop = desktop();
        let bounds = desktop.bounds().unwrap();
        assert_eq!(desktop.capture(bounds).unwrap().size(), bounds.size);
        let corner = Rect::new(Point::new(0, 0), Size::new(16, 9).unwrap());
        assert_eq!(desktop.capture(corner).unwrap().size(), corner.size);
    }

    #[test]
    fn refuses_to_capture_off_the_screen() {
        let desktop = desktop();
        let bounds = desktop.bounds().unwrap();
        let beyond = Rect::new(
            Point::new(i32::try_from(bounds.size.width()).unwrap() - 5, 0),
            Size::new(10, 10).unwrap(),
        );
        assert!(desktop.capture(beyond).is_err());
    }

    #[test]
    fn lists_windows_with_areas() {
        let windows = desktop().list_windows().unwrap();
        assert!(windows.iter().filter(|w| w.active).count() <= 1);
    }

    #[test]
    fn the_keymap_has_letters_and_spare_keycodes() {
        let desktop = desktop();
        let keymap = desktop.fetch_keymap().unwrap();
        assert!(keymap.find(Keysym(0x61)).is_some());
        assert_ne!(keymap.spare_keycodes().len(), 0);
    }
}
