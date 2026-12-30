#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod client;
mod keys;
mod phone;
mod os;
mod settings;
mod talk;
mod tray;
mod view;
mod xfer;

slint::include_modules!();

use anyhow::Result;
use client::{Client, News};
use sidekid_proto::files::{Folder, Piece, Target};
use sidekid_proto::update::Update;
use sidekid_proto::{
    BUILD, DayStat, Input, Level, Mixer, Mode, MouseButton, PairCode, Power, Profile, Quality, Schedule, Shell, Snapshot, Status, ToPc,
};
use settings::Pairing;
use sidekid_lang::{self as lang, t};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{CloseRequestResponse, ComponentHandle, Global, PhysicalPosition, Rgba8Pixel, SharedPixelBuffer, Timer};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tray::Tray;
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton as TrayButton, MouseButtonState, TrayIconEvent};

const NUDGE_AT_MIN: u32 = 5;

/// The newest frame. If they arrive faster than the window draws, only the last one counts.
static FRESH: Mutex<Option<SharedPixelBuffer<Rgba8Pixel>>> = Mutex::new(None);

/// We do not fetch more than this by ourselves when you copy something.
const COPY_LIMIT: u64 = 500 << 20;

/// What is being transferred right now.
struct Job {
    id: u32,
    line: String,
    since: Instant,
    /// Keys that may only go once the file is there: that is pasting.
    then: Vec<Input>,
    /// Then put it on your Mac's clipboard.
    to_clipboard: bool,
}

struct Upload {
    paths: Vec<PathBuf>,
    to: Target,
    then: Vec<Input>,
}

thread_local! {
    static MAIN: RefCell<Option<Rc<Main>>> = const { RefCell::new(None) };
}

/// Runs something on the window thread.
fn with(f: impl FnOnce(&Rc<Main>) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || {
        let k = MAIN.with_borrow(|k| k.clone());
        if let Some(k) = k {
            f(&k);
        }
    });
}

struct Main {
    window: MainWindow,
    popover: Popover,
    nudge: Nudge,
    ringing: Ringing,
    more_time: MoreTime,
    schedule: RefCell<Option<Schedule>>,
    history: RefCell<Vec<DayStat>>,
    /// How many weeks back, and which day is chosen.
    week: Cell<(i32, Option<usize>)>,
    calling: Cell<bool>,
    folder: RefCell<Folder>,
    picked: RefCell<BTreeSet<String>>,
    job: RefCell<Option<Job>>,
    waiting: RefCell<VecDeque<Upload>>,
    fetched: RefCell<Vec<PathBuf>>,
    dropped: RefCell<Vec<PathBuf>>,
    mixer: RefCell<Mixer>,
    /// What still has to go to the pc. While sliding only the last position counts.
    volumes: RefCell<BTreeMap<String, Level>>,
    duck: Cell<Option<u8>>,
    /// When you last pressed copy on the pc.
    copied: Cell<Option<Instant>>,
    /// When a slider was last touched.
    slid: Cell<Option<Instant>>,
    /// Keeps the duration and the note up to date during a call.
    call_clock: Timer,
    tray: RefCell<Option<Tray>>,
    client: RefCell<Option<Client>>,
    pairing: RefCell<Option<Pairing>>,
    /// What we last asked the pc: the quality we watch in.
    asked: Cell<Option<Quality>>,
    snapshot: RefCell<Option<Snapshot>>,
    search: RefCell<String>,
    /// The version for the pc that came with this app.
    update: Option<Update>,
    pc_build: Cell<Option<u64>>,
    full: Cell<bool>,
    status: RefCell<Option<Status>>,
    connected: Cell<bool>,
    popover_hidden: Cell<Option<Instant>>,
    /// Whether we already gave a nudge, so it stays just one.
    nudged: Cell<bool>,
    controlling: Cell<bool>,
    /// Is the window in front, or was it just now?
    looking: Cell<bool>,
    focused: Cell<bool>,
    pinned: Cell<bool>,
    keep_shape: Cell<bool>,
    /// The devices that may come in from outside, in the order of the list.
    away: RefCell<Vec<sidekid_proto::DeviceId>>,
    /// The first one of those that you never said is yours.
    stranger: RefCell<Option<sidekid_proto::Device>>,
    /// The phones that wait for you, in the order of the screen.
    at_the_door: RefCell<Vec<(String, sidekid_proto::DeviceId)>>,
    /// When that list last changed.
    door_moved: Cell<Option<Instant>>,
    /// How many times the square for the phone was shown, so an old clock does not close a new one.
    phone_turn: Cell<u32>,
    /// Why there was no picture the last time we looked.
    picture_problem: RefCell<Option<String>>,
    /// Has the window been made to fit this screen?
    fitted: Cell<bool>,
    /// Was the app active just now? That is how we notice it is opened again.
    active: Cell<bool>,
    awake: Timer,
    /// Do your keys go to the pc, or are you typing in the app itself?
    keys_to_pc: Cell<bool>,
    mods: Cell<winit::keyboard::ModifiersState>,
    /// Width divided by height of the last frame.
    aspect: Cell<f32>,
}

impl Main {
    fn new() -> Result<Rc<Self>> {
        let k = Rc::new(Self {
            window: MainWindow::new()?,
            popover: Popover::new()?,
            nudge: Nudge::new()?,
            ringing: Ringing::new()?,
            more_time: MoreTime::new()?,
            schedule: RefCell::default(),
            history: RefCell::default(),
            week: Cell::new((0, None)),
            calling: Cell::new(false),
            folder: RefCell::default(),
            picked: RefCell::default(),
            job: RefCell::default(),
            waiting: RefCell::default(),
            fetched: RefCell::default(),
            dropped: RefCell::default(),
            mixer: RefCell::default(),
            volumes: RefCell::default(),
            duck: Cell::new(None),
            slid: Cell::new(None),
            copied: Cell::new(None),
            call_clock: Timer::default(),
            tray: RefCell::default(),
            client: RefCell::default(),
            pairing: RefCell::default(),
            asked: Cell::new(None),
            snapshot: RefCell::default(),
            search: RefCell::default(),
            update: bundled_update(),
            pc_build: Cell::new(None),
            full: Cell::new(false),
            status: RefCell::default(),
            connected: Cell::new(false),
            popover_hidden: Cell::new(None),
            nudged: Cell::new(false),
            controlling: Cell::new(false),
            looking: Cell::new(true),
            focused: Cell::new(true),
            pinned: Cell::new(false),
            keep_shape: Cell::new(false),
            away: RefCell::default(),
            stranger: RefCell::default(),
            at_the_door: RefCell::default(),
            door_moved: Cell::new(None),
            phone_turn: Cell::new(0),
            picture_problem: RefCell::default(),
            fitted: Cell::new(false),
            active: Cell::new(true),
            awake: Timer::default(),
            keys_to_pc: Cell::new(false),
            mods: Cell::default(),
            aspect: Cell::new(16.0 / 9.0),
        });
        k.wire(&k.window);
        k.wire(&k.popover);
        k.wire(&k.nudge);
        k.wire(&k.ringing);
        k.wire(&k.more_time);
        let me = Rc::downgrade(&k);
        k.window.window().on_close_requested(move || {
            if let Some(k) = me.upgrade() {
                Timer::single_shot(Duration::ZERO, move || {
                    k.set_full(false);
                    // Without a window the pc need not send processes or volumes either.
                    k.tab_changed();
                    os::show_in_dock(false);
                });
            }
            CloseRequestResponse::HideWindow
        });
        Ok(k)
    }

