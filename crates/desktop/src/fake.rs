//! An in-memory desktop for tests: screens of any size, windows that can be
//! listed, focused and closed, a clipboard, and a record of every input
//! event and launch.
//!
//! The screen's pixels encode their own coordinates (see
//! [`FakeDesktop::pixel_at`]), so a test can tell from a captured image
//! exactly which part of the screen it shows: the way to catch scaling and
//! offset bugs.

use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::{
    Clipboard, Error, Frame, InputSink, Keysym, LaunchTarget, Launcher, Monitor, MouseButton,
    Point, Rect, Result, ScreenSource, WindowId, WindowInfo, WindowManager, input::Press,
};

/// Something that happened to the fake desktop's mouse or keyboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    /// The pointer moved.
    Move(Point),
    /// A mouse button went down or up.
    Button(MouseButton, Press),
    /// A key went down or up.
    Key(Keysym, Press),
    /// Text was typed.
    Text(String),
}

/// A desktop that lives in memory. Every method takes `&self`, like the real
/// one, so it can be shared behind an `Arc` with the code under test.
#[derive(Debug)]
pub struct FakeDesktop {
    monitors: Vec<Monitor>,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    events: Vec<InputEvent>,
    windows: Vec<WindowInfo>,
    launches: Vec<LaunchTarget>,
    /// Moves still allowed before every move fails; `None` for no limit.
    moves_left: Option<usize>,
    rejected_keysym: Option<Keysym>,
    clipboard: Option<String>,
    clipboard_fails: bool,
    /// Bumped by [`FakeDesktop::change_screen`]; mixed into the pixels.
    generation: u8,
}

impl FakeDesktop {
    /// A desktop with one monitor covering `area`.
    #[must_use]
    pub fn new(area: Rect) -> Self {
        Self::with_monitors(vec![Monitor {
            name: "FAKE-1".into(),
            area,
            primary: true,
        }])
    }

    /// A desktop with these monitors, primary first.
    #[must_use]
    pub fn with_monitors(monitors: Vec<Monitor>) -> Self {
        Self {
            monitors,
            state: Mutex::default(),
        }
    }

    /// The colour of screen pixel `point`: red and green are `x` and `y`
    /// modulo 256, blue counts which 256-pixel tile it is in. Two pixels of
    /// the same 4096x4096 area never share a colour.
    #[must_use]
    pub fn pixel_at(point: Point) -> [u8; 3] {
        let tile = |c: i32| c.rem_euclid(4096) / 256;
        let low = |c: i32| u8::try_from(c.rem_euclid(256)).unwrap_or(0);
        let blue = u8::try_from(tile(point.x) + 16 * tile(point.y)).unwrap_or(0);
        [low(point.x), low(point.y), blue]
    }

    /// Changes every pixel of the screen, as if something moved on it, so
    /// the next capture differs from the last. Captures after a change no
    /// longer match [`FakeDesktop::pixel_at`] in blue.
    pub fn change_screen(&self) {
        let mut state = self.lock();
        state.generation = state.generation.wrapping_add(1);
    }

    /// Adds a window to the list.
    pub fn add_window(&self, window: WindowInfo) {
        self.lock().windows.push(window);
    }

    /// Every input event so far, oldest first.
    #[must_use]
    pub fn events(&self) -> Vec<InputEvent> {
        self.lock().events.clone()
    }

    /// Every target launched so far, oldest first.
    #[must_use]
    pub fn launches(&self) -> Vec<LaunchTarget> {
        self.lock().launches.clone()
    }

    /// Makes every pointer move after the next `count` fail, to test that
    /// gestures clean up after errors.
    pub fn fail_moves_after(&self, count: usize) {
        self.lock().moves_left = Some(count);
    }

    /// Makes pressing `keysym` fail, as a key no layout can produce would.
    pub fn reject_keysym(&self, keysym: Keysym) {
        self.lock().rejected_keysym = Some(keysym);
    }

    /// What the clipboard holds; `None` until something is put there.
    #[must_use]
    pub fn clipboard(&self) -> Option<String> {
        self.lock().clipboard.clone()
    }

    /// Makes taking the clipboard fail, as when the X connection broke.
    pub fn fail_clipboard(&self) {
        self.lock().clipboard_fails = true;
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A test that panicked while holding the lock already failed; the
        // state is still worth reading for the rest of it.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn window_mut(state: &mut State, id: WindowId) -> Result<&mut WindowInfo> {
        state
            .windows
            .iter_mut()
            .find(|window| window.id == id)
            .ok_or_else(|| Error::invalid(format!("no window {id}")))
    }
}

impl ScreenSource for FakeDesktop {
    fn bounds(&self) -> Result<Rect> {
        let mut monitors = self.monitors.iter().map(|monitor| monitor.area);
        let first = monitors
            .next()
            .ok_or_else(|| Error::Unsupported("the fake desktop has no monitors".into()))?;
        // The bounding box of all monitors; the fakes in tests start at the
        // origin and do not overlap, which is all the tests need.
        let (right, bottom) = monitors.fold(
            (
                i64::from(first.origin.x) + i64::from(first.size.width()),
                i64::from(first.origin.y) + i64::from(first.size.height()),
            ),
            |(right, bottom), area| {
                (
                    right.max(i64::from(area.origin.x) + i64::from(area.size.width())),
                    bottom.max(i64::from(area.origin.y) + i64::from(area.size.height())),
                )
            },
        );
        let width = u32::try_from(right - i64::from(first.origin.x)).unwrap_or(u32::MAX);
        let height = u32::try_from(bottom - i64::from(first.origin.y)).unwrap_or(u32::MAX);
        Ok(Rect::new(first.origin, crate::Size::new(width, height)?))
    }

