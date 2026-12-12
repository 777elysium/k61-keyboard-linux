//! KludgeKit core: keyboard families and layouts, protocol, device access, profiles, game detection and the background
//! helper. The egui window lives in the binary (src/gui.rs).

pub mod cli;
#[cfg(unix)]
pub mod dbus;
pub mod audio;
pub mod device;
pub mod effects;
pub mod family;
pub mod focus;
pub mod games;
pub mod hidwatch;
pub mod import;
pub mod json;
pub mod layer;
pub mod macros;
pub mod models;
pub mod netlight;
pub mod openrgb;
pub mod overlay;
pub mod procmem;
pub mod perm;
pub mod presets;
pub mod protocol;
pub mod reactive;
pub mod report;
pub mod service;
pub mod shutdown;
pub mod soh;
pub mod spire;
pub mod store;
#[cfg(target_os = "linux")]
pub mod tray;
pub mod uinput;
pub mod worker;
