//! Resident Evil 4 (2005, the Steam release, bio4.exe under Proton): Leon's and Ashley's health on
//! the keyboard, read from the running game's memory. Nothing is written to the game.
//!
//! The game keeps its state in one big struct (GLOBAL_WK, "pG"). Its address is in a pointer that
//! the game's own code loads, so we find that code by its bytes (the same patterns re4_tweaks uses,
//! which hold across the Steam versions) and read the pointer out of the instruction. No fixed
//! addresses, so a game update that moves things around doesn't need a new KludgeKit.

use crate::overlay::Entry;
use crate::procmem::{self, Error, Mem, Region};
use crate::spire::{add_flash, Flash};
use std::io::Write;
use std::time::{Duration, Instant};

pub const SOURCE: &str = "Resident Evil 4";
pub const PROGRAM: &str = "bio4.exe";

/// `mov eax, [pG]` … (re4_tweaks: "Grab pointer to pG"); the pointer's address is at +1.
const PG_CODE: &str = "A1 ?? ?? ?? ?? B9 FF FF FF 7F 21 48 ?? A1";
/// `mov eax, [pPL]` …: the player object, null outside play (title, menus); address at +1.
const PL_CODE: &str = "A1 ?? ?? ?? ?? D8 CC D8 C9 D8 CA D9 5D ?? D9 45 ??";
/// … `mov edx, [pAS]`: Ashley's object, null when she isn't with you; address at +6.
const AS_CODE: &str = "A8 02 74 16 8B 15";

/// Where the read starts inside GLOBAL_WK, and how much.
const READ_AT: u64 = 0x4FA0;
const READ_LEN: usize = 0x30;

pub fn pattern(s: &str) -> Vec<Option<u8>> {
    s.split_whitespace().map(|b| u8::from_str_radix(b, 16).ok()).collect()
}

/// Every offset in `buf` where `pat` matches (None = any byte).
pub fn matches(buf: &[u8], pat: &[Option<u8>]) -> Vec<usize> {
    if pat.is_empty() || buf.len() < pat.len() {
        return Vec::new();
    }
    let first = pat[0];
    (0..=buf.len() - pat.len())
        .filter(|&i| first.map(|f| buf[i] == f).unwrap_or(true)
            && pat.iter().zip(&buf[i..]).all(|(p, b)| p.map(|p| p == *b).unwrap_or(true)))
        .collect()
}

fn scan(mem: &Mem, regions: &[Region], pat: &[Option<u8>]) -> Vec<u64> {
    const CHUNK: u64 = 4 << 20;
    let mut hits = Vec::new();
    for r in regions {
        let mut at = r.start;
        while at < r.end {
            let len = CHUNK.min(r.end - at);
            let extra = (pat.len() as u64 - 1).min(r.end - at - len);
            let mut buf = vec![0u8; (len + extra) as usize];
            if mem.read(at, &mut buf).is_ok() {
                hits.extend(matches(&buf, pat).into_iter().filter(|&i| (i as u64) < len).map(|i| at + i as u64));
            }
            at += len;
        }
    }
    hits
}

/// SizeOfImage from a PE header (the first page of bio4.exe), if it is one.
pub fn pe_image_size(h: &[u8]) -> Option<u64> {
    if h.len() < 0x40 || &h[..2] != b"MZ" {
        return None;
    }
    let pe = u32::from_le_bytes(h[0x3C..0x40].try_into().ok()?) as usize;
    let at = pe + 24 + 56; // signature + file header, then SizeOfImage in the optional header
    if h.len() < at + 4 || &h[pe..pe + 4] != b"PE\0\0" {
        return None;
    }
    let size = u32::from_le_bytes(h[at..at + 4].try_into().ok()?) as u64;
    (size > 0 && size <= 0x1000_0000).then_some(size)
}

