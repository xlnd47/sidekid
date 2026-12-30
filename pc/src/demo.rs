//! A simulated pc: draws a blocky landscape with someone walking through it.

use crate::asks::Ask;
use crate::engine::Cover;
use crate::platform::{Badge, Platform, Raw as Picture, Screen, SendVoice, Sound, Sounds, Voice, WINDOWS_SOUNDS};
use crate::takeover::Raw;
use anyhow::Result;
use sidekid_lang::t;
use sidekid_proto::files::Place;
use sidekid_proto::{Cursor, Group, Power, Shell, Snapshot};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Shown {
    cover: Option<Cover>,
    toast: Option<Instant>,
    pub badge: Option<Badge>,
    pub live: bool,
    pub shortcut: bool,
    pub game_aside: bool,
    /// How often there was a new pairing code, and whether keeping one fails.
    pub codes: u32,
    pub full: bool,
    /// For the tests: the game will not go away, or an administrator window is in front.
    pub stubborn: bool,
    pub admin: bool,
    pub shield_access: bool,
    pub shielded: bool,
    pub anticheat: bool,
    pointer: (u16, u16),
    dots: Vec<(u16, u16)>,
    pub injected: Vec<Raw>,
    pub calm: bool,
    pub running: Vec<String>,
    pub updates: Vec<usize>,
    pub mic_open: bool,
    pub clipboard_files: Vec<PathBuf>,
    pub shell: Vec<Shell>,
    pub ring: Option<Arc<dyn Fn() + Send + Sync>>,
    pub ask: Option<Arc<dyn Fn() + Send + Sync>>,
    pub asking: Option<Ask>,
    /// The last message on the screen.
    pub said: String,
    clipboard: String,
    pub sounds: Sounds,
    pub own_voice_full: bool,
}

pub struct Demo {
    pub shown: Arc<Mutex<Shown>>,
    start: Instant,
}

impl Demo {
    pub fn new() -> Self {
        let running = LIST.iter().map(|(exe, ..)| exe.to_string()).collect();
        let app = |exe: &str, volume, playing| Sound { exe: exe.into(), title: String::new(), volume, muted: false, playing };
        let sounds = Sounds {
            device: "Headphones (simulated)".into(),
            volume: 0.62,
            muted: false,
            apps: vec![
                app("chrome.exe", 0.55, false),
                app("Minecraft.Windows.exe", 1.0, true),
                app("Discord.exe", 0.8, false),
                app("EpicGamesLauncher.exe", 1.0, false),
                app(WINDOWS_SOUNDS, 0.4, false),
            ],
        };
        Self { shown: Arc::new(Mutex::new(Shown { running, sounds, ..Default::default() })), start: Instant::now() }
    }
}

/// A few folders to browse through.
fn demo_files() -> PathBuf {
    let root = std::env::temp_dir().join(format!("sidekid-demo-{}", std::process::id()));
    if !root.exists() {
        for dir in ["Desktop/Drawings", "Desktop/Minecraft worlds/Castle", "Downloads", "Documents", "C:/Program Files", "D:/Epic"] {
            let _ = std::fs::create_dir_all(root.join(dir));
        }
        for (name, size) in [("Drawings/dragon.png", 240_000), ("Minecraft worlds/Castle/level.dat", 9_000), ("my best goal.mp4", 38_400_000), ("homework.docx", 48_000), ("list.txt", 120)] {
            let _ = std::fs::write(root.join("Desktop").join(name), vec![7u8; size]);
        }
    }
    root
}

/// Repeats everything it hears.
struct Echo {
    send: Mutex<SendVoice>,
    shown: Arc<Mutex<Shown>>,
}

impl Voice for Echo {
    fn play(&self, frame: &[u8]) {
        (self.send.lock().unwrap())(frame.to_vec());
    }
    fn problem(&self) -> Option<String> {
        None
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        println!("[call] hung up, microphone closed");
        self.shown.lock().unwrap().mic_open = false;
    }
}

/// exe, count, processor, MB, window
const LIST: &[(&str, u32, f32, u64, Option<&str>)] = &[
    ("Minecraft.Windows.exe", 1, 21.4, 2310, Some("Minecraft")),
    ("chrome.exe", 14, 3.2, 1240, Some("YouTube - Google Chrome")),
    ("Discord.exe", 6, 0.8, 410, Some("Discord")),
    ("steam.exe", 1, 0.2, 180, None),
    ("steamwebhelper.exe", 7, 0.6, 520, None),
    ("EpicGamesLauncher.exe", 1, 0.4, 260, None),
    ("NVIDIA Overlay.exe", 3, 0.3, 210, None),
    ("svchost.exe", 82, 0.9, 960, None),
    ("explorer.exe", 1, 0.3, 190, None),
    ("dwm.exe", 1, 2.1, 140, None),
    ("MsMpEng.exe", 1, 0.5, 230, None),
    ("sidekid-pc.exe", 1, 0.1, 14, None),
];

