//! The background helper ("kludgekit service"). Starts at login (unless switched off in Settings)
//! and applies the active profile, then again whenever the keyboard is plugged in. Also runs
//! software macros, automatic game profiles, idle dimming and the tray icon.
//!
//! Threads:
//!   games  – polls /proc every 2 s and reports which game profile should be active
//!   idle   – watches for typing and reports idle / active
//!   macros – watches the keyboard's key reports for macro keys and types the macros (Linux)
//!   tray   – the system tray icon (D-Bus); reports menu clicks
//!   main   – owns every keyboard write; receives all reports over one channel
//!
//! Besides login and plug-in, it writes to the keyboard only when something changes (a game
//! starts or stops, a break starts or ends), with a minimum gap between writes, because every
//! write is stored in the keyboard.

use crate::device::Keyboard;
use crate::games;
use crate::store::{Macro, Profile, Store};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Only one helper may run: it holds this localhost port while alive.
const SINGLE_INSTANCE_PORT: u16 = 47661;
const MIN_GAP: Duration = Duration::from_secs(5);
const MIN_DIM_GAP: Duration = Duration::from_secs(30);

enum Report {
    Game(Option<String>), // name of the game profile that should be active
    Idle(bool),
    #[allow(dead_code)]
    Tray(TrayEvent),
}

#[cfg(target_os = "linux")]
use crate::tray::{Event as TrayEvent, Status as TrayStatus};
#[cfg(not(target_os = "linux"))]
enum TrayEvent {
    Open,
    UseProfile(String),
    Quit,
}

/// Open the app window (from the tray).
fn open_app() {
    if let Some(exe) = self_command() {
        let mut cmd = std::process::Command::new(exe);
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        let _ = hide_window(&mut cmd).spawn();
    }
}

pub fn is_running() -> bool {
    TcpListener::bind(("127.0.0.1", SINGLE_INSTANCE_PORT)).is_err()
}

/// Start the helper as its own process (no-op if it's already running).
pub fn spawn() {
    if is_running() {
        return;
    }
    if let Some(exe) = self_command() {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("service")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let _ = hide_window(&mut cmd).spawn();
    }
}

/// Make sure the helper runs (and starts with the computer) exactly when settings need it.
pub fn sync_with_settings(store: &Store) {
    let want = store.wants_service();
    set_autostart(want);
    if want {
        spawn();
    } // otherwise it notices the setting and exits by itself
}

fn self_command() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("APPIMAGE") {
        return Some(p.into());
    }
    std::env::current_exe().ok()
}

pub fn set_autostart(on: bool) {
    let Some(exe) = self_command() else { return };
    if cfg!(windows) {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let mut cmd = std::process::Command::new("reg");
        if on {
            let _ = hide_window(std::process::Command::new("reg").args(["delete", key, "/v", "RK61 Keyboard helper", "/f"])).output(); // older name
            cmd.args(["add", key, "/v", "KludgeKit helper", "/t", "REG_SZ", "/f", "/d",
                      &format!("\"{}\" service", exe.display())]);
        } else {
            cmd.args(["delete", key, "/v", "KludgeKit helper", "/f"]);
        }
        let _ = hide_window(&mut cmd).output();
    } else {
        let dir = crate::store::xdg_config().join("autostart");
        let file = dir.join("kludgekit-helper.desktop");
        for old in ["rk61-keyboard-helper.desktop", "rk61-keyboard-idle.desktop"] {
            let _ = std::fs::remove_file(dir.join(old)); // older names
        }
        if on {
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::write(&file, format!(
                "[Desktop Entry]\nType=Application\nName=KludgeKit helper\nComment=Applies your RK keyboard profile at login; macros, game profiles and idle dimming\nExec=\"{}\" service\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n",
                exe.display()));
        } else {
            let _ = std::fs::remove_file(&file);
        }
    }
}

#[cfg(windows)]
fn hide_window(cmd: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
}
#[cfg(not(windows))]
fn hide_window(cmd: &mut std::process::Command) -> &mut std::process::Command {
    cmd
}

// ---------------------------------------------------------------- threads

