//! Linux: let the app talk to RK keyboards (and type macros) without root, by installing a udev
//! rule once. The rule text is packaging/60-kludgekit.rules, compiled in.

use crate::device::{self, Status};
use std::time::Duration;

pub const RULE_PATH: &str = "/etc/udev/rules.d/60-kludgekit.rules";
/// Rules from before the rename; removed when the new one is installed so there's only one.
const OLD_RULE_PATHS: [&str; 2] = ["/etc/udev/rules.d/60-rk61.rules", "/etc/udev/rules.d/99-rk61.rules"];
pub const RULE_TEXT: &str = include_str!("../packaging/60-kludgekit.rules");

pub fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Whether a KludgeKit rule is installed, in /etc or by a package in /usr/lib.
pub fn rule_installed() -> bool {
    [RULE_PATH, "/usr/lib/udev/rules.d/60-kludgekit.rules", "/lib/udev/rules.d/60-kludgekit.rules"]
        .iter().any(|p| std::path::Path::new(p).exists())
}

/// Installs the rule with a graphical password prompt (pkexec). Returns (ok, message).
pub fn grant_access() -> (bool, String) {
    if cfg!(windows) {
        return (true, "No permission needed on Windows.".into());
    }
    let tmp = std::env::temp_dir().join(format!("kludgekit-{}.rules", std::process::id()));
    if std::fs::write(&tmp, RULE_TEXT).is_err() {
        return (false, "Couldn't write a temporary file.".into());
    }
    let reload = "udevadm control --reload-rules && udevadm trigger --subsystem-match=hidraw --subsystem-match=misc --action=add && udevadm settle";
    if which("pkexec").is_none() {
        // Leave the file there so the command can use it.
        return (false, format!(
            "No graphical password prompt (pkexec) found. In a terminal run: sudo install -m 644 '{}' {} && sudo sh -c '{}'",
            tmp.display(), RULE_PATH, reload));
    }
    let script = format!("rm -f {} && install -m 644 '{}' '{}' && {}",
                         OLD_RULE_PATHS.join(" "), tmp.display(), RULE_PATH, reload);
    let r = std::process::Command::new("pkexec").args(["sh", "-c", &script]).output();
    let _ = std::fs::remove_file(&tmp);
    match r {
        Ok(o) if o.status.success() => {
            for _ in 0..6 {
                std::thread::sleep(Duration::from_millis(500));
                if device::status() == Status::Ready {
                    return (true, "Access granted \u{2713}".into());
                }
            }
            (true, "Rule installed. Unplug the keyboard and plug it back in.".into())
        }
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            (false, format!("Access was not granted ({}).", if err.is_empty() { "cancelled".into() } else { err }))
        }
        Err(e) => (false, format!("Access was not granted ({}).", e)),
    }
}

#[cfg(test)]
mod tests {
    use super::RULE_TEXT;
    use crate::family::{known_ids, sinowealth};

    fn rule_ids() -> Vec<(u16, u16)> {
        RULE_TEXT.lines().filter(|l| l.starts_with("SUBSYSTEM==\"hidraw\"")).map(|l| {
            let get = |k: &str| {
                let s = &l[l.find(k).unwrap() + k.len()..];
                u16::from_str_radix(&s[..4], 16).unwrap()
            };
            (get("ATTRS{idVendor}==\""), get("ATTRS{idProduct}==\""))
        }).collect()
    }

    #[test]
    fn udev_rule_matches_exactly_the_known_rk_keyboards() {
        let mut want: Vec<(u16, u16)> = known_ids().into_iter().map(|(v, p, _)| (v, p)).collect();
        let mut got = rule_ids();
        want.sort();
        got.sort();
        assert_eq!(got, want);
        assert!(!got.contains(&(sinowealth::VID, 0x0036))); // not a Glorious mouse
    }

    #[test]
    fn udev_rule_uses_uaccess_and_a_number_before_73() {
        for l in RULE_TEXT.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()) {
            assert!(l.contains("TAG+=\"uaccess\""), "{}", l);
            assert!(!l.contains("0666"), "{}", l);
        }
        assert!(super::RULE_PATH.contains("/60-"));
        assert!(RULE_TEXT.contains("KERNEL==\"uinput\""));
    }
}

