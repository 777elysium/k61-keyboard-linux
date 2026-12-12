//! The native window (egui 0.38). It never talks to the keyboard directly: device writes go through
//! the worker thread (src/worker.rs) and game detection runs in its own thread; both report back
//! over channels.

use eframe::egui::{self, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Stroke};
use kludgekit::device::Status;
use kludgekit::protocol::{self, Key, MODES};
use kludgekit::presets::{self, Highlights, Orientation, Rgb};
use kludgekit::store::{self as kstore, Profile, Store, MACRO_NAME_MAX, NOTE_MAX};
use kludgekit::macros;
use kludgekit::worker::{self, Cmd, Event, Worker};
use kludgekit::layer::{self, TopRow};
use kludgekit::{games, service};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const ACCENT: Color32 = Color32::from_rgb(108, 140, 255);
const KEY_BG: Color32 = Color32::from_rgb(42, 46, 56);
const WARN: Color32 = Color32::from_rgb(255, 195, 113);
const NOTE: Color32 = Color32::from_rgb(120, 220, 160);

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Lighting,
    PerKey,
    Keys,
    Macros,
    Game,
    Settings,
}

/// Recording a macro in the window: which slot, and when the last step was added.
struct Recording {
    slot: u8,
    last: std::time::Instant,
    pauses: bool,
}

/// Does the keyboard show the selected profile?
#[derive(PartialEq)]
enum KbState {
    /// Nothing written by KludgeKit yet (or the record was lost).
    Unknown,
    Matches,
    /// Another saved profile's lighting and keys are on the keyboard.
    Shows(String),
    /// Edited since it was last sent (or showing something unsaved, like dimmed lighting).
    Differs,
}

/// What clicking a key on the Per-key tab changes.
#[derive(Clone, Copy, PartialEq)]
enum Layer {
    /// The key's resting colour.
    Base,
    /// What the key does in reactive lighting.
    Reactive,
}

/// In the reactive layer, what a click sets.
#[derive(Clone, Copy, PartialEq)]
enum ReactiveTool {
    Colour,
    /// The style picked next to it (and its cooldown).
    Style,
    Inherit,
    NoTrigger,
}

/// Short label for a style on a key cap.
fn style_tag(s: kludgekit::reactive::Style, cooldown_ms: u32) -> String {
    use kludgekit::reactive::Style;
    match s {
        Style::Flash => "flash".into(),
        Style::Ripple => "ripple".into(),
        Style::Crosshair => "cross".into(),
        Style::Heatmap => "heat".into(),
        Style::Sparkle => "sparkle".into(),
        Style::Latch => "latch".into(),
        Style::Cooldown => format!("{}s", (cooldown_ms as f32 / 1000.0 * 10.0).round() / 10.0),
    }
}

enum Dialog {
    None,
    New(String),
    Rename(String),
    Delete,
    /// Import a profile from JSON: the text, the last problem, and whether the name is taken.
    Import { text: String, error: String, taken: bool },
}

struct App {
    worker: Worker,
    games_rx: Receiver<Option<String>>,
    layer_rx: Receiver<TopRow>,
    top_row: Option<TopRow>,
    store: Store,
    sel: usize,
    tab: Tab,
    status: Option<Status>,
    message: String,
    error: bool,
    busy: bool,
    dialog: Dialog,
    paint: [u8; 3],
    paint_hex: String,
    map_text: String,
    map_clear_others: bool,
    layer: Layer,
    reactive_tool: ReactiveTool,
    /// The Style tool's style and cooldown (seconds).
    key_style: kludgekit::reactive::Style,
    key_cooldown_s: f32,
    /// OpenRGB devices from the last "Find devices" (filled in by a thread).
    openrgb_found: std::sync::Arc<std::sync::Mutex<Option<Result<Vec<kludgekit::openrgb::Controller>, String>>>>,
    openrgb_looking: bool,
    /// RK keyboards plugged in: (vid, pid, writable), re-read every 2 seconds.
    detected: Vec<(u16, u16, bool)>,
    detected_at: std::time::Instant,
    remap_key: Option<&'static str>,
    /// Fingerprints of what the keyboard last accepted (lighting, keys), re-read every second.
    written: (Option<u64>, Option<u64>),
    written_read: std::time::Instant,
    /// The profile last sent to the keyboard (by anyone), re-read with `written`.
    showing: Option<String>,
    /// What the helper reports about focus switching, re-read every second.
    focus_status: (String, Vec<kludgekit::focus::Seen>),
    /// "show" / "quit" from a second launch or the tray.
    commands: Option<Receiver<String>>,
    /// The settings files as of our last load or save; anything else changing them means reload.
    disk_stamp: u64,
    disk_checked: std::time::Instant,
    focus_read: std::time::Instant,
    note_text: String,
    macro_slot: u8,
    recording: Option<Recording>,
    record_pauses: bool,
    proc_text: String,
    steam_text: String,
    bind_for: usize,
    running_game: Option<String>,
    // preset generator
    tt: [Rgb; 3],
    tt_theme: Option<usize>,
    gr_start: Rgb,
    gr_end: Rgb,
    gr_orient: Orientation,
    gm_base: Rgb,
    gm_bright: u8,
    gm_high: Rgb,
    gm_keys: Highlights,
}

