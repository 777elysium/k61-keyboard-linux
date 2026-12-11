#!/bin/sh
# Installs KludgeKit into your app menu (no sudo needed).
# Uses a downloaded kludgekit binary if it's next to this script, otherwise builds it with Rust.
set -e
cd "$(dirname "$0")"

if [ -x ./kludgekit ]; then
    BIN=./kludgekit
elif command -v cargo >/dev/null 2>&1; then
    cargo build --release
    BIN=target/release/kludgekit
elif [ -x target/release/kludgekit ]; then
    BIN=target/release/kludgekit
else
    echo "Download kludgekit from the Releases page and put it next to this script,"
    echo "or install Rust (https://rustup.rs) so it can be built."
    exit 1
fi

APPS="$HOME/.local/share/applications"
ICONS="$HOME/.local/share/icons/hicolor/scalable/apps"
mkdir -p "$HOME/.local/bin" "$APPS" "$ICONS"
cp "$BIN" "$HOME/.local/bin/kludgekit"
chmod +x "$HOME/.local/bin/kludgekit"
cp assets/kludgekit.svg "$ICONS/"

# Older name ("RK61 Keyboard"): remove its menu entry and binary so there's only one app.
rm -f "$APPS/rk61-lighting.desktop" "$ICONS/rk61-lighting.svg" "$HOME/.local/bin/rk61-keyboard"

cat > "$APPS/kludgekit.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=KludgeKit
Comment=Lighting, keys, macros and profiles for Royal Kludge keyboards
Exec=$HOME/.local/bin/kludgekit
Icon=kludgekit
Terminal=false
Categories=Utility;Settings;HardwareSettings;
Keywords=keyboard;rgb;royal kludge;rk61;macro;
StartupWMClass=kludgekit
DESK
echo "Installed. Open 'KludgeKit' from your app menu."
echo "Keyboard access: click 'Allow access' in the app, or run:"
echo "  sudo cp packaging/60-kludgekit.rules /etc/udev/rules.d/ && sudo udevadm control --reload-rules && sudo udevadm trigger"
