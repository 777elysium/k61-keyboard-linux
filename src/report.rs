//! `kludgekit report`: everything someone needs to add or debug an RK keyboard, as plain text to
//! paste into an issue. Strictly read-only: it reads device listings in /sys and checks file
//! permissions, but never opens a keyboard and never sends anything to one.

use crate::family::{self, Family};
use crate::models;
use std::fmt::Write;

pub fn build() -> String {
    let mut o = String::new();
    let _ = writeln!(o, "KludgeKit report (version {})", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(o, "Nothing was sent to any device to make this report.\n");
    system(&mut o);
    layouts(&mut o);
    devices(&mut o);
    o
}

fn system(o: &mut String) {
    let _ = writeln!(o, "## System");
    #[cfg(not(windows))]
    {
        let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        let distro = read("/etc/os-release").lines().find_map(|l| l.strip_prefix("PRETTY_NAME="))
            .map(|s| s.trim_matches('"').to_string()).unwrap_or_else(|| "unknown".into());
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| "-".into());
        let _ = writeln!(o, "- OS: {} (kernel {})", distro, read("/proc/sys/kernel/osrelease").trim());
        let _ = writeln!(o, "- Desktop: {} ({})", env("XDG_CURRENT_DESKTOP"), env("XDG_SESSION_TYPE"));
        let rule = if crate::perm::rule_installed() { "installed" } else { "not installed" };
        let _ = writeln!(o, "- udev rule (60-kludgekit.rules): {}", rule);
        let old: Vec<&str> = ["/etc/udev/rules.d/60-rk61.rules", "/etc/udev/rules.d/99-rk61.rules"]
            .into_iter().filter(|p| std::path::Path::new(p).exists()).collect();
        if !old.is_empty() {
            let _ = writeln!(o, "- older rules still present: {}", old.join(", "));
        }
        let _ = writeln!(o, "- macros (/dev/uinput): {}", sys::access_text("/dev/uinput"));
        let _ = writeln!(o, "- helper running: {}", if crate::service::is_running() { "yes" } else { "no" });
    }
    #[cfg(windows)]
    let _ = writeln!(o, "- Windows");
    o.push('\n');
}

fn layouts(o: &mut String) {
    let _ = writeln!(o, "## Layouts");
    for m in models::all() {
        let ids: Vec<String> = m.usb.iter().map(|(v, p)| format!("{:04x}:{:04x}", v, p)).collect();
        let _ = writeln!(o, "- {} \"{}\": {} chip, {} keys, USB {}{}{}", m.id, m.name, m.family.chip(), m.keys.len(),
                         ids.join(", "), if m.verified { ", verified" } else { ", not verified" },
                         if m.builtin { "" } else { " (user file)" });
    }
    for w in models::warnings() {
        let _ = writeln!(o, "- problem: {}", w);
    }
    let _ = writeln!(o, "- user layout folder: {}\n", models::user_dir().display());
}

/// What the app makes of a USB ID.
pub fn describe(vid: u16, pid: u16) -> String {
    match (family::classify(vid, pid), models::by_usb(vid, pid)) {
        (Some(f), Some(m)) if f.can_write() => format!("{}: supported (layout \"{}\")", m.name, m.id),
        (Some(f), Some(m)) => format!("{}: {} chip, layout \"{}\", can't change settings yet", m.name, f.chip(), m.id),
        (Some(Family::Sinowealth), None) => "RK keyboard, Sinowealth chip: detected, not supported yet (no layout file)".into(),
        (Some(f), None) => format!("RK keyboard, {} chip: no layout file", f.chip()),
        (None, _) => "not a known RK keyboard (this vendor ID is also used by other devices)".into(),
    }
}

#[cfg(not(windows))]
fn devices(o: &mut String) {
    let _ = writeln!(o, "## Devices with RK vendor IDs (0c45, 258a)");
    let found = sys::scan();
    if found.is_empty() {
        let _ = writeln!(o, "None found. Is the keyboard plugged in with the USB cable?");
        return;
    }
    let mut seen: Vec<(u16, u16, u16)> = Vec::new();
    for d in &found {
        let key = (d.bus, d.vid, d.pid);
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        let bus = match d.bus { 3 => "USB", 5 => "Bluetooth", _ => "other bus" };
        let _ = writeln!(o, "\n### {:04x}:{:04x} ({})", d.vid, d.pid, bus);
        let _ = writeln!(o, "- {}", describe(d.vid, d.pid));
        let _ = writeln!(o, "- name: {}", d.name);
        if !d.product.is_empty() || !d.manufacturer.is_empty() {
            let _ = writeln!(o, "- USB strings: \"{}\" by \"{}\", firmware {}", d.product, d.manufacturer, d.version);
        }
        for i in found.iter().filter(|i| (i.bus, i.vid, i.pid) == key) {
            let feats: Vec<String> = i.features.iter().map(|(id, n)| format!("report {}: {} bytes", id, n)).collect();
            let _ = writeln!(o, "- {} (interface {}): {}; feature reports: {}", i.node, i.iface,
                             sys::access_text(&i.node), if feats.is_empty() { "none".into() } else { feats.join(", ") });
            let _ = writeln!(o, "  report descriptor ({} bytes): {}", i.descriptor.len(),
                             i.descriptor.iter().map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" "));
        }
    }
}

