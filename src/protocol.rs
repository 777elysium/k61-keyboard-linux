//! What the RK61 (0c45:8016) expects: lighting and key-mapping "sections". See docs/PROTOCOL.md.
//! This module only builds bytes; nothing here touches the device.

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
        "custom" | "off" => Some(MODE_PER_KEY),
        _ => MODES.iter().position(|m| m.0 == name).map(|i| i as u8 + 1),
    }
}

pub fn mode_label(name: &str) -> String {
    match name {
        "custom" => "Per-key colours".into(),
        "off" => "Off".into(),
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

/// One physical key on the RK61.
pub struct Key {
    pub id: &'static str,     // stable name used in profile files
    pub label: &'static str,  // what's printed on the keycap
    pub code: Option<u8>,     // key code in RK's software (None = Fn, which can't be remapped)
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub pos: Option<u8>,      // position in the key-mapping table
    pub led: u8,              // position in the per-key colour table
}

const fn k(id: &'static str, label: &'static str, code: u8, x: u16, y: u16, w: u16, pos: u8) -> Key {
    Key { id, label, code: Some(code), x, y, w, h: 40, pos: Some(pos), led: pos }
}

/// RK61 layout from RK's software (coordinates in a 632 × 210 box).
pub const LAYOUT: [Key; 61] = [
    k("Esc", "Esc", 0x35, 0, 0, 40, 19), k("1", "1", 0x1E, 42, 0, 40, 20), k("2", "2", 0x1F, 85, 0, 40, 21),
    k("3", "3", 0x20, 127, 0, 40, 22), k("4", "4", 0x21, 170, 0, 40, 23), k("5", "5", 0x22, 212, 0, 40, 24),
    k("6", "6", 0x23, 254, 0, 40, 25), k("7", "7", 0x24, 296, 0, 40, 26), k("8", "8", 0x25, 339, 0, 40, 27),
    k("9", "9", 0x26, 381, 0, 40, 28), k("0", "0", 0x27, 423, 0, 40, 29), k("Minus", "-", 0x2D, 466, 0, 40, 30),
    k("Equal", "=", 0x2E, 510, 0, 40, 31), k("Backspace", "Backspace", 0x2A, 552, 0, 80, 103),
    k("Tab", "Tab", 0x2B, 0, 43, 62, 37), k("Q", "Q", 0x14, 64, 43, 40, 38), k("W", "W", 0x1A, 107, 43, 40, 39),
    k("E", "E", 0x08, 149, 43, 40, 40), k("R", "R", 0x15, 191, 43, 40, 41), k("T", "T", 0x17, 233, 43, 40, 42),
    k("Y", "Y", 0x1C, 276, 43, 40, 43), k("U", "U", 0x18, 318, 43, 40, 44), k("I", "I", 0x0C, 361, 43, 40, 45),
    k("O", "O", 0x12, 403, 43, 40, 46), k("P", "P", 0x13, 446, 43, 40, 47), k("LBracket", "[", 0x2F, 488, 43, 40, 48),
    k("RBracket", "]", 0x30, 531, 43, 40, 49), k("Backslash", "\\", 0x31, 572, 43, 60, 67),
    k("Caps", "Caps", 0x39, 0, 86, 74, 55), k("A", "A", 0x04, 76, 86, 40, 56), k("S", "S", 0x16, 118, 86, 40, 57),
    k("D", "D", 0x07, 160, 86, 40, 58), k("F", "F", 0x09, 202, 86, 40, 59), k("G", "G", 0x0A, 246, 86, 40, 60),
    k("H", "H", 0x0B, 288, 86, 40, 61), k("J", "J", 0x0D, 330, 86, 40, 62), k("K", "K", 0x0E, 372, 86, 40, 63),
    k("L", "L", 0x0F, 414, 86, 40, 64), k("Semicolon", ";", 0x33, 456, 86, 40, 65), k("Quote", "'", 0x34, 498, 86, 40, 66),
    k("Enter", "Enter", 0x28, 540, 86, 92, 85),
    k("LShift", "Shift", 0xE1, 0, 128, 94, 73), k("Z", "Z", 0x1D, 96, 128, 40, 74), k("X", "X", 0x1B, 138, 128, 40, 75),
    k("C", "C", 0x06, 180, 128, 40, 76), k("V", "V", 0x19, 222, 128, 40, 77), k("B", "B", 0x05, 265, 128, 40, 78),
    k("N", "N", 0x11, 308, 128, 40, 79), k("M", "M", 0x10, 350, 128, 40, 80), k("Comma", ",", 0x36, 393, 128, 40, 81),
    k("Period", ".", 0x37, 435, 128, 40, 82), k("Slash", "/", 0x38, 477, 128, 40, 83),
    k("RShift", "Shift", 0xE5, 520, 128, 112, 84),
    k("LCtrl", "Ctrl", 0xE0, 0, 170, 52, 91), k("Win", "Win", 0xE3, 54, 170, 52, 92), k("LAlt", "Alt", 0xE2, 108, 170, 52, 93),
    k("Space", "Space", 0x2C, 162, 170, 262, 94), k("RAlt", "Alt", 0xE6, 426, 170, 50, 95),
    Key { id: "Menu", label: "Menu", code: Some(0x65), x: 478, y: 170, w: 50, h: 40, pos: Some(97), led: 96 },
    Key { id: "RCtrl", label: "Ctrl", code: Some(0xE4), x: 530, y: 170, w: 50, h: 40, pos: Some(98), led: 97 },
    Key { id: "Fn", label: "Fn", code: None, x: 582, y: 170, w: 50, h: 40, pos: None, led: 98 },
];

pub fn key_by_id(id: &str) -> Option<&'static Key> {
    LAYOUT.iter().find(|k| k.id.eq_ignore_ascii_case(id))
}

pub fn key_by_code(code: u8) -> Option<&'static Key> {
    LAYOUT.iter().find(|k| k.code == Some(code))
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

pub fn target_record(name: &str) -> Option<[u8; 4]> {
    targets().into_iter().find(|t| t.0 == name).map(|t| t.2)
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