/// The game's code. Wine maps only part of bio4.exe from the file (its header) and loads the rest
/// into plain memory, so this is every readable mapping inside the program's image, from where
/// its header is mapped to the size the header gives. Without a header: the mappings of
/// bio4.exe, or executable anonymous memory in the 32-bit range.
pub fn code_regions(pid: i32) -> Result<Vec<Region>, Error> {
    let maps = procmem::mappings(pid)?;
    let own: Vec<Region> = maps.iter()
        .filter(|(_, perms, path)| perms.starts_with('r') && path.to_lowercase().ends_with(PROGRAM))
        .map(|(r, _, _)| *r).collect();
    if let Ok(mem) = Mem::open(pid) {
        for r in &own {
            let mut h = [0u8; 0x400];
            if mem.read(r.start, &mut h).is_err() {
                continue;
            }
            if let Some(size) = pe_image_size(&h) {
                let (lo, hi) = (r.start, r.start + size);
                return Ok(maps.iter()
                    .filter(|(m, perms, _)| perms.starts_with('r') && m.end > lo && m.start < hi)
                    .map(|(m, _, _)| Region { start: m.start.max(lo), end: m.end.min(hi) })
                    .collect());
            }
        }
    }
    if !own.is_empty() {
        return Ok(own);
    }
    Ok(maps.iter()
        .filter(|(r, perms, path)| perms.starts_with('r') && perms.contains('x') && path.is_empty() && r.end <= 0x1_0000_0000)
        .map(|(r, _, _)| *r).collect())
}

/// Addresses of the game's pointer variables.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointers {
    pub global: u64,
    pub player: Option<u64>,
    pub ashley: Option<u64>,
}

