//! Reading a running game's memory on Linux, for game data that games don't share any other way
//! (Ship of Harkinian's hearts and magic). Read-only: nothing is ever written to the game.
//!
//! Reads go through /proc/<pid>/mem, which Linux allows when ptrace would be allowed. With
//! `kernel.yama.ptrace_scope = 1` (Bazzite and most distributions) that means the game must have
//! been started by the reading program (or one of its children), or the reader needs
//! CAP_SYS_PTRACE. `kludgekit soh launch …` starts the game itself, so no system changes are needed.

use std::os::unix::fs::FileExt;
use std::path::PathBuf;

#[derive(Debug, PartialEq)]
pub enum Error {
    /// Linux won't let us read it (see `permission_help`).
    Permission,
    /// The process ended.
    Gone,
    Other(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub start: u64,
    pub end: u64,
}

/// Processes whose program is called `name` (e.g. "soh.elf", or "bio4.exe" under Proton), by
/// process name, program file or first command-line word (Proton's are Windows paths), with
/// their parent PIDs. Case doesn't matter.
pub fn find(name: &str) -> Vec<(i32, i32)> {
    let name = name.to_lowercase();
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else { return out };
    for e in dir.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<i32>() else { continue };
        if names_of(pid).iter().any(|n| *n == name) {
            out.push((pid, parent(pid).unwrap_or(0)));
        }
    }
    out
}

/// A process's names: its comm, its program file's name, and its first command-line word.
pub fn names_of(pid: i32) -> Vec<String> {
    let mut v = Vec::new();
    if let Ok(c) = std::fs::read_to_string(format!("/proc/{}/comm", pid)) {
        v.push(c.trim().to_lowercase());
    }
    if let Some(n) = std::fs::read_link(format!("/proc/{}/exe", pid)).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase())) {
        v.push(n.trim_end_matches(" (deleted)").to_string());
    }
    if let Ok(cmd) = std::fs::read(format!("/proc/{}/cmdline", pid)) {
        if let Some(first) = cmd.split(|b| *b == 0).next().filter(|f| !f.is_empty()) {
            let s = String::from_utf8_lossy(first).to_lowercase();
            v.push(s.rsplit(['/', '\\']).next().unwrap_or("").to_string());
        }
    }
    v
}