    fn monitors(&self) -> Result<Vec<Monitor>> {
        Ok(self.monitors.clone())
    }

    fn capture(&self, area: Rect) -> Result<Frame> {
        if area.intersection(self.bounds()?) != Some(area) {
            return Err(Error::invalid(format!("{area} is not inside the screen")));
        }
        let (x0, y0) = (area.origin.x, area.origin.y);
        let generation = self.lock().generation;
        Ok(Frame::from_fn(area.size, |x, y| {
            let dx = i32::try_from(x).unwrap_or(i32::MAX);
            let dy = i32::try_from(y).unwrap_or(i32::MAX);
            let [red, green, blue] =
                Self::pixel_at(Point::new(x0.saturating_add(dx), y0.saturating_add(dy)));
            [red, green, blue ^ generation]
        }))
    }
}

impl InputSink for FakeDesktop {
    fn move_pointer(&self, point: Point) -> Result<()> {
        let mut state = self.lock();
        if let Some(left) = state.moves_left.as_mut() {
            if *left == 0 {
                return Err(Error::X11("fake move failure".into()));
            }
            *left -= 1;
        }
        state.events.push(InputEvent::Move(point));
        Ok(())
    }

    fn button(&self, button: MouseButton, press: Press) -> Result<()> {
        self.lock().events.push(InputEvent::Button(button, press));
        Ok(())
    }

    fn key(&self, keysym: Keysym, press: Press) -> Result<()> {
        let mut state = self.lock();
        if state.rejected_keysym == Some(keysym) && press == Press::Down {
            return Err(Error::invalid(format!("no key produces keysym {keysym}")));
        }
        state.events.push(InputEvent::Key(keysym, press));
        Ok(())
    }

    fn type_text(&self, text: &str) -> Result<()> {
        if let Some(bad) = text.chars().find(|c| Keysym::for_char(*c).is_none()) {
            return Err(Error::invalid(format!(
                "cannot type control character {bad:?}"
            )));
        }
        self.lock().events.push(InputEvent::Text(text.to_owned()));
        Ok(())
    }
}

impl Clipboard for FakeDesktop {
    fn set_text(&self, text: &str) -> Result<()> {
        let mut state = self.lock();
        if state.clipboard_fails {
            return Err(Error::X11("fake clipboard failure".into()));
        }
        state.clipboard = Some(text.to_owned());
        Ok(())
    }
}

impl WindowManager for FakeDesktop {
    fn list_windows(&self) -> Result<Vec<WindowInfo>> {
        Ok(self.lock().windows.clone())
    }

    fn activate(&self, id: WindowId) -> Result<()> {
        let mut state = self.lock();
        Self::window_mut(&mut state, id)?;
        for window in &mut state.windows {
            window.active = window.id == id;
            if window.active {
                window.minimized = false;
            }
        }
        Ok(())
    }

    fn close(&self, id: WindowId) -> Result<()> {
        let mut state = self.lock();
        Self::window_mut(&mut state, id)?;
        state.windows.retain(|window| window.id != id);
        Ok(())
    }
}

impl Launcher for FakeDesktop {
    fn launch(&self, target: &LaunchTarget) -> Result<()> {
        self.lock().launches.push(target.clone());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Size;

    #[test]
    fn captured_pixels_tell_where_they_came_from() {
        let desktop = FakeDesktop::new(Rect::new(Point::new(0, 0), Size::new(1920, 1080).unwrap()));
        let area = Rect::new(Point::new(300, 700), Size::new(10, 10).unwrap());
        let frame = desktop.capture(area).unwrap();
        assert_eq!(
            frame.pixel(0, 0),
            Some(FakeDesktop::pixel_at(Point::new(300, 700)))
        );
        assert_eq!(
            frame.pixel(9, 9),
            Some(FakeDesktop::pixel_at(Point::new(309, 709)))
        );
        assert_ne!(
            FakeDesktop::pixel_at(Point::new(300, 700)),
            FakeDesktop::pixel_at(Point::new(44, 188)),
        );
    }

    #[test]
    fn changing_the_screen_changes_the_capture() {
        let desktop = FakeDesktop::new(Rect::new(Point::new(0, 0), Size::new(20, 20).unwrap()));
        let area = desktop.bounds().unwrap();
        let before = desktop.capture(area).unwrap();
        assert_eq!(desktop.capture(area).unwrap(), before);
        desktop.change_screen();
        assert_ne!(desktop.capture(area).unwrap(), before);
    }

    #[test]
    fn capture_refuses_areas_off_the_screen() {
        let desktop = FakeDesktop::new(Rect::new(Point::new(0, 0), Size::new(100, 100).unwrap()));
        let area = Rect::new(Point::new(95, 0), Size::new(10, 10).unwrap());
        assert!(desktop.capture(area).is_err());
    }

    #[test]
    fn bounds_cover_every_monitor() {
        let monitor = |name: &str, x, width, height| Monitor {
            name: name.into(),
            area: Rect::new(Point::new(x, 0), Size::new(width, height).unwrap()),
            primary: x == 0,
        };
        let desktop = FakeDesktop::with_monitors(vec![
            monitor("A", 0, 1920, 1080),
            monitor("B", 1920, 1280, 1024),
        ]);
        assert_eq!(
            desktop.bounds().unwrap(),
            Rect::new(Point::new(0, 0), Size::new(3200, 1080).unwrap())
        );
    }
}
