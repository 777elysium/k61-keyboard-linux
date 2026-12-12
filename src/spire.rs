//! Slay the Spire on the keys, through the CommunicationMod mod (with ModTheSpire and BaseMod).
//!
//! CommunicationMod starts an outside program and sends it the game state as one JSON object
//! per line on stdin; the program says "ready" on stdout first. `kludgekit spire` is that
//! program: it turns the state into key colours and sends them to the helper's game-data layer
//! (overlay.rs). `kludgekit spire setup` writes CommunicationMod's config to start it.
//!
//! On the keys (RK61):
//!
//! - 1–0: the cards in your hand (the game's own card hotkeys): attacks red, skills green,
//!   powers blue, status and curses grey/purple; cards you can't play now are dim.
//! - Tab–\ row: HP, a bar from the left (green, yellow, red and pulsing when low).
//! - A–' row: energy, one warm-white key per point. Caps and Enter turn steel blue while you have block.
//! - Z–/ row: incoming damage this turn. Pulsing red if it's more than your block, steady blue
//!   if your block covers it.
//! - Bottom row: orange in an elite fight, pulsing purple against a boss.
//! - Esc, -, = and Backspace: the character's colour (Ironclad red, Silent green, Defect blue,
//!   Watcher purple), which also tints unlit slots.
//! - The whole board flashes red when you lose HP and green when you heal; at the end of a run
//!   it glows gold for a win or pulses red for a loss.
//!
//! Nothing here sends commands to the game except "state" (asking for the state again) when it
//! hasn't heard anything for a while, so it never plays for you.

use crate::json::Json;
use crate::overlay::Entry;
use std::io::{BufRead, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const SOURCE: &str = "Slay the Spire";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardType {
    Attack,
    Skill,
    Power,
    Status,
    Curse,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub kind: CardType,
    pub playable: bool,
}

/// What the keys show, from one game-state message.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct State {
    pub in_game: bool,
    pub hp: i64,
    pub max_hp: i64,
    pub in_combat: bool,
    pub block: i64,
    pub energy: i64,
    pub hand: Vec<Card>,
    /// Damage the enemies intend to deal this turn (before block).
    pub incoming: i64,
    pub elite: bool,
    pub boss: bool,
    /// Some(true) won, Some(false) lost, on the game-over screen.
    pub game_over: Option<bool>,
    /// The character ("IRONCLAD", "THE_SILENT", "DEFECT", "WATCHER", or a modded one).
    pub class: String,
}

/// Each character's colour, shown on the keys the game data doesn't otherwise use (Esc, -, =,
/// Backspace) and as a tint on unlit slots. Modded characters get a neutral white.
pub fn character_colour(class: &str) -> [u8; 3] {
    match class {
        "IRONCLAD" => [200, 25, 15],
        "THE_SILENT" => [30, 190, 70],
        "DEFECT" => [40, 130, 255],
        "WATCHER" => [160, 60, 235],
        _ => [200, 200, 200],
    }
}

fn int(v: Option<&Json>) -> i64 {
    v.and_then(|v| v.int()).unwrap_or(0)
}