#[cfg(windows)]
fn devices(o: &mut String) {
    let _ = writeln!(o, "## Devices with RK vendor IDs (0c45, 258a)");
    for i in crate::device::scan_rk_vendors() {
        let _ = writeln!(o, "- {:04x}:{:04x} {}: {}; feature report {} bytes", i.vid, i.pid, i.iface,
                         describe(i.vid, i.pid), i.feature_len);
    }
}

#[cfg(not(windows))]
mod sys {
    use std::ffi::CString;
    use std::fs;
    use std::os::raw::{c_char, c_int};

    extern "C" {
        fn access(path: *const c_char, mode: c_int) -> c_int;
    }

    /// Permission check without opening the file (R_OK = 4, W_OK = 2).
    pub fn access_text(path: &str) -> &'static str {
        let Ok(c) = CString::new(path) else { return "?" };
        if !std::path::Path::new(path).exists() {
            return "missing";
        }
        let ok = |m| unsafe { access(c.as_ptr(), m) == 0 };
        match (ok(4), ok(2)) {
            (true, true) => "read/write OK",
            (true, false) => "read only (needs the udev rule)",
            _ => "no access (needs the udev rule)",
        }
    }

    pub struct Node {
        pub node: String,
        pub bus: u16,
        pub vid: u16,
        pub pid: u16,
        pub name: String,
        pub iface: String,
        pub product: String,
        pub manufacturer: String,
        pub version: String,
        pub descriptor: Vec<u8>,
        pub features: Vec<(u32, usize)>,
    }

    pub fn scan() -> Vec<Node> {
        let mut out = Vec::new();
        let Ok(dir) = fs::read_dir("/sys/class/hidraw") else { return out };
        for e in dir.flatten() {
            let p = e.path();
            let uevent = fs::read_to_string(p.join("device/uevent")).unwrap_or_default();
            let Some((bus, vid, pid)) = crate::device::sys::parse_hid_id(&uevent) else { continue };
            if vid != crate::family::sonix::VID && vid != crate::family::sinowealth::VID {
                continue;
            }
            let name = uevent.lines().find_map(|l| l.strip_prefix("HID_NAME=")).unwrap_or("").to_string();
            let usb_iface = fs::canonicalize(p.join("device/..")).ok();
            let iface = usb_iface.as_ref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let usb_dev = usb_iface.as_ref().and_then(|r| r.parent().map(|x| x.to_path_buf()));
            let attr = |f: &str| usb_dev.as_ref().and_then(|d| fs::read_to_string(d.join(f)).ok())
                .map(|s| s.trim().to_string()).unwrap_or_default();
            let descriptor = fs::read(p.join("device/report_descriptor")).unwrap_or_default();
            out.push(Node {
                node: format!("/dev/{}", e.file_name().to_string_lossy()),
                bus,
                vid,
                pid,
                name,
                iface: iface.rsplit(':').next().unwrap_or("").to_string(),
                product: if bus == 3 { attr("product") } else { String::new() },
                manufacturer: if bus == 3 { attr("manufacturer") } else { String::new() },
                version: if bus == 3 { attr("bcdDevice") } else { String::new() },
                features: crate::device::sys::feature_sizes(&descriptor),
                descriptor,
            });
        }
        out.sort_by(|a, b| a.node.cmp(&b.node));
        out
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn describes_ids_by_family() {
        assert!(super::describe(0x0C45, 0x8016).contains("supported"));
        assert!(super::describe(0x258A, 0x004A).contains("Sinowealth"));
        assert!(super::describe(0x258A, 0x0036).contains("not a known RK keyboard"));
        let r = super::build();
        assert!(r.contains("Nothing was sent") && r.contains("rk61-sonix"));
    }
}
