//! Reading the keyboard's own key reports (hidraw) in a way that survives unplugging, replugging
//! and sleep/wake. Used by macros, idle dimming and the top-row indicator.
//!
//! A node is reopened when a read fails (unplugged, or the handle went stale over a suspend), and
//! the list of nodes is checked every few seconds so a keyboard that comes back under a different
//! /dev/hidrawN is picked up. Reads never block.

use std::io::{ErrorKind, Read};
use std::time::{Duration, Instant};

/// Where the nodes come from: the real hidraw devices, or a fake in tests.
pub trait Source {
    fn nodes(&self) -> Vec<String>;
    fn open(&self, node: &str) -> std::io::Result<Box<dyn Read + Send>>;
}

/// The keyboards KludgeKit can write to, opened read-only and non-blocking.
pub struct Hidraw;

impl Source for Hidraw {
    fn nodes(&self) -> Vec<String> {
        crate::device::find().into_iter().map(|i| i.node).collect()
    }

    #[cfg(not(windows))]
    fn open(&self, node: &str) -> std::io::Result<Box<dyn Read + Send>> {
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new().read(true).custom_flags(0o4000 /* O_NONBLOCK */).open(node)?;
        Ok(Box::new(f))
    }

    #[cfg(windows)]
    fn open(&self, _node: &str) -> std::io::Result<Box<dyn Read + Send>> {
        Err(std::io::Error::new(ErrorKind::Unsupported, "no raw keyboard reports on Windows"))
    }
}

pub struct Watch<S: Source> {
    source: S,
    open: Vec<(String, Box<dyn Read + Send>)>,
    known: Vec<String>,
    checked: Instant,
    every: Duration,
    /// A read failed: look again on the next poll.
    force: bool,
}

/// What a poll saw, besides the reports themselves.
#[derive(Debug, Default, PartialEq)]
pub struct Polled {
    /// The set of open nodes changed (plugged, unplugged or re-enumerated).
    pub reopened: bool,
}

impl<S: Source> Watch<S> {
    /// `every`: how often to look for a changed set of nodes (a few seconds is plenty).
    pub fn new(source: S, every: Duration) -> Self {
        Watch { source, open: Vec::new(), known: Vec::new(), checked: Instant::now() - every - Duration::from_secs(1), every, force: true }
    }

    pub fn nodes(&self) -> Vec<&str> {
        self.open.iter().map(|(n, _)| n.as_str()).collect()
    }

    fn rescan(&mut self) -> bool {
        self.checked = Instant::now();
        self.force = false;
        let now = self.source.nodes();
        let open_names: Vec<String> = self.open.iter().map(|(n, _)| n.clone()).collect();
        if now == self.known && open_names == now {
            return false;
        }
        self.known = now.clone();
        self.open = now.into_iter().filter_map(|n| self.source.open(&n).ok().map(|f| (n, f))).collect();
        true
    }

    /// Read every waiting report, calling `on_report(node, bytes)` for each.
    pub fn poll(&mut self, mut on_report: impl FnMut(&str, &[u8])) -> Polled {
        let mut polled = Polled::default();
        let since = self.checked.elapsed();
        // Missing a keyboard (none yet, or one wouldn't open): look once a second, not every poll.
        let missing = (self.known.is_empty() || self.open.len() < self.known.len()) && since >= Duration::from_secs(1);
        if self.force || since >= self.every || missing {
            polled.reopened |= self.rescan();
        }
        let mut dead = Vec::new();
        let mut buf = [0u8; 64];
        for (i, (node, f)) in self.open.iter_mut().enumerate() {
            loop {
                match f.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => on_report(node, &buf[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::Interrupted => break,
                    Err(_) => {
                        dead.push(i); // unplugged, or stale after a suspend
                        break;
                    }
                }
            }
        }
        if !dead.is_empty() {
            for i in dead.into_iter().rev() {
                self.open.remove(i);
            }
            self.known.clear();
            self.force = true; // reopen on the next poll
            polled.reopened = true;
        }
        polled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, VecDeque};
    use std::sync::{Arc, Mutex};

    type Script = VecDeque<Result<Vec<u8>, ErrorKind>>;

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<(Vec<String>, HashMap<String, Script>, usize)>>); // nodes, queued reads, opens

    struct FakeReader {
        node: String,
        state: Fake,
    }

