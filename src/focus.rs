//! Switching profiles by the focused window, on KDE Plasma (Wayland or X11).
//!
//! Wayland gives programs no way to ask which window has focus, but KWin can tell us: the helper
//! loads a tiny KWin script over D-Bus (org.kde.kwin.Scripting). The script hooks
//! `workspace.windowActivated` and calls back into the helper (`callDBus`) with the window's
//! resourceClass, caption and process ID. The helper matches that against the profiles' bound
//! process names and Steam IDs, and switches to the match, or back to the active (desktop)
//! profile for any other window.
//!
//! Only calls from KWin itself are accepted, so another program on the session bus can't switch
//! profiles by pretending to be it.

use crate::games::{self, Proc};
use crate::store::Profile;

pub const BUS_NAME: &str = "io.github.kludgekit.Helper";
pub const PATH: &str = "/Focus";
pub const IFACE: &str = "io.github.kludgekit.Focus";
const SCRIPT_NAME: &str = "kludgekit-focus";

/// The KWin script. Plasma 6 has `windowActivated`/`activeWindow`; Plasma 5 `clientActivated`/
/// `activeClient`. Values go over as strings so every Plasma version sends the same types.
pub fn kwin_script() -> String {
    format!(r#"// KludgeKit: tells the KludgeKit helper which window has focus, so it can switch keyboard
// profiles. Loaded and replaced by the helper; safe to remove.
function report(w) {{
    if (!w) {{
        callDBus("{bus}", "{path}", "{iface}", "Activated", "", "", "0");
        return;
    }}
    callDBus("{bus}", "{path}", "{iface}", "Activated",
             String(w.resourceClass || ""), String(w.caption || ""), String(w.pid || 0));
}}
if (workspace.windowActivated) {{
    workspace.windowActivated.connect(report);
    report(workspace.activeWindow);
}} else {{
    workspace.clientActivated.connect(report);
    report(workspace.activeClient);
}}
"#, bus = BUS_NAME, path = PATH, iface = IFACE)
}

/// What KWin said about the focused window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    pub class: String,
    pub caption: String,
    pub pid: u32,
}

/// The bound profile for a focused window, if any: matched by the window's process (name, .exe
/// under Proton/Wine, Steam ID) or by its window class ("pathofexile.exe", "steam_app_2694490",
/// "soh").
pub fn profile_for<'a>(profiles: &'a [Profile], w: &Window, process: Option<Proc>) -> Option<&'a Profile> {
    if w.class.trim().is_empty() && w.caption.trim().is_empty() {
        return None;
    }
    let class = w.class.trim().to_lowercase();
    let mut cands: Vec<Proc> = process.into_iter().collect();
    if !class.is_empty() {
        let steam = class.strip_prefix("steam_app_").filter(|id| id.bytes().all(|b| b.is_ascii_digit()) && !id.is_empty())
            .map(String::from);
        let mut names = vec![class.clone()];
        // The window title too, so a link written as the game's name ("Path of Exile 2") works.
        let title = w.caption.trim().to_lowercase();
        if !title.is_empty() {
            names.push(title);
        }
        if !class.ends_with(".exe") {
            names.push(format!("{}.exe", class)); // a profile bound to "soh.exe" also matches class "soh"
        } else {
            names.push(class.trim_end_matches(".exe").to_string());
        }
        cands.push(Proc { names, steam });
    }
    profiles.iter().filter(|p| p.is_bound())
        .find(|p| p.windows.iter().any(|r| r.matches(&w.class, &w.caption)) || (!cands.is_empty() && games::matches(p, &cands)))
}

// ---------------------------------------------------------------- status for the window

/// A window the helper saw get focus, for the Game tab's "recently focused" list.
#[derive(Clone, Debug, PartialEq)]
pub struct Seen {
    pub class: String,
    pub caption: String,
    /// Names of the window's process (comm, program, .exe arguments).
    pub names: Vec<String>,
    pub steam: Option<String>,
    /// The profile it switched to, if any.
    pub profile: Option<String>,
}

