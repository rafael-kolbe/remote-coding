//! Direct control from the phone: input messages applied to the desktop.
//!
//! Coordinates arrive in screen pixels (the PWA maps touches with the
//! [`View`](protocol::ServerMessage::View) it was sent); they are checked
//! against the screen as it is now, so a stale view cannot send input off
//! the desktop.

use desktop::{
    InputSink, KeyCombo, MouseButton, Point, ScreenSource,
    input::{self, Press},
};
use protocol::{Button, ClientMessage, Direction, MAX_TEXT_CHARS};

/// Applies one input message. Blocking: run it off the async threads.
/// `Configure` is not input and is refused here; the connection handles it.
///
/// # Errors
///
/// A message for the phone when the input is out of range or the desktop
/// refuses it.
pub(crate) fn apply(
    screen: &dyn ScreenSource,
    sink: &dyn InputSink,
    message: ClientMessage,
) -> Result<(), String> {
    let on_screen = |x: i32, y: i32| -> Result<Point, String> {
        let point = Point::new(x, y);
        let bounds = screen.bounds().map_err(|e| e.to_string())?;
        if bounds.contains(point) {
            Ok(point)
        } else {
            Err(format!("{point} is off the screen ({bounds})"))
        }
    };
    let result = match message {
        ClientMessage::Configure { .. } => return Err("configure is not input".into()),
        ClientMessage::Chat { .. } => return Err("chat is not input".into()),
        ClientMessage::Move { x, y } => sink.move_pointer(on_screen(x, y)?),
        ClientMessage::Click {
            x,
            y,
            button,
            count,
        } => {
            if !(1..=3).contains(&count) {
                return Err("a click counts 1 to 3".into());
            }
            input::click(sink, on_screen(x, y)?, mouse_button(button), count)
        }
        ClientMessage::Press { x, y, button } => {
            let point = on_screen(x, y)?;
            sink.move_pointer(point)
                .and_then(|()| sink.button(mouse_button(button), Press::Down))
        }
        ClientMessage::Release { x, y, button } => {
            let point = on_screen(x, y)?;
            // Let go even if the move fails: a button must not stay down.
            let moved = sink.move_pointer(point);
            sink.button(mouse_button(button), Press::Up).and(moved)
        }
        ClientMessage::Scroll {
            x,
            y,
            direction,
            amount,
        } => {
            if !(1..=30).contains(&amount) {
                return Err("scroll 1 to 30 notches".into());
            }
            input::scroll(sink, on_screen(x, y)?, scroll_direction(direction), amount)
        }
        ClientMessage::Key { keys } => {
            let combo = KeyCombo::parse(&keys).map_err(|e| e.to_string())?;
            input::press_combo(sink, &combo)
        }
        ClientMessage::Text { text } => {
            if text.chars().count() > MAX_TEXT_CHARS {
                return Err(format!("text longer than {MAX_TEXT_CHARS} characters"));
            }
            sink.type_text(&text)
        }
    };
    result.map_err(|error| error.to_string())
}

/// Mouse buttons a connection pressed and has not released yet. The
/// connection lets go of them when it ends or loses control, so a dropped
/// drag (phone locked, network gone) never leaves a button down on the PC.
#[derive(Debug, Default)]
pub(crate) struct Held(Vec<Button>);

impl Held {
    /// What `message` would change once applied: a button and whether it
    /// ends up down.
    pub(crate) const fn change(message: &ClientMessage) -> Option<(Button, bool)> {
        match message {
            ClientMessage::Press { button, .. } => Some((*button, true)),
            ClientMessage::Release { button, .. } => Some((*button, false)),
            _ => None,
        }
    }

    /// Records a change that was applied.
    pub(crate) fn record(&mut self, (button, down): (Button, bool)) {
        self.0.retain(|held| *held != button);
        if down {
            self.0.push(button);
        }
    }

    /// The buttons still down, forgetting them.
    pub(crate) fn take(&mut self) -> Vec<Button> {
        std::mem::take(&mut self.0)
    }
}

