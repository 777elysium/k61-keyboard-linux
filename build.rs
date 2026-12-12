// Records the git commit the program was built from, for `kludgekit version` and the helper's log.
fn main() {
    let commit = std::process::Command::new("git").args(["rev-parse", "--short", "HEAD"]).output().ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let dirty = std::process::Command::new("git").args(["status", "--porcelain", "--untracked-files=no"]).output().ok()
        .map(|o| !o.stdout.is_empty()).unwrap_or(false);
    let v = if commit.is_empty() { "unknown".to_string() } else if dirty { format!("{}+changes", commit) } else { commit };
    println!("cargo:rustc-env=KLUDGEKIT_COMMIT={}", v);
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");
}
