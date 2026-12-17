//! The arguments of each tool. Their doc comments become the JSON schema
//! descriptions Claude reads, so they say what to pass, in Claude's terms.

use schemars::JsonSchema;
use serde::Deserialize;

/// Arguments of `screenshot`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(crate) struct ScreenshotParams {
    /// Only this monitor: 0 is the primary, then the others. Omit for the
    /// whole screen.
    pub(crate) monitor: Option<u32>,
    /// Only the screen area of this window, by id from `list_windows` (like
    /// "0x3a00007").
    pub(crate) window: Option<String>,
    /// Largest image width in pixels (default 1280). The image keeps the
    /// screen's proportions and is never larger than the area itself.
    pub(crate) max_width: Option<u32>,
    /// Largest image height in pixels (default 800).
    pub(crate) max_height: Option<u32>,
}

/// A mouse button that can be clicked.
#[derive(Debug, Clone, Copy, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Button {
    /// The primary button.
    #[default]
    Left,
    /// The secondary button: context menus.
    Right,
    /// The wheel button: paste on Linux, open links in a new tab.
    Middle,
}

impl From<Button> for desktop::MouseButton {
    fn from(button: Button) -> Self {
        match button {
            Button::Left => Self::Left,
            Button::Right => Self::Right,
            Button::Middle => Self::Middle,
        }
    }
}

/// Arguments of `click`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ClickParams {
    /// Pixels from the left edge of the latest screenshot's image.
    pub(crate) x: u32,
    /// Pixels from the top edge of the latest screenshot's image.
    pub(crate) y: u32,
    /// Which button (default left).
    pub(crate) button: Option<Button>,
    /// 1 to click (default), 2 to double-click, 3 to triple-click.
    pub(crate) count: Option<u8>,
}

/// Arguments of `move`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct MoveParams {
    /// Pixels from the left edge of the latest screenshot's image.
    pub(crate) x: u32,
    /// Pixels from the top edge of the latest screenshot's image.
    pub(crate) y: u32,
}

/// Arguments of `drag`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct DragParams {
    /// Start, pixels from the left edge of the latest screenshot's image.
    pub(crate) from_x: u32,
    /// Start, pixels from the top edge of the latest screenshot's image.
    pub(crate) from_y: u32,
    /// End, pixels from the left edge of the latest screenshot's image.
    pub(crate) to_x: u32,
    /// End, pixels from the top edge of the latest screenshot's image.
    pub(crate) to_y: u32,
}

/// Which way the content moves into view.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Direction {
    /// Show what is above.
    Up,
    /// Show what is below.
    Down,
    /// Show what is to the left.
    Left,
    /// Show what is to the right.
    Right,
}

impl From<Direction> for desktop::input::ScrollDirection {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::Up => Self::Up,
            Direction::Down => Self::Down,
            Direction::Left => Self::Left,
            Direction::Right => Self::Right,
        }
    }
}

/// Arguments of `scroll`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct ScrollParams {
    /// Pixels from the left edge of the latest screenshot's image.
    pub(crate) x: u32,
    /// Pixels from the top edge of the latest screenshot's image.
    pub(crate) y: u32,
    /// Which way to scroll.
    pub(crate) direction: Direction,
    /// Wheel notches, 1 to 30 (default 3; one notch is about three lines).
    pub(crate) amount: Option<u8>,
}

/// Arguments of `type`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct TypeParams {
    /// The text, up to 5000 characters. Newline presses Enter, tab presses
    /// Tab; other control characters are refused.
    pub(crate) text: String,
}

/// Arguments of `paste`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct PasteParams {
    /// The text, up to 100000 characters, newlines and all, exactly as it
    /// should appear.
    pub(crate) text: String,
    /// The keys that paste in the focused window (default "ctrl+v"). Terminals
    /// paste with "ctrl+shift+v".
    pub(crate) keys: Option<String>,
}

/// Arguments of `key`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct KeyParams {
    /// Modifiers and one key joined by "+": "ctrl+s", "alt+Tab", "Return",
    /// "ctrl+shift+t", "super", "F5", "`PageDown`". Write the + key as "plus".
    pub(crate) keys: String,
    /// How many times to press it, 1 to 50 (default 1).
    pub(crate) repeat: Option<u8>,
}

/// Arguments of the tools that act on one window.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct WindowParams {
    /// The window id from `list_windows`, like "0x3a00007".
    pub(crate) id: String,
}

/// Arguments of `open_app`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct OpenAppParams {
    /// The application's name as in the menu ("Files", "Terminal") or its
    /// desktop id ("org.gnome.Nautilus"); a unique part of either works.
    pub(crate) name: String,
}

/// Arguments of `open_url`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct OpenUrlParams {
    /// An absolute http or https URL.
    pub(crate) url: String,
}

/// Arguments of `open_path`.
#[derive(Debug, Deserialize, JsonSchema)]
pub(crate) struct OpenPathParams {
    /// An absolute path to a file or folder.
    pub(crate) path: String,
}
