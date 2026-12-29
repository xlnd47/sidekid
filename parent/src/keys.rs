//! What you type here, translated to the pc of the child.
//!
//! Plain text goes over literally, so it does not matter if the pc has another keyboard layout.
//! Shortcuts and arrows go as keys. Every stroke is released at once, so nothing ever gets stuck.

use sidekid_proto::Input;
use slint::winit_030::winit::event::{ElementState, KeyEvent};
use slint::winit_030::winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

pub fn translate(event: &KeyEvent, mods: ModifiersState) -> Vec<Input> {
    let PhysicalKey::Code(code) = event.physical_key else { return vec![] };
    if event.state != ElementState::Pressed {
        return vec![];
    }
    press(code, event.text.as_deref(), mods)
}

fn press(code: KeyCode, text: Option<&str>, mods: ModifiersState) -> Vec<Input> {
    let command = mods.super_key() || mods.control_key();
    if is_modifier(code) {
        return vec![];
    }
    if !command
        && !is_named(code)
        && let Some(text) = text.filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
    {
        return vec![Input::Text(text.into())];
    }
    // winit's names are those of the web, except the Windows key, which never gets here.
    let mut held: Vec<&str> = vec![];
    if command {
        held.push("ControlLeft");
    }
    if mods.shift_key() {
        held.push("ShiftLeft");
    }
    if mods.alt_key() {
        held.push("AltLeft");
    }
    let name = format!("{code:?}");
    let key = |code: &str, down| Input::Key { code: code.into(), down };
    let mut out: Vec<Input> = held.iter().map(|c| key(c, true)).collect();
    out.push(key(&name, true));
    out.push(key(&name, false));
    out.extend(held.iter().rev().map(|c| key(c, false)));
    out
}

/// ⌃⌘F as in any other Mac app; on Windows Ctrl+Alt+Enter, because F11 belongs to the pc of the child.
pub fn is_full_screen(event: &KeyEvent, mods: ModifiersState) -> bool {
    let (key, held) = if cfg!(target_os = "macos") {
        (KeyCode::KeyF, mods.super_key() && mods.control_key())
    } else {
        (KeyCode::Enter, mods.control_key() && mods.alt_key())
    };
    event.state == ElementState::Pressed && event.physical_key == PhysicalKey::Code(key) && held
}

/// What stands for Ctrl+Alt+Del: ⌃⌥⌫ or ⌘⌥⌫ on a Mac. On Windows your own pc keeps Ctrl+Alt+Del, so there it is
/// Ctrl+Alt+End, as in Remote Desktop.
pub fn is_ctrl_alt_del(event: &KeyEvent, mods: ModifiersState) -> bool {
    let PhysicalKey::Code(code) = event.physical_key else { return false };
    let key = if cfg!(target_os = "macos") { matches!(code, KeyCode::Backspace | KeyCode::Delete) } else { code == KeyCode::End };
    event.state == ElementState::Pressed && key && (mods.super_key() || mods.control_key()) && mods.alt_key()
}

/// Copy or cut (`true`), paste (`false`), or neither.
/// Looks at the character, because on a Belgian keyboard the letters sit elsewhere.
pub fn clipboard(event: &KeyEvent, mods: ModifiersState) -> Option<bool> {
    use slint::winit_030::winit::keyboard::Key;
    let Key::Character(c) = &event.logical_key else { return None };
    if event.state != ElementState::Pressed || !(mods.super_key() || mods.control_key()) {
        return None;
    }
    match c.to_lowercase().as_str() {
        "c" | "x" => Some(true),
        "v" => Some(false),
        _ => None,
    }
}

fn is_modifier(code: KeyCode) -> bool {
    use KeyCode::*;
    matches!(code, ShiftLeft | ShiftRight | ControlLeft | ControlRight | AltLeft | AltRight | SuperLeft | SuperRight | CapsLock | Fn)
}

/// Keys that do something instead of typing a character.
fn is_named(code: KeyCode) -> bool {
    use KeyCode::*;
    matches!(
        code,
        Enter | NumpadEnter | Tab | Backspace | Delete | Escape | ArrowUp | ArrowDown | ArrowLeft | ArrowRight | Home | End
            | PageUp | PageDown | Insert | F1 | F2 | F3 | F4 | F5 | F6 | F7 | F8 | F9 | F10 | F11 | F12
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(inputs: Vec<Input>) -> Vec<String> {
        let show = |i| match i {
            Input::Key { code, down } => format!("{}{code}", if down { "+" } else { "-" }),
            Input::Text(t) => format!("'{t}'"),
            other => format!("{other:?}"),
        };
        inputs.into_iter().map(show).collect()
    }

    #[test]
    fn text_goes_literally_also_with_option() {
        assert_eq!(names(press(KeyCode::KeyA, Some("q"), ModifiersState::empty())), ["'q'"]);
        assert_eq!(names(press(KeyCode::KeyE, Some("€"), ModifiersState::ALT)), ["'€'"]);
        assert_eq!(names(press(KeyCode::Space, Some(" "), ModifiersState::empty())), ["' '"]);
    }

    #[test]
    fn command_becomes_ctrl_and_everything_is_released() {
        assert_eq!(
            names(press(KeyCode::KeyC, Some("c"), ModifiersState::SUPER)),
            ["+ControlLeft", "+KeyC", "-KeyC", "-ControlLeft"]
        );
        assert_eq!(names(press(KeyCode::F4, None, ModifiersState::ALT)), ["+AltLeft", "+F4", "-F4", "-AltLeft"]);
        assert_eq!(names(press(KeyCode::Enter, Some("\r"), ModifiersState::empty())), ["+Enter", "-Enter"]);
        assert!(press(KeyCode::SuperLeft, None, ModifiersState::SUPER).is_empty());
    }
}