    fn wire<C: ComponentHandle>(self: &Rc<Self>, c: &C)
    where
        for<'a> App<'a>: Global<'a, C>,
    {
        let app = c.global::<App>();
        let send = |f: fn(&Main, i32)| {
            let me = Rc::downgrade(self);
            move |v: i32| {
                if let Some(k) = me.upgrade() {
                    f(&k, v);
                }
            }
        };
        app.on_add_minutes(send(|k, m| k.send(ToPc::AddMinutes(m))));
        let me = Rc::downgrade(self);
        app.on_change_day(move |day, what, step| {
            if let Some(k) = me.upgrade() {
                k.change_schedule(|s| s.days[day.clamp(0, 6) as usize] = view::step_day(s.days[day.clamp(0, 6) as usize], what, step));
            }
        });
        app.on_copy_days(send(|k, which| {
            k.change_schedule(|s| match which {
                0 => {
                    let monday = s.days[0];
                    s.days[1..5].fill(monday);
                }
                _ => s.days[6] = s.days[5],
            })
        }));
        let f = send(|k, on| k.change_schedule(|s| s.vacation = on != 0));
        app.on_set_vacation(move |on| f(on as i32));
        app.on_week_step(send(|k, step| {
            let (back, _) = k.week.get();
            k.week.set(((back - step).max(0), None));
            k.show_week();
        }));
        app.on_choose_day(send(|k, day| {
            let (back, chosen) = k.week.get();
            k.week.set((back, Some(day as usize).filter(|d| chosen != Some(*d))));
            k.show_week();
        }));
        let f = send(|k, _| k.call(!k.calling.get()));
        app.on_toggle_call(move || f(0));
        let f = send(|k, _| {
            let on = !k.window.global::<App>().get_muted();
            talk::mute(on);
            k.each(|a| a.set_muted(on));
        });
        app.on_toggle_mute(move || f(0));
        let f = send(|k, _| drop(k.ringing.hide()));
        app.on_close_ring(move || f(0));
        app.on_answer(send(|k, minutes| {
            let _ = k.more_time.hide();
            k.send(ToPc::Answer(minutes as u16));
        }));
        let f = send(|k, _| k.toggle(Mode::Pause));
        app.on_toggle_pause(move || f(0));
        let f = send(|k, _| k.toggle(Mode::Lock));
        app.on_toggle_lock(move || f(0));
        let f = send(|k, _| {
            k.hide_popover();
            k.open_window();
        });
        app.on_open_window(move || f(0));
        let f = send(|k, _| {
            let _ = k.nudge.hide();
        });
        app.on_close_nudge(move || f(0));
        let f = send(|k, _| k.set_control(!k.controlling.get()));
        app.on_toggle_control(move || f(0));
        let f = send(|k, _| k.send(ToPc::GameAside));
        app.on_game_aside(move || f(0));
        let f = send(|k, on| k.send(ToPc::PlayGame(on != 0)));
        app.on_game_play(move |on| f(on as i32));
        let f = send(|k, _| k.keys_to_pc.set(false));
        app.on_typing_here(move || f(0));
        let f = send(|k, _| {
            // Full screen is for controlling: take over right away.
            if !k.full.get() {
                k.set_control(true);
            }
            k.set_full(!k.full.get());
        });
        app.on_toggle_full(move || f(0));
        app.on_shell(send(|k, what| {
            k.send(ToPc::Shell(match what {
                0 => Shell::Desktop,
                1 => Shell::StartMenu,
                2 => Shell::Windows,
                _ => Shell::TaskManager,
            }))
        }));
        let f = send(|k, _| {
            let keep = !k.keep_shape.get();
            k.keep_shape.set(keep);
            k.each(|a| a.set_fill(!keep));
            k.remember(|p| p.keep_shape = keep);
        });
        app.on_toggle_fill(move || f(0));
        let f = send(|k, _| {
            k.set_pinned(!k.pinned.get());
            k.remember(|p| p.pinned = k.pinned.get());
        });
        app.on_toggle_pin(move || f(0));
        let me = Rc::downgrade(self);
        app.on_open_folder(move |path| {
            if let Some(k) = me.upgrade() {
                k.picked.borrow_mut().clear();
                k.send(ToPc::List(path.into()));
            }
        });
        let f = send(|k, _| {
            let up = k.folder.borrow().up.clone();
            if let Some(up) = up {
                k.picked.borrow_mut().clear();
                k.send(ToPc::List(up));
            }
        });
        app.on_folder_back(move || f(0));
        let me = Rc::downgrade(self);
        app.on_pick_file(move |path| {
            if let Some(k) = me.upgrade() {
                let path = path.to_string();
                let mut picked = k.picked.borrow_mut();
                if !picked.remove(&path) {
                    picked.insert(path);
                }
                view::folder(&k.window.global::<App>(), &k.folder.borrow(), &picked);
            }
        });
        let f = send(|k, _| {
            let paths: Vec<String> = k.picked.borrow().iter().cloned().collect();
            let names: Vec<String> = paths.iter().map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()).collect();
            k.fetch(view::what(&names), false, |id| ToPc::Fetch { id, paths });
        });
        app.on_fetch_picked(move || f(0));
        let f = send(|k, _| {
            if let Some(paths) = rfd::FileDialog::new().set_title(t!("Send to {}", lang::child())).pick_files() {
                k.upload(Upload { paths, to: k.drop_target(), then: vec![] });
            }
        });
        app.on_choose_files(move || f(0));
        let me = Rc::downgrade(self);
        app.on_set_volume(move |app, percent, muted| {
            if let Some(k) = me.upgrade() {
                k.set_volume(app.into(), Level { percent: percent.clamp(0, 100) as u8, muted });
            }
        });
        app.on_set_duck(send(|k, percent| {
            let percent = percent.clamp(0, 100) as u8;
            k.mixer.borrow_mut().duck = percent;
            k.slide(|| k.duck.set(Some(percent)));
        }));
        let f = send(|k, _| {
            if let Some(job) = &*k.job.borrow() {
                k.send(ToPc::Piece(Piece::Cancel { id: job.id, why: t!("stopped") }));
            }
            k.waiting.borrow_mut().clear();
            xfer::stop(&t!("stopped"));
            k.job_ended(t!("Stopped. Whatever was fully copied is still there."), false);
        });
        app.on_stop_job(move || f(0));
        let f = send(|k, _| {
            let Some(update) = &k.update else { return };
            let file = rfd::FileDialog::new().set_title(t!("Save it for your child's PC")).set_file_name("sidekid-pc.exe").save_file();
            if let Some(file) = file {
                let line = match std::fs::write(&file, &update.exe) {
                    Ok(()) => t!("Saved. Take it to your child's PC, for example on a USB stick, and open it there."),
                    Err(e) => t!("That did not work: {}", e),
                };
                k.each(|a| a.set_saved_line(line.as_str().into()));
            }
        });
        app.on_save_child_app(move || f(0));
        let f = send(|k, _| {
            let first = k.fetched.borrow().first().cloned().unwrap_or_else(xfer::inbox);
            os::reveal(&first);
        });
        app.on_reveal_job(move || f(0));
        let f = send(|k, _| k.each(|a| a.set_job_done("".into())));
        app.on_close_job(move || f(0));
        let f = send(|k, _| k.tab_changed());
        app.on_tab_changed(move || f(0));
        let f = send(|k, sharp| k.set_fast(sharp == 0));
        app.on_set_quality(move |sharp| f(sharp as i32));
        let f = send(|k, on| k.set_picture(on == 1));
        app.on_set_picture(move |on| f(on as i32));
        let f = send(|_, _| show_licences());
        app.on_show_licences(move || f(0));
        app.on_process_action(send(|k, what| k.process_action(what)));
        app.on_power(send(|k, what| k.power(what)));
        let f = send(|k, _| {
            if let Some(u) = &k.update {
                k.each(|a| a.set_update_line(t!("The new version is on its way to the PC.").into()));
                k.send(ToPc::Update(u.clone()));
            }
        });
        app.on_update_pc(move || f(0));
        let f = send(|k, _| {
            if let Some(c) = k.client.take() {
                c.stop();
            }
            k.connected.set(false);
            *k.status.borrow_mut() = None;
            k.set_full(false);
            let back = k.pairing.borrow().is_some();
            k.each(|a| {
                a.set_paired(false);
                a.set_can_go_back(back);
                a.set_tab(0);
            });
            k.refresh();
        });
        app.on_pair_again(move || f(0));
        let f = send(|k, _| {
            let kept = k.pairing.borrow().clone();
            if let Some(p) = kept {
                k.connect(p);
            }
        });
        app.on_keep_pairing(move || f(0));
        let me = Rc::downgrade(self);
        app.on_turn_on_away(move |text| {
            let Some(k) = me.upgrade() else { return };
            match view::invitation(&text) {
                Some(guide) => {
                    k.each(|a| a.set_away_error("".into()));
                    k.send(ToPc::SetAway(Some(guide)));
                }
                None => k.each(|a| a.set_away_error(t!("That is not a complete invitation of a guide.").into())),
            }
        });
        let f = send(|k, _| k.send(ToPc::SetAway(None)));
        app.on_turn_off_away(move || f(0));
        let f = send(|k, _| k.send(ToPc::LetIn));
        app.on_let_in(move || f(0));
        let f = send(|k, _| k.send(ToPc::NewCode));
        app.on_new_code(move || f(0));
        let f = send(|k, ours| {
            let Some(d) = k.stranger.take() else { return };
            k.each(|a| a.set_new_phone("".into()));
            if ours == 0 {
                return k.send(ToPc::Forget(d.id));
            }
            k.is_ours(d.id);
        });
        let me = Rc::downgrade(self);
        app.on_welcome_phone(move |check| {
            let Some(k) = me.upgrade() else { return };
            // Something just moved on the screen, so this click may have been meant for something else.
            if k.door_moved.get().is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
                return;
            }
            let id = k.at_the_door.borrow().iter().find(|(c, _)| *c == check.as_str()).map(|(_, id)| *id);
            if let Some(id) = id {
                k.is_ours(id);
                k.send(ToPc::Welcome(id));
            }
        });
        app.on_new_phone_is_ours(move |ours| f(ours as i32));
        app.on_forget_device(send(|k, i| {
            if let Some(id) = k.away.borrow().get(i as usize) {
                k.send(ToPc::Forget(*id));
            }
        }));
        let f = send(|k, on| k.show_phone_code(on == 1));
        app.on_show_phone_code(move |on| f(on as i32));
        let me = Rc::downgrade(self);
        app.on_rename(move |name| {
            if let Some(k) = me.upgrade()
                && !name.trim().is_empty()
            {
                lang::set_child(&name);
                k.remember(|p| p.child = lang::child());
                k.speak();
            }
        });
        let me = Rc::downgrade(self);
        app.on_set_language(move |code| {
            if let Some(k) = me.upgrade() {
                lang::select(&code);
                k.remember(|p| p.language = lang::current().into());
                k.speak();
            }
        });
        let f = send(|k, _| k.send(ToPc::Shortcut));
        app.on_put_shortcut(move || f(0));
        let f = send(|k, _| k.send(ToPc::GetLog));
        app.on_get_log(move || f(0));
        let f = send(|k, _| {
            let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(k.window.global::<App>().get_log_text().to_string()));
        });
        app.on_copy_log(move || f(0));
        let me = Rc::downgrade(self);
        app.on_search(move |text| {
            if let Some(k) = me.upgrade() {
                *k.search.borrow_mut() = text.into();
                k.show_processes();
            }
        });
        let me = Rc::downgrade(self);
        app.on_choose(move |exe| {
            if let Some(k) = me.upgrade() {
                k.each(|a| a.set_chosen(exe.clone()));
                k.show_processes();
            }
        });
        let me = Rc::downgrade(self);
        app.on_pointer(move |kind, x, y, button, shape| {
            if let Some(k) = me.upgrade() {
                k.pointer(kind, x, y, button, shape);
            }
        });
        let me = Rc::downgrade(self);
        app.on_wheel(move |dx, dy| {
            if let Some(k) = me.upgrade() {
                // In Slint up is positive, on the wire down is.
                k.send(ToPc::Input(vec![Input::Wheel { dx: -dx, dy: -dy }]));
            }
        });
        let me = Rc::downgrade(self);
        app.on_say(move |text| {
            if let Some(k) = me.upgrade()
                && !text.trim().is_empty()
            {
                k.send(ToPc::Say(text.trim().into()));
            }
        });
        let me = Rc::downgrade(self);
        app.on_pair(move |code, address, child| {
            if let Some(k) = me.upgrade() {
                k.pair(&code, &address, &child);
            }
        });
    }

    /// Does something with the data of every window.
    fn each(&self, f: impl Fn(&App)) {
        f(&self.window.global::<App>());
        f(&self.popover.global::<App>());
        f(&self.nudge.global::<App>());
        f(&self.ringing.global::<App>());
        f(&self.more_time.global::<App>());
    }

    fn send(&self, message: ToPc) {
        if let Some(c) = &*self.client.borrow() {
            c.send(message);
        }
    }

    /// Why there can be no picture, apart from the pc.
    fn no_picture(&self) -> Option<String> {
        if self.pairing.borrow().as_ref().is_some_and(|p| p.no_picture) {
            return Some(t!("You turned off the picture. You can turn it on again under PC."));
        }
        sidekid_codec::problem()
    }

    /// The square for the phone. It gives access to the pc, so it does not stay on the screen by itself.
    fn show_phone_code(&self, on: bool) {
        let at = self.client.borrow().as_ref().and_then(Client::address);
        let square = self.pairing.borrow().as_ref().filter(|_| on).and_then(|p| phone::square(p, at).ok());
        let Some(square) = square else { return self.each(|a| a.set_phone_code_shown(false)) };
        let image = slint::Image::from_rgb8(square);
        self.each(|a| {
            a.set_phone_code(image.clone());
            a.set_phone_code_shown(true);
        });
        let turn = self.phone_turn.get() + 1;
        self.phone_turn.set(turn);
        Timer::single_shot(Duration::from_secs(120), move || {
            with(move |k| {
                if k.phone_turn.get() == turn {
                    k.show_phone_code(false);
                }
            })
        });
    }

    fn set_picture(&self, on: bool) {
        self.remember(|p| p.no_picture = !on);
        self.each(|a| a.set_picture_on(on));
        if on {
            prepare_codec();
        } else {
            self.set_control(false);
        }
        self.update_watching();
    }

    fn set_control(&self, on: bool) {
        // You would control something you cannot see.
        if on && let Some(why) = self.no_picture() {
            return self.each(|a| a.set_frame_note(why.as_str().into()));
        }
        if self.controlling.replace(on) == on {
            return;
        }
        self.keys_to_pc.set(on);
        self.send(ToPc::Control(on));
        if !on {
            self.set_full(false);
        }
        self.update_watching();
        self.each(|a| {
            a.set_control(on);
            a.set_control_note("".into());
            a.set_game("".into());
            a.set_game_playing(false);
        });
    }

    /// The folder open in Files, otherwise the pc's desktop.
    fn drop_target(&self) -> Target {
        let open = self.window.global::<App>().get_tab() == 5;
        Target::Folder(if open { self.folder.borrow().path.clone() } else { String::new() })
    }

    fn can_transfer(&self) -> bool {
        if self.connected.get() {
            return true;
        }
        let why = t!("The PC cannot be reached right now.");
        self.each(|a| {
            a.set_job_done(why.as_str().into());
            a.set_job_reveal(false);
        });
        false
    }

    fn upload(&self, upload: Upload) {
        if upload.paths.is_empty() || !self.can_transfer() {
            return;
        }
        if self.job.borrow().is_some() {
            return self.waiting.borrow_mut().push_back(upload);
        }
        let Some(client) = self.client.borrow().clone() else { return };
        let names: Vec<String> =
            upload.paths.iter().filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned())).collect();
        let id = xfer::new_id();
        self.begin(Job { id, line: t!("{} on its way to {}", view::what(&names), lang::child()), since: Instant::now(), then: upload.then, to_clipboard: false });
        xfer::upload(id, upload.paths, upload.to, move |m| client.send(m), |news| with(move |k| k.hear(news)));
    }

    fn fetch(&self, what: String, to_clipboard: bool, ask: impl FnOnce(u32) -> ToPc) {
        if !self.can_transfer() || self.job.borrow().is_some() {
            return;
        }
        let id = xfer::new_id();
        xfer::expect(id);
        self.begin(Job { id, line: t!("{} to your computer", what), since: Instant::now(), then: vec![], to_clipboard });
        self.send(ask(id));
    }

    fn begin(&self, job: Job) {
        self.each(|a| {
            a.set_job(true);
            a.set_job_done("".into());
            a.set_job_part(0.0);
            a.set_job_line(job.line.as_str().into());
        });
        *self.job.borrow_mut() = Some(job);
    }

    /// Is this the number of what we are working on now?
    fn is_job(&self, id: u32) -> bool {
        self.job.borrow().as_ref().is_some_and(|j| j.id == id)
    }

    fn job_ended(&self, said: String, reveal: bool) {
        *self.job.borrow_mut() = None;
        self.each(|a| {
            a.set_job(false);
            a.set_job_done(said.as_str().into());
            a.set_job_reveal(reveal);
        });
        // The folder shows at once what was added, and the new free space.
        if self.window.global::<App>().get_tab() == 5 {
            self.send(ToPc::List(self.folder.borrow().path.clone()));
        }
        let next = self.waiting.borrow_mut().pop_front();
        if let Some(next) = next {
            return self.upload(next);
        }
        Timer::single_shot(Duration::from_secs(if reveal { 30 } else { 12 }), move || {
            with(move |k| k.each(|a| if a.get_job_done() == said.as_str() { a.set_job_done("".into()) }));
        });
    }

    /// Finder drops every file separately; wait until they are all there.
    fn drop_file(self: &Rc<Self>, path: PathBuf) {
        self.dropped.borrow_mut().push(path);
        if self.dropped.borrow().len() > 1 {
            return;
        }
        let me = Rc::downgrade(self);
        Timer::single_shot(Duration::from_millis(150), move || {
            if let Some(k) = me.upgrade() {
                k.each(|a| a.set_dropping(false));
                let paths = k.dropped.take();
                k.upload(Upload { paths, to: k.drop_target(), then: vec![] });
            }
        });
    }

    fn change_schedule(&self, f: impl FnOnce(&mut Schedule)) {
        let mut schedule = self.schedule.borrow_mut();
        let Some(s) = &mut *schedule else { return };
        f(s);
        // Show at once; the pc will send back what really applies.
        self.each(|a| view::schedule(a, s));
        self.send(ToPc::SetSchedule(*s));
    }

    fn show_week(&self) {
        let (back, chosen) = self.week.get();
        view::week(&self.window.global::<App>(), &self.history.borrow(), back, chosen);
    }

    fn call(&self, on: bool) {
        if !on {
            self.send(ToPc::Call(false));
            return self.call_ended(String::new());
        }
        if self.calling.replace(true) {
            return;
        }
        let _ = self.ringing.hide();
        self.send(ToPc::Call(true));
        self.ask_mixer();
        self.each(|a| {
            a.set_call(1);
            a.set_call_line(t!("Connecting to {}", lang::child()).into());
            a.set_call_note("".into());
            a.set_muted(false);
        });
    }

    fn call_ended(&self, note: String) {
        self.calling.set(false);
        self.ask_mixer();
        self.call_clock.stop();
        talk::stop();
        self.each(|a| {
            a.set_call(0);
            a.set_call_note(note.as_str().into());
        });
        if !note.is_empty() {
            Timer::single_shot(Duration::from_secs(10), move || {
                with(move |k| k.each(|a| if a.get_call_note() == note.as_str() { a.set_call_note("".into()) }));
            });
        }
    }

    /// Your child's side is ready: only now does your microphone open.
    fn call_started(&self, note: String) {
        if self.window.global::<App>().get_call() == 2 {
            // A new note during the call.
            return self.each(|a| a.set_call_note(note.as_str().into()));
        }
        let Some(client) = self.client.borrow().clone() else { return };
        match talk::start(move |frame| client.send(ToPc::Voice(frame))) {
            Ok(problem) => {
                let note = problem.map(|why| t!("You can hear {}, but {} cannot hear you: {}.", lang::child(), lang::child(), why)).unwrap_or(note);
                self.each(|a| {
                    a.set_call(2);
                    a.set_call_line(t!("You are talking with {}", lang::child()).into());
                    a.set_call_note(note.as_str().into());
                });
                self.call_clock.start(slint::TimerMode::Repeated, Duration::from_millis(200), || {
                    with(|k| {
                        let Some(now) = talk::now() else { return };
                        k.each(|a| {
                            let time = format!("{}:{:02}", now.secs / 60, now.secs % 60);
                            a.set_call_line(t!("You are talking with {}  {}", lang::child(), time).into());
                            a.set_child_speaks(now.child_speaks);
                            if now.mic_blocked && a.get_call_note().is_empty() {
                                a.set_call_note(os::microphone_help().into());
                            }
                        });
                    });
                });
            }
            Err(e) => {
                self.send(ToPc::Call(false));
                self.call_ended(t!("The sound on your computer does not start: {}.", format!("{e:#}")));
            }
        }
    }

    fn tab_changed(&self) {
        let tab = self.window.global::<App>().get_tab();
        let list = self.window.window().is_visible() && tab == 1;
        self.send(ToPc::Processes(list));
        self.ask_mixer();
        if tab == 5 {
            self.send(ToPc::List(self.folder.borrow().path.clone()));
        }
        if tab == 3 {
            self.send(ToPc::GetHistory);
            self.show_week();
        }
        self.each(|a| a.set_tab(tab));
        self.update_watching();
    }

    /// The pc only sends volumes while you see them: in the tab, or during a call.
    fn ask_mixer(&self) {
        let visible = self.window.window().is_visible() && self.window.global::<App>().get_tab() == 6;
        self.send(ToPc::Mixer(visible || self.calling.get()));
    }

    fn set_volume(&self, app: String, level: Level) {
        {
            let mut m = self.mixer.borrow_mut();
            if app.is_empty() {
                m.master = level;
            } else if let Some(a) = m.apps.iter_mut().find(|a| a.exe == app) {
                a.level = level;
            }
        }
        self.slide(|| {
            self.volumes.borrow_mut().insert(app, level);
        });
    }

    /// Your hand comes first; the pc gets the last position at most twenty times a second.
    fn slide(&self, keep: impl FnOnce()) {
        let idle = self.volumes.borrow().is_empty() && self.duck.get().is_none();
        keep();
        self.slid.set(Some(Instant::now()));
        self.each(|a| view::mixer(a, &self.mixer.borrow()));
        if idle {
            Timer::single_shot(Duration::from_millis(50), || {
                with(|k| {
                    for (app, level) in std::mem::take(&mut *k.volumes.borrow_mut()) {
                        k.send(ToPc::SetVolume { app, level });
                    }
                    if let Some(percent) = k.duck.take() {
                        k.send(ToPc::SetDuck(percent));
                    }
                })
            });
        }
    }

    fn show_processes(&self) {
        if let Some(s) = &*self.snapshot.borrow() {
            let a = self.window.global::<App>();
            view::processes(&a, s, &self.search.borrow(), a.get_all_procs(), &a.get_chosen());
        }
    }

    fn process_action(&self, what: i32) {
        let a = self.window.global::<App>();
        let exe = a.get_chosen().to_string();
        self.send(match what {
            0 | 1 => ToPc::End { exe, force: what == 1 },
            _ => ToPc::Block { exe, on: !a.get_chosen_blocked() },
        });
        self.send(ToPc::Processes(true));
    }

    fn power(&self, what: i32) {
        let power = match what {
            0 => Power::Off,
            1 => Power::Restart,
            2 => Power::Sleep,
            _ => {
                let card = self.pairing.borrow().as_ref().and_then(|p| p.card);
                return self.toast(match card.map(client::wake) {
                    Some(Ok(())) => t!("Wake signal sent. This can take a minute."),
                    Some(Err(e)) => t!("Waking did not work: {}", format!("{e:#}")),
                    None => t!("Waking only works after the PC has been connected once."),
                });
            }
        };
        self.send(ToPc::Power(power));
    }

    fn is_ours(&self, id: sidekid_proto::DeviceId) {
        if let Some(p) = &mut *self.pairing.borrow_mut() {
            // Only the ones that still exist, so this never grows.
            p.phones.retain(|id| self.away.borrow().contains(id));
            p.phones.push(id);
            let _ = settings::save(p);
        }
    }

    /// A note that goes away after six seconds.
    fn toast(&self, text: String) {
        self.each(|a| a.set_toast(text.as_str().into()));
        Timer::single_shot(Duration::from_secs(6), move || {
            with(move |k| k.each(|a| if a.get_toast() == text.as_str() { a.set_toast("".into()) }));
        });
    }

    fn set_fast(&self, fast: bool) {
        self.each(|a| a.set_sharp(!fast));
        if let Some(p) = &mut *self.pairing.borrow_mut() {
            p.fast = fast;
            let _ = settings::save(p);
        }
        self.update_watching();
    }

    fn remember(&self, f: impl FnOnce(&mut Pairing)) {
        if let Some(p) = &mut *self.pairing.borrow_mut() {
            f(p);
            let _ = settings::save(p);
        }
    }

    /// Stay on top, and keep watching while you do something else.
    fn set_pinned(&self, on: bool) {
        self.pinned.set(on);
        self.each(|a| a.set_pinned(on));
        self.apply_level();
        if on {
            self.looking.set(true);
        } else if !self.focused.get() {
            self.looking.set(false);
        }
        self.update_watching();
    }

    /// A window only keeps its level once it exists, so set it again after every opening.
    fn apply_level(&self) {
        use winit::window::WindowLevel;
        // Not needed in full screen, where it would hide other apps.
        let level = if self.pinned.get() && !self.full.get() { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal };
        self.window.window().with_winit_window(|w| w.set_window_level(level));
    }

    fn set_full(&self, full: bool) {
        if self.full.replace(full) == full {
            return;
        }
        self.each(|a| {
            a.set_notch(if full { os::notch() } else { 0.0 });
            a.set_full(full);
        });
        os::full_screen(self.window.window(), full);
        self.apply_level();
    }

    fn pointer(&self, kind: i32, x: f32, y: f32, button: i32, shape: f32) {
        if !self.controlling.get() {
            return;
        }
        let (x, y) = in_picture(x, y, shape, if self.full.get() && !self.keep_shape.get() { shape } else { self.aspect.get() });
        let mut inputs = vec![Input::Move { x, y }];
        if kind != 0 {
            self.keys_to_pc.set(true);
            let button = [MouseButton::Left, MouseButton::Middle, MouseButton::Right][button.clamp(0, 2) as usize];
            inputs.push(Input::Button { button, down: kind == 1 });
        }
        self.send(ToPc::Input(inputs));
    }

    /// A key in the window; returns whether it went to the pc.
    fn key(&self, event: &winit::event::KeyEvent) -> bool {
        if !self.controlling.get() || !self.keys_to_pc.get() {
            return false;
        }
        let mods = self.mods.get();
        if keys::is_full_screen(event, mods) {
            self.set_full(!self.full.get());
            return true;
        }
        if keys::is_ctrl_alt_del(event, mods) {
            self.send(ToPc::Shell(Shell::TaskManager));
            return true;
        }
        let inputs = keys::translate(event, mods);
        if inputs.is_empty() {
            return true;
        }
        // Pasting uses your Mac's clipboard, copying brings it to your Mac.
        let copies = keys::clipboard(event, mods);
        // If files from Finder are waiting, they go over first and only then is pasted.
        if copies == Some(false)
            && let Ok(paths) = arboard::Clipboard::new().and_then(|mut c| c.get().file_list())
            && !paths.is_empty()
        {
            self.upload(Upload { paths, to: Target::Clipboard, then: inputs });
            return true;
        }
        if copies == Some(false)
            && let Ok(text) = arboard::Clipboard::new().and_then(|mut c| c.get_text())
        {
            self.send(ToPc::SetClipboard(text));
        }
        self.send(ToPc::Input(inputs));
        if copies == Some(true) {
            Timer::single_shot(Duration::from_millis(250), || {
                with(|k| {
                    k.copied.set(Some(Instant::now()));
                    k.send(ToPc::GetClipboard);
                })
            });
        }
        true
    }

    /// The pc may only touch your clipboard right after you copied something there, and once.
    fn just_copied(&self) -> bool {
        self.controlling.get() && self.copied.take().is_some_and(|t| t.elapsed() < Duration::from_secs(5))
    }

    /// Another language or another name: everything on screen follows, and so does the pc.
    fn speak(&self) {
        let _ = slint::select_bundled_translation(lang::current());
        let languages: Vec<LanguageRow> = lang::all().map(|(code, name)| LanguageRow { code: code.into(), name: name.into() }).collect();
        self.each(|a| {
            a.set_child(lang::child().into());
            a.set_language(lang::current().into());
            a.set_languages(slint::ModelRc::new(slint::VecModel::from(languages.clone())));
        });
        if let Some(tray) = &*self.tray.borrow() {
            tray.speak();
        }
        self.send(ToPc::Profile(Profile { child: lang::child(), language: lang::current().into() }));
        if let Some(s) = &*self.schedule.borrow() {
            self.each(|a| view::schedule(a, s));
        }
        self.show_week();
        self.show_processes();
        view::folder(&self.window.global::<App>(), &self.folder.borrow(), &self.picked.borrow());
        // Texts that are otherwise only set when something happens.
        if self.connected.get() {
            self.each(|a| a.set_link_text(t!("Connected").into()));
            self.show_version_line();
        }
        if self.asked.get().is_none() && !self.window.global::<App>().get_frame_note().is_empty() {
            self.each(|a| a.set_frame_note(not_watching().into()));
        }
        self.refresh();
    }

    fn toggle(&self, mode: Mode) {
        let now = self.status.borrow().as_ref().map(|s| s.mode);
        self.send(ToPc::SetMode(if now == Some(mode) { Mode::Live } else { mode }));
    }

    fn pair(&self, code: &str, address: &str, child: &str) {
        let child = child.trim();
        if child.is_empty() {
            return self.each(|a| a.set_pair_error(t!("Enter your child's name.").into()));
        }
        let code = match PairCode::parse(code) {
            Ok(code) => code,
            Err(e) => return self.each(|a| a.set_pair_error(format!("{e}").into())),
        };
        let address = Some(address.trim().to_string()).filter(|a| !a.is_empty());
        let pairing = Pairing {
            code,
            child: child.into(),
            address,
            card: None,
            fast: false,
            pinned: false,
            no_picture: false,
            keep_shape: false,
            language: lang::current().into(),
            phones: vec![],
        };
        if let Err(e) = settings::save(&pairing) {
            return self.each(|a| a.set_pair_error(t!("Saving did not work: {}", format!("{e:#}")).into()));
        }
        self.connect(pairing);
    }

    fn connect(&self, pairing: Pairing) {
        lang::set_child(&pairing.child);
        if let Some(old) = self.client.take() {
            old.stop();
        }
        self.each(|a| {
            a.set_paired(true);
            a.set_pair_error("".into());
        });
        self.each(|a| {
            a.set_sharp(!pairing.fast);
            a.set_picture_on(!pairing.no_picture);
            a.set_can_wake(pairing.card.is_some());
            a.set_fill(!pairing.keep_shape);
        });
        self.keep_shape.set(pairing.keep_shape);
        let pinned = pairing.pinned;
        *self.pairing.borrow_mut() = Some(pairing.clone());
        *self.client.borrow_mut() = Some(Client::start(pairing, |news| {
            if let News::Frame(frame) = news {
                // If a frame is already waiting, the window has been told.
                if FRESH.lock().unwrap().replace(frame).is_none() {
                    with(|k| k.show_frame());
                }
                return;
            }
            with(move |k| k.hear(news));
        }));
        self.asked.set(None);
        self.set_pinned(pinned);
        self.update_watching();
        self.refresh();
    }

    fn hear(&self, news: News) {
        match news {
            News::Searching(why) => {
                self.connected.set(false);
                self.set_control(false);
                if self.calling.get() {
                    self.call_ended(t!("The call dropped."));
                }
                let _ = self.ringing.hide();
                *self.status.borrow_mut() = None;
                self.each(|a| {
                    a.set_link_text(why.as_str().into());
                    a.set_has_frame(false);
                });
                let _ = self.nudge.hide();
                let _ = self.more_time.hide();
                self.waiting.borrow_mut().clear();
                if self.job.borrow().is_some() {
                    xfer::stop(&t!("the connection dropped"));
                    self.job_ended(t!("The connection dropped. Whatever was fully copied is still there."), false);
                }
                self.refresh();
            }
            News::Connected { build, pc } => {
                self.connected.set(true);
                self.pc_build.set(Some(build));
                if let Some(p) = &mut *self.pairing.borrow_mut()
                    && pc.mac.is_some()
                    && p.card != pc.mac
                {
                    p.card = pc.mac;
                    let _ = settings::save(p);
                }
                self.show_version(&pc.name);
                self.tab_changed();
                self.each(|a| {
                    a.set_link_text(t!("Connected").into());
                    a.set_sent("".into());
                });
            }
            News::Status(s) => {
                self.nudge_if_needed(&s);
                *self.status.borrow_mut() = Some(s);
                self.refresh();
            }
            // Was still on its way when you stopped watching.
            News::NoFrame(_) if self.asked.get().is_none() => {}
            News::Frame(_) => {}
            News::Cursor(c) => self.each(|a| a.set_cursor(c as i32)),
            News::Processes(s) => {
                *self.snapshot.borrow_mut() = Some(s);
                self.show_processes();
            }
            News::Note(text) => self.toast(text),
            News::Updating(text) => self.each(|a| a.set_update_line(text.as_str().into())),
            News::Clipboard(text) => {
                if self.just_copied() {
                    let _ = arboard::Clipboard::new().and_then(|mut c| c.set_text(text));
                }
            }
            News::Log(text) => self.each(|a| a.set_log_text(text.as_str().into())),
            News::NoFrame(why) => self.each(|a| {
                a.set_has_frame(false);
                a.set_frame_note(why.as_str().into());
            }),
            News::Schedule(s) => {
                *self.schedule.borrow_mut() = Some(s);
                self.each(|a| view::schedule(a, &s));
            }
            News::History(h) => {
                *self.history.borrow_mut() = h;
                self.show_week();
            }
            News::Call { on: true, note } if self.calling.get() => self.call_started(note),
            // Just hung up while the pc was still starting.
            News::Call { on: true, .. } => self.send(ToPc::Call(false)),
            News::Call { on: false, note } => {
                if self.calling.get() {
                    self.call_ended(note);
                }
            }
            News::Folder(f) => {
                let mut picked = self.picked.borrow_mut();
                picked.retain(|p| f.entries.iter().any(|e| e.path == *p));
                view::folder(&self.window.global::<App>(), &f, &picked);
                // The first time, show something right away instead of an empty box.
                if f.path.is_empty()
                    && let Some(first) = f.places.first()
                {
                    self.send(ToPc::List(first.path.clone()));
                }
                *self.folder.borrow_mut() = f;
            }
            News::Mixer(m) => {
                // This may still be from before your last movement; the next one comes within a second.
                let busy = self.window.global::<App>().get_sliding();
                if busy || self.slid.get().is_some_and(|t| t.elapsed() < Duration::from_millis(300)) {
                    return;
                }
                self.each(|a| view::mixer(a, &m));
                *self.mixer.borrow_mut() = m;
            }
            News::ClipboardFiles { files, bytes } => {
                if !self.just_copied() {
                    return;
                }
                if bytes > COPY_LIMIT {
                    let text = t!("That is {}. Fetch something that big from the Files tab.", view::size(bytes));
                    return self.each(|a| a.set_control_note(text.as_str().into()));
                }
                let what = if files == 1 { t!("1 file") } else { t!("{} files", files) };
                self.fetch(what, true, |id| ToPc::FetchClipboard { id });
            }
            News::FileProgress { id, done, bytes } if self.is_job(id) => {
                let job = self.job.borrow();
                let Some(j) = &*job else { return };
                let secs = j.since.elapsed().as_secs_f64();
                let speed = done as f64 / secs.max(0.1);
                let left = (bytes - done.min(bytes)) as f64 / speed.max(1.0);
                let (so_far, total) = (view::size(done), view::size(bytes));
                let line = if done == 0 || secs < 2.0 {
                    t!("{}: {} of {}", j.line, so_far, total)
                } else if left.round() == 1.0 {
                    t!("{}: {} of {}, 1 second left", j.line, so_far, total)
                } else if left < 60.0 {
                    t!("{}: {} of {}, {} seconds left", j.line, so_far, total, format!("{left:.0}"))
                } else {
                    t!("{}: {} of {}, {} min left", j.line, so_far, total, format!("{:.0}", left / 60.0))
                };
                self.each(|a| {
                    a.set_job_line(line.as_str().into());
                    a.set_job_part(done as f32 / bytes.max(1) as f32);
                });
            }
            News::FileFailed { id, why } if self.is_job(id) => {
                self.job_ended(t!("That did not work: {}.", why), false);
            }
            News::Stored { id, paths } if self.is_job(id) => {
                let then = self.job.borrow_mut().as_mut().map(|j| std::mem::take(&mut j.then)).unwrap_or_default();
                let pasted = !then.is_empty();
                if pasted && self.controlling.get() {
                    self.send(ToPc::Input(then));
                }
                let names: Vec<String> = paths.iter().map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p).to_string()).collect();
                let said = match (pasted, &names[..]) {
                    (true, [name]) => t!("{} has been pasted.", name),
                    (true, many) => t!("{} items have been pasted.", many.len()),
                    (false, [name]) => t!("{} is on the PC.", name),
                    (false, many) => t!("{} items are on the PC.", many.len()),
                };
                self.job_ended(said, false);
            }
            News::Fetched { id, paths } if self.is_job(id) => {
                let copied = self.job.borrow().as_ref().is_some_and(|j| j.to_clipboard)
                    && arboard::Clipboard::new().and_then(|mut c| c.set().file_list(&paths)).is_ok();
                let names: Vec<String> = paths.iter().filter_map(|p| Some(p.file_name()?.to_string_lossy().into_owned())).collect();
                let said = match (copied, &names[..]) {
                    (true, [name]) => t!("{} has been copied: paste it wherever you like.", name),
                    (true, many) => t!("{} items have been copied: paste them wherever you like.", many.len()),
                    (false, [name]) => t!("{} is in Downloads, in the Sidekid folder.", name),
                    (false, many) => t!("{} items are in Downloads, in the Sidekid folder.", many.len()),
                };
                *self.fetched.borrow_mut() = paths;
                self.job_ended(said, true);
            }
            // Stragglers of something that was already stopped.
            News::FileProgress { .. } | News::FileFailed { .. } | News::Stored { .. } | News::Fetched { .. } => {}
            News::Ring => {
                if !self.calling.get() {
                    os::ring();
                    let w = self.ringing.window();
                    place_top_right(w);
                    let _ = self.ringing.show();
                    place_top_right(w);
                    Timer::single_shot(Duration::from_secs(30), || with(|k| drop(k.ringing.hide())));
                }
            }
            News::RingOver => drop(self.ringing.hide()),
            News::NewCode(code) => {
                let Ok(code) = PairCode::parse(&code) else { return };
                let Some(mut pairing) = self.pairing.borrow().clone() else { return };
                pairing.code = code;
                pairing.phones.clear();
                let kept = settings::save(&pairing);
                self.show_phone_code(false);
                self.connect(pairing);
                self.toast(match kept {
                    Ok(()) => t!("There is a new pairing code, and this computer already has it. Pair your phones again."),
                    // It works until you close the app; after that you need to fill it in once.
                    Err(e) => t!("There is a new pairing code, but this computer could not keep it: {}. Open Sidekid on the PC to see it.", format!("{e:#}")),
                });
            }
            News::Away(away) => {
                self.each(|a| view::away(a, &away));
                *self.away.borrow_mut() = away.devices.iter().map(|d| d.id).collect();
                let waiting: Vec<_> = away.waiting.iter().map(|w| (w.check.clone(), w.id)).collect();
                if self.at_the_door.replace(waiting.clone()) != waiting {
                    self.door_moved.set(Some(Instant::now()));
                }
                *self.stranger.borrow_mut() =
                    away.devices.into_iter().find(|d| !self.pairing.borrow().as_ref().is_some_and(|p| p.phones.contains(&d.id)));
                let name = self.stranger.borrow().as_ref().map_or(String::new(), |d| d.name.clone());
                self.each(|a| a.set_new_phone(name.as_str().into()));
            }
            News::Asking(false) => drop(self.more_time.hide()),
            // It stays until someone answers, here or elsewhere, or until the pc lets the question go.
            News::Asking(true) => {
                let w = self.more_time.window();
                if !w.is_visible() {
                    os::chime();
                    // Not two windows about the same thing.
                    self.nudged.set(true);
                    let _ = self.nudge.hide();
                    place_top_right(w);
                    let _ = self.more_time.show();
                    place_top_right(w);
                }
            }
            News::Game(game) => self.each(|a| {
                a.set_game(game.as_ref().map_or("", |g| &g.name).into());
                a.set_game_playable(game.as_ref().is_some_and(|g| g.playable));
                a.set_game_playing(game.as_ref().is_some_and(|g| g.playing));
            }),
            News::ControlNote(text) => {
                self.each(|a| a.set_control_note(text.as_str().into()));
                Timer::single_shot(Duration::from_secs(5), move || {
                    with(move |k| k.each(|a| if a.get_control_note() == text.as_str() { a.set_control_note("".into()) }));
                });
            }
            News::Shown(text) => {
                self.each(|a| a.set_sent(text.as_str().into()));
                Timer::single_shot(Duration::from_secs(12), move || {
                    with(move |k| k.each(|a| if a.get_sent() == text.as_str() { a.set_sent("".into()) }));
                });
            }
        }
    }

    fn refresh(&self) {
        let status = self.status.borrow();
        let live = status.as_ref().filter(|_| self.connected.get());
        self.each(|a| {
            a.set_connected(live.is_some());
            view::fill(a, live);
        });
        if let Some(tray) = &mut *self.tray.borrow_mut() {
            let (text, soon) = view::menu_bar(live);
            tray.show(&text, soon);
        }
    }

    fn nudge_if_needed(&self, s: &Status) {
        let left = s.left_secs.div_ceil(60);
        if left > NUDGE_AT_MIN {
            self.nudged.set(false);
        }
        let due = s.now.is_some() && s.mode == Mode::Live && (1..=NUDGE_AT_MIN).contains(&left);
        if due && !self.nudged.replace(true) {
            let w = self.nudge.window();
            place_top_right(w);
            let _ = self.nudge.show();
            place_top_right(w);
        } else if !due {
            let _ = self.nudge.hide();
        }
    }

    /// Whatever needs the real window. False if there is none yet: at the start it comes a moment after `show`.
    fn settle_window(&self) -> bool {
        let window = self.window.window();
        let there = window.with_winit_window(|w| {
            os::dress(w);
            if !self.fitted.replace(true) {
                fit_screen(window, w);
            }
            w.focus_window();
        });
        self.apply_level();
        there.is_some()
    }

    fn open_window(&self) {
        // With an open window this is an ordinary app, with a place in the Dock and in ⌘Tab.
        os::show_in_dock(true);
        let _ = self.window.show();
        if !self.settle_window() {
            Timer::single_shot(Duration::from_millis(50), || {
                with(|k| {
                    k.settle_window();
                })
            });
        }
        self.tab_changed();
    }

    fn toggle_popover(&self) {
        // The click on the icon has just closed the panel by itself.
        let just_hidden = self.popover_hidden.get().is_some_and(|t| t.elapsed() < Duration::from_millis(300));
        if self.popover.window().is_visible() || just_hidden {
            return self.hide_popover();
        }
        if settings::load().is_none() && self.client.borrow().is_none() {
            return self.open_window();
        }
        self.place_popover();
        let _ = self.popover.show();
        self.place_popover();
        self.popover.window().with_winit_window(|w| w.focus_window());
        self.update_watching();
    }

    /// Next to our icon: below it in the menu bar, above it in a taskbar at the bottom.
    fn place_popover(&self) {
        let place = self.tray.borrow().as_ref().and_then(|t| t.place());
        let window = self.popover.window();
        let Some(icon) = place else { return };
        let scale = window.scale_factor() as f64;
        let (width, height, gap) = (400.0 * scale, window.size().height as f64, 6.0 * scale);
        let screen = window
            .with_winit_window(|w| {
                let edges = w.available_monitors().map(|m| {
                    let (at, size) = (m.position(), m.size());
                    (at.x as f64, at.y as f64, at.x as f64 + size.width as f64, at.y as f64 + size.height as f64)
                });
                edges.into_iter().find(|(l, t, r, b)| (*l..*r).contains(&icon.x) && (*t..*b).contains(&icon.top))
            })
            .flatten();
        let (_, top, right, bottom) = screen.unwrap_or((0.0, 0.0, f64::MAX, f64::MAX));
        let below = icon.top < (top + bottom) / 2.0;
        let y = if below { icon.bottom + gap } else { icon.top - height - gap };
        let x = (icon.x - width / 2.0).min(right - width - 8.0 * scale);
        window.set_position(PhysicalPosition::new(x as i32, y as i32));
    }

    fn hide_popover(&self) {
        if self.popover.window().is_visible() {
            let _ = self.popover.hide();
            self.popover_hidden.set(Some(Instant::now()));
        }
        self.update_watching();
    }

    /// Do something else on your Mac for five seconds and watching stops.
    fn focus(self: &Rc<Self>, focused: bool) {
        self.focused.set(focused);
        if self.pinned.get() {
            return;
        }
        if focused {
            self.looking.set(true);
            return self.update_watching();
        }
        let me = Rc::downgrade(self);
        Timer::single_shot(Duration::from_secs(5), move || {
            if let Some(k) = me.upgrade()
                && !k.focused.get()
                && !k.pinned.get()
            {
                k.looking.set(false);
                k.update_watching();
            }
        });
    }

    fn show_version(&self, pc_name: &str) {
        let newer = self.show_version_line();
        self.each(|a| {
            a.set_pc_name(pc_name.into());
            a.set_can_update(newer);
            a.set_update_line("".into());
        });
    }

    /// Returns whether this app has a newer version for the pc.
    fn show_version_line(&self) -> bool {
        let on_pc = self.pc_build.get().unwrap_or(0);
        let newer = self.update.as_ref().filter(|u| u.build > on_pc);
        let line = match newer {
            Some(u) => t!("The PC has {}. This app contains {}.", version(on_pc), version(u.build)),
            None => t!("The PC is up to date: {}. This app: {}.", version(on_pc), version(BUILD)),
        };
        self.each(|a| a.set_version_line(line.as_str().into()));
        newer.is_some()
    }

    fn show_frame(&self) {
        let Some(frame) = FRESH.lock().unwrap().take() else { return };
        // Was still on its way when you stopped watching.
        if self.asked.get().is_none() {
            return;
        }
        self.aspect.set(frame.width() as f32 / frame.height().max(1) as f32);
        let image = slint::Image::from_rgba8(frame);
        self.each(|a| {
            a.set_frame(image.clone());
            a.set_has_frame(true);
        });
    }

    /// Video is only asked for while you are really watching or controlling the pc.
    fn update_watching(&self) {
        // No takeover without a window: otherwise you control something you cannot see.
        if !self.window.window().is_visible() {
            self.set_control(false);
        }
        let looking = self.looking.get() || self.controlling.get();
        let on_screen = self.window.window().is_visible() && self.window.global::<App>().get_tab() == 0;
        let problem = self.no_picture();
        let watch = ((on_screen && looking) || self.popover.window().is_visible()) && problem.is_none();
        // The pc only gives better quality to whoever controls it anyway, so do not ask for more.
        let fast = self.pairing.borrow().as_ref().is_some_and(|p| p.fast);
        let want = watch.then_some(match (self.controlling.get(), fast) {
            (false, _) => Quality::Look,
            (true, true) => Quality::Fast,
            (true, false) => Quality::Sharp,
        });
        let before = self.asked.replace(want);
        if before != want {
            self.send(ToPc::Watch(want));
        }
        if before.is_some() != watch || *self.picture_problem.borrow() != problem {
            self.each(|a| {
                if !watch {
                    a.set_has_frame(false);
                }
                let note = if watch { t!("Getting the picture") } else { problem.clone().unwrap_or_else(not_watching) };
                a.set_frame_note(note.into());
            });
            *self.picture_problem.borrow_mut() = problem;
        }
    }

    /// Only once the app runs: before that macOS refuses a place in the menu bar.
    fn started(self: &Rc<Self>) {
        os::show_in_dock(false);
        match Tray::new() {
            Ok(tray) => {
                let (open, quit) = (tray.open.clone(), tray.quit.clone());
                MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
                    if e.id == open {
                        with(|k| k.open_window());
                    } else if e.id == quit {
                        let _ = slint::invoke_from_event_loop(|| {
                            let _ = slint::quit_event_loop();
                        });
                    }
                })));
                TrayIconEvent::set_event_handler(Some(|e| {
                    if let TrayIconEvent::Click { button: TrayButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        with(|k| k.toggle_popover());
                    }
                }));
                *self.tray.borrow_mut() = Some(tray);
            }
            Err(e) => eprintln!("no place in the menu bar: {e:#}"),
        }
        let me = Rc::downgrade(self);
        self.popover.window().on_winit_window_event(move |_, e| {
            // In a test run another program has the foreground; then the panel stays.
            if matches!(e, winit::event::WindowEvent::Focused(false))
                && !(cfg!(debug_assertions) && std::env::var_os("SIDEKID_SHOTS").is_some())
                && let Some(k) = me.upgrade()
                && !k.pinned.get()
            {
                k.hide_popover();
            }
            EventResult::Propagate
        });
        let me = Rc::downgrade(self);
        self.window.window().on_winit_window_event(move |_, e| {
            let Some(k) = me.upgrade() else { return EventResult::Propagate };
            match e {
                winit::event::WindowEvent::ModifiersChanged(m) => k.mods.set(m.state()),
                winit::event::WindowEvent::HoveredFile(_) => {
                    let line = match k.drop_target() {
                        Target::Folder(p) if !p.is_empty() => t!("Let go to put it in {}", p),
                        _ => drop_on_desktop(),
                    };
                    k.each(|a| {
                        a.set_drop_line(line.as_str().into());
                        a.set_dropping(true);
                    });
                }
                winit::event::WindowEvent::HoveredFileCancelled => k.each(|a| a.set_dropping(false)),
                winit::event::WindowEvent::DroppedFile(path) => k.drop_file(path.clone()),
                winit::event::WindowEvent::Focused(on) if !(cfg!(debug_assertions) && std::env::var_os("SIDEKID_SHOTS").is_some()) => k.focus(*on),
                winit::event::WindowEvent::KeyboardInput { event, .. } if k.key(event) => return EventResult::PreventDefault,
                _ => {}
            }
            EventResult::Propagate
        });
        // If you open the app again while it runs, you want to see the window.
        let me = Rc::downgrade(self);
        self.awake.start(slint::TimerMode::Repeated, Duration::from_millis(400), move || {
            let Some(k) = me.upgrade() else { return };
            // The codec has arrived, or it turns out that it cannot be fetched.
            if *k.picture_problem.borrow() != k.no_picture() {
                k.update_watching();
            }
            let active = os::is_active();
            let anything = [k.window.window(), k.popover.window(), k.nudge.window(), k.ringing.window(), k.more_time.window()].iter().any(|w| w.is_visible());
            let just_closed = k.popover_hidden.get().is_some_and(|t| t.elapsed() < Duration::from_secs(1));
            if active && !k.active.replace(active) && !anything && !just_closed {
                k.open_window();
            }
            k.active.set(active);
        });
        let saved = settings::load();
        let language = saved.as_ref().map(|p| p.language.clone()).filter(|l| !l.is_empty());
        lang::select(&language.unwrap_or_else(os::language));
        if let Some(p) = &saved {
            lang::set_child(&p.child);
        }
        self.speak();
        self.each(|a| {
            a.set_on_mac(cfg!(target_os = "macos"));
            a.set_has_child_app(self.update.is_some());
            a.set_has_licences(!LICENCES.is_empty());
            if sidekid_codec::FROM_CISCO {
                a.set_codec_credit(sidekid_codec::CREDIT.into());
            }
        });
        match saved {
            Some(p) => {
                self.connect(p);
                // On Windows you expect a window when you start something. Started by Windows itself it stays quiet.
                if cfg!(windows) && !std::env::args().any(|a| a == "--quiet") {
                    self.open_window();
                }
            }
            None => {
                self.each(|a| a.set_paired(false));
                self.refresh();
                self.open_window();
            }
        }
    }
}

