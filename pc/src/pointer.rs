//! The mouse and keyboard of Windows: passing on what the parent does, and seeing what the pointer looks like.

use crate::takeover::Raw;
use sidekid_proto::{Cursor, MouseButton};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

/// Hands all events to Windows in one go, so nothing the child does ends up in between.
pub fn send(events: &[Raw]) {
    let inputs: Vec<INPUT> = events.iter().map(|e| input(*e)).collect();
    if inputs.is_empty() {
        return;
    }
    // If a window with more rights is in front, Windows ignores this without saying so. Then there is nothing to report.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
}

fn input(event: Raw) -> INPUT {
    match event {
        // Without MOUSEEVENTF_VIRTUALDESK this is about the main screen only, which is the one the parent sees.
        Raw::Move { x, y } => {
            mouse(MOUSEINPUT { dx: x.into(), dy: y.into(), dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, ..Default::default() })
        }
        Raw::Button { button, down } => {
            let what = match (button, down) {
                (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
                (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
                (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
                (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
                (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
                (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
            };
            mouse(MOUSEINPUT { dwFlags: what, ..Default::default() })
        }
        // The field has no sign, but Windows reads it as a number that has one.
        Raw::Wheel(n) => mouse(MOUSEINPUT { mouseData: n as u32, dwFlags: MOUSEEVENTF_WHEEL, ..Default::default() }),
        Raw::SideWheel(n) => mouse(MOUSEINPUT { mouseData: n as u32, dwFlags: MOUSEEVENTF_HWHEEL, ..Default::default() }),
        Raw::Key { scan, extended, down } => {
            let prefix = if extended { KEYEVENTF_EXTENDEDKEY } else { Default::default() };
            keyboard(scan.into(), KEYEVENTF_SCANCODE | prefix, down)
        }
        Raw::Char { unit, down } => keyboard(unit, KEYEVENTF_UNICODE, down),
    }
}

fn mouse(mi: MOUSEINPUT) -> INPUT {
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi } }
}

fn keyboard(code: u16, kind: KEYBD_EVENT_FLAGS, down: bool) -> INPUT {
    let ki = KEYBDINPUT { wScan: code, dwFlags: if down { kind } else { kind | KEYEVENTF_KEYUP }, ..Default::default() };
    INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }
}

/// The pointers of Windows that the Mac has too. Any other one, also the one a program draws itself, becomes an arrow.
const SHAPES: [(PCWSTR, Cursor); 11] = [
    (IDC_ARROW, Cursor::Arrow),
    (IDC_IBEAM, Cursor::Text),
    (IDC_HAND, Cursor::Hand),
    (IDC_SIZEWE, Cursor::SizeWE),
    (IDC_SIZENS, Cursor::SizeNS),
    (IDC_SIZENWSE, Cursor::SizeNWSE),
    (IDC_SIZENESW, Cursor::SizeNESW),
    (IDC_SIZEALL, Cursor::Move),
    (IDC_WAIT, Cursor::Wait),
    (IDC_CROSS, Cursor::Cross),
    (IDC_NO, Cursor::No),
];

/// What the pointer looks like now.
pub fn shape() -> Cursor {
    let mut now = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
    if unsafe { GetCursorInfo(&mut now) }.is_err() {
        return Cursor::Arrow;
    }
    let has = |flag: CURSORINFO_FLAGS| now.flags.0 & flag.0 != 0;
    let no_mouse = || unsafe { GetSystemMetrics(SM_MOUSEPRESENT) } == 0;
    let shown = has(CURSOR_SHOWING);
    // Someone touched the screen, or there is no mouse at all: Windows draws nothing, but the parent does point somewhere.
    if has(CURSOR_SUPPRESSED) || (!shown && no_mouse()) {
        return Cursor::Arrow;
    }
    // A program can hide the pointer, or choose no pointer at all.
    if !shown || now.hCursor.is_invalid() {
        return Cursor::Hidden;
    }
    // Asked again every time, because the child can choose other pointers. Windows has them ready, so it costs nothing.
    let is_now = |name| unsafe { LoadCursorW(None, name) }.is_ok_and(|c| c == now.hCursor);
    SHAPES.into_iter().find(|(name, _)| is_now(*name)).map_or(Cursor::Arrow, |(_, shape)| shape)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_go_by_scan_code_and_text_as_unicode() {
        let ki = |event| {
            let i = input(event);
            assert_eq!(i.r#type, INPUT_KEYBOARD);
            // SAFETY: the type says which part is filled in.
            unsafe { i.Anonymous.ki }
        };
        let up = ki(Raw::Key { scan: 0x48, extended: true, down: false });
        assert_eq!((up.wVk.0, up.wScan), (0, 0x48));
        assert_eq!(up.dwFlags, KEYEVENTF_SCANCODE | KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP);
        let char = ki(Raw::Char { unit: 0xD83D, down: true });
        assert_eq!((char.wVk.0, char.wScan, char.dwFlags), (0, 0xD83D, KEYEVENTF_UNICODE));
    }

    #[test]
    fn the_mouse_covers_the_main_screen_and_scrolls_both_ways() {
        let mi = |event| {
            let i = input(event);
            assert_eq!(i.r#type, INPUT_MOUSE);
            // SAFETY: the type says which part is filled in.
            unsafe { i.Anonymous.mi }
        };
        let corner = mi(Raw::Move { x: 0, y: 65_535 });
        assert_eq!((corner.dx, corner.dy, corner.dwFlags), (0, 65_535, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE));
        let down = mi(Raw::Wheel(-120));
        assert_eq!((down.mouseData as i32, down.dwFlags), (-120, MOUSEEVENTF_WHEEL));
        assert_eq!(mi(Raw::SideWheel(120)).dwFlags, MOUSEEVENTF_HWHEEL);
        assert_eq!(mi(Raw::Button { button: MouseButton::Right, down: false }).dwFlags, MOUSEEVENTF_RIGHTUP);
    }
}
