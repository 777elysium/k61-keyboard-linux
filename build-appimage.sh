#!/bin/sh
# Builds KludgeKit-x86_64.AppImage in this folder.
# Needs Rust (cargo) and internet once (it downloads appimagetool).
set -e
cd "$(dirname "$0")"
cargo build --release

APPDIR=build/KludgeKit.AppDir
rm -rf build && mkdir -p "$APPDIR/usr/bin"
cp target/release/kludgekit "$APPDIR/usr/bin/"
cp assets/kludgekit.svg "$APPDIR/kludgekit.svg"
cat > "$APPDIR/kludgekit.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=KludgeKit
Comment=Lighting, keys, macros and profiles for Royal Kludge keyboards
Exec=kludgekit
Icon=kludgekit
StartupWMClass=kludgekit
Terminal=false
Categories=Utility;
DESK
cat > "$APPDIR/AppRun" <<'RUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/kludgekit" "$@"
RUN
chmod +x "$APPDIR/AppRun"

TOOL=build/appimagetool
URL=https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
if command -v curl >/dev/null; then curl -fL -o "$TOOL" "$URL"; else wget -O "$TOOL" "$URL"; fi
chmod +x "$TOOL"
ARCH=x86_64 "$TOOL" --appimage-extract-and-run "$APPDIR" KludgeKit-x86_64.AppImage
echo "Built: $(pwd)/KludgeKit-x86_64.AppImage"