pub fn parent(pid: i32) -> Option<i32> {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?;
    // "pid (comm) state ppid …": comm may contain spaces, so split after the last ')'
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// Is `pid` a child, grandchild… of `ancestor`?
pub fn descends_from(pid: i32, ancestor: i32) -> bool {
    let mut p = pid;
    for _ in 0..64 {
        match parent(p) {
            Some(pp) if pp == ancestor => return true,
            Some(pp) if pp > 1 => p = pp,
            _ => return false,
        }
    }
    false
}

/// The program's own writable data: its read-write mappings plus the anonymous mapping right
/// after them (.bss, where uninitialised globals like gSaveContext live).
pub fn data_regions(pid: i32) -> Result<Vec<Region>, Error> {
    let exe: PathBuf = std::fs::read_link(format!("/proc/{}/exe", pid)).map_err(|e| io_err(e))?;
    let exe = exe.to_string_lossy().trim_end_matches(" (deleted)").to_string();
    let maps = std::fs::read_to_string(format!("/proc/{}/maps", pid)).map_err(io_err)?;
    Ok(parse_maps(&maps, &exe))
}

/// Every writable mapping, with its path (for diagnosis).
pub fn all_writable(pid: i32) -> Result<Vec<(Region, String)>, Error> {
    Ok(mappings(pid)?.into_iter().filter(|(_, p, _)| p.starts_with("rw")).map(|(r, _, path)| (r, path)).collect())
}

/// Every mapping: region, permissions ("r-xp"…) and path (may contain spaces).
pub fn mappings(pid: i32) -> Result<Vec<(Region, String, String)>, Error> {
    let maps = std::fs::read_to_string(format!("/proc/{}/maps", pid)).map_err(io_err)?;
    Ok(maps.lines().filter_map(maps_line).map(|(start, end, perms, path)| (Region { start, end }, perms.to_string(), path.to_string())).collect())
}

/// One /proc/<pid>/maps line: start, end, permissions, path (everything after the inode, so
/// paths with spaces, like Steam's "Resident Evil 4" folder, stay whole).
pub fn maps_line(line: &str) -> Option<(u64, u64, &str, &str)> {
    let mut rest = line;
    let mut fields = [""; 5];
    for f in fields.iter_mut() {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        *f = &rest[..end];
        rest = &rest[end..];
    }
    let (a, b) = fields[0].split_once('-')?;
    Some((u64::from_str_radix(a, 16).ok()?, u64::from_str_radix(b, 16).ok()?, fields[1], rest.trim()))
}

pub fn parse_maps(maps: &str, exe: &str) -> Vec<Region> {
    let mut out: Vec<Region> = Vec::new();
    let mut last_end: Option<u64> = None;
    for line in maps.lines() {
        let Some((start, end, perms, path)) = maps_line(line) else { continue };
        let rw = perms.starts_with("rw");
        if path == exe {
            if rw {
                out.push(Region { start, end });
            }
            last_end = Some(end);
        } else if path.is_empty() && rw && last_end == Some(start) {
            out.push(Region { start, end }); // .bss right after the program
            last_end = Some(end);
        } else {
            last_end = None;
        }
    }
    out
}

fn io_err(e: std::io::Error) -> Error {
    match e.raw_os_error() {
        Some(1) | Some(13) => Error::Permission, // EPERM, EACCES
        Some(3) | Some(2) => Error::Gone,        // ESRCH, ENOENT
        _ if e.kind() == std::io::ErrorKind::PermissionDenied => Error::Permission,
        _ => Error::Other(e.to_string()),
    }
}

pub struct Mem {
    file: std::fs::File,
    pub pid: i32,
}

impl Mem {
    pub fn open(pid: i32) -> Result<Mem, Error> {
        let file = std::fs::File::open(format!("/proc/{}/mem", pid)).map_err(io_err)?;
        let m = Mem { file, pid };
        // opening can succeed where reading isn't allowed: try a read of the program's data
        if let Some(r) = data_regions(pid)?.first() {
            let mut b = [0u8; 1];
            m.read(r.start, &mut b)?;
        }
        Ok(m)
    }

    pub fn read(&self, addr: u64, buf: &mut [u8]) -> Result<(), Error> {
        self.file.read_exact_at(buf, addr).map_err(|e| {
            if !std::path::Path::new(&format!("/proc/{}", self.pid)).exists() {
                Error::Gone
            } else {
                io_err(e)
            }
        })
    }

    /// Addresses where `pattern` occurs in these regions.
    pub fn scan(&self, regions: &[Region], pattern: &[u8]) -> Vec<u64> {
        const CHUNK: u64 = 1 << 20;
        let mut hits = Vec::new();
        for r in regions {
            let mut at = r.start;
            while at < r.end {
                let len = CHUNK.min(r.end - at) as usize;
                let extra = (pattern.len() as u64 - 1).min(r.end - at - len as u64) as usize;
                let mut buf = vec![0u8; len + extra];
                if self.read(at, &mut buf).is_ok() {
                    for i in 0..len {
                        if buf[i..].starts_with(pattern) {
                            hits.push(at + i as u64);
                        }
                    }
                }
                at += len as u64;
            }
        }
        hits
    }
}

/// What to tell the user when Linux refuses.
pub fn permission_help(game: &str, launch_hint: &str) -> String {
    let scope = std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope").map(|s| s.trim().to_string()).unwrap_or_default();
    format!("Linux won't let KludgeKit read {}'s memory{}. Start the game through KludgeKit instead ({}), so it's allowed \
             without changing anything. Or give KludgeKit the permission: `sudo setcap cap_sys_ptrace=ep <the kludgekit program>` \
             (redo it after each update), or `sudo sysctl kernel.yama.ptrace_scope=0` (applies to every program).",
            game, if scope.is_empty() { String::new() } else { format!(" (kernel.yama.ptrace_scope = {})", scope) }, launch_hint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_program_data_and_bss() {
        let maps = "\
55d0a0000000-55d0a0100000 r--p 00000000 00:2a 123 /tmp/.mount_soh/usr/bin/soh.elf
55d0a0100000-55d0a0900000 r-xp 00100000 00:2a 123 /tmp/.mount_soh/usr/bin/soh.elf
55d0a0900000-55d0a0a00000 rw-p 00900000 00:2a 123 /tmp/.mount_soh/usr/bin/soh.elf
55d0a0a00000-55d0a1a00000 rw-p 00000000 00:00 0
55d0a2000000-55d0a3000000 rw-p 00000000 00:00 0 [heap]
7f0000000000-7f0000100000 rw-p 00000000 00:00 0
7f0000100000-7f0000200000 rw-p 00000000 08:01 99 /usr/lib/libc.so.6";
        let r = parse_maps(maps, "/tmp/.mount_soh/usr/bin/soh.elf");
        assert_eq!(r, vec![Region { start: 0x55d0a0900000, end: 0x55d0a0a00000 }, Region { start: 0x55d0a0a00000, end: 0x55d0a1a00000 }]);
    }

    #[test]
    fn keeps_paths_with_spaces() {
        let line = "00400000-00401000 r--p 00000000 00:2a 77      /home/c/.local/share/Steam/steamapps/common/Resident Evil 4/Bin32/bio4.exe";
        let (a, b, perms, path) = maps_line(line).unwrap();
        assert_eq!((a, b, perms), (0x400000, 0x401000, "r--p"));
        assert!(path.ends_with("Resident Evil 4/Bin32/bio4.exe"));
        let maps = "1000-2000 rw-p 0 00:2a 5 /home/c/kludgekit (2)/soh.elf\n2000-3000 rw-p 0 00:00 0";
        assert_eq!(parse_maps(maps, "/home/c/kludgekit (2)/soh.elf").len(), 2);
        assert_eq!(maps_line("5000-6000 rw-p 00000000 00:00 0").unwrap().3, "");
    }

    #[test]
    fn reads_and_scans_our_own_memory() {
        // a marker in our own data, found through /proc/self
        static MARK: [u8; 16] = *b"KKTESTMARK123456";
        let me = std::process::id() as i32;
        let m = Mem::open(me).unwrap();
        let addr = MARK.as_ptr() as u64;
        let mut b = [0u8; 16];
        m.read(addr, &mut b).unwrap();
        assert_eq!(&b, &MARK);
        let hits = m.scan(&[Region { start: addr - 64, end: addr + 64 }], b"TESTMARK");
        assert_eq!(hits, vec![addr + 2]);
        assert!(descends_from(me, 1) || parent(me).is_some());
        assert!(find("no-such-program-kk").is_empty());
        assert_eq!(Mem::open(999_999_999).err(), Some(Error::Gone));
    }
}
