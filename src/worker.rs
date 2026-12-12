//! The app window's keyboard thread. The UI never touches the device itself: it sends `Cmd`s
//! over a channel and gets `Event`s back, so the window stays responsive while packets are sent.

use crate::device::{self, Keyboard, Status};
use crate::store::Profile;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};

/// Merge commands that piled up while the keyboard was busy, so only the newest state is
/// written once (fewer flash writes). Grant always runs; the rest collapse into one write.
fn coalesce(first: Cmd, rx: &Receiver<Cmd>) -> Vec<Cmd> {
    let mut grant = false;
    let (mut light, mut keys) = (false, false);
    let mut latest: Option<Profile> = None;
    let mut take = |c: Cmd| match c {
        Cmd::Grant => grant = true,
        Cmd::Apply(p) => {
            light = true;
            keys = true;
            latest = Some(p);
        }
        Cmd::Lighting(p) => {
            light = true;
            latest = Some(p);
        }
        Cmd::Keys(p) => {
            keys = true;
            latest = Some(p);
        }
    };
    take(first);
    while let Ok(c) = rx.try_recv() {
        take(c);
    }
    let mut out = Vec::new();
    if grant {
        out.push(Cmd::Grant);
    }
    if let Some(p) = latest {
        out.push(match (light, keys) {
            (true, true) => Cmd::Apply(p),
            (true, false) => Cmd::Lighting(p),
            _ => Cmd::Keys(p),
        });
    }
    out
}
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
            device::exclusive(|| -> Result<(), String> {
                kb.set_lighting(&p.light.to_light(), &p.per_key_leds())?;
                kb.set_keymap(&p.keymap())
            })?;
            crate::store::record_showing(&p.name);
            Ok(Event::Done(format!("Sent \u{201c}{}\u{201d} to the keyboard \u{2713}", p.name)))
        }),
        Cmd::Lighting(p) => open().and_then(|kb| {
            kb.set_lighting(&p.light.to_light(), &p.per_key_leds())?;
            crate::store::record_showing(&p.name);
            Ok(Event::Done("Lighting applied \u{2713}".into()))
        }),
        Cmd::Keys(p) => open().and_then(|kb| {
            kb.set_keymap(&p.keymap())?;
            crate::store::record_showing(&p.name);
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
                Ok(cmd) => {
                    let mut cmds = coalesce(cmd, &cmd_rx);
                    let last = cmds.pop().unwrap(); // coalesce always returns at least one
                    for c in cmds {
                        let ev = run(c);
                        if ev_tx.send(ev).is_err() {
                            return;
                        }
                    }
                    run(last)
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_writes_collapse() {
        let (tx, rx) = mpsc::channel();
        let p = |n: &str| Profile::new(n);
        tx.send(Cmd::Keys(p("b"))).unwrap();
        tx.send(Cmd::Lighting(p("c"))).unwrap();
        let out = coalesce(Cmd::Lighting(p("a")), &rx);
        assert_eq!(out.len(), 1);
        assert!(matches!(&out[0], Cmd::Apply(x) if x.name == "c"));
        let out = coalesce(Cmd::Grant, &rx);
        assert!(matches!(out.as_slice(), [Cmd::Grant]));
    }
}
