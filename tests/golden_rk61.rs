//! Golden tests for the RK61 (Sonix, 0c45:8016): the exact bytes the app sends for a set of sample
//! profiles, the key layout and the remap targets. The numbers were recorded from the app before
//! the keyboard-family restructure, so any change to what reaches a real RK61 fails here.

use kludgekit::protocol::{self, build_frame, build_keymap_section, build_light_section};
use kludgekit::store::Profile;

/// FNV-1a, 64-bit: a stable fingerprint without extra dependencies.
fn fnv(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn profile(json: &str) -> Profile {
    Profile::from_json(&kludgekit::json::parse(json).unwrap()).unwrap()
}

/// Every key painted a different colour and every remappable key remapped, cycling through all
/// targets: exercises every key id, LED number, key-map position and target record.
fn everything() -> Profile {
    let mut p = profile(r#"{"name":"all","lighting":{"mode":"custom","brightness":11}}"#);
    let targets = protocol::targets();
    for (i, k) in protocol::layout().iter().enumerate() {
        p.per_key.push((k.id.to_string(), [i as u8, 255 - i as u8, (i * 7) as u8]));
        if k.pos.is_some() {
            p.keys.push((k.id.to_string(), targets[(i * 5) % targets.len()].0.clone()));
        }
    }
    p
}

fn sections(p: &Profile) -> (u64, u64, u64) {
    let light = build_light_section(&p.light.to_light(), &p.per_key_leds());
    let keys = build_keymap_section(&p.keymap());
    let frame = build_frame(&p.per_key_leds());
    (fnv(&light), fnv(&keys), fnv(&frame))
}

#[test]
fn rk61_bytes_are_unchanged() {
    let breath = profile(
        r##"{"name":"b","lighting":{"mode":"breath","color":"#ff8000","brightness":9,"speed":4},
            "keys":{"Caps":"Esc","Menu":"Play / Pause","RCtrl":"Disabled"}}"##,
    );
    let off = profile(r#"{"name":"o","lighting":{"mode":"off"}}"#);
    let scroll = profile(r#"{"name":"s","lighting":{"mode":"scrolling","random":true,"direction":2}}"#);
    let got = [sections(&everything()), sections(&breath), sections(&off), sections(&scroll)];
    for (i, g) in got.iter().enumerate() {
        println!("profile {}: {:#018x}, {:#018x}, {:#018x}", i, g.0, g.1, g.2);
    }
    assert_eq!(got, GOLDEN_SECTIONS);
}

#[test]
fn rk61_layout_and_targets_are_unchanged() {
    let layout: String = protocol::layout().iter().map(|k| {
        format!("{}|{}|{:?}|{}|{}|{}|{}|{:?}|{};", k.id, k.label, k.code, k.x, k.y, k.w, k.h, k.pos, k.led)
    }).collect();
    let targets: String = protocol::targets().iter().map(|t| format!("{}|{}|{:?};", t.0, t.1, t.2)).collect();
    println!("layout {:#018x}, targets {:#018x}", fnv(layout.as_bytes()), fnv(targets.as_bytes()));
    assert_eq!((fnv(layout.as_bytes()), fnv(targets.as_bytes())), GOLDEN_LAYOUT_TARGETS);
}

const GOLDEN_SECTIONS: [(u64, u64, u64); 4] = [
    (0x5ea737a05bf2efaf, 0xb52e328ba64b8e4e, 0x32f1b58d8f06c9b1),
    (0x1ae96fd81f9f7117, 0xfb2f10abfbe039eb, 0x7da144b97d054b25),
    (0xfb7e4b98bc998774, 0x94fa53e2ce890260, 0x7da144b97d054b25),
    (0x69dfa193d89a17d3, 0x94fa53e2ce890260, 0x7da144b97d054b25),
];
const GOLDEN_LAYOUT_TARGETS: (u64, u64) = (0x6a94478e0a432a6a, 0x4805c5c8ec02f660);
