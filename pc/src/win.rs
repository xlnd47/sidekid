//! The Windows part. Deliberately well behaved towards games and their anti-cheat:
//! - nothing is loaded into a game and no handle to a game is opened;
//! - keys and mouse are never listened in on, and only simulated when a parent takes over the pc;
//!   never into a game with anti-cheat, and a game is only moved aside when the parent asks for it;
//! - no window goes over a full screen game, because that can minimise it;
//! - the picture comes from DXGI Desktop Duplication, the same way screen sharing programs do it;
//! - messages are ordinary small opaque windows, not a transparent layer over the game
//!   (such a layer is exactly what cheating programs use).

use crate::apps;
use crate::asks::Ask;
use crate::engine::Cover;
use crate::platform::{Badge, Platform, Raw, Screen, SendVoice, Sounds, Voice};
use crate::takeover::Raw as RawInput;
use crate::winsys;
use crate::rights;
use sidekid_lang::t;
use crate::{guard, guardwin, pointer, session, winsound};
use anyhow::{Context, Result, bail};
use sidekid_proto::files::Place;
use sidekid_proto::{Cursor, Power, Shell, Snapshot};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PCWSTR, w};

const IDLE_AFTER: u32 = 5 * 60 * 1000;
const TOAST_MS: u32 = 12_000;
/// Longer, because there is something to click.
const WARN_MS: u32 = 25_000;
/// Whoever is still clicking in a game when the cover comes must not ask by accident.
const CLICKED_ON: Duration = Duration::from_millis(1500);
const BADGE_MS: u32 = 6_000;

// ---------------------------------------------------------------- Platform

pub struct Windows {
    ui: Mutex<mpsc::Sender<Ui>>,
    ui_thread: u32,
    meter: Mutex<winsys::Meter>,
    /// The window that was moved aside.
    aside: Mutex<isize>,
    /// False as soon as the helper is no longer needed.
    shield: Mutex<Arc<AtomicBool>>,
}

/// The helper for the secure screen. Only exists while taking over.
enum Helper {
    Off,
    Coming,
    Here(guard::Link<std::fs::File>),
    Failed,
}
static HELPER: Mutex<Helper> = Mutex::new(Helper::Off);

enum Ui {
    Toast(String),
    Warn(String),
    Ask(Ask),
    Cover(Option<Cover>),
    Badge(Option<Badge>),
    Tray(String),
    Live(bool),
}

