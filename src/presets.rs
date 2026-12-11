//! Static per-key layout generators for the profile editor. These only build colour lists;
//! nothing here touches the keyboard.

use crate::protocol::{layout, Key};

pub type Rgb = [u8; 3];
pub type PerKey = Vec<(String, Rgb)>;

/// Modifier keys for the two-tone split.
pub const MODIFIERS: [&str; 13] = ["Tab", "Caps", "LShift", "RShift", "LCtrl", "RCtrl", "Win", "LAlt", "RAlt",
                                   "Menu", "Fn", "Enter", "Backspace"];
pub const ACCENTS: [&str; 2] = ["Esc", "Space"];

pub struct Theme {
    pub name: &'static str,
    pub alphas: Rgb,
    pub modifiers: Rgb,
    pub accents: Rgb,
}

pub const THEMES: [Theme; 4] = [
    Theme { name: "Cyberpunk", alphas: [0x6A, 0x00, 0xF4], modifiers: [0x00, 0xF5, 0xD4], accents: [0xFF, 0x00, 0x7F] },
    Theme { name: "Amber", alphas: [0xFF, 0xB6, 0x42], modifiers: [0x8A, 0x5A, 0x00], accents: [0xFF, 0xFF, 0xFF] },
    Theme { name: "Modern Dolch", alphas: [0xD8, 0xDE, 0xE9], modifiers: [0x4C, 0x56, 0x6A], accents: [0xFF, 0x4F, 0x79] },
    Theme { name: "Botanical", alphas: [0x7F, 0xB0, 0x69], modifiers: [0x2D, 0x47, 0x39], accents: [0xF4, 0xF9, 0xF4] },
];

fn all(f: impl Fn(&Key) -> Rgb) -> PerKey {
    layout().iter().map(|k| (k.id.to_string(), f(k))).collect()
}

