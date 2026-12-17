//! Keys by name: parsing combinations like `ctrl+shift+t` into X keysyms,
//! and the keysym of each character of typed text.
//!
//! Keysyms are the X11 names for what a key means (`Return`, `a`, `ç`), not
//! where it sits on the keyboard; turning them into physical keys is the job
//! of the [`InputSink`](crate::InputSink) implementation, which knows the
//! keyboard layout.

use std::fmt;

use crate::{Error, Result};

/// An X11 keysym: the meaning of a key, independent of the keyboard layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Keysym(pub u32);

impl Keysym {
    /// `Shift_L`.
    pub const SHIFT: Self = Self(0xffe1);
    /// `Control_L`.
    pub const CONTROL: Self = Self(0xffe3);
    /// `Alt_L`.
    pub const ALT: Self = Self(0xffe9);
    /// `Super_L` (the Windows key).
    pub const SUPER: Self = Self(0xffeb);
    /// `Return` (Enter).
    pub const RETURN: Self = Self(0xff0d);
    /// `Tab`.
    pub const TAB: Self = Self(0xff09);

    /// The keysym that types `character`, or `None` for control characters
    /// other than newline and tab (they have no key to type them).
    ///
    /// Latin-1 characters have keysyms equal to their code point; every other
    /// Unicode character has the code point plus `0x0100_0000` (X11 keysym
    /// encoding, appendix A of the protocol and `keysymdef.h`).
    #[must_use]
    pub fn for_char(character: char) -> Option<Self> {
        let code = u32::from(character);
        match character {
            '\n' => Some(Self::RETURN),
            '\t' => Some(Self::TAB),
            _ if character.is_control() => None,
            '\u{20}'..='\u{7e}' | '\u{a0}'..='\u{ff}' => Some(Self(code)),
            _ => Some(Self(0x0100_0000 + code)),
        }
    }
}

impl fmt::Display for Keysym {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:x}", self.0)
    }
}

/// A key held down while another is pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    /// Ctrl.
    Control,
    /// Shift.
    Shift,
    /// Alt.
    Alt,
    /// Super, the Windows or Meta key.
    Super,
}

impl Modifier {
    /// The keysym of the left-hand key of this modifier.
    #[must_use]
    pub const fn keysym(self) -> Keysym {
        match self {
            Self::Control => Keysym::CONTROL,
            Self::Shift => Keysym::SHIFT,
            Self::Alt => Keysym::ALT,
            Self::Super => Keysym::SUPER,
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "ctrl" | "control" => Some(Self::Control),
            "shift" => Some(Self::Shift),
            "alt" => Some(Self::Alt),
            "super" | "meta" | "win" | "cmd" => Some(Self::Super),
            _ => None,
        }
    }
}

/// A key combination: modifiers held, in order, while one key is tapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCombo {
    modifiers: Vec<Modifier>,
    key: Keysym,
}

impl KeyCombo {
    /// The modifiers, in the order they are pressed.
    #[must_use]
    pub fn modifiers(&self) -> &[Modifier] {
        &self.modifiers
    }

    /// The key tapped while the modifiers are held.
    #[must_use]
    pub const fn key(&self) -> Keysym {
        self.key
    }

    /// Parses `ctrl+shift+t`, `alt+F4`, `Return`, `super`.
    ///
    /// Names are case-insensitive. A single letter means the key, so
    /// `ctrl+T` is the same as `ctrl+t`; add `shift` for a capital. A
    /// modifier alone (`super`) taps that key.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for an empty part, an unknown key name, a modifier
    /// given twice, or a non-modifier before the last part.
    pub fn parse(text: &str) -> Result<Self> {
        let parts: Vec<&str> = text.split('+').map(str::trim).collect();
        if parts.iter().any(|part| part.is_empty()) {
            return Err(Error::invalid(format!(
                "bad key combination {text:?}: empty part (write the + key as \"plus\")"
            )));
        }
        let (last, held) = parts
            .split_last()
            .ok_or_else(|| Error::invalid("empty key combination"))?;
        let mut modifiers = Vec::with_capacity(held.len());
        for part in held {
            let modifier = Modifier::from_name(&part.to_lowercase()).ok_or_else(|| {
                Error::invalid(format!(
                    "bad key combination {text:?}: {part:?} is not a modifier \
                     (ctrl, shift, alt, super); only the last part is the key"
                ))
            })?;
            if modifiers.contains(&modifier) {
                return Err(Error::invalid(format!(
                    "bad key combination {text:?}: {part:?} given twice"
                )));
            }
            modifiers.push(modifier);
        }
        let key = key_by_name(last).ok_or_else(|| {
            Error::invalid(format!(
                "unknown key {last:?}; use a single character or a name like Return, \
                 Escape, Tab, BackSpace, Delete, Home, End, PageUp, PageDown, Left, Up, \
                 F1–F24, space, plus, minus"
            ))
        })?;
        Ok(Self { modifiers, key })
    }
}

