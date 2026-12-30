//! Puts the program on the pc, takes it off again and starts it.

use crate::server::{self, Server};
use crate::win::{self, Windows, message};
use crate::{rights, winsys};
use anyhow::{Context, Result, bail};
use sidekid_lang::{self as lang, t};
use sidekid_proto::update::Update;
use sidekid_proto::{BUILD, PORT, PairCode, PcInfo, Profile};
use std::io::Write;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_ProgramFiles};
use windows::Win32::UI::WindowsAndMessaging::*;

const NAME: &str = "Sidekid";
const UPDATE_NAME: &str = "Sidekid update";
const GUARD_NAME: &str = "Sidekid consent";
const EXE: &str = "sidekid-pc.exe";
const CODE: &str = "pairing-code.txt";
const NO_WINDOW: u32 = 0x0800_0000;
const INSTALLED: &str = r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Sidekid";

/// Asked from Windows, because every account can change its own environment.
fn folder(id: &windows::core::GUID, otherwise: &str) -> PathBuf {
    win::known_folder(id).unwrap_or(otherwise.into()).join(NAME)
}

/// The scheduled tasks start us by the full path, so then we know the folder without having to ask anyone.
fn program_dir() -> PathBuf {
    let by_task = matches!(std::env::args().nth(1).as_deref(), Some("--run" | "--apply-update" | "--guard" | "--guard-session"));
    let me = std::env::current_exe().ok().filter(|_| by_task);
    me.and_then(|exe| Some(exe.parent()?.to_path_buf())).unwrap_or_else(|| folder(&FOLDERID_ProgramFiles, "C:\\Program Files"))
}

/// Only administrators and Windows itself can read or write here. It is inside the folder of the program, where no one
/// else can make anything, also not before we do.
fn data_dir() -> PathBuf {
    program_dir().join("data")
}

/// Where a program without administrator rights leaves a new version. Everyone can write here, so only the updater
/// looks at it, which trusts nothing. With administrator rights we never touch this folder.
fn inbox() -> PathBuf {
    folder(&FOLDERID_ProgramData, "C:\\ProgramData")
}

/// Where the running program keeps the pairing code, the play time and its log. With administrator rights that is the
/// protected folder. Otherwise it is the folder of the account itself, with a pairing code of its own: that code then
/// gives no one more than the rights of that account.
fn state_dir() -> PathBuf {
    if win::elevated() {
        return data_dir();
    }
    // Never a folder that others can read: the pairing code is in it.
    let own = win::known_folder(&FOLDERID_LocalAppData).or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from));
    let own = own.unwrap_or_else(std::env::temp_dir).join(NAME);
    let _ = std::fs::create_dir_all(&own);
    own
}

/// Where the running program puts a new version for the updater.
fn staged() -> PathBuf {
    if win::elevated() { data_dir() } else { inbox() }.join(STAGED)
}

