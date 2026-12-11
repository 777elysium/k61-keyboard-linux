//! Software lighting effects, drawn by the helper about 30 times a second (render loop in
//! service.rs) as per-key frames:
//!
//! - **Fire**: flickering flames (deep red, orange, gold) rising from the bottom row.
//! - **Audio meter**: a spectrum of what the computer is playing (audio.rs), one band per column.
//! - **OpenRGB**: the colours of a device or zone in OpenRGB (openrgb.rs).
//!
//! Each effect is a base layer: it's drawn over the profile's per-key colours (which show through
//! where the effect is dark or silent), and reactive keys are drawn on top. With nothing to show
//! (silence, OpenRGB not running) the result is exactly the per-key colours.

use crate::store::Profile;
use std::collections::HashMap;
use std::time::Instant;

pub type Frame = Vec<(u8, [u8; 3])>;

/// Key geometry by LED: centre (x, y) in 0..1 (y = 0 at the top) and the key's row from the
/// bottom (0 = bottom row).
#[derive(Clone, Debug)]
pub struct Grid {
    pub keys: HashMap<u8, (f32, f32, usize)>,
    pub rows: usize,
}

impl Grid {
    pub fn of(layout: &[crate::protocol::Key]) -> Grid {
        let w = layout.iter().map(|k| k.x + k.w).max().unwrap_or(1).max(1) as f32;
        let h = layout.iter().map(|k| k.y + k.h).max().unwrap_or(1).max(1) as f32;
        let mut ys: Vec<u16> = layout.iter().map(|k| k.y).collect();
        ys.sort_unstable();
        ys.dedup_by(|a, b| a.abs_diff(*b) < 10); // keys within a few units share a row
        let rows = ys.len().max(1);
        let keys = layout.iter().map(|k| {
            let row_from_top = ys.iter().rposition(|y| *y <= k.y + 5).unwrap_or(0);
            (k.led, ((k.x as f32 + k.w as f32 / 2.0) / w, (k.y as f32 + k.h as f32 / 2.0) / h, rows - 1 - row_from_top))
        }).collect();
        Grid { keys, rows }
    }

