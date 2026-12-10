//! The app window's keyboard thread. The UI never touches the device itself: it sends `Cmd`s
//! over a channel and gets `Event`s back, so the window stays responsive while packets are sent.

use crate::device::{self, Keyboard, Status};
use crate::store::Profile;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

pub enum Cmd {
    /// Send a whole profile (lighting and keys).
    Apply(Profile),
    Lighting(Profile),
    Keys(Profile),
    /// Linux: install the udev rule (asks for the password).
    Grant,
}

pub enum Event {
    Status(Status),
    Done(String),
    Failed(String),
}

pub struct Worker {
    pub tx: Sender<Cmd>,
    pub rx: Receiver<Event>,
}

fn run(cmd: Cmd) -> Event {
    let open = || Keyboard::open(None, false, false);
    let r: Result<Event, String> = match cmd {
        Cmd::Apply(p) => open().and_then(|kb| {
            kb.set_lighting(&p.light.to_light(), &p.per_key_leds())?;
            kb.set_keymap(&p.keymap())?;
            Ok(Event::Done(format!("Sent \u{201c}{}\u{201d} to the keyboard \u{2713}", p.name)))
        }),
        Cmd::Lighting(p) => open().and_then(|kb| {
            kb.set_lighting(&p.light.to_light(), &p.per_key_leds())?;
            Ok(Event::Done("Lighting applied \u{2713}".into()))
        }),
        Cmd::Keys(p) => open().and_then(|kb| {
            kb.set_keymap(&p.keymap())?;
            Ok(Event::Done(if p.keys.is_empty() { "All keys back to normal \u{2713}".into() } else { "Keys applied \u{2713}".into() }))
        }),
        Cmd::Grant => {
            let (ok, msg) = crate::perm::grant_access();
            Ok(if ok { Event::Done(msg) } else { Event::Failed(msg) })
        }
    };
    r.unwrap_or_else(Event::Failed)
}

/// Start the thread. `notify` is called after every event (the UI uses it to repaint).
pub fn spawn(notify: impl Fn() + Send + 'static) -> Worker {
    let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
    let (ev_tx, ev_rx) = mpsc::channel::<Event>();
    std::thread::spawn(move || {
        let s = device::status();
        let mut last: Option<Status> = Some(s);
        if ev_tx.send(Event::Status(s)).is_err() {
            return;
        }
        notify();
        loop {
            let ev = match cmd_rx.recv_timeout(Duration::from_millis(2500)) {
                Ok(cmd) => run(cmd),
                Err(RecvTimeoutError::Timeout) => {
                    let s = device::status();
                    if last == Some(s) {
                        continue;
                    }
                    last = Some(s);
                    Event::Status(s)
                }
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let refresh = matches!(ev, Event::Done(_) | Event::Failed(_));
            if ev_tx.send(ev).is_err() {
                return;
            }
            if refresh {
                last = None; // re-check the connection right after a command
            }
            notify();
        }
    });
    Worker { tx: cmd_tx, rx: ev_rx }
}