/// To a small log file, because there is no window to show anything in.
pub fn log(line: &str) {
    let now = chrono::Local::now().format("%d-%m %H:%M:%S");
    let path = state_dir().join("log.txt");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 500_000) {
        // What was before stays, for one more round.
        let _ = std::fs::rename(&path, path.with_extension("old.txt"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{now} {line}");
    }
}

/// The name and language the parent chose, or else the language of Windows.
fn speak() {
    let saved = std::fs::read(state_dir().join(server::PROFILE)).ok();
    let profile: Option<Profile> = saved.and_then(|b| serde_json::from_slice(&b).ok());
    match profile {
        Some(p) => {
            lang::select(&p.language);
            lang::set_child(&p.child);
        }
        None => lang::select(&win::language()),
    }
}

pub fn main() {
    if win::elevated() {
        rights::trust_no_environment();
    }
    let arg = std::env::args().nth(1).unwrap_or_default();
    speak();
    let done = match arg.as_str() {
        "--run" => run(),
        "--install" => install(true),
        "--install-for-child" => install(false),
        "--show" => show(),
        "--uninstall" => uninstall(),
        "--call" => win::ring_running().context(t!("Calling does not work right now. Try restarting the PC.")),
        crate::away::DOOR_ARG => sidekid_away::stand_guard(std::io::stdin(), std::io::stdout()),
        "--guard" => crate::guardwin::launch().inspect_err(|e| update_log(&format!("helper: {e:#}"))),
        "--guard-session" => crate::guardwin::helper().inspect_err(|e| update_log(&format!("helper: {e:#}"))),
        "--apply-update" => apply_update().inspect_err(|e| update_log(&format!("update failed: {e:#}"))),
        _ => welcome(),
    };
    if let Err(e) = done {
        if arg == "--run" {
            log(&format!("stopped: {e:#}"));
        } else if !matches!(arg.as_str(), "--apply-update" | "--guard" | "--guard-session" | crate::away::DOOR_ARG) {
            message(&format!("{}\n\n{e:#}", t!("That did not work.")), MB_OK | MB_ICONERROR);
        }
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    std::panic::set_hook(Box::new(|p| log(&format!("error: {p}"))));
    let code = own_code()?;
    let listener = TcpListener::bind(("0.0.0.0", PORT)).context("the port is taken, is it running already?")?;
    let name = std::env::var("COMPUTERNAME").unwrap_or("PC".into());
    let platform = Arc::new(Windows::start()?);
    let _mdns = server::announce(&name, PORT).inspect_err(|e| log(&format!("cannot be found: {e:#}")));
    log(&format!("started, version {BUILD}"));
    if tasks_are_old() {
        renew_tasks_later();
    }
    first_shortcut();
    sidekid_codec::prepare(state_dir(), log);
    // Done updating: the file that was waiting can go.
    let staged = staged();
    if std::fs::read(&staged).ok().and_then(|b| Update::from_bytes(&b).ok()).is_some_and(|u| u.build <= BUILD) {
        let _ = std::fs::remove_file(staged);
    }
    let mac = match my_address() {
        Some(std::net::IpAddr::V4(ip)) => winsys::network_card(ip),
        _ => None,
    };
    Server::new(platform, PcInfo { name, mac }, Some(state_dir().join("playtime.json"))).run(listener, code)
}

/// The pairing code for the program as it runs in this account. Made once.
fn own_code() -> Result<PairCode> {
    let file = state_dir().join(CODE);
    if let Some(code) = std::fs::read_to_string(&file).ok().and_then(|text| PairCode::parse(&text).ok()) {
        return Ok(code);
    }
    let code = PairCode::generate()?;
    std::fs::write(&file, code.to_string()).with_context(|| format!("cannot write {}", file.display()))?;
    Ok(code)
}

/// The old one stays until the new one is really there.
pub fn keep_code(code: &PairCode) -> Result<()> {
    let file = state_dir().join(CODE);
    let half = file.with_extension("tmp");
    std::fs::write(&half, code.to_string()).and_then(|()| std::fs::rename(&half, &file)).with_context(|| format!("cannot write {}", file.display()))
}

/// Nothing is sent: this only tells which address this pc has on the network.
fn my_address() -> Option<std::net::IpAddr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    Some(s.local_addr().ok()?.ip())
}

fn details(code: &PairCode) -> String {
    let ip = my_address().map_or("?".into(), |ip| ip.to_string());
    t!("Pairing code:  {}\nAddress:  {}", code, ip)
}

fn welcome() -> Result<()> {
    if program_dir().join(EXE).exists() {
        // For an administrator account the code is in the protected folder.
        return if rights::administrator_account() && !win::elevated() { win::run_as_admin("--show") } else { show() };
    }
    let text = t!(
        "Put Sidekid on this PC?\n\nA parent can then see from their own computer what is being played, watch along, send messages, \
         talk, set the play time and take over the PC. Whoever uses this PC can always see it when someone is watching: \
         the eye next to the clock turns red."
    );
    let codec = match sidekid_codec::FROM_CISCO {
        true => format!("\n\n{}", t!("For the picture, Sidekid gets one part from Cisco over the internet, once.")),
        false => String::new(),
    };
    match message(&(text + &codec), MB_YESNO | MB_ICONQUESTION) {
        IDYES => win::run_as_admin(install_arg()),
        _ => Ok(()),
    }
}

/// With a standard account, someone else types their password for the installation. The code then has to come from the
/// account of the child.
fn install_arg() -> &'static str {
    if rights::administrator_account() { "--install" } else { "--install-for-child" }
}