fn not_watching() -> String {
    t!("You are not watching right now. Click here to watch again.")
}

fn drop_on_desktop() -> String {
    t!("Let go to put it on {}'s desktop", lang::child())
}

/// From a place in the box (with ratio `shape`) to a place on the pc's screen; the picture can have black borders.
fn in_picture(x: f32, y: f32, shape: f32, aspect: f32) -> (u16, u16) {
    let (w, h) = if aspect > shape { (1.0, shape / aspect) } else { (aspect / shape, 1.0) };
    let part = |v: f32, size: f32| ((((v - 0.5) / size + 0.5).clamp(0.0, 1.0)) * 65535.0).round() as u16;
    (part(x, w), part(y, h))
}

fn place_top_right(w: &slint::Window) {
    let scale = w.scale_factor() as f64;
    let monitor = w.with_winit_window(|w| w.primary_monitor().map(|m| (m.position(), m.size()))).flatten();
    if let Some((at, size)) = monitor {
        let x = at.x as f64 + size.width as f64 - (400.0 + 16.0) * scale;
        w.set_position(PhysicalPosition::new(x as i32, (at.y as f64 + os::TOP * scale) as i32));
    }
}

/// The version for the pc of the child that came along with this app.
fn bundled_update() -> Option<Update> {
    let bytes = match std::env::var_os("SIDEKID_UPDATE") {
        Some(file) => std::fs::read(file).ok()?,
        None => os::child_app()?,
    };
    Update::from_bytes(&bytes).ok()
}

