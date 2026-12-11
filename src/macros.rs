//! Software macros.
//!
//! A macro key is remapped *in the keyboard* to send one of seven spare function keys (F14–F19,
//! F24). The background helper watches the keyboard's own key reports, and when it sees one it
//! types the macro through a virtual keyboard (uinput, see `uinput.rs`). Nothing about the macro
//! is stored in the keyboard, so macros work while the helper runs on this computer.
//!
//! Why those keys: in the standard Linux keymap F13 is "Tools" (GNOME opens Settings with it),
//! F20 mutes the microphone and F21–F23 control the touchpad. F14–F18 are "Launch5–9", which
//! desktops don't bind by default, and F19 and F24 do nothing.
//!
//! A macro is a short script, one step per line:
//!   text Hello there!     types the text (US keyboard layout)
//!   keys ctrl+shift+t     presses a key combination; several combos may follow on one line
//!   wait 250              pauses, in milliseconds (up to 10000)
//!   # comment
//! Text and keys are typed as key presses, so they go to whichever window has focus.
//!
//! Each macro has a mode: run once per press, repeat while the key is held, or toggle a loop on
//! and off with each press. Repeats wait `repeat_ms` between rounds. Pressing a macro key while
//! another macro is playing stops it instead of starting a new one.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Once,
    /// Repeat while the key is held; stops on release.
    Hold,
    /// The first press starts a loop, the next press stops it.
    Toggle,
}

impl Mode {
    pub fn id(&self) -> &'static str {
        match self {
            Mode::Once => "once",
            Mode::Hold => "hold",
            Mode::Toggle => "toggle",
        }
    }
    pub fn from_id(s: &str) -> Option<Mode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "once" => Some(Mode::Once),
            "hold" => Some(Mode::Hold),
            "toggle" | "loop" => Some(Mode::Toggle),
            _ => None,
        }
    }
    pub fn label(&self) -> &'static str {
        match self {
            Mode::Once => "Run once per press",
            Mode::Hold => "Repeat while held",
            Mode::Toggle => "Toggle a loop on/off",
        }
    }
}

/// Pause between rounds of a repeating macro, in milliseconds.
pub const REPEAT_DEFAULT: u32 = 150;
pub const REPEAT_MIN: u32 = 20;
pub const REPEAT_MAX: u32 = 10_000;

/// What the helper should do about a macro key event.
#[derive(Debug, PartialEq)]
pub enum Command {
    Start { slot: u8, repeat: bool },
    Stop,
}

/// Turns macro key presses and releases into start/stop commands. `playing` is whether a macro
/// is running right now (the helper knows when one finishes).
#[derive(Default)]
pub struct Runner {
    running: Option<(u8, Mode)>,
}

impl Runner {
    pub fn event(&mut self, slot: u8, pressed: bool, mode: Mode, playing: bool) -> Option<Command> {
        if !playing {
            self.running = None;
        }
        if pressed {
            if playing {
                self.running = None;
                return Some(Command::Stop); // any macro key stops what's playing (toggles a loop off)
            }
            self.running = Some((slot, mode));
            return Some(Command::Start { slot, repeat: mode != Mode::Once });
        }
        if playing && self.running == Some((slot, Mode::Hold)) {
            self.running = None;
            return Some(Command::Stop); // released the held key
        }
        None
    }
}

/// Number of macro slots per profile.
pub const SLOTS: u8 = 7;
/// HID usage each slot's key sends: F14–F19 and F24.
pub const TRIGGERS: [u8; SLOTS as usize] = [0x69, 0x6A, 0x6B, 0x6C, 0x6D, 0x6E, 0x73];

const MAX_STEPS: usize = 200;
const MAX_TEXT: usize = 2000;
const MAX_WAIT: u32 = 10_000;

pub fn trigger_name(slot: u8) -> &'static str {
    ["F14", "F15", "F16", "F17", "F18", "F19", "F24"][(slot.clamp(1, SLOTS) - 1) as usize]
}

/// Slot (1-based) for a HID usage, if it's a macro trigger.
pub fn slot_for_usage(usage: u8) -> Option<u8> {
    TRIGGERS.iter().position(|u| *u == usage).map(|i| i as u8 + 1)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Text(String),
    /// Modifier key codes and the main key code (Linux input codes).
    Combo(Vec<u16>, u16),
    Wait(u32),
}

