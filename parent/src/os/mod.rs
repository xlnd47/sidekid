//! Everything that is different on macOS and on Windows. The rest of the app does not know where it runs.

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::*;
#[cfg(windows)]
pub mod setup;

#[cfg(not(any(windows, target_os = "macos")))]
mod other;
#[cfg(not(any(windows, target_os = "macos")))]
pub use other::*;

/// What is in the menu bar or next to the clock.
pub struct Place {
    /// The middle of our icon.
    pub x: f64,
    pub top: f64,
    pub bottom: f64,
}