/// Sidekid is here already: the pairing code, and what you can do.
fn show() -> Result<()> {
    if win::elevated() && !rights::at_own_desktop() {
        bail!("{}", t!("Open this file in the account of your child, and not as administrator."));
    }
    let code = own_code()?;
    // In a standard account nothing runs yet right after the installation.
    if !win::elevated() && !answers_now() {
        let _ = Command::new(program_dir().join(EXE)).arg("--run").creation_flags(NO_WINDOW).spawn();
    }
    let text = t!(
        "Sidekid is on this PC.\n\n{}\n\nYes: update to this version\nNo: remove it from this PC\nCancel: do nothing",
        details(&code)
    );
    match message(&text, MB_YESNOCANCEL | MB_DEFBUTTON3 | MB_ICONINFORMATION) {
        IDYES if win::elevated() => install(true),
        IDYES => win::run_as_admin(install_arg()),
        IDNO => uninstall(),
        _ => Ok(()),
    }
}

/// Always the tool from the folder of Windows itself, never something with the same name elsewhere.
fn command(program: &str, args: &[&str]) -> Result<()> {
    let out = Command::new(rights::system32(&format!("{program}.exe"))).args(args).creation_flags(NO_WINDOW).output()?;
    if !out.status.success() {
        let said = [out.stdout, out.stderr].concat();
        bail!("{program} {}: {}", args.first().unwrap_or(&""), String::from_utf8_lossy(&said).trim());
    }
    Ok(())
}

pub fn system_tool(program: &str, args: &[&str]) -> Result<()> {
    command(program, args)
}

pub fn log_text() -> String {
    let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
    let last = |text: String, most: usize| {
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(most)..].join("\n")
    };
    // A piece of each, so one log does not push out the other.
    [last(read(program_dir().join("update-log.txt")), 40), last(read(state_dir().join("log.txt")), 160)].join("\n")
}

/// Stops the program everywhere, except ourselves and `also`.
fn stop_running(also: Option<u32>) {
    let _ = command("schtasks", &["/End", "/TN", NAME]);
    let me = std::process::id();
    let (me, also) = (format!("PID ne {me}"), format!("PID ne {}", also.unwrap_or(me)));
    let _ = command("taskkill", &["/F", "/IM", EXE, "/FI", &me, "/FI", &also]);
    std::thread::sleep(Duration::from_millis(800));
}

/// `here`: the program will run in this same account, so its pairing code is ours. Not so if someone else typed their
/// password for the installation.
fn install(here: bool) -> Result<()> {
    let here = here && rights::at_own_desktop();
    let program = program_dir();
    let exe = program.join(EXE);
    stop_running(None);
    std::fs::create_dir_all(&program).context(t!("No administrator rights?"))?;
    make_folders()?;
    let me = std::env::current_exe()?;
    if me != exe {
        std::fs::copy(&me, &exe).context("copying to Program Files")?;
    }
    firewall(&exe.to_string_lossy())?;
    // Without it the box itself still closes the home network, unless Windows takes that for a public one.
    let _ = crate::doorwin::wall().inspect_err(|e| log(&format!("no extra wall for outside: {e:#}")));
    start_at_logon(&exe.to_string_lossy())?;
    allow_updates(&exe.to_string_lossy())?;
    allow_guard(&exe.to_string_lossy())?;
    list_as_installed(&exe.to_string_lossy());
    std::fs::write(program.join(TASKS_FILE), TASKS)?;
    let text = if here {
        let code = own_code()?;
        let _ = command("schtasks", &["/Run", "/TN", NAME]);
        let state = if answers(10) { t!("Sidekid is running.") } else { t!("Sidekid is ready. Restart the PC once.") };
        let what = t!("Fill this in in Sidekid on your own computer:\n\n{}\n\nNeed it again later? Open this file again.", details(&code));
        format!("{state}\n\n{what}")
    } else {
        t!("Sidekid is ready. Now open this file once more. Then you see the pairing code for your own computer.")
    };
    message(&text, MB_OK | MB_ICONINFORMATION);
    Ok(())
}

fn make_folders() -> Result<()> {
    if !data_dir().exists() {
        rights::make_folder(&data_dir(), rights::PRIVATE)?;
    }
    // Someone else may have made this one already. That only gets in the way of updates in a standard account.
    if !inbox().exists() {
        rights::make_folder(&inbox(), rights::SHARED)?;
    }
    Ok(())
}

/// So it is in the list of installed apps of Windows, like any other program.
fn list_as_installed(exe: &str) {
    let remove = format!("\"{exe}\" --uninstall");
    for (name, kind, value) in [
        ("DisplayName", "REG_SZ", NAME),
        ("DisplayIcon", "REG_SZ", exe),
        ("UninstallString", "REG_SZ", remove.as_str()),
        ("NoModify", "REG_DWORD", "1"),
        ("NoRepair", "REG_DWORD", "1"),
    ] {
        let _ = command("reg", &["add", INSTALLED, "/v", name, "/t", kind, "/d", value, "/f"]);
    }
}

