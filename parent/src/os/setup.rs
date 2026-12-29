//! Puts the app itself on the Windows pc of the parent. One file, only for this account, so no administrator is needed.

use super::windows::known;
use anyhow::{Context, Result, bail};
use sidekid_lang::t;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile};
use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_Programs, IShellLinkW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PCWSTR, w};

const EXE: &str = "Sidekid.exe";
const INSTALLED: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Sidekid";
const RUN: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const NO_WINDOW: u32 = 0x0800_0000;

fn home() -> Result<PathBuf> {
    Ok(known(&FOLDERID_LocalAppData).context("no folder for programs")?.join("Programs").join("Sidekid"))
}

fn shortcut() -> Result<PathBuf> {
    Ok(known(&FOLDERID_Programs).context("no Start menu")?.join("Sidekid.lnk"))
}

/// Is there something to do before the app itself? `true` means: done, stop here.
pub fn before_start() -> Result<bool> {
    let me = std::env::current_exe()?;
    match std::env::args().nth(1).as_deref() {
        Some("--uninstall") => return uninstall().map(|()| true),
        // Without questions, for whoever installs it with a script.
        Some("--install") => return install(&me).map(|()| true),
        _ => {}
    }
    // Downloaded and opened: offer to put it in its place. A test build just runs.
    if cfg!(debug_assertions) || me.parent() == Some(&home()?) {
        return Ok(false);
    }
    let text = if home()?.join(EXE).exists() {
        t!("Update Sidekid on this PC to this version?")
    } else {
        t!(
            "Put Sidekid on this PC?\n\nThis is the app for you as a parent. It gets a place in the Start menu, and starts \
             together with Windows so your child can call you.\n\nIs this the PC of your child? Then choose No."
        )
    };
    match ask(&text, MB_YESNOCANCEL | MB_ICONQUESTION) {
        IDYES => install(&me).map(|()| true),
        // Just this once, without leaving anything behind.
        IDNO => Ok(false),
        _ => Ok(true),
    }
}

pub fn ask(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Sidekid"), style | MB_SETFOREGROUND) }
}

/// Asks the Sidekid that is open to stop, and gives it a moment.
fn stop_open_one() {
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, w!("Local\\SidekidQuit")) {
            let _ = SetEvent(event);
            std::thread::sleep(Duration::from_millis(1500));
        }
    }
}

fn install(me: &Path) -> Result<()> {
    let home = home()?;
    let exe = home.join(EXE);
    std::fs::create_dir_all(&home)?;
    stop_open_one();
    if me != exe {
        // The old one can need a little longer to let go of its file.
        let copied = (0..10).any(|_| std::fs::copy(me, &exe).inspect_err(|_| std::thread::sleep(Duration::from_millis(500))).is_ok());
        if !copied {
            bail!("{}", t!("Sidekid is still open. Close it and try again."));
        }
    }
    make_shortcut(&shortcut()?, &exe)?;
    let path = exe.to_string_lossy();
    registry(&["add", RUN, "/v", "Sidekid", "/t", "REG_SZ", "/d", &format!("\"{path}\" --quiet"), "/f"]);
    for (name, kind, value) in [
        ("DisplayName", "REG_SZ", "Sidekid"),
        ("DisplayIcon", "REG_SZ", &*path),
        ("UninstallString", "REG_SZ", &format!("\"{path}\" --uninstall")),
        ("NoModify", "REG_DWORD", "1"),
        ("NoRepair", "REG_DWORD", "1"),
    ] {
        registry(&["add", INSTALLED, "/v", name, "/t", kind, "/d", value, "/f"]);
    }
    Command::new(&exe).spawn().context("starting it")?;
    Ok(())
}

fn uninstall() -> Result<()> {
    if ask(&t!("Remove Sidekid from this PC? The link with your child's PC is forgotten too."), MB_YESNO | MB_ICONQUESTION) != IDYES {
        return Ok(());
    }
    stop_open_one();
    let _ = std::fs::remove_file(shortcut()?);
    registry(&["delete", RUN, "/v", "Sidekid", "/f"]);
    registry(&["delete", INSTALLED, "/f"]);
    let _ = std::fs::remove_dir_all(super::settings_dir());
    ask(&t!("Sidekid was removed from this PC."), MB_OK | MB_ICONINFORMATION);
    // A program cannot erase itself; this happens two seconds after we stop.
    let cmd = std::env::var("ComSpec").unwrap_or("C:\\Windows\\System32\\cmd.exe".into());
    let erase = format!("/C ping -n 3 127.0.0.1 >nul & rmdir /S /Q \"{}\"", home()?.display());
    Command::new(cmd).raw_arg(erase).creation_flags(NO_WINDOW).spawn()?;
    Ok(())
}

fn registry(args: &[&str]) {
    let _ = Command::new("reg.exe").args(args).creation_flags(NO_WINDOW).output();
}

fn make_shortcut(at: &Path, exe: &Path) -> Result<()> {
    let wide = |p: &Path| p.to_string_lossy().encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (at, exe) = (wide(at), wide(exe));
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(exe.as_ptr()))?;
        link.cast::<IPersistFile>()?.Save(PCWSTR(at.as_ptr()), true)?;
    }
    Ok(())
}