/// Read one CommunicationMod message. None if it isn't a game-state message (e.g. an error).
pub fn parse(line: &str) -> Option<State> {
    let j = crate::json::parse(line.trim())?;
    if j.get("in_game").is_none() && j.get("game_state").is_none() {
        return None;
    }
    let mut s = State { in_game: j.get("in_game").and_then(|v| v.boolean()).unwrap_or(false), ..Default::default() };
    let Some(g) = j.get("game_state") else { return Some(s) };
    s.hp = int(g.get("current_hp"));
    s.max_hp = int(g.get("max_hp"));
    s.class = g.get("class").and_then(|v| v.str()).unwrap_or("").to_string();
    let room = g.get("room_type").and_then(|v| v.str()).unwrap_or("");
    let phase = g.get("room_phase").and_then(|v| v.str()).unwrap_or("");
    if g.get("screen_type").and_then(|v| v.str()) == Some("GAME_OVER") {
        s.game_over = Some(g.get("screen_state").and_then(|st| st.get("victory")).and_then(|v| v.boolean()).unwrap_or(false));
    }
    if let Some(c) = g.get("combat_state").filter(|_| phase == "COMBAT") {
        s.in_combat = true;
        s.elite = room.contains("Elite");
        s.boss = room.contains("Boss");
        if let Some(p) = c.get("player") {
            s.block = int(p.get("block"));
            s.energy = int(p.get("energy"));
            if p.get("current_hp").is_some() {
                s.hp = int(p.get("current_hp"));
                s.max_hp = int(p.get("max_hp")).max(s.max_hp);
            }
        }
        if let Some(Json::Arr(hand)) = c.get("hand") {
            s.hand = hand.iter().map(|card| Card {
                kind: match card.get("type").and_then(|v| v.str()).unwrap_or("") {
                    "ATTACK" => CardType::Attack,
                    "SKILL" => CardType::Skill,
                    "POWER" => CardType::Power,
                    "CURSE" => CardType::Curse,
                    _ => CardType::Status,
                },
                playable: card.get("is_playable").and_then(|v| v.boolean()).unwrap_or(false),
            }).collect();
        }
        if let Some(Json::Arr(monsters)) = c.get("monsters") {
            s.incoming = monsters.iter().filter(|m| {
                !m.get("is_gone").and_then(|v| v.boolean()).unwrap_or(false)
                    && !m.get("half_dead").and_then(|v| v.boolean()).unwrap_or(false)
                    && m.get("intent").and_then(|v| v.str()).map(|i| i.starts_with("ATTACK")).unwrap_or(false)
            }).map(|m| int(m.get("move_adjusted_damage")).max(0) * int(m.get("move_hits")).max(1)).sum();
        }
    }
    Some(s)
}

const ATTACK: [u8; 3] = [235, 40, 30];
const SKILL: [u8; 3] = [40, 205, 80];
const POWER: [u8; 3] = [60, 120, 255];
const STATUS: [u8; 3] = [120, 120, 120];
const CURSE: [u8; 3] = [150, 0, 190];
const GOLD: [u8; 3] = [255, 185, 0];
/// Energy pips: warm white, so they don't blur with a half-full (yellow) HP bar.
const ENERGY: [u8; 3] = [255, 240, 205];
const SHIELD: [u8; 3] = [90, 160, 255];
const DARK: [u8; 3] = [6, 6, 6];

fn scale(c: [u8; 3], f: f32) -> [u8; 3] {
    [(c[0] as f32 * f) as u8, (c[1] as f32 * f) as u8, (c[2] as f32 * f) as u8]
}

fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    [m(a[0], b[0]), m(a[1], b[1]), m(a[2], b[2])]
}

/// A short whole-board flash: (colour, started).
#[derive(Clone, Copy, Debug)]
pub struct Flash(pub [u8; 3], pub Instant);

const FLASH: Duration = Duration::from_millis(450);

