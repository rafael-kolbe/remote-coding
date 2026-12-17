//! Mouse and keyboard through `XTest`: the X server takes the fake events as
//! if they came from real devices, so every application sees them.
//!
//! Typing must work whatever the layout (ABNT2, US, …) and for characters
//! no key produces (`€` on a layout without it, emoji). A character the
//! layout has is typed with its key, adding Shift when needed; any other is
//! typed by borrowing a keycode no key uses, mapping the character onto it
//! for a moment, and pressing it — the trick `xdotool` uses.

use std::{collections::HashMap, thread::sleep, time::Duration};

use x11rb::{
    CURRENT_TIME,
    connection::Connection as _,
    protocol::{
        xproto::{
            BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, ConnectionExt as _, KEY_PRESS_EVENT,
            KEY_RELEASE_EVENT, MOTION_NOTIFY_EVENT,
        },
        xtest::ConnectionExt as _,
    },
};

use super::{
    X11Desktop, coordinate,
    keymap::{Keymap, Level},
};
use crate::{Error, InputSink, Keysym, MouseButton, Point, Result, input::Press};

/// Pause between typed characters and between the steps of a gesture.
/// Without it some applications (Electron, terminals under load) merge or
/// drop events.
const SETTLE: Duration = Duration::from_millis(8);

/// Pause after remapping a borrowed keycode, before and after pressing it:
/// applications read the new mapping only when they process the
/// `MappingNotify`, and translate the key press against whatever mapping
/// they have when they get to it.
const REMAP_SETTLE: Duration = Duration::from_millis(40);

/// Keyboard state kept between calls.
#[derive(Debug, Default)]
pub(super) struct KeyboardState {
    /// Keysyms currently mapped onto borrowed keycodes, by
    /// [`InputSink::key`] presses whose release has not come yet.
    held_borrowed: HashMap<Keysym, u8>,
}

impl X11Desktop {
    /// The current keyboard mapping. Fetched fresh on each use: the user can
    /// switch layouts at any time.
    pub(super) fn fetch_keymap(&self) -> Result<Keymap> {
        let setup = self.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let count = max.saturating_sub(min).saturating_add(1);
        let reply = self.conn.get_keyboard_mapping(min, count)?.reply()?;
        Ok(Keymap::new(min, reply.keysyms_per_keycode, reply.keysyms))
    }

    fn fake(&self, event: u8, detail: u8, at: Option<Point>) -> Result<()> {
        let (x, y) = match at {
            Some(point) => (coordinate(point.x)?, coordinate(point.y)?),
            None => (0, 0),
        };
        // `check` waits for the server's verdict, so a refused event is an
        // error here instead of a silent no-op.
        self.conn
            .xtest_fake_input(event, detail, CURRENT_TIME, self.root, x, y, 0)?
            .check()?;
        Ok(())
    }

    fn keycode_event(&self, keycode: u8, press: Press) -> Result<()> {
        let event = match press {
            Press::Down => KEY_PRESS_EVENT,
            Press::Up => KEY_RELEASE_EVENT,
        };
        self.fake(event, keycode, None)
    }

    fn tap(&self, keycode: u8) -> Result<()> {
        self.keycode_event(keycode, Press::Down)?;
        self.keycode_event(keycode, Press::Up)
    }

    /// Maps `keysym` onto `keycode` at every level, or clears the keycode
    /// with `None`.
    fn remap(&self, keymap: &Keymap, keycode: u8, keysym: Option<Keysym>) -> Result<()> {
        let symbols = vec![keysym.map_or(0, |k| k.0); usize::from(keymap.per_keycode())];
        self.conn
            .change_keyboard_mapping(1, keycode, keymap.per_keycode(), &symbols)?
            .check()?;
        Ok(())
    }

    /// Gives back every borrowed keycode, after letting applications
    /// translate the presses that used them.
    fn release_borrowed(&self, keymap: &Keymap, borrowed: &mut HashMap<Keysym, u8>) -> Result<()> {
        if borrowed.is_empty() {
            return Ok(());
        }
        sleep(REMAP_SETTLE);
        let mut result = Ok(());
        for (_, keycode) in borrowed.drain() {
            result = result.and(self.remap(keymap, keycode, None));
        }
        result
    }
}

const fn button_number(button: MouseButton) -> u8 {
    // X11 core button numbers; 4–7 are the wheel.
    match button {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
        MouseButton::WheelUp => 4,
        MouseButton::WheelDown => 5,
        MouseButton::WheelLeft => 6,
        MouseButton::WheelRight => 7,
    }
}

