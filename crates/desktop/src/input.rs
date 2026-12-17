//! Mouse and keyboard: the primitives an implementation provides
//! ([`InputSink`]) and the gestures built from them (click, drag, scroll,
//! key combination), written once here for every implementation.

use crate::{KeyCombo, Keysym, Point, Result};

/// Whether a button or key goes down or comes up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// Pressed.
    Down,
    /// Released.
    Up,
}

/// A mouse button, including the wheel "buttons" X11 uses for scrolling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    /// Primary button.
    Left,
    /// Wheel press.
    Middle,
    /// Secondary button (context menus).
    Right,
    /// One notch of the wheel up.
    WheelUp,
    /// One notch of the wheel down.
    WheelDown,
    /// One notch of horizontal scroll to the left.
    WheelLeft,
    /// One notch of horizontal scroll to the right.
    WheelRight,
}

/// Which way to scroll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    /// Towards the top of the content.
    Up,
    /// Towards the bottom of the content.
    Down,
    /// Towards the left of the content.
    Left,
    /// Towards the right of the content.
    Right,
}

impl ScrollDirection {
    const fn button(self) -> MouseButton {
        match self {
            Self::Up => MouseButton::WheelUp,
            Self::Down => MouseButton::WheelDown,
            Self::Left => MouseButton::WheelLeft,
            Self::Right => MouseButton::WheelRight,
        }
    }
}

/// Synthetic mouse and keyboard input on the desktop.
pub trait InputSink: Send + Sync {
    /// Moves the pointer to `point`.
    ///
    /// # Errors
    ///
    /// When the input cannot be delivered.
    fn move_pointer(&self, point: Point) -> Result<()>;

    /// Presses or releases `button` where the pointer is.
    ///
    /// # Errors
    ///
    /// When the input cannot be delivered.
    fn button(&self, button: MouseButton, press: Press) -> Result<()>;

    /// Presses or releases the key that produces `keysym`.
    ///
    /// # Errors
    ///
    /// When the input cannot be delivered or no key can produce `keysym`.
    fn key(&self, keysym: Keysym, press: Press) -> Result<()>;

    /// Types `text` as if from the keyboard, whatever the layout: characters
    /// the layout lacks are typed anyway.
    ///
    /// # Errors
    ///
    /// When the input cannot be delivered, or `text` has a control character
    /// other than newline and tab.
    fn type_text(&self, text: &str) -> Result<()>;

    /// Gives the desktop time to see the input so far before more comes.
    /// Applications drop or merge events that arrive all at once (a drag
    /// with no motion in between, a double click read as one); the default
    /// does nothing, for implementations that are not real desktops.
    fn settle(&self) {}
}

/// Clicks `button` at `point`, `count` times (2 for a double click).
///
/// # Errors
///
/// When the input cannot be delivered.
pub fn click(sink: &dyn InputSink, point: Point, button: MouseButton, count: u8) -> Result<()> {
    sink.move_pointer(point)?;
    sink.settle();
    for _ in 0..count {
        sink.button(button, Press::Down)?;
        sink.button(button, Press::Up)?;
    }
    Ok(())
}

/// Drags with `button` held from `from` to `to`, moving through `steps`
/// intermediate points: many applications start a drag only after they see
/// motion with the button down.
///
/// # Errors
///
/// When the input cannot be delivered. The button is released even then, so
/// a failed drag does not leave it stuck down.
pub fn drag(sink: &dyn InputSink, from: Point, to: Point, button: MouseButton) -> Result<()> {
    const STEPS: i32 = 10;
    sink.move_pointer(from)?;
    sink.settle();
    sink.button(button, Press::Down)?;
    sink.settle();
    let moved = (1..=STEPS).try_for_each(|step| {
        let x = from.x + (to.x - from.x) * step / STEPS;
        let y = from.y + (to.y - from.y) * step / STEPS;
        sink.move_pointer(Point::new(x, y))?;
        sink.settle();
        Ok(())
    });
    let released = sink.button(button, Press::Up);
    moved.and(released)
}

/// Scrolls `notches` wheel steps in `direction` with the pointer at `point`.
///
/// # Errors
///
/// When the input cannot be delivered.
pub fn scroll(
    sink: &dyn InputSink,
    point: Point,
    direction: ScrollDirection,
    notches: u8,
) -> Result<()> {
    sink.move_pointer(point)?;
    sink.settle();
    for _ in 0..notches {
        sink.button(direction.button(), Press::Down)?;
        sink.button(direction.button(), Press::Up)?;
    }
    Ok(())
}