    impl Read for FakeReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let mut st = self.state.0.lock().unwrap();
            match st.1.get_mut(&self.node).and_then(|q| q.pop_front()) {
                Some(Ok(b)) => {
                    buf[..b.len()].copy_from_slice(&b);
                    Ok(b.len())
                }
                Some(Err(k)) => Err(std::io::Error::new(k, "fake")),
                None => Err(std::io::Error::new(ErrorKind::WouldBlock, "empty")),
            }
        }
    }

    impl Source for Fake {
        fn nodes(&self) -> Vec<String> {
            self.0.lock().unwrap().0.clone()
        }
        fn open(&self, node: &str) -> std::io::Result<Box<dyn Read + Send>> {
            let mut st = self.0.lock().unwrap();
            if !st.0.iter().any(|n| n == node) {
                return Err(std::io::Error::new(ErrorKind::NotFound, "gone"));
            }
            st.2 += 1;
            Ok(Box::new(FakeReader { node: node.to_string(), state: self.clone() }))
        }
    }

    impl Fake {
        fn set_nodes(&self, n: &[&str]) {
            self.0.lock().unwrap().0 = n.iter().map(|s| s.to_string()).collect();
        }
        fn push(&self, node: &str, r: Result<Vec<u8>, ErrorKind>) {
            self.0.lock().unwrap().1.entry(node.to_string()).or_default().push_back(r);
        }
        fn opens(&self) -> usize {
            self.0.lock().unwrap().2
        }
    }

    fn collect<S: Source>(w: &mut Watch<S>) -> (Vec<(String, Vec<u8>)>, Polled) {
        let mut got = Vec::new();
        let p = w.poll(|n, b| got.push((n.to_string(), b.to_vec())));
        (got, p)
    }

    #[test]
    fn unplug_and_replug_under_a_new_node_number() {
        let fake = Fake::default();
        fake.set_nodes(&["/dev/hidraw3"]);
        let mut w = Watch::new(fake.clone(), Duration::from_secs(3600)); // only errors/empty trigger a look
        fake.push("/dev/hidraw3", Ok(vec![0, 0, 0x69, 0, 0, 0, 0, 0]));
        let (got, p) = collect(&mut w);
        assert!(p.reopened);
        assert_eq!(got, vec![("/dev/hidraw3".to_string(), vec![0, 0, 0x69, 0, 0, 0, 0, 0])]);

        // Unplugged: the next read fails with ENODEV-like error and the node vanishes.
        fake.push("/dev/hidraw3", Err(ErrorKind::Other));
        fake.set_nodes(&[]);
        let (got, p) = collect(&mut w);
        assert!(got.is_empty() && p.reopened);
        assert!(w.nodes().is_empty());

        // Back, as hidraw5: picked up without waiting for the hourly check.
        fake.set_nodes(&["/dev/hidraw5"]);
        fake.push("/dev/hidraw5", Ok(vec![0, 0, 0x04, 0, 0, 0, 0, 0]));
        std::thread::sleep(Duration::from_millis(1100)); // empty set: looks again after at most 1 s
        let (got, p) = collect(&mut w);
        assert!(p.reopened);
        assert_eq!(got.len(), 1);
        assert_eq!(w.nodes(), vec!["/dev/hidraw5"]);
    }

    #[test]
    fn a_handle_gone_stale_over_suspend_is_reopened_on_the_same_node() {
        let fake = Fake::default();
        fake.set_nodes(&["/dev/hidraw2", "/dev/hidraw3"]);
        let mut w = Watch::new(fake.clone(), Duration::from_secs(3600));
        collect(&mut w);
        assert_eq!(fake.opens(), 2);
        fake.push("/dev/hidraw3", Err(ErrorKind::BrokenPipe)); // resumed: old handle errors
        let (_, p) = collect(&mut w);
        assert!(p.reopened);
        assert_eq!(w.nodes(), vec!["/dev/hidraw2"]);
        fake.push("/dev/hidraw3", Ok(vec![1, 2, 3]));
        let (got, p) = collect(&mut w); // fewer open than known: reopens right away
        assert!(p.reopened);
        assert_eq!(fake.opens(), 4);
        assert_eq!(got, vec![("/dev/hidraw3".to_string(), vec![1, 2, 3])]);
    }

    #[test]
    fn would_block_and_interrupted_are_not_disconnects() {
        let fake = Fake::default();
        fake.set_nodes(&["/dev/hidraw1"]);
        let mut w = Watch::new(fake.clone(), Duration::from_secs(3600));
        collect(&mut w);
        fake.push("/dev/hidraw1", Err(ErrorKind::Interrupted));
        let (_, p) = collect(&mut w);
        assert!(!p.reopened);
        assert_eq!(fake.opens(), 1);
    }
}
