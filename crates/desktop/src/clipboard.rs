//! The clipboard ([`Clipboard`]): text handed to the focused application by
//! pasting it rather than typing it key by key.
//!
//! Typing sends one key event per character, and some applications (Slack,
//! other Electron apps, rich editors) fall behind and drop or reorder keys
//! once text comes faster than they process it. A paste arrives in one piece,
//! whatever its length.

use crate::Result;

/// Owns the desktop's clipboard and serves text from it.
pub trait Clipboard: Send + Sync {
    /// Makes `text` the clipboard's content, replacing what was there, and
    /// returns once applications asking for the clipboard get it.
    ///
    /// # Errors
    ///
    /// When the clipboard cannot be taken over, or the text is too large to
    /// hand over at once.
    fn set_text(&self, text: &str) -> Result<()>;
}
