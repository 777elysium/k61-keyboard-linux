//! Reactive lighting: pressed keys flash a colour and fade back to their own colour.
//!
//! The helper watches the keyboard's key reports and, while anything is lit or fading, streams
//! per-key colour frames (family::sonix send_frame, section 0x20) to the keyboard. Frames show at
//! once and aren't stored in the keyboard's memory (checked on a real RK61: a frame is gone after
//! a replug), which is what makes streaming them safe. When everything has faded, one last frame
//! puts the profile's colours back and nothing more is sent until the next key press.
//!
//! Works over the profile's per-key colours, a static colour, or lights off. The built-in animated
//! effects run inside the keyboard, and frames would replace them, so reactive is off for those.

use crate::store::Profile;
use std::collections::HashMap;
use std::time::Duration;

pub const FADE_DEFAULT_MS: u32 = 250;
pub const FADE_MIN_MS: u32 = 50;
pub const FADE_MAX_MS: u32 = 3000;
/// Time between frames while something is lit: ~30 a second, like RK's own software. A frame is
/// ten USB transfers, so the real rate also depends on how fast the keyboard answers.
pub const FRAME_GAP: Duration = Duration::from_millis(33);
/// How far a ripple spreads (layout units; a key is ~42 wide) and how wide its ring is.
const RIPPLE_REACH: f32 = 170.0;
const RIPPLE_WIDTH: f32 = 45.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub color: [u8; 3],
    pub fade_ms: u32,
    /// A ring of light spreads from each pressed key to its neighbours.
    pub ripple: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { enabled: false, color: [255, 255, 255], fade_ms: FADE_DEFAULT_MS, ripple: false }
    }
}

/// Middle of each key, by LED, in layout units.
pub fn key_centres() -> HashMap<u8, (f32, f32)> {
    crate::protocol::layout().iter()
        .map(|k| (k.led, (k.x as f32 + k.w as f32 / 2.0, k.y as f32 + k.h as f32 / 2.0)))
        .collect()
}

/// Whether reactive lighting can run over this lighting mode.
pub fn supported_mode(mode: &str) -> bool {
    matches!(mode, "custom" | "static" | "off") || crate::store::is_software(mode)
}

/// Every key's resting colour under the profile's lighting, by LED. None when the mode is a
/// built-in animation (reactive doesn't run then).
pub fn base_colours(p: &Profile) -> Option<Vec<(u8, [u8; 3])>> {
    let layout = crate::protocol::layout();
    match p.light.mode.as_str() {
        m if crate::store::uses_per_key(m) => Some(layout.iter().map(|k| {
            (k.led, p.per_key.iter().find(|(id, _)| id == k.id).map(|(_, c)| *c).unwrap_or([0, 0, 0]))
        }).collect()),
        "static" => {
            let c = if p.light.random { [255, 255, 255] } else { p.light.color };
            Some(layout.iter().map(|k| (k.led, c)).collect())
        }
        "off" => Some(layout.iter().map(|k| (k.led, [0, 0, 0])).collect()),
        _ => None,
    }
}

/// Which LED lights up for each HID usage the keyboard reports, for this profile: a key sends its
/// own code unless it's remapped, in which case it sends its target's code (or a modifier, or a
/// macro key). Those are mapped back to the physical key that was pressed.
pub fn usage_to_led(p: &Profile) -> HashMap<u8, u8> {
    let layout = crate::protocol::layout();
    let mut map: HashMap<u8, u8> = HashMap::new();
    let remapped: Vec<&str> = p.keys.iter().map(|(id, _)| id.as_str()).collect();
    for k in layout {
        if let Some(code) = k.code.filter(|_| !remapped.contains(&k.id)) {
            map.insert(code, k.led);
        }
    }
    // Codes the keyboard itself substitutes: arrow mode (Fn+Enter) turns Right Alt, /, Menu and
    // Right Ctrl into arrows; the F-key layer turns 1-= into F1-F12; Fn combinations send Esc,
    // Delete, Print Screen and the like. Light the key that was physically pressed.
    for (code, id) in FIRMWARE_LAYERS {
        if let Some(k) = crate::protocol::key_by_id(id) {
            map.entry(code).or_insert(k.led);
        }
    }
    for (id, target) in &p.keys {
        let (Some(k), Some(rec)) = (crate::protocol::key_by_id(id), crate::protocol::target_record(target)) else { continue };
        match rec {
            [2, 0, code, _] if code != 0 => {
                map.insert(code, k.led);
            }
            [2, mods, 0, _] if mods != 0 => {
                // A modifier target: reported as a bit in the modifier byte (usages 0xE0-0xE7).
                for bit in 0..8 {
                    if mods & (1 << bit) != 0 {
                        map.insert(0xE0 + bit, k.led);
                    }
                }
            }
            _ => {} // media, mouse and disabled keys send nothing we can see here
        }
    }
    map
}

