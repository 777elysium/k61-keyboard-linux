//! Talking to the keyboard with HID feature reports (Linux hidraw / Windows hid.dll).

use crate::protocol::*;
use std::thread::sleep;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Iface {
    pub node: String,
    pub iface: String,
    pub feature_len: usize, // data bytes of the feature report (64 for the config interface)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Ready,
    Missing,
    Permission,
}

pub struct Keyboard {
    pub node: String,
    handle: Option<sys::Handle>,
    dry_run: bool,
    verbose: bool,
}

fn hex(buf: &[u8]) -> String {
    let n = if std::env::var_os("RK61_FULL_DUMP").is_some() { buf.len() } else { 12 };
    buf.iter().take(n).map(|b| format!("{:02x}", b)).collect::<Vec<_>>().join(" ")
}

impl Keyboard {
    pub fn open(node: Option<&str>, dry_run: bool, verbose: bool) -> Result<Keyboard, String> {
        if dry_run {
            return Ok(Keyboard { node: "(dry run)".into(), handle: None, dry_run, verbose: true });
        }
        let ifaces: Vec<Iface> = find().into_iter().filter(|i| i.feature_len >= 63).collect();
        let node = match node {
            Some(n) => n.to_string(),
            None => match ifaces.first() {
                Some(i) => i.node.clone(),
                None => return Err("Keyboard (0c45:8016) not found. Plug it in with the USB cable.".into()),
            },
        };
        let handle = sys::open(&node)?;
        Ok(Keyboard { node, handle: Some(handle), dry_run, verbose })
    }

    fn show(&self, tag: &str, buf: &[u8]) {
        if self.verbose {
            println!("  {} {} ...", tag, hex(buf));
        }
    }

    /// One 64-byte feature report (report ID 0).
    pub fn send(&self, payload: &[u8]) -> Result<(), String> {
        let mut buf = [0u8; 65];
        let n = payload.len().min(64);
        buf[1..1 + n].copy_from_slice(&payload[..n]);
        self.show("->", &buf[1..]);
        match &self.handle {
            Some(h) if !self.dry_run => sys::set_feature(h, &mut buf),
            _ => Ok(()),
        }
    }

    pub fn read(&self) -> Result<[u8; 64], String> {
        let mut buf = [0u8; 65];
        match &self.handle {
            Some(h) if !self.dry_run => sys::get_feature(h, &mut buf)?,
            _ => buf[4] = 1,
        }
        let mut out = [0u8; 64];
        out.copy_from_slice(&buf[1..]);
        self.show("<-", &out);
        Ok(out)
    }

    /// Send a control command and read the answer, like RK's software. Returns the status (1 = OK).
    pub fn command(&self, payload: &[u8]) -> Result<u8, String> {
        self.send(payload)?;
        sleep(Duration::from_millis(4));
        let mut reply = self.read()?;
        if reply[3] == 0xFF {
            self.send(payload)?;
            sleep(Duration::from_millis(4));
            reply = self.read()?;
        }
        Ok(reply[3])
    }

    /// Write one settings section: begin, choose the section, data pages, save, apply.
    pub fn write_section(&self, section: u8, data: &[u8], pages: usize) -> Result<Vec<u8>, String> {
        let _lock = device_lock();
        let mut status = vec![self.command(&[0x04, 0x18])?]; // begin
        let mut header = [0u8; 64];
        header[0] = 0x04;
        header[1] = section;
        header[8] = pages as u8;
        status.push(self.command(&header)?); // which section, how many pages
        for i in 0..pages {
            self.send(&data[64 * i..64 * (i + 1)])?;
            sleep(Duration::from_millis(4));
        }
        status.push(self.command(&[0x04, 0x02])?); // save
        status.push(self.command(&[0x04, 0xF0])?); // apply
        // RK's own software reads these replies but never acts on them, and some steps can
        // answer 0 even when the change works. Only give up if the keyboard never said OK.
        if !status.contains(&1) {
            return Err(format!(
                "The keyboard didn't respond (replies: {}). Run 'rk61-keyboard debug' and share the output.",
                hex(&status)
            ));
        }
        Ok(status)
    }

