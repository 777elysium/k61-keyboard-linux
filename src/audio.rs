//! What the computer is playing, as spectrum levels for the audio meter effect (effects.rs).
//!
//! Records the default output's monitor (whatever is playing on onboard, USB or virtual outputs)
//! through PipeWire's PulseAudio server with `parec`, or `pw-record` where parec isn't installed,
//! as 44.1 kHz mono 16-bit samples on a pipe. No audio library is linked in. When the default
//! output changes the recording is restarted on the new one.
//!
//! Levels are 0.0 whenever there's nothing to measure: silence, a suspended output, or no
//! recorder at all (then it tries again every few seconds).

use std::collections::VecDeque;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const RATE: u32 = 44_100;
const WINDOW: usize = 1024;
/// No samples for this long counts as silence (a suspended output sends nothing).
const STALE: Duration = Duration::from_millis(250);

/// Ways to record the default output's monitor, tried in order.
pub fn recorders() -> Vec<Vec<String>> {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut out = Vec::new();
    if let Ok(cmd) = std::env::var("KLUDGEKIT_AUDIO_CMD") {
        out.push(v(&["sh", "-c", &cmd])); // raw s16le mono 44100 on stdout
    }
    out.push(v(&["parec", "--device=@DEFAULT_MONITOR@", "--format=s16le", "--rate=44100", "--channels=1",
                 "--latency-msec=20", "--raw", "--client-name=KludgeKit", "--stream-name=Audio meter"]));
    out.push(v(&["pw-record", "-P", "stream.capture.sink=true", "--rate", "44100", "--channels", "1",
                 "--format", "s16", "--raw", "-"]));
    out
}

#[derive(Default)]
struct Shared {
    samples: VecDeque<f32>,
    last: Option<Instant>,
}

/// Records in the background; `levels` turns the latest samples into band levels.
pub struct Meter {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    analyser: Analyser,
}

impl Meter {
    pub fn start(bands: usize) -> Meter {
        Meter::start_with(recorders(), bands)
    }