/// Is the program running and listening?
fn answers(secs: u32) -> bool {
    (0..secs * 2).any(|_| {
        std::thread::sleep(Duration::from_millis(500));
        answers_now()
    })
}

fn answers_now() -> bool {
    TcpStream::connect(("127.0.0.1", PORT)).is_ok()
}

/// Only devices on the same home network may come in.
fn firewall(exe: &str) -> Result<()> {
    let _ = command("netsh", &["advfirewall", "firewall", "delete", "rule", &format!("name={NAME}")]);
    for (proto, port) in [("TCP", PORT), ("UDP", 5353)] {
        command(
            "netsh",
            &[
                "advfirewall", "firewall", "add", "rule", &format!("name={NAME}"), "dir=in", "action=allow",
                &format!("program={exe}"), &format!("protocol={proto}"), &format!("localport={port}"),
                "remoteip=localsubnet",
            ],
        )?;
    }
    Ok(())
}

/// What the scheduled tasks look like now. Change them and this number goes up: after an update the updater,
/// which runs as Windows itself, then renews them.
const TASKS: &str = "2";
const TASKS_FILE: &str = "tasks.txt";

fn tasks_are_old() -> bool {
    std::fs::read_to_string(program_dir().join(TASKS_FILE)).unwrap_or_default().trim() != TASKS
}

/// After an update, asks for the tasks to be renewed. That restarts this program.
fn renew_tasks_later() {
    std::thread::spawn(|| {
        for _ in 0..6 {
            // The update before this one must be completely done first.
            std::thread::sleep(Duration::from_secs(12));
            if !tasks_are_old() {
                return;
            }
            let _ = command("schtasks", &["/Run", "/TN", UPDATE_NAME]);
        }
    });
}

/// Remembers where the shortcut went, whatever it was called in the language of that moment.
const SHORTCUT: &str = "shortcut.txt";

/// Happens once by itself: whoever throws the shortcut away only gets it back when a parent asks for it.
fn first_shortcut() {
    if !state_dir().join(SHORTCUT).exists()
        && let Err(e) = put_shortcut()
    {
        log(&format!("no shortcut: {e:#}"));
    }
}

/// Puts the shortcut on the shared desktop, or else on the one of the child.
pub fn put_shortcut() -> Result<()> {
    let note = state_dir().join(SHORTCUT);
    let before = std::fs::read_to_string(&note).map(PathBuf::from).unwrap_or_default();
    let dir = program_dir();
    let icon = dir.join("call.ico");
    if !icon.exists()
        && let Err(e) = std::fs::write(&icon, include_bytes!("../package/call.ico"))
    {
        log(&format!("saving the icon: {e}"));
    }
    for (own, desktop) in win::desktops().into_iter().enumerate() {
        // The second one belongs to the child, so with the rights of the child.
        let user = (own > 0).then(rights::as_the_user).transpose();
        if let Err(e) = &user {
            log(&format!("no shortcut on {}: {e:#}", desktop.display()));
            continue;
        }
        let at = desktop.join(t!("Call home") + ".lnk");
        // In another language it has another name; then the old one goes.
        if before != at && before.parent() == Some(&desktop) {
            let _ = std::fs::remove_file(&before);
        }
        let made = win::make_shortcut(&at, &dir.join(EXE), "--call", &icon, &t!("Talk with home"));
        drop(user);
        match made {
            Ok(()) => {
                log(&format!("the shortcut is on {}", desktop.display()));
                let _ = std::fs::write(note, at.to_string_lossy().as_bytes());
                return Ok(());
            }
            Err(e) => log(&format!("no shortcut on {}: {e:#}", desktop.display())),
        }
    }
    bail!("{}", t!("Windows does not allow a shortcut on the desktop"))
}

pub fn open_task_manager() -> Result<()> {
    Command::new(rights::system32("Taskmgr.exe")).spawn().context("opening Task Manager")?;
    Ok(())
}

fn start_at_logon(exe: &str) -> Result<()> {
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Lets a parent on the home network watch along and set the play time.</Description></RegistrationInfo>
  <Triggers><LogonTrigger><Enabled>true</Enabled></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><GroupId>S-1-5-32-545</GroupId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
    <RestartOnFailure><Interval>PT1M</Interval><Count>99</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--run</Arguments></Exec></Actions>
</Task>"#
    );
    make_task(NAME, &xml)
}

