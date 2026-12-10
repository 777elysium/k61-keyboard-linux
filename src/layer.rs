//! Top-row layer indicator. Fn + Left Ctrl swaps the RK61's top row between 1–0 and F1–F12
//! inside the keyboard and sends nothing about it to the computer. What we *can* see is what the
//! top row sends, so the indicator shows the layer of the last top-row keypress. (Holding Fn also
//! turns 1 into F1, so an Fn+number press can briefly show the other layer.)

use std::sync::mpsc::Sender;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TopRow {
    Numbers,
    FKeys,
}

impl TopRow {
    pub fn label(&self) -> &'static str {
        match self {
            TopRow::Numbers => "1\u{2013}0",
            TopRow::FKeys => "F1\u{2013}F12",
        }
    }
}

/// Look at one 8-byte keyboard report (modifiers, reserved, six key codes).
pub fn classify(report: &[u8]) -> Option<TopRow> {
    if report.len() < 8 {
        return None;
    }
    for &code in &report[2..8] {
        match code {
            0x1E..=0x27 | 0x2D | 0x2E => return Some(TopRow::Numbers), // 1–0, -, =
            0x3A..=0x45 => return Some(TopRow::FKeys),                  // F1–F12
            _ => {}
        }
    }
    None
}

fn state_file() -> std::path::PathBuf {
    crate::store::config_dir().join("top-row.txt")
}

/// The last layer seen (remembered between runs).
pub fn last_known() -> Option<TopRow> {
    match std::fs::read_to_string(state_file()).ok()?.trim() {
        "fkeys" => Some(TopRow::FKeys),
        "numbers" => Some(TopRow::Numbers),
        _ => None,
    }
}

fn remember(t: TopRow) {
    let _ = std::fs::create_dir_all(crate::store::config_dir());
    let _ = std::fs::write(state_file(), if t == TopRow::FKeys { "fkeys" } else { "numbers" });
}

/// Whether this platform can watch the keyboard's key reports.
pub const SUPPORTED: bool = cfg!(not(windows));

/// Watches the keyboard's key reports and sends the layer whenever it changes.
/// `notify` is called after each change (the window uses it to repaint).
#[cfg(not(windows))]
pub fn watch(tx: Sender<TopRow>, notify: impl Fn() + Send + 'static) {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    use std::time::Instant;
    std::thread::spawn(move || {
        let mut last = last_known();
        let mut files: Vec<std::fs::File> = Vec::new();
        let mut scanned = Instant::now() - Duration::from_secs(60);
        loop {
            if files.is_empty() || scanned.elapsed() > Duration::from_secs(30) {
                // (re)open, in case the keyboard was unplugged; node numbers can change
                files = crate::device::find().into_iter().filter_map(|i| {
                    std::fs::OpenOptions::new().read(true).custom_flags(0o4000 /* O_NONBLOCK */).open(&i.node).ok()
                }).collect();
                scanned = Instant::now();
            }
            let mut buf = [0u8; 64];
            for f in files.iter_mut() {
                while let Ok(n) = f.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if let Some(t) = classify(&buf[..n]) {
                        if last != Some(t) {
                            last = Some(t);
                            remember(t);
                            if tx.send(t).is_err() {
                                return;
                            }
                            notify();
                        }
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    });
}

#[cfg(windows)]
pub fn watch(_tx: Sender<TopRow>, _notify: impl Fn() + Send + 'static) {
    // Windows doesn't let apps read a keyboard's raw reports, so there's no indicator there yet.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_reports_from_a_real_rk61() {
        // Captured from the RK61: "1" before Fn+LCtrl, then the same key after it.
        assert_eq!(classify(&[0, 0, 0x1e, 0, 0, 0, 0, 0]), Some(TopRow::Numbers));
        assert_eq!(classify(&[0, 0, 0x3a, 0, 0, 0, 0, 0]), Some(TopRow::FKeys));
        assert_eq!(classify(&[0, 0, 0, 0, 0, 0, 0, 0]), None); // key released
        assert_eq!(classify(&[0, 0, 0x04, 0, 0, 0, 0, 0]), None); // "A" says nothing
    }
}
