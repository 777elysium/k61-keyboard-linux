//! Ship of Harkinian (the native PC port of Ocarina of Time) on the keys.
//!
//! The game doesn't share its state, so this reads it from the running `soh.elf`'s memory
//! (procmem.rs): `gSaveContext`, found by its "ZELDAZ" marker in the program's own data and
//! checked for sane values, so no addresses are hard-coded. Only fields before offset 0x40 are
//! used; Ship of Harkinian enlarged a structure after that, so later offsets differ from the
//! original game's. Nothing is ever written to the game.
//!
//! On the keys (RK61), like the game's own display:
//!
//! - 1–0 and Q–P: hearts, two rows of ten. Full hearts red (pinker with double defence), part
//!   hearts dimmer, empty containers dark; they pulse when you're down to one heart.
//! - A–' row: the magic meter in green, once you have magic.
//! - Z–/ row: rupees in gold, relative to the smallest wallet that holds them; green when full.
//! - The board flashes red when you're hurt and green when you heal, and pulses red when
//!   Link falls.
//!
//! `kludgekit soh launch <command…>` starts the game and reads it (allowed, since it's our own
//! child process); `kludgekit soh watch` attaches to a game that's already running, which needs
//! CAP_SYS_PTRACE or kernel.yama.ptrace_scope = 0.

use crate::overlay::Entry;
use crate::procmem::{self, Error, Mem};
use crate::spire::{add_flash, Flash};
use std::io::Write;
use std::time::{Duration, Instant};

pub const SOURCE: &str = "Ship of Harkinian";
pub const PROGRAM: &str = "soh.elf";
/// The block read each frame: gSaveContext's first 0x40 bytes ("ZELDAZ" at 0x1C).
const BLOCK: usize = 0x40;
const MARKER_AT: u64 = 0x1C;

#[derive(Clone, Debug, PartialEq, Default)]
pub struct State {
    /// In sixteenths of a heart, like the game.
    pub capacity: i16,
    pub health: i16,
    pub magic_level: i8,
    pub magic: i8,
    pub rupees: i16,
    pub child: bool,
    pub double_defense: bool,
}

/// Why a block isn't a loaded save (for `kludgekit soh doctor`).
pub fn explain(b: &[u8]) -> String {
    if b.len() < BLOCK {
        return "too short".into();
    }
    let i16_at = |o: usize| i16::from_le_bytes([b[o], b[o + 1]]);
    let age = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    format!("age {} hearts {}/{} (sixteenths) magic level {} magic {} rupees {} -> {}",
            age, i16_at(0x30), i16_at(0x2E), b[0x32] as i8, b[0x33] as i8, i16_at(0x34),
            if parse(b).is_some() { "looks like a loaded save" } else { "rejected" })
}

/// Read gSaveContext's first 0x40 bytes; None unless they look like a loaded save.
pub fn parse(b: &[u8]) -> Option<State> {
    if b.len() < BLOCK || &b[0x1C..0x22] != b"ZELDAZ" {
        return None;
    }
    let i16_at = |o: usize| i16::from_le_bytes([b[o], b[o + 1]]);
    let i32_at = |o: usize| i32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let s = State {
        capacity: i16_at(0x2E),
        health: i16_at(0x30),
        magic_level: b[0x32] as i8,
        magic: b[0x33] as i8,
        rupees: i16_at(0x34),
        child: i32_at(0x04) == 1,
        double_defense: b[0x3D] != 0,
    };
    let age = i32_at(0x04);
    let sane = (0x30..=0x140).contains(&s.capacity) && s.capacity % 0x10 == 0
        && (0..=s.capacity).contains(&s.health)
        && (0..=2).contains(&s.magic_level) && (0..=96).contains(&s.magic)
        && (0..=9999).contains(&s.rupees) && (age == 0 || age == 1);
    sane.then_some(s)
}