/// The layer for a state at time `t` (seconds, for pulses), with a flash if one is running.
pub fn render(s: &State, t: f32, flash: Option<Flash>, now: Instant) -> Vec<Entry> {
    let led = |id: &str| crate::protocol::key_by_id(id).map(|k| k.led);
    let mut out: Vec<Entry> = Vec::new();
    let mut put = |id: &str, c: [u8; 3], a: f32| {
        if let Some(l) = led(id) {
            out.push((l, c, a));
        }
    };
    let pulse = |speed: f32| 0.5 + 0.5 * (t * speed).sin();
    if !s.in_game {
        return Vec::new();
    }
    let accent = character_colour(&s.class);
    // unlit slots carry a hint of the character's colour
    let dark = mix(DARK, accent, 0.08);
    if let Some(won) = s.game_over {
        let c = if won { GOLD } else { [220, 0, 0] };
        let a = if won { 0.85 } else { 0.35 + 0.5 * pulse(2.5) };
        for k in crate::protocol::layout() {
            put(k.id, c, a);
        }
        return out;
    }
    // the character's colour on the keys nothing else uses
    for id in ["Esc", "Minus", "Equal", "Backspace"] {
        put(id, accent, 0.9);
    }
    // HP along the Tab row
    let hp_row = ["Tab", "Q", "W", "E", "R", "T", "Y", "U", "I", "O", "P", "LBracket", "RBracket", "Backslash"];
    if s.max_hp > 0 {
        let frac = (s.hp as f32 / s.max_hp as f32).clamp(0.0, 1.0);
        let colour = if frac > 0.5 {
            mix([255, 200, 0], [40, 220, 60], (frac - 0.5) * 2.0)
        } else {
            mix([230, 0, 0], [255, 200, 0], (frac - 0.25).max(0.0) * 4.0)
        };
        let lit = frac * hp_row.len() as f32;
        for (i, id) in hp_row.iter().enumerate() {
            let fill = (lit - i as f32).clamp(0.0, 1.0);
            let c = if frac < 0.25 && fill > 0.0 { scale(colour, 0.45 + 0.55 * pulse(6.0)) } else { colour };
            put(id, mix([30, 0, 0], c, fill), 0.95);
        }
    }
    if s.in_combat {
        // the hand on 1–0
        let digits = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
        for (i, id) in digits.iter().enumerate() {
            match s.hand.get(i) {
                Some(card) => {
                    let c = match card.kind {
                        CardType::Attack => ATTACK,
                        CardType::Skill => SKILL,
                        CardType::Power => POWER,
                        CardType::Status => STATUS,
                        CardType::Curse => CURSE,
                    };
                    put(id, if card.playable { c } else { scale(c, 0.15) }, 1.0);
                }
                None => put(id, dark, 0.9),
            }
        }
        // energy along the home row, block on Caps and Enter
        let home = ["A", "S", "D", "F", "G", "H", "J", "K", "L", "Semicolon", "Quote"];
        for (i, id) in home.iter().enumerate() {
            if (i as i64) < s.energy {
                put(id, ENERGY, 1.0);
            } else {
                put(id, dark, 0.85);
            }
        }
        for id in ["Caps", "Enter"] {
            if s.block > 0 {
                put(id, SHIELD, 0.95);
            } else {
                put(id, dark, 0.85);
            }
        }
        // incoming damage along the Z row
        let z_row = ["LShift", "Z", "X", "C", "V", "B", "N", "M", "Comma", "Period", "Slash", "RShift"];
        if s.incoming > s.block {
            let hurt = ((s.incoming - s.block) as f32 / s.hp.max(1) as f32).clamp(0.15, 1.0);
            let a = (0.35 + 0.65 * hurt) * (0.55 + 0.45 * pulse(5.0 + 5.0 * hurt));
            for id in z_row {
                put(id, [255, 0, 0], a);
            }
        } else if s.incoming > 0 {
            for id in z_row {
                put(id, SHIELD, 0.6);
            }
        }
        // elites and bosses on the bottom row
        if s.elite || s.boss {
            let (c, a) = if s.boss { ([170, 0, 255], 0.5 + 0.4 * pulse(2.0)) } else { ([255, 110, 0], 0.8) };
            for id in ["LCtrl", "Win", "LAlt", "Space", "RAlt", "Menu", "RCtrl", "Fn"] {
                put(id, c, a);
            }
        }
    }
    add_flash(&mut out, flash, now);
    out
}

/// A whole-board flash over a layer, fading out over FLASH.
pub fn add_flash(out: &mut Vec<Entry>, flash: Option<Flash>, now: Instant) {
    if let Some(Flash(c, at)) = flash {
        let age = now.saturating_duration_since(at).as_secs_f32() / FLASH.as_secs_f32();
        if age < 1.0 {
            let a = 0.8 * (1.0 - age);
            for k in crate::protocol::layout() {
                let under = out.iter().rev().find(|(l, _, _)| *l == k.led).copied();
                let (base, ba) = under.map(|(_, c, a)| (c, a)).unwrap_or((c, 0.0));
                // blend the flash over whatever this key shows
                out.push((k.led, mix(base, c, a / (ba.max(a)).max(0.01)), ba.max(a)));
            }
        }
    }
}

/// Where CommunicationMod reads its settings (and the Steam Flatpak's copy, if that's used).
pub fn config_paths() -> Vec<std::path::PathBuf> {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default();
    let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let mut v = vec![xdg.join("ModTheSpire/CommunicationMod/config.properties")];
    let flatpak = home.join(".var/app/com.valvesoftware.Steam/config");
    if flatpak.is_dir() {
        v.push(flatpak.join("ModTheSpire/CommunicationMod/config.properties"));
    }
    v
}

/// Make CommunicationMod start `kludgekit spire` with the game, keeping its other settings.
pub fn setup() -> Result<Vec<String>, String> {
    let exe = std::env::var_os("APPIMAGE").map(std::path::PathBuf::from)
        .or_else(|| std::env::current_exe().ok()).ok_or("can't find the KludgeKit program")?;
    let exe = exe.to_string_lossy().to_string();
    // CommunicationMod splits its command at spaces, so it runs a small launcher at a fixed path
    // instead of the program itself (which may live in "kludgekit (2)" or similar).
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from).ok_or("HOME isn't set")?;
    let launcher = home.join(".local/share/kludgekit/spire-launcher");
    write_launcher(&launcher, &exe)?;
    let launcher = launcher.to_string_lossy().to_string();
    if launcher.contains(' ') {
        return Err(format!("your home folder's path has a space in it ({}), which CommunicationMod can't run.", launcher));
    }
    setup_into(&config_paths(), &launcher)
}

