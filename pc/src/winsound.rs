//! The Windows volume mixer, the same way as the panel behind the speaker icon next to the clock.
//! This talks to the sound system of Windows itself; a game is never opened or touched for it.

use crate::platform::{Sound, Sounds, WINDOWS_SOUNDS};
use crate::winsys;
use anyhow::{Context, Result, bail};
use sidekid_lang::t;
use std::ptr::null;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::S_OK;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;
use windows::core::Interface;

const US: &str = "sidekid-pc.exe";

/// Every thread has to register with COM first.
struct Com(bool);

impl Com {
    fn new() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn devices() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.context(t!("the sound of Windows is not responding"))
}

fn default_device(all: &IMMDeviceEnumerator) -> Result<IMMDevice> {
    unsafe { all.GetDefaultAudioEndpoint(eRender, eConsole) }.context(t!("no speaker or headphones are connected"))
}

/// Everything in the volume mixer, on every speaker and pair of headphones.
/// Anything that disappears meanwhile is simply skipped.
fn each_session(all: &IMMDeviceEnumerator, mut f: impl FnMut(&str, u32, bool, &ISimpleAudioVolume)) -> Result<()> {
    let names = winsys::names();
    unsafe {
        let places = all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..places.GetCount()? {
            let manager = places.Item(i).and_then(|d| d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None));
            let Ok(sessions) = manager.and_then(|m| m.GetSessionEnumerator()) else { continue };
            for n in 0..sessions.GetCount().unwrap_or(0) {
                let control = sessions.GetSession(n).and_then(|s| s.cast::<IAudioSessionControl2>());
                let Ok(control) = control else { continue };
                let (Ok(state), Ok(volume)) = (control.GetState(), control.cast::<ISimpleAudioVolume>()) else { continue };
                if state == AudioSessionStateExpired {
                    continue;
                }
                let pid = control.GetProcessId().unwrap_or(0);
                let playing = state == AudioSessionStateActive;
                if control.IsSystemSoundsSession() == S_OK {
                    f(WINDOWS_SOUNDS, 0, playing, &volume);
                } else if let Some(exe) = names.get(&pid) {
                    f(exe, pid, playing, &volume);
                }
            }
        }
    }
    Ok(())
}

pub fn sounds() -> Result<Sounds> {
    let _com = Com::new();
    let all = devices()?;
    let main = default_device(&all)?;
    let titles = winsys::titles();
    let mut found = Sounds::default();
    unsafe {
        let total: IAudioEndpointVolume = main.Activate(CLSCTX_ALL, None)?;
        found.volume = total.GetMasterVolumeLevelScalar()?;
        found.muted = total.GetMute()?.as_bool();
        let name = main.OpenPropertyStore(STGM_READ).and_then(|s| s.GetValue(&PKEY_Device_FriendlyName));
        found.device = name.map(|n| n.to_string()).unwrap_or_default();
        each_session(&all, |exe, pid, playing, volume| {
            let (Ok(now), Ok(muted)) = (volume.GetMasterVolume(), volume.GetMute()) else { return };
            let muted = muted.as_bool();
            if exe.eq_ignore_ascii_case(US) {
                return;
            }
            let title = titles.get(&pid).cloned().unwrap_or_default();
            // A program with more than one stream counts as one.
            match found.apps.iter_mut().find(|a| a.exe.eq_ignore_ascii_case(exe)) {
                Some(a) => {
                    a.volume = a.volume.max(now);
                    a.muted &= muted;
                    a.playing |= playing;
                    if a.title.is_empty() {
                        a.title = title;
                    }
                }
                None => found.apps.push(Sound { exe: exe.into(), title, volume: now, muted, playing }),
            }
        })?;
    }
    Ok(found)
}

pub fn set(exe: Option<&str>, volume: f32, muted: Option<bool>) -> Result<()> {
    let _com = Com::new();
    let all = devices()?;
    let level = volume.clamp(0.0, 1.0);
    unsafe {
        let Some(exe) = exe else {
            let total: IAudioEndpointVolume = default_device(&all)?.Activate(CLSCTX_ALL, None)?;
            total.SetMasterVolumeLevelScalar(level, null())?;
            if let Some(muted) = muted {
                total.SetMute(muted, null())?;
            }
            return Ok(());
        };
        let mut done = 0;
        each_session(&all, |name, _, _, session| {
            if name.eq_ignore_ascii_case(exe) {
                let set = session.SetMasterVolume(level, null());
                let quiet = muted.map_or(Ok(()), |m| session.SetMute(m, null()));
                done += (set.is_ok() && quiet.is_ok()) as usize;
            }
        })?;
        if done == 0 {
            bail!("{}", t!("{} is not making any sound any more", crate::apps::pretty(exe)));
        }
    }
    Ok(())
}

pub fn own_voice_full() -> Result<()> {
    set(Some(US), 1.0, Some(false))
}
