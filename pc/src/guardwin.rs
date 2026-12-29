//! The helper for the secure screen of Windows: the consent question and the sign-in screen.
//!
//! Only something running as Windows itself (SYSTEM) can get at those. Therefore:
//! 1. on taking over, the ordinary program starts a task that only an administrator may start;
//! 2. that task (`launch`) puts this helper (`helper`) into the child's session;
//! 3. the helper listens on a pipe only administrators can reach, checks that the other side
//!    is our own program, and stops as soon as taking over ends.

use crate::guard::{Link, Picture, serve};
use crate::{pointer, session, win};
use anyhow::{Context, Result, bail};
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION};
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::core::{PCWSTR, PWSTR, w};

const PIPE: &str = r"\\.\pipe\SidekidConsent";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The program this process belongs to.
fn image_of(pid: u32) -> Result<PathBuf> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?;
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let asked = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(path.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        asked?;
        Ok(PathBuf::from(String::from_utf16_lossy(&path[..len as usize])))
    }
}

/// Only Windows itself can create a pipe owned by Windows itself. Asking for the program behind it
/// is not allowed: Windows shields processes with system rights, even from an administrator.
fn must_be_system(pipe: HANDLE) -> Result<()> {
    unsafe {
        let mut room = [0u64; 128];
        let size = size_of_val(&room) as u32;
        let about = PSECURITY_DESCRIPTOR(room.as_mut_ptr().cast());
        let mut need = 0;
        GetKernelObjectSecurity(pipe, OWNER_SECURITY_INFORMATION.0, Some(about), size, &mut need)
            .context("reading the owner of the pipe")?;
        let (mut owner, mut defaulted) = (PSID::default(), Default::default());
        GetSecurityDescriptorOwner(about, &mut owner, &mut defaulted)?;
        if owner.is_invalid() || !IsWellKnownSid(owner, WinLocalSystemSid).as_bool() {
            bail!("the pipe does not belong to Windows itself");
        }
        Ok(())
    }
}

fn must_be_us(pid: u32) -> Result<()> {
    let (them, us) = (image_of(pid)?, std::env::current_exe()?);
    let same = |a: &Path, b: &Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
    if !same(&them, &us) {
        bail!("unknown program on the pipe: {}", them.display());
    }
    Ok(())
}

// ---------------------------------------------------------------- The ordinary program

/// Waits for the helper. `wanted` turns false if it is no longer needed meanwhile.
pub fn connect(wanted: &Arc<AtomicBool>) -> Result<Link<File>> {
    for _ in 0..60 {
        if !wanted.load(Ordering::SeqCst) {
            bail!("no longer needed");
        }
        // The helper may know who we are, but may not act in our name.
        let open = File::options().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION.0).open(PIPE);
        if let Ok(pipe) = open {
            must_be_system(HANDLE(pipe.as_raw_handle()))?;
            return Ok(Link(pipe));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    bail!("the helper did not come")
}

// ---------------------------------------------------------------- The task: put the helper into the session

pub fn launch() -> Result<()> {
    session::start_beside_user("--guard-session").context("starting the helper")
}

// ---------------------------------------------------------------- The helper itself

pub fn helper() -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    // If nobody comes, nothing is left behind.
    let met = Arc::new(AtomicBool::new(false));
    let waiting = met.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(15));
        if !waiting.load(Ordering::SeqCst) {
            std::process::exit(0);
        }
    });
    let mut pipe = wait_for_us()?;
    met.store(true, Ordering::SeqCst);

    // One thread does everything, because a thread belongs to one desktop at a time.
    let place = std::cell::RefCell::new(session::FrontDesktop::default());
    serve(
        &mut pipe,
        || {
            place.borrow_mut().follow()?;
            let mut picture = None;
            win::gdi_grab(&mut |raw| {
                picture = Some(Picture { w: raw.w, h: raw.h, bgra: raw.bgra.to_vec() });
                Ok(())
            })?;
            picture.context("no picture")
        },
        |events| {
            if place.borrow_mut().follow().is_ok() {
                pointer::send(events);
            }
        },
    )
}

/// Opens the pipe, waits for the ordinary program and lets nobody else in.
fn wait_for_us() -> Result<File> {
    unsafe {
        // Only Windows itself and administrators; so the child's ordinary programs cannot get at it.
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("O:SYD:P(A;;GA;;;SY)(A;;GA;;;BA)"),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
        .context("the rights of the pipe")?;
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let name = wide(PIPE);
        let pipe = CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1 << 20,
            1 << 16,
            0,
            Some(&security),
        );
        let _ = LocalFree(Some(HLOCAL(descriptor.0)));
        if pipe.is_invalid() {
            bail!("the pipe already exists: {}", windows::core::Error::from_thread());
        }
        let file = File::from_raw_handle(pipe.0);
        if let Err(e) = ConnectNamedPipe(pipe, None)
            && e.code() != ERROR_PIPE_CONNECTED.to_hresult()
        {
            return Err(e).context("waiting for Sidekid");
        }
        let mut pid = 0;
        GetNamedPipeClientProcessId(pipe, &mut pid).context("who is on the pipe")?;
        must_be_us(pid).context("checking who is on the pipe")?;
        Ok(file)
    }
}