fn games_thread(tx: mpsc::Sender<Report>) {
    let mut last: Option<Option<String>> = None;
    loop {
        let st = Store::load();
        let now = if st.settings.auto_switch {
            games::running_game(&st.profiles, &games::scan()).map(|p| p.name.clone())
        } else {
            None
        };
        if last.as_ref() != Some(&now) {
            if tx.send(Report::Game(now.clone())).is_err() {
                return;
            }
            last = Some(now);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn idle_thread(tx: mpsc::Sender<Report>) {
    let mut activity = sys::Activity::new();
    let mut was_idle = false;
    let mut minutes = Store::load().settings.idle.minutes;
    let mut last_reload = Instant::now();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if last_reload.elapsed() > Duration::from_secs(5) {
            minutes = Store::load().settings.idle.minutes;
            last_reload = Instant::now();
        }
        let idle_for = activity.idle_for();
        let idle = if was_idle { idle_for >= Duration::from_secs(2) } else { idle_for >= Duration::from_secs(minutes as u64 * 60) };
        if idle != was_idle {
            if tx.send(Report::Idle(idle)).is_err() {
                return;
            }
            was_idle = idle;
        }
    }
}

/// What the keyboard should be showing.
#[derive(Clone, PartialEq, Debug)]
struct Wanted {
    profile: Profile,
    dimmed_to: Option<u8>,
}

fn wanted(st: &Store, game: &Option<String>, idle: bool) -> Wanted {
    let profile = game.as_ref().and_then(|g| st.get(g)).unwrap_or_else(|| st.active()).clone();
    let dim = st.settings.idle.brightness;
    let dimmed_to = if st.settings.idle.enabled && idle && profile.light.mode != "off" && profile.light.brightness > dim {
        Some(dim)
    } else {
        None
    };
    Wanted { profile, dimmed_to }
}

fn apply(prev: Option<&Wanted>, w: &Wanted) -> Result<(), String> {
    let kb = Keyboard::open(None, false, false)?;
    let mut light = w.profile.light.to_light();
    if let Some(b) = w.dimmed_to {
        light.brightness = b;
    }
    let p_prev = prev.map(|p| &p.profile);
    let lighting_changed = prev.map(|p| p.dimmed_to != w.dimmed_to || p.profile.light != w.profile.light
                                         || p.profile.per_key != w.profile.per_key).unwrap_or(true);
    if lighting_changed {
        kb.set_lighting(&light, &w.profile.per_key_leds())?;
    }
    if p_prev.map(|p| p.keys != w.profile.keys).unwrap_or(true) {
        kb.set_keymap(&w.profile.keymap())?;
    }
    Ok(())
}

pub fn run() -> i32 {
    let Ok(_instance) = TcpListener::bind(("127.0.0.1", SINGLE_INSTANCE_PORT)) else {
        return 0; // already running
    };
    let (tx, rx) = mpsc::channel();
    {
        let tx = tx.clone();
        std::thread::spawn(move || games_thread(tx));
    }
    #[cfg(target_os = "linux")]
    let tray_tx = {
        let (status_tx, status_rx) = mpsc::channel::<TrayStatus>();
        let tx = tx.clone();
        let tx = std::sync::Mutex::new(tx);
        crate::tray::spawn(status_rx, move |e| {
            let _ = tx.lock().map(|t| t.send(Report::Tray(e)));
        });
        status_tx
    };
    #[cfg(target_os = "linux")]
    let mut last_status: Option<TrayStatus> = None;
    std::thread::spawn(move || idle_thread(tx));
    let macros: Arc<Mutex<Vec<Macro>>> = Arc::new(Mutex::new(Vec::new()));
    #[cfg(not(windows))]
    {
        let macros = macros.clone();
        std::thread::spawn(move || macro_thread(macros));
    }
    // Whether a writable keyboard was plugged in at the last look: when one appears (at login,
    // or plugged in later), the whole profile is written once.
    let mut present = false;

    let mut game: Option<String> = None;
    let mut idle = false;
    // Between plug-ins the keyboard shows what was last written (by the app or here), so after the
    // first write the helper only writes when its own reasons change: a game starting or stopping,
    // or a break starting or ending.
    let mut shown = wanted(&Store::load(), &None, false);
    let mut reason: (Option<String>, bool) = (None, false); // (game profile, dimmed)
    let mut last_write = Instant::now() - Duration::from_secs(3600);
    let mut last_dim = last_write;
    loop {
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Report::Game(g)) => game = g,
            Ok(Report::Idle(i)) => idle = i,
            Ok(Report::Tray(TrayEvent::Open)) => open_app(),
            Ok(Report::Tray(TrayEvent::Quit)) => return 0,
            Ok(Report::Tray(TrayEvent::UseProfile(name))) => {
                // An explicit choice, like picking it in the app: save it and show it now.
                // (While a game profile is in use, it takes over again when the game closes.)
                let mut st = Store::load();
                if st.has(&name) && st.settings.active != name {
                    st.settings.active = name;
                    let _ = st.save();
                    let w = wanted(&st, &game, idle);
                    if apply(Some(&shown), &w).is_ok() {
                        last_write = Instant::now();
                        shown = w;
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return 1,
        }
        let st = Store::load();
        if !st.wants_service() {
            if reason != (None, false) {
                let _ = apply(Some(&shown), &wanted(&st, &None, false)); // back to normal
            }
            return 0; // turned off in the app
        }
        let w = wanted(&st, &game, idle);
        if let Ok(mut m) = macros.lock() {
            if *m != w.profile.macros {
                *m = w.profile.macros.clone();
            }
        }
        let new_reason = (game.clone().filter(|g| st.has(g)), w.dimmed_to.is_some());
        let now_present = !crate::device::find().is_empty();
        if now_present && !present && crate::store::has_written() {
            std::thread::sleep(Duration::from_millis(800)); // let a freshly plugged keyboard settle
            // One attempt per plug-in: every write is stored in the keyboard, so no retry loop.
            match apply(None, &w) {
                Ok(()) => {
                    last_write = Instant::now();
                    shown = w;
                    reason = new_reason;
                }
                Err(e) => eprintln!("applying the profile failed: {}", e),
            }
            present = true;
            continue;
        }
        present = now_present;
        #[cfg(target_os = "linux")]
        {
            let l = &w.profile.light;
            let status = TrayStatus {
                show: st.settings.tray,
                active: st.settings.active.clone(),
                profiles: st.profiles.iter().map(|p| p.name.clone()).collect(),
                game: new_reason.0.clone(),
                dimmed: new_reason.1,
                color: if l.mode == "off" { Some([0, 0, 0]) } else if l.random || l.mode == "custom" { None } else { Some(l.color) },
            };
            if last_status.as_ref() != Some(&status) {
                let _ = tray_tx.send(status.clone());
                last_status = Some(status);
            }
        }
        if new_reason == reason {
            shown = w; // any other change was made (and sent) by the app itself
            continue;
        }
        let starts_dimming = new_reason.1 && !reason.1 && new_reason.0 == reason.0;
        if last_write.elapsed() < MIN_GAP || (starts_dimming && last_dim.elapsed() < MIN_DIM_GAP) {
            continue; // try again on the next round
        }
        if apply(Some(&shown), &w).is_ok() {
            if starts_dimming {
                last_dim = Instant::now();
            }
            last_write = Instant::now();
            shown = w;
            reason = new_reason;
        }
    }
}

// ---------------------------------------------------------------- macros

/// Watches the keyboard's key reports for macro keys (see macros.rs) and types the active
/// profile's macro for that slot. One macro plays at a time; presses during playback are ignored.
#[cfg(not(windows))]
fn macro_thread(current: Arc<Mutex<Vec<Macro>>>) {
    use crate::macros::TriggerWatch;
    use crate::uinput::VirtualKeyboard;
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    let keyboard: Arc<Mutex<Option<VirtualKeyboard>>> = Arc::new(Mutex::new(None));
    let playing = Arc::new(AtomicBool::new(false));
    let mut files: Vec<(std::fs::File, TriggerWatch)> = Vec::new();
    let mut scanned = Instant::now() - Duration::from_secs(60);
    let mut buf = [0u8; 64];
    loop {
        if (files.is_empty() && scanned.elapsed() > Duration::from_secs(3)) || scanned.elapsed() > Duration::from_secs(30) {
            files = crate::device::find().into_iter().filter_map(|i| {
                std::fs::OpenOptions::new().read(true).custom_flags(0o4000 /* O_NONBLOCK */).open(&i.node).ok()
            }).map(|f| (f, TriggerWatch::default())).collect();
            scanned = Instant::now();
        }
        let mut gone = false;
        for (f, watch) in files.iter_mut() {
            loop {
                match f.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        for slot in watch.feed(&buf[..n]) {
                            let script = current.lock().ok()
                                .and_then(|m| m.iter().find(|m| m.slot == slot).map(|m| m.script.clone()));
                            let Some(script) = script else { continue };
                            if playing.swap(true, Ordering::SeqCst) {
                                continue;
                            }
                            let (keyboard, playing) = (keyboard.clone(), playing.clone());
                            std::thread::spawn(move || {
                                if let Err(e) = play(&keyboard, &script) {
                                    eprintln!("macro {}: {}", slot, e);
                                }
                                playing.store(false, Ordering::SeqCst);
                            });
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        gone = true; // unplugged
                        break;
                    }
                }
            }
        }
        if gone {
            files.clear();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(windows))]
fn play(keyboard: &Mutex<Option<crate::uinput::VirtualKeyboard>>, script: &str) -> Result<(), String> {
    let steps = crate::macros::parse(script)?;
    let mut k = keyboard.lock().map_err(|_| "virtual keyboard unavailable".to_string())?;
    if k.is_none() {
        *k = Some(crate::uinput::VirtualKeyboard::new()?);
    }
    let r = k.as_mut().map(|k| k.play(&crate::macros::actions(&steps))).unwrap_or(Ok(()));
    if r.is_err() {
        *k = None; // make a fresh one next time
    }
    r
}

// ---------------------------------------------------------------- typing activity

// Linux: watch the keyboard's own key reports (hidraw), so only typing on the RK61 counts.
#[cfg(not(windows))]
mod sys {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::{Duration, Instant};

    pub struct Activity {
        files: Vec<std::fs::File>,
        last: Instant,
        last_scan: Instant,
    }

    impl Activity {
        pub fn new() -> Self {
            let mut a = Activity { files: Vec::new(), last: Instant::now(), last_scan: Instant::now() };
            a.rescan();
            a
        }

        fn rescan(&mut self) {
            self.files = crate::device::find().into_iter().filter_map(|i| {
                std::fs::OpenOptions::new().read(true).custom_flags(0o4000 /* O_NONBLOCK */).open(&i.node).ok()
            }).collect();
            self.last_scan = Instant::now();
        }

        pub fn idle_for(&mut self) -> Duration {
            if self.files.is_empty() || self.last_scan.elapsed() > Duration::from_secs(30) {
                self.rescan(); // the keyboard may have been unplugged and plugged back in
            }
            let mut buf = [0u8; 64];
            for f in self.files.iter_mut() {
                while let Ok(n) = f.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    self.last = Instant::now();
                }
            }
            self.last.elapsed()
        }
    }
}

// Windows: the system's "last input" time.
#[cfg(windows)]
mod sys {
    use std::time::Duration;

    #[repr(C)]
    struct LastInputInfo {
        cb_size: u32,
        dw_time: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetLastInputInfo(info: *mut LastInputInfo) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount() -> u32;
    }

    pub struct Activity;

    impl Activity {
        pub fn new() -> Self {
            Activity
        }
        pub fn idle_for(&mut self) -> Duration {
            let mut info = LastInputInfo { cb_size: std::mem::size_of::<LastInputInfo>() as u32, dw_time: 0 };
            unsafe {
                if GetLastInputInfo(&mut info) == 0 {
                    return Duration::ZERO;
                }
                Duration::from_millis(GetTickCount().wrapping_sub(info.dw_time) as u64)
            }
        }
    }
}