fn make_task(name: &str, xml: &str) -> Result<()> {
    // In the folder of the program: only an administrator can change anything there.
    let path = program_dir().join("task.xml");
    let utf16: Vec<u8> = std::iter::once(0xFEFFu16).chain(xml.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    std::fs::write(&path, utf16)?;
    let made = command("schtasks", &["/Create", "/F", "/TN", name, "/XML", &path.to_string_lossy()]);
    let _ = std::fs::remove_file(&path);
    made
}

// ---------------------------------------------------------------- Updating from the Mac

const STAGED: &str = "update.bin";
/// How long a new version gets to start, on a slow pc with a virus scanner.
const START_SECS: u32 = 40;
const MAX_TRIES: u32 = 3;
const MAX_UPDATE: u64 = 64 * 1024 * 1024;

/// A task that runs as Windows itself, and checks and installs a version that is waiting.
/// The ordinary program does not have those rights, and this way it does not need them.
fn allow_updates(exe: &str) -> Result<()> {
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Installs a signed new version of Sidekid.</Description>
    <SecurityDescriptor>D:(A;;FA;;;BA)(A;;FA;;;SY)(A;;GRGX;;;BU)</SecurityDescriptor>
  </RegistrationInfo>
  <Triggers>
    <TimeTrigger>
      <StartBoundary>2026-01-01T00:07:00</StartBoundary>
      <Repetition><Interval>PT30M</Interval></Repetition>
    </TimeTrigger>
  </Triggers>
  <Principals><Principal id="Author"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT5M</ExecutionTimeLimit>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--apply-update</Arguments></Exec></Actions>
</Task>"#
    );
    make_task(UPDATE_NAME, &xml)
}

/// The task that starts the helper for the secure screen. Never runs by itself, and only an
/// administrator may start it.
fn allow_guard(exe: &str) -> Result<()> {
    let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>Lets a parent who takes over the pc see the consent question of Windows too.</Description>
    <SecurityDescriptor>D:(A;;FA;;;BA)(A;;FA;;;SY)</SecurityDescriptor>
  </RegistrationInfo>
  <Principals><Principal id="Author"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT1M</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{exe}</Command><Arguments>--guard</Arguments></Exec></Actions>
</Task>"#
    );
    make_task(GUARD_NAME, &xml)
}

pub fn start_guard() -> Result<()> {
    command("schtasks", &["/Run", "/TN", GUARD_NAME])
}

/// From the ordinary program, after checking the signature.
pub fn stage_update(bytes: &[u8]) -> Result<()> {
    let path = staged();
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path)?;
    log("a new version is waiting");
    if let Err(e) = command("schtasks", &["/Run", "/TN", UPDATE_NAME]) {
        // If this account may not start the task, Windows does it within half an hour.
        log(&format!("installing starts later: {e:#}"));
        bail!(t!("the PC installs it by itself within half an hour"));
    }
    Ok(())
}

/// Next to the program, because the updater and the helper run as Windows itself.
fn update_log(line: &str) {
    let now = chrono::Local::now().format("%d-%m %H:%M:%S");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(program_dir().join("update-log.txt")) {
        let _ = writeln!(f, "{now} {line}");
    }
}

