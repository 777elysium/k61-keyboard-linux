//! Command line. `kludgekit` with no arguments opens the window (see main.rs).

use crate::device::{self, Keyboard};
use crate::protocol::{self, MODES};
use crate::store::{self, Store};

pub const HELP: &str = "KludgeKit - lighting, keys, macros and profiles for Royal Kludge (RK) keyboards.
Fully supported: RK61 hot-swap RGB (Sonix, 0c45:8016). Other RK models are detected (see 'report').

Usage:
  kludgekit                          open the app window
  kludgekit set [--mode NAME] [--color RRGGBB] [--brightness 0-15] [--speed 0-15] [--direction 1-4]
  kludgekit off                      lights off
  kludgekit modes                    list lighting effects
  kludgekit colors export            the active profile's per-key colours as JSON
  kludgekit colors import FILE|-     paste colours in: {\"Esc\": \"#ff0000\", ...}
                                     [--replace] clear other keys  [--apply] send to the keyboard
  kludgekit keys caps=esc ...        remap keys in the active profile ('disabled' turns a key off,
                                     'macro1'..'macro7' plays a macro)
  kludgekit keys reset               every key back to normal (also clears key notes)
  kludgekit version                  the version and the git commit it was built from
  kludgekit reactive [on|off] [--color RRGGBB] [--fade MS] [--style STYLE] [--decay MS] [--cooldown SECONDS]
                                     STYLE: flash ripple crosshair heatmap sparkle latch cooldown
                                     flash pressed keys (active profile)
  kludgekit macro list               macros in the active profile
  kludgekit macro show N             print macro N's script
  kludgekit macro set N [--name NAME] [--file FILE] [--mode once|hold|toggle] [--repeat MS]
                                     script from FILE or standard input
  kludgekit macro clear N
  kludgekit macro play N [--delay SECONDS]   type macro N now (for desktop shortcuts and testing)
  kludgekit profile list | use NAME
  kludgekit profile import FILE|- [--replace] [--apply]   add a profile from JSON (see README)
  kludgekit games                    show which game profile would be active right now
  kludgekit info | debug             show the detected keyboard
  kludgekit report                   details of every RK keyboard, for bug reports (read-only)
  kludgekit frame-test [--color RRGGBB]  test: send ONE per-key frame (for reactive effects research)
  kludgekit spire setup              make CommunicationMod (Slay the Spire mod) start KludgeKit
  kludgekit soh launch GAME [ARGS]    start Ship of Harkinian and show hearts, magic and rupees
  kludgekit soh watch                read a Ship of Harkinian that's already running (needs permission)
  kludgekit soh doctor               check each step and say where reading the game stops
  kludgekit re4 watch                show Resident Evil 4 (bio4.exe) health from the running game (the helper does this by itself)
  kludgekit re4 doctor               check each step of reading Resident Evil 4
  kludgekit re4 preview HP MAX [ASHLEY_HP ASHLEY_MAX]   print the keys for a health value
  kludgekit soh shortcut GAME        add a Ship of Harkinian (KludgeKit) app-menu entry
  kludgekit net-test [--e131] [--to HOST:PORT] [--universe N] [--seconds S]
                                     send a test rainbow to the network lighting receiver
  kludgekit layouts                  keyboard models and where to add layout files
  kludgekit service                  the background helper (started at login by the app)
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
    protocol::all_targets().into_iter().map(|t| t.0).find(|t| t.to_lowercase().replace(' ', "") == want)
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
                        let bind = if p.is_bound() { format!("  [{}]", p.links().join("; ")) } else { String::new() };
                        println!("{}{}{}", if p.name == st.settings.active { "* " } else { "  " }, p.name, bind);
                    }
                    0
                }
                Some("use") => {
                    let name = words[2..].join(" ");
                    let Some(p) = st.get(&name).cloned() else { return fail(format!("no profile called \"{}\"", name)) };
                    let r = device::exclusive(|| open().and_then(|kb| {
                        kb.set_lighting(&p.light.to_light(), &p.per_key_leds())?;
                        kb.set_keymap(&p.keymap())
                    }));
                    if r.is_ok() {
                        store::record_showing(&p.name);
                    }
                    if let Err(e) = r {
                        return fail(e);
                    }
                    st.settings.active = p.name.clone();
                    let _ = st.save();
                    println!("Switched to \"{}\"", p.name);
                    0
                }
                Some("import") => {
                    let text = match read_input(words.get(2)) {
                        Ok(t) => t,
                        Err(e) => return fail(e),
                    };
                    let imported = match crate::import::parse(&text) {
                        Ok(i) => i,
                        Err(e) => {
                            eprintln!("Nothing was imported:");
                            for line in e.lines() {
                                eprintln!("  - {}", line);
                            }
                            return 1;
                        }
                    };
                    let (i, notes) = match crate::import::add(&mut st, imported, flags.contains_key("replace")) {
                        Ok(r) => r,
                        Err(e) => return fail(e),
                    };
                    let p = st.profiles[i].clone();
                    if flags.contains_key("apply") {
                        let r = device::exclusive(|| open().and_then(|kb| {
                            kb.set_lighting(&p.light.to_light(), &p.per_key_leds())?;
                            kb.set_keymap(&p.keymap())
                        }));
                        if r.is_ok() {
                            store::record_showing(&p.name);
                        }
                        if let Err(e) = r {
                            return fail(format!("{} (the profile wasn't saved)", e));
                        }
                        st.settings.active = p.name.clone();
                    }
                    if let Err(e) = st.save() {
                        return fail(e);
                    }
                    crate::service::sync_with_settings(&st);
                    println!("Imported \"{}\"{}.", p.name, if flags.contains_key("apply") { " and sent it to the keyboard" } else { "" });
                    for n in notes {
                        println!("  {}", n);
                    }
                    0
                }
                Some(other) => fail(format!("unknown profile command '{}' (list, use, import)", other)),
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
            store::record_showing(&p.name);
            let _ = st.save();
            println!("{}", if dry { "Dry run, nothing sent." } else { "Done." });
            0
        }
        "keys" => {
            let mut st = Store::load();
            let active = st.settings.active.clone();
            let mut keys = st.active().keys.clone();
            let reset = words.get(1).map(|s| s.as_str()) == Some("reset");
            if reset {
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
            if reset {
                p.reset_keys();
            } else {
                p.keys = keys;
            }
            let p = p.clone();
            if let Err(e) = open().and_then(|kb| kb.set_keymap(&p.keymap())) {
                return fail(e);
            }
            store::record_showing(&p.name);
            let _ = st.save();
            println!("{}", if dry { "Dry run, nothing sent." } else { "Done." });
            0
        }
        "macro" | "macros" => macro_cmd(words, flags),
        "reactive" => {
            let mut st = Store::load();
            let active = st.settings.active.clone();
            let p = st.profiles.iter_mut().find(|p| p.name == active).unwrap();
            match words.get(1).map(|s| s.as_str()) {
                Some("on") => p.reactive.enabled = true,
                Some("off") => p.reactive.enabled = false,
                None => {}
                Some(other) => return fail(format!("'reactive {}': use on or off", other)),
            }
            if let Some(c) = flags.get("color") {
                match store::parse_color(c) {
                    Some(c) => p.reactive.color = c,
                    None => return fail(format!("--color: \"{}\" isn't a colour like ffd700", c)),
                }
            }
            if let Some(v) = flags.get("ripple") {
                // older spelling of --style ripple / --style flash
                p.reactive.style = match v.as_str() {
                    "on" | "1" | "true" => crate::reactive::Style::Ripple,
                    "off" | "0" | "false" => crate::reactive::Style::Flash,
                    _ => return fail("--ripple takes on or off".into()),
                };
            }
            if let Some(v) = flags.get("style") {
                match crate::reactive::Style::from_id(v) {
                    Some(s) => p.reactive.style = s,
                    None => return fail(format!("--style: use {}", crate::reactive::Style::ALL.iter().map(|s| s.id()).collect::<Vec<_>>().join(", "))),
                }
            }
            if let Some(v) = flags.get("decay") {
                match v.trim_end_matches("ms").parse::<u32>() {
                    Ok(ms) if (crate::reactive::DECAY_MIN_MS..=crate::reactive::DECAY_MAX_MS).contains(&ms) => p.reactive.decay_ms = ms,
                    _ => return fail(format!("--decay must be {}-{} ms", crate::reactive::DECAY_MIN_MS, crate::reactive::DECAY_MAX_MS)),
                }
            }
            if let Some(v) = flags.get("cooldown") {
                match v.trim_end_matches('s').parse::<f32>().map(|s| (s * 1000.0).round() as u32) {
                    Ok(ms) if (crate::reactive::COOLDOWN_MIN_MS..=crate::reactive::COOLDOWN_MAX_MS).contains(&ms) => p.reactive.cooldown_ms = ms,
                    _ => return fail(format!("--cooldown must be {}-{} seconds", crate::reactive::COOLDOWN_MIN_MS as f32 / 1000.0,
                                             crate::reactive::COOLDOWN_MAX_MS / 1000)),
                }
            }
            if let Some(f) = flags.get("fade") {
                match f.trim_end_matches("ms").parse::<u32>() {
                    Ok(v) if (crate::reactive::FADE_MIN_MS..=crate::reactive::FADE_MAX_MS).contains(&v) => p.reactive.fade_ms = v,
                    _ => return fail(format!("--fade must be {}-{} ms", crate::reactive::FADE_MIN_MS, crate::reactive::FADE_MAX_MS)),
                }
            }
            let r = p.reactive.clone();
            let mode_ok = crate::reactive::supported_mode(&p.light.mode);
            if let Err(e) = st.save() {
                return fail(e);
            }
            println!("Reactive keys in \"{}\": {} ({}, colour {}, fade {} ms, decay {} ms, cooldown {} s){}", active,
                     if r.enabled { "on" } else { "off" }, r.style.label(),
                     store::color_hex(r.color), r.fade_ms, r.decay_ms, r.cooldown_ms as f32 / 1000.0,
                     if r.enabled && !mode_ok { ". Note: only works with static, custom (per-key) or off lighting." } else { "" });
            0
        }
        "frame-test" => {
            // One per-key colour frame (section 0x20), the kind RK's software streams for animated
            // lighting. Reactive key effects need many of these a second, which is only safe if a
            // frame is NOT stored in the keyboard's memory. This sends exactly one to find out.
            let colour = flags.get("color").and_then(|c| store::parse_color(c)).unwrap_or([0, 255, 0]);
            let leds: Vec<(u8, [u8; 3])> = protocol::layout().iter().map(|k| (k.led, colour)).collect();
            match open().and_then(|kb| kb.send_frame(&leds)) {
                Ok(status) => {
                    println!("Sent one frame (keyboard replies: {}).", status.iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" "));
                    println!("Please check two things and report back:");
                    println!("  1. Did every key change to {} right away?", store::color_hex(colour));
                    println!("  2. Unplug the keyboard and plug it back in. Is it back to your normal lighting (good),");
                    println!("     or does it still show {} (the frame was saved, so streaming isn't safe)?", store::color_hex(colour));
                    0
                }
                Err(e) => fail(e),
            }
        }
        "colors" | "colours" => colors_cmd(words, flags, dry),
        "version" | "--version" | "-V" => {
            println!("KludgeKit {} (commit {})", env!("CARGO_PKG_VERSION"), env!("KLUDGEKIT_COMMIT"));
            0
        }
        "spire" => match words.get(1).map(|s| s.as_str()) {
            None => crate::spire::run(),
            Some("setup") => match crate::spire::setup() {
                Ok(paths) => {
                    for p in &paths {
                        println!("Set CommunicationMod to start KludgeKit: {}", p);
                    }
                    println!("Now start Slay the Spire with mods (ModTheSpire), tick BaseMod and CommunicationMod, and play. \
                              The keys show your hand, HP, energy and incoming damage while the helper runs.");
                    0
                }
                Err(e) => fail(e),
            },
            Some("preview") => {
                // one CommunicationMod message on stdin -> each key's game colour
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                let Some(s) = crate::spire::parse(&line) else { return fail("that isn't a CommunicationMod game state".into()) };
                let layer = crate::spire::render(&s, 0.0, None, std::time::Instant::now());
                for k in protocol::layout() {
                    match layer.iter().rev().find(|(l, _, _)| *l == k.led) {
                        Some((_, c, a)) => println!("{} {} {:.2}", k.id, store::color_hex(*c), a),
                        None => println!("{} -", k.id),
                    }
                }
                0
            }
            Some(other) => fail(format!("'spire {}': use 'kludgekit spire setup'", other)),
        },
        "soh" => match words.get(1).map(|s| s.as_str()) {
            Some("launch") if words.len() > 2 => crate::soh::run(Some(words[2..].to_vec())),
            Some("watch") => crate::soh::run(None),
            Some("doctor") => crate::soh::doctor(),
            Some("preview") => {
                // kludgekit soh preview HEALTH CAPACITY [MAGIC_LEVEL MAGIC RUPEES] (sixteenths of a heart)
                let n = |i: usize, d: i64| words.get(i).and_then(|v| v.parse::<i64>().ok()).unwrap_or(d);
                let s = crate::soh::State {
                    health: n(2, 48) as i16, capacity: n(3, 48) as i16, magic_level: n(4, 0) as i8,
                    magic: n(5, 0) as i8, rupees: n(6, 0) as i16, child: false, double_defense: false,
                    tunic: Some(n(7, 1) as u8).filter(|t| (1..=3).contains(t)), day_time: n(8, 0x8000) as u16,
                };
                let layer = crate::soh::render(Some(&s), 0.0, None, std::time::Instant::now());
                for k in protocol::layout() {
                    match layer.iter().rev().find(|(l, _, _)| *l == k.led) {
                        Some((_, c, a)) => println!("{} {} {:.2}", k.id, store::color_hex(*c), a),
                        None => println!("{} -", k.id),
                    }
                }
                0
            }
            Some("shortcut") if words.len() > 2 => match crate::soh::write_shortcut(&words[2..].join(" ")) {
                Ok(p) => {
                    println!("Added \"Ship of Harkinian (KludgeKit)\" to your app menu ({}).", p);
                    0
                }
                Err(e) => fail(e),
            },
            _ => fail("use: kludgekit soh launch /path/to/soh.appimage | kludgekit soh watch | kludgekit soh shortcut /path/to/soh.appimage".into()),
        },
        "re4" => match words.get(1).map(|s| s.as_str()) {
            Some("watch") => crate::re4::watch(),
            Some("doctor") => crate::re4::doctor(),
            Some("preview") => {
                let n = |i: usize, d: i64| words.get(i).and_then(|v| v.parse::<i64>().ok()).unwrap_or(d);
                let s = crate::re4::State {
                    hp: n(2, 1200) as i16, hp_max: n(3, 1200) as i16,
                    ashley: (words.len() > 5).then(|| (n(4, 0) as i16, n(5, 1) as i16)), character: 0, pesetas: 0,
                };
                let layer = crate::re4::render(Some(&s), 0.0, None, std::time::Instant::now(), true);
                for k in protocol::layout() {
                    match layer.iter().rev().find(|(l, _, _)| *l == k.led) {
                        Some((_, c, a)) => println!("{} {} {:.2}", k.id, store::color_hex(*c), a),
                        None => println!("{} -", k.id),
                    }
                }
                0
            }
            _ => fail("use: kludgekit re4 watch | kludgekit re4 doctor | kludgekit re4 preview HP MAX".into()),
        },
        "net-test" => {
            let st = Store::load();
            let e131 = flags.contains_key("e131");
            let port = if e131 { st.settings.e131_port } else { st.settings.ddp_port };
            let bind = if st.settings.net_bind == "0.0.0.0" { "127.0.0.1".to_string() } else { st.settings.net_bind.clone() };
            let to = flags.get("to").cloned().unwrap_or_else(|| format!("{}:{}", bind, port));
            let universe = flags.get("universe").and_then(|u| u.parse().ok()).unwrap_or(st.settings.e131_universe);
            let secs = flags.get("seconds").and_then(|s| s.parse().ok()).unwrap_or(10u64);
            let leds = protocol::layout().len();
            println!("Sending a rainbow to {} over {} ({} LEDs{}) for {} s. Set the profile's effect to \"Network (DDP / E1.31)\" and keep the helper running to see it.",
                     to, if e131 { "E1.31" } else { "DDP" }, leds, if e131 { format!(", universe {}", universe) } else { String::new() }, secs);
            match crate::netlight::send_test(e131, &to, universe, leds, secs) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("Error: {}", e);
                    1
                }
            }
        }
        other => {
            eprintln!("Unknown command '{}'.\n\n{}", other, HELP);
            2
        }
    }
}

