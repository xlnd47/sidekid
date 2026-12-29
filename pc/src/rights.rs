//! Who may do what on Windows. The program often runs with administrator rights, and then the smallest detour through a
//! place where others can write is a way in. So: folders that only administrators can change, tools and folders asked
//! from Windows itself and not from the environment, and files handled with the ordinary rights of the user.

use anyhow::{Context, Result, bail};
use sidekid_lang::t;
use std::any::Any;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::CreateDirectoryW;
use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
use windows::core::{PCWSTR, w};

/// Only administrators and Windows itself.
pub const PRIVATE: PCWSTR = w!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)");
/// Everyone on this pc can put something in it.
pub const SHARED: PCWSTR = w!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;BU)");

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

/// Makes a folder that has these rights from the very first moment. Fails if something is already there.
pub fn make_folder(path: &Path, rights: PCWSTR) -> Result<()> {
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(rights, SDDL_REVISION_1, &mut descriptor, None)?;
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let made = CreateDirectoryW(PCWSTR(wide(path).as_ptr()), Some(&security));
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        made.with_context(|| format!("cannot make {}", path.display()))
    }
}

/// A tool from the folder of Windows itself. `%SystemRoot%` would not do: every account can change that for itself.
pub fn system32(file: &str) -> PathBuf {
    let mut path = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut path)) } as usize;
    let dir = if len == 0 || len > path.len() { "C:\\Windows\\System32".into() } else { String::from_utf16_lossy(&path[..len]) };
    PathBuf::from(dir).join(file)
}

/// Every account can change its own environment, and Windows looks there for some of its folders. So with administrator
/// rights the names that matter get the values of the pc itself. Only at the very start, before there are threads.
pub fn trust_no_environment() {
    const NAMES: &[&str] = &[
        "ALLUSERSPROFILE", "CommonProgramFiles", "CommonProgramFiles(x86)", "CommonProgramW6432", "ComSpec", "Path", "PATHEXT",
        "ProgramData", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "PUBLIC", "SystemDrive", "SystemRoot", "windir",
    ];
    unsafe {
        let mut block = std::ptr::null_mut();
        if CreateEnvironmentBlock(&mut block, None, false).is_err() {
            return;
        }
        // One text after the other, each closed by a zero, and an empty one at the end.
        let mut at = block as *const u16;
        while *at != 0 {
            let len = (0..).find(|i| *at.add(*i) == 0).unwrap_or(0);
            let line = String::from_utf16_lossy(std::slice::from_raw_parts(at, len));
            if let Some((name, value)) = line.split_once('=')
                && NAMES.iter().any(|n| n.eq_ignore_ascii_case(name))
            {
                std::env::set_var(name, value);
            }
            at = at.add(len + 1);
        }
        let _ = DestroyEnvironmentBlock(block);
    }
}

/// Can whoever is signed in become administrator with a simple yes? Then the program runs with those rights too.
pub fn administrator_account() -> bool {
    if crate::win::elevated() {
        // Unless someone else typed their password: then these rights are not from the account at the desktop.
        return at_own_desktop();
    }
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let (mut kind, mut need) = (TOKEN_ELEVATION_TYPE::default(), 0);
        let size = size_of::<TOKEN_ELEVATION_TYPE>() as u32;
        let asked = GetTokenInformation(token, TokenElevationType, Some((&raw mut kind).cast()), size, &mut need);
        let _ = CloseHandle(token);
        asked.is_ok() && kind == TokenElevationTypeLimited
    }
}

struct Ordinary;

impl Drop for Ordinary {
    fn drop(&mut self) {
        // Going on with the wrong rights would be worse than stopping; Windows starts us again.
        if unsafe { RevertToSelf() }.is_err() {
            std::process::abort();
        }
    }
}

/// The rights of the desktop, which are the ordinary ones of whoever is signed in.
fn desktop_token(access: TOKEN_ACCESS_MASK) -> Result<HANDLE> {
    unsafe {
        let shell = GetShellWindow();
        let mut pid = 0;
        if shell.is_invalid() || GetWindowThreadProcessId(shell, Some(&mut pid)) == 0 {
            bail!("{}", t!("nobody is signed in on the PC"));
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).context("the desktop")?;
        let mut token = HANDLE::default();
        let opened = OpenProcessToken(process, access, &mut token);
        let _ = CloseHandle(process);
        opened.context("the rights of the user")?;
        Ok(token)
    }
}

/// Which account a token belongs to: a `TOKEN_USER` with the account number behind it. On the heap, because the
/// first part points to the second.
fn account_of(token: HANDLE) -> Option<Vec<u64>> {
    let mut room = vec![0u64; 16];
    let mut need = 0;
    let size = size_of_val(&room[..]) as u32;
    let asked = unsafe { GetTokenInformation(token, TokenUser, Some(room.as_mut_ptr().cast()), size, &mut need) };
    asked.is_ok().then_some(room)
}

/// Do we run in the account that is signed in at the desktop? If we cannot tell, then no.
pub fn at_own_desktop() -> bool {
    unsafe {
        let mut own = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut own).is_err() {
            return false;
        }
        let mine = account_of(own);
        let _ = CloseHandle(own);
        let Ok(desktop) = desktop_token(TOKEN_QUERY) else { return false };
        let theirs = account_of(desktop);
        let _ = CloseHandle(desktop);
        let (Some(mine), Some(theirs)) = (mine, theirs) else { return false };
        let number = |room: &[u64]| (*room.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        EqualSid(number(&mine), number(&theirs)).is_ok()
    }
}

/// Gives this thread the ordinary rights of whoever is signed in until the result is dropped.
pub fn as_the_user() -> Result<Box<dyn Any>> {
    if !crate::win::elevated() {
        return Ok(Box::new(()));
    }
    let token = desktop_token(TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_IMPERSONATE)?;
    unsafe {
        let done = ImpersonateLoggedOnUser(token);
        let _ = CloseHandle(token);
        done.context("taking the rights of the user")?;
        Ok(Box::new(Ordinary))
    }
}