/// Runs as Windows itself. Trusts nothing that is waiting: everything is read into memory first,
/// checked there, and exactly those bytes are installed.
fn apply_update() -> Result<()> {
    use std::io::Read;
    if tasks_are_old() {
        let exe = program_dir().join(EXE);
        start_at_logon(&exe.to_string_lossy())?;
        allow_guard(&exe.to_string_lossy())?;
        let _ = crate::doorwin::wall().inspect_err(|e| update_log(&format!("no extra wall for outside: {e:#}")));
        // Remember first that it happened, so this never keeps going round in circles.
        std::fs::write(program_dir().join(TASKS_FILE), TASKS)?;
        stop_running(None);
        command("schtasks", &["/Run", "/TN", NAME])?;
        update_log("tasks renewed");
    }
    let mut waiting = [data_dir(), inbox()].into_iter().filter_map(|dir| {
        let mut bytes = vec![];
        std::fs::File::open(dir.join(STAGED)).ok()?.take(MAX_UPDATE).read_to_end(&mut bytes).ok()?;
        // Checked before choosing, so a false one can never stand in the way of a real one.
        Update::from_bytes(&bytes).ok().filter(|u| u.check(BUILD).is_ok())
    });
    // The protected folder first, so whatever is in the inbox can never keep that one waiting.
    let Some(update) = waiting.next() else { return Ok(()) };
    // Only while the old one runs can we tell whether the new one runs as well. If no one is signed in: later.
    if !answers_now() {
        return Ok(());
    }
    // A slow moment is no reason to give up, but every try stops the program, so not forever either.
    let failed = program_dir().join("failed.txt");
    let tries = std::fs::read_to_string(&failed)
        .ok()
        .and_then(|text| {
            let (build, tries) = text.trim().split_once(' ')?;
            (build == update.build.to_string()).then(|| tries.parse::<u32>().ok())?
        })
        .unwrap_or(0);
    if tries >= MAX_TRIES {
        return Ok(());
    }

    let dir = program_dir();
    let (exe, new, old) = (dir.join(EXE), dir.join("sidekid-pc.new"), dir.join("sidekid-pc.old"));
    std::fs::write(&new, &update.exe)?;
    let _ = std::fs::remove_file(&old);
    stop_running(None);
    std::fs::rename(&exe, &old).context("moving the old version aside")?;
    let swapped = std::fs::rename(&new, &exe).context("placing the new version");
    let started = swapped.and_then(|()| {
        command("schtasks", &["/Run", "/TN", NAME])?;
        if answers(START_SECS) { Ok(()) } else { bail!("the new version does not start") }
    });
    if let Err(e) = started {
        // Rather the old version that works than a new one that does not.
        let _ = std::fs::write(failed, format!("{} {}", update.build, tries + 1));
        if tries + 1 == MAX_TRIES {
            update_log(&format!("version {} failed {MAX_TRIES} times and will not be tried again", update.build));
        }
        stop_running(None);
        let _ = std::fs::remove_file(&exe);
        std::fs::rename(&old, &exe).context("putting the old version back")?;
        command("schtasks", &["/Run", "/TN", NAME])?;
        return Err(e.context("went back to the old version"));
    }
    update_log(&format!("version {} is on it", update.build));
    Ok(())
}

fn uninstall() -> Result<()> {
    if !win::elevated() {
        let sure = message(&t!("Remove Sidekid from this PC?"), MB_YESNO | MB_ICONQUESTION);
        if sure != IDYES {
            return Ok(());
        }
        // The other half stops every Sidekid, but this one still has something to do.
        win::run_as_admin(&format!("--uninstall {}", std::process::id()))?;
        if !rights::administrator_account() {
            // What belongs to this account, the pairing code too: after a new installation there is a new one.
            std::thread::sleep(Duration::from_secs(4));
            let _ = std::fs::remove_dir_all(state_dir());
        }
        return Ok(());
    }
    stop_running(std::env::args().nth(2).and_then(|pid| pid.parse().ok()));
    for task in [NAME, UPDATE_NAME, GUARD_NAME] {
        let _ = command("schtasks", &["/Delete", "/F", "/TN", task]);
    }
    let _ = command("reg", &["delete", INSTALLED, "/f"]);
    let _ = command("netsh", &["advfirewall", "firewall", "delete", "rule", &format!("name={NAME}")]);
    crate::doorwin::clean_up();
    if let Ok(shortcut) = std::fs::read_to_string(state_dir().join(SHORTCUT)) {
        let _ = std::fs::remove_file(shortcut);
    }
    // With a standard account that note is in the folder of the child.
    for desktop in win::desktops() {
        for name in ["Call home".into(), t!("Call home")] {
            let _ = std::fs::remove_file(desktop.join(name + ".lnk"));
        }
    }
    let _ = std::fs::remove_dir_all(inbox());
    let program = program_dir();
    let inside = std::env::current_exe()?.starts_with(&program);
    let _ = std::fs::remove_dir_all(data_dir());
    if !inside {
        std::fs::remove_dir_all(&program).context("removing the program")?;
    }
    message(&t!("Sidekid was removed from this PC."), MB_OK | MB_ICONINFORMATION);
    if inside {
        // A program cannot erase itself; this happens two seconds after we stop, so nothing may come after it.
        Command::new(rights::system32("cmd.exe"))
            .raw_arg(format!("/C ping -n 3 127.0.0.1 >nul & rmdir /S /Q \"{}\"", program.display()))
            .creation_flags(NO_WINDOW)
            .spawn()?;
    }
    Ok(())
}