    pub fn current() -> Grid {
        Grid::of(crate::protocol::layout())
    }
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

// ---------------------------------------------------------------- fire

/// Smooth value noise in three dimensions (two of space, one of time), 0..1.
fn noise(x: f32, y: f32, z: f32) -> f32 {
    fn hash(x: i32, y: i32, z: i32) -> f32 {
        let mut h = (x as u32).wrapping_mul(0x8da6_b343) ^ (y as u32).wrapping_mul(0xd816_3841) ^ (z as u32).wrapping_mul(0xcb1a_b31f);
        h ^= h >> 13;
        h = h.wrapping_mul(0x5bd1_e995);
        h ^= h >> 15;
        (h & 0xffff) as f32 / 65535.0
    }
    let (xi, yi, zi) = (x.floor() as i32, y.floor() as i32, z.floor() as i32);
    let s = |t: f32| t * t * (3.0 - 2.0 * t);
    let (fx, fy, fz) = (s(x - x.floor()), s(y - y.floor()), s(z - z.floor()));
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let corner = |dx, dy, dz| hash(xi + dx, yi + dy, zi + dz);
    let x00 = lerp(corner(0, 0, 0), corner(1, 0, 0), fx);
    let x10 = lerp(corner(0, 1, 0), corner(1, 1, 0), fx);
    let x01 = lerp(corner(0, 0, 1), corner(1, 0, 1), fx);
    let x11 = lerp(corner(0, 1, 1), corner(1, 1, 1), fx);
    lerp(lerp(x00, x10, fy), lerp(x01, x11, fy), fz)
}

/// Flame colour for a heat of 0..1: black → deep red → orange → gold.
pub fn fire_colour(heat: f32) -> [u8; 3] {
    const STOPS: [(f32, [u8; 3]); 5] = [
        (0.0, [0, 0, 0]), (0.3, [140, 8, 0]), (0.55, [235, 50, 0]), (0.8, [255, 140, 0]), (1.0, [255, 215, 70]),
    ];
    let h = heat.clamp(0.0, 1.0);
    for w in STOPS.windows(2) {
        let ((a, ca), (b, cb)) = (w[0], w[1]);
        if h <= b {
            return mix(ca, cb, (h - a) / (b - a));
        }
    }
    STOPS[4].1
}

/// Heat of a key at time `t` seconds: hottest at the bottom, with flames licking upward.
/// `speed` is the profile's 0..15.
pub fn fire_heat(x: f32, y: f32, t: f32, speed: u8) -> f32 {
    let rate = 0.6 + speed as f32 * 0.12; // how fast flames rise
    let height = 1.0 - y; // 0 at the bottom row, 1 at the top
    // two octaves scrolling upward, plus a per-column flicker
    let n = noise(x * 5.0, y * 3.0 + t * rate, t * 0.7) * 0.65 + noise(x * 11.0, y * 6.0 + t * rate * 1.8, t * 1.3) * 0.35;
    let flicker = 0.85 + 0.3 * noise(x * 7.0, 0.0, t * 3.0);
    let base = 1.05 - height * 1.25; // falls off with height
    ((base + (n - 0.5) * 0.9) * flicker).clamp(0.0, 1.0)
}

pub fn fire(grid: &Grid, base: &[(u8, [u8; 3])], t: f32, speed: u8) -> Frame {
    base.iter().map(|(led, c)| {
        let Some((x, y, _)) = grid.keys.get(led) else { return (*led, *c) };
        let heat = fire_heat(*x, *y, t, speed);
        // the per-key colours show through where the flames are low
        (*led, mix(*c, fire_colour(heat), (heat * 1.6).min(1.0)))
    }).collect()
}

// ---------------------------------------------------------------- audio meter

/// Meter colour for a row (0 = bottom) out of `rows`: green → yellow → red.
pub fn meter_colour(row: usize, rows: usize) -> [u8; 3] {
    let t = if rows <= 1 { 0.0 } else { row as f32 / (rows - 1) as f32 };
    if t < 0.5 { mix([0, 220, 60], [255, 210, 0], t * 2.0) } else { mix([255, 210, 0], [255, 20, 0], (t - 0.5) * 2.0) }
}

/// Spectrum bars: `levels` (0..1, one per band, low to high frequencies) spread across the
/// keyboard's width; each bar fills rows from the bottom. Unlit keys keep their base colour.
pub fn meter(grid: &Grid, base: &[(u8, [u8; 3])], levels: &[f32]) -> Frame {
    if levels.is_empty() {
        return base.to_vec();
    }
    base.iter().map(|(led, c)| {
        let Some((x, _, row)) = grid.keys.get(led) else { return (*led, *c) };
        let band = ((x * levels.len() as f32) as usize).min(levels.len() - 1);
        let fill = levels[band].clamp(0.0, 1.0) * grid.rows as f32; // rows lit, fractional
        let lit = (fill - *row as f32).clamp(0.0, 1.0);
        (*led, mix(*c, meter_colour(*row, grid.rows), lit))
    }).collect()
}

/// Bands for the meter: as many as the widest row has keys.
pub fn meter_bands(grid: &Grid) -> usize {
    let mut per_row: HashMap<usize, usize> = HashMap::new();
    for (_, _, row) in grid.keys.values() {
        *per_row.entry(*row).or_default() += 1;
    }
    per_row.values().copied().max().unwrap_or(14).clamp(4, 24)
}

// ---------------------------------------------------------------- OpenRGB

/// Lay a strip or matrix of OpenRGB colours over the keys. A matrix (rows of LED indexes, None
/// for gaps) is stretched over the keyboard; a strip is spread left to right.
pub fn from_leds(grid: &Grid, base: &[(u8, [u8; 3])], colours: &[[u8; 3]], matrix: Option<&crate::openrgb::Matrix>) -> Frame {
    if colours.is_empty() {
        return base.to_vec();
    }
    base.iter().map(|(led, c)| {
        let Some((x, y, _)) = grid.keys.get(led) else { return (*led, *c) };
        let idx = match matrix {
            Some(m) if m.width > 0 && m.height > 0 => {
                let col = ((x * m.width as f32) as usize).min(m.width - 1);
                let row = ((y * m.height as f32) as usize).min(m.height - 1);
                m.cells[row * m.width + col]
            }
            _ => Some(((x * colours.len() as f32) as usize).min(colours.len() - 1)),
        };
        (*led, idx.and_then(|i| colours.get(i).copied()).unwrap_or(*c))
    }).collect()
}

/// Network-strip pixels onto the keys: pixel n lights the nth LED of `strip`.
pub fn from_strip(base: &[(u8, [u8; 3])], strip: &[u8], pixels: &[[u8; 3]]) -> Frame {
    base.iter().map(|(led, c)| {
        let px = strip.iter().position(|l| l == led).and_then(|i| pixels.get(i));
        (*led, px.copied().unwrap_or(*c))
    }).collect()
}

// ---------------------------------------------------------------- the effects together

/// Draws the profile's software effect, if it has one. Owns the audio capture and the OpenRGB
/// connection, starting them when their effect is chosen and stopping them when it isn't.
pub struct Effects {
    grid: Grid,
    started: Instant,
    audio: Option<crate::audio::Meter>,
    openrgb: Option<crate::openrgb::Feed>,
    network: Option<crate::netlight::Receiver>,
    /// LEDs in network-strip order.
    strip: Vec<u8>,
}

impl Default for Effects {
    fn default() -> Self {
        Effects { grid: Grid::current(), started: Instant::now(), audio: None, openrgb: None, network: None,
                  strip: crate::netlight::strip_order(crate::protocol::layout()).iter().map(|k| k.led).collect() }
    }
}

impl Effects {
    /// The animated base for this profile now, or None when it has no software effect (or
    /// OpenRGB isn't reachable: then the per-key colours stay).
    pub fn frame(&mut self, p: &Profile, settings: &crate::store::Settings, base: &[(u8, [u8; 3])], now: Instant) -> Option<Frame> {
        if p.light.mode != "audio" {
            self.audio = None; // stops capturing
        }
        if p.light.mode != "openrgb" {
            self.openrgb = None;
        }
        if p.light.mode != "network" {
            self.network = None; // closes the ports
        }
        match p.light.mode.as_str() {
            "fire" => Some(fire(&self.grid, base, now.saturating_duration_since(self.started).as_secs_f32(), p.light.speed)),
            "audio" => {
                let bands = meter_bands(&self.grid);
                let m = self.audio.get_or_insert_with(|| crate::audio::Meter::start(bands));
                Some(meter(&self.grid, base, &m.levels(now)))
            }
            "openrgb" => {
                let want = crate::openrgb::Source {
                    host: settings.openrgb_host.clone(), port: settings.openrgb_port,
                    controller: p.light.openrgb_controller.clone(), zone: p.light.openrgb_zone.clone(),
                };
                if self.openrgb.as_ref().map(|f| f.source() != &want).unwrap_or(true) {
                    self.openrgb = Some(crate::openrgb::Feed::start(want));
                }
                let (colours, matrix) = self.openrgb.as_ref()?.latest()?;
                Some(from_leds(&self.grid, base, &colours, matrix.as_ref()))
            }
            "network" => {
                let want = crate::netlight::Config {
                    bind: settings.net_bind.clone(), ddp_port: settings.ddp_port, e131_port: settings.e131_port,
                    universe: settings.e131_universe, leds: self.strip.len(),
                };
                if self.network.as_ref().map(|r| r.config() != &want).unwrap_or(true) {
                    self.network = None; // free the ports before binding again
                    self.network = Some(crate::netlight::Receiver::start(want));
                }
                let pixels = self.network.as_ref()?.latest()?;
                Some(from_strip(base, &self.strip, &pixels))
            }
            _ => None,
        }
    }

