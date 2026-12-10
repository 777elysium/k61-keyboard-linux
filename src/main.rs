//! RK61 Keyboard: lighting, per-game profiles and key settings for the Royal Kludge RK61 hot-swap
//! RGB keyboard (Sonix chip, USB 0c45:8016), for Linux and Windows.
//!
//! No arguments: open the window. Anything else: command line (see `rk61-keyboard help`).

// No console window when the Windows EXE is double-clicked.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod gui;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = if args.is_empty() {
        gui::run()
    } else {
        let (words, flags, dry) = rk61::cli::parse_args(&args);
        rk61::cli::run(&words, &flags, dry)
    };
    std::process::exit(code);
}
