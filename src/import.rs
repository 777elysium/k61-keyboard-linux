//! Import a whole profile from JSON:
//!
//! ```json
//! {
//!   "name": "Metroid Prime",
//!   "match": { "window_class": "PrimeRecomp", "title_contains": "Metroid Prime" },
//!   "lighting": {
//!     "mode": "per_key",
//!     "base_color": "#140905",
//!     "reactive": { "enabled": true, "effect": "ripple", "color": "#39FF14", "fade_ms": 550 },
//!     "keys": { "W": "#FF5A00", "LeftShift": "#FF5A00" }
//!   }
//! }
//! ```
//!
//! Everything is checked first and every problem reported at once; the store is only changed
//! when the whole file is valid. Keys not listed get `base_color`. Key names may be KludgeKit ids
//! ("LShift"), common names ("LeftShift", "CapsLock", "Escape"), browser/evdev codes ("KeyW",
//! "KEY_W", "Digit1") or the symbol itself ("[", ";").

use crate::json::{self, Json};
use crate::protocol;
use crate::store::{self, Profile, Store, WindowRule};

const TOP_FIELDS: [&str; 3] = ["name", "match", "lighting"];
const MATCH_FIELDS: [&str; 4] = ["window_class", "title_contains", "process", "steam_app_id"];
const LIGHTING_FIELDS: [&str; 8] = ["mode", "base_color", "brightness", "speed", "direction", "reactive", "keys", "openrgb"];
const REACTIVE_FIELDS: [&str; 7] = ["enabled", "effect", "color", "fade_ms", "decay_ms", "cooldown_s", "cooldown_ms"];
const KEY_REACTIVE_FIELDS: [&str; 4] = ["color", "style", "cooldown_s", "cooldown_ms"];

fn style(v: &Json, what: &str, errs: &mut Vec<String>) -> Option<crate::reactive::Style> {
    let t = text(v, what, errs)?;
    let s = crate::reactive::Style::from_id(t);
    if s.is_none() {
        let all: Vec<&str> = crate::reactive::Style::ALL.iter().map(|s| s.id()).collect();
        errs.push(format!("{}: \"{}\" isn't a reactive style. Use {}.", what, t, all.join(", ")));
    }
    s
}

/// "cooldown_s" (seconds, may have decimals) or "cooldown_ms", in range.
fn cooldown(o: &Json, what: &str, errs: &mut Vec<String>) -> Option<u32> {
    let (min, max) = (crate::reactive::COOLDOWN_MIN_MS, crate::reactive::COOLDOWN_MAX_MS);
    let ms = match (o.get("cooldown_s"), o.get("cooldown_ms")) {
        (Some(_), Some(_)) => {
            errs.push(format!("{}: give cooldown_s or cooldown_ms, not both.", what));
            return None;
        }
        (Some(Json::Num(n)), None) if n.is_finite() => (n * 1000.0).round() as i64,
        (Some(v), None) => {
            errs.push(format!("{}.cooldown_s: {} must be a number of seconds.", what, v.to_string()));
            return None;
        }
        (None, Some(v)) => whole(v, &format!("{}.cooldown_ms", what), min as i64, max as i64, errs)?,
        (None, None) => return None,
    };
    if ms < min as i64 || ms > max as i64 {
        errs.push(format!("{}: the cooldown must be {} to {} seconds.", what, min as f32 / 1000.0, max / 1000));
        return None;
    }
    Some(ms as u32)
}
const NAME_MAX: usize = 40;

/// A checked profile, and things worth telling the user about it.
#[derive(Debug)]
pub struct Imported {
    pub profile: Profile,
    pub notes: Vec<String>,
}

