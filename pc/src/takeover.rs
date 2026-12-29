//! What the parent does with mouse and keyboard, cut into single events for Windows. Remembers what is still held down,
//! so that nothing stays stuck when the parent gives the pc back or the connection drops.

use serde::{Deserialize, Serialize};
use sidekid_proto::{Input, MouseButton};

/// One event, exactly as Windows gets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Raw {
    /// 0..=65535 across the width and height of the main screen.
    Move { x: u16, y: u16 },
    Button { button: MouseButton, down: bool },
    /// 120 per notch, positive is up.
    Wheel(i32),
    /// 120 per notch, positive is to the right.
    SideWheel(i32),
    /// A key by its position: the scan code, and whether 0xE0 comes before it.
    Key { scan: u8, extended: bool, down: bool },
    /// One UTF-16 unit of literal text.
    Char { unit: u16, down: bool },
}

const NOTCH: f64 = 120.0;
const PIXELS_PER_NOTCH: f64 = 100.0;
/// A window gets the distance in 16 bits, so more would turn into something else. This is already several screens.
const MOST: f64 = 50.0 * NOTCH;

/// Scrolling in one direction, with the part that was too small to send.
#[derive(Default)]
struct Wheel {
    rest: f64,
}

impl Wheel {
    fn turn(&mut self, pixels: f64) -> Option<i32> {
        if self.rest * pixels < 0.0 {
            self.rest = 0.0;
        }
        let total = self.rest + pixels * NOTCH / PIXELS_PER_NOTCH;
        let whole = total.trunc().clamp(-MOST, MOST);
        // Whatever goes over the limit is dropped, otherwise the pc would keep on scrolling later.
        self.rest = total.fract();
        (whole != 0.0).then_some(whole as i32)
    }
}

/// Everything the parent holds down at this moment.
#[derive(Default)]
pub struct Takeover {
    /// Scan code and extended, in the order they went down.
    keys: Vec<(u8, bool)>,
    buttons: Vec<MouseButton>,
    wheel: Wheel,
    side_wheel: Wheel,
}

impl Takeover {
    /// Turns what the Mac sent into events for Windows, in the same order.
    pub fn translate(&mut self, inputs: &[Input]) -> Vec<Raw> {
        let mut out = vec![];
        for input in inputs {
            match input {
                Input::Move { x, y } => out.push(Raw::Move { x: *x, y: *y }),
                Input::Button { button, down } => self.button(*button, *down, &mut out),
                Input::Wheel { dx, dy } if dx.is_finite() && dy.is_finite() => {
                    out.extend(self.wheel.turn(-f64::from(*dy)).map(Raw::Wheel));
                    out.extend(self.side_wheel.turn(f64::from(*dx)).map(Raw::SideWheel));
                }
                Input::Wheel { .. } => {}
                Input::Key { code, down } => self.key(code, *down, &mut out),
                Input::Text(text) => {
                    out.extend(text.encode_utf16().flat_map(|unit| [true, false].map(|down| Raw::Char { unit, down })));
                }
            }
        }
        out
    }

    /// Lets go of everything that is still down.
    pub fn release(&mut self) -> Vec<Raw> {
        let held = std::mem::take(self);
        // The last one first, like a hand does: that way a letter is never down for a moment without its Ctrl.
        let keys = held.keys.into_iter().rev().map(|(scan, extended)| Raw::Key { scan, extended, down: false });
        let buttons = held.buttons.into_iter().rev().map(|button| Raw::Button { button, down: false });
        keys.chain(buttons).collect()
    }

    fn button(&mut self, button: MouseButton, down: bool, out: &mut Vec<Raw>) {
        if self.buttons.contains(&button) == down {
            return;
        }
        if down {
            self.buttons.push(button);
        } else {
            self.buttons.retain(|b| *b != button);
        }
        out.push(Raw::Button { button, down });
    }

    fn key(&mut self, code: &str, down: bool, out: &mut Vec<Raw>) {
        let Some(key) = position(code) else { return };
        let held = self.keys.contains(&key);
        match (down, held) {
            (true, false) => self.keys.push(key),
            // Pressing again is how a key that is held repeats.
            (true, true) => {}
            (false, true) => self.keys.retain(|k| *k != key),
            (false, false) => return,
        }
        let (scan, extended) = key;
        out.push(Raw::Key { scan, extended, down });
    }
}

