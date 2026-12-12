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

/// What a key press does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Style {
    /// The key lights up and fades back.
    #[default]
    Flash,
    /// A ring of light spreads out to the neighbouring keys.
    Ripple,
    /// A fading cross of light along the key's row and column.
    Crosshair,
    /// Each press heats the key up (brighter, then shifting towards red); it cools down over
    /// the decay time. Mashing a key keeps it hot.
    Heatmap,
    /// The key and one or two random neighbours light up with a short trail.
    Sparkle,
    /// Each press switches a lasting highlight on or off (Caps Lock, crouch, aim toggles).
    Latch,
    /// A press starts a countdown: the key pulses dim red until it's ready, then flashes.
    Cooldown,
}

impl Style {
    pub const ALL: [Style; 7] = [Style::Flash, Style::Ripple, Style::Crosshair, Style::Heatmap, Style::Sparkle, Style::Latch, Style::Cooldown];

    pub fn id(self) -> &'static str {
        match self {
            Style::Flash => "flash",
            Style::Ripple => "ripple",
            Style::Crosshair => "crosshair",
            Style::Heatmap => "heatmap",
            Style::Sparkle => "sparkle",
            Style::Latch => "latch",
            Style::Cooldown => "cooldown",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Style::Flash => "Flash",
            Style::Ripple => "Ripple",
            Style::Crosshair => "Crosshair beam",
            Style::Heatmap => "Heatmap / combo",
            Style::Sparkle => "Neighbour sparkle",
            Style::Latch => "Latch toggle",
            Style::Cooldown => "Cooldown timer",
        }
    }

    pub fn from_id(s: &str) -> Option<Style> {
        Some(match s.trim().to_lowercase().replace(['_', '-', ' '], "").as_str() {
            "flash" | "key" | "single" | "fade" => Style::Flash,
            "ripple" => Style::Ripple,
            "crosshair" | "cross" | "beam" | "crosshairbeam" => Style::Crosshair,
            "heatmap" | "heat" | "combo" | "combodecay" => Style::Heatmap,
            "sparkle" | "neighboursparkle" | "neighborsparkle" => Style::Sparkle,
            "latch" | "toggle" | "latchtoggle" => Style::Latch,
            "cooldown" | "timer" | "cooldowntimer" => Style::Cooldown,
            _ => return None,
        })
    }
}

pub const DECAY_DEFAULT_MS: u32 = 1500;
pub const DECAY_MIN_MS: u32 = 200;
pub const DECAY_MAX_MS: u32 = 10_000;
pub const COOLDOWN_DEFAULT_MS: u32 = 5000;
pub const COOLDOWN_MIN_MS: u32 = 500;
pub const COOLDOWN_MAX_MS: u32 = 600_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub color: [u8; 3],
    pub fade_ms: u32,
    /// What presses do (keys can override it).
    pub style: Style,
    /// Heatmap: how long a fully hot key takes to cool down.
    pub decay_ms: u32,
    /// Cooldown: the countdown for keys that don't set their own.
    pub cooldown_ms: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { enabled: false, color: [255, 255, 255], fade_ms: FADE_DEFAULT_MS, style: Style::Flash,
                   decay_ms: DECAY_DEFAULT_MS, cooldown_ms: COOLDOWN_DEFAULT_MS }
    }
}

/// One key's own reactive settings. Anything left None uses the profile's.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct KeyReactive {
    pub id: String,
    /// The key never triggers anything (no style at all).
    pub off: bool,
    pub color: Option<[u8; 3]>,
    pub style: Option<Style>,
    pub cooldown_ms: Option<u32>,
}

impl KeyReactive {
    pub fn off(id: &str) -> KeyReactive {
        KeyReactive { id: id.into(), off: true, ..Default::default() }
    }
    pub fn colour(id: &str, c: [u8; 3]) -> KeyReactive {
        KeyReactive { id: id.into(), color: Some(c), ..Default::default() }
    }
    /// Says nothing the profile doesn't already: can be dropped.
    pub fn is_inherit(&self) -> bool {
        !self.off && self.color.is_none() && self.style.is_none() && self.cooldown_ms.is_none()
    }
}

/// What one press does, after the key's own settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trigger {
    pub style: Style,
    /// None = the profile's colour.
    pub colour: Option<[u8; 3]>,
    pub cooldown_ms: u32,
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

