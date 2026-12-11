//! Game detection for automatic profile switching (Linux): scans /proc for running processes,
//! looking at the process name, the program path (including Windows .exe names under Proton/Wine)
//! and the SteamAppId / SteamGameId environment variables that Steam gives its games.

use crate::store::Profile;

#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub names: Vec<String>, // lower-case candidate names: comm, program file name, *.exe arguments
    pub steam: Option<String>,
}

/// Lower-case file name of a path that may use / or \ separators.
fn base(path: &str) -> String {
    path.rsplit(['/', '\\']).next().unwrap_or(path).trim().to_lowercase()
}

#[cfg(not(windows))]
pub fn scan() -> Vec<Proc> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else { return out };
    let me = std::process::id().to_string();
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.bytes().all(|b| b.is_ascii_digit()) || name == me {
            continue;
        }
        if let Some(p) = read_proc(&e.path()) {
            out.push(p);
        }
    }
    out
}

/// One process, by ID (the focused window's process, say).
#[cfg(not(windows))]
pub fn process(pid: u32) -> Option<Proc> {
    if pid == 0 {
        return None;
    }
    read_proc(&std::path::Path::new("/proc").join(pid.to_string()))
}

#[cfg(windows)]
pub fn process(_pid: u32) -> Option<Proc> {
    None
}

#[cfg(not(windows))]
fn read_proc(p: &std::path::Path) -> Option<Proc> {
    let mut proc_ = Proc::default();
    if let Ok(comm) = std::fs::read_to_string(p.join("comm")) {
        proc_.names.push(comm.trim().to_lowercase());
    }
    if let Ok(cmd) = std::fs::read(p.join("cmdline")) {
        for (i, arg) in cmd.split(|b| *b == 0).filter(|a| !a.is_empty()).enumerate() {
            let arg = String::from_utf8_lossy(arg);
            let b = base(&arg);
            if i == 0 || b.ends_with(".exe") {
                proc_.names.push(b);
            }
        }
    }
    // The program file it was started from (an AppImage's mounted binary, a renamed launcher).
    if let Ok(exe) = std::fs::read_link(p.join("exe")) {
        let b = base(&exe.to_string_lossy());
        let b = b.trim_end_matches(" (deleted)").to_string();
        if !b.is_empty() && !proc_.names.contains(&b) {
            proc_.names.push(b);
        }
    }
    // Only our own processes' environments are readable, which is exactly what we need:
    // SteamAppId / SteamGameId from Steam, and APPIMAGE (the .AppImage file's path), which an
    // AppImage's processes carry so "SoH-Dewey-Charlie.appimage" matches the game inside it.
    if let Ok(env) = std::fs::read(p.join("environ")) {
        for var in env.split(|b| *b == 0) {
            let v = String::from_utf8_lossy(var);
            if let Some(id) = v.strip_prefix("SteamAppId=").or_else(|| v.strip_prefix("SteamGameId=")) {
                if !id.is_empty() && id != "0" && proc_.steam.is_none() {
                    proc_.steam = Some(id.to_string());
                }
            } else if let Some(path) = v.strip_prefix("APPIMAGE=") {
                let b = base(path);
                if !b.is_empty() && !proc_.names.contains(&b) {
                    proc_.names.push(b);
                }
            }
        }
    }
    if proc_.names.is_empty() && proc_.steam.is_none() { None } else { Some(proc_) }
}

#[cfg(windows)]
pub fn scan() -> Vec<Proc> {
    Vec::new() // automatic switching is Linux-only for now
}

/// A program name without the endings Windows and Linux game builds add, so "soh" matches
/// "soh.elf" or "soh.exe", and "openmw" matches "openmw.x86_64".
fn stem(n: &str) -> &str {
    for ext in [".exe", ".elf", ".x86_64", ".x86", ".appimage", ".bin", ".sh"] {
        if let Some(s) = n.strip_suffix(ext) {
            return s;
        }
    }
    n
}

