//! Keyboard models, described by layout files (JSON) instead of code.
//!
//! Built-in layouts live in `layouts/` in the source tree and are compiled into the app. Users and
//! testers can add more by dropping a file into `~/.config/kludgekit/layouts/`; those are loaded
//! at start-up. A user file can add a new model but never replaces a built-in one, so a typo in a
//! test file can't change what's sent to a supported keyboard.
//!
//! File format (see layouts/rk61-sonix.json):
//!   id, name, family ("sonix" | "sinowealth"), usb ["vvvv:pppp", ...], verified, width, height,
//!   keys: [{ id, label, code ("0x29" or null), x, y, w, h, map (or null), led }]

use crate::family::Family;
use crate::json::{self, Json};
use std::sync::OnceLock;

/// One physical key.
#[derive(Debug)]
pub struct Key {
    pub id: &'static str,    // stable name used in profile files
    pub label: &'static str, // what's printed on the keycap
    pub code: Option<u8>,    // HID usage the key sends (None = Fn, which can't be remapped)
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub pos: Option<u8>,     // slot in the key-mapping table (None = can't be remapped)
    pub led: u8,             // slot in the per-key colour table
}

#[derive(Debug)]
pub struct Model {
    pub id: &'static str,
    pub name: &'static str,
    pub family: Family,
    pub usb: Vec<(u16, u16)>,
    /// Checked on real hardware by someone with the keyboard.
    pub verified: bool,
    pub builtin: bool,
    pub width: u16,
    pub height: u16,
    pub keys: &'static [Key],
}

impl Model {
    pub fn key_by_id(&self, id: &str) -> Option<&'static Key> {
        self.keys.iter().find(|k| k.id.eq_ignore_ascii_case(id))
    }
    pub fn key_by_code(&self, code: u8) -> Option<&'static Key> {
        self.keys.iter().find(|k| k.code == Some(code))
    }
}

const BUILTIN: [&str; 1] = [include_str!("../layouts/rk61-sonix.json")];
/// The model the app falls back to when no supported keyboard is plugged in.
pub const DEFAULT_ID: &str = "rk61-sonix";

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

fn num(j: Option<&Json>, what: &str, max: i64) -> Result<i64, String> {
    let n = match j {
        Some(Json::Num(n)) => *n as i64,
        Some(Json::Str(s)) => parse_int(s).ok_or_else(|| format!("{}: not a number", what))?,
        _ => return Err(format!("{}: missing", what)),
    };
    if n < 0 || n > max {
        return Err(format!("{}: {} is out of range (0-{})", what, n, max));
    }
    Ok(n)
}

fn parse_int(s: &str) -> Option<i64> {
    let s = s.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => i64::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

fn opt_num(j: Option<&Json>, what: &str, max: i64) -> Result<Option<i64>, String> {
    match j {
        None | Some(Json::Null) => Ok(None),
        v => num(v, what, max).map(Some),
    }
}

fn usb_id(s: &str) -> Option<(u16, u16)> {
    let (v, p) = s.split_once(':')?;
    Some((u16::from_str_radix(v.trim(), 16).ok()?, u16::from_str_radix(p.trim(), 16).ok()?))
}

/// Parse and check one layout file.
pub fn parse(text: &str, builtin: bool) -> Result<Model, String> {
    let j = json::parse(text).ok_or("not valid JSON")?;
    let s = |k: &str| j.get(k).and_then(|v| v.str()).map(str::trim).filter(|v| !v.is_empty());
    let id = s("id").ok_or("missing \"id\"")?;
    let name = s("name").unwrap_or(id);
    let family = s("family").and_then(Family::from_id).ok_or("\"family\" must be \"sonix\" or \"sinowealth\"")?;
    let usb: Vec<(u16, u16)> = match j.get("usb") {
        Some(Json::Arr(a)) => a.iter().map(|v| v.str().and_then(usb_id).ok_or("bad \"usb\" entry (use \"vvvv:pppp\")"))
            .collect::<Result<_, _>>()?,
        _ => return Err("missing \"usb\" list".into()),
    };
    let width = num(j.get("width"), "width", 4000)? as u16;
    let height = num(j.get("height"), "height", 4000)? as u16;
    let Some(Json::Arr(items)) = j.get("keys") else { return Err("missing \"keys\" list".into()) };
    let mut keys = Vec::new();
    for (i, k) in items.iter().enumerate() {
        let at = |f: &str| format!("key {} {}", i + 1, f);
        let kid = k.get("id").and_then(|v| v.str()).filter(|v| !v.is_empty()).ok_or_else(|| at("id: missing"))?;
        if keys.iter().any(|o: &Key| o.id.eq_ignore_ascii_case(kid)) {
            return Err(format!("key id \"{}\" is used twice", kid));
        }
        let label = k.get("label").and_then(|v| v.str()).unwrap_or(kid);
        keys.push(Key {
            id: leak(kid),
            label: leak(label),
            code: opt_num(k.get("code"), &at("code"), 255)?.map(|n| n as u8),
            x: num(k.get("x"), &at("x"), width as i64)? as u16,
            y: num(k.get("y"), &at("y"), height as i64)? as u16,
            w: num(k.get("w"), &at("w"), width as i64)? as u16,
            h: opt_num(k.get("h"), &at("h"), height as i64)?.unwrap_or(40) as u16,
            pos: opt_num(k.get("map"), &at("map"), 158)?.map(|n| n as u8),
            led: num(k.get("led"), &at("led"), 143)? as u8,
        });
    }
    if keys.is_empty() {
        return Err("no keys".into());
    }
    Ok(Model {
        id: leak(id),
        name: leak(name),
        family,
        usb,
        verified: j.get("verified").and_then(|v| v.boolean()).unwrap_or(false),
        builtin,
        width,
        height,
        keys: Box::leak(keys.into_boxed_slice()),
    })
}

pub fn user_dir() -> std::path::PathBuf {
    crate::store::real_config_dir().join("layouts")
}

/// Problems with user layout files, for `kludgekit report` and `kludgekit layouts`.
static WARNINGS: OnceLock<Vec<String>> = OnceLock::new();

pub fn all() -> &'static [Model] {
    static ALL: OnceLock<Vec<Model>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut v: Vec<Model> = BUILTIN.iter().map(|t| parse(t, true).expect("built-in layout file is valid")).collect();
        let mut warnings = Vec::new();
        let mut files: Vec<_> = std::fs::read_dir(user_dir()).into_iter().flatten().flatten()
            .map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
        files.sort();
        for f in files {
            let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            match std::fs::read_to_string(&f).map_err(|e| e.to_string()).and_then(|t| parse(&t, false)) {
                Ok(m) if v.iter().any(|o| o.id == m.id) => {
                    warnings.push(format!("{}: \"{}\" is already a model, file skipped", name, m.id))
                }
                Ok(m) => v.push(m),
                Err(e) => warnings.push(format!("{}: {}", name, e)),
            }
        }
        let _ = WARNINGS.set(warnings);
        v
    })
}

