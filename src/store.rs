//! Settings and per-game profiles on disk:
//!   ~/.config/kludgekit/settings.json          (Windows: %APPDATA%\kludgekit\settings.json)
//!   ~/.config/kludgekit/profiles/<name>.json   one file per profile, "default" first
//!   ~/.config/kludgekit/layouts/*.json         extra keyboard layouts (see models.rs)
//! Settings from before the rename (~/.config/rk61-rgb) are copied over once.
//! Profiles from the earlier versions (~/.config/rk61-lighting/profiles.json) are imported once.

use crate::json::{self, Json};
use crate::protocol::{self, Light};
use std::path::PathBuf;

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
}

/// $XDG_CONFIG_HOME, or ~/.config (the same rule as `dirs::config_dir()` on Linux).
pub fn xdg_config() -> PathBuf {
    std::env::var("XDG_CONFIG_HOME").ok().filter(|s| !s.is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
}

/// Remember which profile was last sent to the keyboard (by the window, the helper or the command
/// line), so the app knows which profile's edits should go to the keyboard.
pub fn record_showing(name: &str) {
    let _ = write_atomic(&config_dir().join("showing.txt"), name);
}

/// The profile last sent to the keyboard, if known.
pub fn showing() -> Option<String> {
    std::fs::read_to_string(config_dir().join("showing.txt")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The layout being simulated (KLUDGEKIT_SIMULATE=<layout id>): no keyboard is touched, and
/// settings live in their own folder so nothing real changes.
pub fn simulating() -> Option<String> {
    std::env::var("KLUDGEKIT_SIMULATE").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub fn config_dir() -> PathBuf {
    match simulating() {
        Some(id) => real_config_dir().join("simulated").join(file_name(&id)),
        None => real_config_dir(),
    }
}

/// The settings folder outside simulation (user layout files live here in both).
pub fn real_config_dir() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into())).join("kludgekit")
    } else {
        xdg_config().join("kludgekit")
    }
}

/// Where settings lived when the app was called "RK61 Keyboard".
fn pre_rename_dir() -> PathBuf {
    real_config_dir().with_file_name("rk61-rgb")
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else if e.file_name() != "device.lock" {
            std::fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

/// A fingerprint of the settings files (names, sizes, modification times), so the window can tell
/// when the command line or the helper changed them and reload instead of overwriting them.
pub fn disk_stamp() -> u64 {
    let dir = config_dir();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("profiles")).into_iter().flatten().flatten()
        .map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
    files.push(dir.join("settings.json"));
    files.sort();
    let mut text = String::new();
    for f in files {
        if let Ok(m) = std::fs::metadata(&f) {
            let t = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
            text.push_str(&format!("{}|{}|{};", f.display(), m.len(), t));
        }
    }
    crate::device::fingerprint(text.as_bytes())
}

/// Marker: KludgeKit has written settings to a keyboard on this computer at least once. Until then
/// the helper leaves the keyboard alone at login, so a fresh install never overwrites lighting the
/// user hasn't chosen in the app.
pub fn written_marker() -> PathBuf {
    config_dir().join("written-to-keyboard")
}

pub fn has_written() -> bool {
    written_marker().exists()
}

pub fn mark_written() {
    if !has_written() {
        let _ = std::fs::create_dir_all(config_dir());
        let _ = std::fs::write(written_marker(), "");
    }
}

/// Copy settings and profiles from before the rename, once. The old folder is left as it was,
/// so going back to an older version still finds its settings.
pub fn migrate_old_config() {
    if simulating().is_some() {
        return;
    }
    let (new, old) = (config_dir(), pre_rename_dir());
    if !new.exists() && old.is_dir() {
        let tmp = new.with_file_name("kludgekit.migrating");
        let _ = std::fs::remove_dir_all(&tmp);
        if copy_dir(&old, &tmp).is_ok() {
            let _ = std::fs::write(tmp.join("written-to-keyboard"), ""); // the old app wrote to it
            let _ = std::fs::rename(&tmp, &new);
        }
    }
}

fn old_config_dir() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into())).join("RK61 Keyboard")
    } else {
        xdg_config().join("rk61-lighting")
    }
}

