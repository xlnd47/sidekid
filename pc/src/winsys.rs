//! Processes, memory, disk, clipboard and turning on and off on Windows.

use crate::apps;
use anyhow::{Context, Result, bail};
use sidekid_lang::t;
use sidekid_proto::files::Place;
use sidekid_proto::{Group, Power, Snapshot};
use std::collections::HashMap;
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::Wdk::System::SystemInformation::{NtQuerySystemInformation, SystemProcessInformation};
use windows::Win32::Foundation::*;
use windows::Win32::NetworkManagement::IpHelper::*;
use windows::Win32::Networking::WinSock::{AF_INET, SOCKADDR_IN};
use windows::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Power::SetSuspendState;
use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR, w};

/// One process as Windows returns it for all processes at once.
/// That way the list never needs a handle to a game.
#[repr(C)]
struct ProcessInfo {
    next: u32,
    threads: u32,
    private_working_set: i64,
    _faults: u32,
    _threads_peak: u32,
    _cycles: u64,
    created: i64,
    user: i64,
    kernel: i64,
    name: UNICODE_STRING,
    _priority: i32,
    pid: usize,
    _parent: usize,
}

struct Proc {
    pid: u32,
    exe: String,
    /// Processor time in units of 100 ns.
    time: i64,
    created: i64,
    mem: u64,
}

fn all() -> Result<Vec<Proc>> {
    let mut buf: Vec<u64> = vec![0; 64 * 1024];
    loop {
        let mut need = 0u32;
        let bytes = (buf.len() * 8) as u32;
        let status =
            unsafe { NtQuerySystemInformation(SystemProcessInformation, buf.as_mut_ptr() as *mut c_void, bytes, &mut need) };
        if status == STATUS_INFO_LENGTH_MISMATCH && buf.len() < 8 * 1024 * 1024 {
            buf = vec![0; (need.max(bytes) as usize / 8) * 5 / 4 + 1024];
            continue;
        }
        status.ok().context(t!("could not get the list of programs"))?;
        break;
    }
    let (start, len) = (buf.as_ptr() as *const u8, buf.len() * 8);
    let (mut at, mut out) = (0usize, vec![]);
    while at + size_of::<ProcessInfo>() <= len {
        // SAFETY: Windows filled this part, it lies within the buffer and is 8 byte aligned.
        let p = unsafe { &*(start.add(at) as *const ProcessInfo) };
        let exe = if p.name.Buffer.is_null() {
            if p.pid == 0 { "Idle".into() } else { "System".into() }
        } else {
            // SAFETY: the name is in the same buffer and is `Length` bytes long.
            String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p.name.Buffer.0, p.name.Length as usize / 2) })
        };
        let mem = p.private_working_set.max(0) as u64;
        out.push(Proc { pid: p.pid as u32, exe, time: p.user + p.kernel, created: p.created, mem });
        if p.next == 0 {
            break;
        }
        at += p.next as usize;
    }
    Ok(out)
}

/// Remembers the previous measurement, because usage is always a difference.
#[derive(Default)]
pub struct Meter {
    last: HashMap<(u32, i64), i64>,
    at: Option<Instant>,
}