/// Common names for keys, squashed (lower case, no spaces, '_' or '-').
const ALIASES: &[(&str, &[&str])] = &[
    ("Esc", &["escape", "esc"]),
    ("Backspace", &["backspace", "bksp", "back"]),
    ("Tab", &["tab"]),
    ("Caps", &["capslock", "caps"]),
    ("Enter", &["enter", "return"]),
    ("LShift", &["leftshift", "lshift", "shiftleft", "shift"]),
    ("RShift", &["rightshift", "rshift", "shiftright"]),
    ("LCtrl", &["leftctrl", "leftcontrol", "lctrl", "lcontrol", "ctrlleft", "controlleft", "ctrl", "control"]),
    ("RCtrl", &["rightctrl", "rightcontrol", "rctrl", "rcontrol", "ctrlright", "controlright"]),
    ("LAlt", &["leftalt", "lalt", "altleft", "alt"]),
    ("RAlt", &["rightalt", "ralt", "altright", "altgr"]),
    ("Win", &["win", "windows", "lwin", "leftwin", "super", "leftsuper", "lsuper", "meta", "leftmeta", "lmeta",
              "metaleft", "gui", "lgui", "leftgui", "os", "osleft"]),
    ("Menu", &["menu", "contextmenu", "app", "apps", "application", "compose"]),
    ("Fn", &["fn", "function"]),
    ("Space", &["space", "spacebar"]),
    ("Minus", &["minus", "dash", "hyphen"]),
    ("Equal", &["equal", "equals"]),
    ("LBracket", &["leftbracket", "lbracket", "bracketleft", "openbracket", "leftbrace"]),
    ("RBracket", &["rightbracket", "rbracket", "bracketright", "closebracket", "rightbrace"]),
    ("Backslash", &["backslash"]),
    ("Semicolon", &["semicolon"]),
    ("Quote", &["quote", "apostrophe", "singlequote"]),
    ("Comma", &["comma"]),
    ("Period", &["period", "dot", "fullstop"]),
    ("Slash", &["slash", "forwardslash"]),
];

const SYMBOLS: &[(&str, &str)] = &[
    ("-", "Minus"), ("=", "Equal"), ("[", "LBracket"), ("]", "RBracket"), ("\\", "Backslash"),
    (";", "Semicolon"), ("'", "Quote"), (",", "Comma"), (".", "Period"), ("/", "Slash"),
];

fn layout_key(id: &str) -> Option<&'static protocol::Key> {
    protocol::layout().iter().find(|k| k.id.eq_ignore_ascii_case(id))
}

fn squashed(id: &str) -> Option<&'static str> {
    if let Some(k) = layout_key(id) {
        return Some(k.id);
    }
    ALIASES.iter().find(|(_, names)| names.contains(&id)).and_then(|(target, _)| layout_key(target)).map(|k| k.id)
}

/// The key id for a name, alias or code: "LeftShift" → "LShift", "KEY_W" → "W", "[" → "LBracket".
pub fn key_id(name: &str) -> Option<&'static str> {
    let raw = name.trim();
    if let Some((_, id)) = SYMBOLS.iter().find(|(s, _)| *s == raw) {
        return layout_key(id).map(|k| k.id);
    }
    let s: String = raw.chars().filter(|c| !matches!(c, ' ' | '_' | '-')).collect::<String>().to_lowercase();
    if s.is_empty() {
        return None;
    }
    squashed(&s)
        .or_else(|| s.strip_prefix("key").filter(|r| !r.is_empty()).and_then(squashed)) // KeyW, KEY_W, KEY_LEFTSHIFT
        .or_else(|| s.strip_prefix("digit").filter(|r| r.len() == 1).and_then(squashed)) // Digit1
}

fn fields(v: &Json, what: &str, allowed: &[&str], errs: &mut Vec<String>) -> bool {
    let Json::Obj(items) = v else {
        errs.push(format!("{} must be a JSON object {{ \u{2026} }}.", what));
        return false;
    };
    for (k, _) in items {
        if !allowed.contains(&k.as_str()) {
            errs.push(format!("{}: unknown field \"{}\" (expected {}).", what, k, allowed.join(", ")));
        }
    }
    let mut seen = std::collections::HashSet::new();
    for (k, _) in items {
        if !seen.insert(k) {
            errs.push(format!("{}: \"{}\" appears twice.", what, k));
        }
    }
    true
}

fn colour(v: &Json, what: &str, errs: &mut Vec<String>) -> Option<[u8; 3]> {
    let parsed = match v {
        Json::Str(s) => {
            let h = s.trim().trim_start_matches('#');
            if (h.len() == 6 || h.len() == 3) && h.bytes().all(|b| b.is_ascii_hexdigit()) { store::parse_color(h) } else { None }
        }
        Json::Arr(a) if a.len() == 3 => {
            let c: Vec<u8> = a.iter().filter_map(|x| match x {
                Json::Num(n) if n.fract() == 0.0 && (0.0..=255.0).contains(n) => Some(*n as u8),
                _ => None,
            }).collect();
            if c.len() == 3 { Some([c[0], c[1], c[2]]) } else { None }
        }
        _ => None,
    };
    if parsed.is_none() {
        errs.push(format!("{}: {} isn't a colour. Use \"#RRGGBB\" (for example \"#FF5A00\").", what, v.to_string()));
    }
    parsed
}

