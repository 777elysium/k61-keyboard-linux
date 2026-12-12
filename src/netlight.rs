//! Network lighting: KludgeKit listens for DDP and E1.31 (sACN) packets on this computer, so
//! any LED tool that sends to a network device (OpenRGB's E1.31 devices, for one) can paint the
//! keyboard as one strip of LEDs. The helper draws what arrives in its 30 FPS loop, with reactive
//! keys on top; when nothing has arrived for a moment the per-key colours show.
//!
//! LED order is the keyboard's physical order: rows top to bottom, keys left to right. On the
//! RK61 (61 LEDs, 183 channels):
//!
//! ```text
//!  0-13  Esc 1 2 3 4 5 6 7 8 9 0 - = Backspace
//! 14-27  Tab Q W E R T Y U I O P [ ] \
//! 28-40  Caps A S D F G H J K L ; ' Enter
//! 41-52  LShift Z X C V B N M , . / RShift
//! 53-60  LCtrl Win LAlt Space RAlt Menu RCtrl Fn
//! ```
//!
//! DDP: data type is taken as 8-bit RGB; the data offset (bytes) places the pixels, and a frame
//! is shown when a packet has the push flag or reaches the last LED. E1.31: one universe (1 by
//! default) starting at channel 1, RGB per LED; the "stream terminated" option counts as stop.

use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DDP_PORT: u16 = 4048;
pub const E131_PORT: u16 = 5568;
pub const BIND: &str = "127.0.0.1";
/// Nothing for this long: back to the per-key colours.
const STALE: Duration = Duration::from_millis(1500);

/// Keys by LED number in the network strip: physical order (rows top to bottom, left to right).
pub fn strip_order(layout: &[crate::protocol::Key]) -> Vec<&crate::protocol::Key> {
    let grid = crate::effects::Grid::of(layout);
    let mut keys: Vec<_> = layout.iter().collect();
    keys.sort_by(|a, b| {
        let (ra, rb) = (grid.keys[&a.led].2, grid.keys[&b.led].2);
        rb.cmp(&ra).then(a.x.cmp(&b.x)) // higher row-from-bottom first, then left to right
    });
    keys
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub bind: String,
    pub ddp_port: u16,
    pub e131_port: u16,
    pub universe: u16,
    pub leds: usize,
}

// ---------------------------------------------------------------- packets

/// A DDP packet's pixels: (byte offset into the strip, RGB bytes, push). None if it isn't a DDP
/// data packet for the default output.
pub fn parse_ddp(p: &[u8]) -> Option<(usize, &[u8], bool)> {
    if p.len() < 10 {
        return None;
    }
    let flags = p[0];
    if flags >> 6 != 1 || flags & 0x02 != 0 || flags & 0x04 != 0 {
        return None; // not version 1, or a query/reply
    }
    let id = p[3];
    if id != 1 && id != 0 {
        return None; // control, config or status packets, or another output
    }
    let offset = u32::from_be_bytes([p[4], p[5], p[6], p[7]]) as usize;
    let len = u16::from_be_bytes([p[8], p[9]]) as usize;
    let start = if flags & 0x10 != 0 { 14 } else { 10 };
    let data = p.get(start..start + len.min(p.len().saturating_sub(start)))?;
    Some((offset, data, flags & 0x01 != 0))
}

/// An E1.31 data packet: (universe, DMX slots after the start code, stream terminated).
pub fn parse_e131(p: &[u8]) -> Option<(u16, &[u8], bool)> {
    if p.len() < 126 || &p[4..16] != b"ASC-E1.17\0\0\0" {
        return None;
    }
    if u32::from_be_bytes([p[18], p[19], p[20], p[21]]) != 4 || u32::from_be_bytes([p[40], p[41], p[42], p[43]]) != 2 {
        return None; // not E1.31 data (e.g. a sync or discovery packet)
    }
    if p[117] != 0x02 || p[125] != 0x00 {
        return None; // not DMX levels with start code 0
    }
    let options = p[112];
    let universe = u16::from_be_bytes([p[113], p[114]]);
    let count = u16::from_be_bytes([p[123], p[124]]) as usize; // includes the start code
    let data = p.get(126..(125 + count).min(p.len()))?;
    Some((universe, data, options & 0x40 != 0))
}

// ---------------------------------------------------------------- receiver

#[derive(Default)]
struct Latest {
    pixels: Vec<[u8; 3]>,
    shown: Option<Instant>,
    from: String,
}