    pub fn set_lighting(&self, l: &Light, per_key: &[(u8, [u8; 3])]) -> Result<(), String> {
        self.write_section(SEC_LIGHT, &build_light_section(l, per_key), LIGHT_PAGES).map(|_| ())
    }

    /// Per-key colour frame (section 0x20), sent the way RK's software streams it:
    /// header, 8 pages, then 04 02. No "begin" and no "apply" step.
    pub fn send_frame(&self, leds: &[(u8, [u8; 3])]) -> Result<Vec<u8>, String> {
        let _lock = device_lock();
        let data = build_frame(leds);
        let mut header = [0u8; 64];
        header[0] = 0x04;
        header[1] = SEC_FRAME;
        header[8] = FRAME_PAGES as u8;
        let mut status = vec![self.command(&header)?];
        for i in 0..FRAME_PAGES {
            self.send(&data[64 * i..64 * (i + 1)])?;
            sleep(Duration::from_millis(4));
        }
        status.push(self.command(&[0x04, 0x02])?);
        Ok(status)
    }

    pub fn set_keymap(&self, mapping: &[(u8, [u8; 4])]) -> Result<(), String> {
        self.write_section(SEC_KEYMAP, &build_keymap_section(mapping), KEYMAP_PAGES).map(|_| ())
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            sys::close(h);
        }
    }
}

/// A lock file so the app window and the background dimmer never talk to the keyboard at once.
fn device_lock() -> Option<std::fs::File> {
    let dir = crate::store::config_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("device.lock")).ok()?;
    f.lock().ok()?;
    Some(f) // unlocked when dropped
}

pub fn find() -> Vec<Iface> {
    let mut v = sys::find();
    v.sort_by_key(|i| (i.feature_len < 63, i.iface != "mi_00" && i.iface != "1.0"));
    v
}

pub fn status() -> Status {
    let ifaces: Vec<Iface> = find().into_iter().filter(|i| i.feature_len >= 63).collect();
    match ifaces.first() {
        None => Status::Missing,
        Some(i) => match sys::open(&i.node) {
            Ok(h) => {
                sys::close(h);
                Status::Ready
            }
            Err(_) => Status::Permission,
        },
    }
}

// ---------------------------------------------------------------- Linux

#[cfg(not(windows))]
mod sys {
    use super::Iface;
    use crate::protocol::{PID, VID};
    use std::fs::{self, File, OpenOptions};
    use std::os::raw::{c_int, c_ulong};
    use std::os::unix::io::AsRawFd;

    pub type Handle = File;

    extern "C" {
        fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
    }

    fn ioc(nr: c_ulong, len: usize) -> c_ulong {
        // _IOC(_IOC_READ | _IOC_WRITE, 'H', nr, len)
        (3 << 30) | ((len as c_ulong) << 16) | ((b'H' as c_ulong) << 8) | nr
    }

    /// Feature report sizes (bytes) per report ID, from a HID report descriptor.
    pub fn feature_sizes(desc: &[u8]) -> Vec<(u32, usize)> {
        let (mut rid, mut rsize, mut rcount) = (0u32, 0u32, 0u32);
        let mut stack = Vec::new();
        let mut bits: Vec<(u32, u32)> = Vec::new();
        let mut i = 0;
        while i < desc.len() {
            let b = desc[i];
            if b == 0xFE {
                if i + 1 >= desc.len() {
                    break;
                }
                i += 3 + desc[i + 1] as usize;
                continue;
            }
            let size = [0, 1, 2, 4][(b & 3) as usize];
            let mut data = 0u32;
            for j in 0..size {
                data |= (*desc.get(i + 1 + j).unwrap_or(&0) as u32) << (8 * j);
            }
            match b & 0xFC {
                0x84 => rid = data,
                0x74 => rsize = data,
                0x94 => rcount = data,
                0xA4 => stack.push((rid, rsize, rcount)),
                0xB4 => {
                    if let Some(s) = stack.pop() {
                        (rid, rsize, rcount) = s;
                    }
                }
                0xB0 => match bits.iter_mut().find(|e| e.0 == rid) {
                    Some(e) => e.1 += rsize * rcount,
                    None => bits.push((rid, rsize * rcount)),
                },
                _ => {}
            }
            i += 1 + size;
        }
        bits.into_iter().map(|(id, b)| (id, ((b + 7) / 8) as usize)).collect()
    }

