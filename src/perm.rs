//! Linux: let the app talk to the keyboard without root, by installing a udev rule once.

use crate::device::{self, Status};
use std::time::Duration;

pub const RULE_PATH: &str = "/etc/udev/rules.d/60-rk61.rules";
const OLD_RULE_PATH: &str = "/etc/udev/rules.d/99-rk61.rules";
pub const RULE_TEXT: &str = "SUBSYSTEM==\"hidraw\", ATTRS{idVendor}==\"0c45\", ATTRS{idProduct}==\"8016\", MODE=\"0660\", TAG+=\"uaccess\"\n";

pub fn which(name: &str) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}

/// Installs the rule with a graphical password prompt (pkexec). Returns (ok, message).
pub fn grant_access() -> (bool, String) {
    if cfg!(windows) {
        return (true, "No permission needed on Windows.".into());
    }
    if which("pkexec").is_none() {
        return (false, format!(
            "No graphical password prompt (pkexec) found. In a terminal run: echo '{}' | sudo tee {} && sudo udevadm control --reload-rules && sudo udevadm trigger",
            RULE_TEXT.trim(), RULE_PATH));
    }
    let tmp = std::env::temp_dir().join(format!("rk61-{}.rules", std::process::id()));
    if std::fs::write(&tmp, RULE_TEXT).is_err() {
        return (false, "Couldn't write a temporary file.".into());
    }
    let script = format!(
        "rm -f '{}' && install -m 644 '{}' '{}' && udevadm control --reload-rules && udevadm trigger --subsystem-match=hidraw --action=add && udevadm settle",
        OLD_RULE_PATH, tmp.display(), RULE_PATH);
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