impl Windows {
    pub fn start() -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready) = mpsc::channel();
        std::thread::Builder::new().name("windows".into()).spawn(move || {
            if let Err(e) = unsafe { ui_loop(rx, &ready_tx) } {
                let _ = ready_tx.send(Err(e));
            }
        })?;
        Ok(Self { ui: Mutex::new(tx), ui_thread: ready.recv()??, meter: Mutex::default(), aside: Mutex::new(0), shield: Mutex::default() })
    }

    fn ui(&self, cmd: Ui) {
        if self.ui.lock().unwrap().send(cmd).is_ok() {
            unsafe {
                let _ = PostThreadMessageW(self.ui_thread, WM_APP, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl Platform for Windows {
    fn cursor(&self) -> Cursor {
        // On the secure screen we cannot ask for the shape, but you do want to see where you click.
        if session::is_shielded() { Cursor::Arrow } else { pointer::shape() }
    }
    fn calm(&self, on: bool) {
        use windows::Win32::System::Threading::*;
        let class = if on { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS };
        unsafe {
            let _ = SetPriorityClass(GetCurrentProcess(), class);
        }
    }
    fn processes(&self) -> Result<Snapshot> {
        self.meter.lock().unwrap().snapshot()
    }
    fn running(&self, exes: &[String]) -> Vec<String> {
        winsys::running(exes)
    }
    fn end(&self, exe: &str, force: bool) -> Result<()> {
        winsys::end(exe, force)
    }
    fn power(&self, power: Power) -> Result<()> {
        winsys::power(power)
    }
    fn set_clipboard(&self, text: &str) -> Result<()> {
        winsys::set_clipboard(text)
    }
    fn clipboard(&self) -> Result<String> {
        winsys::clipboard()
    }
    fn talk(&self, send: SendVoice) -> Result<Box<dyn Voice>> {
        let talk = sidekid_voice::Talk::start(first_in_line, send)?;
        if !talk.overhears {
            crate::log("the call cannot hear what the PC plays, so the game may come through the microphone");
        }
        Ok(Box::new(Call(talk)))
    }
    fn as_the_user(&self) -> Result<Box<dyn std::any::Any>> {
        rights::as_the_user()
    }
    fn sounds(&self) -> Result<Sounds> {
        winsound::sounds()
    }
    fn set_sound(&self, exe: Option<&str>, volume: f32, muted: Option<bool>) -> Result<()> {
        winsound::set(exe, volume, muted)
    }
    fn own_voice_full(&self) -> Result<()> {
        winsound::own_voice_full()
    }
    fn on_ring(&self, ring: Box<dyn Fn() + Send + Sync>) {
        let _ = RING.set(ring);
    }
    fn keep_code(&self, code: &sidekid_proto::PairCode) -> Result<()> {
        crate::install::keep_code(code)
    }

    fn launch_door(&self) -> Result<crate::gate::Started> {
        crate::doorwin::launch()
    }
    fn on_ask(&self, ask: Box<dyn Fn() + Send + Sync>) {
        let _ = MORE_TIME.set(ask);
    }
    fn warn(&self, text: &str) {
        self.ui(Ui::Warn(text.into()));
    }
    fn asking(&self, ask: Ask) {
        self.ui(Ui::Ask(ask));
    }
    fn places(&self) -> Vec<Place> {
        let known = [
            (t!("Desktop"), FOLDERID_Desktop),
            (t!("Downloads"), FOLDERID_Downloads),
            (t!("Documents"), FOLDERID_Documents),
            (t!("Pictures"), FOLDERID_Pictures),
            (t!("Videos"), FOLDERID_Videos),
        ];
        let folders = known.into_iter().filter_map(|(name, id)| {
            let path = known_folder(&id)?;
            Some(Place { name, path: path.to_string_lossy().into_owned(), disk: None })
        });
        folders.chain(winsys::disks()).collect()
    }
    fn is_hidden(&self, meta: &std::fs::Metadata, name: &str) -> bool {
        use std::os::windows::fs::MetadataExt;
        const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
        meta.file_attributes() & HIDDEN_OR_SYSTEM != 0 || name.starts_with('.')
    }
    fn clipboard_files(&self) -> Vec<PathBuf> {
        let _here = crate::doorwin::PLACE.lock().unwrap();
        arboard::Clipboard::new().and_then(|mut c| c.get().file_list()).unwrap_or_default()
    }
    fn set_clipboard_files(&self, files: &[PathBuf]) -> Result<()> {
        let _here = crate::doorwin::PLACE.lock().unwrap();
        arboard::Clipboard::new()?.set().file_list(files).context(t!("the clipboard of the PC is not cooperating"))
    }
    fn put_shortcut(&self) -> Result<()> {
        // On its own thread, because shortcuts and sound want something different from COM.
        std::thread::spawn(crate::install::put_shortcut).join().unwrap_or_else(|_| bail!("the shortcut"))
    }
    fn log_text(&self) -> String {
        crate::install::log_text()
    }
    fn install_update(&self, bytes: &[u8]) -> Result<()> {
        crate::install::stage_update(bytes)
    }

    fn active_app(&self) -> Option<String> {
        unsafe {
            let hwnd = GetForegroundWindow();
            let app = front_app(hwnd)?;
            (app.game || fills_monitor(hwnd) || idle_ms() < IDLE_AFTER).then_some(app.name)
        }
    }

    fn game_in_front(&self) -> Option<String> {
        unsafe {
            let hwnd = GetForegroundWindow();
            let app = front_app(hwnd)?;
            // Unknown and full screen: treat it as a game to be safe.
            (app.game || (!app.known && fills_monitor(hwnd))).then_some(app.name)
        }
    }

    fn put_aside(&self) {
        let front = unsafe { GetForegroundWindow() }.0 as isize;
        *self.aside.lock().unwrap() = front;
        unsafe {
            let _ = ShowWindowAsync(HWND(front as *mut c_void), SW_MINIMIZE);
        }
        // Some games ignore that. Then Windows asks itself, as with "show desktop".
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            if unsafe { GetForegroundWindow() }.0 as isize == front {
                show_desktop();
            }
        });
    }

    fn shell(&self, what: Shell) -> Result<()> {
        const WIN: u8 = 0x5B;
        const CTRL: u8 = 0x1D;
        const ALT: u8 = 0x38;
        const TAB: u8 = 0x0F;
        let key = |scan, extended, down| RawInput::Key { scan, extended, down };
        match what {
            Shell::Desktop => show_desktop(),
            Shell::StartMenu => self.inject(&[key(WIN, true, true), key(WIN, true, false)]),
            // With Ctrl the overview stays open, so you can click one.
            Shell::Windows => self.inject(&[
                key(CTRL, false, true),
                key(ALT, false, true),
                key(TAB, false, true),
                key(TAB, false, false),
                key(ALT, false, false),
                key(CTRL, false, false),
            ]),
            Shell::TaskManager => crate::install::open_task_manager()?,
        }
        Ok(())
    }

    fn bring_back(&self) {
        let hwnd = HWND(std::mem::take(&mut *self.aside.lock().unwrap()) as *mut c_void);
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() && IsIconic(hwnd).as_bool() {
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }

    /// Only asked when no game is in front, so we never open a handle to a game.
    fn admin_in_front(&self) -> bool {
        if elevated() {
            return false;
        }
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
            if pid == 0 || pid == GetCurrentProcessId() {
                return false;
            }
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return true };
            let mut token = HANDLE::default();
            // If we may not even ask, the window ranks higher than we do.
            let mut admin = OpenProcessToken(process, TOKEN_QUERY, &mut token).is_err();
            if !admin {
                let mut e = TOKEN_ELEVATION::default();
                let size = size_of::<TOKEN_ELEVATION>() as u32;
                let mut got = 0;
                let asked = GetTokenInformation(token, TokenElevation, Some(&mut e as *mut _ as *mut c_void), size, &mut got);
                admin = asked.is_ok() && e.TokenIsElevated != 0;
                let _ = CloseHandle(token);
            }
            let _ = CloseHandle(process);
            admin
        }
    }

    fn inject(&self, events: &[RawInput]) {
        if events.is_empty() {
            return;
        }
        if !session::is_shielded() {
            return pointer::send(events);
        }
        let mut helper = HELPER.lock().unwrap();
        if let Helper::Here(h) = &mut *helper
            && let Err(e) = h.input(events)
        {
            crate::log(&format!("the helper dropped out: {e:#}"));
            *helper = Helper::Failed;
        }
    }

    fn is_shielded(&self) -> bool {
        let _here = crate::doorwin::PLACE.lock().unwrap();
        session::is_shielded()
    }

    fn shield_access(&self, on: bool) {
        let mut shield = self.shield.lock().unwrap();
        shield.store(false, Ordering::SeqCst);
        // Letting go closes the pipe, and then the helper stops.
        let mut helper = HELPER.lock().unwrap();
        *helper = Helper::Off;
        if !on {
            return;
        }
        if !elevated() {
            crate::log("consent helper: Sidekid runs without administrator rights");
            *helper = Helper::Failed;
            return;
        }
        *helper = Helper::Coming;
        let wanted = Arc::new(AtomicBool::new(true));
        *shield = wanted.clone();
        std::thread::spawn(move || {
            let try_once = || crate::install::start_guard().and_then(|()| guardwin::connect(&wanted));
            let mut came = try_once();
            for _ in 0..3 {
                let Err(e) = &came else { break };
                if !wanted.load(Ordering::SeqCst) {
                    return;
                }
                crate::log(&format!("consent helper, trying again: {e:#}"));
                std::thread::sleep(Duration::from_secs(2));
                came = try_once();
            }
            let mut helper = HELPER.lock().unwrap();
            // Only check while holding the mutex: otherwise the helper can linger after handing back.
            if !wanted.load(Ordering::SeqCst) {
                return;
            }
            *helper = match came {
                Ok(link) => {
                    crate::log("consent helper: ready");
                    Helper::Here(link)
                }
                Err(e) => {
                    crate::log(&format!("consent helper: {e:#}"));
                    Helper::Failed
                }
            };
        });
    }

    fn open_screen(&self) -> Result<Box<dyn Screen>> {
        Ok(Box::new(Desktop::open()))
    }

    fn toast(&self, text: &str) -> bool {
        self.ui(Ui::Toast(text.into()));
        !exclusive()
    }
    fn cover(&self, cover: Option<Cover>) {
        self.ui(Ui::Cover(cover));
    }
    fn badge(&self, badge: Option<Badge>) {
        self.ui(Ui::Badge(badge));
    }
    fn live(&self, on: bool) {
        self.ui(Ui::Live(on));
    }
    fn tray_text(&self, text: &str) {
        self.ui(Ui::Tray(text.into()));
    }
}

struct Call(sidekid_voice::Talk);

impl Voice for Call {
    fn play(&self, frame: &[u8]) {
        self.0.play(frame);
    }
    fn problem(&self) -> Option<String> {
        match &self.0.no_mic {
            Some(why) => Some(t!("{} can hear you, but you cannot hear them: {}.", sidekid_lang::child(), why)),
            None if self.0.mic_is_dead() => Some(t!("No sound is coming from the microphone on the PC. Is it muted?")),
            None => None,
        }
    }
}

/// Sound must not stutter when the game wants everything; it costs next to nothing.
fn first_in_line() {
    use windows::Win32::System::Threading::*;
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }
}