    /// Stop capturing audio, drop the OpenRGB connection and close the network ports.
    pub fn stop(&mut self) {
        self.audio = None;
        self.openrgb = None;
        self.network = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Frame {
        crate::protocol::layout().iter().map(|k| (k.led, [20, 9, 5])).collect()
    }

    #[test]
    fn the_grid_has_five_rows_bottom_up() {
        let g = Grid::current();
        assert_eq!(g.rows, 5);
        let row = |id: &str| g.keys[&crate::protocol::key_by_id(id).unwrap().led].2;
        assert_eq!((row("Esc"), row("Q"), row("A"), row("Z"), row("Space")), (4, 3, 2, 1, 0));
        assert_eq!(meter_bands(&g), 14);
    }

    #[test]
    fn fire_is_hot_at_the_bottom_and_changes_over_time() {
        let mut bottom = 0.0;
        let mut top = 0.0;
        for i in 0..200 {
            let t = i as f32 * 0.05;
            bottom += fire_heat(0.5, 0.9, t, 10);
            top += fire_heat(0.5, 0.1, t, 10);
        }
        assert!(bottom > top * 2.0, "bottom {} top {}", bottom, top);
        let g = Grid::current();
        let a = fire(&g, &base(), 1.0, 10);
        let b = fire(&g, &base(), 1.1, 10);
        assert_ne!(a, b); // it flickers
        assert_eq!(a.len(), 61);
        // colours stay in the warm range: red is always the strongest channel
        for (_, c) in a.iter().chain(b.iter()) {
            assert!(c[0] >= c[1] && c[1] >= c[2] || c == &[20, 9, 5], "{:?}", c);
        }
        assert_eq!(fire_colour(0.0), [0, 0, 0]);
        assert_eq!(fire_colour(1.0), [255, 215, 70]);
    }

    #[test]
    fn meter_fills_from_the_bottom_and_silence_is_the_base() {
        let g = Grid::current();
        assert_eq!(meter(&g, &base(), &[0.0; 14]), base());
        let full = meter(&g, &base(), &[1.0; 14]);
        assert!(full.iter().all(|(_, c)| *c != [20, 9, 5]));
        let led = |id: &str| crate::protocol::key_by_id(id).unwrap().led;
        let lvl = meter(&g, &base(), &[0.4; 14]); // two of five rows
        let col = |f: &Frame, id: &str| f.iter().find(|(l, _)| *l == led(id)).unwrap().1;
        assert_eq!(col(&lvl, "Space"), meter_colour(0, 5));
        assert_eq!(col(&lvl, "Z"), meter_colour(1, 5));
        assert_eq!(col(&lvl, "A"), [20, 9, 5]);
        assert_eq!(meter_colour(0, 5), [0, 220, 60]);
        assert_eq!(meter_colour(4, 5), [255, 20, 0]);
    }

    #[test]
    fn openrgb_colours_spread_over_the_keys() {
        let g = Grid::current();
        let strip = [[255, 0, 0], [0, 0, 255]];
        let f = from_leds(&g, &base(), &strip, None);
        let led = |id: &str| crate::protocol::key_by_id(id).unwrap().led;
        let col = |id: &str| f.iter().find(|(l, _)| *l == led(id)).unwrap().1;
        assert_eq!((col("Esc"), col("Backspace")), ([255, 0, 0], [0, 0, 255]));
        let m = crate::openrgb::Matrix { width: 2, height: 1, cells: vec![Some(1), None] };
        let f = from_leds(&g, &base(), &strip, Some(&m));
        let col = |id: &str| f.iter().find(|(l, _)| *l == led(id)).unwrap().1;
        assert_eq!((col("Esc"), col("Backspace")), ([0, 0, 255], [20, 9, 5])); // a gap keeps the base
        assert_eq!(from_leds(&g, &base(), &[], None), base());
    }
}
