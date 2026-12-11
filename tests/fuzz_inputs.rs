//! Fuzzing everything a user can paste or type: the JSON parser, colour maps, profile files,
//! macro scripts and layout files. Nothing may panic, and the specific bad inputs people hit get
//! a message that says what's wrong.

use kludgekit::json::{self, Json};
use kludgekit::{macros, models, store};

/// xorshift64*: deterministic, so a failure can be reproduced.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const PIECES: &[&str] = &[
    "{", "}", "[", "]", ",", ":", "\"", "\\", "\\u", "\\ud83d", "\\ude00", "\\uZZZZ", "#", "#ZZZZZZ", "#ff8800",
    "#f80", "#12345", "\"Esc\"", "\"Q\"", "\"Space\"", "\"Knob\"", "\"per_key\"", "\"macros\"", "\"slot\"", "null",
    "true", "false", "-", "1e999", "-0", "0x10", "300", "-50", "255", " ", "\n", "\t", "é", "😀", "\u{0}", "\u{7f}",
    "text ", "keys ", "wait ", "ctrl+", "+", "shift+f1", "super+alt+delete", "f99", "wait -50", "wait 999999",
    "\"name\"", "\"family\"", "\"sonix\"", "\"usb\"", "\"0c45:8016\"", "\"keys\"", "\"led\"", "\"map\"", "\"x\"",
    "\"width\"", "\"height\"", "\"id\"",
];

fn random_text(r: &mut Rng) -> String {
    let n = r.below(40);
    (0..n).map(|_| PIECES[r.below(PIECES.len())]).collect()
}

/// A structurally valid JSON value with random shapes and contents.
fn random_json(r: &mut Rng, depth: usize) -> Json {
    match if depth > 4 { r.below(4) } else { r.below(7) } {
        0 => Json::Null,
        1 => Json::Bool(r.below(2) == 0),
        2 => Json::Num([0.0, -50.0, 255.0, 256.0, 1e300, f64::MAX, -1.5][r.below(7)]),
        3 => Json::Str(random_text(r)),
        4 | 5 => Json::Arr((0..r.below(5)).map(|_| random_json(r, depth + 1)).collect()),
        _ => Json::Obj((0..r.below(6)).map(|_| {
            let keys = ["Esc", "Q", "Space", "per_key", "macros", "keys", "lighting", "name", "slot", "script", "Knob", ""];
            (keys[r.below(keys.len())].to_string(), random_json(r, depth + 1))
        }).collect()),
    }
}

#[test]
fn random_text_never_panics_any_parser() {
    let mut r = Rng(0x5eed_1234_abcd_0001);
    for _ in 0..30_000 {
        let t = random_text(&mut r);
        let _ = json::parse(&t);
        let _ = store::parse_color_map(&t);
        let _ = store::parse_color(&t);
        let _ = macros::parse(&t);
        let _ = models::parse(&t, false);
        if let Ok(steps) = macros::parse(&t) {
            let _ = macros::actions(&steps);
        }
        let _ = macros::summary(&t);
    }
}

#[test]
fn random_json_shapes_never_panic_profile_or_colour_import() {
    let mut r = Rng(0xfeed_beef_0bad_f00d);
    for _ in 0..20_000 {
        let j = random_json(&mut r, 0);
        let text = j.to_string();
        assert_eq!(json::parse(&text).as_ref().map(|x| x.to_string()), Some(text.clone()), "writer/parser disagree");
        let _ = store::parse_color_map(&text);
        let _ = models::parse(&text, false);
        if let Json::Obj(mut items) = j {
            items.push(("name".into(), Json::Str("fuzz".into())));
            if let Some(p) = store::Profile::from_json(&Json::Obj(items)) {
                let _ = (p.keymap(), p.per_key_leds(), p.to_json(), p.uses_macros());
                for m in &p.macros {
                    let _ = macros::parse(&m.script);
                }
            }
        }
    }
}

#[test]
fn absurd_nesting_is_rejected_not_a_stack_overflow() {
    for n in [65, 1_000, 200_000] {
        assert!(json::parse(&"[".repeat(n)).is_none());
        assert!(json::parse(&format!("{}{}", "[".repeat(n), "]".repeat(n))).is_none());
        assert!(store::parse_color_map(&"{\"a\":".repeat(n)).is_err());
    }
    assert!(json::parse(&format!("{}1{}", "[".repeat(60), "]".repeat(60))).is_some()); // normal depth is fine
}

#[test]
fn bad_colour_maps_say_what_is_wrong() {
    let err = |t: &str| store::parse_color_map(t).unwrap_err();
    assert!(err(r##"{"Esc": "#ZZZZZZ"}"##).contains("Esc"));
    assert!(err(r#"{"Esc": ""}"#).contains("#ff8800"));
    assert!(err(r##"{"Esc": "#12345"}"##).contains("Esc"));
    assert!(err(r#"{"Esc": [300, 0, 0]}"#).contains("Esc"));
    assert!(err(r#"{"Esc": [1, 2]}"#).contains("Esc"));
    assert!(err(r#"{"Esc": null}"#).contains("Esc"));
    assert!(err("").contains("JSON"));
    assert!(err(r##"["#ff0000"]"##).contains("object"));
    // Missing keys: fine, only the listed keys change. Extra keys: imported for the rest, named.
    let (ok, unknown) = store::parse_color_map(r##"{"Esc": "#ff0000", "Knob": "#00ff00", "F13": "#0000ff"}"##).unwrap();
    assert_eq!(ok.len(), 1);
    assert_eq!(unknown, vec!["Knob".to_string(), "F13".to_string()]);
    let (msg, is_err) = store::import_message(1, &unknown);
    assert!(!is_err && msg.contains("Knob, F13"));
    assert!(store::import_message(0, &[]).1); // empty map is an error message, not "imported 0"
    assert!(store::import_message(0, &["Knob".into()]).0.contains("Knob"));
}

#[test]
fn bad_macro_scripts_say_what_is_wrong() {
    let err = |t: &str| macros::parse(t).unwrap_err();
    assert!(err("wait -50").contains("whole number") && err("wait -50").contains("-50"));
    assert!(err("wait").contains("e.g. wait 200"));
    assert!(err("wait 99999").contains("limited"));
    assert!(err("wait 1.5").contains("whole number"));
    assert!(err("keys ctrl+").contains("empty part"));
    assert!(err("keys +a").contains("empty part"));
    assert!(err("keys f99").contains("unknown key \"f99\""));
    assert!(err("keys hyper+x").contains("isn't a modifier"));
    assert!(err("press a").contains("isn't a step"));
    assert!(err("text naïve").contains("ï"));
    assert!(err("text ok\nkeys bogus").starts_with("line 2"));
    assert!(err(&"text a\n".repeat(201)).contains("too many steps"));
    assert!(err(&format!("text {}", "a".repeat(2001))).contains("too much text"));
    assert!(macros::parse("").unwrap().is_empty());
    assert!(macros::summary("keys nope").starts_with("problem:"));
}