/// Does a profile's binding match a running process?
pub fn matches(p: &Profile, procs: &[Proc]) -> bool {
    let names: Vec<String> = p.processes.iter().map(|s| base(s)).filter(|s| !s.is_empty()).collect();
    procs.iter().any(|pr| {
        names.iter().any(|n| {
            pr.names.iter().any(|c| {
                c == n || stem(c) == stem(n) || (n.len() > 15 && c.len() == 15 && n.starts_with(c.as_str()))
            })
        }) || pr.steam.as_ref().map(|id| p.steam_ids.iter().any(|s| s.trim() == id)).unwrap_or(false)
    })
}

/// The first bound profile (in list order) whose game is running.
pub fn running_game<'a>(profiles: &'a [Profile], procs: &[Proc]) -> Option<&'a Profile> {
    profiles.iter().filter(|p| p.is_bound()).find(|p| matches(p, procs))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake /proc/<pid> folder, like an AppImage-launched game and a Proton game.
    #[cfg(not(windows))]
    #[test]
    fn reads_appimage_name_program_file_and_steam_id_from_a_process() {
        let root = std::env::temp_dir().join(format!("kk-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let soh = root.join("100");
        std::fs::create_dir_all(&soh).unwrap();
        std::fs::write(soh.join("comm"), "soh.elf\n").unwrap();
        std::fs::write(soh.join("cmdline"), "/tmp/.mount_SoH-DeAbC/usr/bin/soh.elf\0").unwrap();
        std::fs::write(soh.join("environ"),
                       "HOME=/home/me\0APPIMAGE=/run/media/system/Gaming/Recomps/SoH-Dewey-Charlie.appimage\0").unwrap();
        std::os::unix::fs::symlink("/tmp/.mount_SoH-DeAbC/usr/bin/soh.elf", soh.join("exe")).unwrap();
        let p = read_proc(&soh).unwrap();
        assert!(p.names.contains(&"soh-dewey-charlie.appimage".to_string()), "{:?}", p.names);
        let mut prof = Profile::new("Ship of Harkinian");
        prof.processes = vec!["SoH-Dewey-Charlie.appimage".into()];
        assert!(matches(&prof, &[p]));

        let poe = root.join("200");
        std::fs::create_dir_all(&poe).unwrap();
        std::fs::write(poe.join("comm"), "PathOfExileStea\n").unwrap();
        std::fs::write(poe.join("cmdline"), "Z:\\Steam\\PathOfExileSteam.exe\0").unwrap();
        std::fs::write(poe.join("environ"), "SteamAppId=2694490\0SteamGameId=2694490\0").unwrap();
        let p = read_proc(&poe).unwrap();
        assert_eq!(p.steam.as_deref(), Some("2694490"));
        assert!(p.names.contains(&"pathofexilesteam.exe".to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn matches_names_exe_and_steam_ids() {
        let mut p = Profile::new("Elden Ring");
        p.processes = vec!["eldenring.exe".into()];
        p.steam_ids = vec!["1245620".into()];
        let wine = Proc { names: vec!["wine64-preloader".into(), "eldenring.exe".into()], steam: None };
        let steam = Proc { names: vec!["reaper".into()], steam: Some("1245620".into()) };
        let other = Proc { names: vec!["firefox".into()], steam: Some("570".into()) };
        assert!(matches(&p, &[other.clone(), wine]));
        assert!(matches(&p, &[steam]));
        assert!(!matches(&p, &[other]));
        // comm is cut to 15 characters by Linux
        let mut q = Profile::new("Long");
        q.processes = vec!["/usr/bin/supertuxkart-launcher".into()];
        assert!(matches(&q, &[Proc { names: vec!["supertuxkart-la".into()], steam: None }]));
        assert_eq!(base(r"Z:\Games\Elden Ring\Game\eldenring.exe"), "eldenring.exe");
        // build endings don't matter: "soh" / "soh.exe" match a native "soh.elf"
        let mut soh = Profile::new("SoH");
        soh.processes = vec!["soh.exe".into()];
        assert!(matches(&soh, &[Proc { names: vec!["soh.elf".into()], steam: None }]));
        let mut mw = Profile::new("OpenMW");
        mw.processes = vec!["openmw".into()];
        assert!(matches(&mw, &[Proc { names: vec!["openmw.x86_64".into()], steam: None }]));
        assert!(!matches(&mw, &[Proc { names: vec!["openmw-launcher".into()], steam: None }]));
    }
}