impl Seen {
    /// The best thing to link a profile to: a Steam ID, else the game's .exe, else the window class.
    pub fn link(&self) -> Link {
        if let Some(id) = self.steam.clone().or_else(|| {
            self.class.strip_prefix("steam_app_").filter(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit())).map(String::from)
        }) {
            return Link::Steam(id);
        }
        if let Some(exe) = self.names.iter().find(|n| n.ends_with(".exe")) {
            return Link::Program(exe.clone());
        }
        Link::Program(self.class.to_lowercase())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Link {
    Steam(String),
    Program(String),
}

fn status_file() -> std::path::PathBuf {
    crate::store::config_dir().join("focus-status.json")
}

/// (what the helper is doing, recently focused windows newest first)
pub fn read_status() -> (String, Vec<Seen>) {
    use crate::json::Json;
    let Some(j) = std::fs::read_to_string(status_file()).ok().and_then(|t| crate::json::parse(&t)) else {
        return (String::new(), Vec::new());
    };
    let state = j.get("state").and_then(|v| v.str()).unwrap_or("").to_string();
    let mut seen = Vec::new();
    if let Some(Json::Arr(items)) = j.get("recent") {
        for i in items {
            let st = |k: &str| i.get(k).and_then(|v| v.str()).unwrap_or("").to_string();
            let names = match i.get("names") {
                Some(Json::Arr(a)) => a.iter().filter_map(|v| v.str().map(String::from)).collect(),
                _ => Vec::new(),
            };
            seen.push(Seen { class: st("class"), caption: st("caption"), names,
                             steam: Some(st("steam")).filter(|v| !v.is_empty()),
                             profile: Some(st("profile")).filter(|v| !v.is_empty()) });
        }
    }
    (state, seen)
}

fn write_status(state: &str, recent: &[Seen]) {
    use crate::json::{self, Json};
    let items = recent.iter().map(|w| json::obj(vec![
        ("class", json::s(&w.class)), ("caption", json::s(&w.caption)),
        ("names", Json::Arr(w.names.iter().map(|n| json::s(n)).collect())),
        ("steam", json::s(w.steam.as_deref().unwrap_or(""))), ("profile", json::s(w.profile.as_deref().unwrap_or(""))),
    ])).collect();
    let _ = std::fs::create_dir_all(crate::store::config_dir());
    let _ = std::fs::write(status_file(), json::obj(vec![("state", json::s(state)), ("recent", Json::Arr(items))]).to_string());
}

/// Set what the helper is doing ("Waiting for KWin", "Watching windows", ...), keeping the list.
pub fn set_state(state: &str) {
    let (_, recent) = read_status();
    write_status(state, &recent);
}

/// Add a focused window to the front of the list (one entry per window class, 8 at most).
pub fn record(w: &Window, process: Option<&Proc>, profile: Option<&str>) {
    let (state, mut recent) = read_status();
    if w.class.is_empty() {
        return;
    }
    recent.retain(|s| s.class != w.class);
    recent.insert(0, Seen {
        class: w.class.clone(),
        caption: w.caption.chars().take(80).collect(),
        names: process.map(|p| p.names.clone()).unwrap_or_default(),
        steam: process.and_then(|p| p.steam.clone()),
        profile: profile.map(String::from),
    });
    recent.truncate(8);
    write_status(&state, &recent);
}

/// The process behind a window (Linux /proc).
pub fn process_of(w: &Window) -> Option<Proc> {
    games::process(w.pid)
}

#[cfg(target_os = "linux")]
pub use watch::run;

#[cfg(target_os = "linux")]
mod watch {
    use super::*;
    use crate::dbus::{s, Conn, Msg, Val, CALL};
    use std::time::{Duration, Instant};

    fn bus_call(c: &mut Conn, member: &str, body: Vec<Val>) -> Result<Msg, String> {
        c.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", member, body)
    }