/// HID usages the RK61 sends from keys whose own code is something else, and the key that sends them.
const FIRMWARE_LAYERS: [(u8, &str); 20] = [
    (0x50, "RAlt"), (0x52, "Slash"), (0x51, "Menu"), (0x4F, "RCtrl"), // arrow mode
    (0x3A, "1"), (0x3B, "2"), (0x3C, "3"), (0x3D, "4"), (0x3E, "5"), (0x3F, "6"), // F1-F12 layer
    (0x40, "7"), (0x41, "8"), (0x42, "9"), (0x43, "0"), (0x44, "Minus"), (0x45, "Equal"),
    (0x29, "Esc"), (0x4C, "Backspace"), // Fn+Esc, Fn+Backspace
    (0x46, "Y"), (0x49, "H"), // Fn+Y Print Screen, Fn+H Insert
];

/// Usages held in one key report, including the modifier byte of the 8-byte boot report.
pub fn held_usages(report: &[u8]) -> Option<Vec<u8>> {
    let mut v = crate::macros::pressed_usages(report)?;
    if report.len() == 8 {
        for bit in 0..8 {
            if report[0] & (1 << bit) != 0 {
                v.push(0xE0 + bit);
            }
        }
    }
    Some(v)
}

/// Glow per LED: 1.0 while the key is held, fading to 0 after it's released.
#[derive(Default)]
pub struct Glow {
    /// Per LED: how lit (1 = full flash) and its own flash colour (None = the profile's).
    level: HashMap<u8, (f32, Option<[u8; 3]>)>,
    held: Vec<u8>,
    /// Rings spreading from pressed keys: (centre x, centre y, age 0..1, colour).
    ripples: Vec<(f32, f32, f32, Option<[u8; 3]>)>,
}

impl Glow {
    pub fn press(&mut self, led: u8) {
        self.press_colour(led, None);
    }

    pub fn press_colour(&mut self, led: u8, colour: Option<[u8; 3]>) {
        self.level.insert(led, (1.0, colour));
        if !self.held.contains(&led) {
            self.held.push(led);
        }
    }

    pub fn release(&mut self, led: u8) {
        self.held.retain(|l| *l != led);
    }

    /// Start a ring spreading from a point (a pressed key's centre).
    pub fn ripple_from(&mut self, x: f32, y: f32) {
        self.ripple_colour(x, y, None);
    }

    pub fn ripple_colour(&mut self, x: f32, y: f32, colour: Option<[u8; 3]>) {
        self.ripples.push((x, y, 0.0, colour));
        if self.ripples.len() > 16 {
            self.ripples.remove(0); // fast typing: keep the newest
        }
    }

    /// Let everything go (keyboard unplugged, profile switched).
    pub fn release_all(&mut self) {
        self.held.clear();
    }

    /// Advance time. Returns whether anything is still lit.
    pub fn step(&mut self, dt: Duration, fade: Duration) -> bool {
        let drop = if fade.is_zero() { 1.0 } else { dt.as_secs_f32() / fade.as_secs_f32() };
        let held = self.held.clone();
        self.level.retain(|led, v| {
            if !held.contains(led) {
                v.0 -= drop;
            }
            v.0 > 0.0
        });
        // Rings take twice the fade time to spread out (at least 400 ms, so they're visible).
        let ring_time = (fade.as_secs_f32() * 2.0).max(0.4);
        let grow = dt.as_secs_f32() / ring_time;
        self.ripples.retain_mut(|r| {
            r.2 += grow;
            r.2 < 1.0
        });
        self.active()
    }

    pub fn active(&self) -> bool {
        !self.level.is_empty() || !self.ripples.is_empty()
    }

