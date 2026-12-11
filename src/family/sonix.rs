//! The Sonix-chip RK61 (USB 0c45:8016): lighting and key-mapping "sections", and how they're
//! written. See docs/PROTOCOL.md. The byte builders don't touch the device; the `impl Keyboard`
//! block at the end is the only code here that sends anything.

use crate::device::{device_lock, hex, Keyboard};
use std::thread::sleep;
use std::time::Duration;

pub const VID: u16 = 0x0C45;
pub const PID: u16 = 0x8016;

pub const SEC_KEYMAP: u8 = 0x11;
pub const SEC_LIGHT: u8 = 0x13;
/// Per-key colour frame that RK's software streams every 30 ms for animated custom lighting.
pub const SEC_FRAME: u8 = 0x20;
pub const FRAME_PAGES: usize = 8;
pub const KEYMAP_PAGES: usize = 10;
pub const LIGHT_PAGES: usize = 18;
pub const LED_COUNT: usize = 144;
/// Effect 20 shows the per-key colour table; with every key black it's "lights off".
pub const MODE_PER_KEY: u8 = 20;

/// Built-in effects in the keyboard's order (ID = index + 1): (name, uses colour, uses direction).
pub const MODES: [(&str, bool, bool); 19] = [
    ("static", true, false),
    ("single-on", true, false),
    ("single-off", true, false),
    ("glittering", true, false),
    ("falling", true, false),
    ("colourful", false, false),
    ("breath", true, false),
    ("spectrum", false, false),
    ("outward", true, false),
    ("scrolling", false, true),
    ("rolling", false, true),
    ("rotating", false, true),
    ("explode", true, false),
    ("launch", true, false),
    ("ripples", true, false),
    ("flowing", false, true),
    ("pulsating", false, false),
    ("tilt", false, true),
    ("shuttle", false, true),
];

/// Effect names the app accepts: the built-ins, plus "custom" (per-key colours) and "off".
pub fn mode_id(name: &str) -> Option<u8> {
    match name {
        // Software effects run in KludgeKit's helper; the keyboard itself shows the per-key
        // colours underneath (and keeps them when the helper isn't running).
        "custom" | "off" | "fire" | "audio" | "openrgb" | "network" => Some(MODE_PER_KEY),
        _ => MODES.iter().position(|m| m.0 == name).map(|i| i as u8 + 1),
    }
}