    fn kwin(c: &mut Conn, path: &str, iface: &str, member: &str, body: Vec<Val>) -> Result<Msg, String> {
        c.call("org.kde.KWin", path, iface, member, body)
    }

    /// (Re)load the script into KWin and start it. Returns KWin's unique bus name.
    fn load(c: &mut Conn) -> Result<String, String> {
        let owner = bus_call(c, "GetNameOwner", vec![s("org.kde.KWin")])
            .map_err(|_| "KWin isn't running (this needs KDE Plasma)".to_string())?.arg_str(0).to_string();
        let dir = crate::store::config_dir().join("kwin");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = dir.join(format!("{}.js", SCRIPT_NAME));
        std::fs::write(&file, kwin_script()).map_err(|e| e.to_string())?;
        let scripting = ("/Scripting", "org.kde.kwin.Scripting");
        let _ = kwin(c, scripting.0, scripting.1, "unloadScript", vec![s(SCRIPT_NAME)]);
        let id = kwin(c, scripting.0, scripting.1, "loadScript", vec![s(&file.to_string_lossy()), s(SCRIPT_NAME)])?.arg_int(0);
        if id < 0 {
            return Err("KWin refused the focus script".into());
        }
        // Plasma 6 puts loaded scripts at /Scripting/ScriptN, Plasma 5 at /N; older ones need start().
        let started = kwin(c, &format!("/Scripting/Script{}", id), "org.kde.kwin.Script", "run", vec![]).is_ok()
            || kwin(c, &format!("/{}", id), "org.kde.kwin.Script", "run", vec![]).is_ok()
            || kwin(c, scripting.0, scripting.1, "start", vec![]).is_ok();
        if !started {
            return Err("couldn't start the focus script in KWin".into());
        }
        Ok(owner)
    }

    /// Is this bus connection KWin's? Its well-known name's owner, or any connection belonging to
    /// the kwin_wayland / kwin_x11 process.
    fn from_kwin(c: &mut Conn, sender: &str, owner: &str) -> bool {
        if sender == owner {
            return true;
        }
        let Ok(m) = bus_call(c, "GetConnectionUnixProcessID", vec![s(sender)]) else { return false };
        let comm = std::fs::read_to_string(format!("/proc/{}/comm", m.arg_int(0))).unwrap_or_default();
        matches!(comm.trim(), "kwin_wayland" | "kwin_x11" | "kwin")
    }

    fn still_loaded(c: &mut Conn) -> bool {
        kwin(c, "/Scripting", "org.kde.kwin.Scripting", "isScriptLoaded", vec![s(SCRIPT_NAME)])
            .map(|m| matches!(m.body.first(), Some(Val::Bool(true))))
            .unwrap_or(false)
    }

    pub fn parse_call(m: &Msg) -> Window {
        Window { class: m.arg_str(0).to_string(), caption: m.arg_str(1).to_string(), pid: m.arg_str(2).trim().parse().unwrap_or(0) }
    }

