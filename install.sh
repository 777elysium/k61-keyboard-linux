#!/bin/sh
# Installs RK61 Keyboard into your app menu (no sudo needed).
# Uses a downloaded rk61-keyboard binary if it's next to this script, otherwise builds it with Rust.
set -e
cd "$(dirname "$0")"

if [ -x ./rk61-keyboard ]; then
    BIN=./rk61-keyboard
elif command -v cargo >/dev/null 2>&1; then
    cargo build --release
    BIN=target/release/rk61-keyboard
elif [ -x target/release/rk61-keyboard ]; then
    BIN=target/release/rk61-keyboard
else
    echo "Download rk61-keyboard from the Releases page and put it next to this script,"
    echo "or install Rust (https://rustup.rs) so it can be built."
    exit 1
fi

mkdir -p "$HOME/.local/bin" "$HOME/.local/share/applications" "$HOME/.local/share/icons/hicolor/scalable/apps"
cp "$BIN" "$HOME/.local/bin/rk61-keyboard"
chmod +x "$HOME/.local/bin/rk61-keyboard"
cp assets/rk61-lighting.svg "$HOME/.local/share/icons/hicolor/scalable/apps/"
cat > "$HOME/.local/share/applications/rk61-lighting.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=RK61 Keyboard
Comment=Lighting, keys and profiles for a Royal Kludge RK61
Exec=$HOME/.local/bin/rk61-keyboard
Icon=rk61-lighting
Terminal=false
Categories=Utility;Settings;
StartupWMClass=rk61-lighting
DESK
echo "Installed. Open 'RK61 Keyboard' from your app menu."