impl InputSink for X11Desktop {
    fn move_pointer(&self, point: Point) -> Result<()> {
        // Detail 0: absolute coordinates on the root window.
        self.fake(MOTION_NOTIFY_EVENT, 0, Some(point))
    }

    fn button(&self, button: MouseButton, press: Press) -> Result<()> {
        let event = match press {
            Press::Down => BUTTON_PRESS_EVENT,
            Press::Up => BUTTON_RELEASE_EVENT,
        };
        self.fake(event, button_number(button), None)
    }

    fn key(&self, keysym: Keysym, press: Press) -> Result<()> {
        let keymap = self.fetch_keymap()?;
        let mut state = self.keyboard();
        // A key pressed through a borrowed keycode is released through the
        // same one, even if the mapping changed in between.
        if let Some(&keycode) = state.held_borrowed.get(&keysym) {
            let result = self.keycode_event(keycode, press);
            if press == Press::Up {
                state.held_borrowed.remove(&keysym);
                sleep(REMAP_SETTLE);
                return result.and(self.remap(&keymap, keycode, None));
            }
            return result;
        }
        // Shortcuts name the key, not the character: `ctrl+plus` presses the
        // key that has `+` on it, without adding Shift.
        if let Some((keycode, _)) = keymap.find(keysym) {
            return self.keycode_event(keycode, press);
        }
        if press == Press::Up {
            // Never pressed through us: nothing to release.
            return Ok(());
        }
        let keycode = keymap
            .spare_keycodes()
            .into_iter()
            .find(|keycode| !state.held_borrowed.values().any(|held| held == keycode))
            .ok_or_else(|| Error::invalid(format!("no key produces keysym {keysym}")))?;
        self.remap(&keymap, keycode, Some(keysym))?;
        sleep(REMAP_SETTLE);
        state.held_borrowed.insert(keysym, keycode);
        self.keycode_event(keycode, Press::Down)
    }

    fn type_text(&self, text: &str) -> Result<()> {
        let keysyms: Vec<Keysym> = text
            .chars()
            .map(|character| {
                Keysym::for_char(character).ok_or_else(|| {
                    Error::invalid(format!(
                        "cannot type control character {character:?}; only newline and tab"
                    ))
                })
            })
            .collect::<Result<_>>()?;
        let keymap = self.fetch_keymap()?;
        let shift = keymap.find(Keysym::SHIFT).map(|(keycode, _)| keycode);
        let state = self.keyboard();
        let mut spare: Vec<u8> = keymap
            .spare_keycodes()
            .into_iter()
            .filter(|keycode| !state.held_borrowed.values().any(|held| held == keycode))
            .collect();
        let mut borrowed: HashMap<Keysym, u8> = HashMap::new();
        let typed = || -> Result<()> {
            for keysym in keysyms {
                match (keymap.find(keysym), shift) {
                    (Some((keycode, Level::Base)), _) => self.tap(keycode)?,
                    (Some((keycode, Level::Shifted)), Some(shift)) => {
                        self.keycode_event(shift, Press::Down)?;
                        let tapped = self.tap(keycode);
                        self.keycode_event(shift, Press::Up)?;
                        tapped?;
                    }
                    _ => {
                        let keycode = if let Some(&keycode) = borrowed.get(&keysym) {
                            keycode
                        } else {
                            if spare.is_empty() {
                                // Every free keycode is in use: give
                                // them back and start borrowing again.
                                spare.extend(borrowed.values());
                                self.release_borrowed(&keymap, &mut borrowed)?;
                            }
                            let keycode = spare.pop().ok_or_else(|| {
                                Error::Unsupported(
                                    "the keyboard has no free keycode for characters \
                                     outside the layout"
                                        .into(),
                                )
                            })?;
                            self.remap(&keymap, keycode, Some(keysym))?;
                            sleep(REMAP_SETTLE);
                            borrowed.insert(keysym, keycode);
                            keycode
                        };
                        self.tap(keycode)?;
                    }
                }
                sleep(SETTLE);
            }
            Ok(())
        };
        let result = typed();
        result.and(self.release_borrowed(&keymap, &mut borrowed))
    }

    fn settle(&self) {
        // Errors surface on the next request; flushing here only makes sure
        // what was sent is on its way before the pause.
        let _ = self.conn.flush();
        sleep(SETTLE);
    }
}
