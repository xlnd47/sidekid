//! The functions for the app, in the simplest form that Swift understands. Texts are UTF-8 and end with a zero.

use crate::{Phone, Start};
use sidekid_proto::{Bell, PairCode};
use std::ffi::{CStr, CString, c_char, c_void};

/// Whatever the app wants to get back with every message.
struct Owner(*mut c_void);
// The app promises that this may be used from every thread.
unsafe impl Send for Owner {}
unsafe impl Sync for Owner {}

unsafe fn text(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

/// Is this a complete pairing code?
///
/// # Safety
/// `code` is a text or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sidekid_code_is_right(code: *const c_char) -> bool {
    PairCode::parse(&unsafe { text(code) }).is_ok()
}

/// Null if the code is not right. `news` gets JSON, from any thread, until `sidekid_stop` has returned.
///
/// # Safety
/// The texts are texts or null (`road` is what a message of the kind `keep` gave, or null), and `owner` stays valid until after `sidekid_stop`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sidekid_start(
    code: *const c_char,
    child: *const c_char,
    language: *const c_char,
    road: *const c_char,
    name: *const c_char,
    owner: *mut c_void,
    news: extern "C" fn(*mut c_void, *const c_char),
) -> *mut Phone {
    let (code, child, language) = unsafe { (text(code), text(child), text(language)) };
    let (road, name) = unsafe { (text(road), text(name)) };
    let Ok(code) = PairCode::parse(&code) else { return std::ptr::null_mut() };
    sidekid_lang::set_child(&child);
    sidekid_lang::select(&language);
    let owner = Owner(owner);
    let start = Start { code, road: Some(road).filter(|r| !r.is_empty()), name, roundabout: false };
    Box::into_raw(Box::new(Phone::start(start, move |n| {
        let owner = &owner;
        if let Ok(json) = CString::new(serde_json::to_string(&n).unwrap_or_default()) {
            news(owner.0, json.as_ptr());
        }
    })))
}

/// # Safety
/// `phone` comes from `sidekid_start` and is not used again after this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sidekid_stop(phone: *mut Phone) {
    if !phone.is_null() {
        drop(unsafe { Box::from_raw(phone) });
    }
}

/// # Safety
/// `phone` comes from `sidekid_start`, `address` is a text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sidekid_try_address(phone: &Phone, address: *const c_char) {
    phone.try_address(&unsafe { text(address) });
}

#[unsafe(no_mangle)]
pub extern "C" fn sidekid_add_minutes(phone: &Phone, minutes: i32) {
    phone.add_minutes(minutes);
}

#[unsafe(no_mangle)]
pub extern "C" fn sidekid_answer(phone: &Phone, minutes: u16) {
    phone.answer(minutes);
}

/// # Safety
/// `words` is a text.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sidekid_say(phone: &Phone, words: *const c_char) {
    phone.say(&unsafe { text(words) });
}

/// How Apple can make this phone ring, for the pc. Null: not any more.
///
/// # Safety
/// `token` is null, or there are `len` bytes there.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sidekid_bell(phone: &Phone, token: *const u8, len: usize, sandbox: bool) {
    let token = (!token.is_null()).then(|| unsafe { std::slice::from_raw_parts(token, len) }.to_vec());
    phone.bell(token.map(|token| Bell { token, sandbox }));
}

#[unsafe(no_mangle)]
pub extern "C" fn sidekid_call(phone: &Phone, on: bool) {
    phone.call(on);
}

#[unsafe(no_mangle)]
pub extern "C" fn sidekid_mute(phone: &Phone, on: bool) {
    phone.mute(on);
}

/// How the call is going.
#[repr(C)]
pub struct CallNow {
    pub on: bool,
    pub secs: u64,
    pub child_speaks: bool,
    pub mic_blocked: bool,
}

#[unsafe(no_mangle)]
pub extern "C" fn sidekid_now(phone: &Phone) -> CallNow {
    let now = phone.now();
    let (secs, child_speaks, mic_blocked) = now.unwrap_or_default();
    CallNow { on: now.is_some(), secs, child_speaks, mic_blocked }
}