/// Keys whose centres are within 1.2 keys (layout units) count as neighbours for sparkles, and
/// so do keys whose edges come within 0.2 keys, so wide keys like Space have neighbours along
/// their whole length.
const NEIGHBOUR: f32 = 1.2 * 42.0;
const NEIGHBOUR_GAP: f32 = 0.2 * 42.0;

/// Each key's neighbours, by LED (sorted, so random picks are reproducible).
pub fn neighbours(layout: &[crate::protocol::Key]) -> HashMap<u8, Vec<u8>> {
    let rect = |k: &crate::protocol::Key| (k.x as f32, k.y as f32, (k.x + k.w) as f32, (k.y + k.h) as f32);
    layout.iter().map(|a| {
        let (ax0, ay0, ax1, ay1) = rect(a);
        let (acx, acy) = ((ax0 + ax1) / 2.0, (ay0 + ay1) / 2.0);
        let mut near: Vec<u8> = layout.iter().filter(|b| b.led != a.led).filter(|b| {
            let (bx0, by0, bx1, by1) = rect(b);
            let centre = ((bx0 + bx1) / 2.0 - acx).hypot((by0 + by1) / 2.0 - acy);
            let gap = (bx0 - ax1).max(ax0 - bx1).max(0.0).hypot((by0 - ay1).max(ay0 - by1).max(0.0));
            centre <= NEIGHBOUR || gap <= NEIGHBOUR_GAP
        }).map(|b| b.led).collect();
        near.sort_unstable();
        (a.led, near)
    }).collect()
}
/// A beam reaches this far (layout units) and covers keys this close to its row or column.
const BEAM_REACH: f32 = 320.0;
const BEAM_HALF_ROW: f32 = 21.0;
const BEAM_HALF_COL: f32 = 26.0;
/// Heatmap: what one press adds (three presses make a key fully hot), and the hot colour.
const HEAT_STEP: f32 = 0.34;
const HOT: [u8; 3] = [255, 45, 0];
/// Cooldown: the pulse while counting down and how long the "ready" blinks last.
const COOLING: [u8; 3] = [200, 0, 0];
const READY_SECS: f32 = 0.9;

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

/// Everything presses have lit: flashes (1.0 while held, then fading), ripples, beams, sparkles,
/// heat, latches and cooldowns.
#[derive(Default)]
pub struct Glow {
    /// Per LED: how lit (1 = full flash) and its own flash colour (None = the profile's).
    level: HashMap<u8, (f32, Option<[u8; 3]>)>,
    held: Vec<u8>,
    /// Rings spreading from pressed keys: (centre x, centre y, age 0..1, colour).
    ripples: Vec<(f32, f32, f32, Option<[u8; 3]>)>,
    /// Crosses from pressed keys: (x, y, age 0..1, colour).
    beams: Vec<(f32, f32, f32, Option<[u8; 3]>)>,
    /// Sparkles waiting to appear: (LED, seconds until it lights, colour).
    pending: Vec<(u8, f32, Option<[u8; 3]>)>,
    /// Heat per LED (0..1) and its colour.
    heat: HashMap<u8, (f32, Option<[u8; 3]>)>,
    /// Latched keys and their colour.
    latches: HashMap<u8, Option<[u8; 3]>>,
    /// Cooldowns: (seconds since the press, length in seconds, colour).
    cooldowns: HashMap<u8, (f32, f32, Option<[u8; 3]>)>,
    rng: u32,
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

    pub fn ripple_from(&mut self, x: f32, y: f32) {
        self.ripple_colour(x, y, None);
    }

    pub fn ripple_colour(&mut self, x: f32, y: f32, colour: Option<[u8; 3]>) {
        self.ripples.push((x, y, 0.0, colour));
        if self.ripples.len() > 16 {
            self.ripples.remove(0); // fast typing: keep the newest
        }
    }

    pub fn beam(&mut self, x: f32, y: f32, colour: Option<[u8; 3]>) {
        self.beams.push((x, y, 0.0, colour));
        if self.beams.len() > 16 {
            self.beams.remove(0);
        }
    }

    pub fn heat_up(&mut self, led: u8, colour: Option<[u8; 3]>) {
        let h = self.heat.entry(led).or_insert((0.0, colour));
        h.0 = (h.0 + HEAT_STEP).min(1.0);
        h.1 = colour;
    }