const HEART: [u8; 3] = [230, 0, 30];
const HEART_DD: [u8; 3] = [255, 90, 120];
const EMPTY_HEART: [u8; 3] = [45, 0, 8];
const MAGIC: [u8; 3] = [30, 210, 70];
const EMPTY_MAGIC: [u8; 3] = [0, 35, 10];
const RUPEE: [u8; 3] = [255, 185, 0];
const RUPEE_FULL: [u8; 3] = [40, 230, 90];
const EMPTY_RUPEE: [u8; 3] = [30, 20, 0];

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

/// The smallest wallet (99, 200, 500, 999 rupees) that holds this many.
pub fn wallet_for(rupees: i16) -> i16 {
    [99, 200, 500, 999].into_iter().find(|w| rupees <= *w).unwrap_or(9999)
}

pub fn render(s: Option<&State>, t: f32, flash: Option<Flash>, now: Instant) -> Vec<Entry> {
    let Some(s) = s else { return Vec::new() };
    let mut out: Vec<Entry> = Vec::new();
    let mut put = |id: &str, c: [u8; 3], a: f32| {
        if let Some(k) = crate::protocol::key_by_id(id) {
            out.push((k.led, c, a));
        }
    };
    let pulse = |speed: f32| 0.5 + 0.5 * (t * speed).sin();
    if s.health == 0 {
        for k in crate::protocol::layout() {
            put(k.id, [200, 0, 0], 0.3 + 0.5 * pulse(2.0)); // Link fell
        }
        return out;
    }
    // hearts: two rows of ten, like the game
    let hearts = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"];
    let containers = (s.capacity / 16) as usize;
    let low = s.health <= 16;
    let full = if s.double_defense { HEART_DD } else { HEART };
    for (i, id) in hearts.iter().enumerate().take(containers) {
        let fill = ((s.health as f32 - i as f32 * 16.0) / 16.0).clamp(0.0, 1.0);
        let mut c = if fill <= 0.0 { EMPTY_HEART } else { mix(EMPTY_HEART, full, 0.35 + 0.65 * fill) };
        if low && fill > 0.0 {
            c = mix(EMPTY_HEART, c, 0.35 + 0.65 * pulse(7.0));
        }
        put(id, c, 1.0);
    }
    // magic
    if s.magic_level > 0 {
        let row = ["A", "S", "D", "F", "G", "H", "J", "K", "L", "Semicolon", "Quote"];
        let frac = (s.magic as f32 / (s.magic_level as f32 * 48.0)).clamp(0.0, 1.0);
        let lit = frac * row.len() as f32;
        for (i, id) in row.iter().enumerate() {
            put(id, mix(EMPTY_MAGIC, MAGIC, (lit - i as f32).clamp(0.0, 1.0)), 0.95);
        }
    }
    // rupees
    let row = ["Z", "X", "C", "V", "B", "N", "M", "Comma", "Period", "Slash"];
    let wallet = wallet_for(s.rupees);
    let colour = if s.rupees >= wallet { RUPEE_FULL } else { RUPEE };
    let lit = (s.rupees as f32 / wallet as f32).clamp(0.0, 1.0) * row.len() as f32;
    for (i, id) in row.iter().enumerate() {
        put(id, mix(EMPTY_RUPEE, colour, (lit - i as f32).clamp(0.0, 1.0)), 0.9);
    }
    add_flash(&mut out, flash, now);
    out
}

/// Find gSaveContext: "ZELDAZ" in the program's data where the values around it make sense.
pub fn locate(mem: &Mem) -> Result<Option<u64>, Error> {
    let regions = procmem::data_regions(mem.pid)?;
    for hit in mem.scan(&regions, b"ZELDAZ") {
        let Some(base) = hit.checked_sub(MARKER_AT) else { continue };
        let mut b = [0u8; BLOCK];
        if mem.read(base, &mut b).is_ok() && parse(&b).is_some() {
            return Ok(Some(base));
        }
    }
    Ok(None)
}

fn status(msg: &str) {
    eprintln!("kludgekit soh: {}", msg);
    let path = crate::store::config_dir().join("soh.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", msg);
    }
}