/// Alphas / modifiers / accents.
pub fn two_tone(alphas: Rgb, modifiers: Rgb, accents: Rgb) -> PerKey {
    all(|k| {
        if ACCENTS.contains(&k.id) {
            accents
        } else if MODIFIERS.contains(&k.id) {
            modifiers
        } else {
            alphas
        }
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Orientation {
    Horizontal,
    Vertical,
    Diagonal,
}

impl Orientation {
    pub const ALL: [Orientation; 3] = [Orientation::Horizontal, Orientation::Vertical, Orientation::Diagonal];
    pub fn label(&self) -> &'static str {
        match self {
            Orientation::Horizontal => "Horizontal (left \u{2192} right)",
            Orientation::Vertical => "Vertical (top \u{2192} bottom)",
            Orientation::Diagonal => "Diagonal (top-left \u{2192} bottom-right)",
        }
    }
}

/// A key's place on the 5 × 14 grid of a 60% board (row 0-4, column 0-13), from its centre.
pub fn grid_pos(k: &Key) -> (u8, u8) {
    let row = ((k.y as f32 + k.h as f32 / 2.0) / 210.0 * 5.0).floor().clamp(0.0, 4.0) as u8;
    let col = ((k.x as f32 + k.w as f32 / 2.0) / 632.0 * 14.0).floor().clamp(0.0, 13.0) as u8;
    (row, col)
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let ch = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t).round().clamp(0.0, 255.0) as u8;
    [ch(0), ch(1), ch(2)]
}

/// Two-colour linear gradient over the grid.
pub fn gradient(start: Rgb, end: Rgb, o: Orientation) -> PerKey {
    all(|k| {
        let (row, col) = grid_pos(k);
        let (x, y) = (col as f32 / 13.0, row as f32 / 4.0);
        let t = match o {
            Orientation::Horizontal => x,
            Orientation::Vertical => y,
            Orientation::Diagonal => (x + y) / 2.0,
        };
        mix(start, end, t)
    })
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Highlights {
    pub wasd: bool,
    pub numbers: bool,
    pub left_mods: bool,
    pub arrows: bool,
}

impl Default for Highlights {
    fn default() -> Self {
        Highlights { wasd: true, numbers: true, left_mods: true, arrows: false }
    }
}

pub const WASD: [&str; 4] = ["W", "A", "S", "D"];
pub const NUMBERS: [&str; 5] = ["1", "2", "3", "4", "5"];
pub const LEFT_MODS: [&str; 5] = ["Tab", "Caps", "LShift", "LCtrl", "LAlt"];
/// The keys that turn into arrows with Fn on a 60% board.
pub const ARROWS: [&str; 4] = ["RAlt", "Menu", "RCtrl", "RShift"];

/// Dim base colour everywhere, highlight colour on the chosen gaming keys.
/// `base_brightness` is 0-100 %, so unused keys can stay dim while highlights stay bright.
pub fn gaming(base: Rgb, base_brightness: u8, highlight: Rgb, h: Highlights) -> PerKey {
    let f = base_brightness.min(100) as f32 / 100.0;
    let dim = [(base[0] as f32 * f).round() as u8, (base[1] as f32 * f).round() as u8, (base[2] as f32 * f).round() as u8];
    all(|k| {
        let on = (h.wasd && WASD.contains(&k.id)) || (h.numbers && NUMBERS.contains(&k.id))
            || (h.left_mods && LEFT_MODS.contains(&k.id)) || (h.arrows && ARROWS.contains(&k.id));
        if on { highlight } else { dim }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colour(p: &PerKey, id: &str) -> Rgb {
        p.iter().find(|(k, _)| k == id).unwrap().1
    }

    #[test]
    fn every_generator_covers_all_61_keys() {
        assert_eq!(two_tone([1; 3], [2; 3], [3; 3]).len(), 61);
        assert_eq!(gradient([0; 3], [255; 3], Orientation::Diagonal).len(), 61);
        assert_eq!(gaming([9; 3], 50, [255; 3], Highlights::default()).len(), 61);
    }

    #[test]
    fn two_tone_groups() {
        let p = two_tone([1; 3], [2; 3], [3; 3]);
        assert_eq!(colour(&p, "Q"), [1; 3]);
        assert_eq!(colour(&p, "RShift"), [2; 3]);
        assert_eq!(colour(&p, "Fn"), [2; 3]);
        assert_eq!(colour(&p, "Space"), [3; 3]);
        assert_eq!(colour(&p, "Esc"), [3; 3]);
    }

    #[test]
    fn grid_and_gradient_ends() {
        assert_eq!(grid_pos(crate::protocol::key_by_id("Esc").unwrap()), (0, 0));
        assert_eq!(grid_pos(crate::protocol::key_by_id("Fn").unwrap()), (4, 13));
        assert_eq!(grid_pos(crate::protocol::key_by_id("A").unwrap()).0, 2);
        let h = gradient([0, 0, 0], [200, 100, 0], Orientation::Horizontal);
        assert_eq!(colour(&h, "Esc"), [0, 0, 0]);
        assert_eq!(colour(&h, "Backspace"), [200, 100, 0]);
        let v = gradient([0, 0, 0], [200, 100, 0], Orientation::Vertical);
        assert_eq!(colour(&v, "Backspace"), [0, 0, 0]);
        assert_eq!(colour(&v, "Space"), [200, 100, 0]);
        let d = gradient([0, 0, 0], [200, 100, 0], Orientation::Diagonal);
        assert_eq!(colour(&d, "Esc"), [0, 0, 0]);
        assert_eq!(colour(&d, "Fn"), [200, 100, 0]);
    }

    #[test]
    fn gaming_dims_the_rest() {
        let p = gaming([200, 100, 50], 10, [255, 0, 0], Highlights { wasd: true, numbers: false, left_mods: false, arrows: true });
        assert_eq!(colour(&p, "W"), [255, 0, 0]);
        assert_eq!(colour(&p, "Menu"), [255, 0, 0]);
        assert_eq!(colour(&p, "1"), [20, 10, 5]);
    }
}