    /// How lit a key is: its own glow, or a passing ring, whichever is brighter.
    fn lit(&self, led: u8, centres: &HashMap<u8, (f32, f32)>) -> (f32, Option<[u8; 3]>) {
        let (mut t, mut colour) = self.level.get(&led).copied().unwrap_or((0.0, None));
        if let Some((x, y)) = centres.get(&led) {
            for (rx, ry, age, c) in &self.ripples {
                let d = ((x - rx).powi(2) + (y - ry).powi(2)).sqrt();
                let ring = 1.0 - ((d - age * RIPPLE_REACH).abs() / RIPPLE_WIDTH);
                let v = ring * (1.0 - age) * 0.8;
                if ring > 0.0 && v > t {
                    t = v;
                    colour = *c; // the brightest source gives the colour
                }
            }
        }
        (t.clamp(0.0, 1.0), colour)
    }

    /// The frame to show: each LED's base colour blended toward the flash colour by its glow.
    pub fn frame(&self, base: &[(u8, [u8; 3])], flash: [u8; 3]) -> Vec<(u8, [u8; 3])> {
        self.frame_with(base, flash, &HashMap::new())
    }

    pub fn frame_with(&self, base: &[(u8, [u8; 3])], flash: [u8; 3], centres: &HashMap<u8, (f32, f32)>) -> Vec<(u8, [u8; 3])> {
        base.iter().map(|(led, c)| {
            let (t, own) = self.lit(*led, centres);
            let flash = own.unwrap_or(flash);
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
            (*led, [mix(c[0], flash[0]), mix(c[1], flash[1]), mix(c[2], flash[2])])
        }).collect()
    }
}

/// Decides when to send a frame. Frames stay on the keyboard until something replaces them, so
/// besides streaming while keys glow, it sends one frame to put the profile's colours back after
/// a burst, and another if those colours change (a profile switch, an edit) while the keyboard is
/// still showing a frame. Otherwise nothing is sent.
pub struct Streamer {
    glow: Glow,
    centres: HashMap<u8, (f32, f32)>,
    last_tick: Option<std::time::Instant>,
    last_send: Option<std::time::Instant>,
    /// What the keyboard shows from our last frame; None when it shows its own lighting.
    shown: Option<Vec<(u8, [u8; 3])>>,
}

impl Default for Streamer {
    fn default() -> Self {
        Streamer { glow: Glow::default(), centres: key_centres(), last_tick: None, last_send: None, shown: None }
    }
}

impl Streamer {
    /// A key went down; with `ripple`, a ring also spreads from it.
    /// A key went down. `colour` is its own flash colour (None = the profile's).
    pub fn press(&mut self, led: u8, ripple: bool, colour: Option<[u8; 3]>) {
        self.glow.press_colour(led, colour);
        if ripple {
            if let Some((x, y)) = self.centres.get(&led) {
                self.glow.ripple_colour(*x, *y, colour);
            }
        }
    }
    pub fn release(&mut self, led: u8) {
        self.glow.release(led);
    }

    /// The keyboard was replugged (it shows its own lighting again) or a send failed.
    pub fn reset(&mut self) {
        self.glow = Glow::default();
        self.shown = None;
    }

    pub fn showing_frame(&self) -> bool {
        self.shown.is_some()
    }

    /// The frame to send now, if any. `base` is None when the lighting mode doesn't allow frames.
    /// `animated`: the base changes by itself (a software effect), so every change is sent,
    /// not only while keys are lit.
    pub fn tick(&mut self, now: std::time::Instant, base: Option<&[(u8, [u8; 3])]>, s: &Settings, animated: bool)
                -> Option<Vec<(u8, [u8; 3])>> {
        let dt = self.last_tick.map(|t| now.saturating_duration_since(t)).unwrap_or_default();
        self.last_tick = Some(now);
        self.glow.step(dt, Duration::from_millis(s.fade_ms as u64));
        let Some(base) = base else {
            // An animated effect: frames would hide it. Nothing to send (the profile's own
            // lighting write takes over the keys).
            self.glow = Glow::default();
            self.shown = None;
            return None;
        };
        if !s.enabled {
            self.glow = Glow::default();
        }
        let want = self.glow.frame_with(base, s.color, &self.centres);
        let needed = self.shown.as_ref() != Some(&want) && (animated || self.glow.active() || self.shown.is_some());
        let due = self.last_send.map(|t| now.saturating_duration_since(t) >= FRAME_GAP).unwrap_or(true);
        if needed && due {
            self.last_send = Some(now);
            self.shown = Some(want.clone());
            return Some(want);
        }
        None
    }
}