/// What the virtual keyboard does, in order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Down(u16),
    Up(u16),
    Sleep(u32),
}

// Linux input key codes (linux/input-event-codes.h).
pub const KEY_LEFTSHIFT: u16 = 42;
const MODS: [(&str, u16); 10] = [
    ("ctrl", 29), ("control", 29), ("shift", 42), ("alt", 56), ("super", 125), ("win", 125),
    ("meta", 125), ("altgr", 100), ("rctrl", 97), ("rshift", 54),
];

/// Named keys for `keys` steps.
pub const KEYS: [(&str, u16); 72] = [
    ("esc", 1), ("escape", 1), ("minus", 12), ("equal", 13), ("backspace", 14), ("tab", 15),
    ("enter", 28), ("return", 28), ("space", 57), ("capslock", 58),
    ("leftbrace", 26), ("rightbrace", 27), ("semicolon", 39), ("apostrophe", 40), ("grave", 41),
    ("backslash", 43), ("comma", 51), ("dot", 52), ("period", 52), ("slash", 53),
    ("f1", 59), ("f2", 60), ("f3", 61), ("f4", 62), ("f5", 63), ("f6", 64), ("f7", 65), ("f8", 66),
    ("f9", 67), ("f10", 68), ("f11", 87), ("f12", 88), ("f13", 183), ("f14", 184), ("f15", 185),
    ("f16", 186), ("f17", 187), ("f18", 188), ("f19", 189), ("f20", 190), ("f21", 191), ("f22", 192),
    ("f23", 193), ("f24", 194),
    ("printscreen", 99), ("scrolllock", 70), ("pause", 119), ("insert", 110), ("delete", 111),
    ("home", 102), ("end", 107), ("pageup", 104), ("pagedown", 109),
    ("up", 103), ("down", 108), ("left", 105), ("right", 106), ("menu", 127), ("numlock", 69),
    ("mute", 113), ("volumedown", 114), ("volumeup", 115), ("playpause", 164), ("nextsong", 163),
    ("previoussong", 165), ("stopcd", 166),
    ("leftctrl", 29), ("leftshift", 42), ("leftalt", 56), ("rightctrl", 97), ("rightalt", 100), ("leftmeta", 125),
];

const LETTERS: [u16; 26] = [30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44];
const DIGITS: [u16; 10] = [11, 2, 3, 4, 5, 6, 7, 8, 9, 10]; // 0-9

/// Key code and whether Shift is needed for one character, on a US layout.
pub fn char_key(c: char) -> Option<(u16, bool)> {
    Some(match c {
        'a'..='z' => (LETTERS[(c as u8 - b'a') as usize], false),
        'A'..='Z' => (LETTERS[(c as u8 - b'A') as usize], true),
        '0'..='9' => (DIGITS[(c as u8 - b'0') as usize], false),
        ' ' => (57, false),
        '\t' => (15, false),
        ')' => (11, true), '!' => (2, true), '@' => (3, true), '#' => (4, true), '$' => (5, true),
        '%' => (6, true), '^' => (7, true), '&' => (8, true), '*' => (9, true), '(' => (10, true),
        '-' => (12, false), '_' => (12, true), '=' => (13, false), '+' => (13, true),
        '[' => (26, false), '{' => (26, true), ']' => (27, false), '}' => (27, true),
        ';' => (39, false), ':' => (39, true), '\'' => (40, false), '"' => (40, true),
        '`' => (41, false), '~' => (41, true), '\\' => (43, false), '|' => (43, true),
        ',' => (51, false), '<' => (51, true), '.' => (52, false), '>' => (52, true),
        '/' => (53, false), '?' => (53, true),
        _ => return None,
    })
}

fn key_code(name: &str) -> Option<u16> {
    let n = name.to_ascii_lowercase();
    if n.len() == 1 {
        let c = n.chars().next()?;
        if c.is_ascii_alphanumeric() {
            return char_key(c).map(|k| k.0);
        }
    }
    KEYS.iter().find(|(k, _)| *k == n).map(|(_, c)| *c)
}

