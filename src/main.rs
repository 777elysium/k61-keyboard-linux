//! KludgeKit: lighting, per-game profiles, key settings and macros for Royal Kludge (RK) keyboards,
//! for Linux (and Windows). Fully supports the RK61 hot-swap RGB (Sonix chip, USB 0c45:8016).
//!
//! No arguments: open the window. Anything else: command line (see `kludgekit help`).

// No console window when the Windows EXE is double-clicked.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod gui;

fn main() {
    // Before anything can create the new config folder (the device lock does, for example).
    kludgekit::store::migrate_old_config();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = if args.is_empty() {
        gui::run()
    } else {
        let (words, flags, dry) = kludgekit::cli::parse_args(&args);
        kludgekit::cli::run(&words, &flags, dry)
    };
    std::process::exit(code);
}