/// Do we run with administrator rights ourselves? Then our clicks arrive everywhere.
pub fn elevated() -> bool {
    static ANSWER: OnceLock<bool> = OnceLock::new();
    *ANSWER.get_or_init(|| unsafe { IsUserAnAdmin() }.as_bool())
}

unsafe fn front_app(hwnd: HWND) -> Option<apps::App> {
    unsafe {
        let mut pid = 0;
        if hwnd.is_invalid() || GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0 || pid == GetCurrentProcessId() {
            return None;
        }
        let mut title = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut title).max(0) as usize;
        apps::describe(&exe_name(pid)?, &String::from_utf16_lossy(&title[..n]))
    }
}

/// The name from the process list, so no handle to the game itself is needed.
unsafe fn exe_name(pid: u32) -> Option<String> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = None;
        let mut more = Process32FirstW(snap, &mut e).is_ok();
        while more {
            if e.th32ProcessID == pid {
                let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                found = Some(String::from_utf16_lossy(&e.szExeFile[..len]));
                break;
            }
            more = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = CloseHandle(snap);
        found
    }
}

unsafe fn idle_ms() -> u32 {
    unsafe {
        let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
        if GetLastInputInfo(&mut info).as_bool() { GetTickCount().wrapping_sub(info.dwTime) } else { 0 }
    }
}

/// What the taskbar does for "show desktop", without needing a key press.
fn show_desktop() {
    const MINIMIZE_ALL: usize = 419;
    unsafe {
        if let Ok(taskbar) = FindWindowW(w!("Shell_TrayWnd"), None) {
            let _ = PostMessageW(Some(taskbar), WM_COMMAND, WPARAM(MINIMIZE_ALL), LPARAM(0));
        }
    }
}

/// Does a game have the screen all to itself? Any window over it would then minimise it.
fn exclusive() -> bool {
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN)
}

/// Does whatever is in front fill the whole screen? Then it is nearly always a game or a film.
fn full_screen_in_front() -> bool {
    unsafe {
        let front = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(front, Some(&mut pid));
        // Our own cover does not count: over that, the signs that someone is there can always be shown.
        let theirs = pid != GetCurrentProcessId();
        theirs && !front.is_invalid() && front != GetDesktopWindow() && front != GetShellWindow() && fills_monitor(front)
    }
}

unsafe fn monitor_rect(hwnd: HWND) -> RECT {
    unsafe {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY), &mut info);
        info.rcMonitor
    }
}

unsafe fn fills_monitor(hwnd: HWND) -> bool {
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(hwnd, &mut r).is_ok() && r == monitor_rect(hwnd)
    }
}

// ---------------------------------------------------------------- Picture

struct Desktop {
    dup: Option<Duplication>,
    opened: Instant,
    got_one: bool,
    /// When we last showed the secure screen.
    shielded: Option<Instant>,
}

impl Desktop {
    fn open() -> Self {
        Self { dup: Duplication::open().ok(), opened: Instant::now(), got_one: false, shielded: None }
    }

