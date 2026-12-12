//! Game data on the keys: connectors (like `kludgekit spire` for Slay the Spire) send per-key
//! colours with an opacity to the helper over a local UDP port. The helper draws them over the
//! profile's colours (or its software effect) and under reactive keys. Keys a connector doesn't
//! mention, or gives opacity 0, show the profile as usual; when a connector stops sending (the
//! game closed), the layer disappears after a moment.
//!
//! Packet: "KKOV", version 1, a source name (length byte + UTF-8), an entry count (u16 little-
//! endian), then per entry: LED, R, G, B, opacity (0–255). Connectors resend at least every
//! second while their game runs.

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PORT: u16 = 47663;
/// No packet for this long: the layer goes away.
const STALE: Duration = Duration::from_millis(1500);

/// One key's game colour: (LED, colour, opacity 0..1).
pub type Entry = (u8, [u8; 3], f32);

pub fn encode(source: &str, entries: &[Entry]) -> Vec<u8> {
    let name = &source.as_bytes()[..source.len().min(64)];
    let mut p = b"KKOV".to_vec();
    p.push(1);
    p.push(name.len() as u8);
    p.extend_from_slice(name);
    p.extend_from_slice(&(entries.len().min(1024) as u16).to_le_bytes());
    for (led, c, a) in entries.iter().take(1024) {
        p.extend_from_slice(&[*led, c[0], c[1], c[2], (a.clamp(0.0, 1.0) * 255.0).round() as u8]);
    }
    p
}

pub fn decode(p: &[u8]) -> Option<(String, Vec<Entry>)> {
    if p.len() < 8 || &p[..4] != b"KKOV" || p[4] != 1 {
        return None;
    }
    let n = p[5] as usize;
    let name = String::from_utf8_lossy(p.get(6..6 + n)?).to_string();
    let at = 6 + n;
    let count = u16::from_le_bytes([*p.get(at)?, *p.get(at + 1)?]) as usize;
    let body = p.get(at + 2..at + 2 + count * 5)?;
    Some((name, body.chunks_exact(5).map(|e| (e[0], [e[1], e[2], e[3]], e[4] as f32 / 255.0)).collect()))
}

/// Draw the layer over a frame.
pub fn composite(base: &[(u8, [u8; 3])], layer: &[Entry]) -> Vec<(u8, [u8; 3])> {
    base.iter().map(|(led, c)| {
        match layer.iter().rev().find(|(l, _, _)| l == led) {
            Some((_, g, a)) if *a > 0.0 => {
                let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * a.clamp(0.0, 1.0)).round() as u8;
                (*led, [m(c[0], g[0]), m(c[1], g[1]), m(c[2], g[2])])
            }
            _ => (*led, *c),
        }
    }).collect()
}

#[derive(Default)]
struct Latest {
    entries: Vec<Entry>,
    source: String,
    at: Option<Instant>,
}

/// Listens on 127.0.0.1:PORT for as long as it lives.
pub struct Receiver {
    latest: Arc<Mutex<Latest>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Receiver {
    pub fn start(port: u16) -> Option<Receiver> {
        let sock = match UdpSocket::bind(("127.0.0.1", port)) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("game data: can't listen on 127.0.0.1:{} ({}); game connectors won't show", port, e);
                return None;
            }
        };
        let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
        let latest = Arc::new(Mutex::new(Latest::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (l, s) = (latest.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while !s.load(Ordering::SeqCst) {
                let Ok(n) = sock.recv(&mut buf) else { continue };
                let Some((source, entries)) = decode(&buf[..n]) else { continue };
                if let Ok(mut lt) = l.lock() {
                    let fresh = lt.at.map(|t| t.elapsed() >= STALE).unwrap_or(true);
                    if fresh || lt.source != source {
                        eprintln!("game data: receiving from {}", source);
                    }
                    lt.entries = entries;
                    lt.source = source;
                    lt.at = Some(Instant::now());
                }
            }
        });
        Some(Receiver { latest, stop, thread: Some(thread) })
    }

    /// The current layer, or None when no connector is sending.
    pub fn latest(&self) -> Option<Vec<Entry>> {
        let mut l = self.latest.lock().ok()?;
        if l.at.map(|t| t.elapsed() >= STALE).unwrap_or(true) {
            if l.at.take().is_some() {
                eprintln!("game data: {} stopped sending", l.source);
            }
            return None;
        }
        Some(l.entries.clone())
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Sends a connector's layer to the helper.
pub struct Sender {
    sock: Option<UdpSocket>,
    source: String,
    port: u16,
}

impl Sender {
    pub fn new(source: &str) -> Sender {
        Sender::to_port(source, PORT)
    }

    pub fn to_port(source: &str, port: u16) -> Sender {
        Sender { sock: UdpSocket::bind("127.0.0.1:0").ok(), source: source.into(), port }
    }

    pub fn send(&self, entries: &[Entry]) {
        if let Some(s) = &self.sock {
            let _ = s.send_to(&encode(&self.source, entries), ("127.0.0.1", self.port));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_round_trip_and_bad_ones_are_ignored() {
        let e = vec![(3u8, [255, 0, 0], 1.0), (9, [0, 0, 255], 0.5)];
        let (name, back) = decode(&encode("Slay the Spire", &e)).unwrap();
        assert_eq!(name, "Slay the Spire");
        assert_eq!(back[0], (3, [255, 0, 0], 1.0));
        assert!((back[1].2 - 0.5).abs() < 0.01);
        assert!(decode(b"KKOV").is_none());
        assert!(decode(&encode("x", &e)[..10]).is_none());
        assert!(decode(b"NOPE\x01\x00\x00\x00").is_none());
    }

    #[test]
    fn the_layer_blends_over_the_base() {
        let base = vec![(1u8, [0, 0, 0]), (2, [100, 100, 100]), (3, [10, 20, 30])];
        let out = composite(&base, &[(1, [200, 0, 0], 1.0), (2, [0, 0, 0], 0.5), (3, [255, 255, 255], 0.0)]);
        assert_eq!(out, vec![(1, [200, 0, 0]), (2, [50, 50, 50]), (3, [10, 20, 30])]);
    }

    #[test]
    fn receives_over_udp_and_goes_stale() {
        let port = UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let r = Receiver::start(port).unwrap();
        assert!(r.latest().is_none());
        let s = Sender::to_port("test", port);
        s.send(&[(5, [1, 2, 3], 1.0)]);
        let mut got = None;
        for _ in 0..100 {
            got = r.latest();
            if got.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(got.unwrap()[0].0, 5);
        std::thread::sleep(STALE + Duration::from_millis(100));
        assert!(r.latest().is_none());
    }
}