pub fn mode_label(name: &str) -> String {
    match name {
        "custom" => "Per-key colours".into(),
        "off" => "Off".into(),
        "fire" => "Fire".into(),
        "audio" => "Audio meter".into(),
        "openrgb" => "OpenRGB".into(),
        "network" => "Network (DDP / E1.31)".into(),
        n => {
            let s = n.replace('-', " ");
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    pub mode: u8,
    pub rgb: [u8; 3],
    pub random: bool,
    pub brightness: u8,
    pub speed: u8,
    pub direction: u8,
}

fn record(mode: u8, rgb: [u8; 3], random: bool, bright: u8, speed: u8, dir: u8) -> [u8; 16] {
    let mut r = [0u8; 16];
    r[0] = mode;
    r[1..4].copy_from_slice(&rgb);
    r[8] = if random { 1 } else { 0 }; // 1 = random colours, 0 = the colour above
    r[9] = bright;
    r[10] = speed;
    r[11] = dir;
    r[14] = 0xAA;
    r[15] = 0x55;
    r
}

/// 1152 bytes: 20 effect presets, the per-key colour table, then the active effect.
/// `per_key` = (LED position, colour) for effect 20; keys not listed are black.
pub fn build_light_section(l: &Light, per_key: &[(u8, [u8; 3])]) -> Vec<u8> {
    let mut data = vec![0u8; 64 * LIGHT_PAGES];
    let chosen = record(l.mode, l.rgb, l.random, l.brightness, l.speed, l.direction);
    for i in 0..20usize {
        let m = i as u8 + 1;
        let s = 16 * i;
        if m == MODE_PER_KEY {
            data[s] = 0x80;
            data[s + 9] = if l.mode == MODE_PER_KEY { l.brightness } else { 15 };
            data[s + 14] = 0xAA;
            data[s + 15] = 0x55;
            let base = 0xD0 + 16 * i;
            for k in 0..LED_COUNT {
                data[base + 4 * k] = 0x80;
            }
            for (led, rgb) in per_key {
                let p = base + 4 * (*led as usize);
                if (*led as usize) < LED_COUNT {
                    data[p + 1..p + 4].copy_from_slice(rgb);
                }
            }
        } else if m == l.mode {
            data[s..s + 16].copy_from_slice(&chosen);
        } else {
            let dir = if m == 10 { 3 } else { 0 };
            data[s..s + 16].copy_from_slice(&record(m, [0xFF, 0xE1, 0x00], true, 15, 10, dir));
        }
    }
    let mut active = chosen;
    if l.mode == MODE_PER_KEY {
        active[0] = 0x80;
    }
    data[0x440..0x450].copy_from_slice(&active);
    data
}

/// 512-byte frame: one [LED position, R, G, B] entry per lit key, in any order.
pub fn build_frame(leds: &[(u8, [u8; 3])]) -> Vec<u8> {
    let mut data = vec![0u8; 64 * FRAME_PAGES];
    for (i, (led, rgb)) in leds.iter().take(128).enumerate() {
        data[4 * i] = *led;
        data[4 * i + 1..4 * i + 4].copy_from_slice(rgb);
    }
    data
}

/// Everything a key can do: (name, group, 4-byte record).
pub fn targets() -> Vec<(String, &'static str, [u8; 4])> {
    let mut t: Vec<(String, &'static str, [u8; 4])> = Vec::new();
    let mut key = |name: &str, code: u8| t.push((name.to_string(), "Keys", [2, 0, code, 0]));
    for (i, c) in "ABCDEFGHIJKLMNOPQRSTUVWXYZ".chars().enumerate() {
        key(&c.to_string(), 0x04 + i as u8);
    }
    for (i, c) in "1234567890".chars().enumerate() {
        key(&c.to_string(), 0x1E + i as u8);
    }
    for (n, v) in [("Enter", 0x28), ("Esc", 0x29), ("Backspace", 0x2A), ("Tab", 0x2B),
                   ("Space", 0x2C), ("-", 0x2D), ("=", 0x2E), ("[", 0x2F), ("]", 0x30),
                   ("\\", 0x31), (";", 0x33), ("'", 0x34), ("`", 0x35), (",", 0x36),
                   (".", 0x37), ("/", 0x38), ("Caps Lock", 0x39)] {
        key(n, v);
    }
    for i in 0..12u8 {
        key(&format!("F{}", i + 1), 0x3A + i);
    }
    for (n, v) in [("Print Screen", 0x46), ("Scroll Lock", 0x47), ("Pause", 0x48),
                   ("Insert", 0x49), ("Home", 0x4A), ("Page Up", 0x4B), ("Delete", 0x4C),
                   ("End", 0x4D), ("Page Down", 0x4E), ("Right", 0x4F), ("Left", 0x50),
                   ("Down", 0x51), ("Up", 0x52), ("Menu", 0x65)] {
        key(n, v);
    }
    for (i, n) in ["Left Ctrl", "Left Shift", "Left Alt", "Left Win", "Right Ctrl",
                   "Right Shift", "Right Alt", "Right Win"].iter().enumerate() {
        t.push((n.to_string(), "Modifiers", [2, 1 << i, 0, 0]));
    }
    for (n, v) in [("Play / Pause", 0xCD), ("Stop", 0xB7), ("Previous track", 0xB6),
                   ("Next track", 0xB5), ("Volume up", 0xE9), ("Volume down", 0xEA),
                   ("Mute", 0xE2)] {
        t.push((n.to_string(), "Media", [3, v, 0, 0]));
    }
    for (n, r) in [("Left click", [1, 1, 1, 0]), ("Right click", [1, 1, 2, 0]),
                   ("Middle click", [1, 1, 4, 0]), ("Scroll up", [1, 3, 1, 0]),
                   ("Scroll down", [1, 3, 0xFF, 0]), ("Mouse button 4", [1, 1, 8, 0]),
                   ("Mouse button 5", [1, 1, 0x10, 0])] {
        t.push((n.to_string(), "Mouse", r));
    }
    t.push(("Disabled".to_string(), "Other", [5, 3, 0, 0]));
    t
}

/// "Macro 1"–"Macro 7": the key sends a spare function key that the helper turns into a macro
/// (see macros.rs). Kept apart from `targets()` so the plain key targets stay exactly as they were.
pub fn macro_targets() -> Vec<(String, &'static str, [u8; 4])> {
    (1..=crate::macros::SLOTS).map(|s| {
        (format!("Macro {}", s), "Macros", [2, 0, crate::macros::TRIGGERS[s as usize - 1], 0])
    }).collect()
}

pub fn all_targets() -> Vec<(String, &'static str, [u8; 4])> {
    let mut t = targets();
    t.extend(macro_targets());
    t
}

pub fn target_record(name: &str) -> Option<[u8; 4]> {
    all_targets().into_iter().find(|t| t.0 == name).map(|t| t.2)
}

/// 640 bytes. `mapping` = (key-mapping position, 4-byte record). Keys not listed work normally.
pub fn build_keymap_section(mapping: &[(u8, [u8; 4])]) -> Vec<u8> {
    let mut data = vec![0u8; 64 * KEYMAP_PAGES];
    for (pos, rec) in mapping {
        let p = 4 * *pos as usize;
        if p + 4 <= 636 {
            data[p..p + 4].copy_from_slice(rec);
        }
    }
    data[638] = 0xAA;
    data[639] = 0x55;
    data
}

// ---------------------------------------------------------------- writing

impl Keyboard {
    /// Write one settings section: begin, choose the section, data pages, save, apply.
    pub fn write_section(&self, section: u8, data: &[u8], pages: usize) -> Result<Vec<u8>, String> {
        let _lock = device_lock();
        let mut status = vec![self.command(&[0x04, 0x18])?]; // begin
        let mut header = [0u8; 64];
        header[0] = 0x04;
        header[1] = section;
        header[8] = pages as u8;
        status.push(self.command(&header)?); // which section, how many pages
        for i in 0..pages {
            self.send(&data[64 * i..64 * (i + 1)])?;
            sleep(Duration::from_millis(4));
        }
        status.push(self.command(&[0x04, 0x02])?); // save
        status.push(self.command(&[0x04, 0xF0])?); // apply
        // RK's own software reads these replies but never acts on them, and some steps can
        // answer 0 even when the change works. Only give up if the keyboard never said OK.
        if !status.contains(&1) {
            return Err(format!(
                "The keyboard didn't respond (replies: {}). Run 'kludgekit debug' and share the output.",
                hex(&status)
            ));
        }
        if !self.is_dry_run() || self.is_simulated() {
            crate::store::mark_written();
            crate::device::record_written(section, data);
        }
        Ok(status)
    }

    pub fn set_lighting(&self, l: &Light, per_key: &[(u8, [u8; 3])]) -> Result<(), String> {
        self.write_section(SEC_LIGHT, &build_light_section(l, per_key), LIGHT_PAGES).map(|_| ())
    }

    /// Per-key colour frame (section 0x20), sent the way RK's software streams it:
    /// header, 8 pages, then 04 02. No "begin" and no "apply" step.
    pub fn send_frame(&self, leds: &[(u8, [u8; 3])]) -> Result<Vec<u8>, String> {
        self.send_frame_paced(leds, Duration::from_millis(4))
    }

    /// The same, with a chosen gap between data pages (reactive lighting streams faster).
    pub fn send_frame_paced(&self, leds: &[(u8, [u8; 3])], page_gap: Duration) -> Result<Vec<u8>, String> {
        let _lock = device_lock();
        let data = build_frame(leds);
        let mut header = [0u8; 64];
        header[0] = 0x04;
        header[1] = SEC_FRAME;
        header[8] = FRAME_PAGES as u8;
        let mut status = vec![self.command(&header)?];
        for i in 0..FRAME_PAGES {
            self.send(&data[64 * i..64 * (i + 1)])?;
            sleep(page_gap);
        }
        status.push(self.command(&[0x04, 0x02])?);
        Ok(status)
    }

    pub fn set_keymap(&self, mapping: &[(u8, [u8; 4])]) -> Result<(), String> {
        self.write_section(SEC_KEYMAP, &build_keymap_section(mapping), KEYMAP_PAGES).map(|_| ())
    }
}
