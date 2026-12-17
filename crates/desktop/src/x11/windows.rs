//! Windows through EWMH (freedesktop "Extended Window Manager Hints"): the
//! window manager lists its windows in root-window properties and takes
//! requests as client messages to the root window. GNOME (Mutter), KDE and
//! most others implement it.

use x11rb::{
    CURRENT_TIME,
    connection::Connection as _,
    protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, Window},
};

use super::X11Desktop;
use crate::{Error, Point, Rect, Result, Size, WindowId, WindowInfo, WindowManager};

/// "Source indication" of EWMH requests: 2 means a pager or other tool
/// acting for the user, which window managers obey even when focus-stealing
/// prevention would refuse an application.
const SOURCE_PAGER: u32 = 2;

/// `_NET_WM_DESKTOP` of a window shown on every workspace.
const ALL_DESKTOPS: u32 = 0xFFFF_FFFF;

/// Most 32-bit values read from one property: far more than any window list.
const MAX_PROPERTY_LENGTH: u32 = 1 << 16;

impl X11Desktop {
    fn property32(&self, window: Window, property: u32, kind: impl Into<u32>) -> Result<Vec<u32>> {
        let reply = self
            .conn
            .get_property(false, window, property, kind.into(), 0, MAX_PROPERTY_LENGTH)?
            .reply()?;
        Ok(reply.value32().map_or_else(Vec::new, Iterator::collect))
    }

    fn property_text(&self, window: Window, property: u32, kind: u32) -> Result<Option<String>> {
        let reply = self
            .conn
            .get_property(false, window, property, kind, 0, MAX_PROPERTY_LENGTH)?
            .reply()?;
        Ok((!reply.value.is_empty()).then(|| String::from_utf8_lossy(&reply.value).into_owned()))
    }

    /// The managed windows, bottom of the stack first.
    fn client_windows(&self) -> Result<Vec<Window>> {
        let stacking = self.property32(
            self.root,
            self.atoms._NET_CLIENT_LIST_STACKING,
            AtomEnum::WINDOW,
        )?;
        if !stacking.is_empty() {
            return Ok(stacking);
        }
        let clients = self.property32(self.root, self.atoms._NET_CLIENT_LIST, AtomEnum::WINDOW)?;
        if clients.is_empty() {
            // An empty desktop also has an empty list; a missing property
            // means no EWMH window manager, which a desktop session always
            // has, so say so instead of pretending there are no windows.
            let reply = self
                .conn
                .get_property(
                    false,
                    self.root,
                    self.atoms._NET_CLIENT_LIST,
                    AtomEnum::ANY,
                    0,
                    0,
                )?
                .reply()?;
            if reply.type_ == u32::from(AtomEnum::NONE) {
                return Err(Error::Unsupported(
                    "the window manager does not publish its windows (no EWMH)".into(),
                ));
            }
        }
        Ok(clients)
    }

    fn ensure_managed(&self, id: WindowId) -> Result<()> {
        if self.client_windows()?.contains(&id.0) {
            Ok(())
        } else {
            Err(Error::invalid(format!(
                "no window {id}; it may have closed; call list_windows for the current ids"
            )))
        }
    }

    fn window_info(&self, window: Window, active: Option<Window>) -> Result<Option<WindowInfo>> {
        let atoms = self.atoms;
        let title = match self.property_text(window, atoms._NET_WM_NAME, atoms.UTF8_STRING)? {
            Some(title) => title,
            None => self
                .property_text(window, AtomEnum::WM_NAME.into(), AtomEnum::STRING.into())?
                .unwrap_or_default(),
        };
        // WM_CLASS is "instance\0class\0"; the class names the application.
        let class = self
            .property_text(window, AtomEnum::WM_CLASS.into(), AtomEnum::STRING.into())?
            .and_then(|text| text.split('\0').nth(1).map(str::to_owned))
            .unwrap_or_default();
        let pid = self
            .property32(window, atoms._NET_WM_PID, AtomEnum::CARDINAL)?
            .first()
            .copied();
        let minimized = self
            .property32(window, atoms._NET_WM_STATE, AtomEnum::ATOM)?
            .contains(&atoms._NET_WM_STATE_HIDDEN);
        let Some(area) = self.content_area(window)? else {
            return Ok(None);
        };
        Ok(Some(WindowInfo {
            id: WindowId(window),
            title,
            class,
            pid,
            area,
            active: active == Some(window),
            minimized,
        }))
    }