    pub fn start_with(recorders: Vec<Vec<String>>, bands: usize) -> Meter {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, st) = (shared.clone(), stop.clone());
        std::thread::spawn(move || supervise(recorders, s, st));
        Meter { shared, stop, analyser: Analyser::new(bands) }
    }

    /// Band levels (0..1, low to high frequencies) for now.
    pub fn levels(&mut self, now: Instant) -> Vec<f32> {
        let window: Option<Vec<f32>> = self.shared.lock().ok().and_then(|s| {
            let fresh = s.last.map(|t| now.saturating_duration_since(t) < STALE).unwrap_or(false);
            (fresh && s.samples.len() >= WINDOW).then(|| s.samples.iter().skip(s.samples.len() - WINDOW).copied().collect())
        });
        self.analyser.levels(window.as_deref())
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn default_sink() -> Option<String> {
    let out = Command::new("pactl").arg("get-default-sink").stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Keep a recorder running until stopped: start the first that works, restart it if it ends or
/// the default output changes.
fn supervise(recorders: Vec<Vec<String>>, shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>) {
    let mut reported = false;
    while !stop.load(Ordering::SeqCst) {
        let mut ran = false;
        for cmd in &recorders {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let Ok(mut child) = Command::new(&cmd[0]).args(&cmd[1..]).stdout(Stdio::piped()).stderr(Stdio::null())
                .stdin(Stdio::null()).spawn() else { continue };
            let started = Instant::now();
            let got = run(&mut child, &shared, &stop, cmd[0] == "parec");
            let _ = child.kill();
            let _ = child.wait();
            if got {
                ran = true;
                reported = false;
                eprintln!("audio meter: recording with {} stopped; starting again", cmd[0]);
                break; // it worked: restart from the top (the same recorder, normally)
            }
            if started.elapsed() > Duration::from_secs(2) {
                ran = true; // it ran (silently) a while: retry it rather than fall through
                break;
            }
        }
        if !ran && !reported {
            eprintln!("audio meter: can't record what's playing (needs parec or pw-record); trying again every 5 seconds");
            reported = true;
        }
        let wait = if ran { 200 } else { 5000 };
        let until = Instant::now() + Duration::from_millis(wait);
        while Instant::now() < until && !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Read samples until the recorder ends, we're stopped, or (parec) the default output changes.
/// True if any samples arrived.
fn run(child: &mut Child, shared: &Arc<Mutex<Shared>>, stop: &Arc<AtomicBool>, follow_default: bool) -> bool {
    let Some(mut out) = child.stdout.take() else { return false };
    let ended = Arc::new(AtomicBool::new(false));
    let got = Arc::new(AtomicBool::new(false));
    let (s, e, g) = (shared.clone(), ended.clone(), got.clone());
    let reader = std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut odd: Option<u8> = None;
        loop {
            let n = match out.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            let mut bytes: Vec<u8> = odd.take().into_iter().collect();
            bytes.extend_from_slice(&buf[..n]);
            if bytes.len() % 2 == 1 {
                odd = bytes.pop();
            }
            if let Ok(mut sh) = s.lock() {
                for pair in bytes.chunks_exact(2) {
                    sh.samples.push_back(i16::from_le_bytes([pair[0], pair[1]]) as f32 / 32768.0);
                }
                while sh.samples.len() > WINDOW * 4 {
                    sh.samples.pop_front();
                }
                sh.last = Some(Instant::now());
            }
            g.store(true, Ordering::SeqCst);
        }
        e.store(true, Ordering::SeqCst);
    });
    let sink = if follow_default { default_sink() } else { None };
    let mut checked = Instant::now();
    while !ended.load(Ordering::SeqCst) && !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(50));
        if sink.is_some() && checked.elapsed() > Duration::from_secs(3) {
            checked = Instant::now();
            if default_sink().is_some_and(|now| Some(&now) != sink.as_ref()) {
                eprintln!("audio meter: the default output changed; following it");
                break;
            }
        }
    }
    let _ = child.kill(); // ends the reader
    let _ = reader.join();
    got.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------- analysis

/// Turns windows of samples into smoothed band levels with automatic gain, so quiet and loud
/// outputs both fill the meter.
pub struct Analyser {
    bands: usize,
    shown: Vec<f32>,
    /// Loudest recent band level, dB; decays so the meter adapts to the volume.
    peak_db: f32,
}

/// Below this (dB, full-scale sine ≈ +48) counts as silence.
const SILENT_DB: f32 = -10.0;
const RANGE_DB: f32 = 42.0;

impl Analyser {
    pub fn new(bands: usize) -> Analyser {
        Analyser { bands: bands.max(1), shown: vec![0.0; bands.max(1)], peak_db: SILENT_DB + RANGE_DB / 2.0 }
    }

    /// Band edges in Hz: logarithmic from 50 Hz to 12 kHz.
    fn edges(&self) -> Vec<f32> {
        let (lo, hi) = (50f32, 12_000f32);
        (0..=self.bands).map(|i| lo * (hi / lo).powf(i as f32 / self.bands as f32)).collect()
    }

    pub fn levels(&mut self, window: Option<&[f32]>) -> Vec<f32> {
        let raw: Vec<f32> = match window {
            Some(w) if w.len() >= 2 => {
                let n = w.len().next_power_of_two() / if w.len().is_power_of_two() { 1 } else { 2 };
                let mags = spectrum(&w[w.len() - n..]);
                let hz_per_bin = RATE as f32 / n as f32;
                let edges = self.edges();
                let db: Vec<f32> = edges.windows(2).map(|e| {
                    let (a, b) = (((e[0] / hz_per_bin) as usize).max(1), ((e[1] / hz_per_bin).ceil() as usize).min(mags.len()));
                    let m = mags[a.min(mags.len() - 1)..b.max(a + 1).min(mags.len())].iter().copied().fold(0.0, f32::max);
                    20.0 * (m + 1e-9).log10()
                }).collect();
                let loudest = db.iter().copied().fold(f32::MIN, f32::max);
                self.peak_db = loudest.max(self.peak_db - 0.25).max(SILENT_DB + RANGE_DB / 2.0);
                db.iter().map(|d| if *d < SILENT_DB { 0.0 } else { ((d - (self.peak_db - RANGE_DB)) / RANGE_DB).clamp(0.0, 1.0) }).collect()
            }
            _ => vec![0.0; self.bands],
        };
        for (s, r) in self.shown.iter_mut().zip(raw) {
            *s = if r > *s { r } else { (*s * 0.82).max(r) }; // jump up, fall smoothly
            if *s < 0.01 {
                *s = 0.0;
            }
        }
        self.shown.clone()
    }
}

/// Magnitudes of the first half of the spectrum of a Hann-windowed block (length a power of two).
pub fn spectrum(samples: &[f32]) -> Vec<f32> {
    let n = samples.len();
    let mut re: Vec<f32> = samples.iter().enumerate()
        .map(|(i, s)| s * (0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (n - 1).max(1) as f32).cos()))
        .collect();
    let mut im = vec![0.0f32; n];
    // bit-reversal permutation, then butterflies
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f32::consts::PI / len as f32;
        for start in (0..n).step_by(len) {
            for k in 0..len / 2 {
                let (wr, wi) = ((ang * k as f32).cos(), (ang * k as f32).sin());
                let (a, b) = (start + k, start + k + len / 2);
                let (tr, ti) = (re[b] * wr - im[b] * wi, re[b] * wi + im[b] * wr);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        len <<= 1;
    }
    (0..n / 2).map(|i| (re[i] * re[i] + im[i] * im[i]).sqrt()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, amp: f32) -> Vec<f32> {
        (0..WINDOW).map(|i| amp * (2.0 * std::f32::consts::PI * hz * i as f32 / RATE as f32).sin()).collect()
    }

    #[test]
    fn the_fft_finds_a_tone() {
        let m = spectrum(&sine(1000.0, 0.5));
        let peak = m.iter().enumerate().fold((0, 0.0), |b, (i, v)| if *v > b.1 { (i, *v) } else { b }).0;
        let hz = peak as f32 * RATE as f32 / WINDOW as f32;
        assert!((hz - 1000.0).abs() < 50.0, "{}", hz);
    }

    #[test]
    fn low_tones_light_low_bands_and_silence_lights_nothing() {
        let mut a = Analyser::new(14);
        assert!(a.levels(None).iter().all(|l| *l == 0.0)); // no recorder: 0.0
        assert!(a.levels(Some(&[0.0; WINDOW])).iter().all(|l| *l == 0.0)); // digital silence
        assert!(a.levels(Some(&sine(100.0, 0.0001))).iter().all(|l| *l == 0.0)); // below the noise floor
        let bass = Analyser::new(14).levels(Some(&sine(80.0, 0.3)));
        let treble = Analyser::new(14).levels(Some(&sine(8000.0, 0.3)));
        let top = |v: &[f32]| v.iter().enumerate().fold((0, 0.0), |b, (i, x)| if *x > b.1 { (i, *x) } else { b }).0;
        assert!(top(&bass) <= 2 && top(&treble) >= 11, "{:?} {:?}", bass, treble);
        // quiet and loud music both fill the meter (automatic gain)
        let quiet = Analyser::new(14).levels(Some(&sine(440.0, 0.02)));
        assert!(quiet.iter().copied().fold(0.0, f32::max) > 0.8);
    }

    #[test]
    fn levels_fall_smoothly_when_it_goes_quiet() {
        let mut a = Analyser::new(8);
        let loud = a.levels(Some(&sine(200.0, 0.5)));
        let next = a.levels(None);
        let i = loud.iter().enumerate().fold((0, 0.0), |b, (i, x)| if *x > b.1 { (i, *x) } else { b }).0;
        assert!(next[i] > 0.5 && next[i] < loud[i]);
        for _ in 0..60 {
            a.levels(None);
        }
        assert!(a.levels(None).iter().all(|l| *l == 0.0));
    }

    #[test]
    fn records_from_a_command_and_stops() {
        // a fake recorder: a 440 Hz tone, then it keeps the pipe open
        let tone: Vec<u8> = (0..RATE as usize / 2).flat_map(|i| {
            (((2.0 * std::f32::consts::PI * 440.0 * i as f32 / RATE as f32).sin() * 12000.0) as i16).to_le_bytes()
        }).collect();
        let dir = std::env::temp_dir().join(format!("kk-audio-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("tone.raw");
        std::fs::write(&f, &tone).unwrap();
        let cmd = format!("cat '{}'; exec sleep 30", f.display());
        let mut m = Meter::start_with(vec![vec!["sh".into(), "-c".into(), cmd]], 14);
        let mut lit = false;
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(25));
            if m.levels(Instant::now()).iter().any(|l| *l > 0.5) {
                lit = true;
                break;
            }
        }
        assert!(lit, "no levels from the recorder");
        // samples stop arriving: it counts as silence, and the meter falls to 0
        std::thread::sleep(STALE + Duration::from_millis(50));
        let mut last = Vec::new();
        for _ in 0..80 {
            last = m.levels(Instant::now());
        }
        assert!(last.iter().all(|l| *l == 0.0));
        drop(m); // kills the recorder
        let _ = std::fs::remove_dir_all(&dir);
        // no recorder at all: zeros, no panic
        let mut none = Meter::start_with(vec![vec!["/nonexistent/recorder".into()]], 4);
        assert_eq!(none.levels(Instant::now()), vec![0.0; 4]);
    }
}