fn parse_combo(s: &str) -> Result<Step, String> {
    let parts: Vec<&str> = s.split('+').map(str::trim).collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(format!("\"{}\" has an empty part: write combinations like ctrl+shift+t", s));
    }
    let (main, mods) = parts.split_last().ok_or("empty key combination")?;
    let mut m = Vec::new();
    for p in mods {
        let code = MODS.iter().find(|(n, _)| n.eq_ignore_ascii_case(p)).map(|(_, c)| *c)
            .ok_or_else(|| format!("\"{}\" isn't a modifier (ctrl, shift, alt, super)", p))?;
        if !m.contains(&code) {
            m.push(code);
        }
    }
    let code = MODS.iter().find(|(n, _)| n.eq_ignore_ascii_case(main)).map(|(_, c)| *c)
        .or_else(|| key_code(main))
        .ok_or_else(|| format!("unknown key \"{}\" (see Script help for key names)", main))?;
    Ok(Step::Combo(m, code))
}

/// Parse a macro script. Errors name the line.
pub fn parse(script: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    let mut text_len = 0;
    for (n, raw) in script.lines().enumerate() {
        let line = raw.trim_start();
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let at = |e: String| format!("line {}: {}", n + 1, e);
        let (cmd, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        match cmd.to_ascii_lowercase().as_str() {
            "text" => {
                if let Some(c) = rest.chars().find(|c| char_key(*c).is_none()) {
                    return Err(at(format!("can't type \"{}\" (US keyboard characters only)", c)));
                }
                text_len += rest.chars().count();
                steps.push(Step::Text(rest.to_string()));
            }
            "keys" | "key" => {
                if rest.trim().is_empty() {
                    return Err(at("which keys? e.g. keys ctrl+c".into()));
                }
                for combo in rest.split_whitespace() {
                    steps.push(parse_combo(combo).map_err(at)?);
                }
            }
            "wait" => {
                let arg = rest.trim();
                let ms: u32 = arg.trim_end_matches("ms").trim().parse().map_err(|_| at(if arg.is_empty() {
                    "wait needs a number of milliseconds, e.g. wait 200".to_string()
                } else {
                    format!("wait needs a whole number of milliseconds from 0 to {}, not \"{}\"", MAX_WAIT, arg)
                }))?;
                if ms > MAX_WAIT {
                    return Err(at(format!("waits are limited to {} ms", MAX_WAIT)));
                }
                steps.push(Step::Wait(ms));
            }
            other => return Err(at(format!("\"{}\" isn't a step (use text, keys or wait)", other))),
        }
    }
    if steps.len() > MAX_STEPS {
        return Err(format!("too many steps (limit {})", MAX_STEPS));
    }
    if text_len > MAX_TEXT {
        return Err(format!("too much text (limit {} characters)", MAX_TEXT));
    }
    Ok(steps)
}

/// The key presses for a parsed macro. Every key pressed is released again.
pub fn actions(steps: &[Step]) -> Vec<Action> {
    let mut a = Vec::new();
    let tap = |a: &mut Vec<Action>, mods: &[u16], code: u16| {
        for m in mods {
            a.push(Action::Down(*m));
        }
        a.push(Action::Down(code));
        a.push(Action::Up(code));
        for m in mods.iter().rev() {
            a.push(Action::Up(*m));
        }
    };
    for s in steps {
        match s {
            Step::Text(t) => {
                for c in t.chars() {
                    if let Some((code, shift)) = char_key(c) {
                        tap(&mut a, if shift { &[KEY_LEFTSHIFT] } else { &[] }, code);
                    }
                }
            }
            Step::Combo(mods, code) => tap(&mut a, mods, *code),
            Step::Wait(ms) => a.push(Action::Sleep(*ms)),
        }
    }
    a
}

/// Something that can press and release keys: the uinput virtual keyboard, or a fake in tests.
pub trait KeySink {
    fn key(&mut self, code: u16, down: bool) -> Result<(), String>;
}

/// How a playback ended.
#[derive(Debug, PartialEq)]
pub enum Played {
    Finished,
    Cancelled,
}

/// Play actions on a sink. Every key this pressed is released before returning, whether the
/// macro finished, was cancelled (`cancel` set, checked between key presses and during waits) or
/// a key press failed halfway, so a modifier is never left held down.
pub fn play_on(sink: &mut dyn KeySink, actions: &[Action], cancel: &std::sync::atomic::AtomicBool,
               key_gap: std::time::Duration) -> Result<Played, String> {
    use std::sync::atomic::Ordering;
    let mut held: Vec<u16> = Vec::new();
    let mut result = Ok(Played::Finished);
    'run: for a in actions {
        if cancel.load(Ordering::SeqCst) {
            result = Ok(Played::Cancelled);
            break;
        }
        match *a {
            Action::Down(c) => {
                if let Err(e) = sink.key(c, true) {
                    result = Err(e);
                    break;
                }
                held.push(c);
                std::thread::sleep(key_gap);
            }
            Action::Up(c) => {
                if let Err(e) = sink.key(c, false) {
                    result = Err(e);
                    break;
                }
                held.retain(|h| *h != c);
                std::thread::sleep(key_gap);
            }
            Action::Sleep(ms) => {
                // In small steps, so a cancel doesn't wait out a long pause.
                let until = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);
                while std::time::Instant::now() < until {
                    if cancel.load(Ordering::SeqCst) {
                        result = Ok(Played::Cancelled);
                        break 'run;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10).min(until - std::time::Instant::now()));
                }
            }
        }
    }
    // Clean-up: release anything still down, newest first. Keep trying after a failure so one bad
    // write doesn't leave the other keys stuck.
    for c in held.iter().rev() {
        let _ = sink.key(*c, false);
    }
    result
}