    /// The screen where Windows itself asks something. Eight times a second is enough for a question.
    fn grab_shielded(&mut self, take: &mut dyn FnMut(&Raw) -> Result<()>) -> Result<bool> {
        if self.shielded.is_some_and(|t| t.elapsed() < Duration::from_millis(120)) {
            std::thread::sleep(Duration::from_millis(15));
            return Ok(false);
        }
        self.dup = None;
        let mut helper = HELPER.lock().unwrap();
        let h = match &mut *helper {
            Helper::Here(h) => h,
            Helper::Off => bail!("{}", t!("Windows is showing a secure screen. Take over the PC to see it.")),
            Helper::Coming => bail!("{}", t!("Windows is showing a secure screen. The picture is on its way.")),
            Helper::Failed => bail!("{}", t!("Windows is showing a secure screen. Click Yes or No on the PC itself.")),
        };
        self.shielded = Some(Instant::now());
        match h.show() {
            Ok(p) => take(&Raw { w: p.w, h: p.h, stride: p.w as usize * 4, bgra: &p.bgra }).map(|()| true),
            Err(e) => {
                crate::log(&format!("secure screen: {e:#}"));
                // If the pipe is broken, asking again is no use.
                if e.downcast_ref::<std::io::Error>().is_some() {
                    *helper = Helper::Failed;
                }
                Ok(false)
            }
        }
    }
}

impl Screen for Desktop {
    fn grab(&mut self, take: &mut dyn FnMut(&Raw) -> Result<()>) -> Result<bool> {
        if session::is_shielded() {
            return self.grab_shielded(take);
        }
        if self.shielded.take().is_some() {
            // The question has been answered: back to the normal screen.
            *self = Self::open();
        }
        self.grab_plain(take).context(t!("The picture will be back in a moment."))
    }
}

impl Desktop {
    fn grab_plain(&mut self, take: &mut dyn FnMut(&Raw) -> Result<()>) -> Result<bool> {
        let Some(dup) = &mut self.dup else { return gdi_grab(take).map(|()| true) };
        if dup.grab(take)? {
            self.got_one = true;
            return Ok(true);
        }
        // If the screen is completely still, DXGI delivers nothing: grab one frame the old way.
        if !self.got_one && self.opened.elapsed() > Duration::from_millis(600) {
            self.got_one = true;
            return gdi_grab(take).map(|()| true);
        }
        Ok(false)
    }
}

struct Duplication {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dup: IDXGIOutputDuplication,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
}

impl Duplication {
    fn open() -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            for a in 0.. {
                let Ok(adapter) = factory.EnumAdapters1(a) else { break };
                for o in 0.. {
                    let Ok(output) = adapter.EnumOutputs(o) else { break };
                    let desc = output.GetDesc()?;
                    let at = desc.DesktopCoordinates;
                    // The main screen always starts at 0,0.
                    if !desc.AttachedToDesktop.as_bool() || at.left != 0 || at.top != 0 {
                        continue;
                    }
                    let (mut device, mut context) = (None, None);
                    D3D11CreateDevice(
                        &adapter,
                        D3D_DRIVER_TYPE_UNKNOWN,
                        HMODULE::default(),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        None,
                        D3D11_SDK_VERSION,
                        Some(&mut device),
                        None,
                        Some(&mut context),
                    )?;
                    let device: ID3D11Device = device.context("no graphics device")?;
                    let context = context.context("no graphics context")?;
                    let dup = output.cast::<IDXGIOutput1>()?.DuplicateOutput(&device)?;
                    return Ok(Self { device, context, dup, staging: None });
                }
            }
            bail!("no main screen found")
        }
    }

    fn grab(&mut self, take: &mut dyn FnMut(&Raw) -> Result<()>) -> Result<bool> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource = None;
            match self.dup.AcquireNextFrame(12, &mut info, &mut resource) {
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(false),
                other => other?,
            }
            // Only the mouse moved: there is no new picture.
            let copied = if info.LastPresentTime == 0 { Ok(None) } else { self.copy(resource).map(Some) };
            let _ = self.dup.ReleaseFrame();
            let Some((texture, w, h)) = copied? else { return Ok(false) };

            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&texture, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            let stride = map.RowPitch as usize;
            let bytes = std::slice::from_raw_parts(map.pData as *const u8, stride * h as usize);
            let taken = take(&Raw { w, h, stride, bgra: bytes });
            self.context.Unmap(&texture, 0);
            taken.map(|()| true)
        }
    }

    unsafe fn copy(&mut self, resource: Option<IDXGIResource>) -> Result<(ID3D11Texture2D, u32, u32)> {
        unsafe {
            let frame: ID3D11Texture2D = resource.context("empty frame")?.cast()?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            frame.GetDesc(&mut desc);
            let (w, h) = (desc.Width, desc.Height);
            if self.staging.as_ref().is_none_or(|(_, sw, sh)| (*sw, *sh) != (w, h)) {
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                desc.MiscFlags = 0;
                desc.MipLevels = 1;
                desc.ArraySize = 1;
                let mut texture = None;
                self.device.CreateTexture2D(&desc, None, Some(&mut texture))?;
                self.staging = Some((texture.context("no working texture")?, w, h));
            }
            let staging = self.staging.clone().context("no working texture")?;
            self.context.CopyResource(&staging.0, &frame);
            Ok(staging)
        }
    }
}

pub fn gdi_grab(take: &mut dyn FnMut(&Raw) -> Result<()>) -> Result<()> {
    unsafe {
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        if w <= 0 || h <= 0 {
            bail!("no screen");
        }
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let copied = BitBlt(mem, 0, 0, w, h, Some(screen), 0, 0, SRCCOPY);
        SelectObject(mem, old);
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;
        let mut buf = vec![0u8; w as usize * h as usize * 4];
        let rows = GetDIBits(mem, bmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut c_void), &mut info, DIB_RGB_COLORS);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        copied?;
        if rows == 0 {
            bail!("the screen gives no picture");
        }
        take(&Raw { w: w as u32, h: h as u32, stride: w as usize * 4, bgra: &buf })
    }
}

// ---------------------------------------------------------------- Windows on the child's screen

