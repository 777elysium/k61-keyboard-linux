# RK61 Keyboard

A Linux settings app for the **Royal Kludge RK61 hot-swap RGB** keyboard (USB ID `0c45:8016`):
lighting effects, per-key colours with one-click presets, key remapping, per-game profiles with
automatic switching, idle dimming, a top-row (1–0 / F1–F12) indicator and a tray icon.

> **Independent project.** Not made by, affiliated with or endorsed by Royal Kludge. It contains no
> proprietary binaries, firmware or code from Royal Kludge. The keyboard protocol was worked out by
> observing how the official software talks to the keyboard, and is documented in
> [docs/PROTOCOL.md](docs/PROTOCOL.md).

**Check your keyboard:** with the keyboard plugged in by cable, run `lsusb` and look for `0c45:8016`.
Other RK61 versions (the older `258a:xxxx` model and the newer wireless one) use different chips and won't work.

## Quick start (prebuilt)

Download from the [Releases page](../../releases/latest), then either:

- **AppImage:** `chmod +x RK61-Keyboard-x86_64.AppImage` and double-click it, or
- **Binary:** extract `rk61-keyboard-<version>-linux-x86_64.tar.gz` and run `./rk61-keyboard`.

The first time, click **Allow access** in the app, or install the udev rule yourself (below).

## udev rule

The app needs permission to talk to the keyboard without root. The rule is in
[`packaging/60-rk61.rules`](packaging/60-rk61.rules):

```
SUBSYSTEM=="hidraw", ATTRS{idVendor}=="0c45", ATTRS{idProduct}=="8016", MODE="0660", TAG+="uaccess"
```

Install it and reload, then unplug and replug the keyboard:

```sh
sudo cp packaging/60-rk61.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
```

## Build from source

Needs [Rust](https://rustup.rs) (1.95 or newer) and a C linker:

```sh
# Debian/Ubuntu: sudo apt install build-essential git   Fedora: sudo dnf install gcc git   Arch: sudo pacman -S base-devel git
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && source ~/.cargo/env
git clone https://github.com/777elysium/k61-keyboard-linux
cd k61-keyboard-linux
sh install.sh      # builds, installs to ~/.local/bin and adds "RK61 Keyboard" to your app menu
```

On immutable distributions (Bazzite, Silverblue and similar), run those steps inside a Distrobox
container (`distrobox create -n rk61-build -i registry.fedoraproject.org/fedora:latest && distrobox enter rk61-build`).
Your home folder is shared, so the app installs for your normal desktop.

Other build commands: `cargo test` runs the protocol tests, and `sh build-appimage.sh` builds the AppImage.

## Good to know

- A small keyboard icon in the system tray shows the background helper is running. Click it to open
  the app, right-click to switch profiles. Turn it off in **Settings**. On GNOME it needs the
  AppIndicator extension (already included on Bazzite).
- Settings and profiles live in `~/.config/rk61-rgb/` (profiles are plain JSON in `profiles/`).
- Game switching and idle dimming use a small background helper that starts with your session
  while either feature is on.
- Every lighting change is saved in the keyboard's memory, so the app avoids rapid writes: only on
  Apply, when a game starts or stops, or when idle dimming kicks in.
- The app never sends firmware commands. Keys acting up? **Keys → Reset all keys**. Full factory
  reset: hold Fn + Space for 3 seconds.
- Command line: `rk61-keyboard --help`.

## License

[MIT](LICENSE) © 2026 Elysium777