/// A shell script that runs `kludgekit spire`: this program if it's still there, otherwise
/// `kludgekit` from PATH (an install with install.sh).
fn write_launcher(path: &std::path::Path, exe: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    }
    let quoted = format!("'{}'", exe.replace('\'', "'\\''"));
    let script = format!("#!/bin/sh\n# Started by CommunicationMod (Slay the Spire). Written by `kludgekit spire setup`.\n\
                          if [ -x {q} ]; then exec {q} spire; fi\nexec kludgekit spire\n", q = quoted);
    std::fs::write(path, script).map_err(|e| format!("{}: {}", path.display(), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("{}: {}", path.display(), e))?;
    }
    Ok(())
}

fn setup_into(paths: &[std::path::PathBuf], exe: &str) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    for path in paths {
        let old = std::fs::read_to_string(path).unwrap_or_default();
        let mut lines: Vec<String> = old.lines()
            .filter(|l| !l.trim_start().starts_with("command=") && !l.trim_start().starts_with("runAtGameStart="))
            .map(String::from).collect();
        lines.push(format!("command={}", exe.replace('\\', "\\\\").replace(':', "\\:")));
        lines.push("runAtGameStart=true".into());
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
        }
        std::fs::write(path, lines.join("\n") + "\n").map_err(|e| format!("{}: {}", path.display(), e))?;
        done.push(path.display().to_string());
    }
    Ok(done)
}

fn log(msg: &str) {
    eprintln!("kludgekit spire: {}", msg);
    let path = crate::store::config_dir().join("spire.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{}", msg);
    }
}

