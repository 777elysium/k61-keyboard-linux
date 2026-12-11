//! A virtual keyboard for typing macros (Linux uinput). Needs write access to /dev/uinput, which
//! the KludgeKit udev rule gives the logged-in user.

#[cfg(not(target_os = "linux"))]
use crate::macros::Action;

#[cfg(target_os = "linux")]
mod sys {
    use crate::macros::{all_codes, Action, KeySink, Played};
    use std::sync::atomic::AtomicBool;
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use std::os::raw::{c_int, c_long, c_ulong};
    use std::os::unix::io::AsRawFd;
    use std::time::Duration;

    extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }

    const fn iow(nr: c_ulong, size: c_ulong) -> c_ulong {
        (1 << 30) | (size << 16) | ((b'U' as c_ulong) << 8) | nr
    }
    const UI_SET_EVBIT: c_ulong = iow(100, 4);
    const UI_SET_KEYBIT: c_ulong = iow(101, 4);
    const UI_DEV_SETUP: c_ulong = iow(3, std::mem::size_of::<Setup>() as c_ulong);
    const UI_DEV_CREATE: c_ulong = ((b'U' as c_ulong) << 8) | 1;
    const UI_DEV_DESTROY: c_ulong = ((b'U' as c_ulong) << 8) | 2;
    const EV_SYN: u16 = 0;
    const EV_KEY: u16 = 1;

    #[repr(C)]
    struct Setup {
        bustype: u16,
        vendor: u16,
        product: u16,
        version: u16,
        name: [u8; 80],
        ff_effects_max: u32,
    }

    #[repr(C)]
    struct InputEvent {
        sec: c_long,
        usec: c_long,
        kind: u16,
        code: u16,
        value: i32,
    }

    pub struct VirtualKeyboard {
        file: File,
    }

    /// Wait (up to ~2 s) until /sys lists our input device with an eventN node, plus 400 ms for
    /// the desktop (libinput/KWin) to start reading it.
    fn wait_registered(name: &str) {
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_millis(1600) {
            let found = std::fs::read_dir("/sys/devices/virtual/input").into_iter().flatten().flatten().any(|e| {
                std::fs::read_to_string(e.path().join("name")).map(|n| n.trim() == name).unwrap_or(false)
                    && std::fs::read_dir(e.path()).into_iter().flatten().flatten()
                        .any(|c| c.file_name().to_string_lossy().starts_with("event"))
            });
            if found {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(400));
    }

    fn check(r: c_int, what: &str) -> Result<(), String> {
        if r < 0 {
            Err(format!("{} failed: {}", what, std::io::Error::last_os_error()))
        } else {
            Ok(())
        }
    }

    impl VirtualKeyboard {
        pub fn new() -> Result<Self, String> {
            let file = OpenOptions::new().write(true).custom_flags_nonblock().open("/dev/uinput").map_err(|e| {
                match e.kind() {
                    std::io::ErrorKind::PermissionDenied =>
                        "Macros need permission to type: click Allow access in KludgeKit (installs the udev rule).".to_string(),
                    std::io::ErrorKind::NotFound =>
                        "/dev/uinput is missing: the uinput kernel module isn't loaded (sudo modprobe uinput).".to_string(),
                    _ => format!("Couldn't open /dev/uinput: {}", e),
                }
            })?;
            let fd = file.as_raw_fd();
            unsafe {
                check(ioctl(fd, UI_SET_EVBIT, EV_KEY as c_int), "UI_SET_EVBIT")?;
                check(ioctl(fd, UI_SET_EVBIT, EV_SYN as c_int), "UI_SET_EVBIT")?;
                for code in all_codes() {
                    check(ioctl(fd, UI_SET_KEYBIT, code as c_int), "UI_SET_KEYBIT")?;
                }
                let mut setup = Setup { bustype: 0x06 /* BUS_VIRTUAL */, vendor: 0x1209, product: 0x4b4b, version: 1,
                                        name: [0; 80], ff_effects_max: 0 };
                // One name per process, so we can find exactly our device in /sys below.
                let name = format!("KludgeKit macros {}", std::process::id());
                setup.name[..name.len().min(79)].copy_from_slice(&name.as_bytes()[..name.len().min(79)]);
                check(ioctl(fd, UI_DEV_SETUP, &setup as *const Setup), "UI_DEV_SETUP")?;
                check(ioctl(fd, UI_DEV_CREATE), "UI_DEV_CREATE")?;
            }
            // Keys sent before the desktop has picked the new keyboard up are lost, so wait until
            // the kernel lists it with an event node, then a little longer for the compositor.
            wait_registered(&format!("KludgeKit macros {}", std::process::id()));
            Ok(VirtualKeyboard { file })
        }

        fn emit(&mut self, kind: u16, code: u16, value: i32) -> Result<(), String> {
            let ev = InputEvent { sec: 0, usec: 0, kind, code, value };
            let bytes = unsafe {
                std::slice::from_raw_parts(&ev as *const InputEvent as *const u8, std::mem::size_of::<InputEvent>())
            };
            self.file.write_all(bytes).map_err(|e| format!("typing failed: {}", e))
        }

        /// Type the actions. Keys pressed are always released again (see macros::play_on).
        pub fn play(&mut self, actions: &[Action], cancel: &AtomicBool) -> Result<Played, String> {
            crate::macros::play_on(self, actions, cancel, Duration::from_millis(6))
        }

        /// Type the actions repeatedly, `interval` apart, until cancelled.
        pub fn play_repeating(&mut self, actions: &[Action], cancel: &AtomicBool, interval: Duration) -> Result<Played, String> {
            crate::macros::play_repeating(self, actions, cancel, Duration::from_millis(6), interval, None)
        }
    }

    impl KeySink for VirtualKeyboard {
        fn key(&mut self, code: u16, down: bool) -> Result<(), String> {
            self.emit(EV_KEY, code, if down { 1 } else { 0 })?;
            self.emit(EV_SYN, 0, 0)
        }
    }

    impl Drop for VirtualKeyboard {
        fn drop(&mut self) {
            // Let the desktop read the last key releases before the device disappears.
            std::thread::sleep(Duration::from_millis(300));
            // Destroying the device also makes the kernel release any key it still reports as
            // down, so even a write failure that skipped our own clean-up can't leave one stuck.
            unsafe {
                ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY);
            }
        }
    }

    trait NonBlock {
        fn custom_flags_nonblock(&mut self) -> &mut Self;
    }
    impl NonBlock for OpenOptions {
        fn custom_flags_nonblock(&mut self) -> &mut Self {
            use std::os::unix::fs::OpenOptionsExt;
            self.custom_flags(0o4000) // O_NONBLOCK
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn kernel_struct_sizes() {
            assert_eq!(std::mem::size_of::<super::Setup>(), 92);
            assert_eq!(std::mem::size_of::<super::InputEvent>(), if cfg!(target_pointer_width = "64") { 24 } else { 16 });
            assert_eq!(super::UI_DEV_SETUP, 0x405c5503);
            assert_eq!(super::UI_SET_KEYBIT, 0x40045565);
        }
    }
}