    /// Where the window's content is on the screen. Client-side decorated
    /// windows (GTK) draw an invisible shadow around themselves and declare
    /// its width in `_GTK_FRAME_EXTENTS`; it is cut off, so a screenshot of
    /// the window shows the window and not the desktop around it.
    fn content_area(&self, window: Window) -> Result<Option<Rect>> {
        let geometry = self.conn.get_geometry(window)?.reply()?;
        let position = self
            .conn
            .translate_coordinates(window, self.root, 0, 0)?
            .reply()?;
        let mut x = i32::from(position.dst_x);
        let mut y = i32::from(position.dst_y);
        let mut width = i64::from(geometry.width);
        let mut height = i64::from(geometry.height);
        if let [left, right, top, bottom] =
            self.property32(window, self.atoms._GTK_FRAME_EXTENTS, AtomEnum::CARDINAL)?[..]
        {
            let shrunk_width = width - i64::from(left) - i64::from(right);
            let shrunk_height = height - i64::from(top) - i64::from(bottom);
            if shrunk_width > 0 && shrunk_height > 0 {
                x = x.saturating_add_unsigned(left);
                y = y.saturating_add_unsigned(top);
                width = shrunk_width;
                height = shrunk_height;
            }
        }
        let size = u32::try_from(width)
            .ok()
            .zip(u32::try_from(height).ok())
            .and_then(|(w, h)| Size::new(w, h).ok());
        Ok(size.map(|size| Rect::new(Point::new(x, y), size)))
    }

    fn send_to_root(&self, window: Window, message: u32, data: [u32; 5]) -> Result<()> {
        let event = ClientMessageEvent::new(32, window, message, data);
        self.conn.send_event(
            false,
            self.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )?;
        self.conn.flush()?;
        Ok(())
    }
}

impl WindowManager for X11Desktop {
    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        let active = self
            .property32(self.root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW)?
            .first()
            .copied()
            .filter(|window| *window != 0);
        let mut windows = Vec::new();
        for window in self.client_windows()? {
            // A window can close between the list and the query; skip it
            // rather than fail the whole listing.
            if let Ok(Some(info)) = self.window_info(window, active) {
                windows.push(info);
            }
        }
        Ok(windows)
    }

    fn activate(&self, id: WindowId) -> Result<()> {
        self.ensure_managed(id)?;
        let atoms = self.atoms;
        let desktop = self.property32(id.0, atoms._NET_WM_DESKTOP, AtomEnum::CARDINAL)?;
        let current = self.property32(self.root, atoms._NET_CURRENT_DESKTOP, AtomEnum::CARDINAL)?;
        if let (Some(&desktop), Some(&current)) = (desktop.first(), current.first())
            && desktop != current
            && desktop != ALL_DESKTOPS
        {
            self.send_to_root(
                self.root,
                atoms._NET_CURRENT_DESKTOP,
                [desktop, CURRENT_TIME, 0, 0, 0],
            )?;
        }
        self.send_to_root(
            id.0,
            atoms._NET_ACTIVE_WINDOW,
            [SOURCE_PAGER, CURRENT_TIME, 0, 0, 0],
        )
    }

    fn close(&self, id: WindowId) -> Result<()> {
        self.ensure_managed(id)?;
        self.send_to_root(
            id.0,
            self.atoms._NET_CLOSE_WINDOW,
            [CURRENT_TIME, SOURCE_PAGER, 0, 0, 0],
        )
    }
}