    /// Runs until `enabled()` turns false (then unloads the script) or the channel closes.
    /// `on_focus(window)` is called for every focus change KWin reports.
    pub fn run(enabled: impl Fn() -> bool, mut on_focus: impl FnMut(Window) -> bool) {
        loop {
            while !enabled() {
                std::thread::sleep(Duration::from_secs(2));
            }
            let mut c = match Conn::session() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("focus switching: no session bus ({})", e);
                    set_state("Can't reach the session bus (is a desktop session running?)");
                    std::thread::sleep(Duration::from_secs(10));
                    continue;
                }
            };
            let named = bus_call(&mut c, "RequestName", vec![s(BUS_NAME), Val::U32(4 /* DO_NOT_QUEUE */)])
                .map(|m| m.arg_int(0) == 1).unwrap_or(false);
            if !named {
                eprintln!("focus switching: another helper owns {}", BUS_NAME);
                set_state("Another KludgeKit helper is handling focus switching");
                std::thread::sleep(Duration::from_secs(10));
                continue;
            }
            let mut kwin_owner = match load(&mut c) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("focus switching: {}", e);
                    set_state(&format!("Waiting for KWin: {}", e));
                    std::thread::sleep(Duration::from_secs(15)); // KWin may still be starting at login
                    continue;
                }
            };
            set_state("Watching windows (KWin script loaded)");
            eprintln!("focus switching: KWin script loaded");
            let mut checked = Instant::now();
            loop {
                if !enabled() {
                    let _ = kwin(&mut c, "/Scripting", "org.kde.kwin.Scripting", "unloadScript", vec![s(SCRIPT_NAME)]);
                    break;
                }
                // KWin restarts (crash, Plasma update) lose the script: put it back.
                if checked.elapsed() > Duration::from_secs(30) {
                    checked = Instant::now();
                    if !still_loaded(&mut c) {
                        match load(&mut c) {
                            Ok(o) => kwin_owner = o,
                            Err(e) => eprintln!("focus switching: {}", e),
                        }
                    }
                }
                match c.next(Duration::from_secs(1)) {
                    Ok(Some(m)) if m.kind == CALL => {
                        let ours = m.path == PATH && m.interface == IFACE && m.member == "Activated";
                        if ours && from_kwin(&mut c, &m.sender.clone(), &kwin_owner) {
                            let _ = c.reply(&m, vec![]);
                            if !on_focus(parse_call(&m)) {
                                return;
                            }
                        } else {
                            if ours {
                                eprintln!("focus switching: ignored a report from {}, which isn't KWin ({})", m.sender, kwin_owner);
                                set_state(&format!("Ignored a focus report from {} (not KWin)", m.sender));
                            }
                            let _ = c.error(&m, "org.freedesktop.DBus.Error.AccessDenied", "not accepted");
                        }
                    }
                    Ok(_) => {}
                    Err(e) => {
                        eprintln!("focus switching: bus connection lost ({}); reconnecting", e);
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bound(name: &str, procs: &[&str], steam: &[&str]) -> Profile {
        let mut p = Profile::new(name);
        p.processes = procs.iter().map(|s| s.to_string()).collect();
        p.steam_ids = steam.iter().map(|s| s.to_string()).collect();
        p
    }

    fn win(class: &str, pid: u32) -> Window {
        Window { class: class.into(), caption: String::new(), pid }
    }

    #[test]
    fn matches_focused_windows_by_class_exe_steam_id_and_process() {
        let profiles = vec![
            Profile::new("default"),
            bound("Path of Exile 2", &["PathOfExile.exe"], &["2694490"]),
            bound("Ship of Harkinian", &["soh.exe"], &[]),
            bound("OpenMW", &["openmw"], &[]),
        ];
        let name = |w: &Window, p: Option<Proc>| profile_for(&profiles, w, p).map(|p| p.name.clone());
        assert_eq!(name(&win("pathofexile.exe", 0), None).as_deref(), Some("Path of Exile 2")); // Proton window class
        assert_eq!(name(&win("steam_app_2694490", 0), None).as_deref(), Some("Path of Exile 2")); // Steam ID class
        assert_eq!(name(&win("soh", 0), None).as_deref(), Some("Ship of Harkinian")); // native build, class without .exe
        assert_eq!(name(&win("org.openmw.OpenMW", 0), Some(Proc { names: vec!["openmw".into()], steam: None })).as_deref(),
                   Some("OpenMW")); // matched through the window's process
        assert_eq!(name(&win("org.kde.konsole", 0), None), None); // alt-tab out: back to the desktop profile
        let titled = Window { class: "steam_app_1".into(), caption: "Path of Exile 2".into(), pid: 0 };
        let by_title = vec![bound("PoE 2", &["Path of Exile 2"], &[])];
        assert!(profile_for(&by_title, &titled, None).is_some()); // linked by the game's name
        assert_eq!(name(&win("", 0), None), None); // no window focused
        assert_eq!(name(&win("steam_app_", 0), None), None);
    }

    #[test]
    fn window_rules_match_class_and_title() {
        let mut p = Profile::new("Metroid Prime");
        p.windows.push(crate::store::WindowRule { class: "PrimeRecomp".into(), title_contains: "Metroid Prime".into() });
        let mut t = Profile::new("Any title");
        t.windows.push(crate::store::WindowRule { class: String::new(), title_contains: "dolphin".into() });
        let profiles = vec![Profile::new("default"), p, t];
        let pick = |class: &str, title: &str| profile_for(&profiles, &Window { class: class.into(), caption: title.into(), pid: 0 }, None)
            .map(|p| p.name.clone());
        assert_eq!(pick("primerecomp", "Metroid Prime Recompiled").as_deref(), Some("Metroid Prime")); // class ignores case
        assert_eq!(pick("primerecomp", "Settings"), None); // both parts must match
        assert_eq!(pick("org.dolphin-emu.dolphin", "Dolphin 2412").as_deref(), Some("Any title"));
        assert_eq!(pick("", "Dolphin"), Some("Any title".into())); // a title alone is enough for a title rule
        assert_eq!(pick("", ""), None);
        // saved and loaded
        let back = Profile::from_json(&profiles[1].to_json()).unwrap();
        assert_eq!(back.windows, profiles[1].windows);
        assert!(back.is_bound());
    }

    #[test]
    fn suggests_steam_id_then_exe_then_class_as_the_link() {
        let seen = |class: &str, names: &[&str], steam: Option<&str>| Seen {
            class: class.into(), caption: String::new(), names: names.iter().map(|s| s.to_string()).collect(),
            steam: steam.map(String::from), profile: None,
        };
        assert_eq!(seen("steam_app_2694490", &["wine64-preloader", "pathofexilesteam.exe"], None).link(), Link::Steam("2694490".into()));
        assert_eq!(seen("pathofexilesteam.exe", &["pathofexilesteam.exe"], Some("2694490")).link(), Link::Steam("2694490".into()));
        assert_eq!(seen("soh", &["soh.elf"], None).link(), Link::Program("soh".into()));
        assert_eq!(seen("Wine", &["wine64-preloader", "game.exe"], None).link(), Link::Program("game.exe".into()));
        // and a link made from the suggestion matches that window again
        let mut p = Profile::new("SoH");
        p.processes = vec!["soh".into()];
        let w = Window { class: "soh".into(), caption: String::new(), pid: 0 };
        assert!(profile_for(std::slice::from_ref(&p), &w, Some(Proc { names: vec!["soh.elf".into()], steam: None })).is_some());
    }

    #[test]
    fn the_kwin_script_hooks_both_plasma_versions_and_calls_back() {
        let js = kwin_script();
        for needle in ["workspace.windowActivated.connect(report)", "workspace.clientActivated.connect(report)",
                       "callDBus(\"io.github.kludgekit.Helper\", \"/Focus\", \"io.github.kludgekit.Focus\", \"Activated\"",
                       "w.resourceClass", "w.caption", "w.pid"] {
            assert!(js.contains(needle), "missing {}", needle);
        }
        assert_eq!(js.matches('{').count(), js.matches('}').count());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_the_scripts_call() {
        use crate::dbus::{s, Msg, CALL};
        let m = Msg { kind: CALL, body: vec![s("pathofexile.exe"), s("Path of Exile 2"), s("4242")], ..Default::default() };
        assert_eq!(watch::parse_call(&m), Window { class: "pathofexile.exe".into(), caption: "Path of Exile 2".into(), pid: 4242 });
        let bad = Msg { kind: CALL, body: vec![s(""), s(""), s("not a pid")], ..Default::default() };
        assert_eq!(watch::parse_call(&bad).pid, 0);
    }
}
