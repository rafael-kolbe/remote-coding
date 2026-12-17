//! Direct control from the phone: input messages applied to the desktop.
//!
//! Coordinates arrive in screen pixels (the PWA maps touches with the
//! [`View`](protocol::ServerMessage::View) it was sent); they are checked
//! against the screen as it is now, so a stale view cannot send input off
//! the desktop.

use desktop::{InputSink, KeyCombo, MouseButton, Point, ScreenSource, input};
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
pub(crate) fn describe(message: &ClientMessage) -> serde_json::Value {
    use serde_json::json;
    match message {
        ClientMessage::Configure { .. } => json!({ "kind": "configure" }),
        ClientMessage::Move { x, y } => json!({ "kind": "move", "x": x, "y": y }),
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_text_is_described_by_its_length_only() {
        let described = describe(&ClientMessage::Text {
            text: "hunter2 é".into(),
        });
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
        });
        assert_eq!(
            described,
            serde_json::json!({ "kind": "click", "x": 10, "y": 20, "button": "right", "count": 1 })
        );
        let key = describe(&ClientMessage::Key {
            keys: "ctrl+c".into(),
        });
        assert_eq!(key["keys"], "ctrl+c");
    }
}