#[cfg(target_os = "linux")]
pub use sys::VirtualKeyboard;

#[cfg(not(target_os = "linux"))]
pub struct VirtualKeyboard;

#[cfg(not(target_os = "linux"))]
impl VirtualKeyboard {
    pub fn new() -> Result<Self, String> {
        Err("Macros work on Linux only for now.".into())
    }
    pub fn play(&mut self, _actions: &[Action], _cancel: &std::sync::atomic::AtomicBool)
                -> Result<crate::macros::Played, String> {
        Err("Macros work on Linux only for now.".into())
    }
    pub fn play_repeating(&mut self, _actions: &[Action], _cancel: &std::sync::atomic::AtomicBool,
                          _interval: std::time::Duration) -> Result<crate::macros::Played, String> {
        Err("Macros work on Linux only for now.".into())
    }
}

/// Type a macro script once with a fresh virtual keyboard (`kludgekit macro play`). The keyboard
/// is created first, so the desktop has picked it up by the time `delay` is over.
pub fn play_script(script: &str, delay: std::time::Duration) -> Result<(), String> {
    let steps = crate::macros::parse(script)?;
    let started = std::time::Instant::now();
    let mut kb = VirtualKeyboard::new()?;
    if let Some(rest) = delay.checked_sub(started.elapsed()) {
        std::thread::sleep(rest);
    }
    kb.play(&crate::macros::actions(&steps), &std::sync::atomic::AtomicBool::new(false)).map(|_| ())
}
