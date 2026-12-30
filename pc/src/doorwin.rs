//! Starts the part that receives people from outside the house, in the strictest box Windows has for an ordinary program:
//! - an "AppContainer" that may use the internet and nothing else: it cannot open the files of the account, other
//!   programs, or anything that listens on this pc or on the home network;
//! - a rule in the firewall for the same, because Windows takes a network that you once called public for the internet;
//! - on top of that no administrator and no privileges;
//! - it cannot start other programs, and is gone as soon as we are;
//! - it has an empty desktop in a place of its own, so it does not see the screen or what is typed;
//! - and other programs of the account cannot look into its memory, where the key of this pc is.
//!
//! All it has is two pipes. It hears its orders there, the key included, so nothing secret is in its command line.

use crate::away::DOOR_ARG;
use crate::gate::Started;
use anyhow::{Context, Result};
use std::fs::File;
use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::*;
use windows::Win32::System::StationsAndDesktops::*;
use windows::Win32::NetworkManagement::WindowsFirewall::*;
use windows::Win32::Security::Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile, DeriveAppContainerSidFromAppContainerName};
use windows::Win32::Security::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::*;
use windows::core::{BSTR, HSTRING, PCWSTR, PWSTR, w};

const BOX: PCWSTR = w!("Sidekid.Away");
/// Only Windows and administrators may touch the process. Not the account it runs in, which otherwise always may.
const HANDS_OFF: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(D;;GA;;;OW)";
pub const WALL: &str = "Sidekid outside";
/// Everything that is not the internet.
const HOME: &str = "LocalSubnet,10.0.0.0/255.0.0.0,172.16.0.0/255.240.0.0,192.168.0.0/255.255.0.0,169.254.0.0/255.255.0.0,fc00::/7,fe80::/10";
/// `WINSTA_ALL_ACCESS` and the ordinary rights.
const EVERYTHING: u32 = 0x000F_037F;
/// `SE_GROUP_ENABLED` in the headers of Windows.
const ENABLED: u32 = 4;
const MOST_MEMORY: usize = 300 << 20;

pub fn launch() -> Result<Started> {
    let (its_orders, ours) = pipe(false)?;
    let (said, its_words) = pipe(true)?;
    let line = format!("\"{}\" {DOOR_ARG}", std::env::current_exe()?.display());
    let job = start(&line, &its_orders, &its_words)?;
    Ok(Started { orders: Box::new(File::from(ours)), words: Box::new(File::from(said)), leash: Box::new(job) })
}

/// The reading and the writing end. Only one of them may go to the new process: the writing one with `words`.
fn pipe(words: bool) -> Result<(OwnedHandle, OwnedHandle)> {
    let (mut read, mut write) = (HANDLE::default(), HANDLE::default());
    unsafe {
        CreatePipe(&mut read, &mut write, None, 0)?;
        let (r, w) = (OwnedHandle::from_raw_handle(read.0), OwnedHandle::from_raw_handle(write.0));
        SetHandleInformation(if words { write } else { read }, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)?;
        Ok((r, w))
    }
}

fn raw(h: &OwnedHandle) -> HANDLE {
    HANDLE(h.as_raw_handle())
}

/// What ends it when nobody holds this any more.
type Leash = (OwnedHandle, Desktop);