    pub fn find() -> Vec<Iface> {
        let want = format!("HID_ID=0003:{:08X}:{:08X}", VID, PID);
        let mut out = Vec::new();
        let Ok(dir) = fs::read_dir("/sys/class/hidraw") else { return out };
        for e in dir.flatten() {
            let p = e.path();
            let uevent = fs::read_to_string(p.join("device/uevent")).unwrap_or_default().to_uppercase();
            if !uevent.contains(&want) {
                continue;
            }
            let desc = fs::read(p.join("device/report_descriptor")).unwrap_or_default();
            let flen = feature_sizes(&desc).iter().find(|f| f.0 == 0).map(|f| f.1).unwrap_or(0);
            let iface = fs::canonicalize(p.join("device/.."))
                .ok()
                .and_then(|r| r.file_name().map(|n| n.to_string_lossy().to_string()))
                .unwrap_or_default();
            let iface = iface.rsplit(':').next().unwrap_or("").to_string();
            out.push(Iface { node: format!("/dev/{}", e.file_name().to_string_lossy()), iface, feature_len: flen });
        }
        out.sort_by(|a, b| a.node.cmp(&b.node));
        out
    }

    pub fn open(node: &str) -> Result<Handle, String> {
        OpenOptions::new().read(true).write(true).open(node).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                format!("Permission denied on {}. Open the app and press Allow access, or run with sudo.", node)
            } else {
                format!("Couldn't open {}: {}", node, e)
            }
        })
    }

    pub fn set_feature(h: &Handle, buf: &mut [u8; 65]) -> Result<(), String> {
        let r = unsafe { ioctl(h.as_raw_fd(), ioc(0x06, buf.len()), buf.as_mut_ptr()) };
        if r < 0 {
            Err(format!("sending to the keyboard failed: {}", std::io::Error::last_os_error()))
        } else {
            Ok(())
        }
    }

    pub fn get_feature(h: &Handle, buf: &mut [u8; 65]) -> Result<(), String> {
        buf[0] = 0;
        let r = unsafe { ioctl(h.as_raw_fd(), ioc(0x07, buf.len()), buf.as_mut_ptr()) };
        if r < 0 {
            Err(format!("reading from the keyboard failed: {}", std::io::Error::last_os_error()))
        } else {
            Ok(())
        }
    }

    pub fn close(_h: Handle) {}
}

// ---------------------------------------------------------------- Windows

#[cfg(windows)]
mod sys {
    use super::Iface;
    use crate::protocol::{PID, VID};
    use std::ffi::c_void;
    use std::ptr::null_mut;

    pub type Handle = isize;
    const INVALID: isize = -1;

    #[repr(C)]
    #[derive(Default, Clone, Copy)]
    struct Guid {
        d1: u32,
        d2: u16,
        d3: u16,
        d4: [u8; 8],
    }

    #[repr(C)]
    struct IfData {
        cb_size: u32,
        guid: Guid,
        flags: u32,
        reserved: usize,
    }

    #[repr(C)]
    struct Caps {
        usage: u16,
        usage_page: u16,
        input_len: u16,
        output_len: u16,
        feature_len: u16,
        reserved: [u16; 17],
        counts: [u16; 10],
    }

    #[link(name = "hid")]
    extern "system" {
        fn HidD_GetHidGuid(guid: *mut Guid);
        fn HidD_GetPreparsedData(h: isize, pp: *mut isize) -> u8;
        fn HidD_FreePreparsedData(pp: isize) -> u8;
        fn HidP_GetCaps(pp: isize, caps: *mut Caps) -> i32;
        fn HidD_SetFeature(h: isize, buf: *mut c_void, len: u32) -> u8;
        fn HidD_GetFeature(h: isize, buf: *mut c_void, len: u32) -> u8;
    }

