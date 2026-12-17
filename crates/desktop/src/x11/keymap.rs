//! The core X keyboard mapping: which physical key (keycode) produces which
//! keysym, and which keycodes are free to borrow.
//!
//! Plain data with no connection, so the lookup rules are unit-tested
//! without an X server.

use crate::Keysym;

/// How a keysym is reached on a keycode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Level {
    /// Pressing the key alone.
    Base,
    /// Pressing it with Shift.
    Shifted,
}

/// A snapshot of the mapping, as `GetKeyboardMapping` returns it: for each
/// keycode from `min_keycode`, `per_keycode` keysyms (index 0 unshifted,
/// index 1 shifted, the rest for other groups and levels).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Keymap {
    min_keycode: u8,
    per_keycode: u8,
    keysyms: Vec<u32>,
}

/// `NoSymbol`: the keycode position produces nothing.
const NO_SYMBOL: u32 = 0;

impl Keymap {
    pub(super) fn new(min_keycode: u8, per_keycode: u8, keysyms: Vec<u32>) -> Self {
        Self {
            min_keycode,
            per_keycode: per_keycode.max(1),
            keysyms,
        }
    }

    /// Keysyms per keycode, what `ChangeKeyboardMapping` expects back.
    pub(super) const fn per_keycode(&self) -> u8 {
        self.per_keycode
    }

    /// Each keycode with its keysyms.
    fn keycodes(&self) -> impl Iterator<Item = (u8, &[u32])> {
        self.keysyms
            .chunks_exact(usize::from(self.per_keycode))
            .zip(self.min_keycode..=u8::MAX)
            .map(|(syms, keycode)| (keycode, syms))
    }

    /// The keycode and level that produce `keysym` in the first group, the
    /// unshifted level preferred. `None` when the layout cannot produce it
    /// without `AltGr` or another group: those are typed through a borrowed
    /// keycode instead, which works for any keysym.
    pub(super) fn find(&self, keysym: Keysym) -> Option<(u8, Level)> {
        let at = |index: usize| {
            self.keycodes()
                .find(|(_, syms)| syms.get(index) == Some(&keysym.0))
                .map(|(keycode, _)| keycode)
        };
        if let Some(keycode) = at(0) {
            return Some((keycode, Level::Base));
        }
        if let Some(keycode) = at(1) {
            return Some((keycode, Level::Shifted));
        }
        // A letter key may list only its lowercase keysym; Shift then gives
        // the uppercase one (X11 protocol, "Keyboards").
        let character = char::from_u32(keysym.0).filter(char::is_ascii_uppercase)?;
        let lower = u32::from(character.to_ascii_lowercase());
        self.keycodes()
            .find(|(_, syms)| {
                syms.first() == Some(&lower) && syms.get(1).is_none_or(|s| *s == NO_SYMBOL)
            })
            .map(|(keycode, _)| (keycode, Level::Shifted))
    }

    /// Keycodes that produce nothing at any level, highest first: borrowing
    /// one for an unusual character cannot change what a real key types.
    pub(super) fn spare_keycodes(&self) -> Vec<u8> {
        let mut spare: Vec<u8> = self
            .keycodes()
            .filter(|(_, syms)| syms.iter().all(|s| *s == NO_SYMBOL))
            .map(|(keycode, _)| keycode)
            .collect();
        spare.reverse();
        spare
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keycodes 8..=12 with two keysyms each: `a A`, `1 !`, `= +`, nothing,
    /// `b` alone.
    fn keymap() -> Keymap {
        Keymap::new(
            8,
            2,
            vec![0x61, 0x41, 0x31, 0x21, 0x3d, 0x2b, 0, 0, 0x62, 0],
        )
    }

    #[test]
    fn finds_base_and_shifted_levels() {
        let keymap = keymap();
        assert_eq!(keymap.find(Keysym(0x61)), Some((8, Level::Base)));
        assert_eq!(keymap.find(Keysym(0x41)), Some((8, Level::Shifted)));
        assert_eq!(keymap.find(Keysym(0x21)), Some((9, Level::Shifted)));
        assert_eq!(keymap.find(Keysym(0x2b)), Some((10, Level::Shifted)));
    }

    #[test]
    fn uppercase_is_implied_for_lowercase_only_letters() {
        assert_eq!(keymap().find(Keysym(0x42)), Some((12, Level::Shifted)));
    }

    #[test]
    fn missing_keysyms_are_not_found() {
        assert_eq!(keymap().find(Keysym(0xe7)), None);
        assert_eq!(keymap().find(Keysym(0x0100_20ac)), None);
    }

    #[test]
    fn spare_keycodes_are_the_empty_ones() {
        assert_eq!(keymap().spare_keycodes(), [11]);
    }

    #[test]
    fn a_trailing_partial_keycode_is_ignored() {
        let keymap = Keymap::new(8, 2, vec![0x61, 0x41, 0x62]);
        assert_eq!(keymap.find(Keysym(0x62)), None);
    }
}