/// Flags that take no value.
const BOOL_FLAGS: [&str; 3] = ["replace", "apply", "e131"];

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
        } else if let Some(k) = a.strip_prefix("--").filter(|k| BOOL_FLAGS.contains(k)) {
            flags.insert(k.to_string(), "1".into());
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

fn read_input(path: Option<&String>) -> Result<String, String> {
    match path.map(|s| s.as_str()) {
        None | Some("-") => {
            let mut t = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut t).map_err(|e| e.to_string())?;
            Ok(t)
        }
        Some(p) => std::fs::read_to_string(p).map_err(|e| format!("{}: {}", p, e)),
    }
}

fn macro_cmd(words: &[String], flags: &std::collections::HashMap<String, String>) -> i32 {
    let fail = |m: String| {
        eprintln!("Error: {}", m);
        1
    };
    let mut st = Store::load();
    let active = st.settings.active.clone();
    let slot = || -> Result<u8, String> {
        words.get(2).and_then(|n| n.trim_start_matches("macro").parse::<u8>().ok())
            .filter(|n| (1..=crate::macros::SLOTS).contains(n))
            .ok_or_else(|| format!("give a macro number from 1 to {}", crate::macros::SLOTS))
    };
    match words.get(1).map(|s| s.as_str()).unwrap_or("list") {
        "list" => {
            let p = st.active();
            for n in 1..=crate::macros::SLOTS {
                let keys: Vec<&str> = p.keys.iter().filter(|(_, t)| *t == format!("Macro {}", n)).map(|(k, _)| k.as_str()).collect();
                match p.macro_slot(n) {
                    Some(m) => println!("{}  {:<20} {:<7} {}{}", n, if m.name.is_empty() { "(no name)" } else { &m.name },
                                        if m.mode == crate::macros::Mode::Once { "once".to_string() } else { format!("{}/{}ms", m.mode.id(), m.repeat_ms) },
                                        crate::macros::summary(&m.script),
                                        if keys.is_empty() { String::new() } else { format!("  [key: {}]", keys.join(", ")) }),
                    None => println!("{}  (empty)", n),
                }
            }
            0
        }
        "show" => match slot() {
            Ok(n) => {
                print!("{}", st.active().macro_slot(n).map(|m| m.script.clone()).unwrap_or_default());
                0
            }
            Err(e) => fail(e),
        },
        "set" | "clear" => {
            let n = match slot() {
                Ok(n) => n,
                Err(e) => return fail(e),
            };
            let clear = words[1] == "clear";
            let script = if clear { String::new() } else {
                match read_input(flags.get("file")) {
                    Ok(t) => t,
                    Err(e) => return fail(e),
                }
            };
            if let Err(e) = crate::macros::parse(&script) {
                return fail(e);
            }
            let p = st.profiles.iter_mut().find(|p| p.name == active).unwrap();
            let name = if clear { String::new() } else {
                flags.get("name").cloned().or_else(|| p.macro_slot(n).map(|m| m.name.clone())).unwrap_or_default()
            };
            p.set_macro(n, &name, &script);
            if let Some(mode) = flags.get("mode") {
                let Some(mode) = crate::macros::Mode::from_id(mode) else { return fail(format!("--mode must be once, hold or toggle, not \"{}\"", mode)) };
                let every = match flags.get("repeat").map(|r| r.trim_end_matches("ms").parse::<u32>()) {
                    None => p.macro_slot(n).map(|m| m.repeat_ms).unwrap_or(crate::macros::REPEAT_DEFAULT),
                    Some(Ok(v)) if (crate::macros::REPEAT_MIN..=crate::macros::REPEAT_MAX).contains(&v) => v,
                    Some(_) => return fail(format!("--repeat must be {}-{} milliseconds", crate::macros::REPEAT_MIN, crate::macros::REPEAT_MAX)),
                };
                p.set_macro_mode(n, mode, every);
            }
            if let Err(e) = st.save() {
                return fail(e);
            }
            println!("Macro {} {}.", n, if clear { "cleared" } else { "saved" });
            0
        }
        "play" => {
            let n = match slot() {
                Ok(n) => n,
                Err(e) => return fail(e),
            };
            let Some(m) = st.active().macro_slot(n).cloned() else { return fail(format!("macro {} is empty", n)) };
            let delay = flags.get("delay").and_then(|d| d.parse::<f32>().ok()).unwrap_or(0.0).clamp(0.0, 30.0);
            match crate::uinput::play_script(&m.script, std::time::Duration::from_secs_f32(delay)) {
                Ok(()) => 0,
                Err(e) => fail(e),
            }
        }
        other => fail(format!("unknown macro command '{}' (list, show, set, clear, play)", other)),
    }
}