pub fn warnings() -> &'static [String] {
    all();
    WARNINGS.get().map(|w| w.as_slice()).unwrap_or(&[])
}

pub fn by_id(id: &str) -> Option<&'static Model> {
    all().iter().find(|m| m.id == id)
}

pub fn by_usb(vid: u16, pid: u16) -> Option<&'static Model> {
    all().iter().find(|m| m.usb.contains(&(vid, pid)))
}

/// The model the app is editing: the simulated one (KLUDGEKIT_SIMULATE), else the plugged-in
/// keyboard's if the app can write to it, otherwise the RK61. Worked out once per run.
pub fn current() -> &'static Model {
    static CURRENT: OnceLock<&'static Model> = OnceLock::new();
    CURRENT.get_or_init(|| {
        if let Some(id) = crate::store::simulating() {
            match by_id(&id) {
                Some(m) => return m,
                None => eprintln!("KLUDGEKIT_SIMULATE: no layout \"{}\" (see 'kludgekit layouts'); using {}", id, DEFAULT_ID),
            }
        }
        crate::device::detect().into_iter()
            .filter_map(|d| by_usb(d.vid, d.pid))
            .find(|m| m.family.can_write())
            .unwrap_or_else(|| by_id(DEFAULT_ID).expect("default layout exists"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_layouts_load() {
        for t in BUILTIN {
            let m = parse(t, true).unwrap();
            assert!(m.family.can_write() || !m.verified);
        }
        let rk61 = by_id(DEFAULT_ID).unwrap();
        assert_eq!(rk61.keys.len(), 61);
        assert_eq!(rk61.usb, vec![(0x0C45, 0x8016)]);
        assert_eq!(rk61.key_by_id("Fn").unwrap().pos, None);
    }

    #[test]
    fn bad_layout_files_are_rejected_with_a_reason() {
        assert!(parse("{", false).unwrap_err().contains("JSON"));
        let base = r#"{"id":"t","family":"sonix","usb":["0c45:8016"],"width":100,"height":50,"keys":KEYS}"#;
        let with = |k: &str| parse(&base.replace("KEYS", k), false);
        assert!(with("[]").unwrap_err().contains("no keys"));
        assert!(with(r#"[{"id":"A","x":0,"y":0,"w":10,"led":200}]"#).unwrap_err().contains("led"));
        assert!(with(r#"[{"id":"A","x":0,"y":0,"w":10,"led":1},{"id":"a","x":0,"y":0,"w":10,"led":2}]"#)
            .unwrap_err().contains("twice"));
        let ok = with(r#"[{"id":"A","code":"0x04","x":0,"y":0,"w":10,"map":5,"led":1}]"#).unwrap();
        assert_eq!((ok.keys[0].code, ok.keys[0].pos, ok.keys[0].h), (Some(4), Some(5), 40));
    }
}