impl Meter {
    pub fn snapshot(&mut self) -> Result<Snapshot> {
        let procs = all()?;
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let elapsed = self.at.replace(Instant::now()).map(|t| t.elapsed().as_secs_f64()).filter(|s| *s > 0.05);
        let titles = titles();
        let mut groups: HashMap<String, Group> = HashMap::new();
        let mut now = HashMap::new();
        for p in procs.iter().filter(|p| p.pid != 0) {
            let before = self.last.get(&(p.pid, p.created)).copied();
            now.insert((p.pid, p.created), p.time);
            let cpu = match (elapsed, before) {
                (Some(s), Some(b)) => ((p.time - b).max(0) as f64 / 1e7 / s / cores * 100.0) as f32,
                _ => 0.0,
            };
            let g = groups.entry(p.exe.to_lowercase()).or_insert_with(|| Group { exe: p.exe.clone(), ..Default::default() });
            g.count += 1;
            g.cpu += cpu;
            g.mem += p.mem;
            if g.title.is_none() {
                g.title = titles.get(&p.pid).cloned();
            }
        }
        self.last = now;
        let mut groups: Vec<Group> = groups.into_values().collect();
        groups.sort_by(|a, b| b.mem.cmp(&a.mem));

        let mut mem = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let (mut free, mut total) = (0u64, 0u64);
        unsafe {
            GlobalMemoryStatusEx(&mut mem)?;
            let _ = GetDiskFreeSpaceExW(w!("C:\\"), Some(&mut free), Some(&mut total), None);
        }
        Ok(Snapshot {
            cpu: groups.iter().map(|g| g.cpu).sum::<f32>().min(100.0),
            mem_used: mem.ullTotalPhys - mem.ullAvailPhys,
            mem_total: mem.ullTotalPhys,
            disk_free: free,
            disk_total: total,
            uptime_secs: unsafe { GetTickCount64() } / 1000,
            groups,
        })
    }
}

/// Fixed disks and USB sticks, with their free space.
pub fn disks() -> Vec<Place> {
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask >> i & 1 == 1)
        .filter_map(|i| {
            let path = format!("{}:\\", (b'A' + i) as char);
            let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
            let root = PCWSTR(wide.as_ptr());
            let (mut free, mut total) = (0u64, 0u64);
            unsafe {
                if !matches!(GetDriveTypeW(root), REMOVABLE | FIXED) {
                    return None;
                }
                GetDiskFreeSpaceExW(root, Some(&mut free), Some(&mut total), None).ok()?;
            }
            Some(Place { name: path[..2].into(), path, disk: Some((free, total)) })
        })
        .collect()
}

/// All visible windows with a title: (window, process, title).
fn windows() -> Vec<(HWND, u32, String)> {
    unsafe extern "system" fn each(hwnd: HWND, list: LPARAM) -> BOOL {
        unsafe {
            let list = &mut *(list.0 as *mut Vec<(HWND, u32, String)>);
            let mut title = [0u16; 200];
            let n = if IsWindowVisible(hwnd).as_bool() { GetWindowTextW(hwnd, &mut title) } else { 0 };
            if n > 0 {
                let mut pid = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                list.push((hwnd, pid, String::from_utf16_lossy(&title[..n as usize])));
            }
            true.into()
        }
    }
    let mut list = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut list as *mut _ as isize));
    }
    list
}

pub fn titles() -> HashMap<u32, String> {
    // Windows come front to back; the front one counts.
    windows().into_iter().rev().map(|(_, pid, title)| (pid, title)).collect()
}

fn each_process(mut f: impl FnMut(u32, String)) {
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            f(e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..len]));
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
    }
}

/// The program name of every process, without opening it.
pub fn names() -> HashMap<u32, String> {
    let mut names = HashMap::new();
    each_process(|pid, exe| drop(names.insert(pid, exe)));
    names
}

pub fn running(exes: &[String]) -> Vec<String> {
    let mut found: Vec<String> = vec![];
    each_process(|_, exe| {
        if exes.iter().any(|e| e.eq_ignore_ascii_case(&exe)) && !found.contains(&exe) {
            found.push(exe);
        }
    });
    found
}

fn pids(exe: &str) -> Vec<u32> {
    let mut found = vec![];
    each_process(|pid, name| {
        if name.eq_ignore_ascii_case(exe) {
            found.push(pid);
        }
    });
    found
}

