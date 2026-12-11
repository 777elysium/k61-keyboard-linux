//! A small client for OpenRGB's SDK server (default 127.0.0.1:6742), for the OpenRGB lighting
//! mode: the keyboard copies the colours of a device or zone that OpenRGB controls.
//!
//! The protocol: every packet starts with "ORGB", the device index, the packet id and the data
//! size (little-endian u32s). We ask for protocol version 3 (or the server's, if lower), so
//! controller data comes in that version's layout; OpenRGB has no push for colour changes, so the
//! feed asks for the chosen controller's data ~30 times a second.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAGIC: &[u8; 4] = b"ORGB";
const REQUEST_CONTROLLER_COUNT: u32 = 0;
const REQUEST_CONTROLLER_DATA: u32 = 1;
const REQUEST_PROTOCOL_VERSION: u32 = 40;
const SET_CLIENT_NAME: u32 = 50;
const DEVICE_LIST_UPDATED: u32 = 100;
pub const CLIENT_PROTOCOL: u32 = 3;

/// A zone's LED layout: rows of LED indexes within the zone (None = no LED there).
#[derive(Clone, Debug, PartialEq)]
pub struct Matrix {
    pub width: usize,
    pub height: usize,
    pub cells: Vec<Option<usize>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Zone {
    pub name: String,
    pub leds: usize,
    pub matrix: Option<Matrix>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Controller {
    pub name: String,
    pub zones: Vec<Zone>,
    pub colours: Vec<[u8; 3]>,
}

impl Controller {
    /// The colours (and layout) of a zone by name; an empty name is the whole device.
    pub fn zone_colours(&self, zone: &str) -> Option<(Vec<[u8; 3]>, Option<Matrix>)> {
        if zone.is_empty() {
            return Some((self.colours.clone(), None));
        }
        let mut start = 0;
        for z in &self.zones {
            if z.name == zone {
                let end = (start + z.leds).min(self.colours.len());
                return Some((self.colours.get(start..end)?.to_vec(), z.matrix.clone()));
            }
            start += z.leds;
        }
        None
    }
}

#[derive(Debug)]
pub struct Client {
    stream: TcpStream,
    pub protocol: u32,
}

fn packet(dev: u32, id: u32, data: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(16 + data.len());
    p.extend_from_slice(MAGIC);
    for v in [dev, id, data.len() as u32] {
        p.extend_from_slice(&v.to_le_bytes());
    }
    p.extend_from_slice(data);
    p
}

impl Client {
    pub fn connect(host: &str, port: u16, timeout: Duration) -> Result<Client, String> {
        let addr = (host, port).to_socket_addrs().map_err(|e| format!("{}:{}: {}", host, port, e))?
            .next().ok_or_else(|| format!("{}:{}: no address", host, port))?;
        let stream = TcpStream::connect_timeout(&addr, timeout)
            .map_err(|e| format!("can't reach OpenRGB at {}:{} ({}). Is OpenRGB running with its SDK server on?", host, port, e))?;
        stream.set_read_timeout(Some(timeout)).ok();
        stream.set_write_timeout(Some(timeout)).ok();
        let _ = stream.set_nodelay(true);
        let mut c = Client { stream, protocol: 0 };
        c.send(0, SET_CLIENT_NAME, b"KludgeKit\0")?;
        c.send(0, REQUEST_PROTOCOL_VERSION, &CLIENT_PROTOCOL.to_le_bytes())?;
        // Very old servers don't answer the version request: then it's protocol 0.
        c.protocol = match c.reply(REQUEST_PROTOCOL_VERSION) {
            Ok(d) if d.len() >= 4 => u32::from_le_bytes([d[0], d[1], d[2], d[3]]).min(CLIENT_PROTOCOL),
            _ => 0,
        };
        Ok(c)
    }

    fn send(&mut self, dev: u32, id: u32, data: &[u8]) -> Result<(), String> {
        self.stream.write_all(&packet(dev, id, data)).map_err(|e| format!("OpenRGB: {}", e))
    }

    /// The next reply with this packet id (device-list notices in between are skipped).
    fn reply(&mut self, want: u32) -> Result<Vec<u8>, String> {
        loop {
            let mut h = [0u8; 16];
            self.stream.read_exact(&mut h).map_err(|e| format!("OpenRGB: {}", e))?;
            if &h[0..4] != MAGIC {
                return Err("OpenRGB: not an OpenRGB server (bad packet header)".into());
            }
            let id = u32::from_le_bytes([h[8], h[9], h[10], h[11]]);
            let size = u32::from_le_bytes([h[12], h[13], h[14], h[15]]) as usize;
            if size > 16 << 20 {
                return Err("OpenRGB: packet too large".into());
            }
            let mut data = vec![0u8; size];
            self.stream.read_exact(&mut data).map_err(|e| format!("OpenRGB: {}", e))?;
            if id == want {
                return Ok(data);
            }
            if id != DEVICE_LIST_UPDATED {
                continue; // something we didn't ask for: ignore it
            }
        }
    }

    pub fn count(&mut self) -> Result<u32, String> {
        self.send(0, REQUEST_CONTROLLER_COUNT, &[])?;
        let d = self.reply(REQUEST_CONTROLLER_COUNT)?;
        Ok(u32::from_le_bytes(d.get(0..4).ok_or("OpenRGB: short reply")?.try_into().unwrap()))
    }

    pub fn controller(&mut self, index: u32) -> Result<Controller, String> {
        let req = if self.protocol > 0 { self.protocol.to_le_bytes().to_vec() } else { Vec::new() };
        self.send(index, REQUEST_CONTROLLER_DATA, &req)?;
        let d = self.reply(REQUEST_CONTROLLER_DATA)?;
        parse_controller(&d, self.protocol).ok_or_else(|| "OpenRGB: couldn't read the controller's data".into())
    }

    pub fn controllers(&mut self) -> Result<Vec<Controller>, String> {
        let n = self.count()?.min(256);
        (0..n).map(|i| self.controller(i)).collect()
    }
}

/// Reads the little-endian fields of a controller data packet.
struct Reader<'a> {
    d: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = self.d.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn string(&mut self) -> Option<String> {
        let n = self.u16()? as usize;
        let b = self.take(n)?;
        Some(String::from_utf8_lossy(b).trim_end_matches('\0').to_string())
    }
}

pub fn parse_controller(d: &[u8], protocol: u32) -> Option<Controller> {
    let mut r = Reader { d, at: 0 };
    r.u32()?; // data size
    r.u32()?; // device type
    let name = r.string()?;
    if protocol >= 1 {
        r.string()?; // vendor
    }
    for _ in 0..4 {
        r.string()?; // description, version, serial, location
    }
    let modes = r.u16()?;
    r.u32()?; // active mode
    for _ in 0..modes {
        r.string()?;
        r.take(4 * 2)?; // value, flags
        r.take(4 * 2)?; // speed min, max
        if protocol >= 3 {
            r.take(4 * 2)?; // brightness min, max
        }
        r.take(4 * 3)?; // colours min, max, speed
        if protocol >= 3 {
            r.take(4)?; // brightness
        }
        r.take(4 * 2)?; // direction, colour mode
        let n = r.u16()? as usize;
        r.take(4 * n)?;
    }
    let nzones = r.u16()?;
    let mut zones = Vec::new();
    for _ in 0..nzones {
        let zname = r.string()?;
        r.take(4 * 3)?; // type, leds min, leds max
        let leds = r.u32()? as usize;
        let mlen = r.u16()? as usize;
        let matrix = if mlen >= 8 {
            let height = r.u32()? as usize;
            let width = r.u32()? as usize;
            let n = height.checked_mul(width)?;
            if n * 4 + 8 != mlen {
                return None;
            }
            let cells = (0..n).map(|_| r.u32().map(|v| (v != u32::MAX).then_some(v as usize))).collect::<Option<Vec<_>>>()?;
            Some(Matrix { width, height, cells })
        } else {
            r.take(mlen)?;
            None
        };
        if protocol >= 4 {
            let segs = r.u16()?;
            for _ in 0..segs {
                r.string()?;
                r.take(4 * 3)?;
            }
        }
        zones.push(Zone { name: zname, leds, matrix });
    }
    let nleds = r.u16()?;
    for _ in 0..nleds {
        r.string()?;
        r.u32()?;
    }
    let ncolours = r.u16()? as usize;
    let colours = (0..ncolours).map(|_| r.u32().map(|c| [c as u8, (c >> 8) as u8, (c >> 16) as u8])).collect::<Option<Vec<_>>>()?;
    Some(Controller { name, zones, colours })
}

// ---------------------------------------------------------------- the feed

/// Where to copy colours from.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub host: String,
    pub port: u16,
    /// Controller name; empty = the first one.
    pub controller: String,
    /// Zone name; empty = the whole controller.
    pub zone: String,
}