    /// Light a key and 1–2 random neighbours, the neighbours a moment later.
    pub fn sparkle(&mut self, led: u8, colour: Option<[u8; 3]>, neighbours: &HashMap<u8, Vec<u8>>) {
        self.press_colour(led, colour);
        let mut near = neighbours.get(&led).cloned().unwrap_or_default();
        let n = 1 + (self.random() % 2) as usize;
        for i in 0..n.min(near.len()) {
            let pick = near.remove((self.random() as usize) % near.len());
            self.pending.push((pick, 0.05 * (i + 1) as f32, colour));
        }
    }

    pub fn toggle_latch(&mut self, led: u8, colour: Option<[u8; 3]>) {
        if self.latches.remove(&led).is_none() {
            self.latches.insert(led, colour);
        }
    }

    /// Start a key's countdown, unless it's already counting (like a game ability, presses during
    /// the cooldown do nothing).
    pub fn start_cooldown(&mut self, led: u8, ms: u32, colour: Option<[u8; 3]>) {
        let counting = self.cooldowns.get(&led).map(|(t, len, _)| t < len).unwrap_or(false);
        if !counting {
            self.cooldowns.insert(led, (0.0, ms as f32 / 1000.0, colour));
        }
    }

    fn random(&mut self) -> u32 {
        if self.rng == 0 {
            self.rng = 0x9e37_79b9;
        }
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng
    }

    pub fn release_all(&mut self) {
        self.held.clear();
    }

    /// Advance by `dt`; true while anything is still lit.
    pub fn step(&mut self, dt: Duration, fade: Duration) -> bool {
        self.step_with(dt, fade, Duration::from_millis(DECAY_DEFAULT_MS as u64))
    }

    pub fn step_with(&mut self, dt: Duration, fade: Duration, decay: Duration) -> bool {
        let secs = dt.as_secs_f32();
        let drop = if fade.is_zero() { 1.0 } else { secs / fade.as_secs_f32() };
        let held = self.held.clone();
        self.level.retain(|led, v| {
            if !held.contains(led) {
                v.0 -= drop;
            }
            v.0 > 0.0
        });
        let ring_time = (fade.as_secs_f32() * 2.0).max(0.4);
        let grow = secs / ring_time;
        self.ripples.retain_mut(|r| {
            r.2 += grow;
            r.2 < 1.0
        });
        self.beams.retain_mut(|b| {
            b.2 += secs / ring_time.max(0.3);
            b.2 < 1.0
        });
        let mut appear = Vec::new();
        self.pending.retain_mut(|p| {
            p.1 -= secs;
            if p.1 <= 0.0 {
                appear.push((p.0, p.2));
                false
            } else {
                true
            }
        });
        for (led, c) in appear {
            let e = self.level.entry(led).or_insert((0.0, c));
            if e.0 < 0.75 {
                *e = (0.75, c);
            }
        }
        let cool = if decay.is_zero() { 1.0 } else { secs / decay.as_secs_f32() };
        self.heat.retain(|_, h| {
            h.0 -= cool;
            h.0 > 0.0
        });
        self.cooldowns.retain(|_, c| {
            c.0 += secs;
            c.0 < c.1 + READY_SECS
        });
        self.active()
    }

    /// Anything lit, moving, latched or counting down.
    pub fn active(&self) -> bool {
        !self.level.is_empty() || !self.ripples.is_empty() || !self.beams.is_empty() || !self.pending.is_empty()
            || !self.heat.is_empty() || !self.latches.is_empty() || !self.cooldowns.is_empty()
    }