/// "#ff8800", "ff8800" or the short form "#f80".
pub fn parse_color(c: &str) -> Option<[u8; 3]> {
    let h = c.trim().trim_start_matches('#');
    if !h.is_ascii() {
        return None;
    }
    if h.len() == 3 {
        let long: String = h.chars().flat_map(|ch| [ch, ch]).collect();
        return parse_color(&long);
    }
    if h.len() != 6 {
        return None;
    }
    let mut out = [0u8; 3];
    for i in 0..3 {
        out[i] = u8::from_str_radix(&h[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

pub fn color_hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

// ---------------------------------------------------------------- profile

/// Effects the helper draws on this computer, frame by frame (render loop in service.rs).
/// The keyboard shows the per-key colours underneath them.
pub const SOFTWARE_MODES: [&str; 4] = ["fire", "audio", "openrgb", "network"];

pub fn is_software(mode: &str) -> bool {
    SOFTWARE_MODES.contains(&mode)
}

/// Lighting that uses the per-key colours as its resting colours.
pub fn uses_per_key(mode: &str) -> bool {
    mode == "custom" || is_software(mode)
}

#[derive(Clone, Debug, PartialEq)]
pub struct LightSettings {
    pub mode: String, // a built-in effect name, "custom" (per-key colours), "off" or a software effect
    pub color: [u8; 3],
    pub random: bool,
    pub brightness: u8,
    pub speed: u8,
    pub direction: u8,
    /// OpenRGB mode: the controller (by name) and zone (empty = the whole device) to copy.
    pub openrgb_controller: String,
    pub openrgb_zone: String,
}

impl Default for LightSettings {
    fn default() -> Self {
        LightSettings { mode: "static".into(), color: [0x6c, 0x8c, 0xff], random: false,
                        brightness: 15, speed: 10, direction: 0, openrgb_controller: String::new(), openrgb_zone: String::new() }
    }
}

impl LightSettings {
    pub fn from_json(j: &Json) -> Self {
        let d = LightSettings::default();
        LightSettings {
            mode: j.get("mode").and_then(|v| v.str()).filter(|m| protocol::mode_id(m).is_some())
                .map(String::from).unwrap_or(d.mode),
            color: j.get("color").and_then(|v| v.str()).and_then(parse_color).unwrap_or(d.color),
            random: j.get("random").and_then(|v| v.boolean()).unwrap_or(false),
            brightness: j.get("brightness").and_then(|v| v.int()).unwrap_or(15).clamp(0, 15) as u8,
            speed: j.get("speed").and_then(|v| v.int()).unwrap_or(10).clamp(0, 15) as u8,
            direction: j.get("direction").and_then(|v| v.int()).unwrap_or(0).clamp(0, 3) as u8,
            openrgb_controller: j.get("openrgb").and_then(|o| o.get("controller")).and_then(|v| v.str()).unwrap_or("").to_string(),
            openrgb_zone: j.get("openrgb").and_then(|o| o.get("zone")).and_then(|v| v.str()).unwrap_or("").to_string(),
        }
    }
    pub fn to_json(&self) -> Json {
        json::obj(vec![
            ("mode", json::s(&self.mode)),
            ("color", json::s(&color_hex(self.color))),
            ("random", Json::Bool(self.random)),
            ("brightness", json::n(self.brightness as i64)),
            ("speed", json::n(self.speed as i64)),
            ("direction", json::n(self.direction as i64)),
            ("openrgb", json::obj(vec![("controller", json::s(&self.openrgb_controller)), ("zone", json::s(&self.openrgb_zone))])),
        ])
    }
    pub fn to_light(&self) -> Light {
        Light {
            mode: protocol::mode_id(&self.mode).unwrap_or(1),
            rgb: self.color,
            random: self.random,
            brightness: self.brightness,
            speed: self.speed,
            direction: self.direction,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Macro {
    pub slot: u8,
    pub name: String,
    pub script: String,
    pub mode: crate::macros::Mode,
    /// Pause between rounds when repeating (hold / toggle), in milliseconds.
    pub repeat_ms: u32,
}

/// What to tell the user after importing a colour map; `None` when nothing was imported at all
/// (then the message is an error).
pub fn import_message(imported: usize, unknown: &[String]) -> (String, bool) {
    let not_keys = if unknown.is_empty() { String::new() } else { format!(" Not keys on this keyboard: {}.", unknown.join(", ")) };
    match imported {
        0 if unknown.is_empty() => ("The colour map is empty: nothing to import.".into(), true),
        0 => (format!("Nothing imported.{}", not_keys), true),
        n => (format!("Imported {} key colour{} into the preview. Press \u{201c}Apply per-key colours\u{201d} to send them.{}",
                      n, if n == 1 { "" } else { "s" }, not_keys), false),
    }
}

/// Parse a pasted colour map: `{"Esc": "#ff0000", "Q": "00ff88", "Space": [0, 128, 255]}`, or a
/// whole profile file (its "per_key" is used). Keys match by id or by keycap label. Returns the
/// colours and any names that aren't keys on this keyboard.
pub fn parse_color_map(text: &str) -> Result<(Vec<(String, [u8; 3])>, Vec<String>), String> {
    let j = json::parse(text.trim()).ok_or("That isn't valid JSON. Expected something like {\"Esc\": \"#ff0000\"}.")?;
    let map = match j.get("per_key") {
        Some(pk) => pk,
        None => &j,
    };
    let Json::Obj(items) = map else { return Err("Expected a JSON object of key names and colours.".into()) };
    let (mut colours, mut unknown) = (Vec::new(), Vec::new());
    for (name, v) in items {
        let key = protocol::key_by_id(name)
            .or_else(|| protocol::layout().iter().find(|k| k.label.eq_ignore_ascii_case(name)));
        let colour = match v {
            Json::Str(s) => parse_color(s),
            Json::Arr(a) if a.len() == 3 => {
                let c: Vec<u8> = a.iter().filter_map(|x| x.int()).filter(|n| (0..=255).contains(n)).map(|n| n as u8).collect();
                if c.len() == 3 { Some([c[0], c[1], c[2]]) } else { None }
            }
            _ => None,
        };
        match (key, colour) {
            (Some(k), Some(c)) => {
                colours.retain(|(id, _): &(String, [u8; 3])| id != k.id);
                colours.push((k.id.to_string(), c));
            }
            (Some(_), None) => return Err(format!("\"{}\": colours look like \"#ff8800\" or [255, 136, 0].", name)),
            (None, _) => unknown.push(name.clone()),
        }
    }
    Ok((colours, unknown))
}

/// A profile's per-key colours as a readable JSON map, one key per line, in keyboard order.
pub fn color_map_json(per_key: &[(String, [u8; 3])]) -> String {
    let lines: Vec<String> = protocol::layout().iter()
        .filter_map(|k| per_key.iter().find(|(id, _)| id == k.id).map(|(id, c)| (id, c)))
        .map(|(id, c)| format!("  {}: {}", json::s(id).to_string(), json::s(&color_hex(*c)).to_string()))
        .collect();
    if lines.is_empty() { "{}".into() } else { format!("{{\n{}\n}}", lines.join(",\n")) }
}

/// Longest macro name, in characters.
pub const MACRO_NAME_MAX: usize = 30;

/// Longest key note, in characters.
pub const NOTE_MAX: usize = 40;

/// Switch to a profile when the focused window matches (KDE focus switching). Empty parts match
/// anything; a rule always has at least one part.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct WindowRule {
    /// The window class (KWin's resourceClass), compared without regard to case.
    pub class: String,
    /// Text the window title contains, without regard to case.
    pub title_contains: String,
}

impl WindowRule {
    pub fn is_empty(&self) -> bool {
        self.class.trim().is_empty() && self.title_contains.trim().is_empty()
    }

    pub fn matches(&self, class: &str, title: &str) -> bool {
        if self.is_empty() {
            return false;
        }
        let c = self.class.trim();
        let t = self.title_contains.trim().to_lowercase();
        (c.is_empty() || class.trim().eq_ignore_ascii_case(c)) && (t.is_empty() || title.to_lowercase().contains(&t))
    }

    pub fn describe(&self) -> String {
        match (self.class.trim(), self.title_contains.trim()) {
            (c, "") => format!("window class \u{201c}{}\u{201d}", c),
            ("", t) => format!("title contains \u{201c}{}\u{201d}", t),
            (c, t) => format!("window class \u{201c}{}\u{201d} and title contains \u{201c}{}\u{201d}", c, t),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    pub light: LightSettings,
    /// Per-key colours (key id, colour), shown when light.mode == "custom".
    pub per_key: Vec<(String, [u8; 3])>,
    /// Key remaps (key id, target name).
    pub keys: Vec<(String, String)>,
    /// Notes shown on keys in the app, e.g. "grenade" (key id, text). Never sent to the keyboard.
    pub notes: Vec<(String, String)>,
    /// Software macros by slot (1–7); a key set to "Macro N" plays slot N. See macros.rs.
    pub macros: Vec<Macro>,
    /// Pressed keys flash a colour and fade back (run by the helper; see reactive.rs).
    pub reactive: crate::reactive::Settings,
    /// Per-key reactive settings: Some(colour) flashes that colour instead of the profile's,
    /// None means the key doesn't trigger. Keys not listed use the profile's.
    pub reactive_keys: Vec<crate::reactive::KeyReactive>,
    /// Switch to this profile when one of these processes runs (Linux), or Steam game IDs.
    pub processes: Vec<String>,
    pub steam_ids: Vec<String>,
    /// Switch to this profile when the focused window matches one of these (KDE).
    pub windows: Vec<WindowRule>,
}

impl Profile {
    pub fn new(name: &str) -> Profile {
        Profile { name: name.into(), light: LightSettings::default(), per_key: Vec::new(), keys: Vec::new(),
                  notes: Vec::new(), macros: Vec::new(), reactive: Default::default(), reactive_keys: Vec::new(), processes: Vec::new(),
                  steam_ids: Vec::new(), windows: Vec::new() }
    }

    pub fn is_bound(&self) -> bool {
        !self.processes.is_empty() || !self.steam_ids.is_empty() || !self.windows.is_empty()
    }

    /// Every link, for lists: "soh.exe, steam:2694490, window class “x”".
    pub fn links(&self) -> Vec<String> {
        self.processes.iter().cloned()
            .chain(self.steam_ids.iter().map(|s| format!("steam:{}", s)))
            .chain(self.windows.iter().map(|w| w.describe()))
            .collect()
    }

    pub fn from_json(j: &Json) -> Option<Profile> {
        let name = j.get("name").and_then(|v| v.str())?.trim().to_string();
        if name.is_empty() {
            return None;
        }
        let mut per_key = Vec::new();
        for (id, c) in j.get("per_key").map(|v| v.obj()).unwrap_or(&[]) {
            if let (Some(k), Some(rgb)) = (protocol::key_by_id(id), c.str().and_then(parse_color)) {
                per_key.push((k.id.to_string(), rgb));
            }
        }
        let names: Vec<String> = protocol::all_targets().into_iter().map(|t| t.0).collect();
        let mut keys = Vec::new();
        for (id, t) in j.get("keys").map(|v| v.obj()).unwrap_or(&[]) {
            if let (Some(k), Some(t)) = (protocol::key_by_id(id), t.str()) {
                if k.pos.is_some() && names.iter().any(|n| n == t) {
                    keys.push((k.id.to_string(), t.to_string()));
                }
            }
        }
        let mut notes = Vec::new();
        for (id, t) in j.get("notes").map(|v| v.obj()).unwrap_or(&[]) {
            if let (Some(k), Some(t)) = (protocol::key_by_id(id), t.str()) {
                let t: String = t.trim().chars().take(NOTE_MAX).collect();
                if !t.is_empty() {
                    notes.push((k.id.to_string(), t));
                }
            }
        }
        let mut macros: Vec<Macro> = Vec::new();
        if let Some(Json::Arr(items)) = j.get("macros") {
            for m in items {
                let slot = m.get("slot").and_then(|v| v.int()).unwrap_or(0);
                let script = m.get("script").and_then(|v| v.str()).unwrap_or("").to_string();
                if (1..=crate::macros::SLOTS as i64).contains(&slot) && !macros.iter().any(|o| o.slot as i64 == slot) {
                    let name: String = m.get("name").and_then(|v| v.str()).unwrap_or("").trim()
                        .chars().take(MACRO_NAME_MAX).collect();
                    let mode = m.get("mode").and_then(|v| v.str()).and_then(crate::macros::Mode::from_id).unwrap_or_default();
                    let repeat_ms = m.get("repeat_ms").and_then(|v| v.int()).unwrap_or(crate::macros::REPEAT_DEFAULT as i64)
                        .clamp(crate::macros::REPEAT_MIN as i64, crate::macros::REPEAT_MAX as i64) as u32;
                    macros.push(Macro { slot: slot as u8, name, script, mode, repeat_ms });
                }
            }
            macros.sort_by_key(|m| m.slot);
        }
        let list = |key: &str| -> Vec<String> {
            match j.get("bind").and_then(|b| b.get(key)) {
                Some(Json::Arr(items)) => items.iter().filter_map(|v| match v {
                    Json::Str(s) => Some(s.trim().to_string()),
                    Json::Num(n) => Some(format!("{}", *n as i64)),
                    _ => None,
                }).filter(|s| !s.is_empty()).collect(),
                _ => Vec::new(),
            }
        };
        Some(Profile {
            name,
            light: j.get("lighting").map(LightSettings::from_json).unwrap_or_default(),
            per_key,
            keys,
            notes,
            macros,
            reactive: {
                let d = crate::reactive::Settings::default();
                match j.get("reactive") {
                    Some(r) => crate::reactive::Settings {
                        enabled: r.get("enabled").and_then(|v| v.boolean()).unwrap_or(false),
                        color: r.get("color").and_then(|v| v.str()).and_then(parse_color).unwrap_or(d.color),
                        fade_ms: r.get("fade_ms").and_then(|v| v.int()).unwrap_or(d.fade_ms as i64)
                            .clamp(crate::reactive::FADE_MIN_MS as i64, crate::reactive::FADE_MAX_MS as i64) as u32,
                        // "style"; files from before styles only have "ripple"
                        style: r.get("style").and_then(|v| v.str()).and_then(crate::reactive::Style::from_id)
                            .unwrap_or(if r.get("ripple").and_then(|v| v.boolean()).unwrap_or(false) {
                                crate::reactive::Style::Ripple
                            } else {
                                crate::reactive::Style::Flash
                            }),
                        decay_ms: r.get("decay_ms").and_then(|v| v.int()).unwrap_or(d.decay_ms as i64)
                            .clamp(crate::reactive::DECAY_MIN_MS as i64, crate::reactive::DECAY_MAX_MS as i64) as u32,
                        cooldown_ms: r.get("cooldown_ms").and_then(|v| v.int()).unwrap_or(d.cooldown_ms as i64)
                            .clamp(crate::reactive::COOLDOWN_MIN_MS as i64, crate::reactive::COOLDOWN_MAX_MS as i64) as u32,
                    },
                    None => d,
                }
            },
            reactive_keys: {
                use crate::reactive::{KeyReactive, Style};
                let mut v: Vec<KeyReactive> = Vec::new();
                for (id, c) in j.get("reactive").and_then(|r| r.get("keys")).map(|k| k.obj()).unwrap_or(&[]) {
                    let Some(k) = protocol::key_by_id(id) else { continue };
                    // null = no trigger; "#hex" = own colour; {"color", "style", "cooldown_ms"}
                    let setting = match c {
                        Json::Null => Some(KeyReactive::off(k.id)),
                        Json::Str(s) => parse_color(s).map(|c| KeyReactive::colour(k.id, c)),
                        Json::Obj(_) => Some(KeyReactive {
                            id: k.id.to_string(),
                            off: false,
                            color: c.get("color").and_then(|v| v.str()).and_then(parse_color),
                            style: c.get("style").and_then(|v| v.str()).and_then(Style::from_id),
                            cooldown_ms: c.get("cooldown_ms").and_then(|v| v.int()).map(|n| {
                                n.clamp(crate::reactive::COOLDOWN_MIN_MS as i64, crate::reactive::COOLDOWN_MAX_MS as i64) as u32
                            }),
                        }).filter(|k| !k.is_inherit()),
                        _ => None,
                    };
                    if let Some(s) = setting {
                        v.retain(|o| o.id != k.id);
                        v.push(s);
                    }
                }
                v
            },
            processes: list("process"),
            steam_ids: list("steam_app_id"),
            windows: match j.get("bind").and_then(|b| b.get("windows")) {
                Some(Json::Arr(items)) => items.iter().map(|w| WindowRule {
                    class: w.get("window_class").and_then(|v| v.str()).unwrap_or("").trim().to_string(),
                    title_contains: w.get("title_contains").and_then(|v| v.str()).unwrap_or("").trim().to_string(),
                }).filter(|w| !w.is_empty()).collect(),
                _ => Vec::new(),
            },
        })
    }

    pub fn to_json(&self) -> Json {
        let strs = |v: &[String]| Json::Arr(v.iter().map(|s| json::s(s)).collect());
        json::obj(vec![
            ("name", json::s(&self.name)),
            ("lighting", self.light.to_json()),
            ("per_key", Json::Obj(self.per_key.iter().map(|(k, c)| (k.clone(), json::s(&color_hex(*c)))).collect())),
            ("keys", Json::Obj(self.keys.iter().map(|(k, t)| (k.clone(), json::s(t))).collect())),
            ("notes", Json::Obj(self.notes.iter().map(|(k, t)| (k.clone(), json::s(t))).collect())),
            ("reactive", json::obj(vec![
                ("enabled", Json::Bool(self.reactive.enabled)), ("color", json::s(&color_hex(self.reactive.color))),
                ("fade_ms", Json::Num(self.reactive.fade_ms as f64)),
                ("style", json::s(self.reactive.style.id())),
                // for older builds, which only know ripple on/off
                ("ripple", Json::Bool(self.reactive.style == crate::reactive::Style::Ripple)),
                ("decay_ms", json::n(self.reactive.decay_ms as i64)),
                ("cooldown_ms", json::n(self.reactive.cooldown_ms as i64)),
                ("keys", Json::Obj(self.reactive_keys.iter().map(|k| {
                    let v = if k.off {
                        Json::Null
                    } else if k.style.is_none() && k.cooldown_ms.is_none() && k.color.is_some() {
                        json::s(&color_hex(k.color.unwrap())) // the plain form older builds read too
                    } else {
                        let mut f = Vec::new();
                        if let Some(c) = k.color {
                            f.push(("color", json::s(&color_hex(c))));
                        }
                        if let Some(st) = k.style {
                            f.push(("style", json::s(st.id())));
                        }
                        if let Some(ms) = k.cooldown_ms {
                            f.push(("cooldown_ms", json::n(ms as i64)));
                        }
                        json::obj(f)
                    };
                    (k.id.clone(), v)
                }).collect())),
            ])),
            ("macros", Json::Arr(self.macros.iter().map(|m| json::obj(vec![
                ("slot", Json::Num(m.slot as f64)), ("name", json::s(&m.name)), ("script", json::s(&m.script)),
                ("mode", json::s(m.mode.id())), ("repeat_ms", Json::Num(m.repeat_ms as f64)),
            ])).collect())),
            ("bind", json::obj(vec![
                ("process", strs(&self.processes)), ("steam_app_id", strs(&self.steam_ids)),
                ("windows", Json::Arr(self.windows.iter().map(|w| json::obj(vec![
                    ("window_class", json::s(&w.class)), ("title_contains", json::s(&w.title_contains)),
                ])).collect())),
            ])),
        ])
    }

    /// Fingerprints of the (lighting, key-map) sections this profile sends, to compare with what
    /// the keyboard last accepted (device::written).
    pub fn hardware_fingerprints(&self) -> (u64, u64) {
        let light = protocol::build_light_section(&self.light.to_light(), &self.per_key_leds());
        let keys = protocol::build_keymap_section(&self.keymap());
        (crate::device::fingerprint(&light), crate::device::fingerprint(&keys))
    }

    pub fn macro_slot(&self, slot: u8) -> Option<&Macro> {
        self.macros.iter().find(|m| m.slot == slot)
    }

    /// Set or clear (empty name and script) a macro slot. Keeps its mode and repeat interval.
    pub fn set_macro(&mut self, slot: u8, name: &str, script: &str) {
        let (mode, repeat_ms) = self.macro_slot(slot).map(|m| (m.mode, m.repeat_ms))
            .unwrap_or((crate::macros::Mode::Once, crate::macros::REPEAT_DEFAULT));
        self.macros.retain(|m| m.slot != slot);
        let name: String = name.trim().chars().take(MACRO_NAME_MAX).collect();
        if !name.is_empty() || !script.trim().is_empty() {
            self.macros.push(Macro { slot, name, script: script.to_string(), mode, repeat_ms });
            self.macros.sort_by_key(|m| m.slot);
        }
    }

    /// Change how a macro runs (no-op for an empty slot).
    pub fn set_macro_mode(&mut self, slot: u8, mode: crate::macros::Mode, repeat_ms: u32) {
        if let Some(m) = self.macros.iter_mut().find(|m| m.slot == slot) {
            m.mode = mode;
            m.repeat_ms = repeat_ms.clamp(crate::macros::REPEAT_MIN, crate::macros::REPEAT_MAX);
        }
    }

    /// Whether any key plays a macro (the helper must run for that).
    pub fn uses_macros(&self) -> bool {
        self.keys.iter().any(|(_, t)| t.starts_with("Macro "))
    }

    /// How a target shows in the window: "Macro 2" becomes "Macro 2: Build order" when named.
    pub fn target_label(&self, target: &str) -> String {
        let slot = target.strip_prefix("Macro ").and_then(|n| n.parse::<u8>().ok());
        match slot.and_then(|s| self.macro_slot(s)).filter(|m| !m.name.is_empty()) {
            Some(m) => format!("{}: {}", target, m.name),
            None => target.to_string(),
        }
    }

    pub fn note(&self, id: &str) -> Option<&str> {
        self.notes.iter().find(|(k, _)| k == id).map(|(_, t)| t.as_str())
    }

    /// "Reset all keys": back to the default layout, and drop every key note too.
    /// Per-key colours are lighting, so they stay.
    pub fn reset_keys(&mut self) {
        self.keys.clear();
        self.notes.clear();
    }

    /// (LED position, colour) for the device.
    pub fn per_key_leds(&self) -> Vec<(u8, [u8; 3])> {
        if !uses_per_key(&self.light.mode) {
            return Vec::new();
        }
        self.per_key.iter().filter_map(|(id, c)| protocol::key_by_id(id).map(|k| (k.led, *c))).collect()
    }

    /// (key-mapping position, record) for the device.
    pub fn keymap(&self) -> Vec<(u8, [u8; 4])> {
        self.keys.iter().filter_map(|(id, t)| {
            let k = protocol::key_by_id(id)?;
            Some((k.pos?, protocol::target_record(t)?))
        }).collect()
    }
}

// ---------------------------------------------------------------- settings

#[derive(Clone, Debug, PartialEq)]
pub struct Idle {
    pub enabled: bool,
    pub minutes: u32,
    pub brightness: u8,
}

impl Default for Idle {
    fn default() -> Self {
        Idle { enabled: false, minutes: 5, brightness: 2 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub active: String,
    pub idle: Idle,
    pub auto_switch: bool,
    /// Show the helper's icon in the system tray.
    pub tray: bool,
    /// Start the helper at login: it applies the profile at login and when the keyboard is
    /// plugged in, and runs macros, game switching, idle dimming and the tray icon.
    pub start_at_login: bool,
    /// Automatic switching follows the focused window (KDE Plasma) instead of running games.
    pub switch_on_focus: bool,
    /// Where OpenRGB's SDK server listens (OpenRGB lighting mode).
    pub openrgb_host: String,
    pub openrgb_port: u16,
    /// Network lighting (DDP / E1.31 receiver): address to listen on, ports (0 = off), universe.
    pub net_bind: String,
    pub ddp_port: u16,
    pub e131_port: u16,
    pub e131_universe: u16,
    /// Show game data from connectors (Slay the Spire) on the keys.
    pub game_data: bool,
    /// Ship of Harkinian's program (AppImage), for Launch Ship of Harkinian.
    pub soh_path: String,
}

pub const OPENRGB_HOST: &str = "127.0.0.1";
pub const OPENRGB_PORT: u16 = 6742;

/// Running in a KDE Plasma session (where focus switching works).
pub fn is_kde() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").map(|d| d.to_uppercase().split(':').any(|p| p == "KDE")).unwrap_or(false)
}

impl Default for Settings {
    fn default() -> Self {
        Settings { active: "default".into(), idle: Idle::default(), auto_switch: false, tray: true, start_at_login: true,
                   switch_on_focus: is_kde(), openrgb_host: OPENRGB_HOST.into(), openrgb_port: OPENRGB_PORT,
                   net_bind: crate::netlight::BIND.into(), ddp_port: crate::netlight::DDP_PORT,
                   e131_port: crate::netlight::E131_PORT, e131_universe: 1, game_data: true,
                   soh_path: String::new() }
    }
}

impl Store {
    /// The background helper runs (and starts at login) unless it's switched off in Settings.
    pub fn wants_service(&self) -> bool {
        self.settings.start_at_login
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Store {
    pub settings: Settings,
    pub profiles: Vec<Profile>, // "default" is always first
}

fn file_name(profile: &str) -> String {
    let s: String = profile.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '_' }).collect();
    if s.is_empty() { "profile".into() } else { s }
}

impl Store {
    pub fn load() -> Store {
        migrate_old_config();
        let dir = config_dir();
        let mut settings = Settings::default();
        if let Some(j) = std::fs::read_to_string(dir.join("settings.json")).ok().and_then(|t| json::parse(&t)) {
            settings.active = j.get("active").and_then(|v| v.str()).unwrap_or("default").to_string();
            if let Some(i) = j.get("idle") {
                settings.idle = Idle {
                    enabled: i.get("enabled").and_then(|v| v.boolean()).unwrap_or(false),
                    minutes: i.get("minutes").and_then(|v| v.int()).unwrap_or(5).clamp(2, 120) as u32,
                    brightness: i.get("brightness").and_then(|v| v.int()).unwrap_or(2).clamp(0, 15) as u8,
                };
            }
            settings.auto_switch = j.get("auto_switch").and_then(|v| v.boolean()).unwrap_or(false);
            settings.tray = j.get("tray").and_then(|v| v.boolean()).unwrap_or(true);
            settings.start_at_login = j.get("start_at_login").and_then(|v| v.boolean()).unwrap_or(true);
            // Not chosen yet (or dropped by an older build): follow the focused window on KDE Plasma.
            settings.switch_on_focus = match j.get("switch_on").and_then(|v| v.str()) {
                Some(v) => v == "focused",
                None => is_kde(),
            };
            settings.game_data = j.get("game_data").and_then(|v| v.boolean()).unwrap_or(true);
            settings.soh_path = j.get("soh_path").and_then(|v| v.str()).unwrap_or("").to_string();
            if let Some(n) = j.get("network") {
                settings.net_bind = n.get("bind").and_then(|v| v.str()).map(str::trim).filter(|h| !h.is_empty())
                    .unwrap_or(crate::netlight::BIND).to_string();
                let port = |k: &str, d: u16| n.get(k).and_then(|v| v.int()).filter(|p| (0..=65535).contains(p)).map(|p| p as u16).unwrap_or(d);
                settings.ddp_port = port("ddp_port", crate::netlight::DDP_PORT);
                settings.e131_port = port("e131_port", crate::netlight::E131_PORT);
                settings.e131_universe = n.get("universe").and_then(|v| v.int()).filter(|u| (1..=63999).contains(u)).unwrap_or(1) as u16;
            }
            if let Some(o) = j.get("openrgb") {
                settings.openrgb_host = o.get("host").and_then(|v| v.str()).map(str::trim).filter(|h| !h.is_empty())
                    .unwrap_or(OPENRGB_HOST).to_string();
                settings.openrgb_port = o.get("port").and_then(|v| v.int()).filter(|p| (1..=65535).contains(p))
                    .unwrap_or(OPENRGB_PORT as i64) as u16;
            }
        }
        let mut profiles = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir.join("profiles")) {
            let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path())
                .filter(|p| p.extension().map(|e| e == "json").unwrap_or(false)).collect();
            files.sort();
            for f in files {
                if let Some(p) = std::fs::read_to_string(&f).ok().and_then(|t| json::parse(&t)).and_then(|j| Profile::from_json(&j)) {
                    if !profiles.iter().any(|q: &Profile| q.name.eq_ignore_ascii_case(&p.name)) {
                        profiles.push(p);
                    }
                }
            }
        }
        let mut store = Store { settings, profiles };
        if store.profiles.is_empty() {
            store.import_old();
        }
        store.normalise();
        store
    }

    /// Import profiles saved by the earlier versions of the app.
    fn import_old(&mut self) {
        let Some(j) = std::fs::read_to_string(old_config_dir().join("profiles.json")).ok().and_then(|t| json::parse(&t)) else { return };
        let mut first = true;
        for (name, p) in j.get("profiles").map(|v| v.obj()).unwrap_or(&[]) {
            let mut prof = Profile::new(if first { "default" } else { name });
            if !first {
                prof.name = name.clone();
            }
            prof.light = p.get("light").map(LightSettings::from_json).unwrap_or_default();
            for (code, t) in p.get("keys").map(|v| v.obj()).unwrap_or(&[]) {
                if let (Ok(c), Some(t)) = (code.parse::<u8>(), t.str()) {
                    if let Some(k) = protocol::key_by_code(c) {
                        prof.keys.push((k.id.to_string(), t.to_string()));
                    }
                }
            }
            if first && name != "Default" && name != "default" {
                // keep the user's first profile as "default", and its old name too
                let mut copy = prof.clone();
                copy.name = name.clone();
                self.profiles.push(prof);
                self.profiles.push(copy);
            } else {
                self.profiles.push(prof);
            }
            first = false;
        }
        if let Some(a) = j.get("active").and_then(|v| v.str()) {
            self.settings.active = if a.eq_ignore_ascii_case("default") { "default".into() } else { a.to_string() };
        }
        if let Some(i) = j.get("idle") {
            self.settings.idle.enabled = i.get("enabled").and_then(|v| v.boolean()).unwrap_or(false);
            self.settings.idle.minutes = i.get("minutes").and_then(|v| v.int()).unwrap_or(5).clamp(2, 120) as u32;
            self.settings.idle.brightness = i.get("brightness").and_then(|v| v.int()).unwrap_or(2).clamp(0, 15) as u8;
        }
    }

    /// "default" exists and comes first, and the active profile exists.
    fn normalise(&mut self) {
        match self.profiles.iter().position(|p| p.name.eq_ignore_ascii_case("default")) {
            Some(0) => {}
            Some(i) => {
                let p = self.profiles.remove(i);
                self.profiles.insert(0, p);
            }
            None => self.profiles.insert(0, Profile::new("default")),
        }
        if !self.has(&self.settings.active.clone()) {
            self.settings.active = self.profiles[0].name.clone();
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = config_dir();
        let pdir = dir.join("profiles");
        std::fs::create_dir_all(&pdir).map_err(|e| e.to_string())?;
        let s = &self.settings;
        let settings = json::obj(vec![
            ("active", json::s(&s.active)),
            ("idle", json::obj(vec![("enabled", Json::Bool(s.idle.enabled)), ("minutes", json::n(s.idle.minutes as i64)),
                                    ("brightness", json::n(s.idle.brightness as i64))])),
            ("auto_switch", Json::Bool(s.auto_switch)),
            ("tray", Json::Bool(s.tray)),
            ("start_at_login", Json::Bool(s.start_at_login)),
            ("switch_on", json::s(if s.switch_on_focus { "focused" } else { "running" })),
            ("openrgb", json::obj(vec![("host", json::s(&s.openrgb_host)), ("port", json::n(s.openrgb_port as i64))])),
            ("game_data", Json::Bool(s.game_data)),
            ("soh_path", json::s(&s.soh_path)),
            ("network", json::obj(vec![("bind", json::s(&s.net_bind)), ("ddp_port", json::n(s.ddp_port as i64)),
                                       ("e131_port", json::n(s.e131_port as i64)), ("universe", json::n(s.e131_universe as i64))])),
        ]);
        write_atomic(&dir.join("settings.json"), &settings.to_string())?;
        let mut keep = Vec::new();
        for p in &self.profiles {
            let f = pdir.join(format!("{}.json", file_name(&p.name)));
            write_atomic(&f, &p.to_json().to_string())?;
            keep.push(f);
        }
        // remove files of deleted or renamed profiles
        if let Ok(entries) = std::fs::read_dir(&pdir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.extension().map(|x| x == "json").unwrap_or(false) && !keep.contains(&p) {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        Ok(())
    }

    pub fn has(&self, name: &str) -> bool {
        self.profiles.iter().any(|p| p.name.eq_ignore_ascii_case(name))
    }

    pub fn get(&self, name: &str) -> Option<&Profile> {
        self.profiles.iter().find(|p| p.name.eq_ignore_ascii_case(name))
    }

    pub fn active(&self) -> &Profile {
        self.get(&self.settings.active).unwrap_or(&self.profiles[0])
    }

    /// Profile names must be unique, non-empty and give unique file names.
    pub fn name_ok(&self, name: &str, except: Option<&str>) -> bool {
        let n = name.trim();
        !n.is_empty() && n.chars().count() <= 40
            && !self.profiles.iter().any(|p| {
                Some(p.name.as_str()) != except && (p.name.eq_ignore_ascii_case(n) || file_name(&p.name) == file_name(n))
            })
    }
}

fn write_atomic(path: &std::path::Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod note_tests {
    use super::*;

    #[test]
    fn notes_survive_save_and_load() {
        let mut p = Profile::new("game");
        p.notes.push(("Q".into(), "grenade".into()));
        p.notes.push(("Nope".into(), "unknown key".into()));
        p.notes.push(("E".into(), "x".repeat(60)));
        let back = Profile::from_json(&p.to_json()).unwrap();
        assert_eq!(back.note("Q"), Some("grenade"));
        assert_eq!(back.note("Nope"), None); // unknown keys are dropped
        assert_eq!(back.note("E").unwrap().chars().count(), NOTE_MAX);
        assert!(back.keymap().is_empty() && back.per_key_leds().is_empty()); // notes never reach the keyboard
    }

    #[test]
    fn reset_keys_clears_remaps_and_notes_but_not_colours() {
        let mut p = Profile::from_json(&json::parse(
            r##"{"name":"game","keys":{"Caps":"Esc"},"per_key":{"W":"#ff0000"},"notes":{"Q":"grenade"}}"##,
        ).unwrap()).unwrap();
        assert!(!p.keymap().is_empty() && p.note("Q").is_some());
        p.reset_keys();
        let back = Profile::from_json(&p.to_json()).unwrap();
        assert!(back.keymap().is_empty());
        assert_eq!(back.note("Q"), None);
        assert_eq!(back.per_key.len(), 1);
    }
}

#[cfg(test)]
mod migrate_tests {
    #[test]
    fn copies_pre_rename_settings_once_and_leaves_the_old_folder() {
        let root = std::env::temp_dir().join(format!("kk-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let old = root.join("rk61-rgb");
        std::fs::create_dir_all(old.join("profiles")).unwrap();
        std::fs::write(old.join("settings.json"), r#"{"active":"game"}"#).unwrap();
        std::fs::write(old.join("profiles/game.json"), r#"{"name":"game"}"#).unwrap();
        std::fs::write(old.join("device.lock"), "").unwrap();
        // SAFETY: tests in this binary don't read XDG_CONFIG_HOME concurrently with this one.
        unsafe { std::env::set_var("XDG_CONFIG_HOME", &root) };
        super::migrate_old_config();
        let new = root.join("kludgekit");
        assert_eq!(std::fs::read_to_string(new.join("profiles/game.json")).unwrap(), r#"{"name":"game"}"#);
        assert!(!new.join("device.lock").exists());
        assert!(new.join("written-to-keyboard").exists()); // old users have written before
        assert!(old.join("settings.json").exists());
        std::fs::write(old.join("settings.json"), "changed").unwrap();
        super::migrate_old_config(); // second run: new folder exists, nothing copied again
        assert_eq!(std::fs::read_to_string(new.join("settings.json")).unwrap(), r#"{"active":"game"}"#);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod macro_tests {
    use super::*;

    #[test]
    fn macros_round_trip_and_keys_send_their_trigger() {
        let mut p = Profile::new("game");
        p.set_macro(2, "  Build order ", "keys 1 2 3\ntext gg");
        p.set_macro(9, "out of range", "text x"); // ignored on load
        p.keys.push(("Caps".into(), "Macro 2".into()));
        let back = Profile::from_json(&p.to_json()).unwrap();
        assert_eq!(back.macro_slot(2).unwrap().name, "Build order");
        assert_eq!(back.macro_slot(2).unwrap().script, "keys 1 2 3\ntext gg");
        assert!(back.macro_slot(9).is_none());
        assert!(back.uses_macros());
        assert_eq!(back.target_label("Macro 2"), "Macro 2: Build order");
        let caps = protocol::key_by_id("Caps").unwrap().pos.unwrap();
        assert_eq!(back.keymap(), vec![(caps, [2, 0, 0x6A, 0])]); // F15
        let mut moded = back.clone();
        moded.set_macro_mode(2, crate::macros::Mode::Hold, 5);
        let again = Profile::from_json(&moded.to_json()).unwrap();
        assert_eq!(again.macro_slot(2).unwrap().mode, crate::macros::Mode::Hold);
        assert_eq!(again.macro_slot(2).unwrap().repeat_ms, crate::macros::REPEAT_MIN); // clamped
        moded.set_macro(2, "renamed", "keys 4");
        assert_eq!(moded.macro_slot(2).unwrap().mode, crate::macros::Mode::Hold); // editing keeps the mode
        assert_eq!(back.macro_slot(2).unwrap().mode, crate::macros::Mode::Once); // old files: once
        let mut cleared = back.clone();
        cleared.set_macro(2, "", "  ");
        assert!(cleared.macros.is_empty());
    }
}

#[cfg(test)]
mod color_map_tests {
    use super::*;

    #[test]
    fn imports_hex_short_hex_rgb_and_labels_and_lists_unknown_keys() {
        let (c, unknown) = parse_color_map(r##"{"Esc": "#FF0000", "q": "00ff88", "Space": [0, 128, 255],
                                                "[": "#f80", "Nope": "#000000"}"##).unwrap();
        assert_eq!(c, vec![("Esc".to_string(), [255, 0, 0]), ("Q".to_string(), [0, 255, 136]),
                           ("Space".to_string(), [0, 128, 255]), ("LBracket".to_string(), [255, 136, 0])]);
        assert_eq!(unknown, vec!["Nope".to_string()]);
        assert!(parse_color_map(r#"{"Esc": "red"}"#).unwrap_err().contains("Esc"));
        assert!(parse_color_map("[1,2]").is_err());
        assert!(parse_color_map("{nope").unwrap_err().contains("JSON"));
    }

    #[test]
    fn export_round_trips_and_accepts_a_whole_profile() {
        let pk = vec![("Q".to_string(), [1, 2, 3]), ("Esc".to_string(), [255, 255, 255])];
        let text = color_map_json(&pk);
        assert!(text.starts_with("{\n  \"Esc\": \"#ffffff\""), "{}", text); // keyboard order
        let (back, unknown) = parse_color_map(&text).unwrap();
        assert!(unknown.is_empty());
        assert_eq!(back.len(), 2);
        let mut p = Profile::new("x");
        p.per_key = pk;
        let (from_profile, _) = parse_color_map(&p.to_json().to_string()).unwrap();
        assert_eq!(from_profile.len(), 2);
        assert_eq!(color_map_json(&[]), "{}");
    }
}

#[cfg(test)]
mod fingerprint_tests {
    use super::*;

    #[test]
    fn only_changes_that_reach_the_keyboard_count_as_unapplied() {
        let mut p = Profile::new("PoE 2");
        let base = p.hardware_fingerprints();
        p.notes.push(("Q".into(), "flask".into()));
        p.set_macro(1, "rotation", "keys 1 2 3");
        assert_eq!(p.hardware_fingerprints(), base, "notes and macro scripts never reach the keyboard");
        p.per_key.push(("Q".into(), [1, 2, 3]));
        assert_eq!(p.hardware_fingerprints(), base, "per-key colours only count in per-key mode");
        p.light.mode = "custom".into();
        assert_ne!(p.hardware_fingerprints().0, base.0);
        assert_eq!(p.hardware_fingerprints().1, base.1);
        p.keys.push(("Caps".into(), "Macro 1".into()));
        assert_ne!(p.hardware_fingerprints().1, base.1);
    }
}

#[cfg(test)]
mod reactive_settings_tests {
    use super::*;

    #[test]
    fn reactive_settings_round_trip_and_clamp() {
        let mut p = Profile::new("x");
        use crate::reactive::{KeyReactive, Style};
        p.reactive = crate::reactive::Settings { enabled: true, color: [1, 2, 3], fade_ms: 99_999, style: Style::Ripple,
                                                 decay_ms: 1, cooldown_ms: 8000 };
        p.reactive_keys = vec![
            KeyReactive::off("Tab"),
            KeyReactive::colour("W", [0, 229, 255]),
            KeyReactive { id: "Q".into(), off: false, color: Some([255, 0, 0]), style: Some(Style::Cooldown), cooldown_ms: Some(12_000) },
            KeyReactive { id: "Caps".into(), style: Some(Style::Latch), ..Default::default() },
        ];
        let back = Profile::from_json(&p.to_json()).unwrap();
        assert!(back.reactive.enabled);
        assert_eq!(back.reactive.color, [1, 2, 3]);
        assert_eq!(back.reactive.fade_ms, crate::reactive::FADE_MAX_MS);
        assert_eq!((back.reactive.style, back.reactive.decay_ms, back.reactive.cooldown_ms), (Style::Ripple, crate::reactive::DECAY_MIN_MS, 8000));
        assert_eq!(back.reactive_keys, p.reactive_keys);
        // older builds read "ripple" and the plain per-key forms
        let j = p.to_json().to_string();
        assert!(j.contains("\"ripple\":true") && j.contains("\"Tab\":null") && j.contains("\"W\":\"#00e5ff\""), "{}", j);
        let older = Profile::from_json(&crate::json::parse(r##"{"name":"o","reactive":{"enabled":true,"ripple":true,"keys":{"W":"#ffffff","Tab":null}}}"##).unwrap()).unwrap();
        assert_eq!(older.reactive.style, Style::Ripple);
        assert_eq!(older.reactive_keys, vec![KeyReactive::colour("W", [255, 255, 255]), KeyReactive::off("Tab")]);
        let old = Profile::from_json(&crate::json::parse(r#"{"name":"old"}"#).unwrap()).unwrap();
        assert_eq!(old.reactive, crate::reactive::Settings::default()); // older files: off
        assert_eq!(back.hardware_fingerprints(), Profile::from_json(&Profile::new("x").to_json()).unwrap().hardware_fingerprints());
    }
}