/// What the windows draw. Held briefly, never during a call into Windows
/// that makes a window draw again.
static TOAST_TEXT: Mutex<String> = Mutex::new(String::new());
/// Is this message a warning with a button to ask for more time?
static TOAST_ASKS: AtomicBool = AtomicBool::new(false);
static ASK: Mutex<Ask> = Mutex::new(Ask::Nobody);
static COVERED_AT: Mutex<Option<Instant>> = Mutex::new(None);
static COVER_KIND: Mutex<Option<Cover>> = Mutex::new(None);
static BADGE: Mutex<Option<Badge>> = Mutex::new(None);
/// The icon in the small red eye.
static EYE: AtomicIsize = AtomicIsize::new(0);
/// The windows that say someone is there: the small eye and the badge.
static SIGNS: [AtomicIsize; 2] = [AtomicIsize::new(0), AtomicIsize::new(0)];
static RING: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static MORE_TIME: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
/// How Windows reports a click on our icon.
const TRAY_CLICK: u32 = WM_APP + 1;

const INK: COLORREF = rgb(0x0F1B1E);
const RED: COLORREF = rgb(0xF03F2E);
const LAMP: COLORREF = rgb(0xFFCB47);
const PAPER: COLORREF = rgb(0xEAF2F0);
const RAISE_TIMER: usize = 1;
const HIDE_TIMER: usize = 2;
const LATER_TIMER: usize = 3;
const LATER_MS: u32 = 2_000;

const fn rgb(c: u32) -> COLORREF {
    COLORREF((c >> 16 & 0xFF) | (c & 0xFF00) | (c & 0xFF) << 16)
}

fn px(v: i32) -> i32 {
    v * unsafe { GetDpiForSystem() } as i32 / 96
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

unsafe fn ui_loop(commands: mpsc::Receiver<Ui>, ready: &mpsc::Sender<Result<u32>>) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let quiet = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let toast = window(w!("SidekidMessage"), Some(toast_proc), quiet)?;
        let badge = window(w!("SidekidBadge"), Some(badge_proc), quiet)?;
        let eye = window(w!("SidekidEye"), Some(eye_proc), quiet)?;
        let cover = window(w!("SidekidCover"), Some(cover_proc), WS_EX_TOPMOST | WS_EX_TOOLWINDOW)?;
        let mut tray = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: toast,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
            uCallbackMessage: TRAY_CLICK,
            hIcon: eye_icon(false)?,
            ..Default::default()
        };
        let (calm, lit) = (tray.hIcon, eye_icon(true)?);
        EYE.store(lit.0 as isize, Ordering::SeqCst);
        SIGNS[0].store(eye.0 as isize, Ordering::SeqCst);
        SIGNS[1].store(badge.0 as isize, Ordering::SeqCst);
        let mut time = String::new();
        // With administrator rights Windows would otherwise block messages from the taskbar.
        let _ = ChangeWindowMessageFilterEx(toast, TRAY_CLICK, MSGFLT_ALLOW, None);
        let mut behind = HWND::default();

        // Makes sure the message queue exists before anyone puts something in it.
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
        let _ = ready.send(Ok(GetCurrentThreadId()));

        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.hwnd.is_invalid() {
                for cmd in commands.try_iter() {
                    match cmd {
                        Ui::Toast(text) => show_toast(toast, text, false),
                        Ui::Warn(text) => {
                            let can = *ASK.lock().unwrap() == Ask::Can;
                            show_toast(toast, text, can)
                        }
                        Ui::Ask(ask) => {
                            *ASK.lock().unwrap() = ask;
                            // The button in a warning only makes sense as long as you can ask.
                            if ask != Ask::Can && TOAST_ASKS.load(Ordering::SeqCst) && IsWindowVisible(toast).as_bool() {
                                let _ = ShowWindow(toast, SW_HIDE);
                            }
                            let _ = InvalidateRect(Some(cover), None, true);
                        }
                        Ui::Badge(kind) => show_badge(badge, kind),
                        Ui::Cover(kind) => show_cover(cover, kind, &mut behind),
                        Ui::Live(_) | Ui::Tray(_) => {
                            match cmd {
                                Ui::Live(on) => tray.hIcon = if on { lit } else { calm },
                                Ui::Tray(text) => time = text,
                                _ => {}
                            }
                            let live = tray.hIcon == lit;
                            show_eye(eye, live, badge);
                            let what = if live { t!("Someone at home is with you now") } else { t!("Click to call home, right-click for more time") };
                            let text = wide(&format!("{time}\n{what}"));
                            let n = text.len().min(tray.szTip.len() - 1);
                            tray.szTip = [0; 128];
                            tray.szTip[..n].copy_from_slice(&text[..n]);
                            if !Shell_NotifyIconW(NIM_MODIFY, &tray).as_bool() {
                                let _ = Shell_NotifyIconW(NIM_ADD, &tray);
                            }
                        }
                    }
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

unsafe fn window(class: PCWSTR, proc: WNDPROC, ex: WINDOW_EX_STYLE) -> Result<HWND> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW {
            lpfnWndProc: proc,
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            bail!("cannot register the window: {}", windows::core::Error::from_thread());
        }
        Ok(CreateWindowExW(ex, class, w!("Sidekid"), WS_POPUP, 0, 0, 10, 10, None, None, Some(instance), None)?)
    }
}

unsafe fn place(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, round: i32) {
    unsafe {
        if round > 0 {
            SetWindowRgn(hwnd, Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, round, round)), true);
        }
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

unsafe fn show_toast(hwnd: HWND, text: String, asks: bool) {
    unsafe {
        *TOAST_TEXT.lock().unwrap() = text;
        TOAST_ASKS.store(asks, Ordering::SeqCst);
        // A sound is always fine; the message itself waits until the game lets go of the screen.
        let _ = MessageBeep(MB_ICONASTERISK);
        pop_toast(hwnd);
    }
}