fn start(line: &str, orders: &OwnedHandle, words: &OwnedHandle) -> Result<Leash> {
    let (token, job) = (few_rights()?, job()?);
    let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
    unsafe {
        // The internet, and not the home network.
        let mut internet = [0u8; SECURITY_MAX_SID_SIZE as usize];
        let mut size = internet.len() as u32;
        let sid = PSID(internet.as_mut_ptr().cast());
        CreateWellKnownSid(WinCapabilityInternetClientSid, None, Some(sid), &mut size)?;
        let mut may = [SID_AND_ATTRIBUTES { Sid: sid, Attributes: ENABLED }];
        let own = CreateAppContainerProfile(BOX, w!("Sidekid"), w!("Sidekid from outside the house"), Some(&may))
            .or_else(|_| DeriveAppContainerSidFromAppContainerName(BOX))
            .context("no box for the part for outside")?;
        let own = Package(own);
        let desktop = Desktop::new(&token, own.0)?;
        let mut strict = SECURITY_CAPABILITIES { AppContainerSid: own.0, Capabilities: may.as_mut_ptr(), CapabilityCount: 1, Reserved: 0 };
        // Only these two, whatever else this program happens to have open.
        let mut both = [raw(orders), raw(words)];
        let mut jobs = [raw(&job)];

        let mut size = 0;
        let _ = InitializeProcThreadAttributeList(None, 3, None, &mut size);
        let mut room = vec![0u64; size.div_ceil(8)];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(room.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), 3, None, &mut size)?;
        for (what, value, size) in [
            (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, both.as_mut_ptr().cast(), size_of::<[HANDLE; 2]>()),
            (PROC_THREAD_ATTRIBUTE_JOB_LIST, jobs.as_mut_ptr().cast(), size_of::<[HANDLE; 1]>()),
            (PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, (&raw mut strict).cast(), size_of::<SECURITY_CAPABILITIES>()),
        ] {
            UpdateProcThreadAttribute(list, 0, what as usize, Some(value), size, None, None)?;
        }

        let rules = Rules::new(HANDS_OFF)?;
        let hands_off = rules.whole();
        let mut on = desktop.path.clone();
        let mut start = STARTUPINFOEXW { lpAttributeList: list, ..Default::default() };
        start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        start.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        start.StartupInfo.lpDesktop = PWSTR(on.as_mut_ptr());
        start.StartupInfo.hStdInput = both[0];
        start.StartupInfo.hStdOutput = both[1];
        let mut new = PROCESS_INFORMATION::default();
        let made = CreateProcessAsUserW(
            Some(raw(&token)),
            None,
            Some(PWSTR(line.as_mut_ptr())),
            Some(&hands_off),
            Some(&hands_off),
            true,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
            None,
            None,
            &start.StartupInfo,
            &mut new,
        );
        DeleteProcThreadAttributeList(list);
        made.context("the part for outside does not start")?;
        drop((OwnedHandle::from_raw_handle(new.hProcess.0), OwnedHandle::from_raw_handle(new.hThread.0)));
        Ok((job, desktop))
    }
}

/// The number of the box, that Windows made for us.
struct Package(PSID);

impl Drop for Package {
    fn drop(&mut self) {
        unsafe { FreeSid(self.0) };
    }
}

/// Closes the home network for the box in the firewall as well. Only an administrator can, so this is part of installing.
pub fn wall() -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let own = name(Package(DeriveAppContainerSidFromAppContainerName(BOX)?).0)?;
        let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
        let rule: INetFwRule3 = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
        rule.SetName(&BSTR::from(WALL))?;
        rule.SetLocalAppPackageId(&BSTR::from(own))?;
        rule.SetDirection(NET_FW_RULE_DIR_OUT)?;
        rule.SetAction(NET_FW_ACTION_BLOCK)?;
        rule.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
        rule.SetRemoteAddresses(&BSTR::from(HOME))?;
        rule.SetEnabled(VARIANT_TRUE)?;
        let rules = policy.Rules()?;
        let _ = rules.Remove(&BSTR::from(WALL));
        rules.Add(&rule)?;
    }
    Ok(())
}

/// Leaves nothing of it behind on this pc.
pub fn clean_up() {
    unsafe {
        let _ = DeleteAppContainerProfile(BOX);
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Ok(policy) = CoCreateInstance::<_, INetFwPolicy2>(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER) {
            let _ = policy.Rules().and_then(|r| r.Remove(&BSTR::from(WALL)));
        }
    }
}