/// From the web name of a key to its scan code (set 1), and whether it is an extended one.
///
/// Pause is missing: that is the only key of an ordinary keyboard that sends more than one byte after its prefix.
fn position(code: &str) -> Option<(u8, bool)> {
    // Along a row of keys the scan codes simply count on.
    const ROWS: [(&str, &str, u8); 8] = [
        ("Digit", "1234567890", 0x02),
        ("Key", "QWERTYUIOP", 0x10),
        ("Key", "ASDFGHJKL", 0x1E),
        ("Key", "ZXCVBNM", 0x2C),
        ("F", "123456789", 0x3B),
        ("Numpad", "789", 0x47),
        ("Numpad", "456", 0x4B),
        ("Numpad", "1230", 0x4F),
    ];
    for (family, row, first) in ROWS {
        if let Some(name) = code.strip_prefix(family)
            && name.len() == 1
            && let Some(at) = row.find(name)
        {
            return Some((first + at as u8, false));
        }
    }
    Some(match code {
        "Escape" => (0x01, false),
        "Minus" => (0x0C, false),
        "Equal" => (0x0D, false),
        "Backspace" => (0x0E, false),
        "Tab" => (0x0F, false),
        "BracketLeft" => (0x1A, false),
        "BracketRight" => (0x1B, false),
        "Enter" => (0x1C, false),
        "ControlLeft" => (0x1D, false),
        "Semicolon" => (0x27, false),
        "Quote" => (0x28, false),
        "Backquote" => (0x29, false),
        "ShiftLeft" => (0x2A, false),
        // On an ISO keyboard this one sits next to Enter, with the same scan code.
        "Backslash" => (0x2B, false),
        "Comma" => (0x33, false),
        "Period" => (0x34, false),
        "Slash" => (0x35, false),
        "ShiftRight" => (0x36, false),
        "NumpadMultiply" => (0x37, false),
        "AltLeft" => (0x38, false),
        "Space" => (0x39, false),
        "CapsLock" => (0x3A, false),
        "F10" => (0x44, false),
        "NumLock" => (0x45, false),
        "ScrollLock" => (0x46, false),
        "NumpadSubtract" => (0x4A, false),
        "NumpadAdd" => (0x4E, false),
        "NumpadDecimal" => (0x53, false),
        // The extra key of an ISO keyboard, between the left Shift and Z.
        "IntlBackslash" => (0x56, false),
        "F11" => (0x57, false),
        "F12" => (0x58, false),
        "NumpadEnter" => (0x1C, true),
        "ControlRight" => (0x1D, true),
        "NumpadDivide" => (0x35, true),
        "PrintScreen" => (0x37, true),
        "AltRight" => (0x38, true),
        "Home" => (0x47, true),
        "ArrowUp" => (0x48, true),
        "PageUp" => (0x49, true),
        "ArrowLeft" => (0x4B, true),
        "ArrowRight" => (0x4D, true),
        "End" => (0x4F, true),
        "ArrowDown" => (0x50, true),
        "PageDown" => (0x51, true),
        "Insert" => (0x52, true),
        "Delete" => (0x53, true),
        "MetaLeft" => (0x5B, true),
        "MetaRight" => (0x5C, true),
        "ContextMenu" => (0x5D, true),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: &str, down: bool) -> Input {
        Input::Key { code: code.into(), down }
    }

    fn click(button: MouseButton, down: bool) -> Input {
        Input::Button { button, down }
    }

    fn wheel(dx: f32, dy: f32) -> [Input; 1] {
        [Input::Wheel { dx, dy }]
    }

    #[test]
    fn keys_get_the_scan_code_of_their_position() {
        let known = [
            ("KeyA", 0x1E, false),
            ("KeyZ", 0x2C, false),
            ("KeyP", 0x19, false),
            ("KeyL", 0x26, false),
            ("KeyM", 0x32, false),
            ("Digit1", 0x02, false),
            ("Digit0", 0x0B, false),
            ("Numpad5", 0x4C, false),
            ("Numpad9", 0x49, false),
            ("Numpad0", 0x52, false),
            ("F1", 0x3B, false),
            ("F9", 0x43, false),
            ("F10", 0x44, false),
            ("F12", 0x58, false),
            ("Enter", 0x1C, false),
            ("NumpadEnter", 0x1C, true),
            ("ArrowUp", 0x48, true),
            ("ControlRight", 0x1D, true),
            ("ShiftRight", 0x36, false),
            ("Delete", 0x53, true),
            ("MetaLeft", 0x5B, true),
        ];
        for (code, scan, extended) in known {
            let raw = Takeover::default().translate(&[key(code, true)]);
            assert_eq!(raw, [Raw::Key { scan, extended, down: true }], "{code}");
        }
    }

    #[test]
    fn a_whole_keyboard_and_no_two_keys_in_the_same_place() {
        let mut names: Vec<String> = vec![];
        names.extend(('A'..='Z').map(|c| format!("Key{c}")));
        names.extend((0..=9).flat_map(|n| [format!("Digit{n}"), format!("Numpad{n}")]));
        names.extend((1..=12).map(|n| format!("F{n}")));
        let others = "Escape Backquote Minus Equal Backspace Tab BracketLeft BracketRight Backslash IntlBackslash CapsLock \
            Semicolon Quote Enter ShiftLeft Comma Period Slash ShiftRight ControlLeft MetaLeft AltLeft Space AltRight MetaRight \
            ContextMenu ControlRight PrintScreen ScrollLock Insert Home PageUp Delete End PageDown ArrowUp ArrowLeft ArrowDown \
            ArrowRight NumLock NumpadDivide NumpadMultiply NumpadSubtract NumpadAdd NumpadEnter NumpadDecimal";
        names.extend(others.split_whitespace().map(String::from));
        // An ISO keyboard has 105 keys, and one of those is Pause.
        assert_eq!(names.len(), 104);
        let places: std::collections::HashSet<_> =
            names.iter().map(|n| position(n).unwrap_or_else(|| panic!("{n} is missing"))).collect();
        assert_eq!(places.len(), names.len());
    }

    #[test]
    fn nonsense_is_not_a_key() {
        let nonsense = [
            "", "F0", "F13", "F", "F01", "F1 ", "Keya", "KeyAB", "Key", "KeyQW", "Key1", "Digit", "Digit12", "Numpad",
            "Numpad78", "Nonsense", "Keyé", "é", "Pause", "enter", "\0",
        ];
        let mut t = Takeover::default();
        for code in nonsense {
            assert_eq!(t.translate(&[key(code, true), key(code, false)]), [], "{code:?}");
        }
        assert_eq!(t.release(), []);
    }

    #[test]
    fn holding_a_key_repeats_but_it_goes_up_only_once() {
        let raw = |down| Raw::Key { scan: 0x1E, extended: false, down };
        let mut t = Takeover::default();
        assert_eq!(t.translate(&[key("KeyA", false)]), [], "was not down");
        let held = [key("KeyA", true), key("KeyA", true), key("KeyA", true), key("KeyA", false), key("KeyA", false)];
        assert_eq!(t.translate(&held), [raw(true), raw(true), raw(true), raw(false)]);
        assert_eq!(t.release(), []);
    }

    #[test]
    fn a_button_goes_down_once_and_up_once() {
        use MouseButton::*;
        let raw = |button, down| Raw::Button { button, down };
        let mut t = Takeover::default();
        let clicks = [(Left, false), (Left, true), (Left, true), (Right, true), (Left, false), (Left, false)];
        let clicks = clicks.map(|(button, down)| click(button, down));
        assert_eq!(t.translate(&clicks), [raw(Left, true), raw(Right, true), raw(Left, false)]);
        assert_eq!(t.release(), [raw(Right, false)]);
    }

    #[test]
    fn everything_stays_in_order() {
        let mut t = Takeover::default();
        let drag = [
            Input::Move { x: 0, y: 65_535 },
            click(MouseButton::Left, true),
            Input::Move { x: 7, y: 8 },
            Input::Wheel { dx: 100.0, dy: 100.0 },
            click(MouseButton::Left, false),
        ];
        let expected = [
            Raw::Move { x: 0, y: 65_535 },
            Raw::Button { button: MouseButton::Left, down: true },
            Raw::Move { x: 7, y: 8 },
            Raw::Wheel(-120),
            Raw::SideWheel(120),
            Raw::Button { button: MouseButton::Left, down: false },
        ];
        assert_eq!(t.translate(&drag), expected);
    }

    #[test]
    fn small_scrolling_is_saved_up() {
        let mut t = Takeover::default();
        assert_eq!(t.translate(&wheel(0.0, 0.5)), []);
        assert_eq!(t.translate(&wheel(0.0, 0.5)), [Raw::Wheel(-1)]);
        assert_eq!(Takeover::default().translate(&wheel(0.0, -100.0)), [Raw::Wheel(120)]);

        // However small the steps are, the whole way arrives, and one axis does not disturb the other.
        let mut t = Takeover::default();
        let (mut up, mut right) = (0, 0);
        for _ in 0..1600 {
            for raw in t.translate(&wheel(0.125, -0.0625)) {
                match raw {
                    Raw::Wheel(n) => up += n,
                    Raw::SideWheel(n) => right += n,
                    other => panic!("{other:?}"),
                }
            }
        }
        assert!((119..=120).contains(&up) && (239..=240).contains(&right), "{up} {right}");
    }

    #[test]
    fn turning_back_starts_afresh() {
        let mut t = Takeover::default();
        assert_eq!(t.translate(&wheel(0.8, 0.8)), []);
        // With the old rest still there, this would only make up for it.
        assert_eq!(t.translate(&wheel(-0.8, -0.8)), []);
        assert_eq!(t.translate(&wheel(-0.8, -0.8)), [Raw::Wheel(1), Raw::SideWheel(-1)]);
        // Standing still on one axis is not turning back.
        let mut t = Takeover::default();
        assert_eq!(t.translate(&wheel(0.0, 0.5)), []);
        assert_eq!(t.translate(&wheel(0.1, 0.0)), []);
        assert_eq!(t.translate(&wheel(0.0, 0.5)), [Raw::Wheel(-1)]);
    }

    #[test]
    fn impossible_scrolling_does_no_harm() {
        let mut t = Takeover::default();
        assert_eq!(t.translate(&wheel(0.0, 0.5)), []);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(t.translate(&[wheel(bad, 100.0), wheel(100.0, bad)].concat()), []);
        }
        assert_eq!(t.translate(&wheel(0.0, 0.5)), [Raw::Wheel(-1)], "the rest from before is still there");
        assert_eq!(t.translate(&wheel(f32::MAX, f32::MIN)), [Raw::Wheel(6000), Raw::SideWheel(6000)]);
        assert_eq!(t.translate(&wheel(0.0, -100.0)), [Raw::Wheel(120)], "nothing is left of the part over the limit");
    }

    #[test]
    fn text_arrives_whole() {
        let text = "é😀";
        let raw = Takeover::default().translate(&[Input::Text(text.into())]);
        assert_eq!(raw.len(), 6);
        let units = |wanted: bool| -> Vec<u16> {
            let of = |r: &Raw| if let Raw::Char { unit, down } = r { (*down == wanted).then_some(*unit) } else { None };
            raw.iter().filter_map(of).collect()
        };
        assert_eq!(String::from_utf16(&units(true)).unwrap(), text);
        assert_eq!(units(true), units(false));
        assert!(raw.chunks(2).all(|c| matches!(c, [Raw::Char { down: true, .. }, Raw::Char { down: false, .. }])));
    }

    #[test]
    fn letting_go_happens_once_and_keys_come_first() {
        let mut t = Takeover::default();
        t.translate(&[click(MouseButton::Left, true), key("MetaLeft", true), key("KeyD", true), Input::Wheel { dx: 0.5, dy: 0.5 }]);
        let expected = [
            Raw::Key { scan: 0x20, extended: false, down: false },
            Raw::Key { scan: 0x5B, extended: true, down: false },
            Raw::Button { button: MouseButton::Left, down: false },
        ];
        assert_eq!(t.release(), expected);
        assert_eq!(t.release(), []);
        assert_eq!(t.translate(&wheel(0.5, 0.5)), [], "the scrolling is forgotten too");
    }
}
