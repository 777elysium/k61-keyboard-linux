//! The background helper ("kludgekit service"). Starts at login (unless switched off in Settings)
//! and applies the active profile, then again whenever the keyboard is plugged in. Also runs
//! software macros, automatic game profiles, idle dimming and the tray icon.
//!
//! Threads:
//!   games  – polls /proc every 2 s and reports which game profile should be active
//!   idle   – watches for typing and reports idle / active
//!   macros – watches the keyboard's key reports for macro keys and types the macros (Linux)
//!   reactive – watches key presses and streams per-key frames while keys flash (Linux)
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
    Game(Option<String>), // name of the game profile that should be active (running games)
    Focus(Option<String>), // the same, from the focused window (KDE Plasma)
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

/// Open the app window (from the tray): bring the open one forward, or start it.
fn open_app() {
    if tell_window("show") {
        return;
    }
    if let Some(exe) = self_command() {
        let mut cmd = std::process::Command::new(exe);
        cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
        if let Ok(mut child) = hide_window(&mut cmd).spawn() {
            std::thread::spawn(move || {
                let _ = child.wait(); // no dead process left behind when the window closes
            });
        }
    }
}

/// Which build this is: version plus a fingerprint of the program file, so a helper left running
/// from an older build (or from "RK61 Keyboard") is recognised and replaced.
pub fn build_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let path = std::env::current_exe().ok();
        let exe = path.as_ref().and_then(|p| std::fs::read(p).ok()).unwrap_or_default();
        format!("kludgekit {} {:016x} {}", env!("CARGO_PKG_VERSION"), crate::device::fingerprint(&exe), exe_time(path.as_deref()))
    })
}

/// When a program file was built (its modification time, in seconds), 0 if unknown.
fn exe_time(p: Option<&std::path::Path>) -> u64 {
    p.and_then(|p| std::fs::metadata(p).ok()).and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0)
}

/// Should this build replace the running helper? Only if that one is older: an identity line from
/// a build before this check (fewer fields) or a program file built earlier than ours. A helper
/// someone started from a newer build is left alone.
fn should_replace(running: &str, ours: &str) -> bool {
    if running == ours {
        return false;
    }
    let time = |id: &str| id.split_whitespace().nth(3).and_then(|t| t.parse::<u64>().ok());
    match (time(running), time(ours)) {
        (None, _) => true,                 // a build from before build times were reported: older
        (Some(r), Some(o)) => r < o,       // older program file
        (Some(_), None) => false,
    }
}

/// The running helper's build id. Some("") for a helper too old to say; None if none runs.
pub fn running_build() -> Option<String> {
    use std::io::{BufRead, BufReader};
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], SINGLE_INSTANCE_PORT));
    let s = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300)).ok()?;
    let _ = s.set_read_timeout(Some(Duration::from_millis(700)));
    let mut line = String::new();
    let _ = BufReader::new(s).read_line(&mut line);
    Some(line.trim().to_string())
}

/// Answer "which build are you?" on the single-instance port, and quit when asked to.
fn serve_identity(listener: TcpListener, quit: mpsc::Sender<Report>) {
    use std::io::{BufRead, BufReader, Write};
    for conn in listener.incoming().flatten() {
        let _ = conn.set_read_timeout(Some(Duration::from_millis(500)));
        let mut w = match conn.try_clone() {
            Ok(w) => w,
            Err(_) => continue,
        };
        let _ = writeln!(w, "{}", build_id());
        let mut line = String::new();
        let _ = BufReader::new(conn).read_line(&mut line);
        if line.trim() == "quit" {
            eprintln!("helper: asked to quit by a newer KludgeKit build; stopping");
            crate::shutdown::request(); // a stop, not Quit: the window stays open
            let _ = quit.send(Report::Tray(TrayEvent::Quit));
        }
    }
}

/// Stop a helper from an older build. New ones are asked over the port; old ones, which can't
/// be asked, get SIGTERM (found by their command line: "<rk61-keyboard|kludgekit> service").
fn stop_old_helper() {
    use std::io::Write;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], SINGLE_INSTANCE_PORT));
    if let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        let _ = writeln!(s, "quit");
    }
    std::thread::sleep(Duration::from_millis(600));
    #[cfg(target_os = "linux")]
    if is_running() {
        extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        let me = std::process::id();
        for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
            if pid == me {
                continue;
            }
            let cmd = std::fs::read(e.path().join("cmdline")).unwrap_or_default();
            let args: Vec<String> = cmd.split(|b| *b == 0).filter(|a| !a.is_empty())
                .map(|a| String::from_utf8_lossy(a).to_string()).collect();
            if is_old_helper(&args) {
                unsafe {
                    kill(pid as i32, 15);
                }
            }
        }
    }
    for _ in 0..30 {
        if !is_running() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Command line of a KludgeKit / RK61 Keyboard helper process.
fn is_old_helper(args: &[String]) -> bool {
    let exe = args.first().map(|a| a.rsplit('/').next().unwrap_or(a).to_lowercase()).unwrap_or_default();
    let named = exe == "rk61-keyboard" || exe == "kludgekit" || exe.ends_with(".appimage")
        && (exe.contains("rk61") || exe.contains("kludgekit"));
    named && args.get(1).map(|a| a == "service").unwrap_or(false)
}

/// The app window holds this localhost port while open, so there's only ever one window: a second
/// launch asks the first to come forward ("show") and exits; the tray's Quit closes it ("quit").
pub const WINDOW_PORT: u16 = 47662;

/// Claim the window's port (None if a window already has it).
pub fn window_listen() -> Option<TcpListener> {
    TcpListener::bind(("127.0.0.1", WINDOW_PORT)).ok()
}

/// Send "show" or "quit" to the open window. False if there's no window.
pub fn tell_window(cmd: &str) -> bool {
    use std::io::Write;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], WINDOW_PORT));
    match std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
        Ok(mut s) => writeln!(s, "{}", cmd).is_ok(),
        Err(_) => false,
    }
}