/// What a key does when pressed, from the profile's per-key reactive settings: None = it doesn't
/// trigger; Some(colour) = flash that colour (None inside = the profile's colour).
pub fn trigger_for(p: &Profile, led: u8) -> Option<Option<[u8; 3]>> {
    let id = crate::protocol::layout().iter().find(|k| k.led == led).map(|k| k.id);
    match id.and_then(|id| p.reactive_keys.iter().find(|(k, _)| k == id)) {
        Some((_, None)) => None,
        Some((_, Some(c))) => Some(Some(*c)),
        None => Some(None),
    }
}

/// Tracks one interface's held usages and reports (pressed, released) usages per report.
#[derive(Default)]
pub struct Keys {
    held: Vec<u8>,
}

impl Keys {
    pub fn feed(&mut self, report: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let Some(now) = held_usages(report) else { return (Vec::new(), Vec::new()) };
        let down = now.iter().filter(|u| !self.held.contains(u)).copied().collect();
        let up = self.held.iter().filter(|u| !now.contains(u)).copied().collect();
        self.held = now;
        (down, up)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::key_by_id;

    fn led(id: &str) -> u8 {
        key_by_id(id).unwrap().led
    }

    #[test]
    fn presses_map_to_the_physical_key_even_when_remapped() {
        let mut p = Profile::new("t");
        p.keys.push(("Caps".into(), "Esc".into())); // Caps sends Esc's code
        p.keys.push(("RAlt".into(), "Left Ctrl".into())); // a modifier target
        p.keys.push(("Menu".into(), "Macro 1".into())); // sends F14
        let m = usage_to_led(&p);
        assert_eq!(m.get(&0x29), Some(&led("Caps"))); // the Esc code lights Caps, not Esc
        assert_eq!(m.get(&0x04), Some(&led("A")));
        assert_eq!(m.get(&0x69), Some(&led("Menu")));
        assert_eq!(m.get(&0xE0), Some(&led("RAlt")));
        assert!(!m.contains_key(&0x39)); // Caps' own code isn't sent any more
        // Arrow mode and the F-key layer light the key that was pressed.
        let plain = usage_to_led(&Profile::new("plain"));
        assert_eq!(plain.get(&0x50), Some(&led("RAlt"))); // Left
        assert_eq!(plain.get(&0x52), Some(&led("Slash"))); // Up
        assert_eq!(plain.get(&0x51), Some(&led("Menu"))); // Down
        assert_eq!(plain.get(&0x4F), Some(&led("RCtrl"))); // Right
        assert_eq!(plain.get(&0x3A), Some(&led("1"))); // F1
        // A remap of yours wins over the keyboard's own layers: Caps sends Esc above, so Esc lights Caps.
        assert_eq!(m.get(&0x29), Some(&led("Caps")));
    }

    #[test]
    fn reads_modifiers_and_keys_and_reports_presses_and_releases() {
        let mut k = Keys::default();
        let (down, up) = k.feed(&[0b0000_0010, 0, 0x04, 0, 0, 0, 0, 0]); // LShift + A
        assert_eq!((down, up), (vec![0x04, 0xE1], vec![]));
        let (down, up) = k.feed(&[0, 0, 0x04, 0x05, 0, 0, 0, 0]); // Shift up, B down
        assert_eq!((down, up), (vec![0x05], vec![0xE1]));
        assert_eq!(k.feed(&[3, 0xE9, 0]), (vec![], vec![])); // media report (volume up): not keys
    }

    #[test]
    fn a_held_key_stays_lit_then_fades_back_to_its_own_colour() {
        let base = vec![(1u8, [0, 0, 255]), (2u8, [10, 20, 30])];
        let flash = [255, 255, 255];
        let fade = Duration::from_millis(400);
        let mut g = Glow::default();
        g.press(1);
        assert!(g.step(Duration::from_millis(1000), fade)); // held: no fading
        assert_eq!(g.frame(&base, flash), vec![(1, [255, 255, 255]), (2, [10, 20, 30])]);
        g.release(1);
        assert!(g.step(Duration::from_millis(200), fade)); // half way
        let half = g.frame(&base, flash)[0].1;
        assert!(half[0] > 100 && half[0] < 160 && half[2] == 255, "{:?}", half);
        assert!(!g.step(Duration::from_millis(250), fade)); // done: nothing lit any more
        assert_eq!(g.frame(&base, flash), base); // back to the profile's colours exactly
    }

    #[test]
    fn streams_only_while_lit_then_restores_and_corrects_stale_colours() {
        let s = Settings { enabled: true, color: [255, 255, 255], fade_ms: 200, ripple: false };
        let base = vec![(1u8, [0, 0, 255]), (2u8, [0, 255, 0])];
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut st = Streamer::default();
        assert_eq!(st.tick(at(0), Some(&base), &s, false), None); // idle: nothing sent
        st.press(1, false, None);
        let f = st.tick(at(10), Some(&base), &s, false).unwrap();
        assert_eq!(f[0].1, [255, 255, 255]);
        assert_eq!(st.tick(at(30), Some(&base), &s, false), None); // held, unchanged: no resend
        st.release(1);
        let mut sent = vec![];
        let mut t = 40;
        while t < 1000 {
            if let Some(f) = st.tick(at(t), Some(&base), &s, false) {
                sent.push((t, f));
            }
            t += 10;
        }
        assert!(sent.windows(2).all(|w| w[1].0 - w[0].0 >= 33), "rate limit"); // ~30 frames a second at most
        assert_eq!(sent.last().unwrap().1, base); // last frame: the profile's own colours
        assert!(sent.last().unwrap().0 <= 40 + 200 + 60); // within the fade (plus one frame)
        assert!(st.showing_frame());
        assert_eq!(st.tick(at(2000), Some(&base), &s, false), None); // quiet again
        // The profile's colours changed while a frame is shown: one corrective frame.
        let new_base = vec![(1u8, [9, 9, 9]), (2u8, [9, 9, 9])];
        assert_eq!(st.tick(at(2100), Some(&new_base), &s, false), Some(new_base.clone()));
        assert_eq!(st.tick(at(2200), Some(&new_base), &s, false), None);
        // Reactive switched off: still corrects colours, but never flashes.
        let off = Settings { enabled: false, ..s.clone() };
        st.press(2, false, None);
        assert_eq!(st.tick(at(2300), Some(&new_base), &off, false), None);
        // Replugged: the keyboard shows its own lighting; nothing to do until a key is pressed.
        st.reset();
        assert_eq!(st.tick(at(2400), Some(&base), &s, false), None);
    }

    #[test]
    fn a_ripple_spreads_to_neighbours_then_away_and_ends() {
        let centres = key_centres();
        let base: Vec<(u8, [u8; 3])> = crate::protocol::layout().iter().map(|k| (k.led, [0, 0, 0])).collect();
        let fade = Duration::from_millis(250); // rings take 500 ms
        let mut g = Glow::default();
        let (gx, gy) = centres[&led("G")];
        g.ripple_from(gx, gy);
        let bright = |g: &Glow, id: &str| g.frame_with(&base, [255, 255, 255], &centres)
            .into_iter().find(|(l, _)| *l == led(id)).unwrap().1[0];
        g.step(Duration::from_millis(125), fade); // ring at ~42 units: next-door keys
        assert!(bright(&g, "H") > 100 && bright(&g, "F") > 100, "neighbours lit");
        assert_eq!(bright(&g, "Esc"), 0, "far keys dark");
        g.step(Duration::from_millis(250), fade); // ring further out, fainter; neighbours done
        assert!(bright(&g, "H") < bright(&g, "K") || bright(&g, "H") == 0);
        assert!(!g.step(Duration::from_millis(200), fade)); // gone
        assert!(g.frame_with(&base, [255, 255, 255], &centres).iter().all(|(_, c)| *c == [0, 0, 0]));
    }

    #[test]
    fn base_colours_follow_the_lighting_mode() {
        let mut p = Profile::new("t");
        p.light.mode = "custom".into();
        p.per_key.push(("Q".into(), [1, 2, 3]));
        let b = base_colours(&p).unwrap();
        assert_eq!(b.len(), crate::protocol::layout().len());
        assert!(b.contains(&(led("Q"), [1, 2, 3])) && b.contains(&(led("W"), [0, 0, 0])));
        p.light.mode = "static".into();
        p.light.color = [9, 9, 9];
        assert!(base_colours(&p).unwrap().iter().all(|(_, c)| *c == [9, 9, 9]));
        p.light.mode = "breath".into();
        assert!(base_colours(&p).is_none());
        assert!(supported_mode("off") && !supported_mode("ripples"));
    }
}