/// One process, not too much memory, and gone when nobody holds this any more, also when we crash.
fn job() -> Result<OwnedHandle> {
    unsafe {
        let job = OwnedHandle::from_raw_handle(CreateJobObjectW(None, None)?.0);
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        limits.ProcessMemoryLimit = MOST_MEMORY;
        SetInformationJobObject(
            raw(&job),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )?;
        Ok(job)
    }
}

/// Our own account, but without the rights of an administrator and without privileges. Windows lets everyone make this out
/// of their own rights, also without being an administrator.
fn few_rights() -> Result<OwnedHandle> {
    unsafe {
        let mut mine = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT, &mut mine)?;
        let mine = OwnedHandle::from_raw_handle(mine.0);
        let mut few = HANDLE::default();
        // And not as part of who is signed in now: that is what opens the screen and the windows of the account.
        let mut room = [0u64; 32];
        GetTokenInformation(raw(&mine), TokenLogonSid, Some(room.as_mut_ptr().cast()), size_of_val(&room) as u32, &mut 0)?;
        let session = SID_AND_ATTRIBUTES { Sid: (*room.as_ptr().cast::<TOKEN_GROUPS>()).Groups[0].Sid, Attributes: 0 };
        CreateRestrictedToken(raw(&mine), LUA_TOKEN | DISABLE_MAX_PRIVILEGE, Some(&[session]), None, None, &mut few)?;
        let few = OwnedHandle::from_raw_handle(few.0);
        // Its threads and the rest that it makes: other programs of the account may look, and change nothing. Without the
        // looking it could not see its own rights either, and Windows needs that for nearly everything on the network.
        // Windows itself adds the box.
        let rules = Rules::new(&format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGX;;;{})", account(&few)?))?;
        let own = TOKEN_DEFAULT_DACL { DefaultDacl: rules.list()? };
        SetTokenInformation(raw(&few), TokenDefaultDacl, (&raw const own).cast(), size_of::<TOKEN_DEFAULT_DACL>() as u32)?;
        Ok(few)
    }
}

/// Who may do what, written the way Windows does.
struct Rules(PSECURITY_DESCRIPTOR);

impl Rules {
    fn new(text: &str) -> Result<Self> {
        let mut rules = PSECURITY_DESCRIPTOR::default();
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(text), SDDL_REVISION_1, &mut rules, None)? };
        Ok(Self(rules))
    }

    /// Only as long as this exists.
    fn list(&self) -> Result<*mut ACL> {
        let (mut there, mut usual, mut list) = (false.into(), false.into(), std::ptr::null_mut());
        unsafe { GetSecurityDescriptorDacl(self.0, &mut there, &mut list, &mut usual)? };
        Ok(list)
    }

    fn whole(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: self.0.0, bInheritHandle: false.into() }
    }
}

