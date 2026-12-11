//! Command line. `kludgekit` with no arguments opens the window (see main.rs).

use crate::device::{self, Keyboard};
use crate::protocol::{self, MODES};
use crate::store::{self, Store};

pub const HELP: &str = "KludgeKit - settings for Royal Kludge (RK) keyboards. Supported: RK61 hot-swap RGB (0c45:8016)

Usage:
  kludgekit                             open the app window
  kludgekit     set [--mode NAME] [--color RRGGBB] [--brightness 0-15] [--speed 0-15] [--direction 1-4]
  kludgekit     off                     lights off
  kludgekit     keys caps=esc ...       remap keys in the active profile ('disabled' turns a key off)
  kludgekit     keys reset              every key back to normal
  kludgekit     profile list | use NAME
  kludgekit     games                   show which game profile would be active right now
  kludgekit     modes                   list lighting effects
  kludgekit     info | debug            show the detected keyboard
  kludgekit     report                  details of every RK keyboard, to paste into a bug report (read-only)
  kludgekit     layouts                 list keyboard models and where to add layout files
  kludgekit     service                 background helper (game profiles, idle dimming)
Options: --dry-run (print packets, send nothing)";

fn key_id(name: &str) -> Option<&'static str> {
    let n = name.to_lowercase();
    let alias = match n.as_str() {
        "esc" | "escape" | "`" => "Esc",
        "caps" | "capslock" => "Caps",
        "shift" | "lshift" => "LShift",
        "rshift" => "RShift",
        "ctrl" | "lctrl" => "LCtrl",
        "rctrl" => "RCtrl",
        "alt" | "lalt" => "LAlt",
        "ralt" => "RAlt",
        "-" => "Minus",
        "=" => "Equal",
        _ => "",
    };
    if !alias.is_empty() {
        return Some(alias);
    }
    protocol::layout().iter().find(|k| k.pos.is_some() && (k.id.eq_ignore_ascii_case(&n) || k.label.eq_ignore_ascii_case(&n)))
        .map(|k| k.id)
}

fn target_name(name: &str) -> Option<String> {
    let want = name.to_lowercase().replace(' ', "");
    protocol::targets().into_iter().map(|t| t.0).find(|t| t.to_lowercase().replace(' ', "") == want)
}