fn u32_at(mem: &Mem, addr: u64) -> Result<u32, Error> {
    let mut b = [0u8; 4];
    mem.read(addr, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

/// The pointer a unique code match refers to (the 4 bytes at `at` inside it).
fn pointer_in(mem: &Mem, regions: &[Region], code: &str, at: u64) -> Result<Option<u64>, Error> {
    let hits = scan(mem, regions, &pattern(code));
    if hits.len() != 1 {
        return Ok(None); // missing or ambiguous: don't guess
    }
    let p = u32_at(mem, hits[0] + at)? as u64;
    Ok((p >= 0x10000).then_some(p))
}

pub fn locate(mem: &Mem) -> Result<Option<Pointers>, Error> {
    let regions = code_regions(mem.pid)?;
    let Some(global) = pointer_in(mem, &regions, PG_CODE, 1)? else { return Ok(None) };
    Ok(Some(Pointers {
        global,
        player: pointer_in(mem, &regions, PL_CODE, 1)?,
        ashley: pointer_in(mem, &regions, AS_CODE, 6)?,
    }))
}

#[derive(Clone, Debug, PartialEq)]
pub struct State {
    pub hp: i16,
    pub hp_max: i16,
    /// Ashley's health, when she's with you.
    pub ashley: Option<(i16, i16)>,
    /// 0 Leon, 1 Ashley, 2 Ada, 3 HUNK, 4 Krauser, 5 Wesker, 6 Leon with Ashley
    pub character: u8,
    pub pesetas: i32,
}

/// GLOBAL_WK bytes from READ_AT: pesetas +0x08, player health +0x14/+0x16, Ashley's +0x18/+0x1A,
/// character +0x28.
pub fn parse(b: &[u8], ashley_here: bool) -> Option<State> {
    if b.len() < READ_LEN {
        return None;
    }
    let i16_at = |o: usize| i16::from_le_bytes([b[o], b[o + 1]]);
    let (hp, hp_max, sub, sub_max) = (i16_at(0x14), i16_at(0x16), i16_at(0x18), i16_at(0x1A));
    let character = b[0x28];
    let pesetas = i32::from_le_bytes([b[8], b[9], b[10], b[11]]);
    let sane = (1..=20000).contains(&hp_max) && (0..=hp_max).contains(&hp) && character <= 6 && pesetas >= 0;
    if !sane {
        return None;
    }
    let ashley = (ashley_here && (1..=20000).contains(&sub_max) && (0..=sub_max).contains(&sub) && matches!(character, 0 | 6))
        .then_some((sub, sub_max));
    Some(State { hp, hp_max, ashley, character, pesetas })
}

/// An object pointer that points at a live object (its first word is a vtable address).
fn live(mem: &Mem, var: Option<u64>) -> Result<Option<bool>, Error> {
    let Some(var) = var else { return Ok(None) };
    let obj = u32_at(mem, var)? as u64;
    if obj == 0 {
        return Ok(Some(false));
    }
    Ok(Some(u32_at(mem, obj).map(|v| v >= 0x10000).unwrap_or(false)))
}

/// The current state, or None outside play (title screen, menus, loading).
pub fn read(mem: &Mem, p: &Pointers) -> Result<Option<State>, Error> {
    if live(mem, p.player)? == Some(false) {
        return Ok(None);
    }
    let g = u32_at(mem, p.global)? as u64;
    if g < 0x10000 {
        return Ok(None);
    }
    let mut b = [0u8; READ_LEN];
    if mem.read(g + READ_AT, &mut b).is_err() {
        return Ok(None);
    }
    let ashley = live(mem, p.ashley)?.unwrap_or(false);
    Ok(parse(&b, ashley))
}

const FINE: [u8; 3] = [0, 220, 60];
const CAUTION: [u8; 3] = [255, 150, 0];
const DANGER: [u8; 3] = [230, 0, 0];

/// The game's health colours: green above half, orange down to a quarter, red below.
pub fn condition(hp: i16, max: i16) -> [u8; 3] {
    let f = hp as f32 / max.max(1) as f32;
    if f > 0.5 { FINE } else if f > 0.25 { CAUTION } else { DANGER }
}

pub fn character_colour(c: u8) -> [u8; 3] {
    match c {
        1 => [255, 120, 20],  // Ashley
        2 => [220, 0, 50],    // Ada
        3 => [110, 130, 110], // HUNK
        4 => [150, 130, 40],  // Krauser
        5 => [255, 200, 40],  // Wesker
        _ => [60, 120, 255],  // Leon
    }
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

fn dim(c: [u8; 3]) -> [u8; 3] {
    mix([0, 0, 0], c, 0.15)
}

/// `fell`: health went from above zero to zero while watched.
pub fn render(s: Option<&State>, t: f32, flash: Option<Flash>, now: Instant, fell: bool) -> Vec<Entry> {
    let Some(s) = s else { return Vec::new() };
    if s.hp == 0 && !fell {
        return Vec::new();
    }
    let mut out: Vec<Entry> = Vec::new();
    let mut put = |id: &str, c: [u8; 3], a: f32| {
        if let Some(k) = crate::protocol::key_by_id(id) {
            out.push((k.led, c, a));
        }
    };
    let pulse = |speed: f32| 0.5 + 0.5 * (t * speed).sin();
    if s.hp == 0 {
        for k in crate::protocol::layout() {
            put(k.id, [200, 0, 0], 0.3 + 0.5 * pulse(2.0)); // YOU ARE DEAD
        }
        return out;
    }
    let mut bar = |ids: &[&str], hp: i16, max: i16| {
        let c = condition(hp, max);
        let danger = c == DANGER;
        let lit = (hp as f32 / max as f32).clamp(0.0, 1.0) * ids.len() as f32;
        for (i, id) in ids.iter().enumerate() {
            let fill = (lit - i as f32).clamp(0.0, 1.0);
            let mut k = mix(dim(c), c, fill);
            if danger && fill > 0.0 {
                k = mix(dim(c), k, 0.3 + 0.7 * pulse(6.0));
            }
            put(id, k, 1.0);
        }
        c
    };
    let c = bar(&["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"], s.hp, s.hp_max);
    if let Some((hp, max)) = s.ashley {
        bar(&["Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P"], hp, max);
    }
    put("Space", c, 0.95);
    let who = character_colour(s.character);
    for id in ["Esc", "Minus", "Equal", "Backspace"] {
        put(id, who, 0.95);
    }
    add_flash(&mut out, flash, now);
    out
}

fn status(msg: &str) {
    eprintln!("kludgekit re4: {}", msg);
    let path = crate::store::config_dir().join("re4.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", msg);
    }
}

const PERMISSION: &str = "Resident Evil 4 is running, but KludgeKit isn't allowed to read it. Settings \u{2192} Game data \u{2192} \
    Allow KludgeKit to read games (once), then it works however you start the game.";

/// Runs in the helper: finds the game whenever it runs (Steam, a shortcut, a terminal) and shows it.
pub fn watch_in_helper() {
    let mut said = false;
    loop {
        std::thread::sleep(Duration::from_secs(2));
        let Some((pid, _)) = procmem::find(PROGRAM).into_iter().next() else { continue };
        let Ok(mem) = Mem::open(pid) else {
            if !said {
                status(PERMISSION);
                said = true;
            }
            continue;
        };
        said = false;
        status(&format!("reading the running game (pid {})", pid));
        follow(mem);
        status("the game closed");
    }
}

/// `kludgekit re4 watch`: the same in the foreground.
pub fn watch() -> i32 {
    loop {
        match procmem::find(PROGRAM).into_iter().next() {
            None => {
                eprintln!("waiting for {} (start Resident Evil 4)\u{2026}", PROGRAM);
                std::thread::sleep(Duration::from_secs(2));
            }
            Some((pid, _)) => match Mem::open(pid) {
                Ok(mem) => {
                    eprintln!("reading {} (pid {})", PROGRAM, pid);
                    follow(mem);
                    return 0;
                }
                Err(_) => {
                    eprintln!("{}", PERMISSION);
                    return 1;
                }
            },
        }
    }
}

fn follow(mem: Mem) {
    let sender = crate::overlay::Sender::new(SOURCE);
    let start = Instant::now();
    let mut ptrs: Option<Pointers> = None;
    let mut next_look = Instant::now();
    let mut said_missing = false;
    let mut last: Option<State> = None;
    let mut flash: Option<Flash> = None;
    let mut sent: Option<(Vec<Entry>, Instant)> = None;
    let mut alive = false;
    loop {
        let now = Instant::now();
        if ptrs.is_none() && now >= next_look {
            next_look = now + Duration::from_secs(2);
            match locate(&mem) {
                Ok(Some(p)) => {
                    status(&format!("found the game's data (pointer at {:#x})", p.global));
                    ptrs = Some(p);
                }
                Ok(None) => {
                    if !said_missing && start.elapsed() > Duration::from_secs(30) {
                        status("couldn't find the game's data in bio4.exe: run `kludgekit re4 doctor` and send the output");
                        said_missing = true;
                    }
                }
                Err(Error::Gone) => break,
                Err(_) => {}
            }
        }
        let mut state = None;
        if let Some(p) = &ptrs {
            match read(&mem, p) {
                Ok(s) => state = s,
                Err(Error::Gone) => break,
                Err(_) => {}
            }
        }
        if let (Some(s), Some(prev)) = (&state, &last) {
            if s.hp_max == prev.hp_max && s.hp != prev.hp {
                flash = Some(Flash(if s.hp < prev.hp { [255, 0, 0] } else { [0, 255, 80] }, now));
            }
        }
        match &state {
            Some(s) if s.hp > 0 => alive = true,
            None => alive = false,
            _ => {}
        }
        let fell = alive && state.as_ref().map(|s| s.hp == 0).unwrap_or(false);
        last = state.clone();
        let layer = render(state.as_ref(), start.elapsed().as_secs_f32(), flash, now, fell);
        let changed = sent.as_ref().map(|(l, _)| l != &layer).unwrap_or(true);
        let stale = sent.as_ref().map(|(_, t)| t.elapsed() > Duration::from_millis(500)).unwrap_or(true);
        if (changed || stale) && (!layer.is_empty() || sent.as_ref().map(|(l, _)| !l.is_empty()).unwrap_or(false)) {
            sender.send(&layer);
            sent = Some((layer, now));
        }
        std::thread::sleep(Duration::from_millis(33));
    }
    if sent.map(|(l, _)| !l.is_empty()).unwrap_or(false) {
        sender.send(&[]); // clear what we showed
    }
    eprintln!("Resident Evil 4: the game closed");
}

pub fn doctor() -> i32 {
    println!("KludgeKit {} (commit {}) - Resident Evil 4 check", env!("CARGO_PKG_VERSION"), env!("KLUDGEKIT_COMMIT"));
    let scope = std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope").map(|s| s.trim().to_string()).unwrap_or("(none)".into());
    println!("ptrace_scope: {}   KludgeKit allowed to read games: {}", scope, if crate::perm::game_read_allowed() { "yes" } else { "no" });
    let helper = std::net::UdpSocket::bind(("127.0.0.1", crate::overlay::PORT)).is_err();
    println!("helper listening for game data: {}", if helper { "yes" } else { "NO - start the helper (kludgekit service)" });
    let found = procmem::find(PROGRAM);
    if found.is_empty() {
        let mut near = Vec::new();
        if let Ok(dir) = std::fs::read_dir("/proc") {
            for e in dir.flatten() {
                let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else { continue };
                let names = procmem::names_of(pid);
                if names.iter().any(|n| n.contains("bio4") || n.contains("re4")) {
                    near.push(format!("{} {:?}", pid, names));
                }
            }
        }
        println!("No {} process is running. Start the game and load a save, then run this again.", PROGRAM);
        for n in near {
            println!("  similar: {}", n);
        }
        return 1;
    }
    for (pid, _) in found {
        println!("\n{} (pid {}): {:?}", PROGRAM, pid, procmem::names_of(pid));
        let mem = match Mem::open(pid) {
            Ok(m) => {
                println!("  reading allowed: yes");
                m
            }
            Err(Error::Permission) => {
                println!("  reading allowed: NO\n  {}", PERMISSION);
                continue;
            }
            Err(e) => {
                println!("  reading allowed: error {:?}", e);
                continue;
            }
        };
        let regions = code_regions(pid).unwrap_or_default();
        let size: u64 = regions.iter().map(|r| r.end - r.start).sum();
        let named = procmem::mappings(pid).unwrap_or_default().iter().any(|(_, _, p)| p.to_lowercase().ends_with(PROGRAM));
        println!("  game code: {} regions, {} KB ({})", regions.len(), size / 1024,
            if named { "bio4.exe's image" } else { "anonymous memory" });
        for r in regions.iter().take(12) {
            let m = procmem::mappings(pid).unwrap_or_default();
            let what = m.iter().find(|(x, _, _)| x.start <= r.start && r.start < x.end).map(|(_, p, path)| format!("{} {}", p, path)).unwrap_or_default();
            println!("    {:#x}-{:#x} {}", r.start, r.end, what);
        }
        for (name, code) in [("game data", PG_CODE), ("player", PL_CODE), ("Ashley", AS_CODE)] {
            let hits = scan(&mem, &regions, &pattern(code));
            println!("  {} code: {} match(es) {:x?}", name, hits.len(), hits.iter().take(4).collect::<Vec<_>>());
        }
        match locate(&mem) {
            Ok(Some(p)) => {
                println!("  pointers: game data {:#x}, player {:?}, Ashley {:?}", p.global, p.player.map(|x| format!("{:#x}", x)),
                    p.ashley.map(|x| format!("{:#x}", x)));
                println!("  in play: {:?}   Ashley with you: {:?}", live(&mem, p.player), live(&mem, p.ashley));
                if let Ok(g) = u32_at(&mem, p.global) {
                    let mut b = [0u8; READ_LEN];
                    if mem.read(g as u64 + READ_AT, &mut b).is_ok() {
                        let hex: Vec<String> = b.iter().map(|x| format!("{:02x}", x)).collect();
                        println!("  data at {:#x}: {}", g as u64 + READ_AT, hex.join(""));
                    }
                }
                match read(&mem, &p) {
                    Ok(Some(s)) => println!("  reads: health {}/{}, Ashley {:?}, character {}, {} pesetas - the keys should show it",
                        s.hp, s.hp_max, s.ashley, s.character, s.pesetas),
                    Ok(None) => println!("  reads: nothing (not in play? load a save and stand in the game)"),
                    Err(e) => println!("  read failed: {:?}", e),
                }
            }
            Ok(None) => println!("  the game's data pointer wasn't found (the version may differ: send this output)"),
            Err(e) => println!("  search failed: {:?}", e),
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(hp: i16, max: i16, sub: i16, sub_max: i16, who: u8) -> [u8; READ_LEN] {
        let mut b = [0u8; READ_LEN];
        b[8..12].copy_from_slice(&12345i32.to_le_bytes());
        b[0x14..0x16].copy_from_slice(&hp.to_le_bytes());
        b[0x16..0x18].copy_from_slice(&max.to_le_bytes());
        b[0x18..0x1A].copy_from_slice(&sub.to_le_bytes());
        b[0x1A..0x1C].copy_from_slice(&sub_max.to_le_bytes());
        b[0x28] = who;
        b
    }

    #[test]
    fn pe_header_size() {
        let mut h = vec![0u8; 0x400];
        h[..2].copy_from_slice(b"MZ");
        h[0x3C..0x40].copy_from_slice(&0x100u32.to_le_bytes());
        h[0x100..0x104].copy_from_slice(b"PE\0\0");
        h[0x100 + 80..0x100 + 84].copy_from_slice(&0x0123_4000u32.to_le_bytes());
        assert_eq!(pe_image_size(&h), Some(0x0123_4000));
        h[0x100] = b'X';
        assert_eq!(pe_image_size(&h), None);
        assert_eq!(pe_image_size(b"\x7fELF"), None);
    }

    #[test]
    fn masked_patterns() {
        let p = pattern(PG_CODE);
        assert_eq!(p.len(), 14);
        let mut code = vec![0x90u8; 8];
        code.extend([0xA1, 0x10, 0x20, 0x30, 0x00, 0xB9, 0xFF, 0xFF, 0xFF, 0x7F, 0x21, 0x48, 0x08, 0xA1, 0x90]);
        assert_eq!(matches(&code, &p), vec![8]);
        code[13] = 0x00; // the 7F of the constant changed
        assert!(matches(&code, &p).is_empty());
    }

    #[test]
    fn reads_health_and_ashley() {
        let s = parse(&block(600, 1200, 300, 800, 0), true).unwrap();
        assert_eq!((s.hp, s.hp_max, s.ashley, s.pesetas), (600, 1200, Some((300, 800)), 12345));
        assert_eq!(parse(&block(600, 1200, 300, 800, 0), false).unwrap().ashley, None);
        assert_eq!(parse(&block(600, 1200, 300, 800, 2), true).unwrap().ashley, None); // Ada: no Ashley
        assert!(parse(&block(1300, 1200, 0, 0, 0), true).is_none());
        assert!(parse(&block(10, 0, 0, 0, 0), true).is_none());
        assert!(parse(&block(10, 100, 0, 0, 9), true).is_none());
    }

    #[test]
    fn health_colours_and_keys() {
        assert_eq!(condition(1200, 1200), FINE);
        assert_eq!(condition(500, 1200), CAUTION);
        assert_eq!(condition(250, 1200), DANGER);
        let now = Instant::now();
        let s = parse(&block(700, 1200, 800, 800, 6), true).unwrap();
        let l = render(Some(&s), 0.0, None, now, false);
        let at = |id: &str| l.iter().rev().find(|e| Some(e.0) == crate::protocol::key_by_id(id).map(|k| k.led)).map(|e| e.1);
        assert_eq!(at("1"), Some(FINE));
        assert_eq!(at("0"), Some(dim(FINE))); // the bar is under 60% lit
        assert_eq!(at("P"), Some(FINE)); // Ashley full
        assert_eq!(at("Esc"), Some(character_colour(0)));
        // zero health only counts once it was seen dropping
        let dead = parse(&block(0, 1200, 0, 800, 0), true).unwrap();
        assert!(render(Some(&dead), 0.0, None, now, false).is_empty());
        assert_eq!(render(Some(&dead), 0.0, None, now, true).len(), crate::protocol::layout().len());
    }

    #[test]
    fn finds_the_pointers_in_code() {
        // a fake "bio4.exe" code page in our own memory, with the three instructions
        static mut G: u32 = 0;
        let mut code = vec![0xCCu8; 256];
        let g_addr = std::ptr::addr_of!(G) as u64;
        let fits = g_addr < 0x1_0000_0000;
        let g32 = (g_addr as u32).to_le_bytes();
        code[16..30].copy_from_slice(&[0xA1, g32[0], g32[1], g32[2], g32[3], 0xB9, 0xFF, 0xFF, 0xFF, 0x7F, 0x21, 0x48, 0x08, 0xA1]);
        let mem = Mem::open(std::process::id() as i32).unwrap();
        let r = Region { start: code.as_ptr() as u64, end: code.as_ptr() as u64 + code.len() as u64 };
        let hits = scan(&mem, &[r], &pattern(PG_CODE));
        assert_eq!(hits, vec![r.start + 16]);
        if fits {
            assert_eq!(pointer_in(&mem, &[r], PG_CODE, 1).unwrap(), Some(g_addr));
        }
        assert_eq!(pointer_in(&mem, &[r], PL_CODE, 1).unwrap(), None);
    }
}