/// The game program for a path the user gave: the file itself, or the Ship of Harkinian
/// AppImage (or soh.elf) inside a folder. It must be executable.
pub fn resolve_game(path: &str) -> Result<std::path::PathBuf, String> {
    let p = std::path::PathBuf::from(path.trim());
    let file = if p.is_dir() {
        let mut found: Vec<std::path::PathBuf> = std::fs::read_dir(&p).map_err(|e| format!("{}: {}", p.display(), e))?
            .flatten().map(|e| e.path())
            .filter(|f| {
                let n = f.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                f.is_file() && (n == "soh.elf" || (n.ends_with(".appimage") && (n.contains("soh") || n.contains("harkinian") || n.contains("ship"))))
            }).collect();
        found.sort();
        found.into_iter().next().ok_or_else(|| format!("no Ship of Harkinian AppImage (or soh.elf) in {}. \
            Enter the game file itself, e.g. {}/soh.appimage", p.display(), p.display()))?
    } else if p.is_file() {
        p
    } else {
        return Err(format!("{} doesn't exist", p.display()));
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).map(|m| m.permissions().mode()).unwrap_or(0);
        if mode & 0o111 == 0 {
            return Err(format!("{} isn't allowed to run yet. In the file manager: right-click it \u{2192} Properties \u{2192} \
                Permissions \u{2192} Allow executing as program (or run: chmod +x \"{}\").", file.display(), file.display()));
        }
    }
    Ok(file)
}

pub const LAUNCH_HINT: &str = "Settings \u{2192} Game data \u{2192} Launch Ship of Harkinian, or `kludgekit soh launch /path/to/soh.appimage`";

/// Read the game until it closes. With `launch`, start it first (and stop when it exits).
pub fn run(launch: Option<Vec<String>>) -> i32 {
    let _ = std::fs::write(crate::store::config_dir().join("soh.log"), "");
    let launch = match launch {
        Some(mut cmd) if !cmd.is_empty() => match resolve_game(&cmd[0]) {
            Ok(game) => {
                cmd[0] = game.to_string_lossy().to_string();
                Some(cmd)
            }
            Err(e) => {
                status(&e);
                return 1;
            }
        },
        other => other,
    };
    let mut child = match &launch {
        Some(cmd) if !cmd.is_empty() => match std::process::Command::new(&cmd[0]).args(&cmd[1..]).spawn() {
            Ok(c) => {
                status(&format!("started {}", cmd.join(" ")));
                Some(c)
            }
            Err(e) => {
                status(&format!("couldn't start {}: {}", cmd[0], e));
                return 1;
            }
        },
        _ => None,
    };
    let me = std::process::id() as i32;
    let sender = crate::overlay::Sender::new(SOURCE);
    let start = Instant::now();
    let mut mem: Option<Mem> = None;
    let mut base: Option<u64> = None;
    let mut last: Option<State> = None;
    let mut flash: Option<Flash> = None;
    let mut sent: Option<(Vec<Entry>, Instant)> = None;
    let mut next_look = Instant::now();
    let mut said_permission = false;
    let mut said_waiting = false;
    loop {
        if let Some(c) = child.as_mut() {
            if let Ok(Some(_)) = c.try_wait() {
                sender.send(&[]);
                status("the game closed");
                return 0;
            }
        }
        let now = Instant::now();
        // find the game and its save data
        if mem.is_none() && now >= next_look {
            next_look = now + Duration::from_secs(1);
            let mut found = procmem::find(PROGRAM);
            if child.is_some() {
                found.retain(|(pid, _)| procmem::descends_from(*pid, me)); // ours, not another copy
            }
            match found.first().map(|(pid, _)| Mem::open(*pid)) {
                Some(Ok(m)) => {
                    status(&format!("reading Ship of Harkinian (pid {})", m.pid));
                    mem = Some(m);
                    said_permission = false;
                }
                Some(Err(Error::Permission)) => {
                    if !said_permission {
                        status(&procmem::permission_help("Ship of Harkinian", LAUNCH_HINT));
                        said_permission = true;
                    }
                    next_look = now + Duration::from_secs(5);
                }
                Some(Err(_)) | None => {
                    if !said_waiting {
                        status("waiting for Ship of Harkinian to start");
                        said_waiting = true;
                    }
                }
            }
        }
        let mut state = None;
        if let Some(m) = &mem {
            if base.is_none() && now >= next_look {
                next_look = now + Duration::from_secs(2); // not in a save yet (title screen)
                match locate(m) {
                    Ok(Some(b)) => {
                        status("found the save data");
                        base = Some(b);
                    }
                    Ok(None) => {}
                    Err(Error::Gone) => {
                        status("the game closed");
                        mem = None;
                    }
                    Err(e) => status(&format!("couldn't search the game's memory: {:?}", e)),
                }
            }
            if let (Some(b), Some(m)) = (base, mem.as_ref()) {
                let mut buf = [0u8; BLOCK];
                match m.read(b, &mut buf) {
                    Ok(()) => match parse(&buf) {
                        Some(s) => state = Some(s),
                        None => base = None, // back at the title screen, or moved: look again
                    },
                    Err(Error::Gone) => {
                        status("the game closed");
                        mem = None;
                        base = None;
                    }
                    Err(_) => base = None,
                }
            }
        }
        if let (Some(s), Some(prev)) = (&state, &last) {
            if s.health < prev.health && s.capacity == prev.capacity {
                flash = Some(Flash([255, 0, 0], now));
            } else if s.health > prev.health && s.capacity == prev.capacity {
                flash = Some(Flash([0, 255, 80], now));
            }
        }
        last = state.clone();
        let layer = render(state.as_ref(), start.elapsed().as_secs_f32(), flash, now);
        let changed = sent.as_ref().map(|(l, _)| l != &layer).unwrap_or(true);
        let stale = sent.as_ref().map(|(_, t)| t.elapsed() > Duration::from_millis(500)).unwrap_or(true);
        if (changed || stale) && (state.is_some() || sent.as_ref().map(|(l, _)| !l.is_empty()).unwrap_or(false)) {
            sender.send(&layer);
            sent = Some((layer, now));
        }
        std::thread::sleep(Duration::from_millis(33));
    }
}