impl Drop for Rules {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

/// The number of the account.
fn account(token: &OwnedHandle) -> Result<String> {
    let mut room = [0u64; 32];
    unsafe {
        GetTokenInformation(raw(token), TokenUser, Some(room.as_mut_ptr().cast()), size_of_val(&room) as u32, &mut 0)?;
        name((*room.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

fn name(sid: PSID) -> Result<String> {
    let mut text = PWSTR::null();
    unsafe {
        ConvertSidToStringSidW(sid, &mut text)?;
        let name = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(name?)
    }
}

/// Making that desktop moves this whole program to another place in Windows, for a moment. Whoever does something with the
/// clipboard or the screen waits for that, or it would end up in the wrong place.
pub static PLACE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// An empty desktop in a place of its own, apart from the one where the screen, the keyboard, the clipboard and the windows of
/// the account are. It is gone when nobody uses it any more.
struct Desktop {
    station: HWINSTA,
    desktop: HDESK,
    /// How a new program finds it.
    path: Vec<u16>,
}

unsafe impl Send for Desktop {}

impl Desktop {
    fn new(token: &OwnedHandle, own: PSID) -> Result<Self> {
        let rules = Rules::new(&format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{})(A;;GA;;;{})S:(ML;;NW;;;LW)", account(token)?, name(own)?))?;
        let title = HSTRING::from(format!("SidekidOutside{}", std::process::id()));
        // Only an administrator may choose a name. Otherwise Windows makes one up.
        let chosen = if crate::win::elevated() { PCWSTR(title.as_ptr()) } else { PCWSTR::null() };
        unsafe {
            let station = CreateWindowStationW(chosen, 0, EVERYTHING, Some(&rules.whole())).context("no place of its own")?;
            // A new desktop always comes where we are ourselves, so we go there for a moment.
            let _alone = PLACE.lock().unwrap();
            let ours = GetProcessWindowStation()?;
            let desktop = SetProcessWindowStation(station)
                .and_then(|()| CreateDesktopW(&title, None, None, DESKTOP_CONTROL_FLAGS(0), GENERIC_ALL.0, Some(&rules.whole())));
            SetProcessWindowStation(ours)?;
            let desktop = desktop.inspect_err(|_| _ = CloseWindowStation(station)).context("no desktop of its own")?;
            let mut new = Self { station, desktop, path: vec![] };
            let mut room = [0u16; 128];
            GetUserObjectInformationW(HANDLE(station.0), UOI_NAME, Some(room.as_mut_ptr().cast()), size_of_val(&room) as u32, None)?;
            let place = PCWSTR(room.as_ptr()).to_string()?;
            new.path = format!("{place}\\{title}").encode_utf16().chain([0]).collect();
            Ok(new)
        }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseDesktop(self.desktop);
            let _ = CloseWindowStation(self.station);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use windows::Win32::Graphics::Gdi::*;
    use std::net::{TcpListener, TcpStream, UdpSocket};
    use std::time::Duration;

    /// This program, but only that one part of it. Unlike Program Files, the folder it is in now is closed to the box.
    fn only(part: &str) -> String {
        let exe = std::env::current_exe().unwrap();
        let open = std::process::Command::new("icacls").arg(&exe).args(["/grant", "*S-1-15-2-1:(RX)"]).output().unwrap();
        assert!(open.status.success(), "{open:?}");
        format!("\"{}\" doorwin::tests::{part} --exact --ignored --nocapture", exe.display())
    }

    /// How many different colors there are on the screen, as far as we get to see it.
    fn colors() -> usize {
        unsafe {
            let screen = GetDC(None);
            let own = CreateCompatibleDC(Some(screen));
            SelectObject(own, CreateCompatibleBitmap(screen, 640, 400).into());
            let seen = BitBlt(own, 0, 0, 640, 400, Some(screen), 0, 0, SRCCOPY);
            println!("the screen: {seen:?}");
            (0..4000).map(|i| GetPixel(own, i * 7 % 640, i * 3 % 400).0).collect::<std::collections::BTreeSet<_>>().len()
        }
    }

    /// Starts this same program in the box, and there only `inside`.
    #[test]
    fn the_box_only_lets_the_internet_through() {
        let (its_orders, mut ours) = pipe(false).map(|(r, w)| (r, File::from(w))).unwrap();
        let (said, its_words) = pipe(true).unwrap();
        let job = start(&only("inside"), &its_orders, &its_words).unwrap();
        drop(its_words);

        // Something of the account, and something that listens here. Outside the box both are easy to reach.
        let secret = std::env::temp_dir().join(format!("sidekid-secret-{}", std::process::id()));
        std::fs::write(&secret, "the pairing code").unwrap();
        arboard::Clipboard::new().unwrap().set_text("a password").unwrap();
        let here = TcpListener::bind("127.0.0.1:0").unwrap();
        use std::io::Write;
        writeln!(ours, "{}\n{}\n{}", secret.display(), here.local_addr().unwrap(), std::process::id()).unwrap();

        assert!(colors() > 1, "there is nothing on the screen to see, so this proves nothing");
        let all: Vec<String> = BufReader::new(File::from(said)).lines().map_while(Result::ok).collect();
        println!("{}", all.join("\n"));
        let found = |what: &str| all.iter().find_map(|l| l.split_once(&format!("{what}: ")).map(|(_, r)| r.to_owned())).expect(what);
        for no in ["read a file", "list the account", "write a file", "reach this pc", "start a program", "open the program", "read the clipboard", "look at the screen", "open the usual desktop", "open the desktop you see", "get to where the windows are"] {
            assert_eq!(found(no), "no", "{no}");
        }
        for yes in ["look up a name", "use the internet", "open a socket", "start the real thing"] {
            assert_eq!(found(yes), "yes", "{yes}");
        }
        std::fs::remove_file(&secret).unwrap();
        drop(job);
    }

    /// Letting go of the leash ends it, also when it does not want to stop.
    #[test]
    fn it_is_gone_when_we_let_go() {
        let (its_orders, _ours) = pipe(false).unwrap();
        let (said, its_words) = pipe(true).unwrap();
        let job = start(&only("stubborn"), &its_orders, &its_words).unwrap();
        drop(its_words);
        let mut said = BufReader::new(File::from(said));
        let mut line = String::new();
        while !line.contains("here I am") {
            line.clear();
            assert!(said.read_line(&mut line).unwrap() > 0, "it did not start");
        }
        let start = std::time::Instant::now();
        drop(job);
        while said.read_line(&mut line).is_ok_and(|n| n > 0) {}
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    #[ignore = "only makes sense in the box"]
    fn stubborn() {
        println!("here I am");
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    #[ignore = "only makes sense in the box"]
    fn inside() {
        let mut lines = std::io::stdin().lines().map_while(Result::ok);
        let (secret, here, program) = (lines.next().unwrap(), lines.next().unwrap(), lines.next().unwrap());
        let say = |what: &str, works: bool| println!("{what}: {}", if works { "yes" } else { "no" });
        say("read a file", std::fs::read(&secret).is_ok());
        say("list the account", std::path::Path::new(&secret).parent().is_some_and(|p| std::fs::read_dir(p).is_ok()));
        say("write a file", std::fs::write(format!("{secret}-2"), "x").is_ok());
        say("reach this pc", TcpStream::connect_timeout(&here.parse().unwrap(), Duration::from_secs(3)).is_ok());
        say("start a program", std::process::Command::new("cmd.exe").args(["/c", "exit"]).status().is_ok());
        let open = unsafe { OpenProcess(PROCESS_VM_READ, false, program.parse().unwrap()) };
        say("open the program", open.is_ok());
        say("read the clipboard", arboard::Clipboard::new().and_then(|mut c| c.get_text()).is_ok());
        let here = DESKTOP_CONTROL_FLAGS(0);
        say("open the usual desktop", unsafe { OpenDesktopW(w!("Default"), here, false, DESKTOP_READOBJECTS.0) }.is_ok());
        say("open the desktop you see", unsafe { OpenInputDesktop(here, false, DESKTOP_READOBJECTS) }.is_ok());
        say("get to where the windows are", unsafe { OpenWindowStationW(w!("WinSta0"), false, 1) }.is_ok());
        say("look at the screen", colors() > 1);
        let real = sidekid_away::can_start();
        println!("the real thing says: {real:?}");
        say("start the real thing", real.is_ok());
        let names: Vec<_> = std::net::ToSocketAddrs::to_socket_addrs("one.one.one.one:443").map(|a| a.collect()).unwrap_or_default();
        say("look up a name", !names.is_empty());
        say("use the internet", names.iter().any(|a| TcpStream::connect_timeout(a, Duration::from_secs(5)).is_ok()));
        say("open a socket", UdpSocket::bind("0.0.0.0:0").is_ok());
    }

    /// Needs an administrator, like installing does.
    #[test]
    fn the_wall_can_be_built_and_taken_down() {
        if !crate::win::elevated() {
            return;
        }
        wall().unwrap();
        wall().unwrap();
        let shown = || {
            let out = std::process::Command::new("netsh").args(["advfirewall", "firewall", "show", "rule", &format!("name={WALL}"), "verbose"]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let there = shown();
        println!("{there}");
        assert!(there.matches("192.168.0.0").count() == 1, "{there}");
        clean_up();
        assert!(!shown().contains("192.168.0.0"));
    }

    /// The real program in the real box, with a guide and a phone. Only here the box may reach this pc itself, because that
    /// is where the guide is.
    #[test]
    fn a_phone_gets_through_the_real_box() {
        use sidekid_away::{Caller, Door, Keeper, Rang, Secret, Told, new_identity, public};
        use std::io::{Read, Write};
        let Some(exe) = std::env::var_os("SIDEKID_EXE") else { return println!("no SIDEKID_EXE, so not tried") };
        let exe = std::fs::canonicalize(exe).unwrap().display().to_string().replace(r"\\?\", "");
        let run = |program: &str, args: &[&str]| {
            let out = std::process::Command::new(program).args(args).output().unwrap();
            println!("{program}: {}", String::from_utf8_lossy(&out.stdout).trim());
        };
        run("icacls", &[&exe, "/grant", "*S-1-15-2-1:(RX)"]);

        let road = tokio::runtime::Runtime::new().unwrap();
        let token = sidekid_guide::new_token().unwrap();
        let open = road.block_on(sidekid_guide::open("127.0.0.1:0".parse().unwrap(), &[token.clone()], None)).unwrap();
        let guide = sidekid_proto::Guide { url: format!("http://{}", open.at()), token };
        let (pc, me) = (new_identity(), new_identity());
        let door = Door { identity: Secret(pc), guide: guide.clone(), allowed: vec![public(&me)] };

        // The first start makes the box; only then can Windows make an exception for it.
        drop(start(&only("inside"), &pipe(false).unwrap().0, &pipe(true).unwrap().1).unwrap());
        run("CheckNetIsolation", &["LoopbackExempt", "-a", "-n=Sidekid.Away"]);
        let (its_orders, ours) = pipe(false).unwrap();
        let (said, its_words) = pipe(true).unwrap();
        let _leash = start(&format!("\"{exe}\" {DOOR_ARG}"), &its_orders, &its_words).unwrap();
        drop(its_words);
        let keeper = std::sync::Arc::new(Keeper::new(Box::new(File::from(ours)), door).unwrap());
        let ((tell, online), k) = (std::sync::mpsc::channel(), keeper.clone());
        let echo = |mut line: TcpStream| {
            std::thread::spawn(move || {
                let mut buf = [0; 4000];
                while let Ok(n @ 1..) = line.read(&mut buf) {
                    let _ = line.write_all(&buf[..n]);
                }
            });
        };
        std::thread::spawn(move || k.listen(File::from(said), echo, |t| _ = tell.send(t)));
        let began = std::time::Instant::now();
        while online.recv_timeout(Duration::from_secs(30)).expect("no word from the box") != Told::Online(true) {}
        println!("reachable after {:?}", began.elapsed());

        let caller = Caller::new(&me, &guide, &public(&pc), false).unwrap();
        let mut line = caller.dial().unwrap();
        line.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        for i in 0..50u8 {
            line.write_all(&[i; 1000]).unwrap();
            let mut back = [0; 1000];
            line.read_exact(&mut back).unwrap();
            assert_eq!(back, [i; 1000]);
        }
        println!("through the box and back, 50 times");
        // This guide cannot let anyone ring, but the question does get there and back.
        let bell = sidekid_proto::Bell { token: vec![1; 32], sandbox: true };
        assert!(keeper.ring(bell.clone()));
        assert_eq!(online.recv_timeout(Duration::from_secs(20)).unwrap(), Told::Rang(bell, Rang::NoBell));
        println!("asked the guide to let a phone ring");
        // Off the list means out.
        assert!(keeper.allow(vec![]));
        assert!(matches!(line.read(&mut [0; 10]), Ok(0) | Err(_)));
        run("CheckNetIsolation", &["LoopbackExempt", "-d", "-n=Sidekid.Away"]);
    }
}