pub fn run(words: &[String], flags: &std::collections::HashMap<String, String>, dry: bool) -> i32 {
    let cmd = words.first().map(|s| s.as_str()).unwrap_or("help");
    let fail = |msg: String| {
        eprintln!("Error: {}", msg);
        1
    };
    let open = || Keyboard::open(None, dry, false);
    match cmd {
        "help" | "-h" | "--help" => {
            println!("{}", HELP);
            0
        }
        "service" => crate::service::run(),
        "report" => {
            print!("{}", crate::report::build());
            0
        }
        "layouts" => {
            for m in crate::models::all() {
                let ids: Vec<String> = m.usb.iter().map(|(v, p)| format!("{:04x}:{:04x}", v, p)).collect();
                println!("{:<14} {:<22} {:<10} {}{}", m.id, m.name, m.family.chip(), ids.join(", "),
                         if m.builtin { "" } else { "  (your file)" });
            }
            for w in crate::models::warnings() {
                eprintln!("Problem: {}", w);
            }
            println!("Add layouts to {}", crate::models::user_dir().display());
            0
        }
        "modes" => {
            for (i, m) in MODES.iter().enumerate() {
                let extra: Vec<&str> = [("color", m.1), ("direction", m.2)].iter().filter(|x| x.1).map(|x| x.0).collect();
                println!("{:2}  {:<11} {}", i + 1, m.0,
                         if extra.is_empty() { String::new() } else { format!("({})", extra.join(", ")) });
            }
            println!("    custom      (per-key colours from the profile)\n    off");
            0
        }
        "info" | "debug" => {
            let ifaces = device::find();
            if ifaces.is_empty() {
                println!("{}", device::not_found_message());
                return 1;
            }
            for d in &ifaces {
                println!("{}  interface={}  feature-bytes={}", d.node, d.iface, d.feature_len);
            }
            if cmd == "debug" {
                match Keyboard::open(None, false, true) {
                    Ok(kb) => {
                        println!("\nReading one status report from {} (changes nothing):", kb.node);
                        if let Err(e) = kb.read() {
                            println!("{}", e);
                        }
                    }
                    Err(e) => println!("\n{}", e),
                }
            }
            0
        }
        "games" => {
            let st = Store::load();
            let procs = crate::games::scan();
            match crate::games::running_game(&st.profiles, &procs) {
                Some(p) => println!("Game running: {} (profile \"{}\")", if st.settings.auto_switch { "switching on" } else { "auto-switch is off" }, p.name),
                None => println!("No bound game is running. Active profile: \"{}\"", st.settings.active),
            }
            0
        }
        "profile" => {
            let mut st = Store::load();
            match words.get(1).map(|s| s.as_str()) {
                Some("list") | None => {
                    for p in &st.profiles {
                        let bind = if p.is_bound() { format!("  [{}]", [p.processes.join(", "), p.steam_ids.iter().map(|s| format!("steam:{}", s)).collect::<Vec<_>>().join(", ")].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(", ")) } else { String::new() };
                        println!("{}{}{}", if p.name == st.settings.active { "* " } else { "  " }, p.name, bind);
                    }
                    0
                }
                Some("use") => {
                    let name = words[2..].join(" ");
                    let Some(p) = st.get(&name).cloned() else { return fail(format!("no profile called \"{}\"", name)) };
                    let r = open().and_then(|kb| {
                        kb.set_lighting(&p.light.to_light(), &p.per_key_leds())?;
                        kb.set_keymap(&p.keymap())
                    });
                    if let Err(e) = r {
                        return fail(e);
                    }
                    st.settings.active = p.name.clone();
                    let _ = st.save();
                    println!("Switched to \"{}\"", p.name);
                    0
                }
                Some(other) => fail(format!("unknown profile command '{}'", other)),
            }
        }
        "set" | "off" => {
            let mut st = Store::load();
            let mut ls = st.active().light.clone();
            if cmd == "off" {
                ls.mode = "off".into();
            } else {
                if let Some(m) = flags.get("mode") {
                    if protocol::mode_id(m).is_none() {
                        return fail(format!("unknown effect '{}' (see 'modes')", m));
                    }
                    ls.mode = m.clone();
                }
                match flags.get("color") {
                    Some(c) => match store::parse_color(c) {
                        Some(rgb) => {
                            ls.color = rgb;
                            ls.random = false;
                        }
                        None => return fail(format!("color must be 6 hex digits, not '{}'", c)),
                    },
                    None if flags.contains_key("mode") => ls.random = true,
                    None => {}
                }
                let num = |k: &str, d: u8, lo: i64, hi: i64| {
                    flags.get(k).and_then(|v| v.parse::<i64>().ok()).map(|v| v.clamp(lo, hi) as u8).unwrap_or(d)
                };
                ls.brightness = num("brightness", ls.brightness, 0, 15);
                ls.speed = num("speed", ls.speed, 0, 15);
                ls.direction = num("direction", ls.direction + 1, 1, 4) - 1;
            }
            let active = st.settings.active.clone();
            let p = st.profiles.iter_mut().find(|p| p.name == active).unwrap();
            p.light = ls;
            let p = p.clone();
            if let Err(e) = open().and_then(|kb| kb.set_lighting(&p.light.to_light(), &p.per_key_leds())) {
                return fail(e);
            }
            let _ = st.save();
            println!("{}", if dry { "Dry run, nothing sent." } else { "Done." });
            0
        }
        "keys" => {
            let mut st = Store::load();
            let active = st.settings.active.clone();
            let mut keys = st.active().keys.clone();
            if words.get(1).map(|s| s.as_str()) == Some("reset") {
                keys.clear();
            } else {
                if words.len() < 2 {
                    return fail("say which keys, e.g. 'keys caps=esc'".into());
                }
                for w in &words[1..] {
                    let Some((a, b)) = w.split_once('=') else { return fail(format!("'{}' should look like caps=esc", w)) };
                    let (Some(id), Some(t)) = (key_id(a), target_name(b)) else {
                        return fail(format!("unknown key in '{}'", w));
                    };
                    keys.retain(|k| k.0 != id);
                    keys.push((id.to_string(), t));
                }
            }
            let p = st.profiles.iter_mut().find(|p| p.name == active).unwrap();
            p.keys = keys;
            let p = p.clone();
            if let Err(e) = open().and_then(|kb| kb.set_keymap(&p.keymap())) {
                return fail(e);
            }
            let _ = st.save();
            println!("{}", if dry { "Dry run, nothing sent." } else { "Done." });
            0
        }
        other => {
            eprintln!("Unknown command '{}'.\n\n{}", other, HELP);
            2
        }
    }
}

/// Split arguments into words and --flags.
pub fn parse_args(args: &[String]) -> (Vec<String>, std::collections::HashMap<String, String>, bool) {
    let dry = args.iter().any(|a| a == "--dry-run");
    let mut flags = std::collections::HashMap::new();
    let mut words = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--dry-run" {
        } else if a == "--help" || a == "-h" {
            words.insert(0, "help".into());
        } else if let Some(k) = a.strip_prefix("--") {
            if let Some((k, v)) = k.split_once('=') {
                flags.insert(k.to_string(), v.to_string());
            } else if i + 1 < args.len() {
                flags.insert(k.to_string(), args[i + 1].clone());
                i += 1;
            }
        } else {
            words.push(a.clone());
        }
        i += 1;
    }
    (words, flags, dry)
}
