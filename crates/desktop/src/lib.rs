//! The local desktop as a set of traits: what is on the screen
//! ([`ScreenSource`]), mouse and keyboard ([`InputSink`]), the open windows
//! ([`WindowManager`]), starting programs ([`Launcher`]) and the clipboard
//! ([`Clipboard`]).
//!
//! Both roles of the binary use it: the MCP server (Claude's hands) and, from
//! phase 2, the screen daemon (the phone's view). Traits keep them testable
//! with the in-memory desktop of the `fake` module (feature `fake`) and
//! leave room for a Wayland implementation next to [`x11`] if the session
//! ever changes.
//!
//! Every call blocks: callers on an async runtime run them on a blocking
//! thread.

pub mod apps;
mod clipboard;
mod error;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
mod frame;
pub mod geometry;
pub mod input;
pub mod keys;
pub mod launch;
mod screen;
mod windows;
pub mod x11;

pub use clipboard::Clipboard;
pub use error::{Error, Result};
pub use frame::{Frame, ImageFormat};
pub use geometry::{ImagePoint, Point, Rect, ScaledView, Size};
pub use input::{InputSink, MouseButton};
pub use keys::{KeyCombo, Keysym};
pub use launch::{LaunchTarget, Launcher, SystemLauncher};
pub use screen::{Monitor, ScreenSource};
pub use windows::{WindowId, WindowInfo, WindowManager};
pub use x11::{X11Clipboard, X11Desktop};