impl Platform for Demo {
    fn cursor(&self) -> Cursor {
        let (x, _) = self.shown.lock().unwrap().pointer;
        if x > 40_000 { Cursor::Text } else { Cursor::Arrow }
    }
    fn calm(&self, on: bool) {
        self.shown.lock().unwrap().calm = on;
    }
    fn processes(&self) -> Result<Snapshot> {
        let running = self.shown.lock().unwrap().running.clone();
        let wave = (self.start.elapsed().as_secs_f32() * 0.7).sin() * 0.15 + 1.0;
        let groups: Vec<Group> = LIST
            .iter()
            .filter(|(exe, ..)| running.iter().any(|r| r == exe))
            .map(|(exe, count, cpu, mb, title)| Group {
                exe: exe.to_string(),
                count: *count,
                cpu: cpu * wave,
                mem: mb << 20,
                title: title.map(Into::into),
                ..Default::default()
            })
            .collect();
        Ok(Snapshot {
            cpu: groups.iter().map(|g| g.cpu).sum(),
            mem_used: 9_400 << 20,
            mem_total: 16 << 30,
            disk_free: 38 << 30,
            disk_total: 238 << 30,
            uptime_secs: 7_260 + self.start.elapsed().as_secs(),
            groups,
        })
    }
    fn running(&self, exes: &[String]) -> Vec<String> {
        let s = self.shown.lock().unwrap();
        s.running.iter().filter(|r| exes.iter().any(|e| e.eq_ignore_ascii_case(r))).cloned().collect()
    }
    fn end(&self, exe: &str, force: bool) -> Result<()> {
        println!("[process] stop {exe}, immediately: {force}");
        self.shown.lock().unwrap().running.retain(|r| !r.eq_ignore_ascii_case(exe));
        Ok(())
    }
    fn power(&self, power: Power) -> Result<()> {
        println!("[pc] {power:?}");
        Ok(())
    }
    fn set_clipboard(&self, text: &str) -> Result<()> {
        println!("[clipboard] {} characters", text.chars().count());
        self.shown.lock().unwrap().clipboard = text.into();
        Ok(())
    }
    fn clipboard(&self) -> Result<String> {
        Ok(self.shown.lock().unwrap().clipboard.clone())
    }
    fn talk(&self, send: SendVoice) -> Result<Box<dyn Voice>> {
        println!("[call] started, microphone open");
        self.shown.lock().unwrap().mic_open = true;
        Ok(Box::new(Echo { send: Mutex::new(send), shown: self.shown.clone() }))
    }
    fn as_the_user(&self) -> Result<Box<dyn std::any::Any>> {
        Ok(Box::new(()))
    }
    fn sounds(&self) -> Result<Sounds> {
        Ok(self.shown.lock().unwrap().sounds.clone())
    }
    fn set_sound(&self, exe: Option<&str>, volume: f32, muted: Option<bool>) -> Result<()> {
        println!("[sound] {} to {:.0} %, muted: {muted:?}", exe.unwrap_or("everything"), volume * 100.0);
        let s = &mut self.shown.lock().unwrap().sounds;
        let (v, m) = match exe {
            None => (&mut s.volume, &mut s.muted),
            Some(exe) => {
                let app = s.apps.iter_mut().find(|a| a.exe.eq_ignore_ascii_case(exe));
                let app = app.ok_or_else(|| anyhow::anyhow!(t!("{} is no longer making sound", exe)))?;
                (&mut app.volume, &mut app.muted)
            }
        };
        *v = volume;
        *m = muted.unwrap_or(*m);
        Ok(())
    }
    fn own_voice_full(&self) -> Result<()> {
        self.shown.lock().unwrap().own_voice_full = true;
        Ok(())
    }
    fn on_ring(&self, ring: Box<dyn Fn() + Send + Sync>) {
        let ring: Arc<dyn Fn() + Send + Sync> = ring.into();
        self.shown.lock().unwrap().ring = Some(ring.clone());
        // So the ring can also be tried by hand: after this many seconds.
        if let Ok(after) = std::env::var("SIDEKID_RING") {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(after.parse().unwrap_or(4)));
                ring();
            });
        }
    }
    fn keep_code(&self, _: &sidekid_proto::PairCode) -> Result<()> {
        let mut shown = self.shown.lock().unwrap();
        anyhow::ensure!(!shown.full, "no room on the disk");
        shown.codes += 1;
        Ok(())
    }

    fn launch_door(&self) -> Result<crate::gate::Started> {
        let ((orders, ours), (said, words)) = (std::io::pipe()?, std::io::pipe()?);
        std::thread::spawn(move || println!("[door] closed: {:?}", sidekid_away::stand_guard(orders, words)));
        Ok(crate::gate::Started { orders: Box::new(ours), words: Box::new(said), leash: Box::new(()) })
    }
    fn places(&self) -> Vec<Place> {
        let root = demo_files();
        let place = |name: &str| Place { name: name.into(), path: root.join(name).to_string_lossy().into_owned(), disk: None };
        let disk = |name: &str, free: u64, total: u64| Place { disk: Some((free << 30, total << 30)), ..place(name) };
        vec![place("Desktop"), place("Downloads"), place("Documents"), disk("C:", 41, 238), disk("D:", 874, 931)]
    }
    fn is_hidden(&self, _: &std::fs::Metadata, name: &str) -> bool {
        name.starts_with('.')
    }
    fn clipboard_files(&self) -> Vec<PathBuf> {
        self.shown.lock().unwrap().clipboard_files.clone()
    }
    fn set_clipboard_files(&self, files: &[PathBuf]) -> Result<()> {
        println!("[clipboard] {} files", files.len());
        self.shown.lock().unwrap().clipboard_files = files.to_vec();
        Ok(())
    }
    fn put_shortcut(&self) -> Result<()> {
        println!("[desktop] call home");
        self.shown.lock().unwrap().shortcut = true;
        Ok(())
    }
    fn log_text(&self) -> String {
        "26-12 16:20:01 started (simulated)".into()
    }
    fn install_update(&self, bytes: &[u8]) -> Result<()> {
        println!("[update] {} bytes", bytes.len());
        self.shown.lock().unwrap().updates.push(bytes.len());
        Ok(())
    }

    fn active_app(&self) -> Option<String> {
        self.game_in_front()
    }
    fn game_in_front(&self) -> Option<String> {
        let s = self.shown.lock().unwrap();
        (!s.game_aside).then(|| if s.anticheat { "Fortnite" } else { "Minecraft" }.into())
    }
    fn put_aside(&self) {
        println!("[screen] game moved aside");
        let mut s = self.shown.lock().unwrap();
        s.game_aside = !s.stubborn;
    }
    fn shell(&self, what: Shell) -> Result<()> {
        println!("[windows] {what:?}");
        self.shown.lock().unwrap().shell.push(what);
        Ok(())
    }
    fn shield_access(&self, on: bool) {
        self.shown.lock().unwrap().shield_access = on;
    }
    fn is_shielded(&self) -> bool {
        self.shown.lock().unwrap().shielded
    }
    fn bring_back(&self) {
        println!("[screen] game back");
        self.shown.lock().unwrap().game_aside = false;
    }
    fn admin_in_front(&self) -> bool {
        self.shown.lock().unwrap().admin
    }
    fn inject(&self, events: &[Raw]) {
        let mut s = self.shown.lock().unwrap();
        for e in events {
            match e {
                Raw::Move { x, y } => s.pointer = (*x, *y),
                Raw::Button { down: true, .. } => {
                    let at = s.pointer;
                    s.dots.push(at);
                }
                _ => {}
            }
            if !matches!(e, Raw::Move { .. }) {
                println!("[input] {e:?}");
            }
            s.injected.push(*e);
        }
    }
    fn open_screen(&self) -> Result<Box<dyn Screen>> {
        Ok(Box::new(DemoScreen { shown: self.shown.clone(), start: self.start, buf: vec![0; W * H * 4] }))
    }
    fn toast(&self, text: &str) -> bool {
        println!("[screen] message: {text}");
        let mut s = self.shown.lock().unwrap();
        s.toast = Some(Instant::now());
        s.said = text.into();
        true
    }
    fn warn(&self, text: &str) {
        self.toast(text);
    }
    fn asking(&self, ask: Ask) {
        println!("[screen] asking for more time: {ask:?}");
        self.shown.lock().unwrap().asking = Some(ask);
    }
    fn on_ask(&self, ask: Box<dyn Fn() + Send + Sync>) {
        let ask: Arc<dyn Fn() + Send + Sync> = ask.into();
        self.shown.lock().unwrap().ask = Some(ask.clone());
        // So it can also be tried by hand: every few seconds, until there is an answer.
        if std::env::var_os("SIDEKID_ASK").is_some() {
            std::thread::spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(3));
                    ask();
                }
            });
        }
    }
    fn cover(&self, cover: Option<Cover>) {
        println!("[screen] covered: {cover:?}");
        self.shown.lock().unwrap().cover = cover;
    }
    fn badge(&self, badge: Option<Badge>) {
        println!("[screen] badge: {badge:?}");
        let mut s = self.shown.lock().unwrap();
        s.badge = badge;
        if badge != Some(Badge::Controlling) {
            s.dots.clear();
        }
    }
    fn live(&self, on: bool) {
        self.shown.lock().unwrap().live = on;
    }
    fn tray_text(&self, _text: &str) {}
}