/// The helper's watcher: whenever a Ship of Harkinian is running and Linux lets the helper read
/// it (CAP_SYS_PTRACE or ptrace_scope 0), show its data, however the game was started. Silent
/// when it isn't allowed; games started through KludgeKit are read by their launcher instead.
pub fn watch_in_helper() {
    let me = std::process::id() as i32;
    let mut said = false;
    loop {
        std::thread::sleep(Duration::from_secs(3));
        // a game whose launcher is a `kludgekit soh launch` is already being read
        let Some((pid, _)) = procmem::find(PROGRAM).into_iter().find(|(pid, _)| !launched_by_kludgekit(*pid, me)) else { continue };
        let Ok(mem) = Mem::open(pid) else {
            if !said {
                eprintln!("Ship of Harkinian is running, but the helper isn't allowed to read it (start it through KludgeKit, or see README)");
                said = true;
            }
            continue;
        };
        said = false;
        eprintln!("Ship of Harkinian: reading the running game (pid {})", pid);
        follow(mem);
    }
}

fn launched_by_kludgekit(pid: i32, helper: i32) -> bool {
    let mut p = pid;
    for _ in 0..16 {
        let Some(pp) = procmem::parent(p) else { return false };
        if pp <= 1 || pp == helper {
            return false;
        }
        let cmd = std::fs::read(format!("/proc/{}/cmdline", pp)).unwrap_or_default();
        let args: Vec<&[u8]> = cmd.split(|b| *b == 0).collect();
        if args.len() >= 3 && args[1] == b"soh" && args[2] == b"launch" {
            return true;
        }
        p = pp;
    }
    false
}

