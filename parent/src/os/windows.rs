//! The Windows side, for a parent who has a Windows pc too.

use sidekid_lang::t;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Globalization::GetUserDefaultLocaleName;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ALIAS, SND_FILENAME, SND_NODEFAULT, SND_SYNC};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject};
use windows::Win32::UI::Shell::{FOLDERID_Downloads, FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{GUID, PCWSTR, w};

/// Visible on a light and on a dark taskbar.
pub const ICON: [u8; 3] = [0xFF, 0xCB, 0x47];
pub const TOP: f64 = 16.0;

pub fn full_screen(window: &slint::Window, on: bool) {
    window.set_fullscreen(on);
}

/// A dark title bar, because the window below it is dark too.
pub fn dress(window: &slint::winit_030::winit::window::Window) {
    window.set_theme(Some(slint::winit_030::winit::window::Theme::Dark));
}

/// Windows shows every open window in the taskbar by itself.
pub fn show_in_dock(_: bool) {}

/// Opening the app again is noticed in another way here, see `only_one`.
pub fn is_active() -> bool {
    false
}

pub fn notch() -> f32 {
    0.0
}

pub fn known(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0.cast()));
        text.map(PathBuf::from)
    }
}

pub fn settings_dir() -> PathBuf {
    known(&FOLDERID_RoamingAppData).unwrap_or_else(std::env::temp_dir).join("Sidekid")
}

pub fn downloads() -> PathBuf {
    known(&FOLDERID_Downloads).unwrap_or_else(std::env::temp_dir)
}

/// Windows keeps the folder with settings of an account closed to other accounts.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

/// The language of this account, such as `nl-BE`.
pub fn language() -> String {
    let mut name = [0u16; 85];
    let len = unsafe { GetUserDefaultLocaleName(&mut name) };
    String::from_utf16_lossy(&name[..(len.max(1) - 1) as usize])
}

/// A short sound, without waiting for it.
pub fn chime() {
    std::thread::spawn(|| unsafe { PlaySoundW(w!("SystemNotification"), None, SND_ALIAS | SND_SYNC) });
}

/// Rings like Windows does for a call, without waiting for it.
pub fn ring() {
    std::thread::spawn(|| {
        let file: Vec<u16> = std::env::var("SystemRoot")
            .unwrap_or("C:\\Windows".into())
            .encode_utf16()
            .chain("\\Media\\Ring05.wav\0".encode_utf16())
            .collect();
        unsafe {
            if !PlaySoundW(PCWSTR(file.as_ptr()), None, SND_FILENAME | SND_NODEFAULT | SND_SYNC).as_bool() {
                let _ = PlaySoundW(w!("SystemNotification"), None, SND_ALIAS | SND_SYNC);
            }
        }
    });
}

/// Puts the same mark on it as a browser does, so Windows warns before a program from elsewhere starts.
pub fn mark(path: &Path) {
    if path.is_file() {
        let mut name = path.as_os_str().to_owned();
        name.push(":Zone.Identifier");
        let _ = std::fs::write(name, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
}

/// Shows it in its folder.
pub fn reveal(path: &Path) {
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}

/// Opens a text in the program for texts.
pub fn open_text(path: &Path) {
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("\"{}\"", path.display())).spawn();
}

pub fn microphone_help() -> String {
    t!("Windows is blocking the microphone. Turn it on in Settings, Privacy & security, Microphone, also for desktop apps.")
}

/// The version for the pc of the child, put into this program by `build.sh`.
pub fn child_app() -> Option<Vec<u8>> {
    let bytes: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/update.bin"));
    (!bytes.is_empty()).then(|| bytes.to_vec())
}

/// Is Sidekid open already? Then that one shows its window and this one can stop. Otherwise `open` is called every time
/// someone starts it again, and `quit` when a newer version wants to take its place.
pub fn only_one(open: impl Fn() + Send + 'static, quit: impl Fn() + Send + 'static) -> bool {
    unsafe {
        let Ok(event) = CreateEventW(None, false, false, w!("Local\\SidekidOpen")) else { return true };
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = SetEvent(event);
            return false;
        }
        wait_for(event, open);
        if let Ok(event) = CreateEventW(None, false, false, w!("Local\\SidekidQuit")) {
            wait_for(event, quit);
        }
    }
    true
}

fn wait_for(event: HANDLE, then: impl Fn() + Send + 'static) {
    // A handle is only a number; it stays open as long as the app runs.
    let event = event.0 as usize;
    std::thread::spawn(move || {
        while unsafe { WaitForSingleObject(HANDLE(event as *mut _), INFINITE) } == WAIT_OBJECT_0 {
            then();
        }
    });
}