/// The keysym for a key name or a single character.
fn key_by_name(name: &str) -> Option<Keysym> {
    let mut chars = name.chars();
    if let (Some(character), None) = (chars.next(), chars.next()) {
        return Keysym::for_char(character.to_lowercase().next().unwrap_or(character));
    }
    let lower = name.to_lowercase();
    if let Some(modifier) = Modifier::from_name(&lower) {
        return Some(modifier.keysym());
    }
    if let Some(number) = lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok())
        && (1..=24).contains(&number)
    {
        // F1 is 0xffbe and the rest follow in order (keysymdef.h).
        return Some(Keysym(0xffbe + number - 1));
    }
    let code = match lower.as_str() {
        "return" | "enter" => 0xff0d,
        "tab" => 0xff09,
        "escape" | "esc" => 0xff1b,
        "backspace" => 0xff08,
        "delete" | "del" => 0xffff,
        "insert" | "ins" => 0xff63,
        "home" => 0xff50,
        "end" => 0xff57,
        "pageup" | "page_up" | "prior" | "pgup" => 0xff55,
        "pagedown" | "page_down" | "next" | "pgdn" => 0xff56,
        "left" => 0xff51,
        "up" => 0xff52,
        "right" => 0xff53,
        "down" => 0xff54,
        "space" => 0x20,
        "plus" => 0x2b,
        "minus" => 0x2d,
        "print" | "printscreen" => 0xff61,
        "menu" => 0xff67,
        "pause" => 0xff13,
        "capslock" | "caps_lock" => 0xffe5,
        "numlock" | "num_lock" => 0xff7f,
        "scrolllock" | "scroll_lock" => 0xff14,
        "volumeup" | "xf86audioraisevolume" => 0x1008_ff13,
        "volumedown" | "xf86audiolowervolume" => 0x1008_ff11,
        "mute" | "xf86audiomute" => 0x1008_ff12,
        "play" | "playpause" | "xf86audioplay" => 0x1008_ff14,
        "nexttrack" | "xf86audionext" => 0x1008_ff17,
        "prevtrack" | "xf86audioprev" => 0x1008_ff16,
        _ => return None,
    };
    Some(Keysym(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keysyms_of_characters_follow_the_x11_encoding() {
        assert_eq!(Keysym::for_char('a'), Some(Keysym(0x61)));
        assert_eq!(Keysym::for_char('A'), Some(Keysym(0x41)));
        assert_eq!(Keysym::for_char('ç'), Some(Keysym(0xe7)));
        assert_eq!(Keysym::for_char('€'), Some(Keysym(0x0100_20ac)));
        assert_eq!(Keysym::for_char('😀'), Some(Keysym(0x0101_f600)));
        assert_eq!(Keysym::for_char('\n'), Some(Keysym::RETURN));
        assert_eq!(Keysym::for_char('\t'), Some(Keysym::TAB));
        assert_eq!(Keysym::for_char('\u{7}'), None);
        assert_eq!(Keysym::for_char('\u{85}'), None);
    }

    #[test]
    fn parses_modifiers_in_order_and_the_key() {
        let combo = KeyCombo::parse("ctrl+shift+t").unwrap();
        assert_eq!(combo.modifiers(), [Modifier::Control, Modifier::Shift]);
        assert_eq!(combo.key(), Keysym(0x74));
        let combo = KeyCombo::parse(" Alt + F4 ").unwrap();
        assert_eq!(combo.modifiers(), [Modifier::Alt]);
        assert_eq!(combo.key(), Keysym(0xffc1));
    }

    #[test]
    fn single_letters_mean_the_key_not_the_capital() {
        assert_eq!(
            KeyCombo::parse("ctrl+T").unwrap(),
            KeyCombo::parse("ctrl+t").unwrap()
        );
    }

    #[test]
    fn named_keys_and_lone_modifiers() {
        assert_eq!(KeyCombo::parse("Return").unwrap().key(), Keysym::RETURN);
        assert_eq!(KeyCombo::parse("enter").unwrap().key(), Keysym::RETURN);
        assert_eq!(KeyCombo::parse("PageDown").unwrap().key(), Keysym(0xff56));
        assert_eq!(KeyCombo::parse("F24").unwrap().key(), Keysym(0xffd5));
        assert_eq!(KeyCombo::parse("ctrl+plus").unwrap().key(), Keysym(0x2b));
        let lone = KeyCombo::parse("super").unwrap();
        assert_eq!(lone.modifiers(), []);
        assert_eq!(lone.key(), Keysym::SUPER);
    }

    #[test]
    fn rejects_malformed_combinations() {
        for bad in [
            "",
            "ctrl+",
            "+a",
            "ctrl++",
            "ctrl+ctrl+a",
            "a+b",
            "F25",
            "F0",
            "nokey",
        ] {
            assert!(KeyCombo::parse(bad).is_err(), "{bad:?} should be rejected");
        }
    }
}
