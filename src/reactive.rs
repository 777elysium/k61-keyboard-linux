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

pub const FADE_DEFAULT_MS: u32 = 400;
pub const FADE_MIN_MS: u32 = 50;
pub const FADE_MAX_MS: u32 = 3000;
/// Time between frames while something is lit (a frame takes ~45 ms to send).
pub const FRAME_GAP: Duration = Duration::from_millis(50);

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub color: [u8; 3],
    pub fade_ms: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { enabled: false, color: [255, 215, 0], fade_ms: FADE_DEFAULT_MS }
    }
}

/// Whether reactive lighting can run over this lighting mode.
pub fn supported_mode(mode: &str) -> bool {
    matches!(mode, "custom" | "static" | "off")
}

/// Every key's resting colour under the profile's lighting, by LED. None when the mode is a
/// built-in animation (reactive doesn't run then).
pub fn base_colours(p: &Profile) -> Option<Vec<(u8, [u8; 3])>> {
    let layout = crate::protocol::layout();
    match p.light.mode.as_str() {
        "custom" => Some(layout.iter().map(|k| {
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
    level: HashMap<u8, f32>,
    held: Vec<u8>,
}

impl Glow {
    pub fn press(&mut self, led: u8) {
        self.level.insert(led, 1.0);
        if !self.held.contains(&led) {
            self.held.push(led);
        }
    }

    pub fn release(&mut self, led: u8) {
        self.held.retain(|l| *l != led);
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
                *v -= drop;
            }
            *v > 0.0
        });
        !self.level.is_empty()
    }

    pub fn active(&self) -> bool {
        !self.level.is_empty()
    }

    /// The frame to show: each LED's base colour blended toward the flash colour by its glow.
    pub fn frame(&self, base: &[(u8, [u8; 3])], flash: [u8; 3]) -> Vec<(u8, [u8; 3])> {
        base.iter().map(|(led, c)| {
            let t = self.level.get(led).copied().unwrap_or(0.0).clamp(0.0, 1.0);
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
    last_tick: Option<std::time::Instant>,
    last_send: Option<std::time::Instant>,
    /// What the keyboard shows from our last frame; None when it shows its own lighting.
    shown: Option<Vec<(u8, [u8; 3])>>,
}

impl Default for Streamer {
    fn default() -> Self {
        Streamer { glow: Glow::default(), last_tick: None, last_send: None, shown: None }
    }
}

impl Streamer {
    pub fn press(&mut self, led: u8) {
        self.glow.press(led);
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
    pub fn tick(&mut self, now: std::time::Instant, base: Option<&[(u8, [u8; 3])]>, s: &Settings)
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
        let want = self.glow.frame(base, s.color);
        let needed = self.shown.as_ref() != Some(&want) && (self.glow.active() || self.shown.is_some());
        let due = self.last_send.map(|t| now.saturating_duration_since(t) >= FRAME_GAP).unwrap_or(true);
        if needed && due {
            self.last_send = Some(now);
            self.shown = Some(want.clone());
            return Some(want);
        }
        None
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
        let s = Settings { enabled: true, color: [255, 255, 255], fade_ms: 200 };
        let base = vec![(1u8, [0, 0, 255]), (2u8, [0, 255, 0])];
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut st = Streamer::default();
        assert_eq!(st.tick(at(0), Some(&base), &s), None); // idle: nothing sent
        st.press(1);
        let f = st.tick(at(10), Some(&base), &s).unwrap();
        assert_eq!(f[0].1, [255, 255, 255]);
        assert_eq!(st.tick(at(30), Some(&base), &s), None); // held, unchanged: no resend
        st.release(1);
        let mut sent = vec![];
        let mut t = 40;
        while t < 1000 {
            if let Some(f) = st.tick(at(t), Some(&base), &s) {
                sent.push((t, f));
            }
            t += 10;
        }
        assert!(sent.windows(2).all(|w| w[1].0 - w[0].0 >= 50), "rate limit"); // ~20 frames a second at most
        assert_eq!(sent.last().unwrap().1, base); // last frame: the profile's own colours
        assert!(sent.last().unwrap().0 <= 40 + 200 + 60); // within the fade (plus one frame)
        assert!(st.showing_frame());
        assert_eq!(st.tick(at(2000), Some(&base), &s), None); // quiet again
        // The profile's colours changed while a frame is shown: one corrective frame.
        let new_base = vec![(1u8, [9, 9, 9]), (2u8, [9, 9, 9])];
        assert_eq!(st.tick(at(2100), Some(&new_base), &s), Some(new_base.clone()));
        assert_eq!(st.tick(at(2200), Some(&new_base), &s), None);
        // Reactive switched off: still corrects colours, but never flashes.
        let off = Settings { enabled: false, ..s.clone() };
        st.press(2);
        assert_eq!(st.tick(at(2300), Some(&new_base), &off), None);
        // Replugged: the keyboard shows its own lighting; nothing to do until a key is pressed.
        st.reset();
        assert_eq!(st.tick(at(2400), Some(&base), &s), None);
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