fn spawn_game_watcher(ctx: egui::Context) -> Receiver<Option<String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || loop {
        let st = Store::load();
        let found = games::running_game(&st.profiles, &games::scan()).map(|p| p.name.clone());
        if tx.send(found).is_err() {
            return;
        }
        ctx.request_repaint();
        std::thread::sleep(Duration::from_secs(2));
    });
    rx
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> App {
        let ctx = cc.egui_ctx.clone();
        ctx.set_theme(egui::Theme::Dark);
        // SIGINT/SIGTERM/SIGHUP close the window the normal way (on_exit waits for writes).
        kludgekit::shutdown::install();
        {
            let ctx = ctx.clone();
            kludgekit::shutdown::on_request(move || {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx.request_repaint();
            });
        }
        let repaint = ctx.clone();
        let worker = worker::spawn(move || repaint.request_repaint());
        let games_rx = spawn_game_watcher(ctx.clone());
        let (layer_tx, layer_rx) = mpsc::channel();
        let repaint_layer = ctx.clone();
        layer::watch(layer_tx, move || repaint_layer.request_repaint());
        let store = Store::load();
        let sel = store.profiles.iter().position(|p| p.name == store.settings.active).unwrap_or(0);
        // Starts the helper and adds it to the session's autostart (or removes it), per Settings.
        service::sync_with_settings(&store);
        let mut app = App {
            worker,
            games_rx,
            layer_rx,
            top_row: layer::last_known(),
            store,
            sel,
            tab: Tab::Lighting,
            status: None,
            message: String::new(),
            error: false,
            busy: false,
            dialog: Dialog::None,
            paint: [255, 60, 60],
            paint_hex: kstore::color_hex([255, 60, 60]),
            map_text: String::new(),
            layer: Layer::Base,
            reactive_tool: ReactiveTool::Colour,
            key_style: kludgekit::reactive::Style::Latch,
            key_cooldown_s: 5.0,
            openrgb_found: Default::default(),
            openrgb_looking: false,
            detected: Vec::new(),
            detected_at: std::time::Instant::now() - Duration::from_secs(10),
            map_clear_others: false,
            remap_key: None,
            written: (None, None),
            written_read: std::time::Instant::now() - Duration::from_secs(10),
            showing: None,
            focus_status: (String::new(), Vec::new()),
            commands: None,
            disk_stamp: kstore::disk_stamp(),
            disk_checked: std::time::Instant::now(),
            focus_read: std::time::Instant::now() - Duration::from_secs(10),
            note_text: String::new(),
            macro_slot: 1,
            recording: None,
            record_pauses: false,
            proc_text: String::new(),
            steam_text: String::new(),
            bind_for: usize::MAX,
            running_game: None,
            tt: [presets::THEMES[0].alphas, presets::THEMES[0].modifiers, presets::THEMES[0].accents],
            tt_theme: Some(0),
            gr_start: [0, 200, 255],
            gr_end: [255, 0, 170],
            gr_orient: Orientation::Horizontal,
            gm_base: [255, 255, 255],
            gm_bright: 15,
            gm_high: [255, 40, 40],
            gm_keys: Highlights::default(),
        };
        app.load_bind_text();
        app
    }

    /// Whether the keyboard matches the selected profile, from what it last accepted.
    fn keyboard_state(&mut self) -> KbState {
        if self.written_read.elapsed() > Duration::from_secs(1) {
            self.written = (kludgekit::device::written(protocol::SEC_LIGHT), kludgekit::device::written(protocol::SEC_KEYMAP));
            self.showing = kstore::showing();
            self.written_read = std::time::Instant::now();
        }
        let (Some(light), Some(keys)) = self.written else { return KbState::Unknown };
        if self.profile().hardware_fingerprints() == (light, keys) {
            return KbState::Matches;
        }
        match self.store.profiles.iter().find(|p| p.hardware_fingerprints() == (light, keys)) {
            Some(other) => KbState::Shows(other.name.clone()),
            None => KbState::Differs,
        }
    }

    /// The profile the keyboard shows (last sent by anyone), or the active one if nothing's known.
    fn showing_name(&mut self) -> String {
        let _ = self.keyboard_state(); // refreshes the record
        self.showing.clone().filter(|n| self.store.get(n).is_some()).unwrap_or_else(|| self.store.settings.active.clone())
    }

    /// The header's Apply profile button and its badge, reachable from every tab.
    fn apply_profile_button(&mut self, ui: &mut egui::Ui) {
        let state = self.keyboard_state();
        let name = self.profile().name.clone();
        let showing = self.showing_name();
        if showing != name {
            // Not on the keyboard: Apply only saves, and the keyboard keeps what it shows.
            let b = egui::Button::new(RichText::new("Save changes").strong()).min_size(vec2(120.0, 26.0));
            let tip = format!("Saves your changes. The keyboard keeps showing \u{201c}{}\u{201d}; \u{201c}{}\u{201d} appears when its \
                               game has focus, or when you make it \u{2605} active (double-click it or Use this profile).", showing, name);
            if ui.add_enabled(!self.busy, b).on_hover_text(tip).clicked() {
                self.apply(Cmd::Apply);
            }
            ui.label(RichText::new(format!("Keyboard shows \u{201c}{}\u{201d}", showing)).small().color(Color32::GRAY));
            return;
        }
        let (text, fill, badge, tip): (&str, Option<Color32>, Option<String>, String) = match &state {
            KbState::Matches => ("Applied \u{2713}", None, None, "The keyboard shows this profile as saved. Click to send it again.".into()),
            KbState::Differs | KbState::Shows(_) => ("\u{25CF} Apply changes", Some(ACCENT), Some("Unapplied changes".into()),
                "You've changed lighting or keys since this profile was last sent: send them to the keyboard. Macro scripts apply by themselves.".into()),
            KbState::Unknown => ("Apply changes", None, None, "Send this profile's lighting and keys to the keyboard.".into()),
        };
        let mut b = egui::Button::new(RichText::new(text).strong()).min_size(vec2(120.0, 26.0));
        if let Some(f) = fill {
            b = b.fill(f);
        }
        if ui.add_enabled(!self.busy, b).on_hover_text(tip).clicked() {
            self.apply(Cmd::Apply);
        }
        if let Some(t) = badge {
            ui.label(RichText::new(t).small().color(WARN));
        }
    }

    fn profile(&self) -> &Profile {
        &self.store.profiles[self.sel]
    }

    /// Save settings. False (and nothing written) if they changed elsewhere; they're reloaded.
    fn save(&mut self) -> bool {
        // Never write over changes made elsewhere: pick them up first.
        if kstore::disk_stamp() != self.disk_stamp {
            self.reload_from_disk();
            self.say("Settings were changed outside this window (command line or helper), so they were reloaded. \
                      Please make your last change again.", true);
            return false;
        }
        let ok = match self.store.save() {
            Ok(()) => true,
            Err(e) => {
                self.say(format!("Couldn't save settings: {}", e), true);
                false
            }
        };
        self.disk_stamp = kstore::disk_stamp();
        ok
    }

    /// Load settings and profiles again, keeping the same profile selected if it still exists.
    fn reload_from_disk(&mut self) {
        let name = self.profile().name.clone();
        self.store = Store::load();
        self.sel = self.store.profiles.iter().position(|p| p.name == name).unwrap_or(0);
        self.remap_key = None;
        self.load_bind_text();
        self.disk_stamp = kstore::disk_stamp();
    }

    /// Every second: if the files changed under us, reload so the window shows what's saved.
    fn check_disk(&mut self) {
        if self.disk_checked.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.disk_checked = std::time::Instant::now();
        if kstore::disk_stamp() != self.disk_stamp {
            self.reload_from_disk();
            self.say("Settings changed outside this window; showing the saved version.", false);
        }
    }

    fn say(&mut self, msg: impl Into<String>, error: bool) {
        self.message = msg.into();
        self.error = error;
    }

    fn send(&mut self, cmd: Cmd, what: &str) {
        if self.worker.tx.send(cmd).is_ok() {
            self.busy = true;
            self.say(what.to_string(), false);
        }
    }

    /// Make the selected profile the active one and send (part of) it to the keyboard.
    fn activate(&mut self, cmd: fn(Profile) -> Cmd) {
        self.store.settings.active = self.profile().name.clone();
        if !self.save() {
            return; // reloaded from disk: don't send anything the user hasn't seen
        }
        let p = self.profile().clone();
        self.send(cmd(p), "Sending to the keyboard\u{2026}");
    }

    /// Save (part of) the selected profile, and send it if it's the profile the keyboard shows.
    /// Editing any other profile never changes what's on the keyboard.
    fn apply(&mut self, cmd: fn(Profile) -> Cmd) {
        if !self.save() {
            return;
        }
        let p = self.profile().clone();
        let showing = self.showing_name();
        if p.name == showing {
            self.send(cmd(p), "Sending to the keyboard\u{2026}");
        } else {
            self.say(format!("Saved \u{201c}{}\u{201d}. The keyboard still shows \u{201c}{}\u{201d}; your changes appear when \u{201c}{}\u{201d} is used.",
                             p.name, showing, p.name), false);
        }
    }

    fn load_bind_text(&mut self) {
        let (procs, steam) = (self.profile().processes.join(", "), self.profile().steam_ids.join(", "));
        self.proc_text = procs;
        self.steam_text = steam;
        self.bind_for = self.sel;
    }

    fn handle_events(&mut self) {
        while let Ok(ev) = self.worker.rx.try_recv() {
            match ev {
                Event::Status(s) => self.status = Some(s),
                Event::Done(m) => {
                    self.busy = false;
                    self.say(m, false);
                }
                Event::Failed(m) => {
                    self.busy = false;
                    self.say(m, true);
                }
            }
        }
        while let Ok(g) = self.games_rx.try_recv() {
            self.running_game = g;
        }
        while let Ok(t) = self.layer_rx.try_recv() {
            self.top_row = Some(t);
        }
    }

    // ------------------------------------------------------------ panels

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("KludgeKit").strong());
            ui.add_space(12.0);
            if self.detected_at.elapsed() > Duration::from_secs(2) {
                self.detected = kludgekit::device::detect().iter().map(|d| (d.vid, d.pid, d.family.can_write())).collect();
                self.detected_at = std::time::Instant::now();
            }
            let model = kludgekit::models::current();
            let (green, red, amber) = (Color32::from_rgb(74, 222, 128), Color32::from_rgb(248, 113, 113), Color32::from_rgb(250, 204, 21));
            let (dot, state, hint) = match self.status {
                Some(Status::Ready) => (green, "Connected", None),
                Some(Status::Missing) => (red, "Disconnected", Some("No supported keyboard found: plug in the USB cable. You can still edit profiles.".to_string())),
                Some(Status::Permission) => (amber, "Connected, needs permission", None),
                Some(Status::Unsupported) => (amber, "Not supported yet", Some(kludgekit::device::not_found_message())),
                Some(Status::Simulated) => (Color32::from_rgb(96, 165, 250), "Simulated",
                    Some("No keyboard is touched: changes are saved in a separate settings folder for this simulation. \
                          Start one with KLUDGEKIT_SIMULATE=<layout id> kludgekit (Settings \u{2192} Test a layout).".to_string())),
                None => (Color32::GRAY, "Checking\u{2026}", None),
            };
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 4.5, dot);
            let l = ui.label(state);
            if let Some(h) = &hint {
                l.on_hover_text(h.as_str());
            }
            // which keyboard: the model and its USB ID, and whether its layout is verified
            let (name, usb, known) = match self.status {
                Some(Status::Unsupported) => {
                    let d = self.detected.iter().find(|d| !d.2).copied();
                    ("RK keyboard".to_string(), d.map(|d| (d.0, d.1)), false)
                }
                Some(Status::Ready) | Some(Status::Permission) => {
                    let d = self.detected.iter().find(|d| d.2 && model.usb.contains(&(d.0, d.1))).or(self.detected.iter().find(|d| d.2));
                    (model.name.to_string(), d.map(|d| (d.0, d.1)), true)
                }
                _ => (model.name.to_string(), model.usb.first().copied(), true),
            };
            ui.add_space(6.0);
            let faded = matches!(self.status, Some(Status::Missing) | None);
            ui.label(RichText::new(&name).color(if faded { Color32::GRAY } else { Color32::from_gray(225) }))
                .on_hover_text(if faded { "The layout you're editing" } else { "The keyboard model" });
            if let Some((v, p)) = usb {
                ui.label(RichText::new(format!("{:04x}:{:04x}", v, p)).monospace().small().color(Color32::GRAY))
                    .on_hover_text("USB vendor:product ID");
            }
            if known {
                let (badge, colour, tip) = if model.verified {
                    ("Verified", green, "This layout and protocol have been checked on a real keyboard.")
                } else {
                    ("Experimental", amber, "This layout hasn't been checked on a real keyboard yet. Lighting and key positions may be off; \
                                             try it in a simulation first (Settings \u{2192} Test a layout).")
                };
                egui::Frame::new().fill(colour.gamma_multiply(0.18)).corner_radius(4.0).inner_margin(egui::Margin::symmetric(6, 1))
                    .show(ui, |ui| ui.label(RichText::new(badge).small().color(colour))).response.on_hover_text(tip);
            }
            if layer::SUPPORTED {
                ui.add_space(16.0);
                let text = match self.top_row {
                    Some(t) => format!("Top row: {}", t.label()),
                    None => "Top row: press a number key".to_string(),
                };
                let colour = if self.top_row == Some(TopRow::FKeys) { WARN } else { Color32::from_gray(200) };
                ui.label(RichText::new(text).color(colour)).on_hover_text(
                    "Fn + Left Ctrl swaps the top row between 1\u{2013}0 and F1\u{2013}F12. The keyboard doesn't announce the \
                     switch, so this shows the layer of your last top-row keypress (holding Fn can briefly show the other one).");
            }
            if self.status == Some(Status::Permission)
                && ui.add_enabled(!self.busy, egui::Button::new("Allow access")).clicked()
            {
                self.send(Cmd::Grant, "Waiting for your password\u{2026}");
            }
        });
    }

    fn profiles_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.label(RichText::new("PROFILES").small().color(Color32::GRAY));
        ui.add_space(4.0);
        let mut clicked = None;
        let mut activate = false;
        egui::ScrollArea::vertical().max_height((ui.available_height() - 130.0).max(80.0)).show(ui, |ui| {
            for (i, p) in self.store.profiles.iter().enumerate() {
                let mut text = p.name.clone();
                if p.name == self.store.settings.active {
                    text = format!("\u{2605} {}", text);
                }
                if self.running_game.as_deref() == Some(p.name.as_str()) {
                    text = format!("{}  \u{25B6}", text);
                }
                let mut rt = RichText::new(text);
                if p.is_bound() {
                    rt = rt.color(WARN);
                }
                let r = ui.add_sized([ui.available_width(), 26.0], egui::Button::selectable(i == self.sel, rt))
                    .on_hover_text("Double-click to make it active and send it to the keyboard");
                if r.clicked() {
                    clicked = Some(i);
                }
                if r.double_clicked() {
                    clicked = Some(i);
                    activate = true;
                }
            }
        });
        if let Some(i) = clicked {
            self.sel = i;
            self.remap_key = None;
            self.load_bind_text();
            if activate && !self.busy {
                self.activate(Cmd::Apply);
            }
        }
        ui.add_space(8.0);
        ui.separator();
        let is_default = self.sel == 0;
        ui.horizontal_wrapped(|ui| {
            if ui.button("New").clicked() {
                self.dialog = Dialog::New(String::new());
            }
            if ui.add_enabled(!is_default, egui::Button::new("Rename")).clicked() {
                self.dialog = Dialog::Rename(self.profile().name.clone());
            }
            if ui.add_enabled(!is_default, egui::Button::new("Delete")).clicked() {
                self.dialog = Dialog::Delete;
            }
            if ui.button("Import").on_hover_text("Add a profile from JSON: name, match rules, lighting and key colours").clicked() {
                self.dialog = Dialog::Import { text: String::new(), error: String::new(), taken: false };
            }
        });
        let active = self.profile().name == self.store.settings.active;
        if ui.add_enabled(!self.busy && !active, egui::Button::new("Use this profile").min_size(vec2(ui.available_width(), 28.0))).clicked() {
            self.activate(Cmd::Apply);
        }
        ui.label(RichText::new("\u{2605} active   \u{25B6} game running   orange = linked to a game").small().color(Color32::GRAY));
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let mut close = false;
        let mut action: Option<(String, String)> = None; // (kind, name)
        if matches!(self.dialog, Dialog::Import { .. }) {
            self.import_dialog(ctx);
            return;
        }
        let kind = match &self.dialog {
            Dialog::None | Dialog::Import { .. } => return,
            Dialog::New(_) => 0,
            Dialog::Rename(_) => 1,
            Dialog::Delete => 2,
        };
        if kind < 2 {
            let new = kind == 0;
            let title = if new { "New profile" } else { "Rename profile" };
            let dialog = &mut self.dialog;
            egui::Window::new(title).collapsible(false).resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                    if new {
                        ui.label("It starts as a copy of the selected profile.");
                    }
                    let mut name_copy = String::new();
                    if let Dialog::New(n) | Dialog::Rename(n) = dialog {
                        ui.text_edit_singleline(n).request_focus();
                        name_copy = n.trim().to_string();
                    }
                    ui.horizontal(|ui| {
                        if ui.button(if new { "Create" } else { "Rename" }).clicked()
                            || ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            action = Some((if new { "new" } else { "rename" }.to_string(), name_copy.clone()));
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        } else {
            let name = self.store.profiles[self.sel].name.clone();
            egui::Window::new("Delete profile").collapsible(false).resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                    ui.label(format!("Delete \u{201c}{}\u{201d}? This can't be undone.", name));
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() {
                            action = Some(("delete".to_string(), name.clone()));
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                });
        }
        if let Some((kind, name)) = action {
            match kind.as_str() {
                "new" => {
                    if self.store.name_ok(&name, None) {
                        let mut p = self.profile().clone();
                        p.name = name.clone();
                        p.processes.clear();
                        p.steam_ids.clear();
                        p.windows.clear();
                        self.store.profiles.push(p);
                        self.sel = self.store.profiles.len() - 1;
                        self.load_bind_text();
                        self.save();
                        self.say(format!("Created \u{201c}{}\u{201d}", name), false);
                        close = true;
                    } else {
                        self.say("That name is empty or already used.", true);
                    }
                }
                "rename" => {
                    let old = self.profile().name.clone();
                    if self.store.name_ok(&name, Some(&old)) {
                        self.store.profiles[self.sel].name = name.clone();
                        if self.store.settings.active == old {
                            self.store.settings.active = name.clone();
                        }
                        if kstore::showing().as_deref() == Some(old.as_str()) {
                            kstore::record_showing(&name);
                        }
                        self.save();
                        self.say("Renamed", false);
                        close = true;
                    } else {
                        self.say("That name is empty or already used.", true);
                    }
                }
                _ => {
                    let removed = self.store.profiles.remove(self.sel);
                    self.sel = 0;
                    self.load_bind_text();
                    let was_active = removed.name == self.store.settings.active;
                    if was_active {
                        self.store.settings.active = self.store.profiles[0].name.clone();
                    }
                    self.save();
                    if was_active {
                        self.activate(Cmd::Apply);
                    } else {
                        self.say(format!("Deleted \u{201c}{}\u{201d}", removed.name), false);
                    }
                    close = true;
                }
            }
        }
        if close {
            self.dialog = Dialog::None;
        }
    }

    fn import_dialog(&mut self, ctx: &egui::Context) {
        let Dialog::Import { text, error, taken } = &mut self.dialog else { return };
        let mut action = None; // Some(replace)
        let mut close = false;
        egui::Window::new("Import profile").collapsible(false).resizable(true).default_width(560.0)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.label(RichText::new("Paste a profile as JSON. Keys you don't list get lighting.base_color; names like LeftShift, \
                                        CapsLock or KEY_W work. \"match\" links it to a game window (window_class, title_contains), \
                                        program (process) or Steam game (steam_app_id).").small().color(Color32::GRAY));
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    ui.add(egui::TextEdit::multiline(text).font(egui::TextStyle::Monospace).desired_rows(14)
                        .desired_width(f32::INFINITY).hint_text(r##"{"name": "My game", "lighting": {"mode": "per_key", "base_color": "#140905", "keys": {"W": "#FF5A00"}}}"##));
                });
                if !error.is_empty() {
                    egui::ScrollArea::vertical().id_salt("import-errors").max_height(140.0).show(ui, |ui| {
                        for line in error.lines() {
                            ui.label(RichText::new(format!("\u{2022} {}", line)).color(Color32::from_rgb(248, 113, 113)));
                        }
                    });
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(!text.trim().is_empty(), egui::Button::new("Import")).clicked() {
                        action = Some(false);
                    }
                    if *taken && ui.button("Replace it").on_hover_text("Replaces its lighting, colours, reactive keys and links. Key remaps, notes and macros stay.").clicked() {
                        action = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
        if let Some(replace) = action {
            let text = text.clone();
            let mut store = self.store.clone();
            let result = kludgekit::import::parse(&text).and_then(|i| kludgekit::import::add(&mut store, i, replace));
            match result {
                Err(e) => {
                    if let Dialog::Import { error, taken, .. } = &mut self.dialog {
                        *taken = e.contains("already exists");
                        *error = e;
                    }
                }
                Ok((i, notes)) => {
                    self.store = store;
                    if !self.save() {
                        self.reload_from_disk(); // show what's saved; the dialog stays open to try again
                        return;
                    }
                    self.sel = i;
                    self.remap_key = None;
                    self.load_bind_text();
                    service::sync_with_settings(&self.store);
                    let name = self.profile().name.clone();
                    let mut msg = format!("Imported \u{201c}{}\u{201d}. Double-click it to send it to the keyboard.", name);
                    for n in notes {
                        msg.push(' ');
                        msg.push_str(&n);
                    }
                    self.say(msg, false);
                    close = true;
                }
            }
        }
        if close {
            self.dialog = Dialog::None;
        }
    }

    // ------------------------------------------------------------ tabs

    fn lighting_tab(&mut self, ui: &mut egui::Ui) {
        let busy = self.busy;
        let sel = self.sel;
        let mut apply = false;
        let mut off = false;
        {
            let l = &mut self.store.profiles[sel].light;
            let (uses_color, uses_dir) = MODES.iter().find(|m| m.0 == l.mode).map(|m| (m.1, m.2))
                .unwrap_or((false, false));
            egui::Grid::new("lighting").num_columns(2).spacing([24.0, 12.0]).show(ui, |ui| {
                ui.label("Effect");
                egui::ComboBox::new("effect", "").width(220.0).selected_text(protocol::mode_label(&l.mode))
                    .show_ui(ui, |ui| {
                        for m in MODES.iter() {
                            ui.selectable_value(&mut l.mode, m.0.to_string(), protocol::mode_label(m.0));
                        }
                        ui.separator();
                        ui.selectable_value(&mut l.mode, "custom".to_string(), "Per-key colours");
                        ui.selectable_value(&mut l.mode, "off".to_string(), "Off");
                        ui.separator();
                        for m in kstore::SOFTWARE_MODES {
                            ui.selectable_value(&mut l.mode, m.to_string(), protocol::mode_label(m))
                                .on_hover_text("Drawn by KludgeKit's helper on this computer, over your per-key colours");
                        }
                    });
                ui.end_row();

                ui.label("Colour");
                ui.add_enabled_ui(uses_color, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(!l.random, |ui| {
                            ui.color_edit_button_srgb(&mut l.color);
                        });
                        ui.checkbox(&mut l.random, "Random colours");
                    });
                });
                ui.end_row();

                ui.label("Brightness");
                ui.add(egui::Slider::new(&mut l.brightness, 0..=15));
                ui.end_row();

                ui.label("Speed");
                ui.add_enabled_ui(!matches!(l.mode.as_str(), "static" | "off" | "custom" | "audio" | "openrgb" | "network"), |ui| {
                    ui.add(egui::Slider::new(&mut l.speed, 0..=15));
                });
                ui.end_row();

                ui.label("Direction");
                ui.add_enabled_ui(uses_dir, |ui| {
                    egui::ComboBox::new("direction", "").selected_text(format!("Direction {}", l.direction + 1))
                        .show_ui(ui, |ui| {
                            for d in 0..4u8 {
                                ui.selectable_value(&mut l.direction, d, format!("Direction {}", d + 1));
                            }
                        });
                });
                ui.end_row();
            });
        }
        match self.store.profiles[sel].light.mode.as_str() {
            "custom" => {
                ui.label(RichText::new("Set the colours in the Per-key colours tab.").color(Color32::GRAY));
            }
            "fire" => {
                ui.label(RichText::new("Flames rise from the bottom row, over your per-key colours (they show where the flames are low). \
                                        Speed sets how fast they move. Drawn by the helper about 30 times a second.").color(Color32::GRAY));
            }
            "audio" => {
                ui.label(RichText::new("A spectrum of whatever this computer is playing, bass on the left, filling up from the bottom row. \
                                        Keys without signal show your per-key colours; silence shows only them. Needs parec or pw-record \
                                        (PipeWire), and the helper running.").color(Color32::GRAY));
            }
            "openrgb" => self.openrgb_panel(ui),
            "network" => self.network_panel(ui),
            _ => {}
        }
        ui.add_space(14.0);
        let on_kb = { let s = self.showing_name(); self.profile().name == s };
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new(RichText::new(if on_kb { "Apply" } else { "Save" }).strong()).fill(ACCENT).min_size(vec2(140.0, 32.0)))
                .on_hover_text(if on_kb { "Save and send to the keyboard" } else { "Save. This profile isn't on the keyboard, so the keyboard doesn't change." })
                .clicked() {
                apply = true;
            }
            if ui.add_enabled(!busy, egui::Button::new("Lights off").min_size(vec2(120.0, 32.0))).clicked() {
                off = true;
            }
        });
        if off {
            self.store.profiles[sel].light.mode = "off".into();
            apply = true;
        }
        if apply {
            self.apply(Cmd::Lighting);
        }
        ui.add_space(18.0);
        self.reactive_panel(ui);
    }

    /// Network mode: where KludgeKit listens for DDP / E1.31, and the LED order.
    fn network_panel(&mut self, ui: &mut egui::Ui) {
        let leds = protocol::layout().len();
        ui.label(RichText::new(format!("Other programs paint the keyboard as a strip of {} LEDs: OpenRGB (add an E1.31 or DDP device), \
            Artemis through OpenRGB, or any LED tool. The helper listens while this effect is on; when nothing arrives, your per-key \
            colours show.", leds)).color(Color32::GRAY));
        ui.add_space(4.0);
        let st = &mut self.store.settings;
        let before = (st.net_bind.clone(), st.ddp_port, st.e131_port, st.e131_universe);
        egui::Grid::new("net").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label("Listen on");
            ui.horizontal(|ui| {
                ui.selectable_value(&mut st.net_bind, "127.0.0.1".to_string(), "This computer only");
                ui.selectable_value(&mut st.net_bind, "0.0.0.0".to_string(), "Local network too");
            });
            ui.end_row();
            ui.label("DDP port");
            let mut d = st.ddp_port as u32;
            if ui.add(egui::DragValue::new(&mut d).range(0..=65535)).on_hover_text("0 turns DDP off. Default 4048.").changed() {
                st.ddp_port = d as u16;
            }
            ui.end_row();
            ui.label("E1.31 port, universe");
            ui.horizontal(|ui| {
                let mut e = st.e131_port as u32;
                if ui.add(egui::DragValue::new(&mut e).range(0..=65535)).on_hover_text("0 turns E1.31 off. Default 5568.").changed() {
                    st.e131_port = e as u16;
                }
                let mut u = st.e131_universe as u32;
                if ui.add(egui::DragValue::new(&mut u).range(1..=63999)).on_hover_text("Channels from 1: R, G, B per LED").changed() {
                    st.e131_universe = u as u16;
                }
            });
            ui.end_row();
        });
        if before != (st.net_bind.clone(), st.ddp_port, st.e131_port, st.e131_universe) {
            self.save();
        }
        egui::CollapsingHeader::new("LED order").id_salt("net-order").show(ui, |ui| {
            let order = kludgekit::netlight::strip_order(protocol::layout());
            let grid = kludgekit::effects::Grid::current();
            let mut row = usize::MAX;
            let mut line = String::new();
            let mut first = 0;
            for (i, k) in order.iter().enumerate() {
                let r = grid.keys[&k.led].2;
                if r != row && !line.is_empty() {
                    ui.monospace(format!("{:>2}\u{2013}{:<2} {}", first, i - 1, line));
                    line.clear();
                }
                if line.is_empty() {
                    first = i;
                }
                row = r;
                line.push_str(k.label);
                line.push(' ');
            }
            ui.monospace(format!("{:>2}\u{2013}{:<2} {}", first, order.len() - 1, line));
            ui.label(RichText::new("Rows top to bottom, keys left to right. Test it with: kludgekit net-test (or --e131)").small().color(Color32::GRAY));
        });
    }

    /// OpenRGB mode: where OpenRGB's SDK server is, and which device or zone to copy.
    fn openrgb_panel(&mut self, ui: &mut egui::Ui) {
        let sel = self.sel;
        ui.label(RichText::new("Copies the colours of a device or zone OpenRGB controls (start OpenRGB with its SDK server on). \
                                When OpenRGB isn't reachable, your per-key colours show.").color(Color32::GRAY));
        ui.add_space(4.0);
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label("Server");
            changed |= ui.add(egui::TextEdit::singleline(&mut self.store.settings.openrgb_host).desired_width(120.0)).lost_focus();
            ui.label(":");
            let mut port = self.store.settings.openrgb_port as u32;
            if ui.add(egui::DragValue::new(&mut port).range(1..=65535)).changed() {
                self.store.settings.openrgb_port = port as u16;
                changed = true;
            }
            if ui.add_enabled(!self.openrgb_looking, egui::Button::new("Find devices")).clicked() {
                let (host, port) = (self.store.settings.openrgb_host.clone(), self.store.settings.openrgb_port);
                let found = self.openrgb_found.clone();
                let ctx = ui.ctx().clone();
                self.openrgb_looking = true;
                std::thread::spawn(move || {
                    let r = kludgekit::openrgb::list(&host, port);
                    if let Ok(mut f) = found.lock() {
                        *f = Some(r);
                    }
                    ctx.request_repaint();
                });
            }
            if ui.small_button("Default").on_hover_text("127.0.0.1:6742").clicked() {
                self.store.settings.openrgb_host = kstore::OPENRGB_HOST.into();
                self.store.settings.openrgb_port = kstore::OPENRGB_PORT;
                changed = true;
            }
        });
        if let Some(r) = self.openrgb_found.lock().ok().and_then(|f| f.clone()) {
            self.openrgb_looking = false;
            match r {
                Err(e) => {
                    ui.label(RichText::new(e).color(WARN));
                }
                Ok(list) if list.is_empty() => {
                    ui.label(RichText::new("OpenRGB has no devices.").color(WARN));
                }
                Ok(list) => {
                    let l = &mut self.store.profiles[sel].light;
                    ui.horizontal(|ui| {
                        ui.label("Device");
                        let before = (l.openrgb_controller.clone(), l.openrgb_zone.clone());
                        egui::ComboBox::new("orgb-dev", "").width(200.0)
                            .selected_text(if l.openrgb_controller.is_empty() { "First device".to_string() } else { l.openrgb_controller.clone() })
                            .show_ui(ui, |ui| {
                                for c in &list {
                                    ui.selectable_value(&mut l.openrgb_controller, c.name.clone(), &c.name);
                                }
                            });
                        let zones: Vec<String> = list.iter().find(|c| c.name == l.openrgb_controller)
                            .map(|c| c.zones.iter().map(|z| z.name.clone()).collect()).unwrap_or_default();
                        if !zones.contains(&l.openrgb_zone) {
                            l.openrgb_zone.clear();
                        }
                        ui.label("Zone");
                        egui::ComboBox::new("orgb-zone", "").width(160.0)
                            .selected_text(if l.openrgb_zone.is_empty() { "Whole device".to_string() } else { l.openrgb_zone.clone() })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut l.openrgb_zone, String::new(), "Whole device");
                                for z in &zones {
                                    ui.selectable_value(&mut l.openrgb_zone, z.clone(), z);
                                }
                            });
                        changed |= before != (l.openrgb_controller.clone(), l.openrgb_zone.clone());
                    });
                }
            }
        } else if !self.store.profiles[sel].light.openrgb_controller.is_empty() {
            let l = &self.store.profiles[sel].light;
            ui.label(format!("Copying {}{}. Press Find devices to change it.", l.openrgb_controller,
                             if l.openrgb_zone.is_empty() { String::new() } else { format!(" / {}", l.openrgb_zone) }));
        }
        if changed {
            self.save();
        }
    }

    /// Reactive keys: on/off, flash colour, fade. Saved at once; the helper picks it up by itself
    /// (it's software, nothing is written to the keyboard's settings).
    fn reactive_panel(&mut self, ui: &mut egui::Ui) {
        let sel = self.sel;
        let mut r = self.store.profiles[sel].reactive.clone();
        let mode = self.store.profiles[sel].light.mode.clone();
        let supported = kludgekit::reactive::supported_mode(&mode);
        ui.label(RichText::new("Reactive keys").strong());
        ui.add_space(4.0);
        ui.add_enabled_ui(supported, |ui| {
            ui.checkbox(&mut r.enabled, "Light keys up when I press them")
                .on_disabled_hover_text("Works with Static, Per-key colours and Off");
            ui.add_enabled_ui(r.enabled, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Flash colour");
                    ui.color_edit_button_srgb(&mut r.color);
                    let mut hex = kstore::color_hex(r.color);
                    if ui.add(egui::TextEdit::singleline(&mut hex).desired_width(76.0).font(egui::TextStyle::Monospace)).changed() {
                        if let Some(c) = kstore::parse_color(&hex) {
                            r.color = c;
                        }
                    }
                    ui.add_space(12.0);
                    ui.label("Fade");
                    ui.add(egui::Slider::new(&mut r.fade_ms, kludgekit::reactive::FADE_MIN_MS..=kludgekit::reactive::FADE_MAX_MS)
                        .suffix(" ms").logarithmic(true));
                });
                use kludgekit::reactive::Style;
                ui.horizontal(|ui| {
                    ui.label("Style");
                    egui::ComboBox::new("reactive-style", "").width(170.0).selected_text(r.style.label()).show_ui(ui, |ui| {
                        for st in Style::ALL {
                            ui.selectable_value(&mut r.style, st, st.label());
                        }
                    });
                    ui.label(RichText::new(match r.style {
                        Style::Flash => "the key lights up and fades back",
                        Style::Ripple => "a ring of light spreads to the neighbouring keys",
                        Style::Crosshair => "a fading cross along the key's row and column",
                        Style::Heatmap => "repeated presses heat the key up; it cools down over the decay time",
                        Style::Sparkle => "the key and one or two random neighbours light up with a short trail",
                        Style::Latch => "each press turns a lasting highlight on or off",
                        Style::Cooldown => "a press starts a countdown: dim red until ready, then it flashes",
                    }).small().color(Color32::GRAY));
                });
                ui.horizontal(|ui| {
                    ui.label("Heat decay");
                    ui.add(egui::Slider::new(&mut r.decay_ms, kludgekit::reactive::DECAY_MIN_MS..=kludgekit::reactive::DECAY_MAX_MS)
                        .suffix(" ms").logarithmic(true)).on_hover_text("Heatmap: how long a fully hot key takes to cool down");
                    ui.add_space(12.0);
                    ui.label("Cooldown");
                    let mut secs = r.cooldown_ms as f32 / 1000.0;
                    if ui.add(egui::DragValue::new(&mut secs).range(0.5..=600.0).speed(0.1).suffix(" s"))
                        .on_hover_text("Cooldown keys without their own time").changed()
                    {
                        r.cooldown_ms = (secs * 1000.0).round() as u32;
                    }
                });
                ui.label(RichText::new("Give single keys their own colour or style (a latch on Caps Lock, a cooldown on an ability key) \
                                        on Per-key colours \u{2192} Editing layer \u{2192} Reactive colour.").small().color(Color32::GRAY));
            });
        });
        let note = if !supported {
            "Works with Static, Per-key colours and Off. The other effects are animated inside the keyboard, and reactive frames would hide them."
        } else if !self.store.settings.start_at_login {
            "The helper is switched off (Settings \u{2192} Start with the computer), so keys won't flash."
        } else {
            "Runs in the helper on this computer, so it works while you're logged in. Changes apply straight away; nothing is saved in the keyboard."
        };
        ui.label(RichText::new(note).small().color(if supported && self.store.settings.start_at_login { Color32::GRAY } else { WARN }));
        if r != self.store.profiles[sel].reactive {
            self.store.profiles[sel].reactive = r;
            self.save();
        }
    }

    /// Draws the RK61 and returns the key that was clicked (and whether it was a right-click).
    /// `look` gives each key's colour, a second line, whether it's selected, and its note.
    fn keyboard(ui: &mut egui::Ui, look: impl Fn(&Key) -> (Color32, Option<String>, bool, Option<String>)) -> Option<(&'static Key, bool)> {
        // drawn at the layout's own size (layout files can be wider or taller than the RK61's)
        let model = kludgekit::models::current();
        let (lw, lh) = (model.width.max(1) as f32, model.height.max(1) as f32);
        let width = ui.available_width().clamp(420.0, 860.0 * lw / 632.0);
        let s = (width / lw).min(ui.available_width() / lw);
        let (area, _) = ui.allocate_exact_size(vec2(lw * s, lh * s), Sense::hover());
        let mut clicked = None;
        for k in protocol::layout().iter() {
            let r = Rect::from_min_size(area.min + vec2(k.x as f32 * s, k.y as f32 * s), vec2(k.w as f32 * s, k.h as f32 * s)).shrink(1.0);
            let resp = ui.interact(r, ui.scope_id().with(k.id), Sense::click());
            let (bg, sub, selected, note) = look(k);
            let stroke = if selected {
                Stroke::new(2.0_f32, ACCENT)
            } else if resp.hovered() {
                Stroke::new(1.0_f32, Color32::from_gray(170))
            } else {
                Stroke::new(1.0_f32, Color32::from_gray(64))
            };
            let painter = ui.painter();
            painter.rect_filled(r, 5.0, bg);
            painter.rect_stroke(r, 5.0, stroke, egui::StrokeKind::Inside);
            let lum = 0.299 * bg.r() as f32 + 0.587 * bg.g() as f32 + 0.114 * bg.b() as f32;
            let fg = if lum > 150.0 { Color32::BLACK } else { Color32::from_gray(230) };
            let size = (11.0 * s).clamp(9.0, 14.0);
            match sub {
                Some(sub) => {
                    painter.text(r.center() - vec2(0.0, size * 0.55), Align2::CENTER_CENTER, k.label, FontId::proportional(size), fg);
                    let sub_fg = if lum > 150.0 { Color32::from_rgb(70, 40, 0) } else { WARN }; // readable on light keys
                    painter.text(r.center() + vec2(0.0, size * 0.6), Align2::CENTER_CENTER, sub, FontId::proportional(size * 0.8), sub_fg);
                }
                None => {
                    painter.text(r.center(), Align2::CENTER_CENTER, k.label, FontId::proportional(size), fg);
                }
            }
            if note.is_some() {
                // small marker in the corner: this key has a note
                // the dark ring keeps it visible on light or green key colours
                let k_s = s.max(0.8);
                painter.circle(
                    r.right_top() + vec2(-5.0 * k_s, 5.0 * k_s),
                    2.5 * k_s,
                    NOTE,
                    Stroke::new(1.25 * k_s, Color32::from_rgb(20, 22, 28)),
                );
            }
            if resp.clicked() {
                clicked = Some((k, false));
            } else if resp.secondary_clicked() {
                clicked = Some((k, true));
            }
            if let Some(n) = note {
                resp.on_hover_text(n);
            }
        }
        clicked
    }

    fn per_key_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("Paint colour");
            if ui.color_edit_button_srgb(&mut self.paint).changed() {
                self.paint_hex = kstore::color_hex(self.paint);
            }
            let hex = ui.add(egui::TextEdit::singleline(&mut self.paint_hex).desired_width(76.0)
                .font(egui::TextStyle::Monospace).hint_text("#rrggbb"))
                .on_hover_text("Type or paste an exact colour: #ff8800, ff8800 or #f80");
            let parsed = kstore::parse_color(&self.paint_hex);
            if hex.changed() {
                if let Some(c) = parsed {
                    self.paint = c;
                }
            }
            if hex.lost_focus() {
                self.paint_hex = kstore::color_hex(self.paint); // tidy up, or undo a typo
            } else if parsed.is_none() && !self.paint_hex.trim().is_empty() {
                ui.label(RichText::new("not a colour").small().color(WARN));
            }
        });
        ui.add_space(6.0);
        let sel = self.sel;
        ui.horizontal(|ui| {
            ui.label("Editing layer");
            ui.selectable_value(&mut self.layer, Layer::Base, "Base colour")
                .on_hover_text("The colour each key rests at");
            ui.selectable_value(&mut self.layer, Layer::Reactive, "Reactive colour")
                .on_hover_text("What each key does when pressed, with reactive keys on (Lighting tab)");
            ui.add_space(12.0);
            if self.layer == Layer::Base {
                ui.label(RichText::new("Click a key to paint it, right-click to make it black.").color(Color32::GRAY));
            }
        });
        if self.layer == Layer::Reactive {
            ui.horizontal_wrapped(|ui| {
                ui.label("Click sets");
                ui.radio_value(&mut self.reactive_tool, ReactiveTool::Colour, "its own colour (the paint colour)");
                ui.radio_value(&mut self.reactive_tool, ReactiveTool::Style, "its own style:");
                egui::ComboBox::new("key-style", "").width(150.0).selected_text(self.key_style.label()).show_ui(ui, |ui| {
                    for st in kludgekit::reactive::Style::ALL {
                        if ui.selectable_value(&mut self.key_style, st, st.label()).clicked() {
                            self.reactive_tool = ReactiveTool::Style;
                        }
                    }
                });
                if self.key_style == kludgekit::reactive::Style::Cooldown {
                    ui.add(egui::DragValue::new(&mut self.key_cooldown_s).range(0.5..=600.0).speed(0.1).suffix(" s"))
                        .on_hover_text("How long the countdown lasts");
                }
            });
            ui.horizontal(|ui| {
                ui.add_space(62.0);
                ui.radio_value(&mut self.reactive_tool, ReactiveTool::Inherit, "profile default");
                ui.radio_value(&mut self.reactive_tool, ReactiveTool::NoTrigger, "disabled / no trigger")
                    .on_hover_text("The key never triggers any reactive style, e.g. Shift or Tab");
            });
            let r = &self.store.profiles[sel].reactive;
            let note = if !r.enabled {
                Some("Reactive keys are off for this profile: turn them on in the Lighting tab.".to_string())
            } else if !kludgekit::reactive::supported_mode(&self.store.profiles[sel].light.mode) {
                Some("Reactive keys don't run over this profile's built-in effect.".to_string())
            } else {
                None
            };
            ui.label(RichText::new(note.unwrap_or_else(|| "Right-click a key to put it back to the profile default. Changes apply straight away.".into()))
                .small().color(if r.enabled { Color32::GRAY } else { WARN }));
        }
        ui.add_space(8.0);
        let colours = self.store.profiles[sel].per_key.clone();
        let notes = self.store.profiles[sel].notes.clone();
        let reactive_keys = self.store.profiles[sel].reactive_keys.clone();
        let default_flash = self.store.profiles[sel].reactive.color;
        let default_cooldown = self.store.profiles[sel].reactive.cooldown_ms;
        let layer = self.layer;
        let hit = Self::keyboard(ui, |k| {
            let note = notes.iter().find(|(id, _)| id == k.id).map(|(_, t)| t.clone());
            if layer == Layer::Reactive {
                let dim = Color32::from_rgb(default_flash[0], default_flash[1], default_flash[2]).gamma_multiply(0.35);
                return match reactive_keys.iter().find(|r| r.id == k.id) {
                    Some(r) if r.off => (Color32::from_gray(28), Some("\u{2298} off".into()), false, note),
                    Some(r) => {
                        let bg = r.color.map(|c| Color32::from_rgb(c[0], c[1], c[2])).unwrap_or(dim);
                        let tag = match r.style {
                            Some(st) => style_tag(st, r.cooldown_ms.unwrap_or(default_cooldown)),
                            None => "own".into(),
                        };
                        (bg, Some(tag), false, note)
                    }
                    // the profile's colour, dimmed so keys with their own settings stand out
                    None => (dim, None, false, note),
                };
            }
            let c = colours.iter().find(|(id, _)| id == k.id).map(|(_, c)| *c);
            (c.map(|c| Color32::from_rgb(c[0], c[1], c[2])).unwrap_or(KEY_BG), None, false, note)
        });
        if let Some((k, right)) = hit {
            if layer == Layer::Reactive {
                use kludgekit::reactive::{KeyReactive, Style};
                let rk = &mut self.store.profiles[sel].reactive_keys;
                // colour and style tools change only their part and keep the other
                let mut cur = rk.iter().find(|r| r.id == k.id).cloned().filter(|r| !r.off)
                    .unwrap_or(KeyReactive { id: k.id.to_string(), ..Default::default() });
                rk.retain(|r| r.id != k.id);
                match (right, self.reactive_tool) {
                    (true, _) | (false, ReactiveTool::Inherit) => {}
                    (false, ReactiveTool::NoTrigger) => rk.push(KeyReactive::off(k.id)),
                    (false, ReactiveTool::Colour) => {
                        cur.color = Some(self.paint);
                        rk.push(cur);
                    }
                    (false, ReactiveTool::Style) => {
                        cur.style = Some(self.key_style);
                        cur.cooldown_ms = (self.key_style == Style::Cooldown).then(|| (self.key_cooldown_s * 1000.0).round() as u32);
                        rk.push(cur);
                    }
                }
            } else {
                let pk = &mut self.store.profiles[sel].per_key;
                pk.retain(|(id, _)| id != k.id);
                if !right {
                    pk.push((k.id.to_string(), self.paint));
                }
            }
            self.save();
        }
        if layer == Layer::Reactive {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let n = self.store.profiles[sel].reactive_keys.len();
                if ui.add_enabled(n > 0, egui::Button::new("All keys to profile default")).clicked() {
                    self.store.profiles[sel].reactive_keys.clear();
                    self.save();
                }
                ui.label(RichText::new(format!("Dim keys use the profile's colour and style; labelled keys have their own; \u{2298} keys never react. {} set individually.", n))
                    .small().color(Color32::GRAY));
            });
            return; // the rest of the tab edits base colours
        }
        ui.add_space(10.0);
        let busy = self.busy;
        let mut apply = false;
        ui.horizontal(|ui| {
            if ui.button("Fill all keys").clicked() {
                let c = self.paint;
                self.store.profiles[sel].per_key = protocol::layout().iter().map(|k| (k.id.to_string(), c)).collect();
                self.save();
            }
            if ui.button("Clear all").clicked() {
                self.store.profiles[sel].per_key.clear();
                self.save();
            }
        });
        ui.add_space(8.0);
        self.color_map_panel(ui);
        ui.add_space(12.0);
        if let Some(pk) = self.preset_panel(ui) {
            self.store.profiles[sel].per_key = pk;
            self.save();
            self.say("Preview updated. Press \u{201c}Apply per-key colours\u{201d} to send it to the keyboard.", false);
        }
        ui.add_space(12.0);
        let on_kb = { let s = self.showing_name(); self.profile().name == s };
        if ui.add_enabled(!busy, egui::Button::new(RichText::new(if on_kb { "Apply per-key colours" } else { "Save per-key colours" }).strong())
            .fill(ACCENT).min_size(vec2(200.0, 32.0))).clicked() {
            apply = true;
        }
        if apply {
            self.store.profiles[sel].light.mode = "custom".into();
            self.apply(Cmd::Lighting);
        }
        ui.label(RichText::new("Brightness comes from the Lighting tab.").small().color(Color32::GRAY));
    }

    /// Static layout generators. They only change the preview (and the profile file); the
    /// keyboard is written only when "Apply per-key colours" is pressed.
    fn preset_panel(&mut self, ui: &mut egui::Ui) -> Option<presets::PerKey> {
        let mut out = None;
        ui.label(RichText::new("Preset generator").strong());
        ui.label(RichText::new("Fills the preview above in one click. You can still click keys to tweak them afterwards.")
            .small().color(Color32::GRAY));

        egui::CollapsingHeader::new("Two-tone keycap split").default_open(true).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Quick theme");
                let current = self.tt_theme.map(|i| presets::THEMES[i].name).unwrap_or("Custom");
                egui::ComboBox::new("tt-theme", "").width(160.0).selected_text(current).show_ui(ui, |ui| {
                    for (i, th) in presets::THEMES.iter().enumerate() {
                        if ui.selectable_label(self.tt_theme == Some(i), th.name).clicked() {
                            self.tt_theme = Some(i);
                            self.tt = [th.alphas, th.modifiers, th.accents];
                            out = Some(presets::two_tone(th.alphas, th.modifiers, th.accents));
                        }
                    }
                });
            });
            ui.horizontal(|ui| {
                for (i, label) in ["Alphas", "Modifiers", "Accents"].iter().enumerate() {
                    ui.label(*label);
                    if ui.color_edit_button_srgb(&mut self.tt[i]).changed() {
                        self.tt_theme = None;
                    }
                    ui.add_space(8.0);
                }
            });
            ui.label(RichText::new("Modifiers: Tab, Caps, Shift, Ctrl, Win, Alt, Menu, Fn, Enter, Backspace. Accents: Esc, Space.")
                .small().color(Color32::GRAY));
            if ui.button("Generate two-tone").clicked() {
                out = Some(presets::two_tone(self.tt[0], self.tt[1], self.tt[2]));
            }
        });

        egui::CollapsingHeader::new("Two-colour gradient").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Start");
                ui.color_edit_button_srgb(&mut self.gr_start);
                ui.add_space(8.0);
                ui.label("End");
                ui.color_edit_button_srgb(&mut self.gr_end);
            });
            ui.horizontal(|ui| {
                ui.label("Orientation");
                egui::ComboBox::new("gr-orient", "").width(240.0).selected_text(self.gr_orient.label()).show_ui(ui, |ui| {
                    for o in Orientation::ALL {
                        ui.selectable_value(&mut self.gr_orient, o, o.label());
                    }
                });
            });
            if ui.button("Generate gradient").clicked() {
                out = Some(presets::gradient(self.gr_start, self.gr_end, self.gr_orient));
            }
        });

        egui::CollapsingHeader::new("Gaming key highlighter").show(ui, |ui| {
            egui::Grid::new("gaming").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                ui.label("Base colour");
                ui.color_edit_button_srgb(&mut self.gm_base);
                ui.end_row();
                ui.label("Base brightness");
                ui.add(egui::Slider::new(&mut self.gm_bright, 0..=100).suffix("%"));
                ui.end_row();
                ui.label("Highlight colour");
                ui.color_edit_button_srgb(&mut self.gm_high);
                ui.end_row();
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.gm_keys.wasd, "WASD");
                ui.checkbox(&mut self.gm_keys.numbers, "Number row (1\u{2013}5)");
                ui.checkbox(&mut self.gm_keys.left_mods, "Left modifiers");
                ui.checkbox(&mut self.gm_keys.arrows, "Arrow cluster (RAlt / Menu / RCtrl / RShift)");
            });
            if ui.button("Generate highlights").clicked() {
                out = Some(presets::gaming(self.gm_base, self.gm_bright, self.gm_high, self.gm_keys));
            }
        });
        out
    }

    fn keys_tab(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Click a key to choose what it does, or to give it a note.").color(Color32::GRAY));
        ui.add_space(8.0);
        let sel = self.sel;
        let keys = self.store.profiles[sel].keys.clone();
        let notes = self.store.profiles[sel].notes.clone();
        let current = self.remap_key;
        let hit = Self::keyboard(ui, |k| {
            let t = keys.iter().find(|(id, _)| id == k.id).map(|(_, t)| format!("\u{2192} {}", t));
            let bg = if k.pos.is_none() { Color32::from_gray(30) } else { KEY_BG };
            let note = notes.iter().find(|(id, _)| id == k.id).map(|(_, t)| t.clone());
            (bg, t, current == Some(k.id), note)
        });
        if let Some((k, _)) = hit {
            self.remap_key = Some(k.id);
            self.note_text = self.store.profiles[sel].note(k.id).unwrap_or_default().to_string();
        }
        ui.add_space(10.0);
        if let Some(id) = self.remap_key {
            let label = protocol::key_by_id(id).map(|k| k.label).unwrap_or(id);
            let remappable = protocol::key_by_id(id).map(|k| k.pos.is_some()).unwrap_or(false);
            ui.horizontal(|ui| {
                ui.label(format!("Note on {}:", label));
                let r = ui.add(egui::TextEdit::singleline(&mut self.note_text).char_limit(NOTE_MAX)
                    .hint_text("e.g. grenade, push to talk").desired_width(220.0));
                if r.changed() {
                    let text = self.note_text.trim().to_string();
                    let ns = &mut self.store.profiles[sel].notes;
                    ns.retain(|(k, _)| k != id);
                    if !text.is_empty() {
                        ns.push((id.to_string(), text));
                    }
                    self.save();
                }
                ui.label(RichText::new("Only shown here, not sent to the keyboard.").small().color(Color32::GRAY));
            });
            ui.add_space(4.0);
            if !remappable {
                ui.label(RichText::new(format!("{} can't be remapped.", label)).color(Color32::GRAY));
            }
        }
        if let Some(id) = self.remap_key.filter(|id| protocol::key_by_id(id).map(|k| k.pos.is_some()).unwrap_or(false)) {
            let label = protocol::key_by_id(id).map(|k| k.label).unwrap_or(id);
            let now = self.store.profiles[sel].keys.iter().find(|(k, _)| k == id).map(|(_, t)| t.clone());
            let mut choice = now.clone().unwrap_or_default();
            ui.horizontal(|ui| {
                ui.label(format!("{} does:", label));
                let profile = &self.store.profiles[sel];
                egui::ComboBox::new("target", "").width(220.0)
                    .selected_text(if choice.is_empty() { "Normal (default)".to_string() } else { profile.target_label(&choice) })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut choice, String::new(), "Normal (default)");
                        let mut group = "";
                        for (name, g, _) in protocol::all_targets() {
                            if g != group {
                                ui.label(RichText::new(g).small().color(Color32::GRAY));
                                group = g;
                            }
                            let shown = profile.target_label(&name);
                            ui.selectable_value(&mut choice, name.clone(), shown);
                        }
                    });
            });
            if choice != now.unwrap_or_default() {
                let ks = &mut self.store.profiles[sel].keys;
                ks.retain(|(k, _)| k != id);
                if !choice.is_empty() {
                    ks.push((id.to_string(), choice));
                }
                self.save();
            }
        }
        ui.add_space(12.0);
        let busy = self.busy;
        let mut apply = false;
        let mut reset = false;
        let on_kb = { let s = self.showing_name(); self.profile().name == s };
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy, egui::Button::new(RichText::new(if on_kb { "Apply keys" } else { "Save keys" }).strong())
                .fill(ACCENT).min_size(vec2(140.0, 32.0))).clicked() {
                apply = true;
            }
            if ui.add_enabled(!busy, egui::Button::new("Reset all keys").min_size(vec2(140.0, 32.0)))
                .on_hover_text("Puts every key back to normal and removes all key notes")
                .clicked()
            {
                reset = true;
            }
        });
        if reset {
            self.store.profiles[sel].reset_keys();
            self.remap_key = None;
            self.note_text.clear();
            apply = true;
        }
        if apply {
            self.apply(Cmd::Keys);
        }
        ui.label(RichText::new("Fn can't be remapped, so the Fn layer always keeps working.").small().color(Color32::GRAY));
    }

    /// Focus switching: what the helper is doing, and recently focused windows to link.
    fn focus_panel(&mut self, ui: &mut egui::Ui) {
        if self.focus_read.elapsed() > Duration::from_secs(1) {
            self.focus_status = kludgekit::focus::read_status();
            self.focus_read = std::time::Instant::now();
        }
        let (state, recent) = self.focus_status.clone();
        ui.add_space(6.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            let (colour, text) = if !service::is_running() {
                (WARN, "The helper isn't running. Turn on Settings \u{2192} Start with the computer.".to_string())
            } else if state.is_empty() {
                (Color32::GRAY, "Starting\u{2026}".to_string())
            } else if state.starts_with("Watching") {
                (Color32::from_rgb(74, 222, 128), state.clone())
            } else {
                (WARN, state.clone())
            };
            ui.label(RichText::new(text).color(colour));
            if recent.is_empty() {
                ui.label(RichText::new("Click into your game, then come back here: it will show up below.").small().color(Color32::GRAY));
                return;
            }
            ui.label(RichText::new("Recently focused windows").small().color(Color32::GRAY));
            let sel = self.sel;
            let this = self.profile().name.clone();
            let mut link = None;
            egui::Grid::new("focused").num_columns(3).spacing([12.0, 4.0]).show(ui, |ui| {
                for w in &recent {
                    let title = if w.caption.is_empty() { w.class.clone() } else { format!("{}  ({})", w.caption, w.class) };
                    ui.label(title).on_hover_text(format!("Process: {}", w.names.join(", ")));
                    match &w.profile {
                        Some(p) => ui.label(RichText::new(format!("\u{2192} {}", p)).color(Color32::from_rgb(74, 222, 128))),
                        None => ui.label(RichText::new("\u{2192} \u{2605} active profile").color(Color32::GRAY)),
                    };
                    let target = match w.link() {
                        kludgekit::focus::Link::Steam(id) => format!("Steam {}", id),
                        kludgekit::focus::Link::Program(n) => n,
                    };
                    let enabled = sel != 0 && w.profile.as_deref() != Some(this.as_str());
                    if ui.add_enabled(enabled, egui::Button::new(format!("Link to \u{201c}{}\u{201d}", this)))
                        .on_hover_text(format!("Adds {} to this profile's links", target))
                        .on_disabled_hover_text(if sel == 0 { "The default profile is for everything else; pick a game profile on the left." } else { "Already linked" })
                        .clicked()
                    {
                        link = Some(w.link());
                    }
                    ui.end_row();
                }
            });
            if let Some(l) = link {
                let p = &mut self.store.profiles[sel];
                match l {
                    kludgekit::focus::Link::Steam(id) if !p.steam_ids.contains(&id) => p.steam_ids.push(id),
                    kludgekit::focus::Link::Program(n) if !p.processes.iter().any(|x| x.eq_ignore_ascii_case(&n)) => p.processes.push(n),
                    _ => {}
                }
                self.save();
                self.load_bind_text();
                self.say(format!("Linked. Focusing that window now switches to \u{201c}{}\u{201d}.", this), false);
            }
        });
        ui.add_space(4.0);
    }

    fn game_tab(&mut self, ui: &mut egui::Ui) {
        if self.bind_for != self.sel {
            self.load_bind_text();
        }
        let mut auto = self.store.settings.auto_switch;
        if ui.checkbox(&mut auto, "Switch profiles automatically when a linked game starts").changed() {
            self.store.settings.auto_switch = auto;
            self.save();
            service::sync_with_settings(&self.store);
            self.say(if auto { "Automatic switching on" } else { "Automatic switching off" }, false);
        }
        ui.add_enabled_ui(auto, |ui| {
            let mut focus = self.store.settings.switch_on_focus;
            let before = focus;
            ui.horizontal(|ui| {
                ui.radio_value(&mut focus, false, "while the game is running");
                ui.radio_value(&mut focus, true, "while its window has focus (KDE Plasma)")
                    .on_hover_text("Alt-tab out and the \u{2605} active profile comes back. Uses a small KWin script that tells KludgeKit which window has focus.");
            });
            if focus != before {
                self.store.settings.switch_on_focus = focus;
                self.save();
            }
        });
        if auto && self.store.settings.switch_on_focus {
            self.focus_panel(ui);
        }
        ui.label(RichText::new(if self.store.settings.switch_on_focus {
            "Macros switch the moment the window gets focus. Lighting and keys follow within a few seconds: each switch is written to the keyboard's memory, so quick alt-tabs are combined."
        } else {
            "A small background helper watches for games (it starts with your computer while this is on) and goes back to the \u{2605} active profile when the game closes."
        }).small().color(Color32::GRAY));
        if cfg!(windows) {
            ui.label(RichText::new("Automatic switching currently works on Linux only.").color(WARN));
        }
        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        if self.sel == 0 {
            ui.label("The default profile is used whenever no linked game is running. Select another profile to link it to a game.");
            return;
        }
        ui.label(RichText::new(format!("Link \u{201c}{}\u{201d} to a game", self.profile().name)).strong());
        ui.add_space(6.0);
        let mut changed = false;
        egui::Grid::new("bind").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
            ui.label("Program names");
            let r = ui.add(egui::TextEdit::singleline(&mut self.proc_text).hint_text("e.g. eldenring.exe, hl2_linux").desired_width(320.0));
            changed |= r.lost_focus();
            ui.end_row();
            ui.label("Steam AppIDs");
            let r = ui.add(egui::TextEdit::singleline(&mut self.steam_text).hint_text("e.g. 1245620").desired_width(320.0));
            changed |= r.lost_focus();
            ui.end_row();
        });
        if ui.button("Save link").clicked() {
            changed = true;
        }
        if changed {
            let split = |s: &str| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect::<Vec<_>>();
            let sel = self.sel;
            self.store.profiles[sel].processes = split(&self.proc_text);
            self.store.profiles[sel].steam_ids = split(&self.steam_text);
            self.save();
        }
        let windows = self.profile().windows.clone();
        if !windows.is_empty() {
            ui.add_space(8.0);
            ui.label("Window rules (from an imported profile; used when switching by the focused window)");
            let mut remove = None;
            for (i, w) in windows.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("\u{2022} {}", w.describe()));
                    if ui.small_button("Remove").clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                let sel = self.sel;
                self.store.profiles[sel].windows.remove(i);
                self.save();
            }
            if !self.store.settings.switch_on_focus {
                ui.label(RichText::new("These only work with \u{201c}while its window has focus\u{201d} above.").small().color(WARN));
            }
        }
        ui.add_space(8.0);
        ui.label(RichText::new("Program names are matched against running processes, including Windows .exe names under Proton. The Steam AppID is the number in the game's store page address.")
            .small().color(Color32::GRAY));
        ui.add_space(12.0);
        match &self.running_game {
            Some(g) => ui.label(format!("Running now: \u{201c}{}\u{201d}", g)),
            None => ui.label(RichText::new("No linked game is running right now.").color(Color32::GRAY)),
        };
    }


    /// Paste or copy exact per-key colours as JSON: {"Esc": "#ff0000", "Q": "#00ff88"}.
    fn color_map_panel(&mut self, ui: &mut egui::Ui) {
        let sel = self.sel;
        egui::CollapsingHeader::new("Exact colours: paste or copy a colour map (JSON)").id_salt("colour-map").show(ui, |ui| {
            ui.label(RichText::new("Key names or keycap labels with hex colours, e.g. {\"Esc\": \"#ff0000\", \"Q\": \"#00ff88\", \"Space\": [0, 128, 255]}. \
                                    A whole profile file works too.").small().color(Color32::GRAY));
            ui.add(egui::TextEdit::multiline(&mut self.map_text).font(egui::TextStyle::Monospace)
                .desired_rows(5).desired_width(f32::INFINITY).hint_text("{\"Esc\": \"#ff0000\"}"));
            ui.horizontal(|ui| {
                let import = ui.add_enabled(!self.map_text.trim().is_empty(), egui::Button::new("Import into preview"));
                ui.checkbox(&mut self.map_clear_others, "Clear keys not in the map");
                if ui.button("Copy current colours").on_hover_text("Fills the box and copies it to the clipboard").clicked() {
                    self.map_text = kstore::color_map_json(&self.store.profiles[sel].per_key);
                    ui.ctx().copy_text(self.map_text.clone());
                    self.say("Colour map copied to the clipboard.", false);
                }
                if import.clicked() {
                    match kstore::parse_color_map(&self.map_text) {
                        Ok((colours, unknown)) => {
                            let pk = &mut self.store.profiles[sel].per_key;
                            if self.map_clear_others && !colours.is_empty() { // never wipe for an empty map
                                pk.clear();
                            }
                            for (id, c) in &colours {
                                pk.retain(|(k, _)| k != id);
                                pk.push((id.clone(), *c));
                            }
                            self.save();
                            let (msg, error) = kstore::import_message(colours.len(), &unknown);
                            self.say(msg, error);
                        }
                        Err(e) => self.say(e, true),
                    }
                }
            });
        });
    }

    fn macros_tab(&mut self, ui: &mut egui::Ui) {
        let sel = self.sel;
        ui.label(RichText::new("Macros type text and key combinations for you. Give a key \u{201c}Macro 1\u{201d}\u{2013}\u{201c}Macro 7\u{201d} on the Keys tab, \
                                then press Apply keys. KludgeKit types them on this computer, so they work while its helper runs.")
            .color(Color32::GRAY));
        ui.add_space(6.0);
        if !self.store.settings.start_at_login {
            ui.colored_label(WARN, "The helper is switched off (Settings \u{2192} Start with the computer), so macro keys do nothing.");
        }
        if let Err(e) = kludgekit::perm::uinput_access() {
            ui.horizontal(|ui| {
                let fixable = e.contains("permission"); // a missing kernel module isn't something the rule fixes
                ui.colored_label(WARN, e);
                if fixable && ui.add_enabled(!self.busy, egui::Button::new("Allow access")).clicked() {
                    self.send(Cmd::Grant, "Waiting for your password\u{2026}");
                }
            });
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            for slot in 1..=macros::SLOTS {
                let m = self.store.profiles[sel].macro_slot(slot);
                let label = match m.filter(|m| !m.name.is_empty()) {
                    Some(m) => format!("{}: {}", slot, m.name),
                    None if m.is_some() => format!("Macro {}", slot),
                    None => format!("{} (empty)", slot),
                };
                if ui.selectable_label(self.macro_slot == slot, label).clicked() && self.recording.is_none() {
                    self.macro_slot = slot;
                }
            }
        });
        ui.separator();
        let slot = self.macro_slot;
        let (mut name, mut script) = self.store.profiles[sel].macro_slot(slot)
            .map(|m| (m.name.clone(), m.script.clone())).unwrap_or_default();
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.label(format!("Macro {} name", slot));
            changed |= ui.add(egui::TextEdit::singleline(&mut name).char_limit(MACRO_NAME_MAX)
                .hint_text("e.g. Build order").desired_width(220.0)).changed();
        });
        ui.add_space(4.0);
        changed |= ui.add(egui::TextEdit::multiline(&mut script).font(egui::TextStyle::Monospace).desired_rows(7)
            .desired_width(f32::INFINITY).interactive(self.recording.is_none())
            .hint_text("text gg wp\nkeys ctrl+shift+t\nwait 200\nkeys enter")).changed();
        if changed {
            self.store.profiles[sel].set_macro(slot, &name, &script);
            self.save();
        }
        if let Some(m) = self.store.profiles[sel].macro_slot(slot).cloned() {
            let (mut mode, mut every) = (m.mode, m.repeat_ms);
            ui.horizontal(|ui| {
                ui.label("When the key is pressed");
                egui::ComboBox::new("macro-mode", "").width(180.0).selected_text(mode.label()).show_ui(ui, |ui| {
                    for md in [macros::Mode::Once, macros::Mode::Hold, macros::Mode::Toggle] {
                        ui.selectable_value(&mut mode, md, md.label());
                    }
                });
                if mode != macros::Mode::Once {
                    ui.label("pause between rounds");
                    ui.add(egui::DragValue::new(&mut every).range(macros::REPEAT_MIN..=macros::REPEAT_MAX).suffix(" ms").speed(5));
                }
            });
            let hint = match mode {
                macros::Mode::Once => "Plays once. Pressing any macro key while it plays stops it.",
                macros::Mode::Hold => "Plays over and over while you hold the key, and stops when you let go.",
                macros::Mode::Toggle => "The first press starts a loop; the next press of any macro key stops it.",
            };
            ui.label(RichText::new(hint).small().color(Color32::GRAY));
            if (mode, every) != (m.mode, m.repeat_ms) {
                self.store.profiles[sel].set_macro_mode(slot, mode, every);
                self.save();
            }
        }
        match macros::parse(&script) {
            Ok(steps) if steps.is_empty() => {}
            Ok(_) => { ui.label(RichText::new(format!("\u{2713} {}", macros::summary(&script))).small().color(Color32::from_rgb(74, 222, 128))); }
            Err(e) => { ui.colored_label(WARN, e); }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if let Some(rec_slot) = self.recording.as_ref().map(|r| r.slot) {
                if ui.add(egui::Button::new(RichText::new("\u{23f9} Stop recording").strong()).fill(Color32::from_rgb(190, 50, 50))).clicked() {
                    self.recording = None;
                }
                ui.label(RichText::new(format!("Recording into macro {}: type here; keys and text are added as steps.", rec_slot)).color(WARN));
            } else {
                if ui.button("\u{23fa} Record").on_hover_text("Adds what you type in this window to the end of the macro").clicked() {
                    ui.ctx().memory_mut(|m| m.stop_text_input());
                    self.recording = Some(Recording { slot, last: std::time::Instant::now(), pauses: self.record_pauses });
                }
                ui.checkbox(&mut self.record_pauses, "Record pauses");
                if ui.button("Clear").clicked() {
                    self.store.profiles[sel].set_macro(slot, &name, "");
                    self.save();
                }
            }
        });
        ui.add_space(8.0);
        let target = format!("Macro {}", slot);
        let on_keys: Vec<&str> = self.store.profiles[sel].keys.iter().filter(|(_, t)| *t == target)
            .filter_map(|(id, _)| protocol::key_by_id(id).map(|k| k.label)).collect();
        if on_keys.is_empty() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("Not on a key yet. On the Keys tab, pick a key and choose \u{201c}{}\u{201d}.", target)).color(Color32::GRAY));
                if ui.small_button("Go to Keys").clicked() {
                    self.tab = Tab::Keys;
                }
            });
        } else {
            ui.label(format!("Played by: {} (the key sends {}).", on_keys.join(", "), macros::trigger_name(slot)));
        }
        ui.add_space(8.0);
        egui::CollapsingHeader::new("Script help").id_salt("macro-help").show(ui, |ui| {
            ui.label(RichText::new("text Hello there!   types the text (US keyboard layout)\n\
                                    keys ctrl+shift+t   key combinations; several may follow on one line\n\
                                    wait 250            pause in milliseconds (up to 10000)\n\
                                    # comment           ignored\n\n\
                                    Key names: a\u{2013}z, 0\u{2013}9, f1\u{2013}f24, enter, esc, tab, space, backspace, delete, insert, home, end,\n\
                                    pageup, pagedown, up, down, left, right, menu, printscreen, volumeup, volumedown, mute, playpause.\n\
                                    Modifiers: ctrl, shift, alt, super.\n\n\
                                    From a script or desktop shortcut: kludgekit macro play 1").monospace().small());
        });
    }

    /// Turn key events into macro steps while recording.
    fn record(&mut self, events: &[egui::Event]) {
        let Some(rec) = &mut self.recording else { return };
        let mut lines: Vec<String> = Vec::new();
        let gap = |rec: &mut Recording, lines: &mut Vec<String>| {
            let ms = rec.last.elapsed().as_millis() as u32;
            if rec.pauses && ms >= 300 {
                lines.push(format!("wait {}", (ms.min(10_000) / 50) * 50));
            }
            rec.last = std::time::Instant::now();
        };
        for e in events {
            match e {
                egui::Event::Text(t) => {
                    let t: String = t.chars().filter(|c| macros::char_key(*c).is_some()).collect();
                    if !t.is_empty() {
                        gap(rec, &mut lines);
                        lines.push(format!("text {}", t));
                    }
                }
                egui::Event::Copy => { gap(rec, &mut lines); lines.push("keys ctrl+c".into()); }
                egui::Event::Cut => { gap(rec, &mut lines); lines.push("keys ctrl+x".into()); }
                egui::Event::Paste(_) => { gap(rec, &mut lines); lines.push("keys ctrl+v".into()); }
                egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } => {
                    let Some(name) = macros::script_key_name(key.name()) else { continue };
                    let with_mods = modifiers.ctrl || modifiers.alt || modifiers.mac_cmd;
                    let makes_text = name.len() == 1 || name == "space";
                    if makes_text && !with_mods {
                        continue; // arrives as a Text event
                    }
                    let mut combo = String::new();
                    for (on, m) in [(modifiers.ctrl, "ctrl"), (modifiers.shift, "shift"), (modifiers.alt, "alt"), (modifiers.mac_cmd, "super")] {
                        if on {
                            combo.push_str(m);
                            combo.push('+');
                        }
                    }
                    combo.push_str(&name);
                    gap(rec, &mut lines);
                    lines.push(format!("keys {}", combo));
                }
                _ => {}
            }
        }
        if lines.is_empty() {
            return;
        }
        let slot = rec.slot;
        let sel = self.sel;
        let (name, mut script) = self.store.profiles[sel].macro_slot(slot)
            .map(|m| (m.name.clone(), m.script.clone())).unwrap_or_default();
        for l in lines {
            // Merge runs of typed characters into one text step.
            let last = script.lines().last().unwrap_or("").to_string();
            if let (Some(prev), Some(add)) = (last.strip_prefix("text "), l.strip_prefix("text ")) {
                let cut = script.len() - last.len();
                script.truncate(cut);
                script.push_str(&format!("text {}{}", prev, add));
            } else {
                if !script.is_empty() && !script.ends_with('\n') {
                    script.push('\n');
                }
                script.push_str(&l);
            }
        }
        self.store.profiles[sel].set_macro(slot, &name, &script);
        self.save();
    }

    fn settings_tab(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Start with the computer").strong());
        ui.add_space(4.0);
        let mut start = self.store.settings.start_at_login;
        if ui.checkbox(&mut start, "Run the KludgeKit helper when I log in")
            .on_hover_text("Applies your profile when you log in and whenever the keyboard is plugged in. \
                            Macros, game profiles, idle dimming and the tray icon need it.")
            .changed()
        {
            self.store.settings.start_at_login = start;
            self.save();
            service::sync_with_settings(&self.store);
        }
        ui.label(RichText::new("Applies your profile at login and when the keyboard is plugged in; needed for macros, game profiles, dimming and the tray icon.")
            .small().color(Color32::GRAY));
        ui.add_space(16.0);
        ui.label(RichText::new("Dim when I stop typing").strong());
        ui.add_space(4.0);
        let mut idle = self.store.settings.idle.clone();
        let mut changed = ui.checkbox(&mut idle.enabled, "Dim the lights after a break").changed();
        ui.add_enabled_ui(idle.enabled, |ui| {
            egui::Grid::new("idle").num_columns(2).spacing([16.0, 8.0]).show(ui, |ui| {
                ui.label("After");
                egui::ComboBox::new("idle-minutes", "").selected_text(format!("{} minutes", idle.minutes))
                    .show_ui(ui, |ui| {
                        for m in [2u32, 3, 5, 10, 15, 30] {
                            changed |= ui.selectable_value(&mut idle.minutes, m, format!("{} minutes", m)).changed();
                        }
                    });
                ui.end_row();
                ui.label("Dimmed brightness");
                changed |= ui.add(egui::Slider::new(&mut idle.brightness, 0..=15)).drag_stopped();
                ui.end_row();
            });
        });
        if changed {
            self.store.settings.idle = idle;
            self.save();
            service::sync_with_settings(&self.store);
        }

        ui.add_space(16.0);
        ui.label(RichText::new("Tray icon").strong());
        ui.add_space(4.0);
        let mut tray = self.store.settings.tray;
        if ui.checkbox(&mut tray, "Show an icon in the system tray while the helper runs")
            .on_hover_text("Click it to open this window; right-click to switch profiles. On GNOME this needs the AppIndicator extension.")
            .changed()
        {
            self.store.settings.tray = tray;
            self.save();
            service::sync_with_settings(&self.store);
        }
        ui.label(RichText::new("You can close this window: the helper keeps running macros, game switching and dimming in the background. \
                                Open the window again from the tray icon or your app menu.").small().color(Color32::GRAY));

        ui.add_space(16.0);
        ui.label(RichText::new("Game data").strong());
        ui.add_space(4.0);
        if ui.checkbox(&mut self.store.settings.game_data, "Show game data on the keys")
            .on_hover_text("Game connectors (Slay the Spire) draw over your colours while the game runs; reactive keys stay on top")
            .changed()
        {
            self.save();
        }
        ui.label(RichText::new("Slay the Spire: subscribe to ModTheSpire, BaseMod and CommunicationMod on the Steam Workshop, press \
            the button below, then start the game with mods and tick BaseMod and CommunicationMod. The number keys show your hand \
            (attacks red, skills green, powers blue), the Tab row your HP, the A row your energy, the Z row incoming damage, and the \
            bottom row elites and bosses.").small().color(Color32::GRAY));
        ui.horizontal(|ui| {
            if ui.button("Set up Slay the Spire").on_hover_text("Makes CommunicationMod start KludgeKit with the game").clicked() {
                match kludgekit::spire::setup() {
                    Ok(paths) => self.say(format!("CommunicationMod will start KludgeKit with Slay the Spire ({}).", paths.join(", ")), false),
                    Err(e) => self.say(format!("Couldn't set up Slay the Spire: {}", e), true),
                }
            }
            let status = std::fs::read_to_string(kstore::config_dir().join("spire.log")).ok()
                .and_then(|t| t.lines().last().map(String::from));
            ui.label(RichText::new(match status {
                Some(l) => format!("Last: {}", l),
                None => "Not started yet".into(),
            }).small().color(Color32::GRAY));
        });

        ui.add_space(8.0);
        ui.label(RichText::new("Ship of Harkinian: start it from here (or from the app-menu entry below) and the number keys show your \
            hearts, the A row your magic and the Z row your rupees. KludgeKit reads them from the running game, which Linux allows \
            when KludgeKit starts it (to start it any other way, see the README: the helper then finds it by itself).").small().color(Color32::GRAY));
        ui.horizontal(|ui| {
            ui.label("Game");
            let r = ui.add(egui::TextEdit::singleline(&mut self.store.settings.soh_path).desired_width(300.0)
                .hint_text("/path/to/soh.appimage"));
            if r.lost_focus() {
                self.save();
            }
        });
        ui.horizontal(|ui| {
            let path = self.store.settings.soh_path.trim().to_string();
            if ui.add_enabled(!path.is_empty(), egui::Button::new("Launch Ship of Harkinian")).clicked() {
                self.save();
                match service::launch_soh(&path) {
                    Ok(()) => self.say("Starting Ship of Harkinian\u{2026} its hearts, magic and rupees show once a save is loaded.", false),
                    Err(e) => self.say(format!("Couldn't start Ship of Harkinian: {}", e), true),
                }
            }
            if ui.add_enabled(!path.is_empty(), egui::Button::new("Add to app menu")).on_hover_text("Adds \u{201c}Ship of Harkinian (KludgeKit)\u{201d} to your app launcher").clicked() {
                self.save();
                match kludgekit::soh::write_shortcut(&path) {
                    Ok(p) => self.say(format!("Added \u{201c}Ship of Harkinian (KludgeKit)\u{201d} to your app menu ({}).", p), false),
                    Err(e) => self.say(format!("Couldn't add the shortcut: {}", e), true),
                }
            }
            let status = std::fs::read_to_string(kstore::config_dir().join("soh.log")).ok()
                .and_then(|t| t.lines().last().map(String::from));
            let full = status.unwrap_or_else(|| "Not started yet".into());
            let short = if full.chars().count() > 90 { format!("{}\u{2026}", full.chars().take(88).collect::<String>()) } else { full.clone() };
            ui.label(RichText::new(format!("Last: {}", short)).small().color(if full.contains("won't let") { WARN } else { Color32::GRAY }))
                .on_hover_text(full);
        });

        ui.add_space(16.0);
        ui.label(RichText::new("Test a layout").strong());
        ui.add_space(4.0);
        ui.label(RichText::new(format!("Opens a second window that simulates a keyboard: you can edit and \u{201c}apply\u{201d} \
            profiles without hardware, in a separate settings folder. Add your own layout files to {} (see README).",
            kludgekit::models::user_dir().display())).small().color(Color32::GRAY));
        let mut open = None;
        ui.horizontal_wrapped(|ui| {
            for m in kludgekit::models::all() {
                let label = format!("{}{}", m.name, if m.verified { "" } else { " (experimental)" });
                if ui.button(label).on_hover_text(format!("Layout \u{201c}{}\u{201d}, {} keys", m.id, m.keys.len())).clicked() {
                    open = Some(m.id);
                }
            }
        });
        for w in kludgekit::models::warnings() {
            ui.label(RichText::new(w).small().color(WARN));
        }
        if let Some(id) = open {
            match service::open_simulation(id) {
                Ok(()) => self.say(format!("Opening a simulated {} window.", id), false),
                Err(e) => self.say(format!("Couldn't open the simulation: {}", e), true),
            }
        }
    }

}

