#!/bin/sh
# Builds RK61-Keyboard-x86_64.AppImage in this folder.
# Needs Rust (cargo) and internet once (it downloads appimagetool).
set -e
cd "$(dirname "$0")"
cargo build --release

APPDIR=build/RK61-Keyboard.AppDir
rm -rf build && mkdir -p "$APPDIR/usr/bin"
cp target/release/rk61-keyboard "$APPDIR/usr/bin/"
cp assets/rk61-lighting.svg "$APPDIR/rk61-lighting.svg"
cat > "$APPDIR/rk61-lighting.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=RK61 Keyboard
Exec=rk61-keyboard
Icon=rk61-lighting
Terminal=false
Categories=Utility;
DESK
cat > "$APPDIR/AppRun" <<'RUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/rk61-keyboard" "$@"
RUN
chmod +x "$APPDIR/AppRun"

TOOL=build/appimagetool
URL=https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
if command -v curl >/dev/null; then curl -fL -o "$TOOL" "$URL"; else wget -O "$TOOL" "$URL"; fi
chmod +x "$TOOL"
ARCH=x86_64 "$TOOL" --appimage-extract-and-run "$APPDIR" RK61-Keyboard-x86_64.AppImage
echo "Built: $(pwd)/RK61-Keyboard-x86_64.AppImage"
