//! The Mac side.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSApplicationPresentationOptions, NSScreen};
use sidekid_lang::t;
use slint::winit_030::{WinitWindowAccessor, winit::platform::macos::WindowExtMacOS};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A template: macOS itself makes it white or black.
pub const ICON: [u8; 3] = [0, 0, 0];
/// How far messages stay below the top of the screen, because of the menu bar.
pub const TOP: f64 = 44.0;

/// Covers the whole screen without the menu bar and the Dock, and without a separate space.
pub fn full_screen(window: &slint::Window, on: bool) {
    window.with_winit_window(|w| w.set_simple_fullscreen(on));
    if on && let Some(main) = MainThreadMarker::new() {
        let hide = NSApplicationPresentationOptions::HideDock | NSApplicationPresentationOptions::HideMenuBar;
        NSApplication::sharedApplication(main).setPresentationOptions(hide);
    }
}

/// macOS chooses the title bar itself.
pub fn dress(_: &slint::winit_030::winit::window::Window) {}

/// With an open window this is an ordinary app with a place in the Dock; without one only an icon in the menu bar.
pub fn show_in_dock(on: bool) {
    let policy = if on { NSApplicationActivationPolicy::Regular } else { NSApplicationActivationPolicy::Accessory };
    if let Some(main) = MainThreadMarker::new() {
        NSApplication::sharedApplication(main).setActivationPolicy(policy);
    }
}

/// Is this the app you are working in?
pub fn is_active() -> bool {
    MainThreadMarker::new().is_some_and(|main| NSApplication::sharedApplication(main).isActive())
}

/// Height of the strip next to the camera, or zero on a screen without a notch.
pub fn notch() -> f32 {
    MainThreadMarker::new().and_then(NSScreen::mainScreen).map_or(0.0, |screen| screen.safeAreaInsets().top as f32)
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

pub fn settings_dir() -> PathBuf {
    home().join("Library/Application Support/Sidekid")
}

pub fn downloads() -> PathBuf {
    home().join("Downloads")
}

/// Readable only by you.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?.write_all(bytes)
}

/// The language macOS is set to.
pub fn language() -> String {
    objc2_foundation::NSLocale::preferredLanguages().firstObject().map(|l| l.to_string()).unwrap_or_default()
}

/// A short sound, without waiting for it.
pub fn chime() {
    std::thread::spawn(|| Command::new("/usr/bin/afplay").arg("/System/Library/Sounds/Glass.aiff").status());
}

/// Rings three times, without waiting for it.
pub fn ring() {
    std::thread::spawn(|| {
        for _ in 0..3 {
            let _ = Command::new("/usr/bin/afplay").arg("/System/Library/Sounds/Glass.aiff").status();
        }
    });
}

/// Puts the same mark on it as a browser does, so macOS checks a program before it starts.
pub fn mark(path: &Path) {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let _ = xattr::set(path, "com.apple.quarantine", format!("0083;{secs:x};Sidekid;").as_bytes());
}

/// Shows it in Finder.
pub fn reveal(path: &Path) {
    let _ = Command::new("/usr/bin/open").arg("-R").arg(path).spawn();
}

/// Opens a text in the program for texts.
pub fn open_text(path: &Path) {
    let _ = Command::new("/usr/bin/open").arg("-t").arg(path).spawn();
}

pub fn microphone_help() -> String {
    t!("Your Mac is blocking the microphone. Turn on Sidekid in System Settings, Privacy & Security, Microphone.")
}

/// The version for the pc of the child that `build.sh` put into the app.
pub fn child_app() -> Option<Vec<u8>> {
    std::fs::read(std::env::current_exe().ok()?.parent()?.parent()?.join("Resources/update.bin")).ok()
}