unsafe fn pop_toast(hwnd: HWND) {
    unsafe {
        if exclusive() {
            SetTimer(Some(hwnd), LATER_TIMER, LATER_MS, None);
            return;
        }
        let _ = KillTimer(Some(hwnd), LATER_TIMER);
        let m = monitor_rect(GetForegroundWindow());
        let asks = TOAST_ASKS.load(Ordering::SeqCst);
        let (w, h) = (px(680).min(m.right - m.left), px(if asks { 206 } else { 130 }));
        place(hwnd, (m.left + m.right - w) / 2, m.top + px(36), w, h, px(28));
        let _ = InvalidateRect(Some(hwnd), None, true);
        SetTimer(Some(hwnd), HIDE_TIMER, if asks { WARN_MS } else { TOAST_MS }, None);
    }
}

/// Windows often hides new icons next to the clock behind an arrow. So as long as someone is there, a small red eye is
/// in the corner too, unless something fills the screen: a window over a game could minimise it.
unsafe fn show_eye(eye: HWND, live: bool, badge: HWND) {
    unsafe {
        let show = live && !full_screen_in_front() && !IsWindowVisible(badge).as_bool();
        if show == IsWindowVisible(eye).as_bool() {
            return;
        }
        if show {
            let size = px(38);
            place(eye, GetSystemMetrics(SM_CXSCREEN) - size - px(16), px(12), size, size, size);
        } else {
            let _ = ShowWindow(eye, SW_HIDE);
        }
    }
}

unsafe fn show_badge(hwnd: HWND, kind: Option<Badge>) {
    unsafe {
        *BADGE.lock().unwrap() = kind;
        let _ = KillTimer(Some(hwnd), HIDE_TIMER);
        let _ = KillTimer(Some(hwnd), LATER_TIMER);
        let _ = ShowWindow(hwnd, SW_HIDE);
        pop_badge(hwnd);
    }
}