/// Lets go of `buttons` where the pointer is.
///
/// # Errors
///
/// The first failure; every button is still tried.
pub(crate) fn release(sink: &dyn InputSink, buttons: &[Button]) -> Result<(), String> {
    let mut result = Ok(());
    for button in buttons {
        if let Err(error) = sink.button(mouse_button(*button), Press::Up)
            && result.is_ok()
        {
            result = Err(error.to_string());
        }
    }
    result
}

const fn mouse_button(button: Button) -> MouseButton {
    match button {
        Button::Left => MouseButton::Left,
        Button::Middle => MouseButton::Middle,
        Button::Right => MouseButton::Right,
    }
}

const fn scroll_direction(direction: Direction) -> input::ScrollDirection {
    match direction {
        Direction::Up => input::ScrollDirection::Up,
        Direction::Down => input::ScrollDirection::Down,
        Direction::Left => input::ScrollDirection::Left,
        Direction::Right => input::ScrollDirection::Right,
    }
}

/// What the audit log keeps of an input message: what kind, and where. Of
/// typed text only its length: the PC's passwords are typed this way too.
/// Nothing of a move: a drag sends one per frame, and its press and release
/// already say where it went.
pub(crate) fn describe(message: &ClientMessage) -> Option<serde_json::Value> {
    use serde_json::json;
    Some(match message {
        ClientMessage::Configure { .. } => json!({ "kind": "configure" }),
        // Recorded as "chat" (see chat::describe).
        ClientMessage::Move { .. } | ClientMessage::Chat { .. } => return None,
        ClientMessage::Press { x, y, button } => {
            json!({ "kind": "press", "x": x, "y": y, "button": button })
        }
        ClientMessage::Release { x, y, button } => {
            json!({ "kind": "release", "x": x, "y": y, "button": button })
        }
        ClientMessage::Click {
            x,
            y,
            button,
            count,
        } => json!({ "kind": "click", "x": x, "y": y, "button": button, "count": count }),
        ClientMessage::Scroll {
            x,
            y,
            direction,
            amount,
        } => json!({ "kind": "scroll", "x": x, "y": y, "direction": direction, "amount": amount }),
        ClientMessage::Key { keys } => json!({ "kind": "key", "keys": keys }),
        ClientMessage::Text { text } => json!({ "kind": "text", "chars": text.chars().count() }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_text_is_described_by_its_length_only() {
        let described = describe(&ClientMessage::Text {
            text: "hunter2 é".into(),
        })
        .unwrap();
        assert_eq!(described, serde_json::json!({ "kind": "text", "chars": 9 }));
        assert!(!described.to_string().contains("hunter2"));
    }

    #[test]
    fn pointer_input_keeps_kind_and_place() {
        let described = describe(&ClientMessage::Click {
            x: 10,
            y: 20,
            button: Button::Right,
            count: 1,
        })
        .unwrap();
        assert_eq!(
            described,
            serde_json::json!({ "kind": "click", "x": 10, "y": 20, "button": "right", "count": 1 })
        );
        let key = describe(&ClientMessage::Key {
            keys: "ctrl+c".into(),
        })
        .unwrap();
        assert_eq!(key["keys"], "ctrl+c");
    }

    #[test]
    fn a_drag_is_audited_by_its_ends_not_its_moves() {
        assert_eq!(describe(&ClientMessage::Move { x: 1, y: 2 }), None);
        let press = describe(&ClientMessage::Press {
            x: 1,
            y: 2,
            button: Button::Left,
        })
        .unwrap();
        assert_eq!(press["kind"], "press");
        assert_eq!(press["button"], "left");
    }

    #[test]
    fn held_buttons_follow_presses_and_releases() {
        let mut held = Held::default();
        let press = ClientMessage::Press {
            x: 0,
            y: 0,
            button: Button::Left,
        };
        let release = ClientMessage::Release {
            x: 0,
            y: 0,
            button: Button::Left,
        };
        assert_eq!(Held::change(&ClientMessage::Move { x: 0, y: 0 }), None);
        held.record(Held::change(&press).unwrap());
        held.record(Held::change(&press).unwrap());
        assert_eq!(held.take(), [Button::Left], "pressed twice, held once");
        assert_eq!(held.take(), []);
        held.record(Held::change(&press).unwrap());
        held.record(Held::change(&release).unwrap());
        assert_eq!(held.take(), []);
    }
}
