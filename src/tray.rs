//! System tray icon for the background helper (StatusNotifierItem + dbusmenu over D-Bus).
//!
//! Works on KDE Plasma and on GNOME with the AppIndicator extension (shipped on Bazzite).
//! The tray runs on its own thread: it gets status updates from the helper's main loop over a
//! channel and reports clicks back through a callback. It never touches the keyboard itself.

use crate::dbus::{dict, s, var, Conn, Msg, Val, CALL, SIGNAL};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub show: bool,
    pub active: String,
    pub profiles: Vec<String>,
    /// Game profile in use right now, if any.
    pub game: Option<String>,
    pub dimmed: bool,
    /// Colour of the profile on the keyboard; None = random colours, Some(black) = lights off.
    pub color: Option<[u8; 3]>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Open,
    UseProfile(String),
    Quit,
}

const ITEM_PATH: &str = "/StatusNotifierItem";
const MENU_PATH: &str = "/MenuBar";
const SNI: &str = "org.kde.StatusNotifierItem";
const MENU: &str = "com.canonical.dbusmenu";
const PROPS: &str = "org.freedesktop.DBus.Properties";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

// menu item ids
const ID_OPEN: i32 = 1;
const ID_SEP1: i32 = 2;
const ID_PROFILES: i32 = 3;
const ID_STATE: i32 = 4;
const ID_SEP2: i32 = 5;
const ID_QUIT: i32 = 6;
const ID_PROFILE0: i32 = 100;

pub fn spawn(status: Receiver<Status>, on_event: impl Fn(Event) + Send + 'static) {
    std::thread::spawn(move || run(status, on_event));
}