fn whole(v: &Json, what: &str, min: i64, max: i64, errs: &mut Vec<String>) -> Option<i64> {
    match v {
        Json::Num(n) if n.fract() == 0.0 && *n >= min as f64 && *n <= max as f64 => Some(*n as i64),
        _ => {
            errs.push(format!("{}: {} must be a whole number from {} to {}.", what, v.to_string(), min, max));
            None
        }
    }
}

fn text<'a>(v: &'a Json, what: &str, errs: &mut Vec<String>) -> Option<&'a str> {
    match v {
        Json::Str(s) if !s.trim().is_empty() => Some(s.trim()),
        Json::Str(_) => {
            errs.push(format!("{} is empty.", what));
            None
        }
        _ => {
            errs.push(format!("{} must be text in quotes.", what));
            None
        }
    }
}

/// The lighting mode for a name: "per_key" (or "custom") for per-key colours, "off", or one of
/// the keyboard's effects.
fn mode(name: &str) -> Option<String> {
    let n = name.trim().to_lowercase().replace('_', "-");
    match n.as_str() {
        "per-key" | "perkey" | "custom" => Some("custom".into()),
        _ if protocol::mode_id(&n).is_some() => Some(n),
        _ => None,
    }
}

/// Check a profile file. On success nothing has been changed yet; see `add`.
pub fn parse(text_in: &str) -> Result<Imported, String> {
    let j = json::parse(text_in.trim()).ok_or("That isn't valid JSON. Check for a missing comma, quote or brace.")?;
    let mut errs = Vec::new();
    let mut notes = Vec::new();
    if !fields(&j, "The profile", &TOP_FIELDS, &mut errs) {
        return Err(errs.join("\n"));
    }

    // name
    let name = match j.get("name") {
        None => {
            errs.push("\"name\" is missing.".into());
            None
        }
        Some(v) => text(v, "name", &mut errs).map(|n| n.to_string()),
    };
    if let Some(n) = &name {
        if n.chars().count() > NAME_MAX {
            errs.push(format!("name is {} characters; the most is {}.", n.chars().count(), NAME_MAX));
        }
    }
    let mut p = Profile::new(name.as_deref().unwrap_or("imported"));

    // match
    if let Some(m) = j.get("match") {
        if fields(m, "match", &MATCH_FIELDS, &mut errs) {
            let class = m.get("window_class").and_then(|v| text(v, "match.window_class", &mut errs)).unwrap_or("");
            let title = m.get("title_contains").and_then(|v| text(v, "match.title_contains", &mut errs)).unwrap_or("");
            let rule = WindowRule { class: class.into(), title_contains: title.into() };
            if !rule.is_empty() {
                p.windows.push(rule);
            }
            let list = |key: &str, errs: &mut Vec<String>| -> Vec<String> {
                let what = format!("match.{}", key);
                match m.get(key) {
                    None => Vec::new(),
                    Some(Json::Arr(items)) => items.iter().filter_map(|v| match v {
                        Json::Num(n) if n.fract() == 0.0 && *n >= 0.0 => Some(format!("{}", *n as i64)),
                        v => text(v, &what, errs).map(String::from),
                    }).collect(),
                    Some(Json::Num(n)) if n.fract() == 0.0 && *n >= 0.0 => vec![format!("{}", *n as i64)],
                    Some(v) => text(v, &what, errs).map(|s| vec![s.to_string()]).unwrap_or_default(),
                }
            };
            p.processes = list("process", &mut errs);
            p.steam_ids = list("steam_app_id", &mut errs);
            for id in &p.steam_ids {
                if !id.bytes().all(|b| b.is_ascii_digit()) {
                    errs.push(format!("match.steam_app_id: \"{}\" isn't a Steam AppID (digits only).", id));
                }
            }
            if !p.is_bound() && m.obj().iter().all(|(_, v)| !matches!(v, Json::Str(s) if s.trim().is_empty())) {
                errs.push("match has no rules. Give a window_class, title_contains, process or steam_app_id, or leave match out.".into());
            }
        }
    }
    if p.is_bound() && name.as_deref().map(|n| n.eq_ignore_ascii_case("default")).unwrap_or(false) {
        errs.push("The default profile is used for every window nothing else matches, so it can't have match rules. Pick another name.".into());
    }

    // lighting
    match j.get("lighting") {
        None => errs.push("\"lighting\" is missing.".into()),
        Some(l) => {
            if fields(l, "lighting", &LIGHTING_FIELDS, &mut errs) {
                let base = l.get("base_color").and_then(|v| colour(v, "lighting.base_color", &mut errs));
                let mut keys: Vec<(&'static str, [u8; 3], String)> = Vec::new();
                let mut bad_keys = Vec::new();
                if let Some(k) = l.get("keys") {
                    if fields(k, "lighting.keys", &[], &mut Vec::new()) {
                        let mut seen: Vec<(&'static str, String)> = Vec::new();
                        for (kname, v) in k.obj() {
                            let what = format!("lighting.keys.{}", kname);
                            // "#FF5A00", or {"base": "#FF5A00", "reactive": "#00E5FF" | null | "inherit"}
                            let (base_c, react): (Option<[u8; 3]>, Option<crate::reactive::KeyReactive>) = match v {
                                Json::Obj(_) => {
                                    fields(v, &what, &["base", "reactive"], &mut errs);
                                    if v.get("base").is_none() && v.get("reactive").is_none() {
                                        errs.push(format!("{}: give \"base\" and/or \"reactive\".", what));
                                    }
                                    let b = v.get("base").and_then(|x| colour(x, &format!("{}.base", what), &mut errs));
                                    let rw = format!("{}.reactive", what);
                                    let mut r = match v.get("reactive") {
                                        None => None,
                                        Some(Json::Null) => Some(crate::reactive::KeyReactive { off: true, ..Default::default() }), // never triggers
                                        Some(Json::Str(t)) if t.trim().eq_ignore_ascii_case("inherit") => None,
                                        Some(o @ Json::Obj(_)) => {
                                            fields(o, &rw, &KEY_REACTIVE_FIELDS, &mut errs);
                                            Some(crate::reactive::KeyReactive {
                                                color: o.get("color").and_then(|x| colour(x, &format!("{}.color", rw), &mut errs)),
                                                style: o.get("style").and_then(|x| style(x, &format!("{}.style", rw), &mut errs)),
                                                cooldown_ms: cooldown(o, &rw, &mut errs),
                                                ..Default::default()
                                            }).filter(|k| !k.is_inherit())
                                        }
                                        Some(x) => colour(x, &rw, &mut errs).map(|c| crate::reactive::KeyReactive { color: Some(c), ..Default::default() }),
                                    };
                                    if let Some(k) = r.as_mut() {
                                        if k.cooldown_ms.is_some() && k.style.is_none() {
                                            k.style = Some(crate::reactive::Style::Cooldown); // a cooldown time means a cooldown key
                                        }
                                    }
                                    (b, r)
                                }
                                _ => (colour(v, &what, &mut errs), None),
                            };
                            match key_id(kname) {
                                None => bad_keys.push(format!("\"{}\"", kname)),
                                Some(id) => match seen.iter().find(|(other, _)| *other == id) {
                                    Some((_, first)) => errs.push(format!(
                                        "lighting.keys: \"{}\" and \"{}\" are the same key ({}). List it once.", first, kname, id)),
                                    None => {
                                        seen.push((id, kname.clone()));
                                        if let Some(c) = base_c {
                                            keys.push((id, c, kname.clone()));
                                        }
                                        if let Some(mut r) = react {
                                            r.id = id.to_string();
                                            p.reactive_keys.push(r);
                                        }
                                    }
                                },
                            }
                        }
                    }
                }
                if !bad_keys.is_empty() {
                    errs.push(format!("lighting.keys: not keys on the {}: {}. Use names like W, LShift, Caps, Space, Enter.",
                                      crate::models::current().name, bad_keys.join(", ")));
                }
                let m = match l.get("mode") {
                    Some(v) => match text(v, "lighting.mode", &mut errs) {
                        Some(name) => match mode(name) {
                            Some(m) => Some(m),
                            None => {
                                let effects: Vec<&str> = protocol::MODES.iter().map(|m| m.0).collect();
                                errs.push(format!("lighting.mode: \"{}\" isn't a mode. Use per_key, off, fire, audio, openrgb, network, or a built-in effect: {}.",
                                                  name, effects.join(", ")));
                                None
                            }
                        },
                        None => None,
                    },
                    None if base.is_some() || !keys.is_empty() => Some("custom".to_string()),
                    None => {
                        errs.push("lighting.mode is missing (for example \"per_key\").".into());
                        None
                    }
                };
                if let Some(m) = &m {
                    p.light.mode = m.clone();
                    if let Some(b) = base {
                        p.light.color = b;
                    }
                    if crate::store::uses_per_key(m) && base.is_none() && l.get("base_color").is_none() {
                        errs.push("lighting.base_color is missing. It's the colour for every key you don't list.".into());
                    }
                    if !crate::store::uses_per_key(m) && !keys.is_empty() {
                        notes.push(format!("The key colours are saved, but the \u{201c}{}\u{201d} effect doesn't show them; they show in per-key mode.", m));
                    }
                }
                if let Some(o) = l.get("openrgb") {
                    if fields(o, "lighting.openrgb", &["controller", "zone"], &mut errs) {
                        p.light.openrgb_controller = o.get("controller").and_then(|v| text(v, "lighting.openrgb.controller", &mut errs)).unwrap_or("").into();
                        p.light.openrgb_zone = o.get("zone").and_then(|v| text(v, "lighting.openrgb.zone", &mut errs)).unwrap_or("").into();
                    }
                }
                if let Some(v) = l.get("brightness") {
                    p.light.brightness = whole(v, "lighting.brightness", 0, 15, &mut errs).unwrap_or(15) as u8;
                }
                if let Some(v) = l.get("speed") {
                    p.light.speed = whole(v, "lighting.speed", 0, 15, &mut errs).unwrap_or(10) as u8;
                }
                if let Some(v) = l.get("direction") {
                    p.light.direction = whole(v, "lighting.direction", 0, 3, &mut errs).unwrap_or(0) as u8;
                }
                // every key gets a colour: the listed one, else the base colour
                if let Some(b) = base {
                    let mut filled = 0;
                    for k in protocol::layout() {
                        let c = keys.iter().find(|(id, _, _)| *id == k.id).map(|(_, c, _)| *c).unwrap_or_else(|| {
                            filled += 1;
                            b
                        });
                        p.per_key.push((k.id.to_string(), c));
                    }
                    if filled > 0 && crate::store::uses_per_key(&p.light.mode) {
                        notes.push(format!("{} key{} without a base colour of {} got lighting.base_color {}.", filled,
                                           if filled == 1 { "" } else { "s" }, if filled == 1 { "its own" } else { "their own" },
                                           store::color_hex(b).to_uppercase()));
                    }
                } else {
                    p.per_key = keys.iter().map(|(id, c, _)| (id.to_string(), *c)).collect();
                }
                if let Some(r) = l.get("reactive") {
                    if fields(r, "lighting.reactive", &REACTIVE_FIELDS, &mut errs) {
                        let d = crate::reactive::Settings::default();
                        p.reactive.enabled = match r.get("enabled") {
                            None => true, // giving a reactive block means wanting it
                            Some(Json::Bool(b)) => *b,
                            Some(v) => {
                                errs.push(format!("lighting.reactive.enabled: {} must be true or false.", v.to_string()));
                                false
                            }
                        };
                        if let Some(v) = r.get("effect") {
                            p.reactive.style = style(v, "lighting.reactive.effect", &mut errs).unwrap_or(d.style);
                        }
                        if let Some(v) = r.get("decay_ms") {
                            p.reactive.decay_ms = whole(v, "lighting.reactive.decay_ms", crate::reactive::DECAY_MIN_MS as i64,
                                                        crate::reactive::DECAY_MAX_MS as i64, &mut errs).unwrap_or(d.decay_ms as i64) as u32;
                        }
                        if let Some(ms) = cooldown(r, "lighting.reactive", &mut errs) {
                            p.reactive.cooldown_ms = ms;
                        }
                        if let Some(v) = r.get("color") {
                            p.reactive.color = colour(v, "lighting.reactive.color", &mut errs).unwrap_or(d.color);
                        }
                        if let Some(v) = r.get("fade_ms") {
                            p.reactive.fade_ms = whole(v, "lighting.reactive.fade_ms", crate::reactive::FADE_MIN_MS as i64,
                                                       crate::reactive::FADE_MAX_MS as i64, &mut errs).unwrap_or(d.fade_ms as i64) as u32;
                        }
                        if p.reactive.enabled && !crate::reactive::supported_mode(&p.light.mode) {
                            notes.push(format!("Reactive keys only work in per-key, static or off mode, not with the \u{201c}{}\u{201d} effect.",
                                               p.light.mode));
                        }
                    }
                }
            }
        }
    }
    if errs.is_empty() {
        Ok(Imported { profile: p, notes })
    } else {
        Err(errs.join("\n"))
    }
}

/// Add a checked profile to the store (in memory; save it afterwards). A profile with the same
/// name is only touched with `replace`: then its lighting, colours, reactive keys and links are
/// replaced, and its key remaps, notes and macros kept. Returns its index and notes.
pub fn add(st: &mut Store, imported: Imported, replace: bool) -> Result<(usize, Vec<String>), String> {
    let Imported { profile: p, mut notes } = imported;
    let index = match st.profiles.iter().position(|o| o.name.eq_ignore_ascii_case(&p.name)) {
        Some(i) if !replace => {
            return Err(format!("A profile called \u{201c}{}\u{201d} already exists, so nothing was imported. Replace it to update its \
                                lighting and links (its key remaps, notes and macros are kept), or change the name.", st.profiles[i].name));
        }
        Some(i) => {
            let o = &mut st.profiles[i];
            o.light = p.light;
            o.per_key = p.per_key;
            o.reactive = p.reactive;
            o.processes = p.processes;
            o.steam_ids = p.steam_ids;
            o.windows = p.windows;
            i
        }
        None if !st.name_ok(&p.name, None) => {
            return Err(format!("\u{201c}{}\u{201d} would use the same file as another profile. Change the name.", p.name));
        }
        None => {
            st.profiles.push(p);
            st.profiles.len() - 1
        }
    };
    let p = &st.profiles[index];
    if !p.windows.is_empty() {
        if !store::is_kde() {
            notes.push("Window rules switch profiles on KDE Plasma only.".into());
        } else if !st.settings.auto_switch || !st.settings.switch_on_focus {
            st.settings.auto_switch = true;
            st.settings.switch_on_focus = true;
            notes.push("Turned on switching profiles by the focused window.".into());
        }
    }
    if p.is_bound() {
        notes.insert(0, format!("Switches to it for: {}.", p.links().join("; ")));
    }
    Ok((index, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const METROID: &str = r##"{
      "name": "Metroid Prime",
      "match": { "window_class": "PrimeRecomp", "title_contains": "Metroid Prime" },
      "lighting": {
        "mode": "per_key",
        "base_color": "#140905",
        "reactive": { "enabled": true, "effect": "ripple", "color": "#39FF14", "fade_ms": 550 },
        "keys": { "W": "#FF5A00", "LeftShift": "#ff5a00" }
      }
    }"##;

    #[test]
    fn imports_the_example_and_fills_every_key() {
        let i = parse(METROID).unwrap();
        let p = &i.profile;
        assert_eq!(p.name, "Metroid Prime");
        assert_eq!(p.light.mode, "custom");
        assert_eq!(p.per_key.len(), protocol::layout().len()); // all 61 keys
        assert_eq!(p.per_key.len(), 61);
        let col = |id: &str| p.per_key.iter().find(|(k, _)| k == id).unwrap().1;
        assert_eq!(col("W"), [0xff, 0x5a, 0x00]);
        assert_eq!(col("LShift"), [0xff, 0x5a, 0x00]); // alias and lower-case hex
        assert_eq!(col("Q"), [0x14, 0x09, 0x05]); // backfilled
        assert_eq!(col("Fn"), [0x14, 0x09, 0x05]);
        assert!(p.reactive.enabled && p.reactive.style == crate::reactive::Style::Ripple);
        assert_eq!((p.reactive.color, p.reactive.fade_ms), ([0x39, 0xff, 0x14], 550));
        assert_eq!(p.windows, vec![WindowRule { class: "PrimeRecomp".into(), title_contains: "Metroid Prime".into() }]);
        assert!(i.notes.iter().any(|n| n.contains("59 keys without a base colour")), "{:?}", i.notes);
        // and it survives saving: the stored colours are lower-case hex
        let back = Profile::from_json(&p.to_json()).unwrap();
        assert_eq!(&back, p);
        assert!(p.to_json().to_string().contains("\"#ff5a00\""));
    }

    #[test]
    fn keys_can_set_reactive_colours_and_exclusions() {
        let p = parse(r##"{"name": "x", "lighting": {"mode": "per_key", "base_color": "#101010",
            "reactive": {"color": "#FFFFFF"},
            "keys": {"W": {"base": "#FF5A00", "reactive": "#00E5FF"}, "Tab": {"base": "#FF5A00", "reactive": null},
                     "LeftShift": {"reactive": null}, "A": {"base": "#00FF00", "reactive": "inherit"}, "D": "#0000ff"}}}"##).unwrap().profile;
        let col = |id: &str| p.per_key.iter().find(|(k, _)| k == id).unwrap().1;
        assert_eq!((col("W"), col("Tab"), col("LShift"), col("A")), ([255, 90, 0], [255, 90, 0], [16, 16, 16], [0, 255, 0]));
        use crate::reactive::{KeyReactive, Style, Trigger};
        assert_eq!(p.reactive_keys, vec![KeyReactive::colour("W", [0, 0xe5, 0xff]), KeyReactive::off("Tab"), KeyReactive::off("LShift")]);
        // the engine: excluded keys don't trigger, overrides use their own colour
        let led = |id: &str| crate::protocol::key_by_id(id).unwrap().led;
        assert_eq!(crate::reactive::trigger_for(&p, led("Tab")), None);
        let flash = |c| Some(Trigger { style: Style::Flash, colour: c, cooldown_ms: crate::reactive::COOLDOWN_DEFAULT_MS });
        assert_eq!(crate::reactive::trigger_for(&p, led("W")), flash(Some([0, 0xe5, 0xff])));
        assert_eq!(crate::reactive::trigger_for(&p, led("A")), flash(None)); // the profile's colour
        // and they survive saving
        assert_eq!(Profile::from_json(&p.to_json()).unwrap().reactive_keys, p.reactive_keys);
        let e = parse(r##"{"name": "x", "lighting": {"mode": "per_key", "base_color": "#000",
            "keys": {"W": {}, "E": {"base": "#zz0000"}, "R": {"glow": "#fff"}}}}"##).unwrap_err();
        for needle in ["lighting.keys.W: give", "lighting.keys.E.base", "unknown field \"glow\""] {
            assert!(e.contains(needle), "{} in {}", needle, e);
        }
    }

    #[test]
    fn keys_can_have_their_own_styles_and_cooldowns() {
        use crate::reactive::{KeyReactive, Style};
        let p = parse(r##"{"name": "x", "lighting": {"mode": "per_key", "base_color": "#101010",
            "reactive": {"effect": "heatmap", "decay_ms": 2500, "cooldown_s": 3, "color": "#FFFFFF"},
            "keys": {"Q": {"reactive": {"style": "cooldown", "cooldown_s": 8.5, "color": "#FF0000"}},
                     "E": {"reactive": {"cooldown_s": 12}},
                     "CapsLock": {"base": "#202020", "reactive": {"style": "latch", "color": "#FFB000"}},
                     "G": {"reactive": {"style": "crosshair"}}, "Tab": {"reactive": null}}}}"##).unwrap().profile;
        assert_eq!((p.reactive.style, p.reactive.decay_ms, p.reactive.cooldown_ms), (Style::Heatmap, 2500, 3000));
        assert_eq!(p.reactive_keys, vec![
            KeyReactive { id: "Q".into(), color: Some([255, 0, 0]), style: Some(Style::Cooldown), cooldown_ms: Some(8500), off: false },
            KeyReactive { id: "E".into(), style: Some(Style::Cooldown), cooldown_ms: Some(12_000), ..Default::default() }, // a time means cooldown
            KeyReactive { id: "Caps".into(), color: Some([255, 176, 0]), style: Some(Style::Latch), ..Default::default() },
            KeyReactive { id: "G".into(), style: Some(Style::Crosshair), ..Default::default() },
            KeyReactive::off("Tab"),
        ]);
        let led = |id: &str| crate::protocol::key_by_id(id).unwrap().led;
        assert_eq!(crate::reactive::trigger_for(&p, led("Q")).unwrap().cooldown_ms, 8500);
        assert_eq!(crate::reactive::trigger_for(&p, led("A")).unwrap().style, Style::Heatmap);
        assert!(crate::reactive::trigger_for(&p, led("Tab")).is_none());
        assert_eq!(Profile::from_json(&p.to_json()).unwrap().reactive_keys, p.reactive_keys);
        let e = parse(r##"{"name": "x", "lighting": {"mode": "off", "reactive": {"effect": "wobble", "cooldown_s": 0.1},
            "keys": {"Q": {"reactive": {"style": "nope", "cooldown_s": 1, "cooldown_ms": 1000, "speed": 2}}}}}"##).unwrap_err();
        for needle in ["\"wobble\" isn't a reactive style", "cooldown must be 0.5 to 600 seconds", "\"nope\"", "not both", "unknown field \"speed\""] {
            assert!(e.contains(needle), "{} in {}", needle, e);
        }
    }

    #[test]
    fn normalises_key_aliases() {
        for (name, id) in [("LeftShift", "LShift"), ("LeftCtrl", "LCtrl"), ("CapsLock", "Caps"), ("caps lock", "Caps"),
                           ("Escape", "Esc"), ("KEY_W", "W"), ("KeyW", "W"), ("Digit1", "1"), ("1", "1"),
                           ("[", "LBracket"), ("Right Alt", "RAlt"), ("Super", "Win"), ("Return", "Enter"),
                           ("KEY_LEFTSHIFT", "LShift"), ("Spacebar", "Space"), ("w", "W"), ("lshift", "LShift"), ("fn", "Fn")] {
            assert_eq!(key_id(name), Some(id), "{}", name);
        }
        for bad in ["F1", "Numpad1", "", "KEY_", "Shift2"] {
            assert_eq!(key_id(bad), None, "{}", bad);
        }
    }

    #[test]
    fn reports_every_problem_at_once() {
        let e = parse(r##"{
          "name": "",
          "match": { "titel_contains": "x" },
          "lighting": { "mode": "rainbowz", "base_color": "#12345",
                        "reactive": { "fade_ms": 99999, "effect": "glitter" },
                        "keys": { "F1": "#fff", "W": "red", "LeftShift": "#000", "LShift": "#111" } }
        }"##).unwrap_err();
        for needle in ["name is empty", "unknown field \"titel_contains\"", "\"rainbowz\" isn't a mode", "lighting.base_color",
                       "fade_ms", "\"glitter\"", "\"F1\"", "lighting.keys.W", "same key (LShift)"] {
            assert!(e.contains(needle), "missing {:?} in:\n{}", needle, e);
        }
    }

    #[test]
    fn rejects_bad_shapes_cleanly() {
        assert!(parse("not json").unwrap_err().contains("valid JSON"));
        assert!(parse("[1, 2]").unwrap_err().contains("JSON object"));
        assert!(parse(r#"{"name": "x"}"#).unwrap_err().contains("\"lighting\" is missing"));
        assert!(parse(r##"{"name": "x", "lighting": {"mode": "per_key", "keys": {"W": "#fff"}}}"##).unwrap_err().contains("base_color is missing"));
        assert!(parse(r#"{"name": "default", "match": {"process": "x"}, "lighting": {"mode": "off"}}"#).unwrap_err().contains("default profile"));
        assert!(parse(r#"{"name": "x", "match": {}, "lighting": {"mode": "off"}}"#).unwrap_err().contains("no rules"));
        assert!(parse(r#"{"name": "x", "match": {"steam_app_id": "abc"}, "lighting": {"mode": "off"}}"#).unwrap_err().contains("digits"));
        assert!(parse(r#"{"name": "x", "lighting": {"mode": "off", "brightness": 7.5}}"#).unwrap_err().contains("whole number"));
        let fire = parse(r##"{"name": "x", "lighting": {"mode": "fire", "base_color": "#140905", "speed": 12}}"##).unwrap().profile;
        assert_eq!((fire.light.mode.as_str(), fire.per_key.len(), fire.light.speed), ("fire", 61, 12));
        let o = parse(r##"{"name": "x", "lighting": {"mode": "openrgb", "base_color": "#000", "openrgb": {"controller": "LED Strip", "zone": "Front"}}}"##).unwrap().profile;
        assert_eq!((o.light.openrgb_controller.as_str(), o.light.openrgb_zone.as_str()), ("LED Strip", "Front"));
        let ok = parse(r##"{"name": "x", "match": {"steam_app_id": 2694490, "process": ["a.exe", "b"]}, "lighting": {"mode": "Static", "base_color": "#ABC"}}"##).unwrap();
        assert_eq!(ok.profile.steam_ids, vec!["2694490"]);
        assert_eq!(ok.profile.processes, vec!["a.exe", "b"]);
        assert_eq!((ok.profile.light.mode.as_str(), ok.profile.light.color), ("static", [0xaa, 0xbb, 0xcc]));
    }

    #[test]
    fn never_overwrites_without_replace() {
        let mut st = Store { settings: Default::default(), profiles: vec![Profile::new("default")] };
        let mut mine = Profile::new("Metroid Prime");
        mine.notes.push(("Q".into(), "missile".into()));
        mine.keys.push(("Caps".into(), "Esc".into()));
        st.profiles.push(mine.clone());
        let err = add(&mut st, parse(METROID).unwrap(), false).unwrap_err();
        assert!(err.contains("already exists"));
        assert_eq!(st.profiles[1], mine); // untouched
        let (i, notes) = add(&mut st, parse(METROID).unwrap(), true).unwrap();
        assert_eq!(i, 1);
        assert_eq!(st.profiles.len(), 2);
        let p = &st.profiles[1];
        assert_eq!(p.light.mode, "custom");
        assert_eq!(p.note("Q"), Some("missile")); // kept
        assert_eq!(p.keys, mine.keys);
        assert!(notes[0].contains("PrimeRecomp"));
        // a new name is added at the end
        let (j, _) = add(&mut st, parse(&METROID.replace("Metroid Prime\",\n      \"match", "Prime 2\",\n      \"match")).unwrap(), false).unwrap();
        assert_eq!((j, st.profiles[j].name.as_str()), (2, "Prime 2"));
    }
}