/// Play the actions over and over with `interval` between rounds until cancelled (or `max_rounds`,
/// for tests). Keys are released after every round and on cancel, as in `play_on`.
pub fn play_repeating(sink: &mut dyn KeySink, actions: &[Action], cancel: &std::sync::atomic::AtomicBool,
                      key_gap: std::time::Duration, interval: std::time::Duration, max_rounds: Option<usize>)
                      -> Result<Played, String> {
    use std::sync::atomic::Ordering;
    let mut rounds = 0;
    loop {
        if play_on(sink, actions, cancel, key_gap)? == Played::Cancelled {
            return Ok(Played::Cancelled);
        }
        rounds += 1;
        if max_rounds.is_some_and(|m| rounds >= m) {
            return Ok(Played::Finished);
        }
        let until = std::time::Instant::now() + interval;
        while std::time::Instant::now() < until {
            if cancel.load(Ordering::SeqCst) {
                return Ok(Played::Cancelled);
            }
            std::thread::sleep(std::time::Duration::from_millis(5).min(until - std::time::Instant::now()));
        }
        if actions.is_empty() && interval.is_zero() {
            return Ok(Played::Finished); // nothing to repeat; don't spin
        }
    }
}

/// Every key code the virtual keyboard may need to send.
pub fn all_codes() -> Vec<u16> {
    let mut v: Vec<u16> = KEYS.iter().map(|k| k.1).chain(MODS.iter().map(|m| m.1))
        .chain(LETTERS).chain(DIGITS).collect();
    v.sort();
    v.dedup();
    v
}

/// HID usages currently held down, from one key report: the 8-byte boot report
/// (modifiers, reserved, six keys) or the RK61's bitmap report (ID 1, one bit per usage).
pub fn pressed_usages(report: &[u8]) -> Option<Vec<u8>> {
    match report.len() {
        8 => Some(report[2..8].iter().copied().filter(|u| *u > 3).collect()),
        n if n >= 2 && report[0] == 1 && n <= 32 => {
            let mut v = Vec::new();
            for (i, b) in report[1..].iter().enumerate() {
                for bit in 0..8 {
                    if b & (1 << bit) != 0 {
                        v.push((i * 8 + bit) as u8);
                    }
                }
            }
            Some(v)
        }
        _ => None,
    }
}

/// Turns one interface's stream of key reports into macro slot presses (one per press, not per
/// repeat). Use one per hidraw node: each interface reports only its own keys.
#[derive(Default)]
pub struct TriggerWatch {
    held: Vec<u8>,
}

impl TriggerWatch {
    /// New presses only (slot numbers).
    pub fn feed(&mut self, report: &[u8]) -> Vec<u8> {
        self.events(report).into_iter().filter(|e| e.1).map(|e| e.0).collect()
    }

    /// Presses and releases: (slot, pressed).
    pub fn events(&mut self, report: &[u8]) -> Vec<(u8, bool)> {
        let Some(now) = pressed_usages(report) else { return Vec::new() };
        let now: Vec<u8> = now.into_iter().filter(|u| slot_for_usage(*u).is_some()).collect();
        let mut ev: Vec<(u8, bool)> = self.held.iter().filter(|u| !now.contains(u))
            .filter_map(|u| slot_for_usage(*u)).map(|s| (s, false)).collect();
        ev.extend(now.iter().filter(|u| !self.held.contains(u)).filter_map(|u| slot_for_usage(*u)).map(|s| (s, true)));
        self.held = now;
        ev
    }