/// Read an opened game until it closes (used by the helper's watcher).
fn follow(mem: Mem) {
    let sender = crate::overlay::Sender::new(SOURCE);
    let start = Instant::now();
    let mut base: Option<u64> = None;
    let mut last: Option<State> = None;
    let mut flash: Option<Flash> = None;
    let mut sent: Option<(Vec<Entry>, Instant)> = None;
    let mut next_look = Instant::now();
    loop {
        let now = Instant::now();
        if base.is_none() && now >= next_look {
            next_look = now + Duration::from_secs(2);
            match locate(&mem) {
                Ok(b) => base = b,
                Err(Error::Gone) => break,
                Err(_) => {}
            }
        }
        let mut state = None;
        if let Some(b) = base {
            let mut buf = [0u8; BLOCK];
            match mem.read(b, &mut buf) {
                Ok(()) => state = parse(&buf),
                Err(Error::Gone) => break,
                Err(_) => {}
            }
            if state.is_none() {
                base = None;
            }
        }
        if let (Some(s), Some(prev)) = (&state, &last) {
            if s.capacity == prev.capacity && s.health != prev.health {
                flash = Some(Flash(if s.health < prev.health { [255, 0, 0] } else { [0, 255, 80] }, now));
            }
        }
        last = state.clone();
        let layer = render(state.as_ref(), start.elapsed().as_secs_f32(), flash, now);
        let changed = sent.as_ref().map(|(l, _)| l != &layer).unwrap_or(true);
        let stale = sent.as_ref().map(|(_, t)| t.elapsed() > Duration::from_millis(500)).unwrap_or(true);
        if (changed || stale) && (state.is_some() || sent.as_ref().map(|(l, _)| !l.is_empty()).unwrap_or(false)) {
            sender.send(&layer);
            sent = Some((layer, now));
        }
        std::thread::sleep(Duration::from_millis(33));
    }
    sender.send(&[]);
    eprintln!("Ship of Harkinian: the game closed");
}

/// `kludgekit soh doctor`: check every step and say where it stops.
pub fn doctor() -> i32 {
    println!("KludgeKit {} (commit {}) - Ship of Harkinian check", env!("CARGO_PKG_VERSION"), env!("KLUDGEKIT_COMMIT"));
    let scope = std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope").map(|s| s.trim().to_string()).unwrap_or("(none)".into());
    println!("ptrace_scope: {}", scope);
    let helper = std::net::UdpSocket::bind(("127.0.0.1", crate::overlay::PORT)).is_err();
    println!("helper listening for game data: {}", if helper { "yes" } else { "NO - start the helper (kludgekit service)" });
    // anything that looks like the game
    let mut any = false;
    if let Ok(dir) = std::fs::read_dir("/proc") {
        for e in dir.flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else { continue };
            let comm = std::fs::read_to_string(format!("/proc/{}/comm", pid)).unwrap_or_default().trim().to_string();
            let exe = std::fs::read_link(format!("/proc/{}/exe", pid)).map(|p| p.display().to_string()).unwrap_or_else(|_| "?".into());
            let l = format!("{} {}", comm, exe).to_lowercase();
            if (l.contains("soh") || l.contains("harkinian")) && !l.contains("kludgekit") {
                any = true;
                let mut chain = Vec::new();
                let mut p = pid;
                for _ in 0..4 {
                    match procmem::parent(p) {
                        Some(pp) if pp > 1 => {
                            chain.push(format!("{} ({})", pp, std::fs::read_to_string(format!("/proc/{}/comm", pp)).unwrap_or_default().trim()));
                            p = pp;
                        }
                        _ => break,
                    }
                }
                println!("process {}: name \"{}\", program {}\n  started by: {}", pid, comm, exe, chain.join(" <- "));
            }
        }
    }
    if !any {
        println!("No Ship of Harkinian process is running. Start the game, load a save, and run this again.");
        return 1;
    }
    let found = procmem::find(PROGRAM);
    if found.is_empty() {
        println!("None of those is called {}: tell Claude the names above.", PROGRAM);
        return 1;
    }
    for (pid, _) in found {
        println!("\n{} (pid {}):", PROGRAM, pid);
        let mem = match Mem::open(pid) {
            Ok(m) => {
                println!("  reading allowed: yes");
                m
            }
            Err(Error::Permission) => {
                println!("  reading allowed: NO\n  {}", procmem::permission_help("Ship of Harkinian", LAUNCH_HINT));
                continue;
            }
            Err(e) => {
                println!("  reading allowed: error {:?}", e);
                continue;
            }
        };
        let regions = procmem::data_regions(pid).unwrap_or_default();
        let size: u64 = regions.iter().map(|r| r.end - r.start).sum();
        println!("  program data: {} regions, {} MB", regions.len(), size / (1 << 20));
        let hits = mem.scan(&regions, b"ZELDAZ");
        println!("  \"ZELDAZ\" in the program data: {}", hits.len());
        for h in hits.iter().take(8) {
            let mut b = [0u8; BLOCK];
            if mem.read(h - MARKER_AT, &mut b).is_ok() {
                println!("    at {:#x}: {}", h, explain(&b));
            }
        }
        if hits.is_empty() {
            // look everywhere, to see where it lives instead
            let all = procmem::all_writable(pid).unwrap_or_default();
            let mut shown = 0;
            for (r, path) in &all {
                for h in mem.scan(&[*r], b"ZELDAZ") {
                    if shown < 8 {
                        let mut b = [0u8; BLOCK];
                        let what = if mem.read(h - MARKER_AT, &mut b).is_ok() { explain(&b) } else { "unreadable".into() };
                        println!("    elsewhere at {:#x} in {}: {}", h, if path.is_empty() { "(anonymous)" } else { path }, what);
                    }
                    shown += 1;
                }
            }
            println!("  \"ZELDAZ\" anywhere in its memory: {}", shown);
        }
        match locate(&mem) {
            Ok(Some(b)) => println!("  save data found at {:#x}: the keys should be showing it", b),
            Ok(None) => println!("  save data not found (is a save loaded, not the title or file select?)"),
            Err(e) => println!("  search failed: {:?}", e),
        }
    }
    0
}