/// Shows the badge, or waits while something is full screen.
unsafe fn pop_badge(hwnd: HWND) {
    unsafe {
        let Some(kind) = *BADGE.lock().unwrap() else { return };
        if full_screen_in_front() {
            SetTimer(Some(hwnd), LATER_TIMER, LATER_MS, None);
            return;
        }
        let _ = KillTimer(Some(hwnd), LATER_TIMER);
        if kind == Badge::Watching {
            SetTimer(Some(hwnd), HIDE_TIMER, BADGE_MS, None);
        }
        let (w, h) = (px(match kind {
            Badge::Controlling => 330,
            Badge::Talking => 250,
            Badge::Watching => 210,
        }), px(38));
        place(hwnd, GetSystemMetrics(SM_CXSCREEN) - w - px(16), px(12), w, h, px(18));
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
}

unsafe fn show_cover(hwnd: HWND, kind: Option<Cover>, behind: &mut HWND) {
    unsafe {
        *COVER_KIND.lock().unwrap() = kind;
        if kind.is_none() {
            let _ = KillTimer(Some(hwnd), RAISE_TIMER);
            let _ = ShowWindow(hwnd, SW_HIDE);
            if IsWindow(Some(*behind)).as_bool() {
                let _ = ShowWindowAsync(*behind, SW_RESTORE);
                let _ = SetForegroundWindow(*behind);
            }
            *behind = HWND::default();
            return;
        }
        if !IsWindowVisible(hwnd).as_bool() {
            *COVERED_AT.lock().unwrap() = Some(Instant::now());
            // The same as clicking minimise yourself; that makes a full screen game let go of the screen.
            let front = GetForegroundWindow();
            if !front.is_invalid() && front != GetDesktopWindow() && front != GetShellWindow() {
                *behind = front;
                let _ = ShowWindowAsync(front, SW_MINIMIZE);
            }
        }
        raise_cover(hwnd);
        // Redraw only here; doing it every half second would make the screen flicker.
        let _ = InvalidateRect(Some(hwnd), None, true);
        let _ = SetForegroundWindow(hwnd);
        SetTimer(Some(hwnd), RAISE_TIMER, 500, None);
    }
}

unsafe fn raise_cover(hwnd: HWND) {
    unsafe {
        place(
            hwnd,
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
            0,
        );
        // Our own signs stay above our own cover.
        for sign in &SIGNS {
            let sign = HWND(sign.load(Ordering::SeqCst) as *mut c_void);
            if IsWindowVisible(sign).as_bool() {
                let _ = SetWindowPos(sign, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            }
        }
    }
}

extern "system" fn toast_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let text = TOAST_TEXT.lock().unwrap().clone();
                let asks = TOAST_ASKS.load(Ordering::SeqCst);
                paint(hwnd, LAMP, |dc, mut r| {
                    if asks {
                        let at = toast_button(r);
                        button(dc, at, INK, LAMP);
                        r.bottom = at.top;
                    }
                    r.left += px(24);
                    r.right -= px(24);
                    let size = if text.chars().count() > 34 { 26 } else { 44 };
                    write(dc, &text, r, px(size), INK, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS);
                });
                LRESULT(0)
            }
            WM_TIMER if wp.0 == LATER_TIMER => {
                pop_toast(hwnd);
                LRESULT(0)
            }
            WM_TIMER | WM_LBUTTONUP => {
                let _ = KillTimer(Some(hwnd), HIDE_TIMER);
                let _ = ShowWindow(hwnd, SW_HIDE);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                if msg == WM_LBUTTONUP && TOAST_ASKS.load(Ordering::SeqCst) && hit(toast_button(r), lp) {
                    ask_for_time();
                }
                LRESULT(0)
            }
            TRAY_CLICK if lp.0 as u32 & 0xFFFF == WM_RBUTTONUP => {
                tray_menu(hwnd);
                LRESULT(0)
            }
            TRAY_CLICK if lp.0 as u32 & 0xFFFF == WM_LBUTTONUP => {
                // Do not wait here: ringing shows a message in this window too.
                std::thread::spawn(|| {
                    if let Some(ring) = RING.get() {
                        ring();
                    }
                });
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_CLOSE => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

extern "system" fn badge_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let text = match *BADGE.lock().unwrap() {
                    Some(Badge::Controlling) => t!("Someone is using your PC"),
                    Some(Badge::Talking) => t!("Your microphone is on"),
                    _ => t!("Someone is watching"),
                };
                paint(hwnd, INK, |dc, r| {
                    write(dc, &text, r, px(18), LAMP, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                });
                LRESULT(0)
            }
            WM_TIMER if wp.0 == LATER_TIMER => {
                pop_badge(hwnd);
                LRESULT(0)
            }
            WM_TIMER => {
                let _ = KillTimer(Some(hwnd), HIDE_TIMER);
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_CLOSE => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

extern "system" fn eye_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                paint(hwnd, RED, |dc, r| {
                    let icon = HICON(EYE.load(Ordering::SeqCst) as *mut c_void);
                    let size = px(26);
                    let at = (r.right - size) / 2;
                    let _ = DrawIconEx(dc, at, at, icon, size, size, 0, None, DI_NORMAL);
                });
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_CLOSE => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

extern "system" fn cover_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let kind = *COVER_KIND.lock().unwrap();
                let ask = *ASK.lock().unwrap();
                let (title, line) = match kind {
                    Some(Cover::Night) => (t!("Time to stop"), t!("Sleep well!")),
                    Some(Cover::Early(from)) => {
                        let time = format!("{}:{:02}", from / 60, from % 60);
                        (t!("Wait a little"), t!("You can play from {}.", time))
                    }
                    Some(Cover::Pause) => (t!("Break time"), t!("Your play time waits for you.")),
                    Some(Cover::Lock) => (t!("The PC is locked"), t!("Ask if you can play again.")),
                    Some(Cover::TimeUp) => (t!("Play time is over"), t!("See you tomorrow!")),
                    None => (String::new(), String::new()),
                };
                paint(hwnd, INK, |dc, _| {
                    // In the middle of the main screen, even with more screens.
                    let left = -GetSystemMetrics(SM_XVIRTUALSCREEN);
                    let top = -GetSystemMetrics(SM_YVIRTUALSCREEN);
                    let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
                    let mid = top + h / 2;
                    let area = |a: i32, b: i32| RECT { left, right: left + w, top: a, bottom: b };
                    write(dc, &title, area(mid - px(110), mid), px(84), LAMP, DT_CENTER | DT_BOTTOM | DT_SINGLELINE);
                    write(dc, &line, area(mid + px(16), mid + px(80)), px(32), PAPER, DT_CENTER | DT_TOP | DT_SINGLELINE);
                    if !may_ask(kind) {
                        return;
                    }
                    let answer = match ask {
                        Ask::Can => return button(dc, cover_button(), LAMP, INK),
                        Ask::Waiting => t!("Your question is on its way."),
                        Ask::Refused => t!("Not now. You can ask again later."),
                        Ask::Nobody => return,
                    };
                    let at = cover_button();
                    write(dc, &answer, area(at.top, at.bottom), px(26), LAMP, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                });
                LRESULT(0)
            }
            WM_TIMER => {
                // A message from home stays readable.
                if !FindWindowW(w!("SidekidMessage"), None).is_ok_and(|t| IsWindowVisible(t).as_bool()) {
                    raise_cover(hwnd);
                    if GetForegroundWindow() != hwnd {
                        let _ = SetForegroundWindow(hwnd);
                    }
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let ready = COVERED_AT.lock().unwrap().is_none_or(|t| t.elapsed() > CLICKED_ON);
                let can = may_ask(*COVER_KIND.lock().unwrap()) && *ASK.lock().unwrap() == Ask::Can;
                if ready && can && hit(cover_button(), lp) {
                    ask_for_time();
                }
                LRESULT(0)
            }
            // Alt+F4 does not close a break.
            WM_CLOSE | WM_SYSCOMMAND => LRESULT(0),
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Only when the time is up; a break or a lock was a choice.
fn may_ask(cover: Option<Cover>) -> bool {
    matches!(cover, Some(Cover::TimeUp | Cover::Night))
}

/// Not waiting for it: asking shows a message in these windows too.
fn ask_for_time() {
    std::thread::spawn(|| {
        if let Some(ask) = MORE_TIME.get() {
            ask();
        }
    });
}

fn toast_button(r: RECT) -> RECT {
    let (mid, bottom) = ((r.left + r.right) / 2, r.bottom - px(22));
    RECT { left: mid - px(190), right: mid + px(190), top: bottom - px(56), bottom }
}

/// On the main screen, well below the middle: that is where the mouse of a game usually is.
fn cover_button() -> RECT {
    unsafe {
        let mid = -GetSystemMetrics(SM_XVIRTUALSCREEN) + GetSystemMetrics(SM_CXSCREEN) / 2;
        let top = -GetSystemMetrics(SM_YVIRTUALSCREEN) + GetSystemMetrics(SM_CYSCREEN) / 2 + px(140);
        RECT { left: mid - px(200), right: mid + px(200), top, bottom: top + px(64) }
    }
}

fn hit(r: RECT, lp: LPARAM) -> bool {
    let (x, y) = ((lp.0 & 0xFFFF) as i16 as i32, (lp.0 >> 16 & 0xFFFF) as i16 as i32);
    (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)
}

unsafe fn button(dc: HDC, r: RECT, back: COLORREF, ink: COLORREF) {
    unsafe {
        let brush = CreateSolidBrush(back);
        let (old, pen) = (SelectObject(dc, brush.into()), SelectObject(dc, GetStockObject(NULL_PEN)));
        let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, px(18), px(18));
        SelectObject(dc, pen);
        SelectObject(dc, old);
        let _ = DeleteObject(brush.into());
        write(dc, &t!("Can I play a bit longer?"), r, px(26), ink, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
}

/// A right click on the eye.
unsafe fn tray_menu(hwnd: HWND) {
    const CALL: usize = 1;
    const MORE: usize = 2;
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let (more, call) = (wide(&t!("Can I play a bit longer?")), wide(&t!("Call home")));
        let _ = AppendMenuW(menu, MF_STRING, MORE, PCWSTR(more.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, CALL, PCWSTR(call.as_ptr()));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // Otherwise Windows leaves the menu open when you click next to it.
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, None, hwnd, None);
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match picked.0 as usize {
            MORE => ask_for_time(),
            CALL => {
                let _ = PostMessageW(Some(hwnd), TRAY_CLICK, WPARAM(0), LPARAM(WM_LBUTTONUP as isize));
            }
            _ => {}
        }
    }
}

unsafe fn paint(hwnd: HWND, back: COLORREF, draw: impl FnOnce(HDC, RECT)) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(hwnd, &mut ps);
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        let brush = CreateSolidBrush(back);
        FillRect(dc, &r, brush);
        let _ = DeleteObject(brush.into());
        SetBkMode(dc, TRANSPARENT);
        draw(dc, r);
        let _ = EndPaint(hwnd, &ps);
    }
}

unsafe fn write(dc: HDC, text: &str, mut r: RECT, height: i32, color: COLORREF, format: DRAW_TEXT_FORMAT) {
    unsafe {
        let font = CreateFontW(
            -height, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY, 0, w!("Segoe UI"),
        );
        let old = SelectObject(dc, font.into());
        SetTextColor(dc, color);
        let mut text: Vec<u16> = text.encode_utf16().collect();
        DrawTextW(dc, &mut text, &mut r, format | DT_NOPREFIX);
        SelectObject(dc, old);
        let _ = DeleteObject(font.into());
    }
}

/// A yellow square with an eye, drawn instead of shipped as a file.
unsafe fn eye_icon(lit: bool) -> Result<HICON> {
    let around = if lit { &[0x2E, 0x3F, 0xF0, 0xFF] } else { &[0x47, 0xCB, 0xFF, 0xFF] };
    const N: i32 = 32;
    let mut bgra = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
            let corner = (dx.abs() - 9.5).max(0.0).hypot((dy.abs() - 9.5).max(0.0)) <= 6.0;
            let eye = (dx / 11.5).powi(2) + (dy.abs() + 5.0).powi(2) / 144.0 < 1.0;
            let pupil = dx.hypot(dy) < 3.6;
            bgra.extend_from_slice(match (corner, eye && !pupil) {
                (false, _) => &[0, 0, 0, 0],
                (true, true) => &[0x1E, 0x1B, 0x0F, 0xFF],
                (true, false) => around,
            });
        }
    }
    let mask = [0u8; (N * N / 8) as usize];
    Ok(unsafe { CreateIcon(None, N, N, 1, 32, mask.as_ptr(), bgra.as_ptr())? })
}