fn run(status_rx: Receiver<Status>, on_event: impl Fn(Event)) {
    let mut status: Option<Status> = None;
    let mut tray: Option<Tray> = None;
    let mut retry_at = Instant::now();
    loop {
        // newest status wins
        loop {
            match status_rx.try_recv() {
                Ok(s) => status = Some(s),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        let Some(st) = status.clone() else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        if !st.show {
            tray = None; // closing the connection removes the icon
            std::thread::sleep(Duration::from_millis(500));
            continue;
        }
        if tray.is_none() {
            if Instant::now() < retry_at {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            match Tray::connect(st.clone()) {
                Ok(t) => tray = Some(t),
                Err(_) => {
                    retry_at = Instant::now() + Duration::from_secs(15);
                    continue;
                }
            }
        }
        let t = tray.as_mut().unwrap();
        let ok = t.update(st).and_then(|_| t.pump(Duration::from_millis(400), &on_event));
        if ok.is_err() {
            tray = None;
            retry_at = Instant::now() + Duration::from_secs(5);
        }
    }
}

struct Tray {
    conn: Conn,
    name: String,
    st: Status,
    revision: u32,
}

impl Tray {
    fn connect(st: Status) -> Result<Tray, String> {
        let mut conn = Conn::session()?;
        let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
        conn.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName",
                  vec![s(&name), Val::U32(4)])?;
        conn.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "AddMatch",
                  vec![s(&format!("type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='{}'", WATCHER))])?;
        let mut t = Tray { conn, name, st, revision: 1 };
        t.register(); // fine if no tray is there yet: we register again when one appears
        Ok(t)
    }

    fn register(&mut self) {
        let name = self.name.clone();
        let _ = self.conn.call(WATCHER, "/StatusNotifierWatcher", WATCHER, "RegisterStatusNotifierItem", vec![s(&name)]);
    }

    fn update(&mut self, st: Status) -> Result<(), String> {
        if st == self.st {
            return Ok(());
        }
        let icon_changed = st.color != self.st.color || st.dimmed != self.st.dimmed;
        self.st = st;
        self.revision += 1;
        let rev = self.revision;
        self.conn.signal(MENU_PATH, MENU, "LayoutUpdated", vec![Val::U32(rev), Val::I32(0)])?;
        self.conn.signal(ITEM_PATH, SNI, "NewToolTip", vec![])?;
        if icon_changed {
            self.conn.signal(ITEM_PATH, SNI, "NewIcon", vec![])?;
        }
        Ok(())
    }

    fn pump(&mut self, wait: Duration, on_event: &impl Fn(Event)) -> Result<(), String> {
        let end = Instant::now() + wait;
        while let Some(m) = self.conn.next(end.saturating_duration_since(Instant::now()))? {
            if m.kind == SIGNAL && m.member == "NameOwnerChanged" && m.arg_str(0) == WATCHER && !m.arg_str(2).is_empty() {
                self.register(); // the panel (re)started
            } else if m.kind == CALL {
                self.handle(&m, on_event)?;
            }
            if Instant::now() >= end {
                break;
            }
        }
        Ok(())
    }

    fn handle(&mut self, m: &Msg, on_event: &impl Fn(Event)) -> Result<(), String> {
        let c = &mut self.conn;
        match (m.path.as_str(), m.interface.as_str(), m.member.as_str()) {
            (_, "org.freedesktop.DBus.Peer", "Ping") => c.reply(m, vec![]),
            (_, "org.freedesktop.DBus.Introspectable", "Introspect") => c.reply(m, vec![s(&introspect(&m.path))]),
            (ITEM_PATH, PROPS, "Get") => match item_props(&self.st).into_iter().find(|(k, _)| *k == m.arg_str(1)) {
                Some((_, v)) => c.reply(m, vec![var(v)]),
                None => c.error(m, "org.freedesktop.DBus.Error.UnknownProperty", "no such property"),
            },
            (ITEM_PATH, PROPS, "GetAll") => c.reply(m, vec![dict(if m.arg_str(0) == SNI || m.arg_str(0).is_empty() { item_props(&self.st) } else { vec![] })]),
            (ITEM_PATH, SNI, "Activate") | (ITEM_PATH, SNI, "SecondaryActivate") => {
                on_event(Event::Open);
                c.reply(m, vec![])
            }
            (ITEM_PATH, SNI, "ContextMenu") | (ITEM_PATH, SNI, "Scroll") | (ITEM_PATH, SNI, "ProvideXdgActivationToken") => c.reply(m, vec![]),
            (MENU_PATH, PROPS, "Get") => match menu_props().into_iter().find(|(k, _)| *k == m.arg_str(1)) {
                Some((_, v)) => c.reply(m, vec![var(v)]),
                None => c.error(m, "org.freedesktop.DBus.Error.UnknownProperty", "no such property"),
            },
            (MENU_PATH, PROPS, "GetAll") => c.reply(m, vec![dict(if m.arg_str(0) == MENU || m.arg_str(0).is_empty() { menu_props() } else { vec![] })]),
            (MENU_PATH, MENU, "GetLayout") => {
                let parent = m.arg_int(0) as i32;
                let depth = m.arg_int(1) as i32;
                c.reply(m, vec![Val::U32(self.revision), node(&self.st, parent, depth)])
            }
            (MENU_PATH, MENU, "GetGroupProperties") => {
                let mut ids: Vec<i32> = match m.body.first() {
                    Some(Val::Arr(_, v)) => v.iter().filter_map(|x| x.int()).map(|x| x as i32).collect(),
                    _ => vec![],
                };
                if ids.is_empty() {
                    ids = all_ids(&self.st);
                }
                let out = ids.into_iter().filter(|id| all_ids(&self.st).contains(id))
                    .map(|id| Val::Struct(vec![Val::I32(id), dict(item(&self.st, id))])).collect();
                c.reply(m, vec![Val::Arr("(ia{sv})".into(), out)])
            }
            (MENU_PATH, MENU, "GetProperty") => {
                let id = m.arg_int(0) as i32;
                match item(&self.st, id).into_iter().find(|(k, _)| *k == m.arg_str(1)) {
                    Some((_, v)) => c.reply(m, vec![var(v)]),
                    None => c.error(m, "org.freedesktop.DBus.Error.InvalidArgs", "no such property"),
                }
            }
            (MENU_PATH, MENU, "Event") => {
                if m.arg_str(1) == "clicked" {
                    clicked(&self.st, m.arg_int(0) as i32, on_event);
                }
                c.reply(m, vec![])
            }
            (MENU_PATH, MENU, "EventGroup") => {
                if let Some(Val::Arr(_, evs)) = m.body.first() {
                    for e in evs {
                        if let Val::Struct(f) = e {
                            if f.get(1).and_then(|v| v.str()) == Some("clicked") {
                                clicked(&self.st, f.first().and_then(|v| v.int()).unwrap_or(0) as i32, on_event);
                            }
                        }
                    }
                }
                c.reply(m, vec![Val::Arr("i".into(), vec![])])
            }
            (MENU_PATH, MENU, "AboutToShow") => c.reply(m, vec![Val::Bool(false)]),
            (MENU_PATH, MENU, "AboutToShowGroup") => c.reply(m, vec![Val::Arr("i".into(), vec![]), Val::Arr("i".into(), vec![])]),
            _ => c.error(m, "org.freedesktop.DBus.Error.UnknownMethod", &format!("unknown method {}.{}", m.interface, m.member)),
        }
    }
}

fn clicked(st: &Status, id: i32, on_event: &impl Fn(Event)) {
    match id {
        ID_OPEN => on_event(Event::Open),
        ID_QUIT => on_event(Event::Quit),
        id if id >= ID_PROFILE0 => {
            if let Some(p) = st.profiles.get((id - ID_PROFILE0) as usize) {
                on_event(Event::UseProfile(p.clone()));
            }
        }
        _ => {}
    }
}

fn state_line(st: &Status) -> Option<String> {
    match (&st.game, st.dimmed) {
        (Some(g), true) => Some(format!("Game: {} (dimmed)", g)),
        (Some(g), false) => Some(format!("Game: {}", g)),
        (None, true) => Some("Dimmed while you're away".into()),
        (None, false) => None,
    }
}

fn tooltip_text(st: &Status) -> String {
    let mut t = format!("Profile: {}", st.active);
    if let Some(l) = state_line(st) {
        t.push('\n');
        t.push_str(&l);
    }
    t
}

fn pixmaps(st: &Status) -> Val {
    let list = [22u32, 32, 48, 64].iter().map(|&n| {
        let px = icon(n, st.color, st.dimmed);
        Val::Struct(vec![Val::I32(n as i32), Val::I32(n as i32), Val::Arr("y".into(), px.into_iter().map(Val::Byte).collect())])
    }).collect();
    Val::Arr("(iiay)".into(), list)
}

fn item_props(st: &Status) -> Vec<(&'static str, Val)> {
    vec![
        ("Category", s("Hardware")),
        ("Id", s("rk61-keyboard")),
        ("Title", s("RK61 Keyboard")),
        ("Status", s("Active")),
        ("WindowId", Val::I32(0)),
        ("IconName", s("")),
        ("IconPixmap", pixmaps(st)),
        ("OverlayIconName", s("")),
        ("OverlayIconPixmap", Val::Arr("(iiay)".into(), vec![])),
        ("AttentionIconName", s("")),
        ("AttentionIconPixmap", Val::Arr("(iiay)".into(), vec![])),
        ("AttentionMovieName", s("")),
        ("IconThemePath", s("")),
        ("ToolTip", Val::Struct(vec![s(""), Val::Arr("(iiay)".into(), vec![]), s("RK61 Keyboard"), s(&tooltip_text(st))])),
        ("ItemIsMenu", Val::Bool(false)),
        ("Menu", Val::Obj(MENU_PATH.into())),
    ]
}

fn menu_props() -> Vec<(&'static str, Val)> {
    vec![
        ("Version", Val::U32(3)),
        ("TextDirection", s("ltr")),
        ("Status", s("normal")),
        ("IconThemePath", Val::Arr("s".into(), vec![])),
    ]
}

fn children(st: &Status, id: i32) -> Vec<i32> {
    match id {
        0 => {
            let mut v = vec![ID_OPEN, ID_SEP1, ID_PROFILES];
            if state_line(st).is_some() {
                v.push(ID_STATE);
            }
            v.extend([ID_SEP2, ID_QUIT]);
            v
        }
        ID_PROFILES => (0..st.profiles.len() as i32).map(|i| ID_PROFILE0 + i).collect(),
        _ => vec![],
    }
}

fn all_ids(st: &Status) -> Vec<i32> {
    let mut v = vec![0];
    v.extend(children(st, 0));
    v.extend(children(st, ID_PROFILES));
    v
}

/// Labels treat "_" as a mnemonic marker.
fn label(t: &str) -> Val {
    s(&t.replace('_', "__"))
}

fn item(st: &Status, id: i32) -> Vec<(&'static str, Val)> {
    match id {
        0 => vec![("children-display", s("submenu"))],
        ID_OPEN => vec![("label", s("Open RK61 Keyboard"))],
        ID_SEP1 | ID_SEP2 => vec![("type", s("separator"))],
        ID_PROFILES => vec![("label", s("Profile")), ("children-display", s("submenu"))],
        ID_STATE => vec![("label", label(&state_line(st).unwrap_or_default())), ("enabled", Val::Bool(false))],
        ID_QUIT => vec![("label", s("Quit helper"))],
        id if id >= ID_PROFILE0 => {
            let name = st.profiles.get((id - ID_PROFILE0) as usize).cloned().unwrap_or_default();
            vec![("label", label(&name)), ("toggle-type", s("radio")),
                 ("toggle-state", Val::I32(if name == st.active { 1 } else { 0 }))]
        }
        _ => vec![],
    }
}

fn node(st: &Status, id: i32, depth: i32) -> Val {
    let kids = if depth == 0 {
        vec![]
    } else {
        children(st, id).into_iter().map(|k| var(node(st, k, if depth < 0 { -1 } else { depth - 1 }))).collect()
    };
    Val::Struct(vec![Val::I32(id), dict(item(st, id)), Val::Arr("v".into(), kids)])
}

fn introspect(path: &str) -> String {
    let body = match path {
        ITEM_PATH => r#"<interface name="org.kde.StatusNotifierItem">
<property name="Category" type="s" access="read"/><property name="Id" type="s" access="read"/>
<property name="Title" type="s" access="read"/><property name="Status" type="s" access="read"/>
<property name="WindowId" type="i" access="read"/><property name="IconName" type="s" access="read"/>
<property name="IconPixmap" type="a(iiay)" access="read"/><property name="OverlayIconName" type="s" access="read"/>
<property name="OverlayIconPixmap" type="a(iiay)" access="read"/><property name="AttentionIconName" type="s" access="read"/>
<property name="AttentionIconPixmap" type="a(iiay)" access="read"/><property name="AttentionMovieName" type="s" access="read"/>
<property name="IconThemePath" type="s" access="read"/><property name="ToolTip" type="(sa(iiay)ss)" access="read"/>
<property name="ItemIsMenu" type="b" access="read"/><property name="Menu" type="o" access="read"/>
<method name="ContextMenu"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="Activate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="SecondaryActivate"><arg name="x" type="i" direction="in"/><arg name="y" type="i" direction="in"/></method>
<method name="Scroll"><arg name="delta" type="i" direction="in"/><arg name="orientation" type="s" direction="in"/></method>
<signal name="NewTitle"/><signal name="NewIcon"/><signal name="NewAttentionIcon"/><signal name="NewOverlayIcon"/>
<signal name="NewToolTip"/><signal name="NewStatus"><arg name="status" type="s"/></signal>
</interface>"#,
        MENU_PATH => r#"<interface name="com.canonical.dbusmenu">
<property name="Version" type="u" access="read"/><property name="TextDirection" type="s" access="read"/>
<property name="Status" type="s" access="read"/><property name="IconThemePath" type="as" access="read"/>
<method name="GetLayout"><arg type="i" name="parentId" direction="in"/><arg type="i" name="recursionDepth" direction="in"/><arg type="as" name="propertyNames" direction="in"/><arg type="u" name="revision" direction="out"/><arg type="(ia{sv}av)" name="layout" direction="out"/></method>
<method name="GetGroupProperties"><arg type="ai" name="ids" direction="in"/><arg type="as" name="propertyNames" direction="in"/><arg type="a(ia{sv})" name="properties" direction="out"/></method>
<method name="GetProperty"><arg type="i" name="id" direction="in"/><arg type="s" name="name" direction="in"/><arg type="v" name="value" direction="out"/></method>
<method name="Event"><arg type="i" name="id" direction="in"/><arg type="s" name="eventId" direction="in"/><arg type="v" name="data" direction="in"/><arg type="u" name="timestamp" direction="in"/></method>
<method name="EventGroup"><arg type="a(isvu)" name="events" direction="in"/><arg type="ai" name="idErrors" direction="out"/></method>
<method name="AboutToShow"><arg type="i" name="id" direction="in"/><arg type="b" name="needUpdate" direction="out"/></method>
<method name="AboutToShowGroup"><arg type="ai" name="ids" direction="in"/><arg type="ai" name="updatesNeeded" direction="out"/><arg type="ai" name="idErrors" direction="out"/></method>
<signal name="ItemsPropertiesUpdated"><arg type="a(ia{sv})" name="updatedProps"/><arg type="a(ias)" name="removedProps"/></signal>
<signal name="LayoutUpdated"><arg type="u" name="revision"/><arg type="i" name="parent"/></signal>
<signal name="ItemActivationRequested"><arg type="i" name="id"/><arg type="u" name="timestamp"/></signal>
</interface>"#,
        _ => "",
    };
    format!(
        "<!DOCTYPE node PUBLIC \"-//freedesktop//DTD D-BUS Object Introspection 1.0//EN\" \"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd\">\n<node>\n<interface name=\"org.freedesktop.DBus.Introspectable\"><method name=\"Introspect\"><arg name=\"data\" type=\"s\" direction=\"out\"/></method></interface>\n<interface name=\"org.freedesktop.DBus.Properties\"><method name=\"Get\"><arg type=\"s\" direction=\"in\"/><arg type=\"s\" direction=\"in\"/><arg type=\"v\" direction=\"out\"/></method><method name=\"GetAll\"><arg type=\"s\" direction=\"in\"/><arg type=\"a{{sv}}\" direction=\"out\"/></method></interface>\n{}{}\n</node>",
        body,
        if path == "/" { "<node name=\"StatusNotifierItem\"/><node name=\"MenuBar\"/>" } else { "" }
    )
}

// ---------------------------------------------------------------- icon

fn hsv(h: f32) -> [f32; 3] {
    let h = (h.rem_euclid(1.0)) * 6.0;
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    match h as u32 {
        0 => [1.0, x, 0.0],
        1 => [x, 1.0, 0.0],
        2 => [0.0, 1.0, x],
        3 => [0.0, x, 1.0],
        4 => [x, 0.0, 1.0],
        _ => [1.0, 0.0, x],
    }
}

fn rounded(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> bool {
    if px < x0 || px > x1 || py < y0 || py > y1 {
        return false;
    }
    let cx = px.clamp(x0 + r, x1 - r);
    let cy = py.clamp(y0 + r, y1 - r);
    (px - cx).powi(2) + (py - cy).powi(2) <= r * r
}

/// A small keyboard: dark case, keys lit in the profile colour (rainbow for random colours,
/// grey when the lights are off, faded when dimmed). ARGB32, big-endian, as the spec wants.
pub fn icon(size: u32, color: Option<[u8; 3]>, dimmed: bool) -> Vec<u8> {
    const SS: u32 = 4; // supersampling
    let n = size as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    // keys: rows of (x0, x1) in 0..1 units
    let rows: [(f32, &[(f32, f32)]); 4] = [
        (0.30, &[(0.14, 0.26), (0.30, 0.42), (0.46, 0.58), (0.62, 0.74), (0.78, 0.86)]),
        (0.44, &[(0.14, 0.30), (0.34, 0.46), (0.50, 0.62), (0.66, 0.86)]),
        (0.58, &[(0.14, 0.36), (0.40, 0.52), (0.56, 0.68), (0.72, 0.86)]),
        (0.72, &[(0.14, 0.22), (0.26, 0.74), (0.78, 0.86)]),
    ];
    let key_h = 0.10;
    let off = color == Some([0, 0, 0]);
    let fade = if dimmed { 0.45 } else { 1.0 };
    for y in 0..size {
        for x in 0..size {
            let (mut a, mut r, mut g, mut b) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for sy in 0..SS {
                for sx in 0..SS {
                    let px = (x as f32 + (sx as f32 + 0.5) / SS as f32) / n;
                    let py = (y as f32 + (sy as f32 + 0.5) / SS as f32) / n;
                    let mut c: Option<[f32; 3]> = None;
                    if rounded(px, py, 0.04, 0.18, 0.96, 0.88, 0.10) {
                        c = Some(if rounded(px, py, 0.08, 0.22, 0.92, 0.84, 0.07) { [0.13, 0.13, 0.16] } else { [0.55, 0.55, 0.62] });
                        for (ry, keys) in rows.iter() {
                            for (kx0, kx1) in keys.iter() {
                                if rounded(px, py, *kx0, *ry, *kx1, ry + key_h, 0.02) {
                                    let k = if off {
                                        [0.45, 0.45, 0.48]
                                    } else {
                                        match color {
                                            Some(c) => [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0],
                                            None => hsv(px * 0.9 + py * 0.3),
                                        }
                                    };
                                    c = Some([k[0] * fade + 0.13 * (1.0 - fade), k[1] * fade + 0.13 * (1.0 - fade), k[2] * fade + 0.16 * (1.0 - fade)]);
                                }
                            }
                        }
                    }
                    if let Some(c) = c {
                        a += 1.0;
                        r += c[0];
                        g += c[1];
                        b += c[2];
                    }
                }
            }
            let total = (SS * SS) as f32;
            if a == 0.0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                // un-premultiplied colour = average over covered samples
                out.extend_from_slice(&[(a / total * 255.0).round() as u8, (r / a * 255.0).round() as u8,
                                        (g / a * 255.0).round() as u8, (b / a * 255.0).round() as u8]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st() -> Status {
        Status { show: true, active: "default".into(), profiles: vec!["default".into(), "my_game".into()],
                 game: Some("my_game".into()), dimmed: false, color: Some([255, 0, 0]) }
    }

    #[test]
    fn menu_tree() {
        let s = st();
        assert_eq!(children(&s, 0), vec![ID_OPEN, ID_SEP1, ID_PROFILES, ID_STATE, ID_SEP2, ID_QUIT]);
        let Val::Struct(root) = node(&s, 0, -1) else { panic!() };
        let Val::Arr(_, kids) = &root[2] else { panic!() };
        assert_eq!(kids.len(), 6);
        assert_eq!(item(&s, ID_PROFILE0 + 1)[0].1, Val::Str("my__game".into()));
        let got = std::cell::RefCell::new(vec![]);
        clicked(&s, ID_PROFILE0 + 1, &|e| got.borrow_mut().push(e));
        assert_eq!(got.into_inner(), vec![Event::UseProfile("my_game".into())]);
    }

    #[test]
    fn icon_size() {
        assert_eq!(icon(22, None, false).len(), 22 * 22 * 4);
    }
}