/// The build number is the moment the version was built.
fn version(build: u64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(build as i64, 0).single().filter(|_| build > 0) {
        Some(t) => t!("the version of {}", format!("{}, {}", view::short_date(t.date_naive()), t.format("%-H:%M"))),
        None => t!("a test version"),
    }
}

/// Only fetches the codec if it is not here yet, and only if it has to come from Cisco.
fn prepare_codec() {
    if let Ok(folder) = settings::folder() {
        sidekid_codec::prepare(folder, |line| eprintln!("{line}"));
    }
}

/// The licences of everything inside. `build.sh` puts them in; empty in a test build.
const LICENCES: &str = include_str!(concat!(env!("OUT_DIR"), "/licences.txt"));

fn show_licences() {
    let Ok(folder) = settings::folder() else { return };
    let file = folder.join("licences.txt");
    if std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&file, LICENCES)).is_ok() {
        os::open_text(&file);
    }
}

/// Not bigger than the screen, because a laptop can be quite small.
fn fit_screen(window: &slint::Window, real: &slint::winit_030::winit::window::Window) {
    let Some(monitor) = real.current_monitor().or_else(|| real.primary_monitor()) else { return };
    let (at, size, scale) = (monitor.position(), monitor.size(), monitor.scale_factor());
    let screen = size.to_logical::<f32>(scale);
    // Room for the title bar and the taskbar or Dock.
    let (width, height) = ((screen.width - 24.0).clamp(1080.0, 1180.0), (screen.height - 110.0).clamp(560.0, 900.0));
    if width < 1180.0 || height < 900.0 {
        window.set_size(slint::LogicalSize::new(width, height));
        let left = ((screen.width - width) / 2.0).max(0.0) as f64 * scale;
        window.set_position(PhysicalPosition::new(at.x + left as i32, at.y + (34.0 * scale) as i32));
    }
}