// ---------------------------------------------------------------- For installing

/// The language of this account, such as `nl-BE`.
pub fn language() -> String {
    let mut name = [0u16; 85];
    let len = unsafe { windows::Win32::Globalization::GetUserDefaultLocaleName(&mut name) };
    String::from_utf16_lossy(&name[..(len.max(1) - 1) as usize])
}

pub fn message(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let text = wide(text);
    unsafe { MessageBoxW(None, PCWSTR(text.as_ptr()), w!("Sidekid"), style | MB_SETFOREGROUND) }
}

/// Asks Windows to start this program as administrator.
pub fn run_as_admin(arg: &str) -> Result<()> {
    let exe = wide(&std::env::current_exe()?.to_string_lossy());
    let arg = wide(arg);
    let r = unsafe { ShellExecuteW(None, w!("runas"), PCWSTR(exe.as_ptr()), PCWSTR(arg.as_ptr()), None, SW_SHOWNORMAL) };
    if r.0 as isize <= 32 {
        bail!("{}", t!("Windows did not give permission."));
    }
    Ok(())
}

/// For the desktop shortcut: does the same as a click on the eye next to the clock.
pub fn ring_running() -> Result<()> {
    unsafe {
        let running = FindWindowW(w!("SidekidMessage"), None).ok().context(t!("Sidekid is not running"))?;
        PostMessageW(Some(running), TRAY_CLICK, WPARAM(0), LPARAM(WM_LBUTTONUP as isize))?;
    }
    Ok(())
}

pub fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const c_void));
        text.map(PathBuf::from)
    }
}

/// The shared desktop, and the one of whoever is signed in (which can live in OneDrive).
pub fn desktops() -> Vec<PathBuf> {
    [FOLDERID_PublicDesktop, FOLDERID_Desktop].iter().filter_map(known_folder).collect()
}

pub fn make_shortcut(at: &Path, exe: &Path, arg: &str, icon: &Path, about: &str) -> Result<()> {
    use windows::Win32::System::Com::*;
    let text = |p: &Path| wide(&p.to_string_lossy());
    let (at, exe, icon) = (text(at), text(exe), text(icon));
    let (arg, about) = (wide(arg), wide(about));
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(exe.as_ptr()))?;
        link.SetArguments(PCWSTR(arg.as_ptr()))?;
        link.SetIconLocation(PCWSTR(icon.as_ptr()), 0)?;
        link.SetDescription(PCWSTR(about.as_ptr()))?;
        link.cast::<IPersistFile>()?.Save(PCWSTR(at.as_ptr()), true)?;
    }
    Ok(())
}
