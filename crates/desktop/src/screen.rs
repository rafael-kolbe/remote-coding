//! What is on the screen: its monitors and their pixels.

use crate::{Frame, Rect, Result};

/// One monitor: a part of the desktop with its own physical screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    /// The output's name (`HDMI-0`, `eDP-1`).
    pub name: String,
    /// The part of the desktop it shows.
    pub area: Rect,
    /// Whether it is the primary monitor (panels and new windows go there).
    pub primary: bool,
}

/// Reads the pixels of the screen.
pub trait ScreenSource: Send + Sync {
    /// The whole desktop: every monitor, and the gaps between them when
    /// they are not aligned.
    ///
    /// # Errors
    ///
    /// When the display cannot be queried.
    fn bounds(&self) -> Result<Rect>;

    /// The monitors, primary first. Never empty: a desktop without monitor
    /// information is reported as one monitor covering [`Self::bounds`].
    ///
    /// # Errors
    ///
    /// When the display cannot be queried.
    fn monitors(&self) -> Result<Vec<Monitor>>;

    /// The pixels of `area`, which must lie inside [`Self::bounds`].
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`](crate::Error::Invalid) when `area` is not inside
    /// the desktop; other errors when the display cannot be read.
    fn capture(&self, area: Rect) -> Result<Frame>;
}