impl eframe::App for App {
    /// Closing (or SIGTERM): don't cut a lighting or key-map write off half way.
    fn on_exit(&mut self) {
        let until = std::time::Instant::now() + Duration::from_secs(5);
        while self.busy && std::time::Instant::now() < until {
            match self.worker.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::Done(_)) | Ok(Event::Failed(_)) => self.busy = false,
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        kludgekit::device::exclusive(|| ()); // and any other KludgeKit write on this computer
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.handle_events();
        self.check_disk();
        let cmds: Vec<String> = self.commands.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for c in cmds {
            let ctx = ui.ctx();
            match c.as_str() {
                "show" => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    // Wayland may refuse to raise a window by itself; this at least flags it.
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
                }
                "quit" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                _ => {}
            }
        }
        if self.recording.is_some() {
            let events = ui.ctx().input(|i| i.events.clone());
            self.record(&events);
        }

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(6.0);
            self.top_bar(ui);
            ui.add_space(6.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.busy {
                    ui.spinner();
                }
                let colour = if self.error { Color32::from_rgb(248, 113, 113) } else { Color32::GRAY };
                ui.label(RichText::new(&self.message).color(colour));
            });
        });
        egui::Panel::left("profiles").resizable(false).exact_size(210.0).show(ui, |ui| {
            self.profiles_panel(ui);
        });
        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&self.store.profiles[self.sel].name).heading());
                ui.add_space(8.0);
                self.apply_profile_button(ui);
                ui.add_space(12.0);
                for (tab, label) in [(Tab::Lighting, "Lighting"), (Tab::PerKey, "Per-key colours"), (Tab::Keys, "Keys"),
                                     (Tab::Macros, "Macros"), (Tab::Game, "Game"), (Tab::Settings, "Settings")] {
                    ui.selectable_value(&mut self.tab, tab, label);
                }
            });
            ui.separator();
            ui.add_space(8.0);
            egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                Tab::Lighting => self.lighting_tab(ui),
                Tab::PerKey => self.per_key_tab(ui),
                Tab::Keys => self.keys_tab(ui),
                Tab::Macros => self.macros_tab(ui),
                Tab::Game => self.game_tab(ui),
                Tab::Settings => self.settings_tab(ui),
            });
        });
        let ctx = ui.ctx().clone();
        self.dialogs(&ctx);
        // keep the connection dot fresh even without input
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

