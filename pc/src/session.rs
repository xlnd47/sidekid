//! The secure screen of Windows (the consent question, the sign-in screen). Windows shows it on another desktop than the
//! ordinary one, and every thread belongs to one desktop. So: which desktop is in front, how do we get there, and how does
//! a program with the rights of Windows itself get into the session at the screen.

use anyhow::{Context, Result, bail};
use std::ffi::OsString;
use std::os::windows::ffi::OsStrExt;
use windows::Win32::Foundation::*;
use windows::Win32::Security::*;
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{Owned, PCWSTR, PWSTR};

/// The desktop that receives mouse and keyboard now. Closes by itself.
fn input_desktop(access: u32) -> windows::core::Result<Owned<HDESK>> {
    // SAFETY: this handle is ours alone.
    unsafe { Ok(Owned::new(OpenInputDesktop(Default::default(), false, DESKTOP_ACCESS_FLAGS(access))?)) }
}

/// Is Windows showing another desktop than the ordinary one?
pub fn is_shielded() -> bool {
    // An ordinary program is kept out of the secure desktop, so being refused is an answer too.
    let Ok(desktop) = input_desktop(DESKTOP_READOBJECTS.0) else { return true };
    let mut name = [0u16; 256];
    let size = size_of_val(&name) as u32;
    let asked = unsafe { GetUserObjectInformationW(HANDLE(desktop.0), UOI_NAME, Some(name.as_mut_ptr().cast()), size, None) };
    let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
    asked.is_ok() && !String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case("Default")
}

/// Keeps the calling thread on the desktop that is in front.
#[derive(Default)]
pub struct FrontDesktop {
    /// Where the thread is now, if we brought it there. Windows refuses to close a desktop as long as a thread is on it,
    /// so the last one stays open until the program ends.
    here: Option<Owned<HDESK>>,
}

impl FrontDesktop {
    /// Moves the thread to the desktop that receives input at this moment, to look at it and to send input.
    pub fn follow(&mut self) -> Result<()> {
        // Microsoft does not say which right simulated input needs; playing back is the one that is about input.
        const LOOK_AND_SEND: u32 = DESKTOP_READOBJECTS.0 | DESKTOP_WRITEOBJECTS.0 | DESKTOP_JOURNALPLAYBACK.0;
        let front =
            input_desktop(GENERIC_ALL.0).or_else(|_| input_desktop(LOOK_AND_SEND)).context("opening the desktop in front")?;
        // If this fails the thread is still on the old one, and only the new one is closed.
        unsafe { SetThreadDesktop(*front) }.context("moving to the desktop in front")?;
        // Only now nobody is on the old one any more, and it closes here.
        self.here = Some(front);
        Ok(())
    }
}

/// Switches on a privilege that this process has, but that is asleep.
fn wake_privilege(token: HANDLE, name: PCWSTR) -> Result<()> {
    unsafe {
        let mut wanted = TOKEN_PRIVILEGES { PrivilegeCount: 1, ..Default::default() };
        LookupPrivilegeValueW(None, name, &mut wanted.Privileges[0].Luid)?;
        wanted.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        AdjustTokenPrivileges(token, false, Some(&wanted), 0, None, None)?;
        // Windows also calls it a success when we do not have the privilege at all.
        if GetLastError() == ERROR_NOT_ALL_ASSIGNED {
            bail!("only Windows itself has this right");
        }
        Ok(())
    }
}

/// Starts this same program once more, with the same rights, but in the session at the screen of the pc.
/// Only works when we run as Windows itself (SYSTEM). Does not wait for it.
pub fn start_beside_user(argument: &str) -> Result<()> {
    unsafe {
        let session = WTSGetActiveConsoleSessionId();
        if session == u32::MAX {
            bail!("nobody is at the screen of the pc");
        }

        let mut own = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ADJUST_PRIVILEGES, &mut own)
            .context("our own rights")?;
        let own = Owned::new(own);
        // A copy, because the session is part of it. Made before the privileges wake up: the new program has no use for those.
        let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID;
        let mut there = HANDLE::default();
        DuplicateTokenEx(*own, access, None, SecurityAnonymous, TokenPrimary, &mut there).context("copying our rights")?;
        let there = Owned::new(there);

        // The first is for choosing the session, the other two for starting something with a token.
        for name in [SE_TCB_NAME, SE_ASSIGNPRIMARYTOKEN_NAME, SE_INCREASE_QUOTA_NAME] {
            wake_privilege(*own, name).with_context(|| format!("the privilege {}", name.display()))?;
        }
        SetTokenInformation(*there, TokenSessionId, (&raw const session).cast(), size_of_val(&session) as u32)
            .context("choosing the session at the screen")?;

        let exe = std::env::current_exe()?;
        let mut line = OsString::from("\"");
        line.push(&exe);
        line.push("\" ");
        line.push(argument);
        let program: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
        let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            dwFlags: STARTF_USESHOWWINDOW,
            wShowWindow: SW_HIDE.0 as u16,
            ..Default::default()
        };
        let start = |flags| {
            // Windows may write in the command line, so every attempt gets a fresh one.
            let mut line: Vec<u16> = line.encode_wide().chain([0]).collect();
            let mut started = PROCESS_INFORMATION::default();
            CreateProcessAsUserW(
                Some(*there),
                PCWSTR(program.as_ptr()),
                Some(PWSTR(line.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW | flags,
                None,
                None,
                &startup,
                &mut started,
            )?;
            // It lives on without these.
            drop((Owned::new(started.hThread), Owned::new(started.hProcess)));
            windows::core::Result::Ok(())
        };
        // The end of the task must not be the end of the new program. If the task does not let go, it is worth trying anyway.
        start(CREATE_BREAKAWAY_FROM_JOB).or_else(|_| start(Default::default())).context("starting in the session at the screen")
    }
}