/// Run as CommunicationMod's outside program: until the game closes stdin.
pub fn run() -> i32 {
    // stdout is CommunicationMod's command channel: "ready" first, then only "state" requests
    let mut out = std::io::stdout();
    if writeln!(out, "ready").and_then(|_| out.flush()).is_err() {
        return 1;
    }
    let _ = std::fs::write(crate::store::config_dir().join("spire.log"), "");
    log("started by CommunicationMod; waiting for the game state");
    let latest: Arc<Mutex<(Option<State>, Instant, bool)>> = Arc::new(Mutex::new((None, Instant::now(), false)));
    {
        let latest = latest.clone();
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            let mut first = true;
            for line in stdin.lock().lines() {
                let Ok(line) = line else { break };
                match parse(&line) {
                    Some(s) => {
                        if first {
                            log("receiving the game state");
                            first = false;
                        }
                        if let Ok(mut l) = latest.lock() {
                            *l = (Some(s), Instant::now(), false);
                        }
                    }
                    None if !line.trim().is_empty() => log(&format!("ignored a message: {}", line.chars().take(120).collect::<String>())),
                    None => {}
                }
            }
            if let Ok(mut l) = latest.lock() {
                l.2 = true; // the game closed
            }
        });
    }
    let sender = crate::overlay::Sender::new(SOURCE);
    let start = Instant::now();
    let mut last: Option<State> = None;
    let mut flash: Option<Flash> = None;
    let mut sent: Option<(Vec<Entry>, Instant)> = None;
    let mut asked = Instant::now();
    loop {
        let (state, at, closed) = latest.lock().map(|l| (l.0.clone(), l.1, l.2)).unwrap_or((None, Instant::now(), true));
        if closed {
            sender.send(&[]);
            log("the game closed");
            return 0;
        }
        let now = Instant::now();
        if let Some(s) = &state {
            if let Some(prev) = &last {
                if s.in_game && prev.in_game && s.max_hp > 0 && prev.max_hp > 0 {
                    if s.hp < prev.hp {
                        flash = Some(Flash([255, 0, 0], now));
                    } else if s.hp > prev.hp {
                        flash = Some(Flash([0, 255, 80], now));
                    }
                }
            }
            last = Some(s.clone());
            let layer = render(s, start.elapsed().as_secs_f32(), flash, now);
            let changed = sent.as_ref().map(|(l, _)| l != &layer).unwrap_or(true);
            let stale = sent.as_ref().map(|(_, t)| t.elapsed() > Duration::from_millis(500)).unwrap_or(true);
            if changed || stale {
                sender.send(&layer);
                sent = Some((layer, now));
            }
        }
        // heard nothing for a while: ask for the state (never any other command)
        if now.saturating_duration_since(at) > Duration::from_secs(3) && asked.elapsed() > Duration::from_secs(3) {
            let _ = writeln!(out, "state").and_then(|_| out.flush());
            asked = now;
        }
        std::thread::sleep(Duration::from_millis(33));
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A combat state shaped like CommunicationMod's (trimmed).
    pub const COMBAT: &str = r#"{"available_commands":["play","end","state"],"ready_for_command":true,"in_game":true,
      "game_state":{"screen_type":"NONE","room_phase":"COMBAT","room_type":"MonsterRoomElite","current_hp":40,"max_hp":80,
        "floor":6,"act":1,"gold":120,"class":"IRONCLAD",
        "combat_state":{"turn":2,
          "player":{"current_hp":40,"max_hp":80,"block":5,"energy":2,"powers":[]},
          "hand":[{"name":"Strike","type":"ATTACK","cost":1,"is_playable":true},
                  {"name":"Defend","type":"SKILL","cost":1,"is_playable":true},
                  {"name":"Inflame","type":"POWER","cost":3,"is_playable":false},
                  {"name":"Wound","type":"STATUS","cost":-2,"is_playable":false}],
          "monsters":[{"name":"Gremlin Nob","intent":"ATTACK","move_adjusted_damage":14,"move_hits":1,"is_gone":false,"half_dead":false},
                      {"name":"Cultist","intent":"ATTACK_BUFF","move_adjusted_damage":3,"move_hits":2,"is_gone":false,"half_dead":false},
                      {"name":"Gone","intent":"ATTACK","move_adjusted_damage":99,"move_hits":1,"is_gone":true,"half_dead":false},
                      {"name":"Buffer","intent":"BUFF","move_adjusted_damage":-1,"move_hits":0,"is_gone":false,"half_dead":false}],
          "draw_pile":[],"discard_pile":[]}}}"#;

    fn colour(layer: &[Entry], id: &str) -> Option<([u8; 3], f32)> {
        let l = crate::protocol::key_by_id(id).unwrap().led;
        layer.iter().rev().find(|(x, _, _)| *x == l).map(|(_, c, a)| (*c, *a))
    }

    #[test]
    fn reads_a_combat_state() {
        let s = parse(COMBAT).unwrap();
        assert!(s.in_game && s.in_combat && s.elite && !s.boss);
        assert_eq!((s.hp, s.max_hp, s.block, s.energy), (40, 80, 5, 2));
        assert_eq!(s.hand.len(), 4);
        assert_eq!(s.hand[0], Card { kind: CardType::Attack, playable: true });
        assert_eq!(s.hand[2], Card { kind: CardType::Power, playable: false });
        assert_eq!(s.incoming, 14 + 3 * 2); // the gone monster and the buffing one don't count
    }

    #[test]
    fn draws_hand_hp_energy_block_danger_and_elite() {
        let s = parse(COMBAT).unwrap();
        let l = render(&s, 0.0, None, Instant::now());
        assert_eq!(colour(&l, "1").unwrap().0, ATTACK);
        assert_eq!(colour(&l, "2").unwrap().0, SKILL);
        assert_eq!(colour(&l, "3").unwrap().0, scale(POWER, 0.15)); // can't afford it
        let dark = mix(DARK, character_colour("IRONCLAD"), 0.08);
        assert_eq!(colour(&l, "5").unwrap().0, dark); // no fifth card, tinted for the Ironclad
        assert_eq!(colour(&l, "A").unwrap().0, ENERGY);
        assert_eq!(colour(&l, "S").unwrap().0, ENERGY);
        assert_eq!(colour(&l, "D").unwrap().0, dark); // 2 energy
        assert_eq!(colour(&l, "Caps").unwrap().0, SHIELD); // block
        assert_eq!(colour(&l, "Z").unwrap().0, [255, 0, 0]); // 20 incoming > 5 block
        assert_eq!(colour(&l, "Space").unwrap().0, [255, 110, 0]); // elite
        // HP 40/80: half the Tab row is lit
        let lit = ["Tab", "Q", "W", "E", "R", "T", "Y"].iter().all(|id| colour(&l, id).unwrap().0 != [30, 0, 0]);
        assert!(lit && colour(&l, "Backslash").unwrap().0 == [30, 0, 0]);
        // Esc, -, = and Backspace show the character's colour
        assert_eq!(colour(&l, "Esc").unwrap().0, character_colour("IRONCLAD"));
        assert_eq!(colour(&l, "Backspace").unwrap().0, character_colour("IRONCLAD"));
        let mut watcher = s.clone();
        watcher.class = "WATCHER".into();
        assert_eq!(colour(&render(&watcher, 0.0, None, Instant::now()), "Esc").unwrap().0, [160, 60, 235]);
        watcher.class = "MOD_CHARACTER".into();
        assert_eq!(colour(&render(&watcher, 0.0, None, Instant::now()), "Esc").unwrap().0, [200, 200, 200]);
    }

    #[test]
    fn block_that_covers_the_attack_is_blue_and_outside_combat_only_hp_shows() {
        let mut s = parse(COMBAT).unwrap();
        s.block = 30;
        assert_eq!(colour(&render(&s, 0.0, None, Instant::now()), "Z").unwrap().0, SHIELD);
        let map = parse(r#"{"in_game":true,"game_state":{"screen_type":"MAP","room_phase":"COMPLETE","current_hp":70,"max_hp":80}}"#).unwrap();
        let l = render(&map, 0.0, None, Instant::now());
        assert!(colour(&l, "Q").is_some() && colour(&l, "1").is_none() && colour(&l, "A").is_none());
        // main menu: nothing
        assert!(render(&parse(r#"{"in_game":false,"ready_for_command":true}"#).unwrap(), 0.0, None, Instant::now()).is_empty());
        // not a state message
        assert!(parse(r#"{"error":"Invalid command"}"#).is_none());
        assert!(parse("garbage").is_none());
    }

    #[test]
    fn end_of_run_and_flashes() {
        let won = parse(r#"{"in_game":true,"game_state":{"screen_type":"GAME_OVER","screen_state":{"victory":true,"score":900},"current_hp":5,"max_hp":80}}"#).unwrap();
        assert_eq!(won.game_over, Some(true));
        let l = render(&won, 0.0, None, Instant::now());
        assert_eq!(l.len(), crate::protocol::layout().len());
        assert!(l.iter().all(|(_, c, _)| *c == GOLD));
        let s = parse(COMBAT).unwrap();
        let now = Instant::now();
        let flashed = render(&s, 0.0, Some(Flash([255, 0, 0], now)), now);
        assert!(colour(&flashed, "Esc").unwrap().1 > 0.5); // even keys the layer leaves alone
        let later = render(&s, 0.0, Some(Flash([255, 0, 0], now)), now + Duration::from_secs(1));
        assert_eq!(colour(&later, "Esc").unwrap().0, character_colour("IRONCLAD")); // back after the flash
    }

    #[test]
    fn setup_writes_the_config_and_keeps_other_settings() {
        let dir = std::env::temp_dir().join(format!("kk-spire-{}", std::process::id()));
        let cfg = dir.join("ModTheSpire/CommunicationMod/config.properties");
        std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        std::fs::write(&cfg, "#comment\ncommand=python3 bot.py\nverbose=true\n").unwrap();
        let paths = setup_into(&[cfg.clone()], "/home/me/.local/share/kludgekit/spire-launcher").unwrap();
        assert!(paths[0].ends_with("config.properties"));
        let text = std::fs::read_to_string(&cfg).unwrap();
        assert!(text.contains("#comment") && text.contains("verbose=true") && !text.contains("bot.py"), "{}", text);
        assert!(text.lines().any(|l| l == "command=/home/me/.local/share/kludgekit/spire-launcher"), "{}", text);
        // the launcher runs a program whose path has spaces (and quotes) in it
        let launcher = dir.join("spire-launcher");
        let prog_dir = dir.join("kludgekit (2)/it's here");
        std::fs::create_dir_all(&prog_dir).unwrap();
        let prog = prog_dir.join("kludgekit");
        std::fs::write(&prog, "#!/bin/sh\necho \"ran with $1\"\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&prog, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        write_launcher(&launcher, &prog.to_string_lossy()).unwrap();
        let out = std::process::Command::new(&launcher).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "ran with spire");
        assert!(text.contains("runAtGameStart=true"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
