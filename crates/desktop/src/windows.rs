//! The open windows: listing them, bringing one to the front, asking one to
//! close.

use std::{fmt, str::FromStr};

use crate::{Error, Rect, Result};

/// A window's id on the display. Shown and parsed in hex (`0x3a00007`), the
/// way `xprop` and `wmctrl` show it, so ids can be compared with those tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId(pub u32);

impl fmt::Display for WindowId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:x}", self.0)
    }
}

impl FromStr for WindowId {
    type Err = Error;

    /// Accepts `0x3a00007` (any case) and plain decimal.
    fn from_str(text: &str) -> Result<Self> {
        let text = text.trim();
        let parsed = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => text.parse(),
        };
        parsed.map(Self).map_err(|_| {
            Error::invalid(format!(
                "{text:?} is not a window id; use an id from list_windows, like 0x3a00007"
            ))
        })
    }
}

/// A window as the window manager describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    /// Its id, for [`WindowManager::activate`] and [`WindowManager::close`].
    pub id: WindowId,
    /// The title bar text.
    pub title: String,
    /// The application class (`firefox`, `org.gnome.Nautilus`): steadier
    /// than the title for telling apps apart.
    pub class: String,
    /// The owning process, when the application says.
    pub pid: Option<u32>,
    /// Where its content is on the screen, without the frame or the
    /// invisible shadow of client-side decorations.
    pub area: Rect,
    /// Whether it has the keyboard focus.
    pub active: bool,
    /// Whether it is minimized (not on the screen at all).
    pub minimized: bool,
}

/// The windows of the desktop, through the window manager.
pub trait WindowManager: Send + Sync {
    /// The managed windows, bottom of the stack first.
    ///
    /// # Errors
    ///
    /// When the window manager cannot be queried.
    fn list_windows(&self) -> Result<Vec<WindowInfo>>;

    /// Brings `id` to the front and gives it the keyboard, switching to its
    /// workspace and restoring it from minimized if needed.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when there is no such window.
    fn activate(&self, id: WindowId) -> Result<()>;

    /// Asks `id` to close, as its close button would. The application may
    /// ask to save first, or refuse.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when there is no such window.
    fn close(&self, id: WindowId) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_ids_round_trip_through_hex() {
        let id: WindowId = "0x3a00007".parse().unwrap();
        assert_eq!(id, WindowId(0x03a0_0007));
        assert_eq!(id.to_string(), "0x3a00007");
        assert_eq!("0X3A00007".parse::<WindowId>().unwrap(), id);
        assert_eq!(" 60817415 ".parse::<WindowId>().unwrap(), id);
    }

    #[test]
    fn rejects_text_that_is_not_an_id() {
        for bad in ["", "0x", "firefox", "0xzz", "-1", "0x1ffffffff"] {
            assert!(bad.parse::<WindowId>().is_err(), "{bad:?}");
        }
    }
}