    /// How lit an LED is by flashes, ripples and beams, and by which colour (None = the
    /// profile's): the brightest source wins.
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
            for (bx, by, age, c) in &self.beams {
                let (dx, dy) = ((x - bx).abs(), (y - by).abs());
                let along = if dy <= BEAM_HALF_ROW { dx } else if dx <= BEAM_HALF_COL { dy } else { continue };
                let v = (1.0 - along / BEAM_REACH).max(0.0) * (1.0 - age) * 0.9;
                if v > t {
                    t = v;
                    colour = *c;
                }
            }
        }
        (t.clamp(0.0, 1.0), colour)
    }

    pub fn frame(&self, base: &[(u8, [u8; 3])], flash: [u8; 3]) -> Vec<(u8, [u8; 3])> {
        self.frame_with(base, flash, &HashMap::new())
    }

    /// The colours with everything lit applied over `base`; `flash` is the profile's colour.
    pub fn frame_with(&self, base: &[(u8, [u8; 3])], flash: [u8; 3], centres: &HashMap<u8, (f32, f32)>) -> Vec<(u8, [u8; 3])> {
        base.iter().map(|(led, c)| {
            let mut out = *c;
            if let Some((t, len, own)) = self.cooldowns.get(led) {
                let ready = own.unwrap_or(flash);
                out = if t < len {
                    // counting down: a dim red pulse that quickens towards the end
                    let progress = t / len;
                    let pulse = 0.5 + 0.5 * (std::f32::consts::TAU * t * (0.8 + 2.2 * progress)).sin();
                    mix(mix(*c, [0, 0, 0], 0.7), COOLING, 0.35 + 0.35 * pulse)
                } else if (((t - len) / 0.15) as u32) % 2 == 0 {
                    ready // ready: blink bright
                } else {
                    *c
                };
            }
            if let Some(own) = self.latches.get(led) {
                out = own.unwrap_or(flash);
            }
            let (t, own) = self.lit(*led, centres);
            let mut lit = mix(out, own.unwrap_or(flash), t);
            if let Some((h, own)) = self.heat.get(led) {
                let f = own.unwrap_or(flash);
                let hot = if *h < 0.5 { f } else { mix(f, HOT, (h - 0.5) * 2.0) };
                let hv = (h * 1.6).min(1.0);
                if hv > t {
                    lit = mix(out, hot, hv);
                }
            }
            (*led, lit)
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
    neighbours: HashMap<u8, Vec<u8>>,
    /// Times to send the current frame again even if unchanged (see `refresh_soon`).
    refresh: Vec<std::time::Instant>,
    last_tick: Option<std::time::Instant>,
    last_send: Option<std::time::Instant>,
    /// What the keyboard shows from our last frame; None when it shows its own lighting.
    shown: Option<Vec<(u8, [u8; 3])>>,
}

impl Default for Streamer {
    fn default() -> Self {
        Streamer { glow: Glow::default(), centres: key_centres(), neighbours: neighbours(crate::protocol::layout()),
                   refresh: Vec::new(), last_tick: None, last_send: None, shown: None }
    }
}

impl Streamer {
    /// A key went down: do what its trigger says.
    pub fn press(&mut self, led: u8, t: Trigger) {
        let c = t.colour;
        match t.style {
            Style::Flash => self.glow.press_colour(led, c),
            Style::Ripple | Style::Crosshair => {
                self.glow.press_colour(led, c);
                if let Some((x, y)) = self.centres.get(&led).copied() {
                    if t.style == Style::Ripple {
                        self.glow.ripple_colour(x, y, c);
                    } else {
                        self.glow.beam(x, y, c);
                    }
                }
            }
            Style::Heatmap => self.glow.heat_up(led, c),
            Style::Sparkle => {
                let n = std::mem::take(&mut self.neighbours);
                self.glow.sparkle(led, c, &n);
                self.neighbours = n;
            }
            Style::Latch => self.glow.toggle_latch(led, c),
            Style::Cooldown => self.glow.start_cooldown(led, t.cooldown_ms, c),
        }
    }

    pub fn release(&mut self, led: u8) {
        self.glow.release(led);
    }

    /// Latch a key on or off (rather than toggling), e.g. to follow the real Caps Lock state.
    pub fn set_latch(&mut self, led: u8, on: bool, colour: Option<[u8; 3]>) {
        if on != self.glow.latches.contains_key(&led) {
            self.glow.toggle_latch(led, colour);
        }
    }

    pub fn latched(&self, led: u8) -> bool {
        self.glow.latches.contains_key(&led)
    }

    /// Send the frame again a few times over the next second, even if nothing changes. Lock keys
    /// need this: while Caps Lock is on the RK61 keeps the Caps key's light as it was and ignores
    /// frames for it, and the computer only tells the keyboard about the new lock state just
    /// after the key press, so the frame sent on the press itself can miss.
    pub fn refresh_soon(&mut self, now: std::time::Instant) {
        self.refresh = [150u64, 400, 900].iter().map(|ms| now + Duration::from_millis(*ms)).collect();
    }

    /// The keyboard was replugged (it shows its own lighting again) or a send failed.
    pub fn reset(&mut self) {
        self.glow = Glow::default();
        self.shown = None;
        self.refresh.clear();
    }

    /// Drop every flash, latch, cooldown and heat at once; the next tick puts the plain colours
    /// back (used on a profile switch).
    pub fn clear(&mut self) {
        self.glow = Glow::default();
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
        self.glow.step_with(dt, Duration::from_millis(s.fade_ms as u64), Duration::from_millis(s.decay_ms as u64));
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
        let refresh = self.shown.is_some() && self.refresh.first().map(|t| now >= *t).unwrap_or(false);
        let needed = refresh || self.shown.as_ref() != Some(&want) && (animated || self.glow.active() || self.shown.is_some());
        let due = self.last_send.map(|t| now.saturating_duration_since(t) >= FRAME_GAP).unwrap_or(true);
        if needed && due {
            self.refresh.retain(|t| *t > now);
            self.last_send = Some(now);
            self.shown = Some(want.clone());
            return Some(want);
        }
        None
    }
}

/// What a key does when pressed: None if it's set to not trigger; otherwise its own style,
/// colour and cooldown where it has them, the profile's where it doesn't.
pub fn trigger_for(p: &Profile, led: u8) -> Option<Trigger> {
    let id = crate::protocol::layout().iter().find(|k| k.led == led).map(|k| k.id);
    let own = id.and_then(|id| p.reactive_keys.iter().find(|k| k.id == id));
    if own.map(|k| k.off).unwrap_or(false) {
        return None;
    }
    Some(Trigger {
        style: own.and_then(|k| k.style).unwrap_or(p.reactive.style),
        colour: own.and_then(|k| k.color),
        cooldown_ms: own.and_then(|k| k.cooldown_ms).unwrap_or(p.reactive.cooldown_ms),
    })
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

    fn flash() -> Trigger {
        Trigger { style: Style::Flash, colour: None, cooldown_ms: COOLDOWN_DEFAULT_MS }
    }

    fn black() -> Vec<(u8, [u8; 3])> {
        crate::protocol::layout().iter().map(|k| (k.led, [0, 0, 0])).collect()
    }

    fn colour_of(f: &[(u8, [u8; 3])], id: &str) -> [u8; 3] {
        f.iter().find(|(l, _)| *l == led(id)).unwrap().1
    }

    /// Run a streamer for `ms` in 10 ms steps; returns the last frame sent, if any.
    fn run(st: &mut Streamer, t0: std::time::Instant, from: u64, ms: u64, s: &Settings) -> Option<Vec<(u8, [u8; 3])>> {
        let mut last = None;
        let mut t = from;
        while t < from + ms {
            if let Some(f) = st.tick(t0 + Duration::from_millis(t), Some(&black()), s, false) {
                last = Some(f);
            }
            t += 10;
        }
        last
    }

    fn on() -> Settings {
        Settings { enabled: true, ..Settings::default() }
    }

    #[test]
    fn styles_read_their_names_and_aliases() {
        for st in Style::ALL {
            assert_eq!(Style::from_id(st.id()), Some(st));
        }
        assert_eq!(Style::from_id("Neighbor Sparkle"), Some(Style::Sparkle));
        assert_eq!(Style::from_id("combo_decay"), Some(Style::Heatmap));
        assert_eq!(Style::from_id("toggle"), Some(Style::Latch));
        assert_eq!(Style::from_id("glow"), None);
    }

    #[test]
    fn crosshair_lights_the_row_and_column_and_fades() {
        let t0 = std::time::Instant::now();
        let mut st = Streamer::default();
        st.press(led("G"), Trigger { style: Style::Crosshair, ..flash() });
        st.release(led("G"));
        let f = run(&mut st, t0, 0, 30, &on()).unwrap();
        assert!(colour_of(&f, "A")[0] > 100 && colour_of(&f, "L")[0] > 100, "the row");
        assert!(colour_of(&f, "T")[0] > 60 || colour_of(&f, "Y")[0] > 60, "the column");
        assert_eq!(colour_of(&f, "Esc"), [0, 0, 0], "off the cross");
        assert_eq!(run(&mut st, t0, 30, 2000, &on()), Some(black())); // fades out completely
    }

    #[test]
    fn heat_builds_with_presses_and_cools_over_the_decay() {
        let t0 = std::time::Instant::now();
        let s = Settings { decay_ms: 1000, color: [0, 0, 255], ..on() };
        let heat = Trigger { style: Style::Heatmap, ..flash() };
        let mut st = Streamer::default();
        st.press(led("W"), heat);
        let one = colour_of(&run(&mut st, t0, 0, 20, &s).unwrap(), "W");
        st.press(led("W"), heat);
        st.press(led("W"), heat);
        let three = colour_of(&run(&mut st, t0, 40, 20, &s).unwrap(), "W");
        assert!(one[2] > 0 && one[0] == 0, "warm: the key's colour {:?}", one);
        assert!(three[0] > 200, "hot: shifted to red {:?}", three);
        let cooler = colour_of(&run(&mut st, t0, 60, 400, &s).unwrap(), "W");
        assert!(cooler[0] < three[0]);
        assert_eq!(run(&mut st, t0, 460, 1200, &s), Some(black())); // cooled down within the decay
    }

    #[test]
    fn wide_keys_have_neighbours_along_their_length() {
        let n = neighbours(crate::protocol::layout());
        let names = |id: &str| -> Vec<&str> {
            n[&led(id)].iter().map(|l| crate::protocol::layout().iter().find(|k| k.led == *l).unwrap().id).collect()
        };
        let space = names("Space");
        for id in ["C", "V", "B", "N", "M", "LAlt", "RAlt"] {
            assert!(space.contains(&id), "{} not next to Space: {:?}", id, space);
        }
        let g = names("G");
        for id in ["F", "H", "T", "Y", "V", "B"] {
            assert!(g.contains(&id), "{} not next to G: {:?}", id, g);
        }
        assert!(!g.contains(&"Esc") && !g.contains(&"Space"));
        // and Space's sparkles land on different keys
        let mut seen = std::collections::HashSet::new();
        let mut glow = Glow::default();
        for _ in 0..20 {
            glow.sparkle(led("Space"), None, &n);
            seen.extend(glow.pending.drain(..).map(|p| p.0));
        }
        assert!(seen.len() >= 4, "{:?}", seen);
    }

    #[test]
    fn lock_keys_resend_the_frame_after_the_press() {
        let t0 = std::time::Instant::now();
        let mut st = Streamer::default();
        let latch = Trigger { style: Style::Latch, colour: Some([255, 176, 0]), cooldown_ms: 0 };
        st.press(led("Caps"), latch);
        assert!(run(&mut st, t0, 0, 100, &on()).is_some());
        st.press(led("Caps"), latch); // off: the keyboard may miss this frame
        st.refresh_soon(t0 + Duration::from_millis(100));
        let mut sends = Vec::new();
        let mut t = 100;
        while t < 1500 {
            if let Some(f) = st.tick(t0 + Duration::from_millis(t), Some(&black()), &on(), false) {
                assert_eq!(f, black());
                sends.push(t);
            }
            t += 10;
        }
        // the change itself, then the same frame again at about +150, +400 and +900 ms
        assert_eq!(sends.len(), 4, "{:?}", sends);
        assert!(sends[1] >= 250 && sends[3] >= 1000 && sends[3] < 1100, "{:?}", sends);
        // set_latch follows a state instead of toggling
        st.set_latch(led("Caps"), true, None);
        st.set_latch(led("Caps"), true, None);
        assert!(st.latched(led("Caps")));
        st.set_latch(led("Caps"), false, None);
        assert!(!st.latched(led("Caps")));
    }

    #[test]
    fn sparkle_lights_the_key_and_one_or_two_neighbours() {
        let t0 = std::time::Instant::now();
        let mut st = Streamer::default();
        st.press(led("G"), Trigger { style: Style::Sparkle, ..flash() });
        st.release(led("G"));
        let f = run(&mut st, t0, 0, 120, &on()).unwrap();
        let lit: Vec<&str> = crate::protocol::layout().iter().filter(|k| colour_of(&f, k.id) != [0, 0, 0]).map(|k| k.id).collect();
        assert!(lit.contains(&"G"));
        assert!((2..=3).contains(&lit.len()), "{:?}", lit);
        for id in &lit {
            assert!(["G", "F", "H", "T", "Y", "V", "B", "R", "U", "C", "N"].contains(id), "{} isn't next to G", id);
        }
        assert_eq!(run(&mut st, t0, 120, 1000, &on()), Some(black()));
    }

    #[test]
    fn latch_toggles_and_stays() {
        let t0 = std::time::Instant::now();
        let latch = Trigger { style: Style::Latch, colour: Some([255, 128, 0]), cooldown_ms: 0 };
        let mut st = Streamer::default();
        st.press(led("Caps"), latch);
        st.release(led("Caps"));
        let f = run(&mut st, t0, 0, 3000, &on()).unwrap();
        assert_eq!(colour_of(&f, "Caps"), [255, 128, 0]); // still on seconds later
        assert_eq!(run(&mut st, t0, 3000, 500, &on()), None); // and nothing more is sent while it just sits there
        st.press(led("Caps"), latch);
        assert_eq!(run(&mut st, t0, 3500, 100, &on()), Some(black())); // off again
    }

    #[test]
    fn cooldown_pulses_red_then_flashes_ready_then_ends() {
        let t0 = std::time::Instant::now();
        let s = Settings { color: [0, 255, 0], ..on() };
        let cd = Trigger { style: Style::Cooldown, colour: None, cooldown_ms: 1000 };
        let mut st = Streamer::default();
        st.press(led("Q"), cd);
        let counting = colour_of(&run(&mut st, t0, 0, 300, &s).unwrap(), "Q");
        assert!(counting[0] > 50 && counting[1] == 0, "dim red while cooling {:?}", counting);
        st.press(led("Q"), cd); // pressed again while cooling: ignored, not restarted
        let mut ready = false;
        let mut t = 300;
        while t < 1950 {
            if let Some(f) = st.tick(t0 + Duration::from_millis(t), Some(&black()), &s, false) {
                if t >= 1000 && colour_of(&f, "Q") == [0, 255, 0] {
                    ready = true;
                }
                assert!(t >= 1000 || colour_of(&f, "Q")[1] == 0, "not ready before 1 s");
            }
            t += 10;
        }
        assert!(ready, "flashes bright when ready");
        assert_eq!(run(&mut st, t0, 1950, 200, &s), None); // done (the last frame was the base)
        assert!(st.showing_frame());
    }

    #[test]
    fn excluded_keys_trigger_nothing_and_own_colours_win() {
        let mut p = Profile::new("t");
        p.reactive = Settings { style: Style::Ripple, color: [255, 255, 255], ..on() };
        p.reactive_keys = vec![
            KeyReactive::off("LShift"),
            KeyReactive::colour("W", [0, 229, 255]),
            KeyReactive { id: "Caps".into(), style: Some(Style::Latch), ..Default::default() },
        ];
        assert_eq!(trigger_for(&p, led("LShift")), None); // no style at all
        let w = trigger_for(&p, led("W")).unwrap();
        assert_eq!((w.style, w.colour), (Style::Ripple, Some([0, 229, 255]))); // the profile's style, its own colour
        assert_eq!(trigger_for(&p, led("Caps")).unwrap().style, Style::Latch);
        assert_eq!(trigger_for(&p, led("A")).unwrap().colour, None);
        // its own colour is what the effect shows, ripple included
        let t0 = std::time::Instant::now();
        let mut st = Streamer::default();
        st.press(led("W"), w);
        st.release(led("W"));
        let f = run(&mut st, t0, 0, 120, &p.reactive).unwrap();
        for id in ["W", "Q", "E", "S"] {
            let c = colour_of(&f, id);
            assert!(c == [0, 0, 0] || (c[0] == 0 && c[2] > 0), "{} {:?}: only the key's own colour", id, c);
        }
    }

    #[test]
    fn clearing_drops_latches_cooldowns_and_heat_at_once() {
        let t0 = std::time::Instant::now();
        let mut st = Streamer::default();
        st.press(led("Caps"), Trigger { style: Style::Latch, ..flash() });
        st.press(led("Q"), Trigger { style: Style::Cooldown, colour: None, cooldown_ms: 60_000 });
        st.press(led("W"), Trigger { style: Style::Heatmap, ..flash() });
        let f = run(&mut st, t0, 0, 50, &on()).unwrap();
        assert!(["Caps", "Q", "W"].iter().all(|id| colour_of(&f, id) != [0, 0, 0]));
        st.clear(); // exit or a profile switch
        assert_eq!(run(&mut st, t0, 50, 40, &on()), Some(black())); // the very next frame is the plain base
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
        let s = Settings { enabled: true, color: [255, 255, 255], fade_ms: 200, ..Settings::default() };
        let base = vec![(1u8, [0, 0, 255]), (2u8, [0, 255, 0])];
        let t0 = std::time::Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut st = Streamer::default();
        assert_eq!(st.tick(at(0), Some(&base), &s, false), None); // idle: nothing sent
        st.press(1, flash());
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
        st.press(2, flash());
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
