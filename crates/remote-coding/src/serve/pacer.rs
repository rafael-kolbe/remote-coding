//! How long to wait before capturing the screen again: fast while it
//! changes, slow while it is still, and never faster than the work takes.

use std::time::Duration;

/// Wait between captures while the screen changes: about 30 frames per
/// second, smooth enough for scrolling and typing. A slower PC or a bigger
/// screen gets fewer, by the rule in [`Pacer::next_wait`].
pub(crate) const FAST: Duration = Duration::from_millis(33);

/// Wait between captures of a still screen: 2 per second, enough to notice
/// a change quickly without burning CPU on an idle desktop.
pub(crate) const SLOW: Duration = Duration::from_millis(500);

/// Unchanged captures in a row before slowing down (one second at `FAST`).
const IDLE_AFTER: u32 = 30;

/// Paces the capture loop of one connection.
#[derive(Debug, Default)]
pub(crate) struct Pacer {
    unchanged: u32,
}

impl Pacer {
    /// The wait before the next capture, after one that took `spent` and
    /// did or did not find the screen `changed`.
    pub(crate) fn next_wait(&mut self, changed: bool, spent: Duration) -> Duration {
        self.unchanged = if changed {
            0
        } else {
            self.unchanged.saturating_add(1)
        };
        let period = if self.unchanged >= IDLE_AFTER {
            SLOW
        } else {
            FAST
        };
        // Capturing and encoding taking longer than the period (a 4K
        // screen, a slow CPU): rest as long again, so the loop uses at most
        // half the time instead of all of it.
        period.checked_sub(spent).unwrap_or_else(|| spent.min(SLOW))
    }

    /// Back to the fast pace, for when the client asks for something new.
    pub(crate) fn wake(&mut self) {
        self.unchanged = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTHING: Duration = Duration::ZERO;

    #[test]
    fn keeps_the_period_including_the_work() {
        let mut pacer = Pacer::default();
        let work = FAST / 3;
        assert_eq!(pacer.next_wait(true, work), FAST.saturating_sub(work));
    }

    #[test]
    fn slows_down_on_a_still_screen_and_speeds_up_on_change() {
        let mut pacer = Pacer::default();
        for _ in 0..IDLE_AFTER - 1 {
            assert_eq!(pacer.next_wait(false, NOTHING), FAST);
        }
        assert_eq!(pacer.next_wait(false, NOTHING), SLOW);
        assert_eq!(pacer.next_wait(true, NOTHING), FAST);
        for _ in 0..IDLE_AFTER {
            pacer.next_wait(false, NOTHING);
        }
        pacer.wake();
        assert_eq!(pacer.next_wait(false, NOTHING), FAST);
    }

    #[test]
    fn slow_work_gets_as_much_rest_up_to_the_slow_period() {
        let mut pacer = Pacer::default();
        assert_eq!(
            pacer.next_wait(true, Duration::from_millis(150)),
            Duration::from_millis(150)
        );
        assert_eq!(pacer.next_wait(true, Duration::from_secs(2)), SLOW);
    }
}