fn colors_cmd(words: &[String], flags: &std::collections::HashMap<String, String>, dry: bool) -> i32 {
    let fail = |m: String| {
        eprintln!("Error: {}", m);
        1
    };
    let mut st = Store::load();
    let active = st.settings.active.clone();
    match words.get(1).map(|s| s.as_str()).unwrap_or("export") {
        "export" => {
            println!("{}", store::color_map_json(&st.active().per_key));
            0
        }
        "import" => {
            let text = match read_input(words.get(2)) {
                Ok(t) => t,
                Err(e) => return fail(e),
            };
            let (colours, unknown) = match store::parse_color_map(&text) {
                Ok(r) => r,
                Err(e) => return fail(e),
            };
            for u in &unknown {
                eprintln!("Not on this keyboard, skipped: {}", u);
            }
            if colours.is_empty() {
                return fail(store::import_message(0, &unknown).0); // nothing changed, nothing cleared
            }
            let p = st.profiles.iter_mut().find(|p| p.name == active).unwrap();
            if flags.contains_key("replace") {
                p.per_key.clear();
            }
            for (id, c) in &colours {
                p.per_key.retain(|(k, _)| k != id);
                p.per_key.push((id.clone(), *c));
            }
            if flags.contains_key("apply") {
                p.light.mode = "custom".into();
                let p = p.clone();
                if let Err(e) = Keyboard::open(None, dry, false).and_then(|kb| kb.set_lighting(&p.light.to_light(), &p.per_key_leds())) {
                    return fail(e);
                }
                store::record_showing(&p.name);
            }
            if let Err(e) = st.save() {
                return fail(e);
            }
            println!("Imported {} key colour{} into \"{}\"{}.", colours.len(), if colours.len() == 1 { "" } else { "s" }, active,
                     if flags.contains_key("apply") { " and sent them to the keyboard" } else { " (add --apply to send them)" });
            0
        }
        other => fail(format!("unknown colors command '{}' (export, import)", other)),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn boolean_flags_take_no_value() {
        let args: Vec<String> = ["colors", "import", "map.json", "--apply", "--name", "x"].iter().map(|s| s.to_string()).collect();
        let (words, flags, _) = super::parse_args(&args);
        assert_eq!(words, vec!["colors", "import", "map.json"]);
        assert_eq!(flags.get("apply").map(|s| s.as_str()), Some("1"));
        assert_eq!(flags.get("name").map(|s| s.as_str()), Some("x"));
        let args: Vec<String> = ["colors", "import", "--replace", "map.json"].iter().map(|s| s.to_string()).collect();
        assert_eq!(super::parse_args(&args).0, vec!["colors", "import", "map.json"]);
    }
}