fn main() -> Result<()> {
    #[cfg(windows)]
    {
        lang::select(&os::language());
        match os::setup::before_start() {
            Ok(false) => {}
            Ok(true) => return Ok(()),
            Err(e) => {
                let style = windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR;
                os::setup::ask(&t!("That did not work: {}", format!("{e:#}")), style);
                return Err(e);
            }
        }
        let quit = || {
            let _ = slint::invoke_from_event_loop(|| drop(slint::quit_event_loop()));
        };
        if !os::only_one(|| with(|k| k.open_window()), quit) {
            return Ok(());
        }
    }
    let mut backend = slint::BackendSelector::new().backend_name("winit".into());
    // Without a name Slint takes the next one if this one does not work, as on a pc without a graphics driver.
    if !cfg!(windows) {
        backend = backend.renderer_name("femtovg".into());
    }
    backend.select()?;
    let main = Main::new()?;
    MAIN.set(Some(main.clone()));
    if !settings::load().is_some_and(|p| p.no_picture) {
        prepare_codec();
    }
    let k = main.clone();
    Timer::single_shot(Duration::ZERO, move || k.started());
    #[cfg(debug_assertions)]
    let _shots = shots(&main);
    slint::run_event_loop_until_quit()?;
    MAIN.set(None);
    Ok(())
}