/// Whether macros can type: write access to /dev/uinput. Checked without opening it.
pub fn uinput_access() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        extern "C" {
            fn access(path: *const std::os::raw::c_char, mode: std::os::raw::c_int) -> std::os::raw::c_int;
        }
        if !std::path::Path::new("/dev/uinput").exists() {
            return Err("/dev/uinput is missing: the uinput kernel module isn't loaded (sudo modprobe uinput).".into());
        }
        let path = std::ffi::CString::new("/dev/uinput").unwrap();
        if unsafe { access(path.as_ptr(), 2 /* W_OK */) } != 0 {
            return Err("Macros need permission to type. Click Allow access (installs the udev rule).".into());
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    Err("Macros work on Linux only for now.".into())
}

// ---------------------------------------------------------------- reading games' memory

/// Whether KludgeKit (this program) may read the memory of games it didn't start: it has
/// CAP_SYS_PTRACE (granted with setcap), or Yama's ptrace restriction is off.
pub fn game_read_allowed() -> bool {
    let scope = std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope").map(|s| s.trim().to_string());
    if matches!(scope.as_deref(), Ok("0") | Err(_)) {
        return true;
    }
    // CapPrm: capabilities this process may use; bit 19 is CAP_SYS_PTRACE
    std::fs::read_to_string("/proc/self/status").ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("CapPrm:")).map(|l| l[7..].trim().to_string()))
        .and_then(|hex| u64::from_str_radix(&hex, 16).ok())
        .map(|caps| caps & (1 << 19) != 0)
        .unwrap_or(false)
}

/// Give this KludgeKit program CAP_SYS_PTRACE (with the system password prompt), so its helper
/// can read games however they were started. Replacing the program file (a new build) removes it.
pub fn grant_game_read() -> (bool, String) {
    if std::env::var_os("APPIMAGE").is_some() {
        return (false, "The KludgeKit AppImage can't be given this permission (it runs from a temporary mount). Use \
                        \u{201c}Allow for all programs\u{201d} instead, or the tarball build.".into());
    }
    let Ok(exe) = std::env::current_exe() else { return (false, "Couldn't find the KludgeKit program.".into()) };
    let exe = exe.to_string_lossy().to_string();
    if which("pkexec").is_none() {
        return (false, format!("No graphical password prompt (pkexec). In a terminal run: sudo setcap cap_sys_ptrace=ep '{}'", exe));
    }
    let setcap = ["/usr/sbin/setcap", "/sbin/setcap", "/usr/bin/setcap"].into_iter().find(|p| std::path::Path::new(p).exists()).unwrap_or("setcap");
    match std::process::Command::new("pkexec").args([setcap, "cap_sys_ptrace=ep", &exe]).output() {
        Ok(o) if o.status.success() => (true, "KludgeKit may now read games however you start them. The helper is restarting to use it.".into()),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            (false, format!("Not granted ({}).", if err.is_empty() { "cancelled".into() } else { err }))
        }
        Err(e) => (false, format!("Not granted ({}).", e)),
    }
}

/// Turn Yama's ptrace restriction off for every program, now and after reboots (a file in
/// /etc/sysctl.d). Simpler than setcap and survives KludgeKit updates, but less safe.
pub fn allow_all_ptrace() -> (bool, String) {
    let script = "echo 'kernel.yama.ptrace_scope = 0' > /etc/sysctl.d/60-kludgekit-ptrace.conf && sysctl -w kernel.yama.ptrace_scope=0";
    if which("pkexec").is_none() {
        return (false, format!("No graphical password prompt (pkexec). In a terminal run: sudo sh -c \"{}\"", script));
    }
    match std::process::Command::new("pkexec").args(["sh", "-c", script]).output() {
        Ok(o) if o.status.success() => (true, "Programs may now read each other's memory (until you delete /etc/sysctl.d/60-kludgekit-ptrace.conf).".into()),
        Ok(o) => {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            (false, format!("Not changed ({}).", if err.is_empty() { "cancelled".into() } else { err }))
        }
        Err(e) => (false, format!("Not changed ({}).", e)),
    }
}
