//! What the app on a phone needs from Sidekid: the line to the pc, the play time and the call. No windows and no picture.
//! The app itself is in `phone/ios`, and talks to this through the few functions in `ffi`.

mod ffi;
mod line;

pub use line::{Mode, News, Phone, Start};