pub struct Receiver {
    config: Config,
    latest: Arc<Mutex<Latest>>,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Receiver {
    pub fn start(config: Config) -> Receiver {
        let latest = Arc::new(Mutex::new(Latest { pixels: vec![[0; 3]; config.leds], ..Default::default() }));
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for ddp in [true, false] {
            let port = if ddp { config.ddp_port } else { config.e131_port };
            if port == 0 {
                continue; // turned off
            }
            let addr = format!("{}:{}", config.bind, port);
            match UdpSocket::bind(&addr) {
                Ok(sock) => {
                    eprintln!("network lighting: listening for {} on {}", if ddp { "DDP" } else { "E1.31" }, addr);
                    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
                    let (l, s, c) = (latest.clone(), stop.clone(), config.clone());
                    threads.push(std::thread::spawn(move || listen(sock, ddp, c, l, s)));
                }
                Err(e) => eprintln!("network lighting: can't listen on {} ({}): is another program using it?", addr, e),
            }
        }
        Receiver { config, latest, stop, threads }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The latest frame, one colour per LED in strip order, or None if nothing is arriving.
    pub fn latest(&self) -> Option<Vec<[u8; 3]>> {
        let l = self.latest.lock().ok()?;
        l.shown.filter(|t| t.elapsed() < STALE)?;
        Some(l.pixels.clone())
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        // The listeners see this within 200 ms; wait, so the ports are free to bind again.
        self.stop.store(true, Ordering::SeqCst);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn listen(sock: UdpSocket, ddp: bool, cfg: Config, latest: Arc<Mutex<Latest>>, stop: Arc<AtomicBool>) {
    let mut buf = [0u8; 1500];
    let mut pending = vec![[0u8; 3]; cfg.leds]; // DDP frames can span packets
    while !stop.load(Ordering::SeqCst) {
        let Ok((n, from)) = sock.recv_from(&mut buf) else { continue };
        let p = &buf[..n];
        let mut show = false;
        let mut end = false;
        if ddp {
            let Some((offset, data, push)) = parse_ddp(p) else { continue };
            for (i, px) in data.chunks_exact(3).enumerate() {
                let led = (offset / 3) + i;
                if led < pending.len() {
                    pending[led] = [px[0], px[1], px[2]];
                }
            }
            show = push || offset + data.len() >= cfg.leds * 3;
        } else {
            let Some((universe, data, terminated)) = parse_e131(p) else { continue };
            if universe != cfg.universe {
                continue;
            }
            if terminated {
                end = true;
            } else {
                for (i, px) in data.chunks_exact(3).take(cfg.leds).enumerate() {
                    pending[i] = [px[0], px[1], px[2]];
                }
                show = true;
            }
        }
        if let Ok(mut l) = latest.lock() {
            let source = format!("{} from {}", if ddp { "DDP" } else { "E1.31" }, from.ip());
            if show {
                if l.shown.map(|t| t.elapsed() >= STALE).unwrap_or(true) || l.from != source {
                    eprintln!("network lighting: receiving {}", source);
                    l.from = source;
                }
                l.pixels = pending.clone();
                l.shown = Some(Instant::now());
            } else if end {
                l.shown = None;
                eprintln!("network lighting: the sender stopped; showing the profile's colours");
            }
        }
    }
}

// ---------------------------------------------------------------- packets out (for testing)

pub fn ddp_packet(pixels: &[[u8; 3]], seq: u8) -> Vec<u8> {
    let data: Vec<u8> = pixels.iter().flatten().copied().collect();
    let mut p = vec![0x41, seq & 0x0f, 0x0b, 0x01, 0, 0, 0, 0];
    p.extend_from_slice(&(data.len() as u16).to_be_bytes());
    p.extend_from_slice(&data);
    p
}

pub fn e131_packet(pixels: &[[u8; 3]], universe: u16, seq: u8, terminated: bool) -> Vec<u8> {
    let data: Vec<u8> = pixels.iter().flatten().copied().collect();
    let slots = data.len() + 1;
    let mut p = vec![0u8; 126];
    p[0..2].copy_from_slice(&0x0010u16.to_be_bytes());
    p[4..16].copy_from_slice(b"ASC-E1.17\0\0\0");
    p[16..18].copy_from_slice(&(0x7000 | (110 + slots) as u16).to_be_bytes());
    p[18..22].copy_from_slice(&4u32.to_be_bytes());
    p[22..38].copy_from_slice(b"KludgeKit test  ");
    p[38..40].copy_from_slice(&(0x7000 | (88 + slots) as u16).to_be_bytes());
    p[40..44].copy_from_slice(&2u32.to_be_bytes());
    p[44..53].copy_from_slice(b"KludgeKit");
    p[108] = 100; // priority
    p[111] = seq;
    p[112] = if terminated { 0x40 } else { 0 };
    p[113..115].copy_from_slice(&universe.to_be_bytes());
    p[115..117].copy_from_slice(&(0x7000 | (11 + slots) as u16).to_be_bytes());
    p[117] = 0x02;
    p[118] = 0xa1;
    p[121..123].copy_from_slice(&1u16.to_be_bytes());
    p[123..125].copy_from_slice(&(slots as u16).to_be_bytes());
    p.extend_from_slice(&data);
    p
}

/// `kludgekit net-test`: send a moving rainbow to the receiver for a few seconds.
pub fn send_test(e131: bool, addr: &str, universe: u16, leds: usize, seconds: u64) -> Result<(), String> {
    let sock = UdpSocket::bind("127.0.0.1:0").or_else(|_| UdpSocket::bind("0.0.0.0:0")).map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut seq = 0u8;
    while start.elapsed() < Duration::from_secs(seconds) {
        let t = start.elapsed().as_secs_f32();
        let pixels: Vec<[u8; 3]> = (0..leds).map(|i| hue((i as f32 / leds as f32 + t * 0.3).fract())).collect();
        let p = if e131 { e131_packet(&pixels, universe, seq, false) } else { ddp_packet(&pixels, seq) };
        sock.send_to(&p, addr).map_err(|e| format!("{}: {}", addr, e))?;
        seq = seq.wrapping_add(1);
        std::thread::sleep(Duration::from_millis(33));
    }
    if e131 {
        let _ = sock.send_to(&e131_packet(&[], universe, seq, true), addr);
    }
    Ok(())
}

fn hue(h: f32) -> [u8; 3] {
    let f = |n: f32| {
        let k = (n + h * 6.0) % 6.0;
        ((1.0 - (k.min(4.0 - k).clamp(0.0, 1.0))) * 255.0) as u8
    };
    [255 - f(5.0), 255 - f(3.0), 255 - f(1.0)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_is_in_physical_order() {
        let order: Vec<&str> = strip_order(crate::protocol::layout()).iter().map(|k| k.id).collect();
        assert_eq!(order.len(), 61);
        assert_eq!(&order[..3], &["Esc", "1", "2"]);
        assert_eq!(order[13], "Backspace");
        assert_eq!(order[14], "Tab");
        assert_eq!(order[28], "Caps");
        assert_eq!(order[41], "LShift");
        assert_eq!(order[53], "LCtrl");
        assert_eq!(&order[56..], &["Space", "RAlt", "Menu", "RCtrl", "Fn"]);
    }

    #[test]
    fn parses_ddp_and_e131() {
        let px = vec![[1, 2, 3], [4, 5, 6]];
        let dp = ddp_packet(&px, 3);
        let (off, data, push) = parse_ddp(&dp).unwrap();
        assert_eq!((off, data, push), (0, &[1u8, 2, 3, 4, 5, 6][..], true));
        let mut tc = ddp_packet(&px, 3);
        tc[0] |= 0x10;
        tc.splice(10..10, [0, 0, 0, 0]); // a timecode
        assert_eq!(parse_ddp(&tc).unwrap().1, &[1u8, 2, 3, 4, 5, 6][..]);
        let mut query = ddp_packet(&px, 0);
        query[0] |= 0x02;
        assert!(parse_ddp(&query).is_none());
        assert!(parse_ddp(&[0x41, 0, 0, 1]).is_none());
        let ep = e131_packet(&px, 7, 0, false);
        let (u, d, end) = parse_e131(&ep).unwrap();
        assert_eq!((u, d, end), (7, &[1u8, 2, 3, 4, 5, 6][..], false));
        assert!(parse_e131(&e131_packet(&[], 1, 0, true)).unwrap().2);
        assert!(parse_e131(&[0u8; 200]).is_none());
        assert!(parse_e131(&e131_packet(&px, 1, 0, false)[..100]).is_none());
    }

    fn wait(r: &Receiver, want: impl Fn(&[[u8; 3]]) -> bool) -> bool {
        for _ in 0..100 {
            if r.latest().map(|p| want(&p)).unwrap_or(false) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn receives_frames_over_udp() {
        let free = || UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (dp, ep) = (free(), free());
        let r = Receiver::start(Config { bind: "127.0.0.1".into(), ddp_port: dp, e131_port: ep, universe: 2, leds: 61 });
        assert!(r.latest().is_none()); // nothing yet: the profile's colours
        let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
        // DDP in two packets: only shown once the second (push) arrives
        let mut first = ddp_packet(&vec![[9, 9, 9]; 30], 0);
        first[0] &= !0x01;
        tx.send_to(&first, ("127.0.0.1", dp)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(r.latest().is_none());
        let mut second = ddp_packet(&vec![[7, 7, 7]; 31], 1);
        second[4..8].copy_from_slice(&90u32.to_be_bytes());
        tx.send_to(&second, ("127.0.0.1", dp)).unwrap();
        assert!(wait(&r, |p| p[0] == [9, 9, 9] && p[29] == [9, 9, 9] && p[30] == [7, 7, 7] && p[60] == [7, 7, 7]));
        // E1.31 on another universe is ignored, on ours it's shown, and "terminated" ends it
        tx.send_to(&e131_packet(&vec![[1, 1, 1]; 61], 1, 0, false), ("127.0.0.1", ep)).unwrap();
        tx.send_to(&e131_packet(&vec![[2, 2, 2]; 61], 2, 0, false), ("127.0.0.1", ep)).unwrap();
        assert!(wait(&r, |p| p[0] == [2, 2, 2]));
        tx.send_to(&e131_packet(&[], 2, 1, true), ("127.0.0.1", ep)).unwrap();
        for _ in 0..100 {
            if r.latest().is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(r.latest().is_none());
        // and the test sender works end to end
        send_test(false, &format!("127.0.0.1:{}", dp), 2, 61, 1).unwrap();
        assert!(r.latest().is_some() || wait(&r, |_| true));
        // dropping frees the ports at once (a settings change rebinds them)
        let cfg = r.config().clone();
        drop(r);
        let again = Receiver::start(cfg);
        assert_eq!(again.threads.len(), 2);
    }
}