/// Only in a test build: saves a picture of every open window into $SIDEKID_SHOTS every second,
/// and runs the lines in $SIDEKID_SHOTS/do (like "panel" or "pause").
#[cfg(debug_assertions)]
fn shots(k: &Rc<Main>) -> Option<Timer> {
    let dir = std::path::PathBuf::from(std::env::var_os("SIDEKID_SHOTS")?);
    let k = k.clone();
    let t = Timer::default();
    t.start(slint::TimerMode::Repeated, Duration::from_secs(1), move || {
        let commands = dir.join("do");
        if let Ok(text) = std::fs::read_to_string(&commands) {
            let _ = std::fs::remove_file(&commands);
            for line in text.lines() {
                match line.split_once(' ').unwrap_or((line, "")) {
                    ("window", _) => k.open_window(),
                    ("phone", on) => k.show_phone_code(on == "1"),
                    ("away", text) if !text.is_empty() => k.window.global::<App>().invoke_turn_on_away(text.into()),
                    ("newcode", _) => k.window.global::<App>().invoke_new_code(),
                    ("welcome", check) => k.window.global::<App>().invoke_welcome_phone(check.into()),
                    ("away", _) => k.window.global::<App>().invoke_turn_off_away(),
                    ("picture", on) => k.set_picture(on == "1"),
                    ("size", wh) => {
                        if let Some((w, h)) = wh.split_once(' ') {
                            k.window.window().set_size(slint::LogicalSize::new(w.parse().unwrap_or(1180.0), h.parse().unwrap_or(900.0)));
                        }
                    }
                    ("panel", _) => k.toggle_popover(),
                    ("close", _) => {
                        let _ = k.window.hide();
                        k.update_watching();
                    }
                    ("pause", _) => k.toggle(Mode::Pause),
                    ("lock", _) => k.toggle(Mode::Lock),
                    ("say", text) => k.send(ToPc::Say(text.into())),
                    ("extra", n) => k.send(ToPc::AddMinutes(n.parse().unwrap_or(0))),
                    ("tab", n) => {
                        k.window.global::<App>().set_tab(n.parse().unwrap_or(0));
                        k.tab_changed();
                    }
                    ("choose", exe) => {
                        k.each(|a| a.set_chosen(exe.into()));
                        k.show_processes();
                    }
                    ("process", n) => k.process_action(n.parse().unwrap_or(0)),
                    ("full", _) => k.set_full(!k.full.get()),
                    ("call", _) => k.call(!k.calling.get()),
                    ("day", n) => {
                        let v: Vec<i32> = n.split(' ').filter_map(|v| v.parse().ok()).collect();
                        if let [day, what, step] = v[..] {
                            k.window.global::<App>().invoke_change_day(day, what, step);
                        }
                    }
                    ("vacation", v) => k.window.global::<App>().invoke_set_vacation(v == "on"),
                    ("week", n) => k.window.global::<App>().invoke_week_step(n.parse().unwrap_or(0)),
                    ("choose-day", n) => k.window.global::<App>().invoke_choose_day(n.parse().unwrap_or(0)),
                    ("history", file) => {
                        let text = std::fs::read(file).unwrap_or_default();
                        *k.history.borrow_mut() = serde_json::from_slice(&text).unwrap_or_default();
                        k.show_week();
                    }
                    ("drop", path) => k.drop_file(path.into()),
                    ("paste", path) => {
                        let then = vec![Input::Text("(ctrl+v)".into())];
                        k.upload(Upload { paths: vec![path.into()], to: Target::Clipboard, then });
                    }
                    ("hover", v) => k.each(|a| {
                        a.set_drop_line(drop_on_desktop().into());
                        a.set_dropping(v == "on");
                    }),
                    ("folder", path) => k.window.global::<App>().invoke_open_folder(path.into()),
                    ("pick", n) => {
                        let path = k.folder.borrow().entries.get(n.parse().unwrap_or(0)).map(|e| e.path.clone());
                        k.window.global::<App>().invoke_pick_file(path.unwrap_or_default().into());
                    }
                    ("fetch", _) => k.window.global::<App>().invoke_fetch_picked(),
                    ("stop-job", _) => k.window.global::<App>().invoke_stop_job(),
                    ("shell", n) => k.window.global::<App>().invoke_shell(n.parse().unwrap_or(0)),
                    ("shape", _) => k.window.global::<App>().invoke_toggle_fill(),
                    ("pin", _) => k.window.global::<App>().invoke_toggle_pin(),
                    ("notch", n) => k.each(|a| a.set_notch(n.parse().unwrap_or(0.0))),
                    ("aside", _) => k.send(ToPc::GameAside),
                    ("play", _) => k.send(ToPc::PlayGame(true)),
                    ("update", _) => k.window.global::<App>().invoke_update_pc(),
                    ("log", _) => k.send(ToPc::GetLog),
                    ("shortcut", _) => k.window.global::<App>().invoke_put_shortcut(),
                    ("control", _) => k.set_control(!k.controlling.get()),
                    // Position as a fraction of the window; goes through the same areas as a real click.
                    ("click", at) => {
                        use slint::platform::{PointerEventButton, WindowEvent};
                        let at: Vec<f32> = at.split(' ').filter_map(|v| v.parse().ok()).collect();
                        if let [x, y] = at[..] {
                            let w = k.window.window();
                            let size = w.size().to_logical(w.scale_factor());
                            let position = slint::LogicalPosition::new(x * size.width, y * size.height);
                            let button = PointerEventButton::Left;
                            w.dispatch_event(WindowEvent::PointerMoved { position });
                            w.dispatch_event(WindowEvent::PointerPressed { position, button });
                            w.dispatch_event(WindowEvent::PointerReleased { position, button });
                        }
                    }
                    // Drag with the mouse held down, from one place to another.
                    ("slide", at) => {
                        use slint::platform::{PointerEventButton, WindowEvent};
                        let v: Vec<f32> = at.split(' ').filter_map(|v| v.parse().ok()).collect();
                        if let [x, y, to] = v[..] {
                            let w = k.window.window();
                            let size = w.size().to_logical(w.scale_factor());
                            let at = |x: f32| slint::LogicalPosition::new(x * size.width, y * size.height);
                            let button = PointerEventButton::Left;
                            w.dispatch_event(WindowEvent::PointerMoved { position: at(x) });
                            w.dispatch_event(WindowEvent::PointerPressed { position: at(x), button });
                            for i in 1..=20 {
                                w.dispatch_event(WindowEvent::PointerMoved { position: at(x + (to - x) * i as f32 / 20.0) });
                            }
                            w.dispatch_event(WindowEvent::PointerReleased { position: at(to), button });
                        }
                    }
                    ("focus", v) => k.focus(v == "on"),
                    ("minutes", m) => k.send(ToPc::AddMinutes(m.parse().unwrap_or(0))),
                    ("answer", m) => k.window.global::<App>().invoke_answer(m.parse().unwrap_or(0)),
                    ("pair", c) => k.pair(c, "127.0.0.1", "Sam"),
                    ("pair-again", _) => k.window.global::<App>().invoke_pair_again(),
                    ("keep", _) => k.window.global::<App>().invoke_keep_pairing(),
                    ("language", code) => k.window.global::<App>().invoke_set_language(code.into()),
                    _ => eprintln!("unknown: {line}"),
                }
            }
        }
        for (name, w) in [("window", k.window.window()), ("panel", k.popover.window()), ("nudge", k.nudge.window()), ("ring", k.ringing.window()), ("more", k.more_time.window())] {
            let file = dir.join(format!("{name}.png"));
            match w.is_visible().then(|| w.take_snapshot()) {
                Some(Ok(p)) => {
                    // Write it apart first, so nobody reads half a picture.
                    let half = dir.join("half");
                    let format = image::ImageFormat::Png;
                    let kind = image::ColorType::Rgba8;
                    let _ = image::save_buffer_with_format(&half, p.as_bytes(), p.width(), p.height(), kind, format)
                        .map(|_| std::fs::rename(&half, file));
                }
                Some(Err(e)) => eprintln!("picture of {name}: {e}"),
                None => {
                    let _ = std::fs::remove_file(file);
                }
            }
        }
    });
    Some(t)
}

#[cfg(test)]
mod tests {
    use super::in_picture;

    #[test]
    fn a_click_lands_in_the_right_place_also_with_black_borders() {
        const WIDE: f32 = 16.0 / 9.0;
        assert_eq!(in_picture(0.0, 1.0, WIDE, WIDE), (0, 65535));
        assert_eq!(in_picture(0.5, 0.5, WIDE, 21.0 / 9.0), (32768, 32768));
        // Full screen on a MacBook (16:10): a 5 percent border above and below.
        let (_, top) = in_picture(0.0, 0.05, 1.6, WIDE);
        assert!(top < 10, "{top}");
        // A wide screen has a border above and below: the top starts at 0.119.
        let (_, y) = in_picture(0.5, (1.0 - 16.0 / 21.0) / 2.0, WIDE, 21.0 / 9.0);
        assert!(y < 20, "{y}");
        // A click in the border itself stays on the screen.
        assert_eq!(in_picture(0.0, 0.5, WIDE, 4.0 / 3.0).0, 0);
    }
}