    /// Slots held right now (to stop "hold" macros if the keyboard goes away mid-hold).
    pub fn held_slots(&self) -> Vec<u8> {
        self.held.iter().filter_map(|u| slot_for_usage(*u)).collect()
    }
}

/// A short, readable description of a macro, for the window and the CLI.
pub fn summary(script: &str) -> String {
    match parse(script) {
        Err(e) => format!("problem: {}", e),
        Ok(s) if s.is_empty() => "empty".into(),
        Ok(s) => {
            let texts = s.iter().filter(|x| matches!(x, Step::Text(_))).count();
            let combos = s.iter().filter(|x| matches!(x, Step::Combo(..))).count();
            let waits: u32 = s.iter().map(|x| if let Step::Wait(ms) = x { *ms } else { 0 }).sum();
            let n_waits = s.iter().filter(|x| matches!(x, Step::Wait(_))).count();
            let mut parts = Vec::new();
            if texts > 0 {
                parts.push(format!("{} text", texts));
            }
            if combos > 0 {
                parts.push(format!("{} key press{}", combos, if combos == 1 { "" } else { "es" }));
            }
            if n_waits > 0 {
                parts.push(format!("{} wait{} ({} ms)", n_waits, if n_waits == 1 { "" } else { "s" }, waits));
            }
            parts.join(", ")
        }
    }
}