const W: usize = 1920;
const H: usize = 1080;
/// Everything is drawn for 1280 by 720.
const ZOOM: i32 = 3;

struct DemoScreen {
    shown: Arc<Mutex<Shown>>,
    start: Instant,
    buf: Vec<u8>,
}

impl DemoScreen {
    /// Sizes are those of a 1280 by 720 screen.
    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, rgb: u32) {
        let px = [rgb as u8, (rgb >> 8) as u8, (rgb >> 16) as u8, 255];
        let clamp = |v: i32, max: usize| (v * ZOOM / 2).clamp(0, max as i32) as usize;
        for row in clamp(y, H)..clamp(y + h, H) {
            let (a, b) = (clamp(x, W), clamp(x + w, W));
            self.buf[(row * W + a) * 4..(row * W + b) * 4].as_chunks_mut::<4>().0.fill(px);
        }
    }

    fn show(&self, take: &mut dyn FnMut(&Picture) -> Result<()>) -> Result<bool> {
        take(&Picture { w: W as u32, h: H as u32, stride: W * 4, bgra: &self.buf })?;
        Ok(true)
    }
}

impl Screen for DemoScreen {
    fn grab(&mut self, take: &mut dyn FnMut(&Picture) -> Result<()>) -> Result<bool> {
        const W: usize = 1280;
        const H: usize = 720;
        let (cover, toast, badge, aside, pointer, dots) = {
            let s = self.shown.lock().unwrap();
            (s.cover, s.toast.is_some_and(|t| t.elapsed() < Duration::from_secs(10)), s.badge, s.game_aside, s.pointer, s.dots.clone())
        };
        if cover.is_some() {
            self.rect(0, 0, W as i32, H as i32, 0x0F1B1E);
            self.rect(440, 330, 400, 60, 0xFFCB47);
            return self.show(take);
        }
        if aside {
            // The desktop: icons, a taskbar, the mouse and where was clicked.
            self.rect(0, 0, W as i32, H as i32, 0x2F5468);
            for i in 0..5 {
                self.rect(40, 40 + i * 110, 64, 64, [0xFFCB47, 0x86BD97, 0xEAF2F0, 0xD9660F, 0x9AD4EE][i as usize]);
            }
            self.rect(0, H as i32 - 44, W as i32, 44, 0x0F1B1E);
            let at = |p: (u16, u16)| (p.0 as i32 * W as i32 / 65536, p.1 as i32 * H as i32 / 65536);
            for d in dots {
                let (x, y) = at(d);
                self.rect(x - 9, y - 9, 18, 18, 0xFFCB47);
            }
            let (x, y) = at(pointer);
            self.rect(x - 3, y - 3, 7, 7, 0xFFFFFF);
            self.rect(1040, 20, 220, 40, 0x0F1B1E);
            return self.show(take);
        }
        let walk = (self.start.elapsed().as_millis() / 12) as i32;
        self.rect(0, 0, W as i32, H as i32, 0x9AD4EE);
        self.rect(980, 70, 90, 90, 0xFFE9A3);
        for i in 0..14 {
            let x = (i * 110 - walk / 3).rem_euclid(14 * 110) - 110;
            let top = 330 - (i * 37 % 5) * 26;
            self.rect(x, top, 112, 400, 0x86BD97);
        }
        for i in 0..18 {
            let x = (i * 90 - walk).rem_euclid(18 * 90) - 90;
            let top = 480 - (i * 53 % 4) * 24;
            self.rect(x, top, 92, 40, 0x62A54D);
            self.rect(x, top + 40, 92, 300, 0x7C573A);
            if i % 5 == 1 {
                self.rect(x + 30, top - 110, 28, 110, 0x6B4628);
                self.rect(x - 20, top - 190, 130, 90, 0x3D7C3C);
            }
        }
        if toast {
            self.rect(360, 40, 560, 90, 0xFFCB47);
        }
        if badge.is_some() {
            // The little eye that shows someone is there.
            self.rect(1220, 20, 40, 40, 0xF03F2E);
            self.rect(1228, 34, 24, 12, 0xFFFFFF);
            self.rect(1236, 34, 8, 12, 0x0F1B1E);
        }
        self.show(take)
    }
}