/// Presses the modifiers of `combo` in order, taps its key, and releases the
/// modifiers in reverse order.
///
/// # Errors
///
/// When the input cannot be delivered. Every modifier pressed so far is
/// released even then: a stuck Ctrl would turn the user's next keystrokes
/// into shortcuts.
pub fn press_combo(sink: &dyn InputSink, combo: &KeyCombo) -> Result<()> {
    let mut held = Vec::with_capacity(combo.modifiers().len());
    let mut result = Ok(());
    for modifier in combo.modifiers() {
        result = sink.key(modifier.keysym(), Press::Down);
        if result.is_err() {
            break;
        }
        held.push(modifier.keysym());
    }
    if result.is_ok() {
        result = sink
            .key(combo.key(), Press::Down)
            .and_then(|()| sink.key(combo.key(), Press::Up));
    }
    for keysym in held.into_iter().rev() {
        let released = sink.key(keysym, Press::Up);
        result = result.and(released);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{FakeDesktop, InputEvent};
    use crate::{Rect, Size};

    fn desktop() -> FakeDesktop {
        FakeDesktop::new(Rect::new(Point::new(0, 0), Size::new(800, 600).unwrap()))
    }

    #[test]
    fn double_click_moves_then_presses_twice() {
        let desktop = desktop();
        click(&desktop, Point::new(5, 6), MouseButton::Left, 2).unwrap();
        assert_eq!(
            desktop.events(),
            [
                InputEvent::Move(Point::new(5, 6)),
                InputEvent::Button(MouseButton::Left, Press::Down),
                InputEvent::Button(MouseButton::Left, Press::Up),
                InputEvent::Button(MouseButton::Left, Press::Down),
                InputEvent::Button(MouseButton::Left, Press::Up),
            ]
        );
    }

    #[test]
    fn drag_moves_with_the_button_down_and_ends_on_target() {
        let desktop = desktop();
        drag(
            &desktop,
            Point::new(0, 0),
            Point::new(100, 50),
            MouseButton::Left,
        )
        .unwrap();
        let events = desktop.events();
        assert_eq!(events[0], InputEvent::Move(Point::new(0, 0)));
        assert_eq!(
            events[1],
            InputEvent::Button(MouseButton::Left, Press::Down)
        );
        assert_eq!(
            events[events.len() - 2],
            InputEvent::Move(Point::new(100, 50))
        );
        assert_eq!(
            events[events.len() - 1],
            InputEvent::Button(MouseButton::Left, Press::Up)
        );
        let moves = events
            .iter()
            .filter(|e| matches!(e, InputEvent::Move(_)))
            .count();
        assert!(moves > 2, "a drag needs motion between press and release");
    }

    #[test]
    fn drag_releases_the_button_when_a_move_fails() {
        let desktop = desktop();
        desktop.fail_moves_after(2);
        assert!(
            drag(
                &desktop,
                Point::new(0, 0),
                Point::new(10, 10),
                MouseButton::Left
            )
            .is_err()
        );
        assert_eq!(
            desktop.events().last(),
            Some(&InputEvent::Button(MouseButton::Left, Press::Up))
        );
    }

    #[test]
    fn scroll_uses_the_wheel_buttons() {
        let desktop = desktop();
        scroll(&desktop, Point::new(1, 1), ScrollDirection::Down, 2).unwrap();
        let downs = desktop
            .events()
            .iter()
            .filter(|e| **e == InputEvent::Button(MouseButton::WheelDown, Press::Down))
            .count();
        assert_eq!(downs, 2);
    }

    #[test]
    fn combo_releases_modifiers_in_reverse_order() {
        let desktop = desktop();
        press_combo(&desktop, &KeyCombo::parse("ctrl+shift+t").unwrap()).unwrap();
        let t = Keysym(0x74);
        assert_eq!(
            desktop.events(),
            [
                InputEvent::Key(Keysym::CONTROL, Press::Down),
                InputEvent::Key(Keysym::SHIFT, Press::Down),
                InputEvent::Key(t, Press::Down),
                InputEvent::Key(t, Press::Up),
                InputEvent::Key(Keysym::SHIFT, Press::Up),
                InputEvent::Key(Keysym::CONTROL, Press::Up),
            ]
        );
    }

    #[test]
    fn combo_releases_held_modifiers_when_the_key_fails() {
        let desktop = desktop();
        desktop.reject_keysym(Keysym(0x74));
        assert!(press_combo(&desktop, &KeyCombo::parse("ctrl+t").unwrap()).is_err());
        assert_eq!(
            desktop.events().last(),
            Some(&InputEvent::Key(Keysym::CONTROL, Press::Up))
        );
    }
}