/// A key name for a script, from an egui-style key name ("A", "Enter", "ArrowUp", "F5").
pub fn script_key_name(egui_name: &str) -> Option<String> {
    let n = egui_name.to_ascii_lowercase();
    let mapped = match n.as_str() {
        "arrowup" => "up", "arrowdown" => "down", "arrowleft" => "left", "arrowright" => "right",
        "escape" => "esc", "pageup" => "pageup", "pagedown" => "pagedown", "minus" => "minus",
        "equals" | "plus" => "equal", "openbracket" => "leftbrace", "closebracket" => "rightbrace",
        "semicolon" => "semicolon", "quote" => "apostrophe", "backtick" => "grave", "comma" => "comma",
        "period" => "dot", "slash" => "slash", "backslash" => "backslash",
        other => other,
    };
    let mapped = mapped.strip_prefix("num").filter(|d| d.len() == 1).unwrap_or(mapped);
    key_code(mapped).map(|_| mapped.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scripts_and_reports_the_bad_line() {
        let s = parse("# greet\ntext Hi!\nkeys ctrl+shift+t enter\nwait 50ms\n").unwrap();
        assert_eq!(s, vec![
            Step::Text("Hi!".into()),
            Step::Combo(vec![29, 42], 20),
            Step::Combo(vec![], 28),
            Step::Wait(50),
        ]);
        assert!(parse("text café").unwrap_err().starts_with("line 1"));
        assert!(parse("ok\n").unwrap_err().contains("isn't a step"));
        assert!(parse("\nkeys hyper+x").unwrap_err().starts_with("line 2"));
        assert!(parse("wait 999999").unwrap_err().contains("limited"));
        assert!(parse("keys").is_err());
    }

    #[test]
    fn every_key_pressed_is_released_in_reverse_order() {
        let a = actions(&parse("keys ctrl+alt+delete\ntext A").unwrap());
        assert_eq!(a, vec![
            Action::Down(29), Action::Down(56), Action::Down(111), Action::Up(111), Action::Up(56), Action::Up(29),
            Action::Down(42), Action::Down(30), Action::Up(30), Action::Up(42),
        ]);
        for code in all_codes() {
            let downs = a.iter().filter(|x| **x == Action::Down(code)).count();
            assert_eq!(downs, a.iter().filter(|x| **x == Action::Up(code)).count());
        }
    }

    #[test]
    fn spots_trigger_keys_in_both_report_types_once_per_press() {
        let mut w = TriggerWatch::default();
        assert_eq!(w.feed(&[0, 0, 0x69, 0, 0, 0, 0, 0]), vec![1]); // F14 down
        assert_eq!(w.feed(&[0, 0, 0x69, 0x04, 0, 0, 0, 0]), Vec::<u8>::new()); // still held, A added
        assert_eq!(w.feed(&[0, 0, 0, 0, 0, 0, 0, 0]), Vec::<u8>::new()); // released
        let mut w = TriggerWatch::default(); // the bitmap interface has its own watcher
        let mut bitmap = [0u8; 16];
        bitmap[0] = 1; // report ID 1
        bitmap[1 + 0x73 / 8] |= 1 << (0x73 % 8); // F24
        assert_eq!(w.feed(&bitmap), vec![7]);
        assert_eq!(w.feed(&[0, 0, 0x3A, 0, 0, 0, 0, 0]), Vec::<u8>::new()); // F1 isn't a trigger
        assert_eq!(trigger_name(1), "F14");
        assert_eq!(slot_for_usage(0x68), None); // F13 is never used
    }

    /// A fake keyboard that records what's held and can fail on the Nth press.
    struct Fake {
        down: Vec<u16>,
        log: Vec<(u16, bool)>,
        fail_at: Option<usize>,
        presses: usize,
        cancel_after: Option<(usize, std::sync::Arc<std::sync::atomic::AtomicBool>)>,
    }

    impl Fake {
        fn new() -> Self {
            Fake { down: Vec::new(), log: Vec::new(), fail_at: None, presses: 0, cancel_after: None }
        }
    }

    impl KeySink for Fake {
        fn key(&mut self, code: u16, down: bool) -> Result<(), String> {
            self.presses += 1;
            if let Some((n, flag)) = &self.cancel_after {
                if self.presses >= *n {
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
            if down && self.fail_at == Some(self.presses) {
                return Err("device went away".into());
            }
            self.log.push((code, down));
            if down {
                self.down.push(code);
            } else {
                self.down.retain(|c| *c != code);
            }
            Ok(())
        }
    }

    const GAP: std::time::Duration = std::time::Duration::ZERO;

    #[test]
    fn modifiers_are_released_when_a_key_press_fails_mid_macro() {
        use std::sync::atomic::AtomicBool;
        let acts = actions(&parse("keys ctrl+c shift+f1\ntext Hi").unwrap());
        // Fail on every possible press in turn: nothing may ever be left down.
        for n in 1..=acts.len() {
            let mut k = Fake::new();
            k.fail_at = Some(n);
            let r = play_on(&mut k, &acts, &AtomicBool::new(false), GAP);
            assert!(k.down.is_empty(), "keys stuck after failing at press {}: {:?}", n, k.down);
            if acts.iter().filter(|a| matches!(a, Action::Down(_))).count() > 0 && r.is_err() {
                assert_eq!(r.unwrap_err(), "device went away");
            }
        }
    }

    #[test]
    fn modifiers_are_released_when_a_macro_is_cancelled() {
        use std::sync::{atomic::AtomicBool, Arc};
        let acts = actions(&parse("keys ctrl+shift+t\nwait 5000\nkeys ctrl+v").unwrap());
        for n in 1..=4 {
            let flag = Arc::new(AtomicBool::new(false));
            let mut k = Fake::new();
            k.cancel_after = Some((n, flag.clone())); // cancel right after press n (ctrl and shift are down)
            let t = std::time::Instant::now();
            assert_eq!(play_on(&mut k, &acts, &flag, GAP), Ok(Played::Cancelled));
            assert!(k.down.is_empty(), "stuck after cancelling at {}: {:?}", n, k.down);
            assert!(t.elapsed() < std::time::Duration::from_secs(1)); // didn't sit out the 5 s wait
        }
        // Cancelled during the wait: the second combo never starts.
        let flag = Arc::new(AtomicBool::new(false));
        let mut k = Fake::new();
        let f2 = flag.clone();
        let h = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(100)); f2.store(true, std::sync::atomic::Ordering::SeqCst); });
        assert_eq!(play_on(&mut k, &acts, &flag, GAP), Ok(Played::Cancelled));
        h.join().unwrap();
        assert!(!k.log.contains(&(47, true))); // V never pressed
        assert!(k.down.is_empty());
    }

    #[test]
    fn a_finished_macro_leaves_nothing_down() {
        let mut k = Fake::new();
        let acts = actions(&parse("keys ctrl+c shift+f1 super+alt+delete\ntext Hello, World!").unwrap());
        assert_eq!(play_on(&mut k, &acts, &std::sync::atomic::AtomicBool::new(false), GAP), Ok(Played::Finished));
        assert!(k.down.is_empty());
        assert_eq!(k.log.iter().filter(|e| e.1).count(), k.log.iter().filter(|e| !e.1).count());
    }

    #[test]
    fn hold_repeats_until_release_and_toggle_until_the_next_press() {
        let mut r = Runner::default();
        // Hold: press starts a repeating run, release stops it.
        assert_eq!(r.event(3, true, Mode::Hold, false), Some(Command::Start { slot: 3, repeat: true }));
        assert_eq!(r.event(3, false, Mode::Hold, true), Some(Command::Stop));
        // Toggle: press starts, release does nothing, next press stops.
        assert_eq!(r.event(2, true, Mode::Toggle, false), Some(Command::Start { slot: 2, repeat: true }));
        assert_eq!(r.event(2, false, Mode::Toggle, true), None);
        assert_eq!(r.event(2, true, Mode::Toggle, true), Some(Command::Stop));
        assert_eq!(r.event(2, false, Mode::Toggle, false), None);
        // Once: runs once; pressing during playback stops it; release does nothing.
        assert_eq!(r.event(1, true, Mode::Once, false), Some(Command::Start { slot: 1, repeat: false }));
        assert_eq!(r.event(1, false, Mode::Once, true), None);
        assert_eq!(r.event(5, true, Mode::Hold, true), Some(Command::Stop)); // another key stops it
        // Releasing a different key than the held one doesn't stop the hold.
        assert_eq!(r.event(4, true, Mode::Hold, false), Some(Command::Start { slot: 4, repeat: true }));
        assert_eq!(r.event(6, false, Mode::Once, true), None);
    }

    #[test]
    fn trigger_watch_reports_releases() {
        let mut w = TriggerWatch::default();
        assert_eq!(w.events(&[0, 0, 0x69, 0x6A, 0, 0, 0, 0]), vec![(1, true), (2, true)]);
        assert_eq!(w.held_slots(), vec![1, 2]);
        assert_eq!(w.events(&[0, 0, 0x6A, 0, 0, 0, 0, 0]), vec![(1, false)]);
        assert_eq!(w.events(&[0, 0, 0, 0, 0, 0, 0, 0]), vec![(2, false)]);
    }

    #[test]
    fn repeating_play_loops_releases_keys_and_stops_promptly() {
        use std::sync::{atomic::{AtomicBool, Ordering}, Arc};
        let acts = actions(&parse("keys shift+1 2").unwrap());
        let mut k = Fake::new();
        let r = play_repeating(&mut k, &acts, &AtomicBool::new(false), GAP, std::time::Duration::ZERO, Some(5));
        assert_eq!(r, Ok(Played::Finished));
        assert_eq!(k.log.iter().filter(|e| **e == (3, true)).count(), 5); // "2" pressed once per round
        assert!(k.down.is_empty());
        // Cancelled from another thread during the pause between rounds.
        let flag = Arc::new(AtomicBool::new(false));
        let f2 = flag.clone();
        let h = std::thread::spawn(move || { std::thread::sleep(std::time::Duration::from_millis(120)); f2.store(true, Ordering::SeqCst); });
        let mut k = Fake::new();
        let t = std::time::Instant::now();
        let r = play_repeating(&mut k, &acts, &flag, GAP, std::time::Duration::from_millis(50), None);
        h.join().unwrap();
        assert_eq!(r, Ok(Played::Cancelled));
        assert!(t.elapsed() < std::time::Duration::from_millis(400));
        assert!(k.down.is_empty());
        // A key failing mid-loop ends it with nothing held.
        let mut k = Fake::new();
        k.fail_at = Some(7);
        assert!(play_repeating(&mut k, &acts, &AtomicBool::new(false), GAP, std::time::Duration::ZERO, None).is_err());
        assert!(k.down.is_empty());
    }

    #[test]
    fn summary_counts_every_kind_of_step() {
        assert_eq!(summary("text hi\nwait 500\nkeys enter\nwait 250"), "1 text, 1 key press, 2 waits (750 ms)");
        assert_eq!(summary(""), "empty");
    }

    #[test]
    fn maps_recorded_key_names() {
        assert_eq!(script_key_name("ArrowUp").as_deref(), Some("up"));
        assert_eq!(script_key_name("F5").as_deref(), Some("f5"));
        assert_eq!(script_key_name("Num7").as_deref(), Some("7"));
        assert_eq!(script_key_name("A").as_deref(), Some("a"));
        assert_eq!(script_key_name("BrowserBack"), None);
    }
}