/// A desktop shortcut that starts Ship of Harkinian through KludgeKit.
pub fn write_shortcut(game: &str) -> Result<String, String> {
    let game = resolve_game(game)?;
    let game = game.to_string_lossy();
    let game = game.as_ref();
    let exe = std::env::var_os("APPIMAGE").map(std::path::PathBuf::from)
        .or_else(|| std::env::current_exe().ok()).ok_or("can't find the KludgeKit program")?;
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).ok_or("HOME isn't set")?;
    let path = home.join(".local/share/applications/kludgekit-ship-of-harkinian.desktop");
    let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('`', "\\`"));
    let text = format!("[Desktop Entry]\nType=Application\nName=Ship of Harkinian (KludgeKit)\n\
                        Comment=Ship of Harkinian with hearts, magic and rupees on the keyboard\n\
                        Exec={} soh launch {}\nIcon=input-keyboard\nCategories=Game;\nTerminal=false\n",
                       q(&exe.to_string_lossy()), q(game));
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, text).map_err(|e| format!("{}: {}", path.display(), e))?;
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A save block like gSaveContext's start: adult Link, 6 of 10 hearts and a half, magic.
    pub fn block(health: i16, capacity: i16, magic_level: i8, magic: i8, rupees: i16) -> Vec<u8> {
        let mut b = vec![0u8; BLOCK];
        b[0x04..0x08].copy_from_slice(&0i32.to_le_bytes()); // adult
        b[0x1C..0x22].copy_from_slice(b"ZELDAZ");
        b[0x2E..0x30].copy_from_slice(&capacity.to_le_bytes());
        b[0x30..0x32].copy_from_slice(&health.to_le_bytes());
        b[0x32] = magic_level as u8;
        b[0x33] = magic as u8;
        b[0x34..0x36].copy_from_slice(&rupees.to_le_bytes());
        b
    }

    fn colour(layer: &[Entry], id: &str) -> Option<[u8; 3]> {
        let l = crate::protocol::key_by_id(id).unwrap().led;
        layer.iter().rev().find(|(x, _, _)| *x == l).map(|(_, c, _)| *c)
    }

    #[test]
    fn reads_a_save_block_and_rejects_junk() {
        let s = parse(&block(6 * 16 + 8, 10 * 16, 1, 30, 150)).unwrap();
        assert_eq!((s.health, s.capacity, s.magic_level, s.magic, s.rupees, s.child), (104, 160, 1, 30, 150, false));
        assert!(parse(&block(200, 160, 1, 30, 0)).is_none()); // more health than containers
        assert!(parse(&block(16, 7, 0, 0, 0)).is_none()); // not whole hearts
        let mut bad = block(48, 48, 0, 0, 0);
        bad[0x1C] = b'X';
        assert!(parse(&bad).is_none());
        assert!(parse(&[0u8; 10]).is_none());
    }

    #[test]
    fn draws_hearts_magic_and_rupees() {
        let s = parse(&block(6 * 16 + 8, 10 * 16, 1, 24, 150)).unwrap();
        let l = render(Some(&s), 0.0, None, Instant::now());
        assert_eq!(colour(&l, "1"), Some(HEART));
        assert_eq!(colour(&l, "6"), Some(HEART));
        let half = colour(&l, "7").unwrap();
        assert!(half != HEART && half != EMPTY_HEART); // half a heart
        assert_eq!(colour(&l, "8"), Some(EMPTY_HEART));
        assert_eq!(colour(&l, "0"), Some(EMPTY_HEART)); // the 10th container
        assert_eq!(colour(&l, "Q"), None); // no 11th container: the profile shows
        assert_eq!(colour(&l, "A"), Some(MAGIC)); // half of a 48 meter
        assert_eq!(colour(&l, "Quote"), Some(EMPTY_MAGIC));
        assert_eq!(colour(&l, "Z"), Some(RUPEE)); // 150 of 200
        assert_eq!(colour(&l, "Slash"), Some(EMPTY_RUPEE));
        // 20 hearts use both rows; a full wallet turns green; no magic hides the meter
        let big = parse(&block(320, 320, 0, 0, 99)).unwrap();
        let l = render(Some(&big), 0.0, None, Instant::now());
        assert_eq!(colour(&l, "P"), Some(HEART));
        assert_eq!(colour(&l, "Z"), Some(RUPEE_FULL));
        assert_eq!(colour(&l, "A"), None);
        assert_eq!(wallet_for(0), 99);
        assert_eq!(wallet_for(201), 500);
        // falling: everything pulses red; no save: nothing
        let dead = parse(&block(0, 48, 0, 0, 0)).unwrap();
        assert_eq!(render(Some(&dead), 0.0, None, Instant::now()).len(), crate::protocol::layout().len());
        assert!(render(None, 0.0, None, Instant::now()).is_empty());
    }

    #[test]
    fn finds_the_game_in_a_folder_and_checks_it_can_run() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("kk-soh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("readme.txt"), "x").unwrap();
        let game = dir.join("SoH-Ackbar-Linux.AppImage");
        std::fs::write(&game, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&game, std::fs::Permissions::from_mode(0o644)).unwrap();
        let e = resolve_game(&dir.to_string_lossy()).unwrap_err();
        assert!(e.contains("isn't allowed to run") && e.contains("chmod +x"), "{}", e);
        std::fs::set_permissions(&game, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(resolve_game(&format!("{}/", dir.display())).unwrap(), game); // the folder, as typed
        assert_eq!(resolve_game(&game.to_string_lossy()).unwrap(), game); // or the file
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(resolve_game(&empty.to_string_lossy()).unwrap_err().contains("no Ship of Harkinian"));
        assert!(resolve_game("/no/such/file").unwrap_err().contains("doesn't exist"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_a_save_context_in_memory() {
        // a fake gSaveContext in our own memory, found the same way as in the game
        let mut fake = vec![0u8; 4096];
        fake[100..100 + 6].copy_from_slice(b"ZELDAZ"); // a decoy with junk around it
        let real = block(48, 48, 0, 0, 10);
        fake[2000..2000 + BLOCK].copy_from_slice(&real);
        let m = Mem::open(std::process::id() as i32).unwrap();
        let start = fake.as_ptr() as u64;
        let regions = [procmem::Region { start, end: start + fake.len() as u64 }];
        let hits: Vec<u64> = m.scan(&regions, b"ZELDAZ").into_iter()
            .filter(|h| {
                let mut b = [0u8; BLOCK];
                m.read(h - MARKER_AT, &mut b).is_ok() && parse(&b).is_some()
            }).collect();
        assert_eq!(hits, vec![start + 2000 + 0x1C]);
        std::hint::black_box(&fake);
    }
}