pub fn is_running() -> bool {
    TcpListener::bind(("127.0.0.1", SINGLE_INSTANCE_PORT)).is_err()
}

/// Start the helper as its own process (no-op if it's already running).
pub fn spawn() {
    match running_build() {
        Some(b) if !should_replace(&b, build_id()) => return, // this build's, or a newer one
        Some(b) => {
            eprintln!("Replacing an older KludgeKit helper ({}) with this build ({}).",
                      if b.is_empty() { "too old to say" } else { b.as_str() }, build_id());
            stop_old_helper();
        }
        None => {}
    }
    if let Some(exe) = self_command() {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("service")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        if let Ok(mut child) = hide_window(&mut cmd).spawn() {
            // Collect its exit status when it stops, so it doesn't linger as a dead process.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

/// Stop the helper and start it again (e.g. so it picks up a new permission).
pub fn restart_helper() {
    if is_running() {
        stop_old_helper();
        for _ in 0..30 {
            if !is_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    spawn();
}

/// Make sure the helper runs (and starts with the computer) exactly when settings need it.
pub fn sync_with_settings(store: &Store) {
    if crate::store::simulating().is_some() {
        return; // a simulation never installs or starts anything
    }
    let want = store.wants_service();
    set_autostart(want);
    if want {
        spawn();
    } // otherwise it notices the setting and exits by itself
}

/// Start Ship of Harkinian through `kludgekit soh launch`, which reads its hearts and magic.
pub fn launch_soh(game: &str) -> Result<(), String> {
    let exe = self_command().ok_or("can't find the KludgeKit program")?;
    let game = crate::soh::resolve_game(game)?;
    let child = std::process::Command::new(exe).arg("soh").arg("launch").arg(&game)
        .stdin(std::process::Stdio::null()).spawn().map_err(|e| e.to_string())?;
    reap(child);
    Ok(())
}

/// Open a simulation window for a layout (no keyboard is touched; see store::simulating).
pub fn open_simulation(layout_id: &str) -> Result<(), String> {
    let exe = self_command().ok_or("can't find the KludgeKit program")?;
    let child = std::process::Command::new(exe).env("KLUDGEKIT_SIMULATE", layout_id)
        .stdin(std::process::Stdio::null()).spawn().map_err(|e| e.to_string())?;
    reap(child);
    Ok(())
}

fn reap(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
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

/// Run `f` on its own thread and start it again if it panics, so one bad moment (a surprising
/// device reply, say) can't silently switch off macros or dimming until the next login.
fn spawn_restarting(name: &'static str, f: impl Fn() + Send + 'static) {
    std::thread::spawn(move || loop {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&f));
        match r {
            Ok(()) => return, // finished normally (its channel closed)
            Err(_) => {
                eprintln!("helper: the {} thread stopped unexpectedly; restarting it", name);
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    });
}

fn games_thread(tx: mpsc::Sender<Report>) {
    let mut last: Option<Option<String>> = None;
    loop {
        let st = Store::load();
        let now = if st.settings.auto_switch && !st.settings.switch_on_focus {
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

/// What a batch of queued reports asks for. Game and idle state are updated in place; of several
/// profile picks from the tray only the last counts.
#[derive(Debug, Default, PartialEq)]
struct Todo {
    open: bool,
    quit: bool,
    choose: Option<String>,
    /// Newest focus report, if any came in.
    focused: Option<Option<String>>,
}

fn fold_reports(reports: Vec<Report>, game: &mut Option<String>, idle: &mut bool) -> Todo {
    let mut t = Todo::default();
    for r in reports {
        match r {
            Report::Game(g) => *game = g,
            Report::Focus(g) => t.focused = Some(g),
            Report::Idle(i) => *idle = i,
            Report::Tray(TrayEvent::Open) => t.open = true,
            Report::Tray(TrayEvent::Quit) => t.quit = true,
            Report::Tray(TrayEvent::UseProfile(n)) => t.choose = Some(n),
        }
    }
    t
}

/// Rate limit for the helper's own writes (every write is stored in the keyboard).
fn may_write(starts_dimming: bool, since_write: Duration, since_dim: Duration) -> bool {
    since_write >= MIN_GAP && !(starts_dimming && since_dim < MIN_DIM_GAP)
}

/// (keyboard arrived, retry due): arrived = a non-empty set of nodes that differs from the last
/// look (plugged in, or back under new node numbers after sleep); the retry only while plugged in.
fn plug_check(before: &[String], now: &[String], retry_at: Option<Instant>, t: Instant) -> (bool, bool) {
    let arrived = !now.is_empty() && now != before;
    let retry_due = !now.is_empty() && retry_at.is_some_and(|r| t >= r);
    (arrived, retry_due)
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
    crate::device::exclusive(|| apply_unlocked(prev, w))
}

fn apply_unlocked(prev: Option<&Wanted>, w: &Wanted) -> Result<(), String> {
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
    crate::store::record_showing(&w.profile.name);
    Ok(())
}

pub fn run() -> i32 {
    let Ok(instance) = TcpListener::bind(("127.0.0.1", SINGLE_INSTANCE_PORT)) else {
        eprintln!("A KludgeKit helper is already running ({}). Stop it first: pkill -f \"kludgekit[ ]service\"",
                  running_build().filter(|b| !b.is_empty()).unwrap_or_else(|| "an older build".into()));
        return 0;
    };
    {
        let st = Store::load();
        eprintln!("KludgeKit helper started (commit {}; {}). Active profile \"{}\"; automatic switching {}.", env!("KLUDGEKIT_COMMIT"), build_id(),
                  st.settings.active,
                  if !st.settings.auto_switch { "off" } else if st.settings.switch_on_focus { "by focused window" } else { "by running games" });
    }
    let (tx, rx) = mpsc::channel();
    // SIGINT/SIGTERM/SIGHUP: stop cleanly (resting frame, finished writes), like Quit.
    crate::shutdown::install();
    {
        let tx = Mutex::new(tx.clone());
        crate::shutdown::on_request(move || {
            let _ = tx.lock().map(|t| t.send(Report::Tray(TrayEvent::Quit)));
        });
    }
    {
        let tx = tx.clone();
        std::thread::spawn(move || serve_identity(instance, tx));
    }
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
    {
        let tx = tx.clone();
        spawn_restarting("idle", move || idle_thread(tx.clone()));
    }
    let macros: Arc<Mutex<Vec<Macro>>> = Arc::new(Mutex::new(Vec::new()));
    // The profile on the keyboard (active, game or focused), for reactive lighting.
    let on_keyboard: Arc<Mutex<Option<Profile>>> = Arc::new(Mutex::new(None));
    #[cfg(not(windows))]
    {
        let on_keyboard = on_keyboard.clone();
        spawn_restarting("reactive", move || reactive_thread(on_keyboard.clone()));
    }
    #[cfg(target_os = "linux")]
    {
        let tx = tx.clone();
        spawn_restarting("focus", move || focus_thread(tx.clone()));
    }
    #[cfg(not(windows))]
    {
        let macros = macros.clone();
        spawn_restarting("macros", move || macro_thread(macros.clone()));
    }
    {
        // a Ship of Harkinian started any way, when the helper is allowed to read it
        spawn_restarting("ship of harkinian", crate::soh::watch_in_helper);
        spawn_restarting("resident evil 4", crate::re4::watch_in_helper);
    }
    // The keyboard's nodes at the last look. When they change to a non-empty set (at login,
    // plugged in, or re-enumerated after sleep under new /dev/hidraw numbers) the whole profile is
    // written once, with one retry a few seconds later if that write fails.
    let mut present: Vec<String> = Vec::new();
    let mut retry_at: Option<Instant> = None;

    let mut game: Option<String> = None;
    let mut focused: Option<String> = None;
    let mut idle = false;
    // Between plug-ins the keyboard shows what was last written (by the app or here), so after the
    // first write the helper only writes when its own reasons change: a game starting or stopping,
    // or a break starting or ending.
    let mut shown = wanted(&Store::load(), &None, false);
    let mut reason: (Option<String>, bool) = (None, false); // (game profile, dimmed)
    let mut last_write = Instant::now() - Duration::from_secs(3600);
    let mut last_dim = last_write;
    loop {
        // Take everything that's queued, so a burst (tray clicks, a game flickering open and
        // shut) becomes one decision about the newest state instead of one write per event.
        let mut queued = Vec::new();
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(r) => queued.push(r),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return 1,
        }
        while let Ok(r) = rx.try_recv() {
            queued.push(r);
        }
        let todo = fold_reports(queued, &mut game, &mut idle);
        if let Some(f) = todo.focused.clone() {
            focused = f;
        }
        if todo.quit {
            if crate::shutdown::requested() {
                eprintln!("helper: stopping (signal or a newer build)");
            } else {
                eprintln!("helper: quitting (Quit KludgeKit)");
                tell_window("quit"); // Quit in the tray closes all of KludgeKit, the window too
            }
            crate::shutdown::stop_and_wait(Duration::from_secs(2));
            eprintln!("helper: stopped (exit code 0)");
            return 0;
        }
        if todo.open {
            open_app();
        }
        if let Some(name) = todo.choose {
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
        let st = Store::load();
        if !st.wants_service() {
            if reason != (None, false) {
                let _ = apply(Some(&shown), &wanted(&st, &None, false)); // back to normal
            }
            crate::shutdown::stop_and_wait(Duration::from_secs(2));
            return 0; // turned off in the app
        }
        // Which game profile applies: the focused window's, or a running game's, per Settings.
        let game_now = if st.settings.auto_switch && st.settings.switch_on_focus { focused.clone() } else { game.clone() };
        let w = wanted(&st, &game_now, idle);
        if let Ok(mut m) = macros.lock() {
            if *m != w.profile.macros {
                *m = w.profile.macros.clone();
            }
        }
        let showing = showing_profile(&st, &w.profile);
        if let Ok(mut p) = on_keyboard.lock() {
            if p.as_ref() != Some(&showing) {
                *p = Some(showing);
            }
        }
        let new_reason = (game_now.clone().filter(|g| st.has(g)), w.dimmed_to.is_some());
        let now_present: Vec<String> = crate::device::find().into_iter().map(|i| i.node).collect();
        let (arrived, retry_due) = plug_check(&present, &now_present, retry_at, Instant::now());
        present = now_present;
        if (arrived || retry_due) && crate::store::has_written() {
            if arrived {
                std::thread::sleep(Duration::from_millis(800)); // let a freshly plugged keyboard settle
            }
            match apply(None, &w) {
                Ok(()) => {
                    last_write = Instant::now();
                    shown = w;
                    reason = new_reason;
                    retry_at = None;
                }
                Err(e) => {
                    eprintln!("applying the profile failed: {}", e);
                    // One retry per plug-in: every write is stored in the keyboard, so no loop.
                    retry_at = if arrived { Some(Instant::now() + Duration::from_secs(3)) } else { None };
                }
            }
            continue;
        }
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
        if !may_write(starts_dimming, last_write.elapsed(), last_dim.elapsed()) {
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

// ---------------------------------------------------------------- focused window (KDE)

/// Why focus switching isn't running, in words for the log and the Game tab (None when it is).
#[cfg(target_os = "linux")]
fn focus_off_reason(st: &Store) -> Option<String> {
    if !st.settings.auto_switch {
        Some("automatic switching is off (Game tab)".into())
    } else if !st.settings.switch_on_focus {
        Some("switching follows running games; choose \"while its window has focus\" on the Game tab".into())
    } else if !st.wants_service() {
        Some("the helper is switched off (Settings)".into())
    } else {
        None
    }
}

/// While focus switching is on, keeps the KWin script loaded and reports the bound profile of
/// each focused window (None for any other window: back to the desktop profile).
#[cfg(target_os = "linux")]
fn focus_thread(tx: mpsc::Sender<Report>) {
    use std::cell::RefCell;
    let cache: RefCell<(Instant, Store)> = RefCell::new((Instant::now(), Store::load()));
    let store = || {
        let mut c = cache.borrow_mut();
        if c.0.elapsed() > Duration::from_secs(3) {
            *c = (Instant::now(), Store::load());
        }
        c.1.clone()
    };
    let mut last: Option<Option<String>> = None;
    // Log (and show on the Game tab) why it's on or off, each time that changes.
    let reason: RefCell<Option<Option<String>>> = RefCell::new(None);
    crate::focus::run(
        || {
            let why = focus_off_reason(&store());
            let mut r = reason.borrow_mut();
            if r.as_ref() != Some(&why) {
                match &why {
                    None => eprintln!("focus switching: on (following the focused window)"),
                    Some(w) => {
                        eprintln!("focus switching: off ({})", w);
                        crate::focus::set_state(&format!("Off: {}", w));
                    }
                }
                *r = Some(why.clone());
            }
            why.is_none()
        },
        |w| {
            let st = store();
            let proc_ = crate::focus::process_of(&w);
            let p = crate::focus::profile_for(&st.profiles, &w, proc_.clone()).map(|p| p.name.clone());
            crate::focus::record(&w, proc_.as_ref(), p.as_deref());
            let changed = last.as_ref() != Some(&p);
            eprintln!("focus: \"{}\" (pid {}) -> {}{}", w.class, w.pid,
                      p.as_deref().map(|n| format!("profile \"{}\"", n)).unwrap_or_else(|| "the active profile".into()),
                      if changed { "" } else { " (no change)" });
            if !changed {
                return true;
            }
            last = Some(p.clone());
            tx.send(Report::Focus(p)).is_ok()
        },
    );
}

// ---------------------------------------------------------------- reactive lighting

/// Flash pressed keys (see reactive.rs). Reads the same key reports as macros, and sends frames
/// only while something glows, plus one to restore the profile's colours.
#[cfg(not(windows))]
/// Colours to draw game data over when the profile uses one of the keyboard's built-in effects:
/// its per-key colours where it has them, otherwise its effect colour.
fn game_base(p: &Profile) -> Vec<(u8, [u8; 3])> {
    crate::protocol::layout().iter().map(|k| {
        let c = p.per_key.iter().find(|(id, _)| id == k.id).map(|(_, c)| *c);
        (k.led, c.unwrap_or(if p.light.random { [40, 40, 40] } else { p.light.color }))
    }).collect()
}

/// Write the profile's lighting again, so the keyboard runs its own effect instead of our frames.
fn restore_effect(kb: &mut Option<Keyboard>, p: &Profile) {
    let r = crate::device::exclusive(|| {
        let k = match kb.take() {
            Some(k) => k,
            None => Keyboard::open(None, false, false)?,
        };
        let r = k.set_lighting(&p.light.to_light(), &p.per_key_leds());
        *kb = Some(k);
        r
    });
    eprintln!("game data: {}", match r {
        Ok(()) => format!("ended; the keyboard runs \"{}\"'s {} effect again", p.name, p.light.mode),
        Err(e) => format!("ended, but putting the keyboard's effect back failed: {}", e),
    });
}

/// The computer's Caps Lock state, from the keyboard LEDs the kernel exposes (any keyboard's), or
/// None if there are none to read.
fn caps_lock_on() -> Option<bool> {
    let mut found = None;
    for e in std::fs::read_dir("/sys/class/leds").ok()?.flatten() {
        if e.file_name().to_string_lossy().ends_with("::capslock") {
            let on = std::fs::read_to_string(e.path().join("brightness")).ok()?.trim() != "0";
            found = Some(found.unwrap_or(false) || on);
        }
    }
    found
}

/// The profile whose lighting the keyboard shows: normally the wanted one, but Apply in the app
/// can send another profile without making it active (a preview), and its effects should run.
fn showing_profile(st: &Store, wanted: &Profile) -> Profile {
    let Some(light) = crate::device::written(crate::protocol::SEC_LIGHT) else { return wanted.clone() };
    if wanted.hardware_fingerprints().0 == light {
        return wanted.clone();
    }
    st.profiles.iter().find(|p| p.hardware_fingerprints().0 == light).cloned().unwrap_or_else(|| wanted.clone())
}

/// The render loop: about 30 frames a second while anything moves. The base layer is the
/// profile's own colours, or a software effect (Fire, Audio meter, Network: effects.rs) drawn
/// over them; reactive keys go on top. A frame is sent only when it differs from the last one,
/// so with nothing moving there's no USB traffic. On shutdown (shutdown.rs) it finishes the
/// frame in flight, sends one resting frame with the profile's colours, and lets go of the
/// keyboard.
fn reactive_thread(on_keyboard: Arc<Mutex<Option<Profile>>>) {
    use crate::reactive::{base_colours, trigger_for, usage_to_led, Keys, Streamer};
    crate::shutdown::render_started();
    let mut watch = crate::hidwatch::Watch::new(crate::hidwatch::Hidraw, Duration::from_secs(3));
    let mut keys: std::collections::HashMap<String, Keys> = std::collections::HashMap::new();
    let mut streamer = Streamer::default();
    let mut effects = crate::effects::Effects::default();
    let game_layer = crate::overlay::Receiver::start(crate::overlay::PORT);
    let mut over_effect = false; // game data is covering one of the keyboard's own effects
    let mut kb: Option<Keyboard> = None;
    let mut map_for: Option<(String, Vec<(String, String)>)> = None;
    let mut map = std::collections::HashMap::new();
    let mut quiet_since = Instant::now();
    let mut was_on: Option<(bool, String, crate::reactive::Style, usize)> = None;
    let mut caps_checked = Instant::now() - Duration::from_secs(1);
    let mut caps_readable = false;
    let mut reported_failure = false;
    let mut settings = (Instant::now(), Store::load().settings);
    let mut last_profile: Option<Profile> = None;
    // Gap between the 8 data pages of a frame: 2 ms (RK's own software streams a frame every
    // ~30 ms). KLUDGEKIT_FRAME_PAGE_MS slows it down if a keyboard drops pages.
    let page_gap = Duration::from_millis(std::env::var("KLUDGEKIT_FRAME_PAGE_MS").ok()
        .and_then(|v| v.parse().ok()).unwrap_or(2u64).clamp(1, 10));
    loop {
        if crate::shutdown::requested() {
            // Drop latches, cooldowns, heat and flashes at once: what's left is the base.
            streamer.clear();
            effects.stop();
            // Leave the keyboard on the profile's resting colours, not mid-flash or mid-flame.
            if streamer.showing_frame() && over_effect {
                if let Some(p) = last_profile.as_ref() {
                    restore_effect(&mut kb, p); // the keyboard's own effect, not a frame
                }
            } else if streamer.showing_frame() {
                if let Some(rest) = last_profile.as_ref().and_then(base_colours) {
                    let sent = kb.take().or_else(|| Keyboard::open(None, false, false).ok())
                        .map(|k| k.send_frame_paced(&rest, page_gap));
                    eprintln!("lighting: {}", match sent {
                        Some(Ok(_)) if caps_lock_on() == Some(true) => "sent the resting frame (Caps Lock is on: the keyboard keeps \
                            the Caps key's light until Caps Lock goes off, then the next lighting change updates it)".to_string(),
                        Some(Ok(_)) => "sent the resting frame".to_string(),
                        Some(Err(e)) => format!("couldn't send the resting frame: {}", e),
                        None => "keyboard not reachable for the resting frame".to_string(),
                    });
                }
            }
            drop(kb.take()); // closes the device
            crate::shutdown::render_stopped();
            loop {
                std::thread::sleep(Duration::from_secs(60)); // the helper is exiting
            }
        }
        let profile = on_keyboard.lock().ok().and_then(|p| p.clone());
        let Some(p) = profile else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        if settings.0.elapsed() > Duration::from_secs(3) {
            settings = (Instant::now(), Store::load().settings);
        }
        let key = (p.name.clone(), p.keys.clone());
        if map_for.as_ref() != Some(&key) {
            map = usage_to_led(&p);
            map_for = Some(key);
        }
        let on = p.reactive.enabled && crate::reactive::supported_mode(&p.light.mode);
        let animated = crate::store::is_software(&p.light.mode);
        let state = (on, p.light.mode.clone(), p.reactive.style, p.reactive_keys.len());
        if was_on.as_ref() != Some(&state) {
            if animated {
                eprintln!("lighting: \"{}\" runs the {} effect", p.name, crate::protocol::mode_label(&p.light.mode));
            }
            eprintln!("reactive keys: {}", if on {
                format!("on for \"{}\" ({}, colour {}, fade {} ms{})", p.name, p.reactive.style.label(),
                        crate::store::color_hex(p.reactive.color), p.reactive.fade_ms,
                        if p.reactive_keys.is_empty() { String::new() } else { format!(", {} keys set individually", p.reactive_keys.len()) })
            } else if p.reactive.enabled {
                format!("off: \"{}\" uses the {} effect, which runs inside the keyboard", p.name, p.light.mode)
            } else {
                "off".to_string()
            });
            was_on = Some(state);
        }
        // A latch on an un-remapped Caps key shows the real Caps Lock state (so it can't get out of
        // step, e.g. when Caps Lock is switched on another keyboard).
        let caps_led = crate::protocol::key_by_id("Caps").map(|k| k.led);
        let caps_latch = caps_led.filter(|_| on && !p.keys.iter().any(|(k, _)| k == "Caps"))
            .and_then(|l| trigger_for(&p, l).filter(|t| t.style == crate::reactive::Style::Latch).map(|t| (l, t.colour)));
        let caps_state = if caps_latch.is_some() && caps_checked.elapsed() >= Duration::from_millis(50) {
            caps_checked = Instant::now();
            let s = caps_lock_on();
            caps_readable = s.is_some();
            s
        } else {
            None
        };
        if let (Some((led, colour)), Some(state)) = (caps_latch, caps_state) {
            if streamer.latched(led) != state {
                streamer.set_latch(led, state, colour);
                streamer.refresh_soon(Instant::now());
            }
        }
        let follows_caps = caps_latch.is_some() && caps_readable;
        let polled = watch.poll(|node, report| {
            if !on {
                return;
            }
            let (down, up) = keys.entry(node.to_string()).or_default().feed(report);
            for u in down {
                if u == 0x39 {
                    streamer.refresh_soon(Instant::now()); // Caps Lock: see Streamer::refresh_soon
                }
                if let Some(led) = map.get(&u) {
                    // a key set to "no trigger" doesn't flash or start a ripple
                    if let Some(t) = trigger_for(&p, *led) {
                        if follows_caps && Some(*led) == caps_led {
                            continue; // the Caps Lock state sets this latch (above)
                        }
                        streamer.press(*led, t);
                    }
                }
            }
            for u in up {
                if let Some(led) = map.get(&u) {
                    streamer.release(*led);
                }
            }
        });
        if polled.reopened {
            keys.clear();
            streamer.reset(); // a replugged keyboard shows its own lighting again
            kb = None;
        }
        // Another profile: its keys may mean something else, so latches, cooldowns and heat end.
        if last_profile.as_ref().map(|l| l.name != p.name).unwrap_or(false) {
            streamer.clear();
            keys.clear();
        }
        let now = Instant::now();
        // game data (Slay the Spire...) over the colours, under reactive keys
        let game = if settings.1.game_data { game_layer.as_ref().and_then(|g| g.latest()) } else { None };
        let own_base = base_colours(&p);
        // Over one of the keyboard's built-in effects, game data needs frames too: draw it over the
        // profile's colours, and give the keyboard its effect back when the game data stops.
        let base = own_base.clone().or_else(|| game.as_ref().map(|_| game_base(&p)));
        if own_base.is_none() {
            if game.is_some() {
                over_effect = true;
            } else if over_effect {
                over_effect = false;
                restore_effect(&mut kb, &p);
                streamer.reset();
            }
        }
        let drawn = base.as_deref().and_then(|b| effects.frame(&p, &settings.1, b, now));
        let layer = drawn.as_deref().or(base.as_deref());
        let with_game = match (layer, &game) {
            (Some(l), Some(g)) => Some(crate::overlay::composite(l, g)),
            _ => None,
        };
        let layer = with_game.as_deref().or(layer);
        last_profile = Some(p.clone());
        if let Some(frame) = streamer.tick(now, layer, &p.reactive, drawn.is_some() || game.is_some()) {
            if kb.is_none() {
                kb = Keyboard::open(None, false, false).ok();
            }
            let sent = match kb.as_ref() {
                Some(k) => k.send_frame_paced(&frame, page_gap),
                None => Err("keyboard not found or no access".into()),
            };
            match &sent {
                Err(e) if !reported_failure => {
                    eprintln!("lighting: sending a frame failed: {}", e);
                    reported_failure = true;
                }
                Ok(_) => reported_failure = false,
                _ => {}
            }
            if sent.is_err() {
                kb = None;
                streamer.reset();
            }
            quiet_since = Instant::now();
        } else if kb.is_some() && quiet_since.elapsed() > Duration::from_secs(5) {
            kb = None; // let go of the device between bursts
        }
        std::thread::sleep(Duration::from_millis(if on || animated || game.is_some() { 8 } else { 30 }));
    }
}

// ---------------------------------------------------------------- macros

/// Watches the keyboard's key reports for macro keys (see macros.rs) and types the active
/// profile's macro for that slot. One macro plays at a time; pressing any macro key while one is
/// playing stops it (and releases every key it was holding).
#[cfg(not(windows))]
fn macro_thread(current: Arc<Mutex<Vec<Macro>>>) {
    use crate::macros::TriggerWatch;
    use crate::uinput::VirtualKeyboard;
    use std::sync::atomic::{AtomicBool, Ordering};

    let keyboard: Arc<Mutex<Option<VirtualKeyboard>>> = Arc::new(Mutex::new(None));
    let playing = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut watch = crate::hidwatch::Watch::new(crate::hidwatch::Hidraw, Duration::from_secs(3));
    // One trigger watcher per node: each interface reports only its own keys.
    let mut triggers: std::collections::HashMap<String, TriggerWatch> = std::collections::HashMap::new();
    let mut runner = crate::macros::Runner::default();
    loop {
        let mut events: Vec<(u8, bool)> = Vec::new();
        let polled = watch.poll(|node, report| {
            events.extend(triggers.entry(node.to_string()).or_default().events(report));
        });
        if polled.reopened {
            // Unplugged or re-enumerated: a held key's release will never arrive, so stop a
            // repeating macro rather than let it run on.
            if !triggers.is_empty() && playing.load(Ordering::SeqCst) {
                cancel.store(true, Ordering::SeqCst);
            }
            triggers.clear();
        }
        for (slot, pressed) in events {
            let m = current.lock().ok().and_then(|m| m.iter().find(|m| m.slot == slot).cloned());
            let Some(m) = m else {
                if pressed {
                    eprintln!("macro key {} pressed, but macro {} is empty in the profile on the keyboard", crate::macros::trigger_name(slot), slot);
                }
                continue;
            };
            match runner.event(slot, pressed, m.mode, playing.load(Ordering::SeqCst)) {
                Some(crate::macros::Command::Stop) => {
                    eprintln!("macro: stopping");
                    cancel.store(true, Ordering::SeqCst)
                }
                Some(crate::macros::Command::Start { repeat, .. }) => {
                    if playing.swap(true, Ordering::SeqCst) {
                        continue;
                    }
                    eprintln!("macro {} \"{}\": playing{}", slot, m.name,
                              if repeat { format!(" ({}, every {} ms)", m.mode.id(), m.repeat_ms) } else { String::new() });
                    cancel.store(false, Ordering::SeqCst);
                    let (keyboard, playing, cancel) = (keyboard.clone(), playing.clone(), cancel.clone());
                    let interval = if repeat { Some(Duration::from_millis(m.repeat_ms as u64)) } else { None };
                    std::thread::spawn(move || {
                        if let Err(e) = play(&keyboard, &m.script, &cancel, interval) {
                            eprintln!("macro {}: {}", slot, e);
                        }
                        playing.store(false, Ordering::SeqCst);
                    });
                }
                None => {}
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(not(windows))]
fn play(keyboard: &Mutex<Option<crate::uinput::VirtualKeyboard>>, script: &str,
        cancel: &std::sync::atomic::AtomicBool, repeat: Option<Duration>) -> Result<(), String> {
    let steps = crate::macros::parse(script)?;
    let mut k = keyboard.lock().unwrap_or_else(|poisoned| poisoned.into_inner()); // survive a past panic
    if k.is_none() {
        *k = Some(crate::uinput::VirtualKeyboard::new()?);
    }
    let actions = crate::macros::actions(&steps);
    let r = k.as_mut().map(|k| match repeat {
        Some(every) => k.play_repeating(&actions, cancel, every).map(|_| ()),
        None => k.play(&actions, cancel).map(|_| ()),
    }).unwrap_or(Ok(()));
    if r.is_err() {
        *k = None; // destroying it releases anything still down; a fresh one is made next time
    }
    r
}

// ---------------------------------------------------------------- typing activity

// Linux: watch the keyboard's own key reports (hidraw), so only typing on the RK keyboard counts.
#[cfg(not(windows))]
mod sys {
    use crate::hidwatch::{Hidraw, Watch};
    use std::time::{Duration, Instant};

    pub struct Activity {
        watch: Watch<Hidraw>,
        last: Instant,
    }

    impl Activity {
        pub fn new() -> Self {
            Activity { watch: Watch::new(Hidraw, Duration::from_secs(5)), last: Instant::now() }
        }

        pub fn idle_for(&mut self) -> Duration {
            let mut typed = false;
            let polled = self.watch.poll(|_, _| typed = true);
            if typed || polled.reopened {
                self.last = Instant::now(); // plugging the keyboard in counts as activity too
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

#[cfg(test)]
mod tests {
    use super::{fold_reports, is_old_helper, may_write, plug_check, Report, TrayEvent, MIN_GAP};

    #[test]
    fn only_older_helpers_are_replaced() {
        use super::should_replace;
        let ours = "kludgekit 0.2.0 aaaa 2000";
        assert!(!should_replace(ours, ours));
        assert!(should_replace("", ours)); // too old to answer
        assert!(should_replace("kludgekit 0.1.0 bbbb", ours)); // from before build times were sent
        assert!(should_replace("kludgekit 0.1.0 bbbb 1000", ours)); // older program file
        assert!(!should_replace("kludgekit 0.2.0 cccc 3000", ours)); // a newer build someone started
    }

    #[test]
    fn recognises_helpers_from_older_builds_only() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_old_helper(&a(&["/home/me/.local/bin/rk61-keyboard", "service"])));
        assert!(is_old_helper(&a(&["./kludgekit", "service"])));
        assert!(is_old_helper(&a(&["/tmp/.mount_x/RK61-Keyboard-x86_64.AppImage", "service"])));
        assert!(!is_old_helper(&a(&["./kludgekit"]))); // the window, not the helper
        assert!(!is_old_helper(&a(&["/usr/bin/somethingelse", "service"])));
        assert!(!is_old_helper(&a(&["kludgekit", "macro", "play", "1"])));
    }
    use std::time::{Duration, Instant};

    fn v(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn writes_on_login_plug_in_and_re_enumeration_only() {
        let t = Instant::now();
        let kb = v(&["/dev/hidraw2", "/dev/hidraw3"]);
        assert_eq!(plug_check(&[], &kb, None, t), (true, false)); // login / plugged in
        assert_eq!(plug_check(&kb, &kb, None, t), (false, false)); // nothing changed: no write
        assert_eq!(plug_check(&kb, &[], None, t), (false, false)); // unplugged: nothing to write to
        let after_sleep = v(&["/dev/hidraw4", "/dev/hidraw5"]);
        assert_eq!(plug_check(&kb, &after_sleep, None, t), (true, false)); // re-enumerated on wake
        let retry = Some(t + Duration::from_secs(3));
        assert_eq!(plug_check(&kb, &kb, retry, t), (false, false)); // not yet
        assert_eq!(plug_check(&kb, &kb, retry, t + Duration::from_secs(4)), (false, true));
        assert_eq!(plug_check(&kb, &[], retry, t + Duration::from_secs(4)), (false, false)); // gone again
    }

    #[test]
    fn a_burst_of_tray_clicks_becomes_one_switch_to_the_last_pick() {
        let (mut game, mut idle) = (None, false);
        let burst: Vec<Report> = (0..50).map(|i| {
            Report::Tray(TrayEvent::UseProfile(if i % 2 == 0 { "PoE 2".into() } else { "Ship of Harkinian".into() }))
        }).chain([Report::Game(Some("PoE 2".into())), Report::Idle(true), Report::Game(None)]).collect();
        let t = fold_reports(burst, &mut game, &mut idle);
        assert_eq!(t.choose.as_deref(), Some("Ship of Harkinian"));
        assert_eq!((game, idle, t.quit), (None, true, false));
    }

    /// A game window flickering open and shut every half second for 30 s, with the helper looking
    /// every 2 s: writes stay at least MIN_GAP apart, and the final state lands soon after.
    #[test]
    fn a_flickering_game_is_rate_limited_and_settles_on_the_final_state() {
        let step = Duration::from_millis(500);
        let mut now = Duration::ZERO;
        let mut last_write: Option<Duration> = None;
        let (mut shown, mut writes) = (false, Vec::new());
        while now < Duration::from_secs(45) {
            let running = now < Duration::from_secs(30) && (now.as_millis() / 500) % 2 == 0;
            let looked = now.as_millis() % 2000 == 0; // the helper's 2 s loop
            if looked && running != shown {
                let since = last_write.map(|t| now - t).unwrap_or(Duration::from_secs(3600));
                if may_write(false, since, Duration::from_secs(3600)) {
                    shown = running;
                    last_write = Some(now);
                    writes.push(now);
                }
            }
            now += step;
        }
        assert!(writes.windows(2).all(|w| w[1] - w[0] >= MIN_GAP), "{:?}", writes);
        assert!(!shown, "ended showing the game profile after the game closed");
        assert!(*writes.last().unwrap() <= Duration::from_secs(30) + MIN_GAP + Duration::from_secs(2));
        assert!(writes.len() <= 30 / MIN_GAP.as_secs() as usize + 2);
    }
}
