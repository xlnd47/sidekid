//! Just enough to compile elsewhere. Nobody uses Sidekid like this yet.

use std::path::{Path, PathBuf};

pub const ICON: [u8; 3] = [0xFF, 0xCB, 0x47];
pub const TOP: f64 = 16.0;

pub fn full_screen(window: &slint::Window, on: bool) {
    window.set_fullscreen(on);
}
pub fn dress(_: &slint::winit_030::winit::window::Window) {}
pub fn show_in_dock(_: bool) {}
pub fn is_active() -> bool {
    false
}
pub fn notch() -> f32 {
    0.0
}
fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}
pub fn settings_dir() -> PathBuf {
    home().join(".config/sidekid")
}
pub fn downloads() -> PathBuf {
    home().join("Downloads")
}
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}
pub fn language() -> String {
    std::env::var("LANG").unwrap_or_default()
}
pub fn ring() {}
pub fn chime() {}
pub fn mark(_: &Path) {}
pub fn reveal(_: &Path) {}
pub fn open_text(_: &Path) {}
pub fn microphone_help() -> String {
    String::new()
}
pub fn child_app() -> Option<Vec<u8>> {
    None
}