pub fn run() -> i32 {
    if kludgekit::store::simulating().is_some() {
        return run_window(None); // a simulation opens next to the real window
    }
    // One window only: if KludgeKit is already open, bring it forward instead.
    let Some(listener) = service::window_listen() else {
        if service::tell_window("show") {
            return 0;
        }
        eprintln!("Another program is using KludgeKit's window port {}; opening anyway.", service::WINDOW_PORT);
        return run_window(None);
    };
    run_window(Some(listener))
}

/// Commands from other KludgeKit processes ("show", "quit"), read on their own thread.
fn listen_for_commands(listener: std::net::TcpListener, ctx: egui::Context) -> Receiver<String> {
    use std::io::{BufRead, BufReader};
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let _ = conn.set_read_timeout(Some(Duration::from_millis(500)));
            let mut line = String::new();
            if BufReader::new(conn).read_line(&mut line).is_ok() && tx.send(line.trim().to_string()).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    });
    rx
}

fn run_window(listener: Option<std::net::TcpListener>) -> i32 {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(match kludgekit::store::simulating() {
                Some(id) => format!("KludgeKit (simulating {})", id),
                None => "KludgeKit".to_string(),
            })
            .with_app_id("kludgekit")
            .with_inner_size([980.0, 660.0])
            .with_min_inner_size([780.0, 540.0]),
        ..Default::default()
    };
    match eframe::run_native("KludgeKit", options, Box::new(move |cc| {
        let mut app = App::new(cc);
        app.commands = listener.map(|l| listen_for_commands(l, cc.egui_ctx.clone()));
        Ok(Box::new(app))
    })) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("Couldn't open the window: {}", e);
            1
        }
    }
}