    #[link(name = "setupapi")]
    extern "system" {
        fn SetupDiGetClassDevsW(guid: *const Guid, enumerator: *const u16, hwnd: isize, flags: u32) -> isize;
        fn SetupDiEnumDeviceInterfaces(set: isize, info: *mut c_void, guid: *const Guid, index: u32,
                                       data: *mut IfData) -> i32;
        fn SetupDiGetDeviceInterfaceDetailW(set: isize, data: *mut IfData, detail: *mut c_void, size: u32,
                                            required: *mut u32, info: *mut c_void) -> i32;
        fn SetupDiDestroyDeviceInfoList(set: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *mut c_void, disposition: u32,
                       flags: u32, template: isize) -> isize;
        fn CloseHandle(h: isize) -> i32;
        fn GetLastError() -> u32;
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_access(path: &str, access: u32) -> Option<isize> {
        let w = wide(path);
        // share read/write, OPEN_EXISTING
        let h = unsafe { CreateFileW(w.as_ptr(), access, 3, null_mut(), 3, 0, 0) };
        if h == INVALID || h == 0 { None } else { Some(h) }
    }

    fn paths() -> Vec<String> {
        let mut out = Vec::new();
        unsafe {
            let mut guid = Guid::default();
            HidD_GetHidGuid(&mut guid);
            let set = SetupDiGetClassDevsW(&guid, std::ptr::null(), 0, 0x02 | 0x10); // PRESENT | INTERFACE
            if set == INVALID || set == 0 {
                return out;
            }
            let mut i = 0u32;
            loop {
                let mut data = IfData { cb_size: std::mem::size_of::<IfData>() as u32, guid: Guid::default(),
                                        flags: 0, reserved: 0 };
                if SetupDiEnumDeviceInterfaces(set, null_mut(), &guid, i, &mut data) == 0 {
                    break;
                }
                i += 1;
                let mut need = 0u32;
                SetupDiGetDeviceInterfaceDetailW(set, &mut data, null_mut(), 0, &mut need, null_mut());
                if need < 8 {
                    continue;
                }
                let mut buf = vec![0u32; (need as usize + 3) / 4]; // u32 keeps it 4-byte aligned
                buf[0] = if std::mem::size_of::<usize>() == 8 { 8 } else { 6 };
                if SetupDiGetDeviceInterfaceDetailW(set, &mut data, buf.as_mut_ptr() as *mut c_void, need,
                                                    null_mut(), null_mut()) == 0 {
                    continue;
                }
                let p = (buf.as_ptr() as *const u8).add(4) as *const u16;
                let mut len = 0;
                while (4 + 2 * (len + 1)) <= need as usize && *p.add(len) != 0 {
                    len += 1;
                }
                out.push(String::from_utf16_lossy(std::slice::from_raw_parts(p, len)));
            }
            SetupDiDestroyDeviceInfoList(set);
        }
        out
    }

    pub fn find() -> Vec<Iface> {
        let want = format!("vid_{:04x}&pid_{:04x}", VID, PID);
        let mut out = Vec::new();
        for path in paths() {
            let lower = path.to_lowercase();
            if !lower.contains(&want) {
                continue;
            }
            let Some(h) = open_access(&path, 0) else { continue }; // access 0 works for keyboards too
            let mut flen = 0usize;
            unsafe {
                let mut pp = 0isize;
                if HidD_GetPreparsedData(h, &mut pp) != 0 {
                    let mut caps: Caps = std::mem::zeroed();
                    if HidP_GetCaps(pp, &mut caps) == 0x0011_0000 {
                        flen = (caps.feature_len as usize).saturating_sub(1);
                    }
                    HidD_FreePreparsedData(pp);
                }
                CloseHandle(h);
            }
            let iface = lower.split('&').find(|p| p.starts_with("mi_")).map(|p| p[..5.min(p.len())].to_string())
                .unwrap_or_default();
            out.push(Iface { node: path, iface, feature_len: flen });
        }
        out
    }

    pub fn open(node: &str) -> Result<Handle, String> {
        open_access(node, 0xC000_0000).or_else(|| open_access(node, 0)).ok_or_else(|| {
            "Windows wouldn't let the app open the keyboard. Close other keyboard software (like the RK driver) and try again.".to_string()
        })
    }

    pub fn set_feature(h: &Handle, buf: &mut [u8; 65]) -> Result<(), String> {
        if unsafe { HidD_SetFeature(*h, buf.as_mut_ptr() as *mut c_void, buf.len() as u32) } == 0 {
            return Err(format!("sending to the keyboard failed (error {})", unsafe { GetLastError() }));
        }
        Ok(())
    }

    pub fn get_feature(h: &Handle, buf: &mut [u8; 65]) -> Result<(), String> {
        buf[0] = 0;
        if unsafe { HidD_GetFeature(*h, buf.as_mut_ptr() as *mut c_void, buf.len() as u32) } == 0 {
            return Err(format!("reading from the keyboard failed (error {})", unsafe { GetLastError() }));
        }
        Ok(())
    }

    pub fn close(h: Handle) {
        unsafe {
            CloseHandle(h);
        }
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    // Report descriptors read from a real RK61 (0c45:8016) with `debug`.
    const IFACE0: &str = "05 01 09 06 a1 01 05 07 19 e0 29 e7 15 00 25 01 75 01 95 08 81 02 95 01 75 08 81 01 95 05 75 01 05 08 19 01 29 05 91 02 95 01 75 03 91 01 95 06 75 08 15 00 26 ff 00 05 07 19 00 2a 65 00 81 00 05 0c 09 00 15 80 25 7f 95 40 75 08 b1 02 c0";
    const IFACE1: &str = "05 0c 09 01 a1 01 85 03 19 00 2a 3c 03 15 00 26 3c 03 95 01 75 10 81 00 c0 05 01 09 80 a1 01 85 02 05 01 19 81 29 83 15 00 25 01 95 03 75 01 81 02 95 01 75 05 81 01 c0 05 01 09 06 a1 01 85 01 05 07 15 00 25 01 19 00 29 77 95 78 75 01 81 02 c0 05 01 09 02 a1 01 85 06 09 01 a1 00 05 09 19 01 29 03 15 00 25 01 95 05 75 01 81 02 95 01 75 03 81 01 05 01 09 30 09 31 09 38 15 81 25 7f 75 08 95 03 81 06 c0 c0 06 ff ff 09 01 a1 01 85 05 09 01 15 00 26 ff 00 75 08 95 03 81 02 c0";

    fn bytes(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|h| u8::from_str_radix(h, 16).unwrap()).collect()
    }

    #[test]
    fn finds_the_64_byte_feature_report_on_interface_0() {
        assert_eq!(super::sys::feature_sizes(&bytes(IFACE0)), vec![(0, 64)]);
        assert!(super::sys::feature_sizes(&bytes(IFACE1)).is_empty());
    }

    #[test]
    fn sections_have_the_right_size_and_markers() {
        use crate::protocol::*;
        let l = Light { mode: 7, rgb: [1, 2, 3], random: false, brightness: 9, speed: 4, direction: 2 };
        let s = build_light_section(&l, &[]);
        assert_eq!(s.len(), 1152);
        assert_eq!(&s[0x440..0x450], &[7, 1, 2, 3, 0, 0, 0, 0, 0, 9, 4, 2, 0, 0, 0xAA, 0x55]);
        let k = build_keymap_section(&[(55, target_record("Esc").unwrap())]);
        let pk = build_light_section(&Light { mode: MODE_PER_KEY, rgb: [0; 3], random: false, brightness: 15,
                                              speed: 0, direction: 0 }, &[(39, [9, 8, 7])]);
        assert_eq!(&pk[0x200 + 4 * 39..0x200 + 4 * 40], &[0x80, 9, 8, 7]);
        assert_eq!(pk[0x440], 0x80);
        assert_eq!(&k[220..224], &[2, 0, 0x29, 0]);
        assert_eq!(&k[638..640], &[0xAA, 0x55]);
    }

    #[test]
    fn json_round_trip() {
        let t = r#"{"a":[1,true,null,"x\"yé"],"b":{"c":-2.5}}"#;
        let j = crate::json::parse(t).unwrap();
        assert_eq!(crate::json::parse(&j.to_string()).unwrap(), j);
        assert_eq!(j.get("a").unwrap(), &crate::json::Json::Arr(vec![
            crate::json::Json::Num(1.0), crate::json::Json::Bool(true), crate::json::Json::Null,
            crate::json::Json::Str("x\"y\u{e9}".into())]));
    }
}