#[derive(Default)]
struct Latest {
    colours: Option<(Vec<[u8; 3]>, Option<Matrix>)>,
    at: Option<Instant>,
}

/// Polls OpenRGB in the background, reconnecting every few seconds while it isn't reachable.
pub struct Feed {
    source: Source,
    latest: Arc<Mutex<Latest>>,
    stop: Arc<AtomicBool>,
}

/// Colours older than this count as lost (OpenRGB closed or the device went away).
const STALE: Duration = Duration::from_millis(1500);

impl Feed {
    pub fn start(source: Source) -> Feed {
        let latest = Arc::new(Mutex::new(Latest::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, l, st) = (source.clone(), latest.clone(), stop.clone());
        std::thread::spawn(move || poll(s, l, st));
        Feed { source, latest, stop }
    }

    pub fn source(&self) -> &Source {
        &self.source
    }

    /// The newest colours, or None if OpenRGB isn't sending any (then the keyboard shows the
    /// profile's own colours).
    pub fn latest(&self) -> Option<(Vec<[u8; 3]>, Option<Matrix>)> {
        let l = self.latest.lock().ok()?;
        l.at.filter(|t| t.elapsed() < STALE)?;
        l.colours.clone()
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn poll(src: Source, latest: Arc<Mutex<Latest>>, stop: Arc<AtomicBool>) {
    let mut reported: Option<String> = None;
    while !stop.load(Ordering::SeqCst) {
        let r = (|| -> Result<(), String> {
            let mut c = Client::connect(&src.host, src.port, Duration::from_millis(800))?;
            // find the controller by name (indexes change when devices come and go)
            let n = c.count()?;
            let mut index = None;
            for i in 0..n {
                if src.controller.is_empty() || c.controller(i)?.name == src.controller {
                    index = Some(i);
                    break;
                }
            }
            let i = index.ok_or_else(|| format!("OpenRGB has no device called \u{201c}{}\u{201d}", src.controller))?;
            eprintln!("OpenRGB: copying {}{} from {}:{}",
                      if src.controller.is_empty() { "the first device" } else { &src.controller },
                      if src.zone.is_empty() { String::new() } else { format!(" / {}", src.zone) }, src.host, src.port);
            reported = None;
            while !stop.load(Ordering::SeqCst) {
                let t = Instant::now();
                let ctl = c.controller(i)?;
                if !src.controller.is_empty() && ctl.name != src.controller {
                    return Err("OpenRGB's device list changed".into());
                }
                let z = ctl.zone_colours(&src.zone).ok_or_else(|| format!("{} has no zone called \u{201c}{}\u{201d}", ctl.name, src.zone))?;
                if let Ok(mut l) = latest.lock() {
                    l.colours = Some(z);
                    l.at = Some(Instant::now());
                }
                std::thread::sleep(Duration::from_millis(33).saturating_sub(t.elapsed()));
            }
            Ok(())
        })();
        if let Err(e) = r {
            if reported.as_ref() != Some(&e) {
                eprintln!("OpenRGB: {}; showing the profile's colours, retrying every 3 seconds", e);
                reported = Some(e);
            }
            if let Ok(mut l) = latest.lock() {
                l.at = None;
            }
            for _ in 0..60 {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

/// Devices and zone names, for picking a source in the app.
pub fn list(host: &str, port: u16) -> Result<Vec<Controller>, String> {
    Client::connect(host, port, Duration::from_millis(1500))?.controllers()
}

#[cfg(test)]
pub mod fake {
    //! A tiny OpenRGB server for tests, speaking protocol 3.
    use super::*;
    use std::net::TcpListener;

    fn s(v: &mut Vec<u8>, t: &str) {
        v.extend_from_slice(&((t.len() + 1) as u16).to_le_bytes());
        v.extend_from_slice(t.as_bytes());
        v.push(0);
    }

    pub fn controller_data(c: &Controller) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&0u32.to_le_bytes()); // size, filled below
        v.extend_from_slice(&5u32.to_le_bytes()); // type: keyboard
        for t in [c.name.as_str(), "Vendor", "Description", "1.0", "SERIAL", "HID: /dev/x"] {
            s(&mut v, t);
        }
        v.extend_from_slice(&1u16.to_le_bytes()); // one mode
        v.extend_from_slice(&0u32.to_le_bytes()); // active
        s(&mut v, "Direct");
        // value, flags, speed min/max, brightness min/max, colours min/max, speed, brightness,
        // direction, colour mode
        for _ in 0..12 {
            v.extend_from_slice(&0u32.to_le_bytes());
        }
        v.extend_from_slice(&1u16.to_le_bytes()); // one mode colour
        v.extend_from_slice(&0x00ff00ffu32.to_le_bytes());
        v.extend_from_slice(&(c.zones.len() as u16).to_le_bytes());
        for z in &c.zones {
            s(&mut v, &z.name);
            for x in [1u32, z.leds as u32, z.leds as u32, z.leds as u32] {
                v.extend_from_slice(&x.to_le_bytes());
            }
            match &z.matrix {
                Some(m) => {
                    v.extend_from_slice(&((8 + 4 * m.cells.len()) as u16).to_le_bytes());
                    v.extend_from_slice(&(m.height as u32).to_le_bytes());
                    v.extend_from_slice(&(m.width as u32).to_le_bytes());
                    for c in &m.cells {
                        v.extend_from_slice(&c.map(|i| i as u32).unwrap_or(u32::MAX).to_le_bytes());
                    }
                }
                None => v.extend_from_slice(&0u16.to_le_bytes()),
            }
        }
        v.extend_from_slice(&(c.colours.len() as u16).to_le_bytes());
        for i in 0..c.colours.len() {
            s(&mut v, &format!("Key {}", i));
            v.extend_from_slice(&(i as u32).to_le_bytes());
        }
        v.extend_from_slice(&(c.colours.len() as u16).to_le_bytes());
        for c in &c.colours {
            v.extend_from_slice(&(c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16).to_le_bytes());
        }
        let n = v.len() as u32;
        v[0..4].copy_from_slice(&n.to_le_bytes());
        v
    }

    /// Serve these controllers (their colours read fresh for every request) on a free port.
    pub fn serve(controllers: Arc<Mutex<Vec<Controller>>>) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for conn in l.incoming().flatten() {
                let ctl = controllers.clone();
                std::thread::spawn(move || {
                    let mut c = conn;
                    loop {
                        let mut h = [0u8; 16];
                        if c.read_exact(&mut h).is_err() {
                            return;
                        }
                        let dev = u32::from_le_bytes(h[4..8].try_into().unwrap());
                        let id = u32::from_le_bytes(h[8..12].try_into().unwrap());
                        let size = u32::from_le_bytes(h[12..16].try_into().unwrap()) as usize;
                        let mut d = vec![0u8; size];
                        if c.read_exact(&mut d).is_err() {
                            return;
                        }
                        let reply = match id {
                            REQUEST_PROTOCOL_VERSION => Some(4u32.to_le_bytes().to_vec()), // a newer server
                            REQUEST_CONTROLLER_COUNT => Some((ctl.lock().unwrap().len() as u32).to_le_bytes().to_vec()),
                            REQUEST_CONTROLLER_DATA => {
                                assert_eq!(d, 3u32.to_le_bytes(), "the client asks for protocol 3");
                                ctl.lock().unwrap().get(dev as usize).map(controller_data)
                            }
                            _ => None,
                        };
                        if let Some(r) = reply {
                            // a device-list notice first, which the client must skip
                            if id == REQUEST_CONTROLLER_DATA {
                                let _ = c.write_all(&packet(0, DEVICE_LIST_UPDATED, &[]));
                            }
                            if c.write_all(&packet(dev, id, &r)).is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });
        port
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn devices() -> Vec<Controller> {
        vec![
            Controller { name: "Mouse".into(), zones: vec![Zone { name: "Logo".into(), leds: 1, matrix: None }], colours: vec![[1, 2, 3]] },
            Controller {
                name: "LED Strip".into(),
                zones: vec![
                    Zone { name: "Front".into(), leds: 2, matrix: None },
                    Zone { name: "Grid".into(), leds: 3, matrix: Some(Matrix { width: 2, height: 2, cells: vec![Some(0), Some(1), None, Some(2)] }) },
                ],
                colours: vec![[255, 0, 0], [0, 255, 0], [0, 0, 255], [9, 9, 9], [255, 255, 255]],
            },
        ]
    }

    #[test]
    fn reads_controllers_and_zones() {
        let port = fake::serve(Arc::new(Mutex::new(devices())));
        let list = list("127.0.0.1", port).unwrap();
        assert_eq!(list, devices());
        let strip = &list[1];
        assert_eq!(strip.zone_colours("Front").unwrap().0, vec![[255, 0, 0], [0, 255, 0]]);
        let (grid, m) = strip.zone_colours("Grid").unwrap();
        assert_eq!(grid, vec![[0, 0, 255], [9, 9, 9], [255, 255, 255]]);
        assert_eq!(m.unwrap().cells[2], None);
        assert_eq!(strip.zone_colours("").unwrap().0.len(), 5);
        assert!(strip.zone_colours("Nope").is_none());
    }

    #[test]
    fn rejects_truncated_data() {
        let d = fake::controller_data(&devices()[1]);
        for cut in [0, 10, d.len() / 2, d.len() - 1] {
            assert!(parse_controller(&d[..cut], 3).is_none());
        }
        assert!(parse_controller(&d, 3).is_some());
    }

    #[test]
    fn the_feed_follows_colours_and_falls_back_when_openrgb_goes_away() {
        let devs = Arc::new(Mutex::new(devices()));
        let port = fake::serve(devs.clone());
        let feed = Feed::start(Source { host: "127.0.0.1".into(), port, controller: "LED Strip".into(), zone: "Front".into() });
        let wait_for = |want: [u8; 3]| {
            for _ in 0..100 {
                if feed.latest().map(|(c, _)| c[0] == want).unwrap_or(false) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        };
        assert!(wait_for([255, 0, 0]));
        devs.lock().unwrap()[1].colours[0] = [7, 7, 7]; // OpenRGB changes the colour
        assert!(wait_for([7, 7, 7]));
        // nothing listening: no colours (the keyboard keeps the profile's)
        let gone = Feed::start(Source { host: "127.0.0.1".into(), port: 1, controller: String::new(), zone: String::new() });
        std::thread::sleep(Duration::from_millis(300));
        assert!(gone.latest().is_none());
        assert!(Client::connect("127.0.0.1", 1, Duration::from_millis(300)).unwrap_err().contains("Is OpenRGB running"));
    }
}