/// Politely: the same as clicking the close button, so a game can still save. Otherwise stop at once.
pub fn end(exe: &str, force: bool) -> Result<()> {
    if apps::is_system(exe) {
        bail!("{}", t!("{} is part of Windows", exe));
    }
    let pids = pids(exe);
    if pids.is_empty() {
        bail!("{}", t!("{} is no longer running", exe));
    }
    if !force {
        let open: Vec<HWND> = windows().into_iter().filter(|(_, pid, _)| pids.contains(pid)).map(|(h, ..)| h).collect();
        if open.is_empty() {
            bail!("{}", t!("{} has no window to close; use Stop now", apps::pretty(exe)));
        }
        for hwnd in open {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        return Ok(());
    }
    let mut stopped = 0;
    for pid in &pids {
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, *pid) {
                stopped += TerminateProcess(process, 1).is_ok() as usize;
                let _ = CloseHandle(process);
            }
        }
    }
    if stopped == 0 {
        bail!("{}", t!("Windows does not allow stopping {}", apps::pretty(exe)));
    }
    Ok(())
}

pub fn power(power: Power) -> Result<()> {
    let (flag, warning) = match power {
        Power::Sleep => {
            // Wait a moment, so the reply still reaches the Mac.
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(1));
                if !unsafe { SetSuspendState(false, false, false) } {
                    crate::log("cannot go to sleep");
                }
            });
            return Ok(());
        }
        Power::Off => ("/s", t!("The PC turns off in 20 seconds.")),
        Power::Restart => ("/r", t!("The PC restarts in 20 seconds.")),
    };
    crate::install::system_tool("shutdown", &[flag, "/t", "20", "/c", &warning])
}

// ---------------------------------------------------------------- Clipboard

/// Meanwhile this program stays in its own place in Windows.
struct Clipboard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

impl Clipboard {
    fn open() -> Result<Self> {
        let here = crate::doorwin::PLACE.lock().unwrap();
        // Another program may be holding it for a moment.
        for _ in 0..10 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(Self(here));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        bail!("{}", t!("the clipboard is busy"))
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

pub fn set_clipboard(text: &str) -> Result<()> {
    let wide: Vec<u16> = text.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain([0]).collect();
    let _open = Clipboard::open()?;
    unsafe {
        EmptyClipboard()?;
        let mem = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
        let to = GlobalLock(mem) as *mut u16;
        if to.is_null() {
            let _ = GlobalFree(Some(mem));
            bail!("{}", t!("not enough memory for the clipboard"));
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), to, wide.len());
        let _ = GlobalUnlock(mem);
        // From here on the memory belongs to Windows.
        if let Err(e) = SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(mem.0))) {
            let _ = GlobalFree(Some(mem));
            return Err(e.into());
        }
    }
    Ok(())
}

pub fn clipboard() -> Result<String> {
    let _open = Clipboard::open()?;
    unsafe {
        let data = GetClipboardData(CF_UNICODETEXT.0 as u32).ok().context(t!("there is no text on the clipboard"))?;
        let mem = HGLOBAL(data.0);
        let from = GlobalLock(mem) as *const u16;
        if from.is_null() {
            bail!("{}", t!("the clipboard cannot be read"));
        }
        let max = GlobalSize(mem) / 2;
        let len = (0..max).take_while(|i| *from.add(*i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(from, len));
        let _ = GlobalUnlock(mem);
        Ok(text.replace("\r\n", "\n"))
    }
}

// ---------------------------------------------------------------- Network card

/// The hardware address of the card the pc uses on the home network, to be able to wake it.
pub fn network_card(ip: std::net::Ipv4Addr) -> Option<[u8; 6]> {
    let mut size = 32 * 1024u32;
    let mut buf: Vec<u64> = vec![0; size as usize / 8];
    let head = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
    unsafe {
        if GetAdaptersAddresses(AF_INET.0 as u32, GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST, None, Some(head), &mut size) != 0 {
            return None;
        }
        let mut card = head;
        while let Some(c) = card.as_ref() {
            let mut addr = c.FirstUnicastAddress;
            while let Some(a) = addr.as_ref() {
                let v4 = &*(a.Address.lpSockaddr as *const SOCKADDR_IN);
                if v4.sin_addr.S_un.S_addr.to_ne_bytes() == ip.octets() && c.PhysicalAddressLength == 6 {
                    return c.PhysicalAddress[..6].try_into().ok();
                }
                addr = a.Next;
            }
            card = c.Next;
        }
    }
    None
}
